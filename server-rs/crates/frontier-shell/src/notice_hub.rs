//! The notice hub core (XeniaDestiny/server/handlers/notice_x360.py `Hub`, PT2-A / PT5-E / NT): what other services use to
//! talk to a player's Xenia. The shell's notice port (notice.rs) owns the connections, the SRX1 binding, the hello and the
//! per-player registry ([`NoticeConns`]); this hub is the [`NoticeRouter`] behind it plus the Rust API:
//!
//! - [`NoticeHub::send`] any message with a `type` (markers, prompt, ghost_light, ...: wave 3's content),
//!   [`NoticeHub::show`] / [`NoticeHub::cancel`] the notice band, under the NT policy (`bap-gateway.xdr_notice_policy`:
//!   absent = every notice a banner; on = SHIP_POLICY: world banners, action / loss / reward briefs that never replace a live
//!   banner, status / rule notices not sent),
//! - [`NoticeHub::request`] `{"type": kind, "req": n, ...}` whose first reply from a connection OF THAT PLAYER goes to the
//!   callback (None after the timeout; SECURITY_AUDIT B2: replies from other players' connections are refused),
//! - [`NoticeHub::subscribe`] client events `{"event": kind, ...}` -> `fn(player, msg)`,
//! - the admin test channel (`xdr_notice.admin: true`; never on a gateway-bound connection or with require_identity).
//!
//! Lines are `handler` lines with conn "hub", note "notice", as the Python's (PF2 logtag "hub"). Nothing here blocks:
//! sends are the connections' bounded queues, timers are tasks on the runtime the hub was made on.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::{json, Map, Value};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::config::{truthy, Settings};
use crate::fields;
use crate::log::{Fields, Logger};
use crate::notice::{NoticeConn, NoticeConns};
use crate::services::NoticeRouter;

pub const CLASSES: [&str; 6] = ["world", "action", "loss", "reward", "status", "rule"];

/// notice_x360.py CLASS_RULES: (id or "prefix*", title prefix, class, the brief form's sub mode). First match wins.
const CLASS_RULES: &[(&str, Option<&str>, &str, &str)] = &[
    ("armed", None, "world", "keep"),
    ("arrive", None, "world", "keep"),
    ("back", None, "world", "keep"),
    ("leave", None, "world", "keep"),
    ("slain", None, "world", "keep"),
    ("raid_clones", None, "world", "keep"),
    ("raid_shield", None, "world", "keep"),
    ("cancel", None, "world", "keep"),
    ("beacon", Some("ENTERING "), "world", "keep"),
    ("beacon", Some("LEAVING "), "world", "keep"),
    ("beacon", None, "action", "keep"),
    ("fireteam_*", None, "action", "short"),
    ("cosmo_defend_info*", None, "status", "short"),
    ("cosmo_defend*", None, "world", "keep"),
    ("crucible_lobby", None, "world", "keep"),
    ("admin", None, "world", "keep"),
    ("join_watchdog", None, "world", "keep"),
    ("regroup", None, "world", "keep"),
    ("venus_off", None, "world", "keep"),
    ("roster_invite", Some("INVITE ACCEPTED"), "world", "keep"),
    ("roster_invite", None, "action", "keep"),
    ("econ_refuse_*", None, "action", "short"),
    ("prog_cost", Some("NEED "), "action", "drop"),
    ("prog_cost", Some("UPGRADED"), "status", "drop"),
    ("postmaster", None, "loss", "keep"),
    ("loot_lost", None, "loss", "keep"),
    ("econ_cap_*", None, "loss", "drop"),
    ("mission_rewards", None, "reward", "keep"),
    ("crucible_rewards", None, "reward", "keep"),
    ("econ_rank", None, "reward", "drop"),
    ("econ_component_*", None, "reward", "keep"),
    ("prog_subclass_*", None, "reward", "drop"),
    ("prog_gear_ready", None, "status", "drop"),
    ("fr2_gear_buy", None, "status", "drop"),
    ("fr2_gear_level", None, "rule", "drop"),
    ("prog_ability_*", None, "rule", "drop"),
];

fn id_match(pattern: &str, nid: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(p) => nid.starts_with(p),
        None => nid == pattern,
    }
}

/// notice_x360.py `classify`: (class or None, the brief's sub mode).
pub fn classify(
    nid: &str,
    title: &str,
    cls: Option<&str>,
    overrides: Option<&Map<String, Value>>,
) -> (Option<String>, &'static str) {
    if let Some(c) = cls.filter(|c| CLASSES.contains(c)) {
        return (Some(c.to_string()), "short");
    }
    if let Some(o) = overrides {
        let mut pats: Vec<(&String, &Value)> = o.iter().collect();
        pats.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        for (pat, cl) in pats {
            if let Some(c) = cl.as_str().filter(|c| CLASSES.contains(c)) {
                if id_match(pat, nid) {
                    return (Some(c.to_string()), "short");
                }
            }
        }
    }
    let tu = title.to_uppercase();
    for (pat, prefix, cl, sub) in CLASS_RULES {
        if id_match(pat, nid) && prefix.is_none_or(|p| tu.starts_with(p)) {
            return (Some((*cl).to_string()), sub);
        }
    }
    (None, "short")
}

/// notice_x360.py `policy_config`: SHIP_POLICY merged with `xdr_notice_policy`, or None (the old behaviour).
pub fn policy_config(bap: Option<&Map<String, Value>>) -> Option<Map<String, Value>> {
    let raw = bap?.get("xdr_notice_policy")?;
    let raw = match raw {
        Value::Bool(true) => json!({"on": true}),
        other => other.clone(),
    };
    let Value::Object(raw) = raw else { return None };
    if raw.is_empty() || !raw.get("on").is_none_or(truthy) {
        return None;
    }
    let mut pol = json!({
        "forms": {"world": "banner", "action": "brief", "loss": "brief", "reward": "brief", "status": "none", "rule": "none"},
        "brief_ttl_s": {"action": 3.0, "loss": 5.0, "reward": 6.0},
        "brief_sub_chars": 56, "defer_max_s": 30.0, "protect_banner": true, "default_class": "world", "classes": {},
    });
    let Value::Object(p) = &mut pol else {
        return None;
    };
    for (k, v) in raw {
        match (k.as_str(), &v) {
            ("forms" | "classes", Value::Object(m)) => {
                if let Some(Value::Object(t)) = p.get_mut(&k) {
                    t.extend(m.clone());
                }
            }
            ("brief_ttl_s", Value::Object(m)) => {
                let mut base = p
                    .get("brief_ttl_s")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                base.extend(m.clone());
                p.insert(k, Value::Object(base));
            }
            ("on", _) => {}
            _ => {
                p.insert(k, v);
            }
        }
    }
    p.insert("on".into(), Value::Bool(true));
    Some(p.clone())
}

/// notice_x360.py `short_sub`.
pub fn short_sub(sub: &str, chars: usize) -> String {
    let s = sub.trim();
    let len = |x: &str| x.chars().count();
    if s.is_empty() || len(s) <= chars {
        return s.to_string();
    }
    let first = s.split(". ").next().unwrap_or("").trim_end_matches('.');
    if len(first) <= chars {
        return first.to_string();
    }
    for sep in [": ", " - ", " ("] {
        let head = first.split(sep).next().unwrap_or("").trim();
        if head != first && len(head) <= chars {
            return head.to_string();
        }
    }
    String::new()
}

/// A request's answer: the reply line, or None after the timeout. Runs on a connection's reader or a timer task.
pub type ReplyFn = Box<dyn FnOnce(Option<Value>) + Send>;
/// A client event subscriber: (player, event line). Must not block.
pub type EventFn = Arc<dyn Fn(&str, &Value) + Send + Sync>;

#[derive(Default)]
struct PolicyState {
    /// player -> (id, until) of the last banner sent
    banner: HashMap<String, (String, Instant)>,
    /// player -> [(deadline, brief)] waiting for a banner's end
    deferred: HashMap<String, Vec<(Instant, Value)>>,
    /// players with a flush timer armed (generation per player, so a replaced timer does nothing)
    timers: HashMap<String, u64>,
}

#[derive(Default)]
pub struct HubCounts {
    pub show: AtomicU64,
    pub cancel: AtomicU64,
    pub request: AtomicU64,
    pub reply: AtomicU64,
    pub reply_late: AtomicU64,
    pub reply_foreign: AtomicU64,
    pub request_timeout: AtomicU64,
    pub event: AtomicU64,
    pub event_unrouted: AtomicU64,
    pub bad_line: AtomicU64,
    pub policy_banner: AtomicU64,
    pub policy_brief: AtomicU64,
    pub policy_none: AtomicU64,
    pub policy_deferred: AtomicU64,
    pub policy_dropped: AtomicU64,
}

struct Inner {
    conns: NoticeConns,
    settings: watch::Receiver<Arc<Settings>>,
    log: Logger,
    rt: tokio::runtime::Handle,
    reqs: AtomicU64,
    pending: Mutex<HashMap<u64, (String, ReplyFn)>>,
    subs: RwLock<HashMap<String, Vec<(String, EventFn)>>>,
    policy: Mutex<PolicyState>,
    timer_gen: AtomicU64,
    counts: HubCounts,
    /// Y10: cosmo_defend_x360 `_wrap_hub` (the events' waypoint merged into every "markers" message; frontier-server waypoints.rs)
    markers_wrap: RwLock<Option<MarkersWrap>>,
}

/// A "markers" message rewrite: (the player key, the message) -> the message sent.
pub type MarkersWrap = Arc<dyn Fn(&str, Value) -> Value + Send + Sync>;

/// The hub. Cheap to clone; every service that talks to a player's Xenia gets one.
#[derive(Clone)]
pub struct NoticeHub {
    inner: Arc<Inner>,
}

fn key(player: &str) -> String {
    player.trim().to_ascii_uppercase()
}

impl NoticeHub {
    /// Must be called on a tokio runtime (timers run there).
    pub fn new(
        conns: NoticeConns,
        settings: watch::Receiver<Arc<Settings>>,
        log: Logger,
    ) -> NoticeHub {
        NoticeHub {
            inner: Arc::new(Inner {
                conns,
                settings,
                log,
                rt: tokio::runtime::Handle::current(),
                reqs: AtomicU64::new(1),
                pending: Mutex::new(HashMap::new()),
                subs: RwLock::new(HashMap::new()),
                policy: Mutex::new(PolicyState::default()),
                timer_gen: AtomicU64::new(1),
                counts: HubCounts::default(),
                markers_wrap: RwLock::new(None),
            }),
        }
    }

    pub fn conns(&self) -> &NoticeConns {
        &self.inner.conns
    }
    pub fn counts(&self) -> &HubCounts {
        &self.inner.counts
    }

    fn log(&self, f: Fields) {
        self.inner.log.note("hub", "notice", f);
    }

    fn policy(&self) -> Option<Map<String, Value>> {
        let s = self.inner.settings.borrow().clone();
        policy_config(s.bap().map())
    }

    /// notice_x360.py `_send`: one line to every connection of the player. -> connections reached.
    fn raw_send(&self, player: &str, msg: &Value) -> usize {
        self.inner.conns.send(&key(player), msg)
    }

    /// PT5-E `send`: any message with a "type". -> connections reached (0: not connected). A "markers" message goes through the
    /// markers wrap when one is set ([`NoticeHub::set_markers_wrap`]).
    pub fn send(&self, player: &str, msg: &Value) -> usize {
        if !msg.get("type").is_some_and(truthy) {
            return 0;
        }
        if msg.get("type").and_then(Value::as_str) == Some("markers") {
            let wrap = self
                .inner
                .markers_wrap
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
            if let Some(w) = wrap {
                return self.raw_send(player, &w(&key(player), msg.clone()));
            }
        }
        self.raw_send(player, msg)
    }

    /// Y10: cosmo_defend_x360 `_wrap_hub`: every "markers" message sent through [`NoticeHub::send`] is rewritten by `wrap` first.
    pub fn set_markers_wrap(&self, wrap: MarkersWrap) {
        *self
            .inner
            .markers_wrap
            .write()
            .unwrap_or_else(|p| p.into_inner()) = Some(wrap);
    }

    pub fn players(&self) -> Vec<String> {
        self.inner.conns.players()
    }
    pub fn connections(&self, player: &str) -> usize {
        self.inner.conns.connections(&key(player))
    }
    pub fn caps(&self, player: &str) -> Vec<String> {
        self.inner.conns.caps(&key(player))
    }
    /// admin_x360 `link_status`: (gateway-bound connections of this XUID, unbound ones naming it).
    pub fn link_status(&self, player: &str) -> (usize, usize) {
        self.inner.conns.link_status(&key(player))
    }
    /// notice_x360 `link_ids`: the serials of the player's connections (a new serial = a new connection).
    pub fn link_ids(&self, player: &str) -> Vec<u64> {
        self.inner.conns.link_ids(&key(player))
    }
    /// An identity world (notice cfg require_identity, or identity_from names the gateway): only bound connections count as the player.
    pub fn identity_world(&self) -> bool {
        let s = self.inner.settings.borrow().clone();
        crate::notice::NoticeConfig::from_settings(&s)
            .is_some_and(|c| c.require_identity || !c.identity_from.is_empty())
    }

    /// A notice on the band (`Hub.show`). `countdown_s` None = no countdown; `cls` a class of [`CLASSES`] or None.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &self,
        player: &str,
        nid: &str,
        title: &str,
        sub: &str,
        countdown_s: Option<f64>,
        ttl_s: f64,
        style: &str,
        cls: Option<&str>,
    ) -> usize {
        let mut msg = json!({"type": "show", "id": nid, "title": title, "sub": sub,
                             "style": if style.is_empty() { "default" } else { style }, "ttl_s": ttl_s});
        if let Some(c) = countdown_s {
            msg["countdown_s"] = json!(c);
        }
        self.inner.counts.show.fetch_add(1, Relaxed);
        match self.policy() {
            None => self.raw_send(player, &msg),
            Some(pol) => self.policy_show(&key(player), msg, cls, &pol),
        }
    }

    fn policy_show(
        &self,
        k: &str,
        msg: Value,
        cls: Option<&str>,
        pol: &Map<String, Value>,
    ) -> usize {
        let c = &self.inner.counts;
        let nid = msg["id"].as_str().unwrap_or("").to_string();
        let title = msg["title"].as_str().unwrap_or("").to_string();
        let (klass, sub_mode) = classify(
            &nid,
            &title,
            cls,
            pol.get("classes").and_then(Value::as_object),
        );
        let klass = klass
            .or_else(|| {
                pol.get("default_class")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "world".into());
        let form = pol
            .get("forms")
            .and_then(|f| f.get(&klass))
            .and_then(Value::as_str)
            .filter(|f| ["banner", "brief", "none"].contains(f))
            .unwrap_or("banner");
        let short = |t: &str| t.chars().take(60).collect::<String>();
        match form {
            "banner" => {
                c.policy_banner.fetch_add(1, Relaxed);
                let n = self.raw_send(k, &msg);
                if n > 0 {
                    let now = Instant::now();
                    let ttl = msg["ttl_s"].as_f64().unwrap_or(0.0);
                    let until = if ttl > 0.0 {
                        now + Duration::from_secs_f64(ttl)
                    } else if let Some(cd) = msg.get("countdown_s").and_then(Value::as_f64) {
                        now + Duration::from_secs_f64(cd.max(0.0) + 1.0)
                    } else {
                        now + Duration::from_secs(365 * 24 * 3600)
                    };
                    if let Ok(mut p) = self.inner.policy.lock() {
                        p.banner.insert(k.to_string(), (nid, until));
                    }
                }
                n
            }
            "none" => {
                c.policy_none.fetch_add(1, Relaxed);
                self.log(fields![
                    ("what", "policy"),
                    ("form", "none"),
                    ("id", nid),
                    ("cls", klass),
                    ("title", short(&title)),
                    ("player", k)
                ]);
                0
            }
            _ => {
                let mut brief = msg.clone();
                brief["style"] = pol
                    .get("brief_style")
                    .filter(|v| truthy(v))
                    .cloned()
                    .unwrap_or_else(|| json!("brief"));
                if let Some(o) = brief.as_object_mut() {
                    o.remove("countdown_s");
                }
                let cap = match pol.get("brief_ttl_s") {
                    Some(Value::Object(m)) => m.get(&klass).and_then(Value::as_f64).unwrap_or(3.0),
                    Some(v) => v.as_f64().unwrap_or(3.0),
                    None => 3.0,
                };
                let ttl = msg["ttl_s"].as_f64().unwrap_or(0.0);
                brief["ttl_s"] = json!(if ttl > 0.0 { ttl.min(cap) } else { cap });
                let sub = msg["sub"].as_str().unwrap_or("");
                brief["sub"] = json!(match sub_mode {
                    "drop" => String::new(),
                    "keep" => sub.to_string(),
                    _ => short_sub(
                        sub,
                        pol.get("brief_sub_chars")
                            .and_then(Value::as_u64)
                            .filter(|n| *n > 0)
                            .unwrap_or(56) as usize
                    ),
                });
                c.policy_brief.fetch_add(1, Relaxed);
                let now = Instant::now();
                let protect = pol.get("protect_banner").is_none_or(truthy);
                let defer_max = pol
                    .get("defer_max_s")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let (left, queued) = {
                    let Ok(p) = self.inner.policy.lock() else {
                        return 0;
                    };
                    let left = if protect {
                        p.banner
                            .get(k)
                            .map_or(0.0, |(_, u)| u.saturating_duration_since(now).as_secs_f64())
                    } else {
                        0.0
                    };
                    (left, p.deferred.get(k).is_some_and(|q| !q.is_empty()))
                };
                let r1 = |x: f64| (x * 10.0).round() / 10.0;
                if left > 0.0 || queued {
                    if left > defer_max {
                        c.policy_dropped.fetch_add(1, Relaxed);
                        self.log(fields![
                            ("what", "policy"),
                            ("form", "brief"),
                            ("dropped", true),
                            ("id", nid),
                            ("cls", klass),
                            ("banner_left_s", r1(left)),
                            ("player", k)
                        ]);
                        return 0;
                    }
                    c.policy_deferred.fetch_add(1, Relaxed);
                    if let Ok(mut p) = self.inner.policy.lock() {
                        p.deferred
                            .entry(k.to_string())
                            .or_default()
                            .push((now + Duration::from_secs_f64(defer_max), brief));
                    }
                    self.arm(k, left.max(0.05), false);
                    self.log(fields![
                        ("what", "policy"),
                        ("form", "brief"),
                        ("deferred", true),
                        ("id", nid),
                        ("cls", klass),
                        ("banner_left_s", r1(left)),
                        ("player", k)
                    ]);
                    return 0;
                }
                let bsub = brief["sub"].as_str().unwrap_or("").to_string();
                self.log(fields![
                    ("what", "policy"),
                    ("form", "brief"),
                    ("id", nid),
                    ("cls", klass),
                    ("title", short(&title)),
                    (
                        "sub",
                        if bsub.is_empty() {
                            Value::Null
                        } else {
                            Value::from(short(&bsub))
                        }
                    ),
                    ("ttl_s", brief["ttl_s"].clone()),
                    ("player", k)
                ]);
                self.raw_send(k, &brief)
            }
        }
    }

    /// notice_x360.py `_arm`: the flush timer of a player's deferred briefs.
    fn arm(&self, k: &str, delay: f64, replace: bool) {
        let gen = self.inner.timer_gen.fetch_add(1, Relaxed);
        {
            let Ok(mut p) = self.inner.policy.lock() else {
                return;
            };
            if p.timers.contains_key(k) && !replace {
                return;
            }
            p.timers.insert(k.to_string(), gen);
        }
        let hub = self.clone();
        let k = k.to_string();
        self.inner.rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(delay + 0.05)).await;
            let mine = hub
                .inner
                .policy
                .lock()
                .map(|mut p| {
                    if p.timers.get(&k) == Some(&gen) {
                        p.timers.remove(&k);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if mine {
                hub.flush(&k);
            }
        });
    }

    /// notice_x360.py `_flush`.
    fn flush(&self, k: &str) {
        let pol = self.policy().unwrap_or_default();
        let protect = pol.get("protect_banner").is_none_or(truthy);
        let now = Instant::now();
        let (left, item, more) = {
            let Ok(mut p) = self.inner.policy.lock() else {
                return;
            };
            let left = if protect {
                p.banner
                    .get(k)
                    .map_or(0.0, |(_, u)| u.saturating_duration_since(now).as_secs_f64())
            } else {
                0.0
            };
            let q = p.deferred.remove(k).unwrap_or_default();
            let total = q.len();
            let mut fresh: Vec<(Instant, Value)> =
                q.into_iter().filter(|(d, _)| *d >= now).collect();
            self.inner
                .counts
                .policy_dropped
                .fetch_add((total - fresh.len()) as u64, Relaxed);
            let item = if left > 0.0 || fresh.is_empty() {
                None
            } else {
                Some(fresh.remove(0))
            };
            let more = !fresh.is_empty();
            if more {
                p.deferred.insert(k.to_string(), fresh);
            }
            (left, item, more)
        };
        if left > 0.0 {
            if more {
                self.arm(k, left, false);
            }
            return;
        }
        let mut next = 0.05;
        if let Some((_, m)) = item {
            self.raw_send(k, &m);
            self.log(fields![
                ("what", "policy"),
                ("form", "brief"),
                ("sent_after_banner", true),
                ("id", m["id"].clone()),
                ("player", k)
            ]);
            next = m["ttl_s"].as_f64().filter(|t| *t > 0.0).unwrap_or(1.0);
        }
        if more {
            self.arm(k, next, false);
        }
    }

    /// `Hub.cancel`: the band's notice `nid` (None = whatever is shown). -> connections reached.
    pub fn cancel(&self, player: &str, nid: Option<&str>) -> usize {
        let mut msg = json!({"type": "cancel"});
        if let Some(n) = nid.filter(|n| !n.is_empty()) {
            msg["id"] = json!(n);
        }
        self.inner.counts.cancel.fetch_add(1, Relaxed);
        let k = key(player);
        let more = {
            let Ok(mut p) = self.inner.policy.lock() else {
                return 0;
            };
            if let Some((bid, _)) = p.banner.get(&k) {
                if nid.is_none_or(|n| n.is_empty() || n == bid) {
                    p.banner.remove(&k);
                }
            }
            p.deferred.get(&k).is_some_and(|q| !q.is_empty())
        };
        let n = self.raw_send(&k, &msg);
        if more {
            self.arm(&k, 0.05, true);
        }
        n
    }

    /// `Hub.request`: `{"type": kind, "req": n, ...payload}` to the player's connections; the first reply with that n from
    /// one of them goes to `callback` (None after `timeout`). -> n, or 0 when the player has no connection (nothing sent;
    /// the callback is dropped uncalled, as the Python returns 0 before arming).
    pub fn request(
        &self,
        player: &str,
        kind: &str,
        payload: Option<Map<String, Value>>,
        callback: Option<ReplyFn>,
        timeout: Duration,
    ) -> u64 {
        let k = key(player);
        if self.inner.conns.connections(&k) == 0 {
            return 0;
        }
        let req = self.inner.reqs.fetch_add(1, Relaxed);
        let mut msg = Map::new();
        msg.insert("type".into(), json!(kind));
        msg.insert("req".into(), json!(req));
        msg.extend(payload.unwrap_or_default());
        let armed = callback.is_some();
        if let Some(cb) = callback {
            if let Ok(mut p) = self.inner.pending.lock() {
                p.insert(req, (k.clone(), cb));
            }
            let hub = self.clone();
            self.inner.rt.spawn(async move {
                tokio::time::sleep(timeout).await;
                let entry = hub
                    .inner
                    .pending
                    .lock()
                    .ok()
                    .and_then(|mut p| p.remove(&req));
                if let Some((_, cb)) = entry {
                    hub.inner.counts.request_timeout.fetch_add(1, Relaxed);
                    cb(None);
                }
            });
        }
        self.inner.counts.request.fetch_add(1, Relaxed);
        if self.raw_send(&k, &Value::Object(msg)) == 0 {
            if armed {
                if let Ok(mut p) = self.inner.pending.lock() {
                    p.remove(&req);
                }
            }
            return 0;
        }
        req
    }

    /// PT5-E `subscribe`: `f(player, msg)` for every client event `{"event": kind}`; `key` replaces an earlier registration
    /// with the same key; `f` None removes it.
    pub fn subscribe(&self, kind: &str, key: &str, f: Option<EventFn>) {
        let Ok(mut subs) = self.inner.subs.write() else {
            return;
        };
        let list = subs.entry(kind.to_string()).or_default();
        list.retain(|(k, _)| k != key);
        if let Some(f) = f {
            list.push((key.to_string(), f));
        }
    }

    /// `_dispatch`: -> subscribers called.
    pub fn dispatch(&self, player: &str, msg: &Value) -> usize {
        let kind = match msg.get("event") {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => return 0,
        };
        let fns: Vec<EventFn> = self
            .inner
            .subs
            .read()
            .map(|s| {
                s.get(&kind)
                    .map(|l| l.iter().map(|(_, f)| f.clone()).collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        for f in &fns {
            // a subscriber must not take the reader down
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(player, msg))).is_err() {
                self.log(fields![
                    ("what", "event subscriber"),
                    ("event", kind.as_str()),
                    ("error", "panicked")
                ]);
            }
        }
        fns.len()
    }

    fn on_reply(&self, conn: &NoticeConn, msg: &Value) {
        let c = &self.inner.counts;
        let Some(req) = msg.get("req").and_then(frontier_connect::settings::int) else {
            c.bad_line.fetch_add(1, Relaxed);
            return;
        };
        let req = req as u64;
        let player = conn.player().map(|p| p.to_string());
        let entry = {
            let Ok(mut p) = self.inner.pending.lock() else {
                return;
            };
            match p.get(&req) {
                Some((owner, _)) if Some(owner) != player.as_ref() => {
                    c.reply_foreign.fetch_add(1, Relaxed);
                    return;
                }
                _ => p.remove(&req),
            }
        };
        let Some((_, cb)) = entry else {
            c.reply_late.fetch_add(1, Relaxed);
            return;
        };
        c.reply.fetch_add(1, Relaxed);
        let m = msg.clone();
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || cb(Some(m)))).is_err() {
            self.log(fields![
                ("what", "reply callback"),
                ("error", "panicked"),
                ("req", req)
            ]);
        }
    }

    /// The admin test channel (`_admin_line`).
    fn admin_line(&self, conn: &NoticeConn, msg: &Value) {
        let op = msg
            .get("admin")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let s = self.inner.settings.borrow().clone();
        let cfg = s
            .bap()
            .get("xdr_notice")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let allowed = cfg.get("admin").is_some_and(truthy)
            && conn.bound().is_none()
            && !cfg.get("require_identity").is_some_and(truthy);
        let player = msg.get("player").and_then(Value::as_str).unwrap_or("");
        let reply = if !allowed {
            self.inner.counts.bad_line.fetch_add(1, Relaxed);
            self.log(fields![
                ("what", "admin"),
                ("refused", true),
                ("op", op.as_str()),
                (
                    "hint",
                    "PT2-A: the admin channel is off (xdr_notice admin: true turns it on)"
                )
            ]);
            json!({"reply": op, "refused": true})
        } else {
            match op.as_str() {
                "show" => {
                    let st = |k: &str, d: &str| {
                        msg.get(k).and_then(Value::as_str).unwrap_or(d).to_string()
                    };
                    let n = self.show(
                        player,
                        &st("id", "admin"),
                        &st("title", ""),
                        &st("sub", ""),
                        msg.get("countdown_s").and_then(Value::as_f64),
                        msg.get("ttl_s").and_then(Value::as_f64).unwrap_or(0.0),
                        &st("style", "default"),
                        msg.get("cls").and_then(Value::as_str),
                    );
                    json!({"reply": op, "reached": n})
                }
                "cancel" => {
                    json!({"reply": op, "reached": self.cancel(player, msg.get("id").and_then(Value::as_str))})
                }
                "send" if msg.get("msg").is_some_and(Value::is_object) => {
                    json!({"reply": op, "reached": self.send(player, &msg["msg"])})
                }
                "event"
                    if msg
                        .get("event")
                        .and_then(|e| e.get("event"))
                        .is_some_and(truthy) =>
                {
                    json!({"reply": op, "routed": self.dispatch(&key(player), &msg["event"])})
                }
                _ => json!({"reply": op, "refused": true}),
            }
        };
        conn.send(&reply);
    }
}

impl NoticeRouter for NoticeHub {
    fn on_line(&self, conn: &NoticeConn, msg: Value) {
        if msg.get("admin").is_some() {
            return self.admin_line(conn, &msg);
        }
        if msg.get("reply").is_some() {
            return self.on_reply(conn, &msg);
        }
        if msg.get("event").is_some() {
            let Some(player) = conn.player() else { return };
            self.inner.counts.event.fetch_add(1, Relaxed);
            if self.dispatch(&player, &msg) == 0 {
                self.inner.counts.event_unrouted.fetch_add(1, Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_and_subs() {
        assert_eq!(
            classify("armed", "", None, None).0.as_deref(),
            Some("world")
        );
        assert_eq!(
            classify("beacon", "ENTERING THE WALL", None, None)
                .0
                .as_deref(),
            Some("world")
        );
        assert_eq!(
            classify("beacon", "NO POSITION", None, None).0.as_deref(),
            Some("action")
        );
        assert_eq!(
            classify("fireteam_x", "", None, None),
            (Some("action".into()), "short")
        );
        assert_eq!(
            classify("cosmo_defend_info1", "", None, None).0.as_deref(),
            Some("status")
        );
        assert_eq!(classify("zzz", "", None, None).0, None);
        assert_eq!(
            classify("zzz", "", Some("loss"), None).0.as_deref(),
            Some("loss")
        );
        let o = json!({"zz*": "reward"});
        assert_eq!(
            classify("zzz", "", None, o.as_object()).0.as_deref(),
            Some("reward")
        );
        assert_eq!(short_sub("Short.", 56), "Short.");
        assert_eq!(
            short_sub(&format!("{}. second", "a".repeat(10)), 12),
            "a".repeat(10)
        );
        assert_eq!(short_sub(&format!("head: {}", "b".repeat(80)), 20), "head");
        assert_eq!(short_sub(&"c".repeat(80), 20), "");
    }

    #[test]
    fn policy_merge() {
        assert!(policy_config(None).is_none());
        let off = json!({"xdr_notice_policy": {}});
        assert!(policy_config(off.as_object()).is_none());
        let on = json!({"xdr_notice_policy": {"on": true, "forms": {"status": "brief"}, "brief_ttl_s": {"status": 2}}});
        let p = policy_config(on.as_object()).unwrap();
        assert_eq!(p["forms"]["status"], "brief");
        assert_eq!(p["forms"]["world"], "banner");
        assert_eq!(p["brief_ttl_s"]["status"], 2);
        assert_eq!(p["brief_ttl_s"]["loss"], 5.0);
        assert!(policy_config(json!({"xdr_notice_policy": true}).as_object()).is_some());
    }
}
