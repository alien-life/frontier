//! XeniaDestiny handlers/roster_x360.py R2 S1 (research/mp360/PLAN_ROSTER.md; X1, wave 3): the roster's FRIENDS column filled with every
//! console on the world, over the notice link: {"type": "roster", "v", "players": [{"xuid", "gt", "state", "xnkid", "rp"}]} to the
//! consoles whose hello caps name "roster" (all with require_cap false), when the list changes (v + 1), to a console that has not had
//! version v, and every push_s.
//!
//! Ported: `_names` (setting `names` + `names_file`, re-read on change), `gamertag` (names, else the account's current character's
//! name, else "Guardian " + the last 4 hex), `entry` (ONLINE|PLAYING; JOINABLE + xnkid when the player is a live member of an
//! activity-host instance whose creator published a session after this server started and the instance has room; rp = "In Orbit" /
//! activity_names[row] / "In an activity"), `online_list` (hub players with a 16-hex key, sorted by gamertag), `tick`.
//! Left out: invites (`on_invite_send`, `on_prompt_done`: the invite broker fireteam_broker.py and its HTTP routes, not ported yet),
//! the orbit presence of PF2-3 (orbit_invites: off on prod), reservations in the member count (the host's registry has members only).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use frontier_host::HostService;
use frontier_shell::fireteams::FireteamSource;
use frontier_shell::log::Logger;
use frontier_shell::NoticeHub;
use frontier_world::{AccountsRead, World};
use serde_json::{json, Map, Value as J};

pub const ONLINE: u32 = 0x1;
pub const PLAYING: u32 = 0x2;
pub const JOINABLE: u32 = 0x10;

#[derive(Debug, Clone)]
pub struct RosterCfg {
    pub push_s: f64,
    pub tick_s: f64,
    pub max: usize,
    pub require_cap: bool,
    pub names: HashMap<String, String>,
    pub names_file: Option<PathBuf>,
    pub activity_names: HashMap<String, String>,
    pub capacity: usize,
    /// R2 S2 `invite` (INVITE_DEFAULTS + the setting's)
    pub invite: InviteCfg,
}

/// roster_x360 INVITE_DEFAULTS.
#[derive(Debug, Clone)]
pub struct InviteCfg {
    pub hold_ms: i64,
    pub text: String,
    pub sub: String,
    pub retry_s: f64,
    pub notify_inviter: bool,
    pub max_targets: usize,
    pub ttl_s: f64,
    pub rate_per_min: usize,
    pub settle_s: f64,
    pub host_settle_s: f64,
    pub capacity: i64,
    /// PF2-3: an inviter in orbit may invite (turns the broker's ORBIT rule on)
    pub orbit: bool,
}

impl InviteCfg {
    fn from(c: Option<&Map<String, J>>) -> InviteCfg {
        let e = Map::new();
        let c = c.unwrap_or(&e);
        let f = |k: &str, d: f64| c.get(k).and_then(J::as_f64).unwrap_or(d);
        let st = |k: &str, d: &str| c.get(k).and_then(J::as_str).unwrap_or(d).to_string();
        InviteCfg {
            hold_ms: f("hold_ms", 1500.0) as i64,
            text: st("text", "{inviter} invited you to their fireteam"),
            sub: st("sub", "hold to join"),
            retry_s: f("retry_s", 3.0),
            notify_inviter: c.get("notify_inviter").and_then(J::as_bool).unwrap_or(true),
            max_targets: f("max_targets", 4.0) as usize,
            ttl_s: f("ttl_s", 60.0),
            rate_per_min: f("rate_per_min", 6.0) as usize,
            settle_s: f("settle_s", 20.0),
            host_settle_s: f("host_settle_s", 15.0),
            capacity: f("capacity", 8.0) as i64,
            orbit: c.get("orbit").and_then(J::as_bool).unwrap_or(false),
        }
    }
}

pub const CAP_PROMPT: &str = "prompt";
pub const CAP_INVITE: &str = "invite";
pub const PROMPT_PREFIX: &str = "invite:";

/// roster_x360 WHY: the refusal reasons as the inviter's notice shows them.
pub fn why(reason: &str) -> String {
    match reason {
        "host_not_in_world" => "LAUNCH AN ACTIVITY FIRST",
        "fireteam_full" => "YOUR FIRETEAM IS FULL",
        "already_in" => "ALREADY IN YOUR FIRETEAM",
        "already_joining" => "ALREADY JOINING",
        "friend_not_signed_in" => "THEY ARE NOT IN ORBIT",
        "rate_limited" => "TOO MANY INVITES",
        "not_invited" => "NOT ALLOWED",
        "self" => "THAT IS YOU",
        "bad_target" => "UNKNOWN PLAYER",
        "no_broker" => "INVITES ARE OFF",
        r => return r.to_uppercase(),
    }
    .to_string()
}

impl RosterCfg {
    /// `config`: None unless roster_x360 is composed and xdr_roster is set and not {"on": false}.
    pub fn from_settings(s: &Map<String, J>, base: &std::path::Path) -> Option<RosterCfg> {
        let c = s.get("xdr_roster")?.as_object()?;
        if !frontier_host::share::handler_listed(s, "roster_x360.py")
            || c.get("on") == Some(&J::Bool(false))
        {
            return None;
        }
        let f = |k: &str, d: f64| c.get(k).and_then(J::as_f64).unwrap_or(d);
        let strmap = |k: &str, n: usize| -> HashMap<String, String> {
            c.get(k)
                .and_then(J::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| {
                            v.as_str()
                                .map(|v| (k.to_uppercase(), v.chars().take(n).collect()))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        // _path: /rpcs3/<p> -> beside XeniaDestiny's parent; relative -> under XeniaDestiny
        let names_file = c
            .get("names_file")
            .and_then(J::as_str)
            .filter(|p| !p.is_empty())
            .map(|p| {
                let root = base.parent().unwrap_or(std::path::Path::new("."));
                if let Some(rest) = p.strip_prefix("/rpcs3/") {
                    root.join(rest)
                } else if std::path::Path::new(p).is_absolute() {
                    PathBuf::from(p)
                } else {
                    root.join("XeniaDestiny").join(p)
                }
            });
        Some(RosterCfg {
            push_s: f("push_s", 30.0),
            tick_s: f("tick_s", 2.0).max(0.1),
            max: f("max", 100.0) as usize,
            require_cap: c.get("require_cap") != Some(&J::Bool(false)),
            names: strmap("names", 15),
            names_file,
            activity_names: strmap("activity_names", 63),
            capacity: s
                .get("xdr_fireteam")
                .and_then(|f| f.get("size"))
                .and_then(J::as_u64)
                .unwrap_or(8) as usize,
            invite: InviteCfg::from(c.get("invite").and_then(J::as_object)),
        })
    }
}

/// What the list is built from (the server's own parts; tests give their own).
pub trait RosterView: Send + Sync {
    fn players(&self) -> Vec<String>;
    fn caps(&self, player: &str) -> Vec<String>;
    fn send(&self, player: &str, msg: &J) -> usize;
    /// a notice (Hub.show, class none, ttl)
    fn show(&self, _player: &str, _nid: &str, _title: &str, _sub: &str, _ttl_s: f64) -> usize {
        0
    }
    /// the account's current character's name
    fn character_name(&self, xuid: &str) -> Option<String>;
    /// (instance key's row, live members) of the player's live instance
    fn instance(&self, xuid: &str) -> Option<(Option<i32>, usize)>;
    /// the player's newest published 702 session and its profile_t
    fn session(&self, xuid: &str) -> Option<([u8; 60], f64)>;
}

#[derive(Default)]
struct State {
    version: u64,
    signature: String,
    last_push: f64,
    sent: HashMap<String, u64>,
    names_sig: Option<(PathBuf, Option<SystemTime>)>,
    file_names: HashMap<String, String>,
}

/// xuid -> the console plays with keyboard and mouse (frontier-social's input modes).
pub type KbmFn = Arc<dyn Fn(&str) -> bool + Send + Sync>;

pub struct Roster {
    pub cfg: RosterCfg,
    /// R2 S2: the broker roster invites are filed with (the fireteam layer's, else the roster's own)
    pub broker: Option<Arc<crate::broker::Broker>>,
    view: Arc<dyn RosterView>,
    log: Option<Logger>,
    started_at: f64,
    st: Mutex<State>,
    /// KBM (PLAN_KBM 3.5 / D2, X4's frontier-social input modes): xuid -> true when the console plays with keyboard and mouse;
    /// set once frontier-social is mounted
    pub kbm: std::sync::OnceLock<KbmFn>,
    /// `broker` is the fireteam layer's (roster_x360's installed line: broker "fireteam layer"), else the roster's own
    pub broker_from_fireteam: bool,
}

fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl Roster {
    pub fn new(
        cfg: RosterCfg,
        view: Arc<dyn RosterView>,
        log: Option<Logger>,
        started_at: f64,
    ) -> Roster {
        Roster {
            cfg,
            broker: None,
            view,
            log,
            started_at,
            st: Mutex::new(State::default()),
            kbm: std::sync::OnceLock::new(),
            broker_from_fireteam: false,
        }
    }

    fn line(&self, fields: Vec<(&str, J)>) {
        if let Some(l) = &self.log {
            // the Python's lines come from the notice hub's log (conn "hub", Y2 log-shape audit)
            l.note(
                "hub",
                "roster",
                fields
                    .into_iter()
                    .map(|(k, v)| (k.to_string().into(), v))
                    .collect(),
            );
        }
    }

    /// `_names`: the setting's names, then the names file's (re-read when its mtime changes).
    pub fn names(&self) -> HashMap<String, String> {
        let mut out = self.cfg.names.clone();
        if let Some(path) = &self.cfg.names_file {
            let sig = (
                path.clone(),
                std::fs::metadata(path).and_then(|m| m.modified()).ok(),
            );
            let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
            if g.names_sig.as_ref() != Some(&sig) {
                g.file_names = read_names(path);
                g.names_sig = Some(sig);
            }
            for (k, v) in &g.file_names {
                out.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        out
    }

    pub fn gamertag(&self, xuid: &str, names: &HashMap<String, String>) -> String {
        let x = xuid.to_uppercase();
        if let Some(n) = names.get(&x) {
            return n.clone();
        }
        if let Some(n) = self.view.character_name(&x).filter(|n| !n.is_empty()) {
            return n.chars().take(15).collect();
        }
        format!("Guardian {}", &x[x.len().saturating_sub(4)..])
    }

    /// `entry`: one player of the list.
    pub fn entry(&self, xuid: &str, names: &HashMap<String, String>) -> J {
        let x = xuid.to_uppercase();
        let mut state = ONLINE | PLAYING;
        let mut xnkid = "0".repeat(16);
        let mut rp = "In Orbit".to_string();
        if let Some((row, members)) = self.view.instance(&x) {
            rp = row
                .and_then(|r| self.cfg.activity_names.get(&r.to_string()).cloned())
                .unwrap_or_else(|| "In an activity".into());
            // StoreSource.host: a session counts when its 702 came after this server started and is not all zero
            if let Some((sess, t)) = self.view.session(&x) {
                if t >= self.started_at
                    && sess.iter().any(|b| *b != 0)
                    && members < self.cfg.capacity
                {
                    state |= JOINABLE;
                    xnkid = sess[..8].iter().map(|b| format!("{b:02X}")).collect();
                }
            }
        }
        let mut e = json!({"xuid": x, "gt": self.gamertag(&x, names), "state": state, "xnkid": xnkid, "rp": rp});
        // KBM D2: "input": "kbm" for a keyboard-and-mouse console (pad entries stay as the Python's)
        if self.kbm.get().is_some_and(|f| f(&x)) {
            e["input"] = json!("kbm");
        }
        e
    }

    pub fn online_list(&self) -> Vec<J> {
        let names = self.names();
        let mut out: Vec<J> = self
            .view
            .players()
            .into_iter()
            .filter(|p| p.len() == 16)
            .take(self.cfg.max)
            .map(|p| self.entry(&p, &names))
            .collect();
        let key = |e: &J| {
            (
                e["gt"].as_str().unwrap_or("").to_lowercase(),
                e["xuid"].as_str().unwrap_or("").to_string(),
            )
        };
        out.sort_by_key(key);
        out
    }

    /// `tick`: rebuild the list, push it where it is new (or every push_s). -> consoles sent to.
    pub fn tick(&self, now: f64) -> usize {
        if let Some(b) = &self.broker {
            b.expire(now);
        }
        let players = self.online_list();
        let sig = J::Array(players.clone()).to_string();
        let (msg, version, resend, changed) = {
            let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
            let changed = sig != g.signature;
            if changed {
                g.signature = sig;
                g.version += 1;
            }
            let resend = now - g.last_push >= self.cfg.push_s;
            if resend {
                g.last_push = now;
            }
            (
                json!({"type": "roster", "v": g.version, "players": players}),
                g.version,
                resend,
                changed,
            )
        };
        if changed {
            let gts: Vec<J> = players.iter().map(|p| p["gt"].clone()).collect();
            let joinable = players
                .iter()
                .filter(|p| p["state"].as_u64().unwrap_or(0) as u32 & JOINABLE != 0)
                .count();
            self.line(vec![
                ("what", J::from("list")),
                ("v", J::from(version)),
                ("players", J::Array(gts)),
                ("joinable", J::from(joinable)),
            ]);
        }
        let receivers: Vec<String> = self
            .view
            .players()
            .into_iter()
            .filter(|p| !self.cfg.require_cap || self.view.caps(p).iter().any(|c| c == "roster"))
            .collect();
        let mut sent = 0;
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        for p in &receivers {
            if (resend || g.sent.get(p) != Some(&version)) && self.view.send(p, &msg) > 0 {
                g.sent.insert(p.clone(), version);
                sent += 1;
            }
        }
        g.sent.retain(|p, _| receivers.contains(p));
        sent
    }

    /// The tick loop (`_loop`) on the current runtime; ends when the roster is dropped.
    pub fn spawn(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        let every = Duration::from_secs_f64(self.cfg.tick_s);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                let Some(r) = weak.upgrade() else {
                    break;
                };
                r.tick(now_s());
            }
        });
        // roster_x360 install: _log("installed", push_s, require_cap, hub, broker)
        self.inv_line(
            "installed",
            vec![
                ("push_s", J::from(self.cfg.push_s)),
                ("require_cap", J::from(self.cfg.require_cap)),
                ("hub", J::from(true)),
                (
                    "broker",
                    J::from(if self.broker_from_fireteam {
                        "fireteam layer"
                    } else {
                        "own (made at first use)"
                    }),
                ),
            ],
        );
    }
}

impl Roster {
    fn inv_line(&self, what: &str, fields: Vec<(&str, J)>) {
        let mut f = vec![("what", J::from(what))];
        f.extend(fields);
        self.line(f);
    }

    fn notify_inviter(&self, player: &str, title: &str, sub: &str) {
        if self.cfg.invite.notify_inviter {
            self.view.show(player, "roster_invite", title, sub, 4.0);
        }
    }

    /// `on_invite_send`: notice event {"event": "invite_send", "to": [...]} from `player`'s console (the inviter is the notice
    /// connection's bound player, never a message field).
    pub fn on_invite_send(&self, player: &str, msg: &J, now: f64) {
        let inviter = player.trim().to_uppercase();
        let Some(to) = msg
            .get("to")
            .and_then(J::as_array)
            .filter(|a| !a.is_empty())
        else {
            self.inv_line(
                "invite_send",
                vec![
                    ("why", J::from("no targets")),
                    ("inviter", J::from(inviter)),
                ],
            );
            return;
        };
        let Some(b) = &self.broker else {
            self.notify_inviter(&inviter, "INVITE NOT SENT", &why("no_broker"));
            return;
        };
        let inv = &self.cfg.invite;
        let names = self.names();
        for t in to.iter().take(inv.max_targets) {
            let target = match t {
                J::String(s) => s.trim().to_uppercase(),
                v => v.to_string().to_uppercase(),
            };
            let (code, body) = b.request(&inviter, &target, now);
            if code != 200 {
                let reason = body
                    .get("reason")
                    .and_then(J::as_str)
                    .unwrap_or("")
                    .to_string();
                self.inv_line(
                    "invite_send",
                    vec![
                        ("why", J::from("refused")),
                        ("inviter", J::from(inviter.clone())),
                        ("target", J::from(target.clone())),
                        ("code", J::from(code)),
                        ("reason", J::from(reason.clone())),
                    ],
                );
                self.notify_inviter(&inviter, "INVITE NOT SENT", &why(&reason));
                continue;
            }
            let text: String = inv
                .text
                .replace("{inviter}", &self.gamertag(&inviter, &names))
                .chars()
                .take(80)
                .collect();
            let id = body.get("id").and_then(J::as_str).unwrap_or("").to_string();
            let ttl = body.get("ttl_s").and_then(J::as_f64).unwrap_or(inv.ttl_s);
            let prompt = json!({"type": "prompt", "id": format!("{PROMPT_PREFIX}{id}"), "text": text,
                                "sub": inv.sub.chars().take(80).collect::<String>(), "enabled": true,
                                "hold_ms": inv.hold_ms, "ttl_s": ttl});
            let reached = if self.view.caps(&target).iter().any(|c| c == CAP_PROMPT) {
                self.view.send(&target, &prompt)
            } else {
                0
            };
            self.inv_line(
                "invite_send",
                vec![
                    (
                        "why",
                        J::from(if reached > 0 {
                            "prompted"
                        } else {
                            "pending (no prompt cap: the launcher can accept)"
                        }),
                    ),
                    ("inviter", J::from(inviter.clone())),
                    ("target", J::from(target.clone())),
                    ("id", J::from(id)),
                    (
                        "repeat",
                        J::from(body.get("repeat").is_some_and(|r| r == &J::Bool(true))),
                    ),
                    ("reached", J::from(reached)),
                ],
            );
            self.notify_inviter(&inviter, "INVITE SENT", &self.gamertag(&target, &names));
        }
    }

    /// `on_prompt_done`: notice event {"event": "prompt_done", "id": "invite:<id>"} (the target held X). -> Some(retry_s) when
    /// the target is still settling (425): the caller asks again after that long, until the invite's time is up.
    pub fn on_prompt_done(&self, player: &str, msg: &J, now: f64) -> Option<f64> {
        let pid = msg.get("id").and_then(J::as_str).unwrap_or("");
        let pid = pid.strip_prefix(PROMPT_PREFIX)?;
        let b = self.broker.as_ref()?;
        let target = player.trim().to_uppercase();
        let deliver = if self.view.caps(&target).iter().any(|c| c == CAP_INVITE) {
            "notice"
        } else {
            "ready"
        };
        let (code, body, inv) = b.accept(&target, pid, deliver, now);
        let reason = body.get("reason").cloned().unwrap_or(J::Null);
        let id = format!("{PROMPT_PREFIX}{pid}");
        if code == 425 {
            self.inv_line(
                "prompt_done",
                vec![
                    ("why", J::from("settling: retry")),
                    ("id", J::from(id)),
                    ("target", J::from(target)),
                    ("reason", reason),
                    ("retry_s", J::from(self.cfg.invite.retry_s)),
                ],
            );
            return Some(self.cfg.invite.retry_s);
        }
        let Some(inv) = inv.filter(|_| code == 200) else {
            self.inv_line(
                "prompt_done",
                vec![
                    ("why", J::from("refused")),
                    ("id", J::from(id)),
                    ("target", J::from(target.clone())),
                    ("code", J::from(code)),
                    ("reason", reason.clone()),
                ],
            );
            if code != 403 && code != 404 {
                self.view.send(&target, &json!({"type": "prompt_clear"}));
                self.view.show(
                    &target,
                    "roster_invite",
                    "INVITE NO LONGER VALID",
                    &reason.as_str().map(why).unwrap_or_default(),
                    4.0,
                );
            }
            return None;
        };
        self.view.send(&target, &json!({"type": "prompt_clear"}));
        let sent = if deliver == "notice" {
            self.view.send(
                &target,
                &json!({"type": "invite", "xinvite_hex": crate::broker::hex(&inv)}),
            )
        } else {
            0
        };
        let inviter = body
            .get("inviter")
            .and_then(J::as_str)
            .unwrap_or("")
            .to_string();
        self.inv_line(
            "prompt_done",
            vec![
                ("why", J::from("accepted")),
                ("id", J::from(id)),
                ("target", J::from(target.clone())),
                ("inviter", J::from(inviter.clone())),
                ("deliver", J::from(deliver)),
                ("sent", J::from(sent)),
                ("etag", body.get("etag").cloned().unwrap_or(J::Null)),
            ],
        );
        let names = self.names();
        self.notify_inviter(&inviter, "INVITE ACCEPTED", &self.gamertag(&target, &names));
        None
    }

    /// Subscribes invite_send / prompt_done on the hub (`install`); prompt_done's 425 retries run on the current runtime.
    pub fn subscribe(self: &Arc<Self>, hub: &NoticeHub) {
        let w = Arc::downgrade(self);
        hub.subscribe(
            "invite_send",
            "roster_x360.invite_send",
            Some(Arc::new(move |p: &str, m: &J| {
                if let Some(r) = w.upgrade() {
                    r.on_invite_send(p, m, now_s());
                }
            })),
        );
        let w = Arc::downgrade(self);
        let rt = tokio::runtime::Handle::try_current().ok();
        hub.subscribe(
            "prompt_done",
            "roster_x360.prompt_done",
            Some(Arc::new(move |p: &str, m: &J| {
                prompt_done_retrying(w.clone(), rt.clone(), p.to_string(), m.clone());
            })),
        );
    }
}

/// prompt_done, again after retry_s while the target settles (the Python's threading.Timer chain; bounded by the invite's ttl:
/// accept answers 410 / 404 once it is gone).
fn prompt_done_retrying(
    w: std::sync::Weak<Roster>,
    rt: Option<tokio::runtime::Handle>,
    player: String,
    msg: J,
) {
    let Some(r) = w.upgrade() else {
        return;
    };
    let Some(retry) = r.on_prompt_done(&player, &msg, now_s()) else {
        return;
    };
    if let Some(h) = rt.clone() {
        h.spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(retry.max(0.1))).await;
            prompt_done_retrying(w, rt, player, msg);
        });
    }
}

/// names_file: server/state/mp360_players.json style ({"players": {name: {"xuid", "gamertag"}}}) or {XUID: name}.
fn read_names(path: &std::path::Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Some(d) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<J>(&t).ok())
    else {
        return out;
    };
    let players = d.get("players").filter(|p| p.is_object()).unwrap_or(&d);
    if let Some(m) = players.as_object() {
        for (k, v) in m {
            if let Some(x) = v.get("xuid").and_then(J::as_str) {
                let gt = v.get("gamertag").and_then(J::as_str).unwrap_or(k);
                out.insert(x.to_uppercase(), gt.chars().take(15).collect());
            } else if let Some(n) = v.as_str() {
                out.insert(k.to_uppercase(), n.chars().take(15).collect());
            }
        }
    }
    out
}

/// The server's parts as a [`RosterView`].
pub struct ServerView {
    pub hub: NoticeHub,
    pub world: Arc<World>,
    pub host: Option<Arc<HostService>>,
    pub fireteams: Arc<dyn FireteamSource>,
}

impl ServerView {
    fn account(&self, xuid: &str) -> Option<i64> {
        let pid = frontier_host::service::xuid_platform_id(xuid, 36)?;
        self.world.book.peek(&pid).map(|a| a.account_id as i64)
    }
}

impl RosterView for ServerView {
    fn players(&self) -> Vec<String> {
        self.hub.players()
    }
    fn caps(&self, player: &str) -> Vec<String> {
        self.hub.caps(player)
    }
    fn send(&self, player: &str, msg: &J) -> usize {
        self.hub.send(player, msg)
    }
    fn show(&self, player: &str, nid: &str, title: &str, sub: &str, ttl_s: f64) -> usize {
        self.hub
            .show(player, nid, title, sub, None, ttl_s, "default", None)
    }
    fn character_name(&self, xuid: &str) -> Option<String> {
        let pid = frontier_host::service::xuid_platform_id(xuid, 36)?;
        let acc = self.world.book.peek(&pid)?;
        frontier_world::session::current_character(&acc)
            .and_then(|c| c.get("name"))
            .and_then(J::as_str)
            .map(str::to_string)
    }
    fn instance(&self, xuid: &str) -> Option<(Option<i32>, usize)> {
        let (key, n) = self.host.as_ref()?.registry.instance_of_xuid(xuid)?;
        let row = match key {
            frontier_host::InstKey::Activity { index, .. } => Some(index),
            _ => None,
        };
        Some((row, n))
    }
    fn session(&self, xuid: &str) -> Option<([u8; 60], f64)> {
        // StoreSource.host: the character with the newest profile_t (FireteamSource's current character is close: newest
        // selected_t first - INFERRED the same character for a console in an activity)
        let aid = self.account(xuid)?;
        self.fireteams
            .published(aid, None)
            .map(|p| (p.session, p.profile_t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        sent: Mutex<Vec<(String, J)>>,
    }
    impl RosterView for Fake {
        fn players(&self) -> Vec<String> {
            vec![
                "0009F10000000002".into(),
                "0009F10000000001".into(),
                "hub".into(),
            ]
        }
        fn caps(&self, p: &str) -> Vec<String> {
            if p.ends_with('1') {
                vec!["roster".into()]
            } else {
                vec![]
            }
        }
        fn send(&self, p: &str, m: &J) -> usize {
            self.sent.lock().unwrap().push((p.into(), m.clone()));
            1
        }
        fn character_name(&self, x: &str) -> Option<String> {
            x.ends_with('2')
                .then(|| "a_very_long_character_name".into())
        }
        fn instance(&self, x: &str) -> Option<(Option<i32>, usize)> {
            x.ends_with('2').then_some((Some(40), 2))
        }
        fn session(&self, _x: &str) -> Option<([u8; 60], f64)> {
            let mut s = [0u8; 60];
            s[0] = 0xAB;
            Some((s, 100.0))
        }
    }

    #[test]
    fn list_and_pushes() {
        let s = json!({"xdr_handlers": ["roster_x360.py"], "xdr_roster": {"names": {"0009f10000000001": "testplayer1"},
                       "activity_names": {"40": "Patrol: Cosmodrome"}}});
        let cfg = RosterCfg::from_settings(
            s.as_object().unwrap(),
            std::path::Path::new("/nonexistent/destiny_re"),
        )
        .unwrap();
        let fake = Arc::new(Fake::default());
        let r = Roster::new(cfg, fake.clone(), None, 50.0);
        let list = r.online_list();
        assert_eq!(list.len(), 2, "only 16-hex players");
        assert_eq!(
            list[0]["gt"], "a_very_long_cha",
            "names cut at 15, sorted by gamertag"
        );
        assert_eq!(list[0]["state"], json!(ONLINE | PLAYING | JOINABLE));
        assert_eq!(list[0]["xnkid"], "AB00000000000000");
        assert_eq!(list[0]["rp"], "Patrol: Cosmodrome");
        assert_eq!(list[1]["gt"], "testplayer1");
        assert_eq!(list[1]["rp"], "In Orbit");
        // only the console with the cap gets it; again only when it changes or push_s passed
        assert_eq!(r.tick(1000.0), 1);
        assert_eq!(r.tick(1001.0), 0);
        assert_eq!(r.tick(1031.0), 1);
        assert_eq!(fake.sent.lock().unwrap()[0].1["v"], 1);
        // a session older than the server's start: not joinable
        let r2 = Roster::new(r.cfg.clone(), fake, None, 200.0);
        assert_eq!(r2.online_list()[0]["state"], json!(ONLINE | PLAYING));
    }
}
