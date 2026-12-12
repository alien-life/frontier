//! XeniaDestiny handlers/fireteam_x360.py's broker half (FR4-I6, SECURITY_AUDIT B2, PF2-3, PF2-10, PF2-15; X1, wave 3): the facts the
//! invite broker decides on, the family-7 guard the WorldServer asks, and the leave listeners.
//!
//! Ported:
//! - `ServerSource` = DynamicHostSource + StoreSource over the account book (frontier-world `World`) and the activity host's
//!   registry: `host` (newest 702 = the character with the newest profile_t; a session older than the server's start is offline;
//!   the live instance by the player's gateway XUID; members = live + reservations; ORBIT: online by the published session, members
//!   = `fireteam_size_of`), `friend` (selected_t / LEFT_AT, member = same instance; MEMBER_FN = `already_in_fireteam` under
//!   colocated_reserve), `instance_alive`, `default_host` (host_xuid, else the creator of the oldest live instance).
//! - `make_guard` (join "invite" / "open", colocated_reserve, same_instance "refuse"), `already_in_fireteam`, `co_located`,
//!   `fireteam_size_of`, `note_colocated_claim`; LEAVE_LISTENERS `_on_leave` (forget on kind 14), `_note_left` (LEFT_AT),
//!   `_colocated_leave` + `reserve_joiner` (PF2-10: the leader's kind 12 made by the server after colocated_reserve_wait_s, through
//!   the core's reservation path as drop_rejoin does).
//!
//! `friend.joining` (a reservation for one of the friend's characters in the host's instance) reads the registry's reservations
//! (X3's InstanceView::reserved, reported by the instance actor; X1c). Left out: the reservation half of `co_located`;
//! reserve_joiner's "already reserved" check is the core's own (a kind 12 for a reserved machine). The family-7 re-ask
//! (`closes_leak`) is the WorldServer's (World.fireteam_guard_rechecks, set in lib.rs). The matching by character id (Python)
//! is by gateway XUID here (one account per XUID on the 360).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use frontier_host::service::{InstFacts, Left, Registry};
use frontier_instance::{ClientMsg, JoinIdentity, LeaveReason};
use frontier_shell::log::Logger;
use frontier_world::{AccountsRead, World};
use serde_json::{json, Map, Value as J};

use crate::broker::{
    is_xuid, BrokerCfg, BrokerSource, FriendFacts, HostFacts, NOTE as BROKER_NOTE,
};

pub fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// fireteam_x360's settings (`xdr_fireteam`), the broker part included.
#[derive(Debug, Clone)]
pub struct FireteamCfg {
    pub size: i64,
    pub join: String,
    pub colocated_reserve: bool,
    pub colocated_reserve_wait_s: f64,
    pub refuse_same: bool,
    /// None = no broker
    pub broker: Option<BrokerSettings>,
}

#[derive(Debug, Clone)]
pub struct BrokerSettings {
    pub bind: J,
    pub port: u16,
    pub allow_any: bool,
    pub secret_file: String,
    pub host_xuid: Option<String>,
    pub orbit_invites: bool,
    pub orbit_max_age_s: f64,
    pub cfg: BrokerCfg,
}

impl FireteamCfg {
    /// `install`: None unless fireteam_x360.py is composed and xdr_fireteam is a non-empty object.
    pub fn from_settings(s: &Map<String, J>) -> Option<FireteamCfg> {
        let c = s
            .get("xdr_fireteam")?
            .as_object()
            .filter(|c| !c.is_empty())?;
        if !frontier_host::share::handler_listed(s, "fireteam_x360.py") {
            return None;
        }
        let f = |m: &Map<String, J>, k: &str, d: f64| m.get(k).and_then(J::as_f64).unwrap_or(d);
        let mut join = c
            .get("join")
            .and_then(J::as_str)
            .unwrap_or("invite")
            .to_string();
        if join != "invite" && join != "open" {
            join = "invite".into();
        }
        let size = c.get("size").and_then(J::as_i64).unwrap_or(8);
        let broker = c
            .get("broker")
            .and_then(J::as_object)
            .filter(|b| !b.is_empty())
            .map(|b| {
                let strs = |k: &str| -> Option<std::collections::HashSet<String>> {
                    b.get(k).and_then(J::as_array).map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_uppercase))
                            .collect()
                    })
                };
                BrokerSettings {
                    bind: b.get("bind").cloned().unwrap_or(json!("auto")),
                    port: b.get("port").and_then(J::as_u64).unwrap_or(18360) as u16,
                    allow_any: b.get("allow_any").and_then(J::as_bool).unwrap_or(false),
                    secret_file: b
                        .get("secret_file")
                        .and_then(J::as_str)
                        .unwrap_or("/rpcs3/destiny_re/server/state/broker_secret")
                        .to_string(),
                    host_xuid: b
                        .get("host_xuid")
                        .and_then(J::as_str)
                        .filter(|x| !x.is_empty())
                        .map(str::to_uppercase),
                    orbit_invites: b.get("orbit_invites").and_then(J::as_bool).unwrap_or(false),
                    orbit_max_age_s: f(b, "orbit_max_age_s", 600.0),
                    cfg: BrokerCfg {
                        capacity: size,
                        settle_s: f(b, "settle_s", 20.0),
                        host_settle_s: f(b, "host_settle_s", 15.0),
                        deny: strs("deny").unwrap_or_default(),
                        friends: strs("friends"),
                        auto_invite: b.get("auto_invite").and_then(J::as_bool).unwrap_or(true),
                        invite_ttl_s: f(b, "invite_ttl_s", 60.0),
                        rate_per_min: f(b, "rate_per_min", 6.0) as usize,
                        orbit_record_s: 1800.0,
                    },
                }
            });
        Some(FireteamCfg {
            size,
            join,
            colocated_reserve: c
                .get("colocated_reserve")
                .and_then(J::as_bool)
                .unwrap_or(false),
            colocated_reserve_wait_s: f(c, "colocated_reserve_wait_s", 3.0),
            refuse_same: c.get("same_instance").and_then(J::as_str) == Some("refuse"),
            broker,
        })
    }
}

/// fn(xuid) -> is that console online (PF2-3 ORBIT online_fn: the roster sets it to "its notice link is up").
pub type OnlineFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// The broker's facts over the server's parts.
pub struct ServerSource {
    pub world: Weak<World>,
    pub registry: Option<Arc<Registry>>,
    pub fixed_host: Option<String>,
    pub started: f64,
    /// fireteam_broker.LEFT_AT: account -> unix s of its last leave of an instance
    pub left_at: Mutex<HashMap<u64, f64>>,
    pub orbit_on: std::sync::atomic::AtomicBool,
    pub orbit_max_age_s: f64,
    pub online_fn: Mutex<Option<OnlineFn>>,
    /// MEMBER_FN (PF2-15, with colocated_reserve): "already in" = the family-7 entry or the same published session
    pub member_fn: bool,
}

fn pid(xuid: &str) -> Option<Vec<u8>> {
    frontier_host::service::xuid_platform_id(xuid, 36)
}

fn newest_profile(acc: &frontier_world::Account) -> Option<&Map<String, J>> {
    let t = |c: &Map<String, J>| c.get("profile_t").and_then(J::as_f64).unwrap_or(0.0);
    acc.characters
        .iter()
        .fold(None, |best: Option<&Map<String, J>>, c| match best {
            Some(b) if t(c) <= t(b) => Some(b),
            _ => Some(c),
        })
}

/// `_published_xnkid`: the XNKID of the session the account's newest 702 publishes (characters with a profile only).
fn published_xnkid(acc: &frontier_world::Account) -> Option<[u8; 8]> {
    let t = |c: &Map<String, J>| c.get("profile_t").and_then(J::as_f64).unwrap_or(0.0);
    let c = acc
        .characters
        .iter()
        .filter(|c| c.get("profile").is_some_and(J::is_object))
        .fold(None, |best: Option<&Map<String, J>>, c| match best {
            Some(b) if t(c) <= t(b) => Some(b),
            _ => Some(c),
        })?;
    let arr = c
        .get("profile")?
        .get("32")?
        .get("1008")?
        .get("0")?
        .get("4")?
        .as_array()?;
    let mut x = [0u8; 8];
    for (i, b) in x.iter_mut().enumerate() {
        *b = (arr.get(i)?.as_i64()? & 0xFF) as u8;
    }
    x.iter().any(|b| *b != 0).then_some(x)
}

impl ServerSource {
    fn world(&self) -> Option<Arc<World>> {
        self.world.upgrade()
    }

    fn account(&self, xuid: &str) -> Option<Arc<frontier_world::Account>> {
        self.world()?.book.peek(&pid(xuid)?)
    }

    fn instance_of(&self, xuid: &str) -> Option<InstFacts> {
        self.registry.as_ref()?.facts_of_xuid(xuid)
    }

    /// `fireteam_size_of`: the leader plus the family-7 entries naming it (but `exclude`).
    pub fn fireteam_size_of(&self, leader: u64, exclude: Option<u64>) -> i64 {
        let Some(w) = self.world() else {
            return 1;
        };
        let ft = w.fireteams();
        1 + ft
            .leaders
            .iter()
            .filter(|(m, l)| **l == leader && **m != leader && Some(**m) != exclude)
            .count() as i64
    }

    /// `already_in_fireteam`: the claimant's family-7 entry names the leader, or both publish the same fireteam session.
    pub fn already_in_fireteam(
        &self,
        claimant: &frontier_world::Account,
        leader: &frontier_world::Account,
    ) -> bool {
        if let Some(w) = self.world() {
            if w.fireteams().leaders.get(&claimant.account_id) == Some(&leader.account_id) {
                return true;
            }
        }
        match (published_xnkid(claimant), published_xnkid(leader)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// `co_located`: the claimant is a live member of the live instance the leader is in.
    pub fn co_located(&self, claimant_xuid: &str, leader_xuid: &str) -> Option<InstFacts> {
        let inst = self.instance_of(leader_xuid)?;
        inst.members
            .iter()
            .any(|m| {
                m.xuid
                    .as_deref()
                    .is_some_and(|x| x.eq_ignore_ascii_case(claimant_xuid))
            })
            .then_some(inst)
    }

    pub fn note_left(&self, account: u64, now: f64) {
        self.left_at
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(account, now);
    }
}

impl BrokerSource for ServerSource {
    fn default_host(&self) -> Option<String> {
        self.fixed_host
            .clone()
            .or_else(|| self.registry.as_ref()?.oldest_creator())
    }

    fn host(&self, host: &str, now: f64) -> HostFacts {
        let x = host.to_uppercase();
        let mut out = HostFacts {
            xuid: Some(x.clone()),
            ..HostFacts::default()
        };
        let Some(acc) = self.account(&x) else {
            return out;
        };
        let Some(c) = newest_profile(&acc) else {
            return out;
        };
        out.name = c.get("name").and_then(J::as_str).map(str::to_string);
        let profile_t = c.get("profile_t").and_then(J::as_f64).unwrap_or(0.0);
        if profile_t < self.started {
            return out;
        }
        out.session = crate::fireteams::session_of(c)
            .map(|p| p.session)
            .filter(|s| s.iter().any(|b| *b != 0));
        let inst = self.instance_of(&x);
        out.online = inst.is_some();
        match inst {
            None => {
                if self.orbit_on.load(std::sync::atomic::Ordering::Relaxed) && out.session.is_some()
                {
                    let online_fn = self
                        .online_fn
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone();
                    let fresh = match online_fn {
                        Some(f) => f(&x),
                        None => now - profile_t <= self.orbit_max_age_s,
                    };
                    if fresh {
                        out.online = true;
                        out.orbit = true;
                        out.since = Some(profile_t);
                        out.members = self.fireteam_size_of(acc.account_id, None);
                    }
                }
            }
            Some(i) => {
                out.members = (i.members.len() + i.reserved) as i64;
                out.since = Some(profile_t);
                out.instance_age = Some(r1(now - i.created));
                out.instance_id = Some(i.id);
            }
        }
        out
    }

    fn friend(&self, host: &str, xuid: &str, now: f64) -> FriendFacts {
        let mut out = FriendFacts::default();
        let Some(acc) = self.account(xuid) else {
            return out;
        };
        out.known = true;
        if acc.characters.is_empty() {
            return out;
        }
        let mut t = acc
            .characters
            .iter()
            .filter_map(|c| c.get("selected_t").and_then(J::as_f64))
            .fold(0.0, f64::max);
        let left = self
            .left_at
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&acc.account_id)
            .copied()
            .unwrap_or(0.0);
        t = t.max(left);
        if t >= self.started {
            out.selected_age = Some(r1(now - t));
        }
        let host_inst = self.instance_of(host);
        let mine = self.instance_of(xuid);
        out.member = matches!((&mine, &host_inst), (Some(a), Some(b)) if a.id == b.id);
        if out.member && self.member_fn {
            out.member = self
                .account(host)
                .is_some_and(|h| self.already_in_fireteam(&acc, &h));
            if !out.member {
                out.co_located = true;
            }
        }
        // the host's console reserved a place for this friend (kind 12, InstanceView::reserved): the join is under way
        if let (Some(h), false) = (&host_inst, out.member) {
            let ids: Vec<i64> = acc
                .characters
                .iter()
                .filter_map(|c| c.get("id").and_then(J::as_i64))
                .collect();
            if h.reservations.iter().any(|r| ids.contains(&r.2)) {
                out.joining = true;
            }
        }
        out
    }

    fn instance_alive(&self, id: u64) -> bool {
        self.registry.as_ref().is_some_and(|r| r.instance_alive(id))
    }
}

/// the guard's last answer for a pair: (ok, why)
type Verdict = (bool, Option<&'static str>);

/// PF2-10 `PENDING`: joiner account -> (leader account, instance id, unix s of the claim).
type PendingClaims = HashMap<u64, (u64, u64, f64)>;
const CLAIM_WINDOW_S: f64 = 900.0;

/// The fireteam layer: the broker, its source, the guard's policy, the PF2-10 claims.
pub struct FireteamLayer {
    pub cfg: FireteamCfg,
    pub broker: Option<Arc<crate::broker::Broker>>,
    pub source: Arc<ServerSource>,
    log: Logger,
    pending: Mutex<PendingClaims>,
    /// the guard's "one line per change" memory: (claimant, leader) -> (ok, why)
    seen: Mutex<HashMap<(String, String), Verdict>>,
    rt: Option<tokio::runtime::Handle>,
}

impl FireteamLayer {
    pub fn new(
        cfg: FireteamCfg,
        broker: Option<Arc<crate::broker::Broker>>,
        source: Arc<ServerSource>,
        log: Logger,
    ) -> FireteamLayer {
        FireteamLayer {
            cfg,
            broker,
            source,
            log,
            pending: Mutex::new(HashMap::new()),
            seen: Mutex::new(HashMap::new()),
            rt: tokio::runtime::Handle::try_current().ok(),
        }
    }

    fn line(&self, what: &str, fields: Vec<(&str, J)>) {
        let mut f: Vec<(String, J)> = vec![
            ("note".into(), json!("fireteam")),
            ("what".into(), json!(what)),
        ];
        f.extend(fields.into_iter().map(|(k, v)| (k.to_string(), v)));
        self.log.write(
            "handler",
            f.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        );
    }

    /// `make_guard`'s guard: may `claimant` (XUID) name `leader` (XUID) as its fireteam leader?
    pub fn guard(&self, claimant_xuid: &str, leader_xuid: &str) -> bool {
        let Some(broker) = &self.broker else {
            return true;
        };
        let now = now_s();
        let policy_open = self.cfg.join == "open";
        let colocated = self.cfg.colocated_reserve;
        if !policy_open && !colocated && !self.cfg.refuse_same {
            return broker.invited_by(claimant_xuid, leader_xuid, now);
        }
        let claimant = self.source.account(claimant_xuid);
        let leader = self.source.account(leader_xuid);
        let here = if colocated || self.cfg.refuse_same {
            match (&claimant, &leader) {
                (Some(c), Some(l)) if !self.source.already_in_fireteam(c, l) => {
                    self.source.co_located(claimant_xuid, leader_xuid)
                }
                _ => None,
            }
        } else {
            None
        };
        let (why, members): (Option<&'static str>, Option<i64>) =
            if here.is_some() && self.cfg.refuse_same {
                (Some("same_instance"), None)
            } else if broker.invited_by(claimant_xuid, leader_xuid, now) {
                (None, None)
            } else if !policy_open {
                (Some("no_invite"), None)
            } else {
                let (Some(c), Some(l)) = (&claimant, &leader) else {
                    return false;
                };
                let m = self
                    .source
                    .fireteam_size_of(l.account_id, Some(c.account_id));
                (
                    if m < self.cfg.size {
                        None
                    } else {
                        Some("fireteam_full")
                    },
                    Some(m),
                )
            };
        let ok = why.is_none();
        if let (Some(inst), true, Some(c), Some(l)) = (&here, colocated, &claimant, &leader) {
            if ok || !policy_open {
                self.note_colocated_claim(c.account_id, l.account_id, inst, now);
            }
        }
        if policy_open || why == Some("same_instance") {
            let key = (claimant_xuid.to_uppercase(), leader_xuid.to_uppercase());
            let changed = {
                let mut g = self.seen.lock().unwrap_or_else(|p| p.into_inner());
                g.insert(key.clone(), (ok, why)) != Some((ok, why))
            };
            if changed {
                self.line(
                    if ok { "join_open" } else { "join_refused" },
                    vec![
                        ("claimant", json!(key.0)),
                        ("leader", json!(key.1)),
                        ("members", json!(members)),
                        ("size", json!(self.cfg.size)),
                        ("why", json!(why)),
                        ("same_instance", if here.is_some() { json!(true) } else { J::Null }),
                        ("hint", json!("PF2-3 / PF2-10: xdr_fireteam.join=\"open\" (the title's own join is accepted when there is room)")),
                    ],
                );
            }
        }
        ok
    }

    /// `note_colocated_claim`
    fn note_colocated_claim(&self, claimant: u64, leader: u64, inst: &InstFacts, now: f64) {
        let prev = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(claimant, (leader, inst.id, now));
        if prev.map(|p| p.1) != Some(inst.id) {
            self.line(
                "colocated_reserve",
                vec![
                    ("step", json!("claim_noted")),
                    ("claimant", json!(claimant)),
                    ("leader", json!(leader)),
                    ("key", inst.key.to_json()),
                    ("hint", json!("PF2-10: on this console's kind-14 leave the server reserves it into the leader's instance if the leader's console does not")),
                ],
            );
        }
    }

    /// activityhost.LEAVE_LISTENERS: `_on_leave`, `_note_left`, `_colocated_leave`.
    pub fn on_leave(self: &Arc<Self>, left: &Left) {
        let now = now_s();
        let kind14 = left.reason == LeaveReason::LeaveRequest;
        if let (Some(b), true, Some(x)) = (&self.broker, kind14, &left.xuid) {
            b.forget(x, "left the host's instance (kind 14)", Some(left.instance));
        }
        if let Some(a) = left.account_id {
            self.source.note_left(a as u64, now);
        }
        if !self.cfg.colocated_reserve || !kind14 {
            return;
        }
        let Some(aid) = left.account_id.map(|a| a as u64) else {
            return;
        };
        let rec = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&aid)
            .copied();
        let Some((leader, inst, t)) = rec else {
            return;
        };
        if inst != left.instance || now - t > CLAIM_WINDOW_S {
            return;
        }
        let (Some(identity), Some(machine)) = (left.identity, left.machine) else {
            return;
        };
        let wait = self.cfg.colocated_reserve_wait_s;
        self.line(
            "colocated_reserve",
            vec![
                ("step", json!("leave_seen")),
                ("joiner", json!(aid)),
                ("leader", json!(leader)),
                ("machine", json!(crate::broker::hex(&machine))),
                ("claim_age_s", json!(((now - t) * 100.0).round() / 100.0)),
                ("wait_s", json!(wait)),
            ],
        );
        let me = self.clone();
        let host_id = left.host_id;
        let job = async move {
            tokio::time::sleep(Duration::from_secs_f64(wait.max(0.0))).await;
            me.reserve_joiner(inst, host_id, identity, machine, aid, leader, now);
        };
        match &self.rt {
            Some(rt) => {
                rt.spawn(job);
            }
            None => self.line(
                "colocated_reserve",
                vec![("step", json!("skipped")), ("why", json!("no runtime"))],
            ),
        }
    }

    /// `reserve_joiner` (PF2-10): the reservation the leader's kind 12 would make, made as that kind 12 from the leader's link.
    #[allow(clippy::too_many_arguments)]
    pub fn reserve_joiner(
        &self,
        inst: u64,
        host_id: u64,
        identity: [u8; 0x28],
        machine: [u8; 8],
        joiner: u64,
        leader: u64,
        left_t: f64,
    ) -> &'static str {
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&joiner);
        let since = r1(now_s() - left_t);
        let skip = |why: &str| {
            self.line(
                "colocated_reserve",
                vec![
                    ("step", json!("skipped")),
                    ("why", json!(why)),
                    ("joiner", json!(joiner)),
                    ("since_leave_s", json!(since)),
                ],
            )
        };
        let Some(reg) = &self.source.registry else {
            return "instance_gone";
        };
        let Some(facts) = reg.facts_of_instance(inst) else {
            skip("the instance ended");
            return "instance_gone";
        };
        let Some(lead) = facts
            .members
            .iter()
            .find(|m| m.account_id.map(|a| a as u64) == Some(leader))
        else {
            skip("the leader left the instance");
            return "leader_gone";
        };
        if facts.members.iter().any(|m| m.machine == Some(machine)) {
            skip("already a member");
            return "member";
        }
        let sent = reg.synthetic(
            host_id,
            lead.link,
            ClientMsg::ReservePeers {
                identities: vec![JoinIdentity::from_image(&identity)],
            },
            "fireteam_x360 PF2-10: the server's reservation for a co-located Join Fireteam",
        );
        self.line(
            "colocated_reserve",
            vec![
                ("step", json!("reserved")),
                ("joiner", json!(joiner)),
                ("leader", json!(leader)),
                ("requested_by", json!(lead.member_index)),
                ("machine", json!(crate::broker::hex(&machine))),
                ("key", facts.key.to_json()),
                ("host_id", json!(format!("0x{host_id:016X}"))),
                ("membership_queued", json!(sent)),
                ("since_leave_s", json!(since)),
            ],
        );
        "reserved"
    }
}

/// The broker's log callback: `handler` lines with note fireteam_broker, conn "broker" (PF2's detached tag).
pub fn broker_log(log: Logger) -> crate::broker::BrokerLog {
    Arc::new(move |fields: Vec<(&'static str, J)>| {
        let mut f: Vec<(String, J)> = vec![
            ("conn".into(), json!("broker")),
            ("note".into(), json!(BROKER_NOTE)),
        ];
        f.extend(fields.into_iter().map(|(k, v)| (k.to_string(), v)));
        log.write(
            "handler",
            f.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        );
    })
}

/// A minted token for a friend (invite_broker.py token): the broker's secret over that XUID.
pub fn mint(secret: &[u8], xuid: &str) -> Option<String> {
    is_xuid(&xuid.to_uppercase())
        .then(|| crate::broker::make_token(secret, xuid))
        .flatten()
}
