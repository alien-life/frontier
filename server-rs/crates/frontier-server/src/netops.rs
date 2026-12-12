//! XeniaDestiny handlers/netops_x360.py NETOPS-1 `kill_player` / `wipe` (X1, wave 3; NOTES_X1 X1-17): the server asks a console to kill
//! its own player through the game's routine, over the notice hub (request "kill_player" {source, why} -> reply {ok, dead, attempts,
//! health_before, ...}). Only to a console whose hello lists the cap "kill_player"; otherwise the call answers a `fallback` and the
//! caller keeps its own mechanics. Consumed world events (X3's darkness, board 06:08Z): "netops_kill" {account_id, character_id, why}
//! = kill_player on that account's console; "raid_wipe" is logged here (the restart itself runs in the instance: frontier-host's raid
//! layer takes the event looped back by the instance actor, NOTES_X1 X1-19).
//!
//! Left out: unit_watch / unit_unwatch (NETOPS-1 watches with authority routing), unit_set / hold (NETOPS-2), the agent control file;
//! the raid layer's clones / shield that call them are not ported (X1-19).

use std::sync::Arc;
use std::time::{Duration, Instant};

use frontier_instance::WorldEvent;
use frontier_shell::accounts::AccountLookup;
use frontier_shell::log::Logger;
use frontier_shell::NoticeHub;
use serde_json::{json, Map, Value as J};

pub const CAP_KILL: &str = "kill_player";
pub const SOURCES: [&str; 2] = ["ambient", "self"];

#[derive(Debug, Clone)]
pub struct NetopsCfg {
    pub kill_timeout_s: f64,
    pub default_source: String,
}

impl NetopsCfg {
    /// None unless netops_x360.py is composed and xdr_netops is an object without "on": false.
    pub fn from_settings(s: &Map<String, J>) -> Option<NetopsCfg> {
        let c = s.get("xdr_netops")?.as_object()?;
        if !frontier_host::share::handler_listed(s, "netops_x360.py")
            || c.get("on") == Some(&J::Bool(false))
        {
            return None;
        }
        Some(NetopsCfg {
            kill_timeout_s: c.get("kill_timeout_s").and_then(J::as_f64).unwrap_or(8.0),
            default_source: c
                .get("default_source")
                .and_then(J::as_str)
                .unwrap_or("ambient")
                .to_string(),
        })
    }
}

/// What a kill call did: req 0 with a fallback reason ("off", "bad_player", "bad_source", "no_link", "no_cap") = nothing sent.
#[derive(Debug, Clone, PartialEq)]
pub struct KillOut {
    pub player: Option<String>,
    pub req: u64,
    pub fallback: Option<&'static str>,
}

pub struct Netops {
    pub cfg: Option<NetopsCfg>,
    hub: NoticeHub,
    accounts: Arc<dyn AccountLookup>,
    log: Logger,
}

fn hex16(p: &str) -> Option<String> {
    let x = p.trim().to_uppercase();
    (x.len() == 16 && x.bytes().all(|c| c.is_ascii_hexdigit())).then_some(x)
}

impl Netops {
    pub fn new(
        cfg: Option<NetopsCfg>,
        hub: NoticeHub,
        accounts: Arc<dyn AccountLookup>,
        log: Logger,
    ) -> Arc<Netops> {
        Arc::new(Netops {
            cfg,
            hub,
            accounts,
            log,
        })
    }

    fn line(&self, what: &str, fields: Vec<(&str, J)>) {
        let mut f: Vec<(String, J)> = vec![
            ("note".into(), json!("netops")),
            ("what".into(), json!(what)),
        ];
        f.extend(fields.into_iter().map(|(k, v)| (k.to_string(), v)));
        self.log.write(
            "handler",
            f.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        );
    }

    /// `kill_player`: the player's console kills its local player. `done(reply or None)` runs on the hub's reader / timer.
    pub fn kill_player(
        self: &Arc<Self>,
        player: &str,
        source: Option<&str>,
        why: &str,
        done: Option<Box<dyn FnOnce(Option<J>) + Send>>,
    ) -> KillOut {
        let x = hex16(player);
        let mut out = KillOut {
            player: x.clone(),
            req: 0,
            fallback: None,
        };
        let src = source.map(str::to_string).unwrap_or_else(|| {
            self.cfg
                .as_ref()
                .map_or("ambient".into(), |c| c.default_source.clone())
        });
        out.fallback = match (&self.cfg, &x) {
            (None, _) => Some("off"),
            (_, None) => Some("bad_player"),
            _ if !SOURCES.contains(&src.as_str()) => Some("bad_source"),
            (_, Some(x)) if self.hub.connections(x) == 0 => Some("no_link"),
            (_, Some(x)) if !self.hub.caps(x).iter().any(|c| c == CAP_KILL) => Some("no_cap"),
            _ => None,
        };
        if let Some(fb) = out.fallback {
            self.line(
                "kill",
                vec![
                    ("player", json!(x)),
                    ("sent", json!(false)),
                    ("fallback", json!(fb)),
                    ("why", json!(why)),
                ],
            );
            if let Some(d) = done {
                d(None);
            }
            return out;
        }
        let x = x.unwrap_or_default();
        let t0 = Instant::now();
        let me = Arc::downgrade(self);
        let px = x.clone();
        let cb: frontier_shell::notice_hub::ReplyFn = Box::new(move |msg: Option<J>| {
            if let Some(me) = me.upgrade() {
                let m = msg.clone().unwrap_or(J::Null);
                me.line(
                    "kill_result",
                    vec![
                        ("player", json!(px)),
                        ("ok", json!(m.get("ok") == Some(&J::Bool(true)))),
                        ("dead", m.get("dead").cloned().unwrap_or(J::Null)),
                        (
                            "why_client",
                            if msg.is_some() {
                                m.get("why").cloned().unwrap_or(J::Null)
                            } else {
                                json!("no answer (timeout)")
                            },
                        ),
                        ("attempts", m.get("attempts").cloned().unwrap_or(J::Null)),
                        (
                            "health_before",
                            m.get("health_before").cloned().unwrap_or(J::Null),
                        ),
                        ("ms", json!(t0.elapsed().as_millis() as u64)),
                    ],
                );
            }
            if let Some(d) = done {
                d(msg);
            }
        });
        let mut payload = Map::new();
        payload.insert("source".into(), json!(src));
        payload.insert(
            "why".into(),
            json!(why.chars().take(80).collect::<String>()),
        );
        let timeout = self.cfg.as_ref().map_or(8.0, |c| c.kill_timeout_s);
        out.req = self.hub.request(
            &x,
            CAP_KILL,
            Some(payload),
            Some(cb),
            Duration::from_secs_f64(timeout),
        );
        if out.req == 0 {
            out.fallback = Some("no_link");
        }
        self.line(
            "kill",
            vec![
                ("player", json!(x)),
                ("sent", json!(out.req != 0)),
                ("req", json!(out.req)),
                ("source", json!(src)),
                ("why", json!(why)),
                ("fallback", json!(out.fallback)),
            ],
        );
        out
    }

    /// World events: "netops_kill" (kill_player on the account's console), "raid_wipe" (logged; the restart runs in the instance, frontier-host raid.rs).
    pub fn on_event(self: &Arc<Self>, topic: &str, f: &J) {
        match topic {
            "netops_kill" => {
                let Some(aid) = f.get("account_id").and_then(J::as_i64) else {
                    return;
                };
                let why = f.get("why").and_then(J::as_str).unwrap_or("").to_string();
                match self.accounts.owner(aid) {
                    Some(o) => {
                        self.kill_player(&o.xuid, None, &why, None);
                    }
                    None => self.line(
                        "kill",
                        vec![
                            ("account_id", json!(aid)),
                            ("sent", json!(false)),
                            ("fallback", json!("no_account")),
                            ("why", json!(why)),
                        ],
                    ),
                }
            }
            "raid_wipe" => self.line(
                "raid_wipe",
                vec![("fields", f.clone()), ("handled_in", json!("instance"))],
            ),
            _ => {}
        }
    }
}

/// Subscribes netops to its world events.
pub fn route(
    bus: &frontier_actor::EventBus<WorldEvent>,
    n: Arc<Netops>,
) -> frontier_actor::Subscription {
    let r = frontier_actor::Recipient::from_sink("netops", move |ev: WorldEvent| {
        if let WorldEvent::Custom {
            topic,
            data: frontier_instance::Record::Other(o),
        } = &ev
        {
            if let Some(f) = o.0.downcast_ref::<J>() {
                n.on_event(topic, f);
            }
        }
    });
    bus.subscribe_filtered(r, |ev| {
        matches!(ev, WorldEvent::Custom { topic, .. } if topic == "netops_kill" || topic == "raid_wipe")
    })
}
