//! XeniaDestiny handlers/join_watchdog_x360.py (FR23-J; X1, wave 3) as an instance Feature placed by the host: a console that JOINS a
//! shared instance with other members in it and never finishes its load (no kind 6 `timeout_s` after its join and no kind 21 for
//! `quiet_s`) is booted, its matchmaking searches skip that instance's players for `avoid_s` (the shared avoid table, read by the
//! lobby), and `leave_after_s` later, still a member, it is dropped from the instance as a leave.
//!
//! Ported: `watch` (only a join into others' instance), `due` (done at the first kind 6, progress at each kind 21, fire, leave),
//! `fire`'s avoid entry (`set`: owners = the others at the join and now), `leave` (InstanceApi::remove_member), the `join_watchdog`
//! lines, the boot (InstanceApi::boot_member: the minimal membership with the joiner's own +0x248 = boot_reason, to it alone; the
//! adapter encodes it as `join_watchdog_boot`) and the JOIN FAILED notice (WorldEvent::notice -> frontier-server -> the notice hub).
//! Left out: the link's `stopped` after the leave.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Millis};
use frontier_shell::avoid::AvoidTable;
use serde_json::{Map, Value as J};

use crate::service::Registry;
use crate::share::handler_listed;

#[derive(Debug, Clone)]
pub struct JwCfg {
    pub timeout_ms: Millis,
    pub quiet_ms: Millis,
    pub leave_after_ms: Millis,
    pub boot_reason: i64,
    pub avoid_s: f64,
    pub title: String,
    pub sub: String,
    pub notice_ttl_s: f64,
    pub notice: bool,
}

impl JwCfg {
    /// `config`: None unless the module is composed and xdr_join_watchdog.enabled.
    pub fn from_settings(s: &Map<String, J>) -> Option<JwCfg> {
        let c = s.get("xdr_join_watchdog")?.as_object()?;
        if !handler_listed(s, "join_watchdog_x360.py") || c.get("enabled") != Some(&J::Bool(true)) {
            return None;
        }
        let f = |k: &str, d: f64| c.get(k).and_then(J::as_f64).unwrap_or(d);
        Some(JwCfg {
            timeout_ms: (f("timeout_s", 90.0) * 1000.0) as Millis,
            quiet_ms: (f("quiet_s", 30.0) * 1000.0) as Millis,
            leave_after_ms: (f("leave_after_s", 15.0) * 1000.0) as Millis,
            boot_reason: f("boot_reason", 5.0) as i64,
            avoid_s: f("avoid_s", 600.0),
            title: c
                .get("title")
                .and_then(J::as_str)
                .unwrap_or("JOIN FAILED")
                .into(),
            sub: c
                .get("sub")
                .and_then(J::as_str)
                .unwrap_or("Sent back to orbit. Launch again for an instance of your own.")
                .into(),
            notice_ttl_s: f("notice_ttl_s", 10.0),
            notice: c.get("notice") != Some(&J::Bool(false)),
        })
    }
}

struct Watch {
    t0: Millis,
    progress: Millis,
    fired: Option<Millis>,
    others: BTreeSet<String>,
}

pub struct JoinWatchdog {
    cfg: JwCfg,
    registry: Arc<Registry>,
    avoid: AvoidTable,
    watches: BTreeMap<LinkId, Watch>,
}

impl JoinWatchdog {
    pub fn new(cfg: JwCfg, registry: Arc<Registry>, avoid: AvoidTable) -> JoinWatchdog {
        JoinWatchdog {
            cfg,
            registry,
            avoid,
            watches: BTreeMap::new(),
        }
    }

    fn others(&self, api: &InstanceApi<'_>, me: LinkId) -> BTreeSet<String> {
        api.view()
            .members()
            .iter()
            .filter(|m| m.link != me)
            .filter_map(|m| self.registry.xuid_of(m.link))
            .collect()
    }

    fn check(&mut self, link: LinkId, api: &mut InstanceApi<'_>) {
        let now = api.view().now();
        let Some(w) = self.watches.get(&link) else {
            return;
        };
        match w.fired {
            None => {
                let at = (w.t0 + self.cfg.timeout_ms).max(w.progress + self.cfg.quiet_ms);
                if now < at {
                    api.schedule_at(link.0, at);
                    return;
                }
                let me = self.registry.xuid_of(link);
                let mut owners = w.others.clone();
                owners.extend(self.others(api, link));
                let after = now - w.t0;
                let quiet = now - w.progress;
                if let Some(me) = &me {
                    if !owners.is_empty() && self.cfg.avoid_s > 0.0 {
                        let until = api.view().wall_ms() as f64 / 1000.0 + self.cfg.avoid_s;
                        self.avoid.set(
                            me,
                            owners.iter().cloned().collect(),
                            until,
                            "join watchdog",
                        );
                    }
                }
                let booted = api.boot_member(link, self.cfg.boot_reason as u8);
                if let Some(acc) = api
                    .view()
                    .member(link)
                    .map(|m| m.identity.account_id)
                    .filter(|_| self.cfg.notice)
                {
                    api.publish(frontier_instance::WorldEvent::notice(
                        frontier_instance::Notice {
                            account_id: acc,
                            nid: "join_watchdog".into(),
                            title: self.cfg.title.clone(),
                            sub: self.cfg.sub.clone(),
                            countdown_s: None,
                            ttl_s: self.cfg.notice_ttl_s,
                            cls: Some("world".into()),
                            cancel: false,
                        },
                    ));
                }
                api.log(
                    LogNote::new("join_watchdog")
                        .at(link)
                        .s("what", "fired")
                        .s("player", me.unwrap_or_default())
                        .i("after_ms", after as i64)
                        .i("quiet_ms", quiet as i64)
                        .i("boot_reason", self.cfg.boot_reason)
                        .b("boot_sent", booted)
                        .s("avoid", owners.into_iter().collect::<Vec<_>>().join(",")),
                );
                if let Some(w) = self.watches.get_mut(&link) {
                    w.fired = Some(now);
                }
                api.schedule_at(link.0, now + self.cfg.leave_after_ms);
            }
            Some(f) => {
                if now < f + self.cfg.leave_after_ms {
                    api.schedule_at(link.0, f + self.cfg.leave_after_ms);
                    return;
                }
                self.watches.remove(&link);
                api.log(
                    LogNote::new("join_watchdog")
                        .at(link)
                        .s("what", "left")
                        .i("after_boot_ms", (now - f) as i64),
                );
                api.remove_member(link);
            }
        }
    }
}

impl Feature for JoinWatchdog {
    fn name(&self) -> &'static str {
        "join_watchdog"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { link, .. } => {
                let others = self.others(api, *link);
                if others.is_empty() && api.view().members().len() <= 1 {
                    return;
                }
                let now = api.view().now();
                self.watches.insert(
                    *link,
                    Watch {
                        t0: now,
                        progress: now,
                        fired: None,
                        others,
                    },
                );
                api.schedule_at(link.0, now + self.cfg.timeout_ms);
            }
            InstanceEvent::Sense { link, .. } => {
                if let Some(w) = self.watches.remove(link) {
                    api.cancel(link.0);
                    if w.fired.is_some() {
                        api.log(
                            LogNote::new("join_watchdog")
                                .at(*link)
                                .s("what", "completed_after_boot")
                                .i("after_ms", (api.view().now() - w.t0) as i64),
                        );
                    }
                }
            }
            InstanceEvent::TransferReported { link, .. } => {
                let now = api.view().now();
                if let Some(w) = self.watches.get_mut(link) {
                    w.progress = now;
                }
            }
            InstanceEvent::MemberLeft { link, .. } => {
                if self.watches.remove(link).is_some() {
                    api.cancel(link.0);
                }
            }
            InstanceEvent::Timer { key } => self.check(LinkId(*key), api),
            _ => {}
        }
    }
}
