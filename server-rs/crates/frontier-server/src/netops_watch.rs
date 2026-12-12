//! XeniaDestiny handlers/netops_x360.py, the rest of NETOPS-1 / NETOPS-2 (X1, wave 3; NOTES_X1 X1-21): `watch` / `route` /
//! `on_watch_event` / `unwatch` (unit_watch on the console that HOLDS the squad's bubble, re-armed when the authority moves or the
//! console reconnects; events counted only from that console, hits-only copies on every member with hits_from "all") and `unit_set`
//! (typed unit changes on the holder or on every member, one answer when every console replied).
//!
//! The callers are instance features (the raid's clones and Crota's shield), so the API is world events in and instance commands out:
//!   "netops_watch"   {host_id, tag, squad ["BUNDLE", t, i] | "B/T/I" | nodes, bubble, thresholds, shield, ttl_s, poll_ms, hits, hits_from}
//!                    -> Command::Feature "netops_watch_event" [json: the event as the Python's on_event got it + "tag"] into host_id;
//!                    a watch whose tag repeats replaces the old one (the caller re-sends instead of holding a Watch object)
//!   "netops_unwatch" {tag} | {id}
//!   "netops_set"     {host_id, tag, squad | nodes, bubble, targets "holder" | "all", <SET_FIELDS>}
//!                    -> Command::Feature "netops_set_reply" [json {tag, replies {xuid: reply | null}, fallback {xuid | "*": why}}]
//!   "netops_hold"    {host_id, tag, squad | nodes, bubble, targets, <SET_FIELDS but restore>} (X7: `hold` / `Hold.update`): a unit state
//!                    kept applied on the holder (or every member with targets "all"): re-sent when the holder moves, the console
//!                    reconnects (its notice link ids change), a refusal is hold_retry_s old, or the fields change (a repeated tag = update:
//!                    version + 1, a null field removed); every answer -> Command::Feature "netops_hold_applied" [json {tag, id, player,
//!                    version, ok, why_client}] (the Python's on_change)
//!   "netops_release" {tag | id, restore (default true)}: ends the hold; restore = unit_set restore on every console it was applied on
//! The holder is the activity host's (`Registry::holder_xuid`: the instance actor reports who holds which bubble while netops is on).
//! Left out: the agent control file (netops_commands.jsonl: xdr_netops "control", off in every composition), `wipe` (callers publish
//! "netops_kill" per member), the per-console sim-player id map's use beyond `attacker_xuid`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_instance::Command;
use frontier_shell::log::Logger;
use frontier_shell::NoticeHub;
use serde_json::{json, Map, Value as J};

pub const CAP_WATCH: &str = "unit_watch";
pub const CAP_SET: &str = "unit_set";
pub const CAP_HITS: &str = "unit_hits";
pub const SET_FIELDS: [&str; 9] = [
    "immune",
    "except",
    "kinds",
    "health_scale",
    "health",
    "shield",
    "stagger",
    "stagger_row",
    "restore",
];

/// What netops needs of the activity host.
pub trait HostView: Send + Sync {
    fn holder_xuid(&self, host_id: u64, bubble: Option<u8>) -> Option<String>;
    fn member_xuids(&self, host_id: u64) -> Vec<String>;
    fn command(&self, host_id: u64, c: Command) -> bool;
}

impl HostView for frontier_host::HostService {
    fn holder_xuid(&self, host_id: u64, bubble: Option<u8>) -> Option<String> {
        self.registry.holder_xuid(host_id, bubble)
    }
    fn member_xuids(&self, host_id: u64) -> Vec<String> {
        self.registry.member_xuids(host_id)
    }
    fn command(&self, host_id: u64, c: Command) -> bool {
        frontier_host::HostService::command(self, host_id, c)
    }
}

#[derive(Debug, Clone)]
pub struct WatchCfg {
    pub watch_timeout_s: f64,
    pub set_timeout_s: f64,
    pub reroute_s: f64,
    pub poll_ms: i64,
    pub ttl_s: f64,
    pub max_watches: usize,
    pub thresholds: Vec<f64>,
    pub hits_from: String,
    pub log_events: bool,
    pub hold_retry_s: f64,
    pub max_holds: usize,
}

impl WatchCfg {
    pub fn from_settings(s: &Map<String, J>) -> WatchCfg {
        let c = s
            .get("xdr_netops")
            .and_then(J::as_object)
            .cloned()
            .unwrap_or_default();
        let f = |k: &str, d: f64| c.get(k).and_then(J::as_f64).unwrap_or(d);
        WatchCfg {
            watch_timeout_s: f("watch_timeout_s", 8.0),
            set_timeout_s: f("set_timeout_s", 6.0),
            reroute_s: f("reroute_s", 1.0),
            poll_ms: f("poll_ms", 200.0) as i64,
            ttl_s: f("ttl_s", 600.0),
            max_watches: f("max_watches", 32.0) as usize,
            thresholds: c
                .get("default_thresholds")
                .and_then(J::as_array)
                .map(|a| a.iter().filter_map(J::as_f64).collect())
                .unwrap_or_else(|| vec![0.75, 0.5, 0.25]),
            hits_from: c
                .get("hits_from")
                .and_then(J::as_str)
                .unwrap_or("holder")
                .into(),
            log_events: c.get("log_events") != Some(&J::Bool(false)),
            hold_retry_s: f("hold_retry_s", 2.0),
            max_holds: f("max_holds", 16.0) as usize,
        }
    }
}

/// `_squad_key`: ["879F48FA", 1, 28] | [n, 1, 28] | "879F48FA/1/28" -> (bundle, type, index)
pub fn squad_key(v: &J) -> Option<(u32, i64, i64)> {
    let parts: Vec<J> = match v {
        J::String(s) => s.split('/').map(|x| J::from(x.to_string())).collect(),
        J::Array(a) => a.clone(),
        _ => return None,
    };
    if parts.len() != 3 {
        return None;
    }
    let b = match &parts[0] {
        J::String(s) => u64::from_str_radix(s.trim(), 16).ok()?,
        J::Number(n) => n.as_u64()?,
        _ => return None,
    };
    let n = |x: &J| match x {
        J::Number(n) => n.as_i64(),
        J::String(s) => s.trim().parse().ok(),
        _ => None,
    };
    Some(((b & 0xFFFF_FFFF) as u32, n(&parts[1])?, n(&parts[2])?))
}

fn node_hex(v: &J) -> Option<String> {
    match v {
        J::String(s) => u64::from_str_radix(s.trim(), 16)
            .ok()
            .map(|x| format!("{x:08X}")),
        J::Number(n) => n.as_u64().map(|x| format!("{x:08X}")),
        _ => None,
    }
}

/// `_set_fields`: the typed unit_set fields -> the payload (None when malformed).
pub fn set_fields(f: &Map<String, J>) -> Option<Map<String, J>> {
    let mut p = Map::new();
    for (k, v) in f {
        if v.is_null() {
            continue;
        }
        if !SET_FIELDS.contains(&k.as_str()) {
            return None;
        }
        let truthy = |v: &J| match v {
            J::Bool(b) => *b,
            J::Number(n) => n.as_f64() != Some(0.0),
            J::String(s) => !s.is_empty(),
            J::Array(a) => !a.is_empty(),
            J::Object(o) => !o.is_empty(),
            J::Null => false,
        };
        match k.as_str() {
            "immune" | "stagger" | "restore" => {
                p.insert(k.clone(), J::Bool(truthy(v)));
            }
            "except" | "kinds" => {
                let a: Option<Vec<i64>> = v.as_array()?.iter().map(J::as_i64).collect();
                let a: Vec<i64> = a?.into_iter().take(8).collect();
                if a.iter().any(|t| !(0..=31).contains(t)) {
                    return None;
                }
                p.insert(k.clone(), json!(a));
            }
            "health_scale" | "health" | "shield" => {
                p.insert(k.clone(), json!(v.as_f64()?));
            }
            "stagger_row" => {
                p.insert(k.clone(), J::from(node_hex(v)?));
            }
            _ => {}
        }
    }
    let r = |k: &str| p.get(k).and_then(J::as_f64);
    if r("health_scale").is_some_and(|x| !(0.05..=20.0).contains(&x))
        || r("health").is_some_and(|x| !(0.01..=1.0).contains(&x))
        || r("shield").is_some_and(|x| !(0.0..=1.0).contains(&x))
    {
        return None;
    }
    Some(p)
}

/// The target of a watch / set: ({"squad": [...]} | {"nodes": [...]}, the squad text).
fn target(f: &J) -> Option<(Map<String, J>, Option<String>)> {
    let mut t = Map::new();
    if let Some(sq) = f.get("squad").filter(|v| !v.is_null()) {
        let (b, ty, i) = squad_key(sq)?;
        t.insert("squad".into(), json!([format!("{b:08X}"), ty, i]));
        return Some((t, Some(format!("{b:08X}/{ty}/{i}"))));
    }
    let nodes: Vec<String> = f
        .get("nodes")
        .and_then(J::as_array)
        .map(|a| a.iter().filter_map(node_hex).take(32).collect())
        .unwrap_or_default();
    if nodes.is_empty() {
        return None;
    }
    t.insert("nodes".into(), json!(nodes));
    Some((t, None))
}

struct Watch {
    id: String,
    tag: String,
    host_id: u64,
    target: Map<String, J>,
    squad: Option<String>,
    bubble: Option<u8>,
    thresholds: Vec<f64>,
    shield: bool,
    until: f64,
    poll_ms: i64,
    routed_to: Option<String>,
    links: usize,
    status: &'static str,
    hits: bool,
    hits_from_all: bool,
    hits_status: Option<&'static str>,
    hit_members: BTreeMap<String, usize>,
    non_holder: u64,
    /// the status last told to the instance (Command "netops_watch_status" on a change)
    told: &'static str,
}

impl Watch {
    fn payload(&self, now: f64, hits_only: bool) -> Map<String, J> {
        let mut p = Map::new();
        p.insert("id".into(), json!(self.id));
        p.insert("thresholds".into(), json!(self.thresholds));
        p.insert("shield".into(), json!(self.shield));
        p.insert("poll_ms".into(), json!(self.poll_ms));
        p.insert(
            "ttl_s".into(),
            json!((((self.until - now) * 10.0).round() / 10.0).max(5.0)),
        );
        if self.hits && (hits_only || self.hits_status == Some("on")) {
            p.insert("hits".into(), J::Bool(true));
        }
        if hits_only {
            p.insert("hits_only".into(), J::Bool(true));
        }
        p.extend(self.target.clone());
        p
    }
}

/// (notice link ids, version): what a console has applied
type Applied = (Vec<u64>, u64);

/// netops_x360 `Hold` (NETOPS-2): a unit state kept applied.
struct Hold {
    id: String,
    tag: String,
    host_id: u64,
    target: Map<String, J>,
    squad: Option<String>,
    bubble: Option<u8>,
    fields: Map<String, J>,
    version: u64,
    targets_all: bool,
    /// xuid -> (notice link ids, version) applied
    applied: BTreeMap<String, Applied>,
    /// xuid -> time sent
    pending: BTreeMap<String, f64>,
    /// xuid -> (time, why, (link ids, version)) of the last refusal
    failed: BTreeMap<String, (f64, String, Applied)>,
    /// every console it was applied on (release restores there)
    ever: BTreeSet<String>,
    status: &'static str,
}

impl Hold {
    fn describe(&self) -> J {
        json!({"id": self.id, "tag": self.tag, "squad": self.squad, "fields": self.fields, "version": self.version,
               "targets": if self.targets_all { "all" } else { "holder" }, "ever": self.ever,
               "applied": self.applied.iter().map(|(x, (_, v))| (x.clone(), json!(v))).collect::<Map<String, J>>(),
               "pending": self.pending.keys().collect::<Vec<_>>(),
               "failed": self.failed.iter().map(|(x, f)| (x.clone(), json!(f.1))).collect::<Map<String, J>>(),
               "status": self.status})
    }
}

#[derive(Default)]
struct State {
    watches: BTreeMap<String, Watch>,
    next: u64,
    holds: BTreeMap<String, Hold>,
    next_hold: u64,
    /// sim-player id -> XUID (`_note_local_id`)
    local_ids: BTreeMap<String, String>,
}

pub struct Watcher {
    cfg: WatchCfg,
    hub: NoticeHub,
    host: Arc<dyn HostView>,
    log: Logger,
    st: Mutex<State>,
    clock: Box<dyn Fn() -> f64 + Send + Sync>,
}

fn now_s() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl Watcher {
    pub fn new(
        cfg: WatchCfg,
        hub: NoticeHub,
        host: Arc<dyn HostView>,
        log: Logger,
    ) -> Arc<Watcher> {
        let w = Arc::new(Watcher {
            cfg,
            hub: hub.clone(),
            host,
            log,
            st: Mutex::new(State::default()),
            clock: Box::new(now_s),
        });
        let me = Arc::downgrade(&w);
        hub.subscribe(
            CAP_WATCH,
            "netops",
            Some(Arc::new(move |player: &str, msg: &J| {
                if let Some(me) = me.upgrade() {
                    me.on_watch_event(player, msg);
                }
            })),
        );
        w
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn line(&self, what: &str, fields: J) {
        let mut f: Vec<(String, J)> = vec![
            ("note".into(), json!("netops")),
            ("what".into(), json!(what)),
        ];
        if let J::Object(o) = fields {
            f.extend(o);
        }
        self.log.write(
            "handler",
            f.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        );
    }

    /// The re-arming loop (`_loop` -> `reroute_all`), every reroute_s on `rt`; ends with the watcher.
    pub fn spawn_router(self: &Arc<Self>, rt: &tokio::runtime::Handle) {
        let me = Arc::downgrade(self);
        let every = Duration::from_secs_f64(self.cfg.reroute_s.max(0.1));
        rt.spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(m) = me.upgrade() else {
                    return;
                };
                m.reroute_all();
            }
        });
    }

    /// World events "netops_watch" / "netops_unwatch" / "netops_set".
    pub fn on_event(self: &Arc<Self>, topic: &str, f: &J) {
        match topic {
            "netops_watch" => {
                self.watch(f);
            }
            "netops_unwatch" => {
                let key = f
                    .get("id")
                    .or_else(|| f.get("tag"))
                    .and_then(J::as_str)
                    .unwrap_or("")
                    .to_string();
                self.unwatch(&key);
            }
            "netops_set" => {
                self.unit_set(f);
            }
            "netops_hold" => {
                self.hold(f);
            }
            "netops_release" => {
                let key = f
                    .get("id")
                    .or_else(|| f.get("tag"))
                    .and_then(J::as_str)
                    .unwrap_or("")
                    .to_string();
                self.release(&key, f.get("restore") != Some(&J::Bool(false)));
            }
            _ => {}
        }
    }

    /// `watch`. -> the watch id
    pub fn watch(self: &Arc<Self>, f: &J) -> Option<String> {
        let host_id = f.get("host_id").and_then(J::as_u64)?;
        let tag = f.get("tag").and_then(J::as_str).unwrap_or("").to_string();
        let Some((target, squad)) = target(f) else {
            self.line(
                "watch",
                json!({"sent": false, "fallback": "bad_target", "tag": tag}),
            );
            return None;
        };
        let th: Vec<f64> = match f.get("thresholds").and_then(J::as_array) {
            Some(a) => a.iter().filter_map(J::as_f64).take(8).collect(),
            None => self.cfg.thresholds.clone(),
        };
        if th.iter().any(|t| !(0.0..=1.0).contains(t)) {
            self.line(
                "watch",
                json!({"sent": false, "fallback": "bad_thresholds", "thresholds": th}),
            );
            return None;
        }
        if !tag.is_empty() {
            let old: Option<String> = self
                .st()
                .watches
                .values()
                .find(|w| w.tag == tag)
                .map(|w| w.id.clone());
            if let Some(o) = old {
                self.unwatch(&o);
            }
        }
        let now = (self.clock)();
        let id = {
            let mut st = self.st();
            if st.watches.values().filter(|w| w.status != "ended").count() >= self.cfg.max_watches {
                drop(st);
                self.line(
                    "watch",
                    json!({"sent": false, "fallback": "too_many_watches"}),
                );
                return None;
            }
            st.next += 1;
            let id = format!("nw{}", st.next);
            let hits_from = f
                .get("hits_from")
                .and_then(J::as_str)
                .unwrap_or(&self.cfg.hits_from)
                .to_string();
            st.watches.insert(
                id.clone(),
                Watch {
                    id: id.clone(),
                    tag: tag.clone(),
                    host_id,
                    target,
                    squad: squad.clone(),
                    bubble: f.get("bubble").and_then(J::as_u64).map(|b| b as u8),
                    thresholds: th.clone(),
                    shield: f.get("shield") == Some(&J::Bool(true)),
                    until: now + f.get("ttl_s").and_then(J::as_f64).unwrap_or(self.cfg.ttl_s),
                    poll_ms: f
                        .get("poll_ms")
                        .and_then(J::as_i64)
                        .unwrap_or(self.cfg.poll_ms),
                    routed_to: None,
                    links: 0,
                    status: "new",
                    hits: f.get("hits") == Some(&J::Bool(true)),
                    hits_from_all: hits_from == "all",
                    hits_status: None,
                    hit_members: BTreeMap::new(),
                    non_holder: 0,
                    told: "new",
                },
            );
            id
        };
        self.line(
            "watch",
            json!({"id": id, "tag": tag, "host_id": format!("0x{host_id:016X}"), "squad": squad, "bubble": f.get("bubble"),
                   "thresholds": th, "shield": f.get("shield") == Some(&J::Bool(true))}),
        );
        self.route(&id);
        Some(id)
    }

    /// `unwatch` (by id or tag)
    pub fn unwatch(&self, key: &str) -> bool {
        let w = {
            let mut st = self.st();
            let id = st
                .watches
                .values()
                .find(|w| w.id == key || (!w.tag.is_empty() && w.tag == key))
                .map(|w| w.id.clone());
            id.and_then(|i| st.watches.remove(&i))
        };
        let Some(mut w) = w else {
            return false;
        };
        self.disarm(&mut w, "unwatch");
        self.line("unwatch", json!({"id": w.id, "tag": w.tag}));
        true
    }

    fn disarm(&self, w: &mut Watch, why: &str) {
        let (routed, hm) = (w.routed_to.take(), std::mem::take(&mut w.hit_members));
        w.links = 0;
        self.disarm_raw(&w.id, routed, hm, why);
    }

    /// `_disarm`: unit_unwatch to the routed console and every hits-only copy (called without the state lock)
    fn disarm_raw(
        &self,
        id: &str,
        routed: Option<String>,
        hit_members: BTreeMap<String, usize>,
        why: &str,
    ) {
        let mut p = Map::new();
        p.insert("id".into(), json!(id));
        if let Some(x) = &routed {
            if self.hub.connections(x) > 0 {
                self.hub.request(
                    x,
                    "unit_unwatch",
                    Some(p.clone()),
                    None,
                    Duration::from_secs(1),
                );
            }
        }
        for x in hit_members.keys() {
            if Some(x) != routed.as_ref() && self.hub.connections(x) > 0 {
                self.hub.request(
                    x,
                    "unit_unwatch",
                    Some(p.clone()),
                    None,
                    Duration::from_secs(1),
                );
            }
        }
        self.line(
            "watch_disarm",
            json!({"id": id, "player": routed, "why": why}),
        );
    }

    /// `route`, then the instance is told the watch's status when it changed (the caller's `w.status`: its fallback decision).
    pub fn route(self: &Arc<Self>, id: &str) -> &'static str {
        let r = self.route_inner(id);
        self.tell(id);
        r
    }

    /// Command "netops_watch_status" {tag, id, status} into the instance when the status changed since the last one told.
    fn tell(&self, id: &str) {
        let msg = {
            let mut st = self.st();
            let Some(w) = st.watches.get_mut(id) else {
                return;
            };
            if w.status == w.told {
                return;
            }
            w.told = w.status;
            (
                w.host_id,
                json!({"tag": w.tag, "id": w.id, "status": w.status}),
            )
        };
        self.host.command(
            msg.0,
            Command::Feature {
                name: "netops_watch_status".into(),
                args: vec![msg.1.to_string()],
            },
        );
    }

    /// `route`: (re)arm on the console holding the bubble now. -> the status
    fn route_inner(self: &Arc<Self>, id: &str) -> &'static str {
        let now = (self.clock)();
        let mut st = self.st();
        let Some(w) = st.watches.get_mut(id) else {
            return "ended";
        };
        if now >= w.until {
            if w.status != "ended" {
                let mut ww = st.watches.remove(id).expect("present");
                drop(st);
                self.disarm(&mut ww, "ttl");
            }
            return "ended";
        }
        let holder = self.host.holder_xuid(w.host_id, w.bubble);
        let Some(holder) = holder else {
            w.status = "no_holder";
            if w.routed_to.is_some() {
                let (r, hm) = (w.routed_to.take(), std::mem::take(&mut w.hit_members));
                w.links = 0;
                drop(st);
                self.disarm_raw(id, r, hm, "no holder");
            }
            return "no_holder";
        };
        let links = self.hub.connections(&holder);
        if Some(&holder) == w.routed_to.as_ref()
            && w.links == links
            && matches!(w.status, "armed" | "arming")
        {
            drop(st);
            self.route_hits(id);
            return "armed";
        }
        if w.routed_to.as_ref().is_some_and(|r| *r != holder) {
            let (r, hm) = (w.routed_to.take(), std::mem::take(&mut w.hit_members));
            w.links = 0;
            drop(st);
            self.disarm_raw(id, r, hm, &format!("holder moved to {holder}"));
            st = self.st();
        }
        let Some(w) = st.watches.get_mut(id) else {
            return "ended";
        };
        if links == 0 {
            w.status = "no_link";
            return "no_link";
        }
        let caps = self.hub.caps(&holder);
        if !caps.iter().any(|c| c == CAP_WATCH) {
            w.status = "no_cap";
            return "no_cap";
        }
        if w.hits {
            w.hits_status = Some(if caps.iter().any(|c| c == CAP_HITS) {
                "on"
            } else {
                "no_cap"
            });
        }
        w.routed_to = Some(holder.clone());
        w.links = links;
        w.status = "arming";
        let payload = w.payload(now, false);
        let bubble = w.bubble;
        let hits_status = w.hits_status;
        drop(st);
        let me = Arc::downgrade(self);
        let (wid, h2) = (id.to_string(), holder.clone());
        let cb: frontier_shell::notice_hub::ReplyFn = Box::new(move |msg: Option<J>| {
            let Some(me) = me.upgrade() else {
                return;
            };
            let m = msg.clone().unwrap_or(J::Null);
            me.note_local_id(&h2, m.get("local_id"));
            let ok = m.get("ok") == Some(&J::Bool(true));
            {
                let mut st = me.st();
                if let Some(w) = st.watches.get_mut(&wid) {
                    if w.routed_to.as_deref() == Some(&h2) {
                        if ok {
                            w.status = "armed";
                        } else {
                            w.status = "refused";
                            w.links = 0;
                        }
                    }
                }
            }
            me.tell(&wid);
            me.line(
                "watch_armed",
                json!({"id": wid, "player": h2, "ok": ok,
                       "why_client": if msg.is_some() { m.get("why").cloned().unwrap_or(J::Null) } else { json!("no answer (timeout)") },
                       "squad_found": m.get("squad_found"), "alive": m.get("alive"),
                       "units": m.get("units").and_then(J::as_array).map_or(0, Vec::len), "local": m.get("local")}),
            );
        });
        let req = self.hub.request(
            &holder,
            CAP_WATCH,
            Some(payload),
            Some(cb),
            Duration::from_secs_f64(self.cfg.watch_timeout_s),
        );
        self.line(
            "watch_route",
            json!({"id": id, "player": holder, "bubble": bubble, "req": req, "hits": hits_status}),
        );
        if req == 0 {
            if let Some(w) = self.st().watches.get_mut(id) {
                w.status = "no_link";
                w.routed_to = None;
                w.links = 0;
            }
            return "no_link";
        }
        if let Some(w) = self.st().watches.get_mut(id) {
            w.hit_members.remove(&holder);
        }
        self.route_hits(id);
        "arming"
    }

    fn note_local_id(&self, player: &str, lid: Option<&J>) {
        let lid = lid.and_then(J::as_str).unwrap_or("").to_uppercase();
        if !player.is_empty()
            && lid.len() == 16
            && !lid.trim_start_matches('0').is_empty()
            && lid != "F".repeat(16)
        {
            self.st().local_ids.insert(lid, player.to_string());
        }
    }

    /// `_route_hits`: hits_from "all" -> a hits-only copy on every other live member with the cap.
    fn route_hits(self: &Arc<Self>, id: &str) {
        let (host_id, routed, have) = {
            let st = self.st();
            let Some(w) = st.watches.get(id) else {
                return;
            };
            if !w.hits || !w.hits_from_all || !matches!(w.status, "armed" | "arming") {
                return;
            }
            (w.host_id, w.routed_to.clone(), w.hit_members.clone())
        };
        let mut want: BTreeMap<String, usize> = BTreeMap::new();
        for x in self.host.member_xuids(host_id) {
            let n = self.hub.connections(&x);
            if Some(&x) != routed.as_ref()
                && n > 0
                && self.hub.caps(&x).iter().any(|c| c == CAP_HITS)
            {
                want.insert(x, n);
            }
        }
        let mut p = Map::new();
        p.insert("id".into(), json!(id));
        for x in have.keys() {
            if !want.contains_key(x) && self.hub.connections(x) > 0 {
                self.hub.request(
                    x,
                    "unit_unwatch",
                    Some(p.clone()),
                    None,
                    Duration::from_secs(1),
                );
            }
        }
        let now = (self.clock)();
        for (x, n) in &want {
            if have.get(x) == Some(n) {
                continue;
            }
            let payload = {
                let mut st = self.st();
                let Some(w) = st.watches.get_mut(id) else {
                    return;
                };
                w.hit_members.insert(x.clone(), *n);
                w.payload(now, true)
            };
            let me = Arc::downgrade(self);
            let (wid, x2) = (id.to_string(), x.clone());
            let cb: frontier_shell::notice_hub::ReplyFn = Box::new(move |msg: Option<J>| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                let m = msg.unwrap_or(J::Null);
                me.note_local_id(&x2, m.get("local_id"));
                let ok = m.get("ok") == Some(&J::Bool(true));
                me.line(
                    "watch_hits_armed",
                    json!({"id": wid, "player": x2, "ok": ok, "why_client": m.get("why")}),
                );
                if !ok {
                    if let Some(w) = me.st().watches.get_mut(&wid) {
                        w.hit_members.remove(&x2);
                    }
                }
            });
            self.hub.request(
                x,
                CAP_WATCH,
                Some(payload),
                Some(cb),
                Duration::from_secs_f64(self.cfg.watch_timeout_s),
            );
            self.line("watch_hits_route", json!({"id": id, "player": x}));
        }
        if let Some(w) = self.st().watches.get_mut(id) {
            w.hit_members.retain(|k, _| want.contains_key(k));
        }
    }

    /// `reroute_all`: every watch, then every hold
    pub fn reroute_all(self: &Arc<Self>) {
        let ids: Vec<String> = self.st().watches.keys().cloned().collect();
        for id in ids {
            self.route(&id);
        }
        let ids: Vec<String> = self.st().holds.keys().cloned().collect();
        for id in ids {
            self.route_hold(&id);
        }
    }

    /// `hold` (a new tag) / `Hold.update` (a tag already held: the fields merged, a null one removed, version + 1). -> the hold id
    pub fn hold(self: &Arc<Self>, f: &J) -> Option<String> {
        let tag = f.get("tag").and_then(J::as_str).unwrap_or("").to_string();
        let raw: Map<String, J> = f
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, _)| SET_FIELDS.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let p = set_fields(&raw);
        let existing = (!tag.is_empty())
            .then(|| {
                self.st()
                    .holds
                    .values()
                    .find(|h| h.tag == tag)
                    .map(|h| h.id.clone())
            })
            .flatten();
        if let Some(id) = existing {
            // Hold.update
            let p = p?;
            let (fields, version) = {
                let mut st = self.st();
                let h = st.holds.get_mut(&id)?;
                h.fields.extend(p);
                for (k, v) in &raw {
                    if v.is_null() {
                        h.fields.remove(k);
                    }
                }
                h.version += 1;
                h.pending.clear();
                (h.fields.clone(), h.version)
            };
            self.line(
                "hold_update",
                json!({"id": id, "tag": tag, "fields": fields, "version": version}),
            );
            self.route_hold(&id);
            return Some(id);
        }
        let host_id = f.get("host_id").and_then(J::as_u64);
        let tgt = target(f);
        let (Some(host_id), Some(p), Some((target, squad))) = (host_id, p, tgt) else {
            self.line(
                "hold",
                json!({"sent": false, "fallback": "bad", "tag": tag}),
            );
            return None;
        };
        if p.is_empty() || p.contains_key("restore") {
            self.line(
                "hold",
                json!({"sent": false, "fallback": "bad", "tag": tag}),
            );
            return None;
        }
        let id = {
            let mut st = self.st();
            if st.holds.len() >= self.cfg.max_holds {
                drop(st);
                self.line(
                    "hold",
                    json!({"sent": false, "fallback": "too_many_holds", "tag": tag}),
                );
                return None;
            }
            st.next_hold += 1;
            let id = format!("nh{}", st.next_hold);
            st.holds.insert(
                id.clone(),
                Hold {
                    id: id.clone(),
                    tag: tag.clone(),
                    host_id,
                    target,
                    squad: squad.clone(),
                    bubble: f.get("bubble").and_then(J::as_u64).map(|b| b as u8),
                    fields: p.clone(),
                    version: 1,
                    targets_all: f.get("targets").and_then(J::as_str) == Some("all"),
                    applied: BTreeMap::new(),
                    pending: BTreeMap::new(),
                    failed: BTreeMap::new(),
                    ever: BTreeSet::new(),
                    status: "new",
                },
            );
            id
        };
        self.line(
            "hold",
            json!({"id": id, "tag": tag, "squad": squad, "fields": p}),
        );
        self.route_hold(&id);
        Some(id)
    }

    /// `release` (by id or tag): restore on every console the hold was applied on.
    pub fn release(&self, key: &str, restore: bool) -> bool {
        let h = {
            let mut st = self.st();
            let id = st
                .holds
                .values()
                .find(|h| h.id == key || (!h.tag.is_empty() && h.tag == key))
                .map(|h| h.id.clone());
            id.and_then(|i| st.holds.remove(&i))
        };
        let Some(h) = h else {
            return false;
        };
        let done: BTreeSet<String> = h
            .applied
            .keys()
            .cloned()
            .chain(h.ever.iter().cloned())
            .collect();
        if restore {
            let mut p = h.target.clone();
            p.insert("restore".into(), J::Bool(true));
            for x in &done {
                if self.hub.connections(x) > 0 && self.hub.caps(x).iter().any(|c| c == CAP_SET) {
                    self.hub.request(
                        x,
                        CAP_SET,
                        Some(p.clone()),
                        None,
                        Duration::from_secs_f64(self.cfg.set_timeout_s),
                    );
                }
            }
        }
        self.line(
            "release",
            json!({"id": h.id, "tag": h.tag, "restored": if restore { done.into_iter().collect::<Vec<_>>() } else { Vec::new() }}),
        );
        true
    }

    /// The holds' descriptions (`status`'s "holds").
    pub fn holds(&self) -> Vec<J> {
        self.st().holds.values().map(Hold::describe).collect()
    }

    /// `route_hold`: sends the hold's fields to each target console whose applied state is not the current one.
    pub fn route_hold(self: &Arc<Self>, id: &str) {
        let now = (self.clock)();
        let (host_id, bubble, all) = {
            let st = self.st();
            let Some(h) = st.holds.get(id) else {
                return;
            };
            (h.host_id, h.bubble, h.targets_all)
        };
        let members: Vec<String> = if all {
            self.host.member_xuids(host_id)
        } else {
            self.host.holder_xuid(host_id, bubble).into_iter().collect()
        };
        let mut todo: Vec<(String, Vec<u64>, u64)> = Vec::new();
        let payload = {
            let mut st = self.st();
            let Some(h) = st.holds.get_mut(id) else {
                return;
            };
            h.applied.retain(|x, _| members.contains(x));
            for x in &members {
                if self.hub.connections(x) == 0 || !self.hub.caps(x).iter().any(|c| c == CAP_SET) {
                    continue;
                }
                let lids = self.hub.link_ids(x);
                let cur = (lids.clone(), h.version);
                if h.applied.get(x) == Some(&cur) {
                    continue;
                }
                if h.pending
                    .get(x)
                    .is_some_and(|t| now - t < self.cfg.set_timeout_s + 1.0)
                {
                    continue;
                }
                if h.failed
                    .get(x)
                    .is_some_and(|f| f.2 == cur && now - f.0 < self.cfg.hold_retry_s)
                {
                    continue;
                }
                h.pending.insert(x.clone(), now);
                todo.push((x.clone(), lids, h.version));
            }
            h.status = "holding";
            let mut p = h.target.clone();
            p.extend(h.fields.clone());
            p
        };
        for (x, lids, ver) in todo {
            let me = Arc::downgrade(self);
            let (hid, x2) = (id.to_string(), x.clone());
            let cb: frontier_shell::notice_hub::ReplyFn = Box::new(move |msg: Option<J>| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                let ok = msg
                    .as_ref()
                    .is_some_and(|m| m.get("ok") == Some(&J::Bool(true)));
                let why = msg.as_ref().and_then(|m| m.get("why")).cloned();
                let tell = {
                    let mut st = me.st();
                    st.holds.get_mut(&hid).map(|h| {
                        h.pending.remove(&x2);
                        if ok {
                            h.applied.insert(x2.clone(), (lids.clone(), ver));
                            h.ever.insert(x2.clone());
                            h.failed.remove(&x2);
                        } else {
                            let w = why
                                .as_ref()
                                .and_then(J::as_str)
                                .unwrap_or("no answer")
                                .to_string();
                            h.failed
                                .insert(x2.clone(), ((me.clock)(), w, (lids.clone(), ver)));
                        }
                        (h.host_id, h.tag.clone())
                    })
                };
                me.line(
                    "hold_applied",
                    json!({"id": hid, "player": x2, "version": ver, "ok": ok, "why_client": why}),
                );
                if let Some((host_id, tag)) = tell {
                    me.host.command(
                        host_id,
                        Command::Feature {
                            name: "netops_hold_applied".into(),
                            args: vec![json!({"tag": tag, "id": hid, "player": x2, "version": ver, "ok": ok,
                                              "why_client": why})
                            .to_string()],
                        },
                    );
                }
            });
            let req = self.hub.request(
                &x,
                CAP_SET,
                Some(payload.clone()),
                Some(cb),
                Duration::from_secs_f64(self.cfg.set_timeout_s),
            );
            if req == 0 {
                if let Some(h) = self.st().holds.get_mut(id) {
                    h.pending.remove(&x);
                }
            }
            self.line(
                "hold_send",
                json!({"id": id, "player": x, "version": ver, "req": req}),
            );
        }
    }

    /// `on_watch_event`: a console's unit_watch event; accepted only from the console the watch is routed to (or a hits-only copy's
    /// hit); -> Command "netops_watch_event" into the instance.
    pub fn on_watch_event(&self, player: &str, msg: &J) {
        let wid = msg.get("id").and_then(J::as_str).unwrap_or("").to_string();
        let kind = msg
            .get("kind")
            .and_then(J::as_str)
            .unwrap_or("")
            .to_string();
        let (host_id, tag, squad, routed) = {
            let mut st = self.st();
            let Some(w) = st.watches.get_mut(&wid) else {
                drop(st);
                self.line("watch_event", json!({"id": wid, "player": player, "accepted": false, "why": "no such watch", "kind": kind}));
                return;
            };
            let hit_copy = kind == "hit"
                && w.routed_to.as_deref() != Some(player)
                && w.hit_members.contains_key(player);
            if !hit_copy && w.routed_to.as_deref() != Some(player) {
                w.non_holder += 1;
                let r = w.routed_to.clone();
                drop(st);
                self.line(
                    "watch_event",
                    json!({"id": wid, "player": player, "accepted": false, "why": format!("not the holder ({})", r.unwrap_or_else(|| "None".into())),
                           "kind": kind, "fraction": msg.get("fraction"), "local": msg.get("local")}),
                );
                return;
            }
            if kind == "expired" {
                w.status = "ended";
            } else if kind == "ended" {
                w.status = "refused";
            }
            (
                w.host_id,
                w.tag.clone(),
                w.squad.clone(),
                w.routed_to.clone(),
            )
        };
        let mut ev = Map::new();
        for k in [
            "kind",
            "node",
            "actor",
            "object",
            "fraction",
            "crossed",
            "dir",
            "health",
            "health_max",
            "shield",
            "local",
            "flags",
            "t",
        ] {
            ev.insert(k.into(), msg.get(k).cloned().unwrap_or(J::Null));
        }
        ev.insert("id".into(), json!(wid));
        ev.insert("tag".into(), json!(tag));
        ev.insert("holder".into(), json!(player));
        ev.insert("squad".into(), json!(squad));
        if kind == "hit" || kind == "hits_dropped" {
            self.note_local_id(player, msg.get("local_id"));
            for k in [
                "type",
                "damage",
                "attacker",
                "attacker_obj",
                "attacker_local",
                "local_id",
                "shared",
                "row_scale",
                "window_hits",
                "seq",
                "lost",
                "n",
                "info20",
            ] {
                if let Some(v) = msg.get(k) {
                    ev.insert(k.into(), v.clone());
                }
            }
            if let Some(v) = msg.get("flags") {
                ev.insert("hit_flags".into(), v.clone());
            }
            ev.insert("from".into(), json!(player));
            ev.insert(
                "from_holder".into(),
                json!(routed.as_deref() == Some(player)),
            );
            let att = msg
                .get("attacker")
                .and_then(J::as_str)
                .unwrap_or("")
                .to_uppercase();
            let ax = if msg.get("attacker_local") == Some(&J::Bool(true)) {
                Some(player.to_string())
            } else {
                self.st().local_ids.get(&att).cloned()
            };
            ev.insert("attacker_xuid".into(), json!(ax));
        }
        if self.cfg.log_events && kind != "hit" {
            self.line(
                "watch_event",
                json!({"id": wid, "player": player, "accepted": true, "kind": kind, "node": msg.get("node"), "fraction": msg.get("fraction"),
                       "crossed": msg.get("crossed"), "health": msg.get("health"), "shield": msg.get("shield")}),
            );
        }
        self.host.command(
            host_id,
            Command::Feature {
                name: "netops_watch_event".into(),
                args: vec![J::Object(ev).to_string()],
            },
        );
    }

    /// `unit_set` -> the answer once every console replied: Command "netops_set_reply" into the instance.
    pub fn unit_set(self: &Arc<Self>, f: &J) {
        let host_id = f.get("host_id").and_then(J::as_u64).unwrap_or(0);
        let tag = f.get("tag").and_then(J::as_str).unwrap_or("").to_string();
        let fields: Map<String, J> = f
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, _)| SET_FIELDS.contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let targets = f
            .get("targets")
            .and_then(J::as_str)
            .unwrap_or("holder")
            .to_string();
        let reply = |me: &Self, replies: Map<String, J>, fallback: Map<String, J>| {
            me.host.command(
                host_id,
                Command::Feature {
                    name: "netops_set_reply".into(),
                    args: vec![
                        json!({"tag": tag, "replies": replies, "fallback": fallback}).to_string(),
                    ],
                },
            );
        };
        let payload = set_fields(&fields).filter(|p| !p.is_empty());
        let tgt = target(f);
        let why = match (&payload, &tgt) {
            (None, _) => Some("bad_fields"),
            (_, None) => Some("bad_target"),
            _ => None,
        };
        if let Some(why) = why {
            self.line(
                "unit_set",
                json!({"sent": false, "fallback": why, "fields": fields}),
            );
            let mut fb = Map::new();
            fb.insert("*".into(), json!(why));
            reply(self, Map::new(), fb);
            return;
        }
        let (Some(payload), Some((tgt, squad))) = (payload, tgt) else {
            return;
        };
        let mut fallback = Map::new();
        let xs: Vec<String> = if targets == "holder" {
            let h = self.host.holder_xuid(
                host_id,
                f.get("bubble").and_then(J::as_u64).map(|b| b as u8),
            );
            if h.is_none() {
                fallback.insert("*".into(), json!("no_holder"));
            }
            h.into_iter().collect()
        } else {
            self.host.member_xuids(host_id)
        };
        let mut req_payload = tgt;
        req_payload.extend(payload.clone());
        struct Pending {
            n: usize,
            armed: bool,
            fired: bool,
            replies: Map<String, J>,
            fallback: Map<String, J>,
        }
        let pend = Arc::new(Mutex::new(Pending {
            n: 0,
            armed: false,
            fired: false,
            replies: Map::new(),
            fallback: Map::new(),
        }));
        let finish = {
            let me = Arc::downgrade(self);
            let pend = pend.clone();
            let tag = tag.clone();
            Arc::new(move || {
                let Some(me) = me.upgrade() else {
                    return;
                };
                let (replies, fallback) = {
                    let mut p = pend.lock().unwrap_or_else(|x| x.into_inner());
                    if p.fired || !p.armed || p.n > 0 {
                        return;
                    }
                    p.fired = true;
                    (p.replies.clone(), p.fallback.clone())
                };
                let ok: Map<String, J> = replies
                    .iter()
                    .map(|(x, r)| (x.clone(), json!(r.get("ok") == Some(&J::Bool(true)))))
                    .collect();
                me.line(
                    "unit_set_result",
                    json!({"tag": tag, "ok": ok, "fallback": fallback}),
                );
                me.host.command(
                    host_id,
                    Command::Feature {
                        name: "netops_set_reply".into(),
                        args: vec![
                            json!({"tag": tag, "replies": replies, "fallback": fallback})
                                .to_string(),
                        ],
                    },
                );
            })
        };
        let mut sent: Vec<String> = Vec::new();
        for x in xs {
            if self.hub.connections(&x) == 0 {
                fallback.insert(x, json!("no_link"));
                continue;
            }
            if !self.hub.caps(&x).iter().any(|c| c == CAP_SET) {
                fallback.insert(x, json!("no_cap"));
                continue;
            }
            pend.lock().unwrap_or_else(|p| p.into_inner()).n += 1;
            let (p2, f2, x2) = (pend.clone(), finish.clone(), x.clone());
            let cb: frontier_shell::notice_hub::ReplyFn = Box::new(move |msg: Option<J>| {
                {
                    let mut p = p2.lock().unwrap_or_else(|e| e.into_inner());
                    p.replies.insert(x2, msg.unwrap_or(J::Null));
                    p.n -= 1;
                }
                f2();
            });
            let req = self.hub.request(
                &x,
                CAP_SET,
                Some(req_payload.clone()),
                Some(cb),
                Duration::from_secs_f64(self.cfg.set_timeout_s),
            );
            if req != 0 {
                sent.push(x);
            } else {
                pend.lock().unwrap_or_else(|p| p.into_inner()).n -= 1;
                fallback.insert(x, json!("no_link"));
            }
        }
        {
            let mut p = pend.lock().unwrap_or_else(|e| e.into_inner());
            p.armed = true;
            p.fallback = fallback.clone();
        }
        self.line(
            "unit_set",
            json!({"tag": tag, "targets": targets, "squad": squad, "sent": sent, "fallback": fallback, "fields": payload}),
        );
        finish();
    }
}

/// Subscribes the watcher to its world events.
pub fn route(
    bus: &frontier_actor::EventBus<frontier_instance::WorldEvent>,
    w: Arc<Watcher>,
) -> frontier_actor::Subscription {
    let r = frontier_actor::Recipient::from_sink(
        "netops_watch",
        move |ev: frontier_instance::WorldEvent| {
            if let frontier_instance::WorldEvent::Custom {
                topic,
                data: frontier_instance::Record::Other(o),
            } = &ev
            {
                if let Some(f) = o.0.downcast_ref::<J>() {
                    w.on_event(topic, f);
                }
            }
        },
    );
    bus.subscribe_filtered(r, |ev| {
        matches!(ev, frontier_instance::WorldEvent::Custom { topic, .. }
            if topic == "netops_watch" || topic == "netops_unwatch" || topic == "netops_set"
                || topic == "netops_hold" || topic == "netops_release")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_fields_as_the_pythons() {
        let f = |v: J| set_fields(v.as_object().unwrap());
        assert_eq!(
            f(json!({"immune": 1, "except": [4], "stagger_row": "abc", "health": null})),
            Some(
                json!({"immune": true, "except": [4], "stagger_row": "00000ABC"})
                    .as_object()
                    .unwrap()
                    .clone()
            )
        );
        assert_eq!(f(json!({"except": [32]})), None);
        assert_eq!(f(json!({"health_scale": 30.0})), None);
        assert_eq!(f(json!({"health": 0.0})), None);
        assert_eq!(f(json!({"bogus": 1})), None);
        assert_eq!(
            squad_key(&json!("879f48fa/1/28")),
            Some((0x879F48FA, 1, 28))
        );
        assert_eq!(
            squad_key(&json!(["879F48FA", 1, 28])),
            Some((0x879F48FA, 1, 28))
        );
        assert_eq!(squad_key(&json!(["x", 1])), None);
    }
}
