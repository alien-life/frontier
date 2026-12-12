//! SA1 the server admin layer (XeniaDestiny/server/handlers/admin_x360.py; research/admin/PLAN_SA.md): commands an admin runs on a
//! hosted world through the server's control directory (tools/world_admin.py writes `admin_commands.jsonl`, reads
//! `admin_results.jsonl`; [`crate::control`] is the file side). Off unless `bap-gateway.xdr_admin` names admins.
//!
//! Commands: admins, who, instances, find, where, join, goto, pull, say, lead, job, mute, unmute, mutes, chatlog, chatsay - the
//! Python's, with its result shapes, refusal codes and `admin` log lines (`what` = command / result / job_step / job_end / ...).
//! Admin rights rest on the gateway's XUID only (identity worlds: every notice connection naming the admin must be SRX1-bound).
//! join / goto / pull are jobs: answered at once with {"job": id}, then a second result line "<serial>.job" when they end.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Map, Value};

use crate::facts::{
    AccountView, CharacterView, InstanceView, MemberView, QueueKind, QueuedCommand, SocialFacts,
};
use crate::hub::{hex16, hex16_value, round_to, BoxFuture, Env, Hub};

pub const FEATURE: &str = "admin";
pub const CMD_FILE: &str = "admin_commands.jsonl";
pub const RES_FILE: &str = "admin_results.jsonl";
const CAP_INVITE: &str = "invite";
const CAP_FIRETEAM: &str = "fireteam";
pub const COMMANDS: [&str; 17] = [
    "admins",
    "who",
    "instances",
    "find",
    "where",
    "join",
    "goto",
    "pull",
    "say",
    "lead",
    "job",
    "mute",
    "unmute",
    "mutes",
    "chatlog",
    "chatsay",
    "give",
];
const LEAD_FALLBACK: &str = "no client in this fireteam answers the promote op (cap 'fireteam', SA2): pull each member into the admin's fireteam instead";

/// A log line: (note, fields). The server's sink writes a `handler` line with that note (the Python's `log(note, **fields)`).
pub type LogFn = Arc<dyn Fn(&str, Vec<(String, Value)>) + Send + Sync>;

/// A result line for admin_results.jsonl.
pub type ResultFn = Arc<dyn Fn(&Value) + Send + Sync>;

/// admin_x360 DEFAULTS merged with `xdr_admin`.
#[derive(Debug, Clone)]
pub struct AdminCfg {
    pub raw: Map<String, Value>,
    pub admins: BTreeMap<String, String>,
}

impl AdminCfg {
    /// admin_x360 `config`: None without the setting, with `on` false, or with no valid admin (16-hex XUIDs only).
    pub fn from_settings(bap: Option<&Map<String, Value>>) -> Option<AdminCfg> {
        let raw = bap?.get("xdr_admin")?.as_object()?;
        let mut cfg: Map<String, Value> = json!({"on": true, "admins": {}, "poll_s": 0.5, "lead_via": "leader", "fireteam_watch": true,
            "join_wait_s": 150.0, "goto_wait_s": 240.0, "place_m": 2.0, "place_hold_m": 1.5, "spawn_wait_s": 120.0, "goto_orbit": "join",
            "request_timeout_s": 10.0, "activity_names": {}, "max_jobs": 50, "max_threads": 8})
        .as_object()
        .cloned()
        .unwrap_or_default();
        cfg.extend(raw.clone());
        if !cfg.get("on").is_none_or(frontier_shell::config::truthy) {
            return None;
        }
        let admins = cfg.get("admins")?.as_object()?;
        let mut clean = BTreeMap::new();
        for (k, v) in admins {
            if let Some(x) = hex16(k).filter(|_| k.trim().len() == 16) {
                let label = match v {
                    Value::String(s) => s.clone(),
                    other => py_str(other),
                };
                clean.insert(x, label.chars().take(40).collect());
            }
        }
        if clean.is_empty() {
            return None;
        }
        Some(AdminCfg {
            raw: cfg,
            admins: clean,
        })
    }
    fn f(&self, k: &str, d: f64) -> f64 {
        self.raw.get(k).and_then(num).unwrap_or(d)
    }
    fn s(&self, k: &str, d: &str) -> String {
        match self.raw.get(k) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => d.to_string(),
            Some(v) => py_str(v),
        }
    }
}

/// A number setting (Python float(v)).
pub fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        _ => None,
    }
}

/// Python `str(v)` of a JSON value (as the Python formatted it: True / None / ints / floats).
pub fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                py_float(f)
            } else {
                n.to_string()
            }
        }
        other => py_repr(other),
    }
}

/// Python repr of a float (`%r`): 120.0, 1.5, 1e+20.
pub fn py_float(f: f64) -> String {
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if f.fract() == 0.0 && f.abs() < 1e16 {
        format!("{f:.1}")
    } else {
        format!("{f}")
    }
}

/// Python repr of a JSON value (a list key printed with %s / str()).
pub fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => format!("'{s}'"),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(m) => format!(
            "{{{}}}",
            m.iter()
                .map(|(k, v)| format!("'{k}': {}", py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => py_str(other),
    }
}

/// `%g` of a float as the Python printed timeouts ("150", "2.5").
pub fn py_g(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{f}")
    }
}

/// `%.0f` (round half to even, as C's printf).
pub fn py_f0(f: f64) -> String {
    let r = f.round();
    let r = if (f - f.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 {
        r - f.signum()
    } else {
        r
    };
    format!("{}", r as i64)
}

/// A command's explicit refusal: code, detail, extra.
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub code: String,
    pub detail: String,
    pub extra: Map<String, Value>,
}

impl Refused {
    pub fn new(code: &str, detail: impl Into<String>) -> Refused {
        Refused {
            code: code.into(),
            detail: detail.into(),
            extra: Map::new(),
        }
    }
    pub fn with(mut self, k: &str, v: impl Into<Value>) -> Refused {
        self.extra.insert(k.into(), v.into());
        self
    }
}

type Res = Result<Value, Refused>;

/// The chat layer as the admin commands use it (chat_x360 `st.api`): None = chat_off.
pub trait ChatApi: Send + Sync {
    /// minutes None = mute_default_min, f64::INFINITY = perm
    fn mute(&self, xuid: &str, minutes: Option<f64>, by: &str) -> Value;
    fn unmute(&self, xuid: &str, by: &str) -> Value;
    fn mutes(&self) -> Value;
    fn chatlog(&self, n: i64, xuid: Option<&str>) -> Value;
    fn say(&self, text: &str, by: &str) -> Value;
}

/// The per-player record of SA2's fireteam watch events.
#[derive(Debug, Clone)]
struct FtEvent {
    leader: Option<String>,
    members: Vec<String>,
    t: f64,
}

#[derive(Debug, Clone)]
struct GotoPending {
    key: Value,
    instance_id: u64,
    until: f64,
}

#[derive(Default)]
struct State {
    jobs: HashMap<String, Value>,
    job_order: Vec<String>,
    job_seq: u64,
    /// xuid -> (since, last)
    seen: HashMap<String, (f64, f64)>,
    ft_events: HashMap<String, FtEvent>,
    watching: HashSet<String>,
    goto_pending: HashMap<String, GotoPending>,
}

/// The admin layer.
pub struct Admin {
    pub cfg: Mutex<AdminCfg>,
    /// the bap-gateway settings (ah_shared_instance, ah_scenario_by_activity, xdr_roster)
    pub settings: Mutex<Map<String, Value>>,
    pub hub: Arc<dyn Hub>,
    pub facts: Arc<dyn SocialFacts>,
    pub env: Arc<dyn Env>,
    pub log: LogFn,
    pub results: ResultFn,
    pub chat: OnceLock<Arc<dyn ChatApi>>,
    /// SRE_IDENTITY_REQUIRED=1 in the server's environment
    pub identity_env: bool,
    st: Mutex<State>,
}

/// The built-in activity names (admin_x360 BUILTIN_ACTIVITY_NAMES).
const BUILTIN_ACTIVITY_NAMES: [(&str, &str); 6] = [
    ("0", "The Tower"),
    ("40", "Patrol: Cosmodrome"),
    ("42", "Patrol: Venus"),
    ("46", "Crucible"),
    ("121", "Vault of Glass"),
    ("234", "The Devils' Lair"),
];

fn class_name(k: Option<i64>) -> Value {
    match k {
        Some(0) => json!("titan"),
        Some(1) => json!("hunter"),
        Some(2) => json!("warlock"),
        Some(v) => json!(v),
        None => Value::Null,
    }
}

fn fields(pairs: Vec<(&str, Value)>) -> Vec<(String, Value)> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn d2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}
fn d3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}
fn is_zero(p: [f64; 3]) -> bool {
    p.iter().all(|v| v.abs() < 1e-3)
}
fn r3(p: [f64; 3], n: i32) -> Value {
    json!([round_to(p[0], n), round_to(p[1], n), round_to(p[2], n)])
}
fn pos_of(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    Some([num(a.first()?)?, num(a.get(1)?)?, num(a.get(2)?)?])
}

/// `_flags`: (words without "force", force)
fn flags(args: &[String]) -> (Vec<String>, bool) {
    let force = args.iter().any(|w| w.eq_ignore_ascii_case("force"));
    (
        args.iter()
            .filter(|w| !w.eq_ignore_ascii_case("force"))
            .cloned()
            .collect(),
        force,
    )
}

fn serial_text(serial: &Value) -> String {
    py_str(serial)
}

impl Admin {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: AdminCfg,
        settings: Map<String, Value>,
        hub: Arc<dyn Hub>,
        facts: Arc<dyn SocialFacts>,
        env: Arc<dyn Env>,
        log: LogFn,
        results: ResultFn,
    ) -> Arc<Admin> {
        Arc::new(Admin {
            cfg: Mutex::new(cfg),
            settings: Mutex::new(settings),
            hub,
            facts,
            env,
            log,
            results,
            chat: OnceLock::new(),
            identity_env: std::env::var("SRE_IDENTITY_REQUIRED").as_deref() == Ok("1"),
            st: Mutex::new(State::default()),
        })
    }

    fn cfg(&self) -> AdminCfg {
        self.cfg
            .lock()
            .map(|c| c.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    fn settings(&self) -> Map<String, Value> {
        self.settings.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn line(&self, what: &str, mut f: Vec<(String, Value)>) {
        for (k, _) in f.iter_mut() {
            if k == "event" {
                *k = "ev".into();
            }
        }
        f.insert(0, ("what".into(), json!(what)));
        (self.log)(FEATURE, f);
    }

    // ---- facts --------------------------------------------------------------------------------------------------------------------------
    fn account(&self, xuid: &str) -> Option<AccountView> {
        self.facts.account(xuid)
    }
    fn current_char(&self, xuid: &str) -> Option<CharacterView> {
        self.account(xuid).and_then(|a| a.current(false).cloned())
    }
    fn xuid_of_account_id(&self, aid: i64) -> Option<String> {
        self.facts.account_by_id(aid).map(|a| a.xuid)
    }

    pub fn activity_name(&self, idx: Option<i64>) -> Value {
        let Some(idx) = idx else { return Value::Null };
        let mut names: HashMap<String, String> = BUILTIN_ACTIVITY_NAMES
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let settings = self.settings();
        if let Some(m) = settings
            .get("xdr_roster")
            .and_then(|r| r.get("activity_names"))
            .and_then(Value::as_object)
        {
            names.extend(m.iter().map(|(k, v)| (k.clone(), py_str(v))));
        }
        if let Some(m) = self
            .cfg()
            .raw
            .get("activity_names")
            .and_then(Value::as_object)
        {
            names.extend(m.iter().map(|(k, v)| (k.clone(), py_str(v))));
        }
        let name = names
            .get(&idx.to_string())
            .filter(|n| !n.is_empty())
            .cloned();
        let scen = settings
            .get("ah_scenario_by_activity")
            .and_then(|m| m.get(idx.to_string()))
            .filter(|v| frontier_shell::config::truthy(v))
            .map(py_str);
        match (name, scen) {
            (Some(n), Some(s)) => json!(format!("{n} ({s})")),
            (Some(n), None) => json!(n),
            (None, Some(s)) => json!(s),
            (None, None) => json!(format!("activity {idx}")),
        }
    }

    /// `membership`: the live instance a console is a member of (by the member's account XUID, else its identity)
    pub fn membership(&self, xuid: &str) -> Option<(InstanceView, MemberView)> {
        for inst in self.facts.instances() {
            if let Some(m) = inst
                .members
                .iter()
                .find(|m| m.xuid.as_deref() == Some(xuid))
            {
                let m = m.clone();
                return Some((inst, m));
            }
        }
        None
    }

    /// `identity_world`
    pub fn identity_world(&self) -> bool {
        self.identity_env
            || self
                .cfg()
                .raw
                .get("require_identity")
                .is_some_and(frontier_shell::config::truthy)
            || self.hub.identity_world()
    }

    /// `admin_identity` -> "verified" / "unverified"
    pub fn admin_identity(&self, admin: &str, need_link: bool) -> Result<&'static str, Refused> {
        if !self.identity_world() {
            self.line(
                "unverified",
                fields(vec![("admin", json!(admin)), ("hint", json!("no gateway identity on this world: the admin console is taken from the plain hello / account"))]),
            );
            return Ok("unverified");
        }
        let (b, u) = self.hub.link_status(admin);
        if u > 0 {
            return Err(Refused::new(
                "admin_not_verified",
                format!("{u} notice connection(s) name the admin's XUID without the gateway's SRX1 binding"),
            ));
        }
        if need_link && b == 0 {
            return Err(Refused::new(
                "admin_not_verified",
                "the admin console has no gateway-bound notice link",
            ));
        }
        Ok("verified")
    }

    /// `admin_membership`: on an identity world only a member whose link the gateway bound to the admin's XUID
    fn admin_membership(&self, admin: &str) -> Option<(InstanceView, MemberView)> {
        if !self.identity_world() {
            return self.membership(admin);
        }
        for inst in self.facts.instances() {
            if let Some(m) = inst
                .members
                .iter()
                .find(|m| m.identity.as_deref().and_then(hex16).as_deref() == Some(admin))
            {
                let m = m.clone();
                return Some((inst, m));
            }
        }
        None
    }

    /// `fireteam_of` (worldserver.FIRETEAM_LEADERS)
    fn fireteam_of(&self, xuid: &str) -> Option<Value> {
        let acc = self.account(xuid)?;
        let leaders = self.facts.fireteam_leaders();
        let aid = acc.account_id;
        let lead = leaders.iter().find(|(m, _)| *m == aid).map(|(_, l)| *l);
        if lead.is_none() && !leaders.iter().any(|(_, l)| *l == aid) {
            return None;
        }
        let lead = lead.unwrap_or(aid);
        let mut rest: Vec<i64> = leaders
            .iter()
            .filter(|(m, l)| *l == lead && *m != lead)
            .map(|(m, _)| *m)
            .collect();
        rest.sort();
        let mut members = vec![lead];
        members.extend(rest);
        let x = |a: i64| {
            self.xuid_of_account_id(a)
                .unwrap_or_else(|| format!("account {a}"))
        };
        Some(
            json!({"leader": x(lead), "members": members.iter().map(|a| x(*a)).collect::<Vec<_>>(),
                    "source": "worldserver.FIRETEAM_LEADERS (stale after an in-game Promote to Leader)"}),
        )
    }

    /// `online`: xuid -> sorted vias
    pub fn online(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for p in self.hub.players() {
            if let Some(x) = hex16(&p).filter(|x| *x == p) {
                out.entry(x).or_default().insert("notice".into());
            }
        }
        for inst in self.facts.instances() {
            for m in &inst.members {
                if let Some(x) = &m.xuid {
                    out.entry(x.clone()).or_default().insert("instance".into());
                }
            }
        }
        for x in self.facts.gateway_online() {
            out.entry(x).or_default().insert("gateway".into());
        }
        out.into_iter()
            .map(|(k, v)| (k, v.into_iter().collect()))
            .collect()
    }

    /// `_name`
    pub fn name(&self, xuid: &str) -> String {
        if let Some(n) = self
            .current_char(xuid)
            .and_then(|c| c.name)
            .filter(|n| !n.is_empty())
        {
            return n;
        }
        let tail: String = {
            let c: Vec<char> = xuid.chars().collect();
            c[c.len().saturating_sub(4)..].iter().collect()
        };
        format!("Guardian {tail}")
    }

    /// `resolve`: a XUID, a character name (any case) or a unique prefix of either
    pub fn resolve(&self, query: &str, online_only: bool) -> Result<String, Refused> {
        let q = query.trim();
        if q.is_empty() {
            return Err(Refused::new("bad_player", "no player named"));
        }
        let on = self.online();
        let mut accounts: BTreeMap<String, Option<AccountView>> = BTreeMap::new();
        for a in self.facts.accounts() {
            if !a.xuid.is_empty() {
                accounts.insert(a.xuid.clone(), Some(a));
            }
        }
        for x in on.keys() {
            if !accounts.contains_key(x) {
                accounts.insert(x.clone(), self.account(x));
            }
        }
        let pool: BTreeMap<&String, &Option<AccountView>> = accounts
            .iter()
            .filter(|(x, _)| !online_only || on.contains_key(*x))
            .collect();
        if let Some(exact) = hex16(q) {
            if pool.contains_key(&exact) {
                return Ok(exact);
            }
        }
        let ql = q.to_lowercase();
        let names = |a: &Option<AccountView>, f: &dyn Fn(&str) -> bool| {
            a.as_ref().is_some_and(|a| {
                a.characters
                    .iter()
                    .any(|c| f(&c.name.clone().unwrap_or_default().to_lowercase()))
            })
        };
        let by_name: Vec<String> = pool
            .iter()
            .filter(|(_, a)| names(a, &|n| n == ql))
            .map(|(x, _)| (*x).clone())
            .collect();
        let cands = |v: &[String], n: usize| -> Value {
            json!(v
                .iter()
                .take(n)
                .map(|x| json!([x, self.name(x)]))
                .collect::<Vec<_>>())
        };
        if by_name.len() == 1 {
            return Ok(by_name[0].clone());
        }
        if by_name.len() > 1 {
            let on_only: Vec<&String> = by_name.iter().filter(|x| on.contains_key(*x)).collect();
            if on_only.len() == 1 {
                return Ok(on_only[0].clone());
            }
            return Err(Refused::new(
                "ambiguous",
                format!("{} players are named '{q}'", by_name.len()),
            )
            .with("candidates", cands(&by_name, usize::MAX)));
        }
        let pre: Vec<String> = pool
            .iter()
            .filter(|(x, a)| x.to_lowercase().starts_with(&ql) || names(a, &|n| n.starts_with(&ql)))
            .map(|(x, _)| (*x).clone())
            .collect();
        if pre.len() > 1 {
            let on_only: Vec<&String> = pre.iter().filter(|x| on.contains_key(*x)).collect();
            if on_only.len() == 1 {
                return Ok(on_only[0].clone());
            }
            return Err(
                Refused::new("ambiguous", format!("'{q}' matches {} players", pre.len()))
                    .with("candidates", cands(&pre, 12)),
            );
        }
        if pre.len() == 1 {
            return Ok(pre[0].clone());
        }
        Err(Refused::new(
            "no_such_player",
            format!("no console or account matches '{q}'"),
        ))
    }

    /// `describe_player`: one row of `who` / `find`
    pub fn describe_player(&self, xuid: &str, on: &BTreeMap<String, Vec<String>>) -> Value {
        let mut char = self.current_char(xuid);
        let mem = self.membership(xuid);
        if let Some((_, m)) = &mem {
            if let Some(c) = &m.character {
                char = Some(c.clone());
            }
        }
        let cfg = self.cfg();
        let name = char
            .as_ref()
            .and_then(|c| c.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| self.name(xuid));
        let mut row = Map::new();
        row.insert("xuid".into(), json!(xuid));
        row.insert("name".into(), json!(name));
        row.insert("online".into(), json!(on.contains_key(xuid)));
        row.insert(
            "via".into(),
            json!(on.get(xuid).cloned().unwrap_or_default()),
        );
        row.insert("admin".into(), json!(cfg.admins.contains_key(xuid)));
        if let Some(c) = &char {
            row.insert("class".into(), class_name(c.class));
            row.insert("level".into(), json!(c.level));
            row.insert("character_id".into(), json!(c.id));
        }
        if let Some((inst, m)) = &mem {
            row.insert("state".into(), json!("activity"));
            row.insert("activity".into(), json!(inst.activity_index));
            row.insert(
                "activity_name".into(),
                self.activity_name(inst.activity_index),
            );
            row.insert("instance".into(), inst.key.clone());
            row.insert("member".into(), json!(m.index));
            row.insert("bubble".into(), json!(m.bubble));
        } else {
            row.insert(
                "state".into(),
                json!(if on.contains_key(xuid) {
                    "orbit"
                } else {
                    "offline"
                }),
            );
        }
        let now = self.env.now();
        let ev = self.st().ft_events.get(xuid).cloned();
        let ft = self.fireteam_of(xuid);
        if let Some(ev) = ev.filter(|e| e.leader.is_some()) {
            let leader = ev.leader.clone().unwrap_or_default();
            row.insert(
                "fireteam".into(),
                json!({"leader": leader, "leader_name": self.name(&leader),
                "members": ev.members.iter().map(|x| json!([x, self.name(x)])).collect::<Vec<_>>(),
                "source": "client", "age_s": round_to(now - ev.t, 1)}),
            );
        } else if let Some(ft) = ft {
            let leader = ft["leader"].as_str().unwrap_or("").to_string();
            let leader_name = if hex16(&leader).is_some() {
                json!(self.name(&leader))
            } else {
                Value::Null
            };
            let members: Vec<Value> = ft["members"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|x| {
                    let x = x.as_str().unwrap_or("");
                    json!([
                        x,
                        if hex16(x).is_some() {
                            json!(self.name(x))
                        } else {
                            Value::Null
                        }
                    ])
                })
                .collect();
            row.insert(
                "fireteam".into(),
                json!({"leader": leader, "leader_name": leader_name, "members": members,
                "source": "server (FIRETEAM_LEADERS)"}),
            );
        }
        let mut caps = self.hub.caps(xuid);
        caps.sort();
        row.insert("caps".into(), json!(caps));
        if let Some((since, last)) = self.st().seen.get(xuid).copied() {
            row.insert("since".into(), json!(round_to(since, 1)));
            row.insert("seen_ago_s".into(), json!(round_to(now - last, 1)));
        }
        Value::Object(row)
    }

    /// `admin_for`
    fn admin_for(&self, as_xuid: &Value) -> Result<String, Refused> {
        let admins = self.cfg().admins;
        let empty = match as_xuid {
            Value::Null => true,
            Value::String(s) => s.is_empty(),
            _ => false,
        };
        if empty {
            if admins.len() == 1 {
                return Ok(admins.keys().next().cloned().unwrap_or_default());
            }
            return Err(Refused::new(
                "not_admin",
                if admins.is_empty() {
                    "this world has no admins"
                } else {
                    "several admins: name one with \"as\""
                },
            ));
        }
        match hex16_value(as_xuid) {
            Some(x) if admins.contains_key(&x) => Ok(x),
            _ => Err(Refused::new(
                "not_admin",
                format!("{} is not an admin of this world", py_str(as_xuid)),
            )),
        }
    }

    // ---- jobs ---------------------------------------------------------------------------------------------------------------------------
    fn new_job(&self, cmd: &str, args: &[String], admin: &str, serial: &Value) -> String {
        let max = self.cfg().f("max_jobs", 50.0) as usize;
        let now = self.env.now();
        let mut st = self.st();
        st.job_seq += 1;
        let jid = format!("j{}", st.job_seq);
        st.jobs.insert(
            jid.clone(),
            json!({"id": jid, "cmd": cmd, "args": args, "as": admin, "serial": serial,
            "t0": round_to(now, 1), "state": "running", "steps": [], "result": null}),
        );
        st.job_order.push(jid.clone());
        while st.job_order.len() > max {
            let old = st.job_order.remove(0);
            st.jobs.remove(&old);
        }
        jid
    }

    fn step(&self, jid: &str, cmd: &str, what: &str, kw: Vec<(&str, Value)>) {
        let now = self.env.now();
        {
            let mut st = self.st();
            if let Some(job) = st.jobs.get_mut(jid) {
                let t0 = job["t0"].as_f64().unwrap_or(now);
                let mut rec = Map::new();
                rec.insert("t".into(), json!(round_to(now - t0, 1)));
                rec.insert("step".into(), json!(what));
                for (k, v) in &kw {
                    rec.insert((*k).into(), v.clone());
                }
                if let Some(a) = job["steps"].as_array_mut() {
                    a.push(Value::Object(rec));
                }
            }
        }
        let mut f = vec![
            ("job".to_string(), json!(jid)),
            ("cmd".to_string(), json!(cmd)),
            ("step".to_string(), json!(what)),
        ];
        f.extend(kw.into_iter().map(|(k, v)| (k.to_string(), v)));
        self.line("job_step", f);
    }

    fn finish_job(
        &self,
        jid: &str,
        ok: bool,
        result: Option<Value>,
        error: Option<&str>,
        detail: Option<&str>,
    ) {
        let now = self.env.now();
        let (cmd, serial, job) = {
            let mut st = self.st();
            let Some(job) = st.jobs.get_mut(jid) else {
                return;
            };
            job["state"] = json!(if ok { "done" } else { "failed" });
            job["result"] = if ok {
                result.clone().unwrap_or(Value::Null)
            } else {
                let mut m = Map::new();
                m.insert("error".into(), json!(error));
                m.insert("detail".into(), json!(detail));
                if let Some(Value::Object(r)) = &result {
                    m.extend(r.clone());
                }
                Value::Object(m)
            };
            job["t_end"] = json!(round_to(now, 1));
            (job["cmd"].clone(), job["serial"].clone(), job.clone())
        };
        self.line(
            "job_end",
            fields(vec![
                ("job", json!(jid)),
                ("cmd", cmd),
                ("ok", json!(ok)),
                ("result", result.unwrap_or(Value::Null)),
                ("error", json!(error)),
                ("detail", json!(detail)),
            ]),
        );
        (self.results)(
            &json!({"serial": format!("{}.job", serial_text(&serial)), "cmd": "job", "ok": ok, "result": job}),
        );
    }

    /// A job's record (CMD-1's jobs_tick reads the outcome), None when unknown / expired.
    pub fn job(&self, jid: &str) -> Option<Value> {
        self.st().jobs.get(jid).cloned()
    }

    fn job_state(&self, jid: &str) -> String {
        self.st()
            .jobs
            .get(jid)
            .and_then(|j| j["state"].as_str().map(String::from))
            .unwrap_or_default()
    }

    /// `_run_job`: the body as a task (or inline in tests); a refusal ends the job failed with its extra.
    async fn run_job(self: &Arc<Self>, jid: String, body: BoxFuture<Res>) {
        let me = self.clone();
        let fut: BoxFuture<()> = Box::pin(async move {
            match body.await {
                Ok(_) => {}
                Err(r) => {
                    let extra = (!r.extra.is_empty()).then(|| Value::Object(r.extra.clone()));
                    me.finish_job(&jid, false, extra, Some(&r.code), Some(&r.detail));
                }
            }
            if me.job_state(&jid) == "running" {
                me.finish_job(
                    &jid,
                    false,
                    None,
                    Some("internal"),
                    Some("the job ended without an outcome"),
                );
            }
        });
        if let Err(fut) = self.spawn_or_return(fut) {
            fut.await;
        }
    }

    fn spawn_or_return(&self, fut: BoxFuture<()>) -> Result<(), BoxFuture<()>> {
        // Env::spawn consumes the future; tests' env refuses (returns false) without running it, so hand it back by
        // wrapping in a shared slot.
        let slot = Arc::new(Mutex::new(Some(fut)));
        let s2 = slot.clone();
        let wrapper: BoxFuture<()> = Box::pin(async move {
            let f = s2.lock().ok().and_then(|mut g| g.take());
            if let Some(f) = f {
                f.await;
            }
        });
        if self.env.spawn(wrapper) {
            return Ok(());
        }
        let f = slot.lock().ok().and_then(|mut g| g.take());
        match f {
            Some(f) => Err(f),
            None => Ok(()),
        }
    }

    /// `_wait`: poll `cond` until truthy or `timeout` s pass (every `every` s)
    async fn wait(
        &self,
        cond: &(dyn Fn() -> bool + Send + Sync),
        timeout: f64,
        every: f64,
    ) -> bool {
        let end = self.env.now() + timeout;
        loop {
            let v = cond();
            if v || self.env.now() >= end {
                return v;
            }
            self.env.sleep(every).await;
        }
    }

    // ---- requests on the notice link ---------------------------------------------------------------------------------------------------
    async fn request(
        &self,
        player: &str,
        kind: &str,
        payload: Map<String, Value>,
    ) -> Result<Option<Value>, Refused> {
        let timeout = self.cfg().f("request_timeout_s", 10.0);
        let timeout = if timeout == 0.0 { 10.0 } else { timeout };
        match self.hub.request(player, kind, payload, timeout) {
            None => Err(Refused::new(
                "no_notice_link",
                format!("{player} has no notice link"),
            )),
            Some(f) => Ok(f.await),
        }
    }

    async fn where_of(&self, player: &str) -> Result<(Option<[f64; 3]>, Option<String>), Refused> {
        let msg = self.request(player, "where", Map::new()).await?;
        match msg {
            Some(m) if m.get("ok").is_some_and(frontier_shell::config::truthy) => {
                let p = [
                    m.get("x").and_then(num),
                    m.get("y").and_then(num),
                    m.get("z").and_then(num),
                ];
                match p {
                    [Some(x), Some(y), Some(z)] => Ok((Some([x, y, z]), None)),
                    _ => Err(Refused::new(
                        "internal",
                        "ValueError: a where reply without x / y / z",
                    )),
                }
            }
            other => {
                let why = other
                    .as_ref()
                    .and_then(|m| m.get("why"))
                    .filter(|v| frontier_shell::config::truthy(v))
                    .map(py_str)
                    .unwrap_or_else(|| "no answer (timeout)".into());
                Ok((None, Some(why)))
            }
        }
    }

    /// `_stable_where`: two reads 3 s apart within 0.5 m
    async fn stable_where(
        &self,
        jid: &str,
        cmd: &str,
        player: &str,
        who: &str,
        wait_s: f64,
    ) -> Result<(Option<[f64; 3]>, Option<String>), Refused> {
        let end = self.env.now() + wait_s;
        let (mut last, mut said): (Option<[f64; 3]>, Option<String>) = (None, None);
        loop {
            let (mut pos, mut why) = self.where_of(player).await?;
            if pos.is_some_and(is_zero) {
                pos = None;
                why = Some("zero read (not spawned)".into());
            }
            if let (Some(p), Some(l)) = (pos, last) {
                if d3(p, l) <= 0.5 {
                    return Ok((Some(p), None));
                }
            }
            if let Some(w) = &why {
                if Some(w) != said.as_ref() {
                    self.step(jid, cmd, &format!("wait_{who}"), vec![("why", json!(w))]);
                    said = Some(w.clone());
                }
            }
            last = pos;
            if self.env.now() >= end {
                return Ok((
                    None,
                    Some(why.unwrap_or_else(|| {
                        format!("not still for 3 s within {} s", py_f0(wait_s))
                    })),
                ));
            }
            self.env.sleep(3.0).await;
        }
    }

    /// `place_next_to`
    async fn place_next_to(
        &self,
        jid: &str,
        cmd: &str,
        admin: &str,
        target: &str,
        tries: u32,
    ) -> Result<Map<String, Value>, Refused> {
        let c = self.cfg();
        let (off, hold, wait_s) = (
            c.f("place_m", 2.0),
            c.f("place_hold_m", 1.5),
            c.f("spawn_wait_s", 120.0),
        );
        let mut last_why: Option<String> = None;
        for n in 1..=tries {
            let w = if n == 1 { wait_s } else { 10.0 };
            let (tpos, why) = self.stable_where(jid, cmd, target, "target", w).await?;
            let Some(tpos) = tpos else {
                last_why = Some(format!("target where: {}", why.unwrap_or_default()));
                continue;
            };
            let (apos, why) = self.stable_where(jid, cmd, admin, "admin", w).await?;
            let Some(apos) = apos else {
                last_why = Some(format!("admin where: {}", why.unwrap_or_default()));
                continue;
            };
            let (dx, dy) = (apos[0] - tpos[0], apos[1] - tpos[1]);
            let d = dx.hypot(dy);
            let (ux, uy) = if d > 0.1 {
                (dx / d, dy / d)
            } else {
                (1.0, 0.0)
            };
            let goal = [tpos[0] + ux * off, tpos[1] + uy * off, tpos[2]];
            self.step(
                jid,
                cmd,
                "where",
                vec![
                    ("target", r3(tpos, 2)),
                    ("admin", r3(apos, 2)),
                    ("goal", r3(goal, 2)),
                    ("distance_m", json!(round_to(d3(apos, goal), 1))),
                    ("n", json!(n)),
                ],
            );
            let (mut cur, mut steps) = (apos, 0);
            while d3(cur, goal) > 480.0 && steps < 8 {
                let f = 400.0 / d3(cur, goal);
                let mid = [
                    cur[0] + (goal[0] - cur[0]) * f,
                    cur[1] + (goal[1] - cur[1]) * f,
                    cur[2] + (goal[2] - cur[2]) * f,
                ];
                let msg = self
                    .teleport(admin, mid, (d3(cur, mid) + 20.0).min(500.0))
                    .await?;
                steps += 1;
                let Some(m) =
                    msg.filter(|m| m.get("ok").is_some_and(frontier_shell::config::truthy))
                else {
                    break;
                };
                cur = m.get("after").and_then(pos_of).unwrap_or(mid);
            }
            let msg = self
                .teleport(admin, goal, (d3(cur, goal) + 20.0).min(500.0))
                .await?;
            let ok = msg
                .as_ref()
                .is_some_and(|m| m.get("ok").is_some_and(frontier_shell::config::truthy));
            let get = |k: &str| {
                msg.as_ref()
                    .and_then(|m| m.get(k))
                    .cloned()
                    .unwrap_or(Value::Null)
            };
            let why_t = msg
                .as_ref()
                .and_then(|m| m.get("why"))
                .filter(|v| frontier_shell::config::truthy(v))
                .map(py_str)
                .unwrap_or_else(|| "no answer (timeout)".into());
            self.step(
                jid,
                cmd,
                "teleport",
                vec![
                    ("ok", json!(ok)),
                    ("why", if ok { Value::Null } else { json!(why_t) }),
                    ("after", get("after")),
                    ("tries", get("tries")),
                    ("steps", if steps > 0 { json!(steps) } else { Value::Null }),
                    ("n", json!(n)),
                ],
            );
            if !ok {
                last_why = Some(format!("teleport: {why_t}"));
                self.env.sleep(f64::from(n)).await;
                continue;
            }
            let (mut good, mut vpos, mut tnow, mut why) = (false, None, None, None);
            for (k, nap) in [2.0, 4.0].into_iter().enumerate() {
                self.env.sleep(nap).await;
                let (p, w) = self.where_of(admin).await?;
                vpos = p;
                why = w;
                good = vpos.is_some_and(|v| !is_zero(v) && d2(v, goal) <= hold);
                tnow = self.where_of(target).await?.0;
                self.step(
                    jid,
                    cmd,
                    "verify",
                    vec![
                        ("ok", json!(good)),
                        ("at_s", json!(if k == 0 { 2.0 } else { 6.0 })),
                        ("pos", vpos.map_or(Value::Null, |v| r3(v, 2))),
                        (
                            "dist_to_goal_xy",
                            vpos.map_or(Value::Null, |v| json!(round_to(d2(v, goal), 2))),
                        ),
                        (
                            "dist_to_target_xy",
                            match (vpos, tnow) {
                                (Some(v), Some(t)) => json!(round_to(d2(v, t), 2)),
                                _ => Value::Null,
                            },
                        ),
                    ],
                );
                if !good {
                    break;
                }
            }
            if good {
                let v = vpos.unwrap_or(goal);
                let t = tnow.unwrap_or(tpos);
                let mut out = Map::new();
                out.insert("ok".into(), json!(true));
                out.insert("pos".into(), r3(v, 2));
                out.insert("target".into(), r3(t, 2));
                out.insert("dist_to_target_xy".into(), json!(round_to(d2(v, t), 2)));
                out.insert("tries".into(), json!(n));
                return Ok(out);
            }
            last_why = Some(format!(
                "did not hold ({})",
                why.unwrap_or_else(|| "moved away".into())
            ));
        }
        let mut out = Map::new();
        out.insert("ok".into(), json!(false));
        out.insert("why".into(), json!(last_why));
        out.insert("tries".into(), json!(tries));
        Ok(out)
    }

    async fn teleport(
        &self,
        admin: &str,
        p: [f64; 3],
        max_m: f64,
    ) -> Result<Option<Value>, Refused> {
        let payload = json!({"x": p[0], "y": p[1], "z": p[2], "max_m": max_m});
        self.request(
            admin,
            "teleport",
            payload.as_object().cloned().unwrap_or_default(),
        )
        .await
    }

    // ---- commands -----------------------------------------------------------------------------------------------------------------------
    fn cmd_admins(&self) -> Res {
        let on = self.online();
        let admins: Vec<Value> = self
            .cfg()
            .admins
            .iter()
            .map(|(x, l)| json!({"xuid": x, "label": l, "online": on.contains_key(x), "name": self.name(x)}))
            .collect();
        Ok(json!({ "admins": admins }))
    }

    fn cmd_who(&self) -> Res {
        let on = self.online();
        let mut rows: Vec<Value> = on.keys().map(|x| self.describe_player(x, &on)).collect();
        rows.sort_by_key(|r| {
            (
                r["state"] != json!("activity"),
                py_repr(&r["instance"]),
                r["member"].as_i64().unwrap_or(99),
                r["name"].as_str().unwrap_or("").to_lowercase(),
            )
        });
        Ok(json!({"count": rows.len(), "consoles": rows}))
    }

    fn cmd_instances(&self) -> Res {
        let now = self.env.now();
        let mut out = Vec::new();
        for inst in self.facts.instances() {
            let members: Vec<Value> = inst
                .members
                .iter()
                .map(|m| {
                    let name = m
                        .character
                        .as_ref()
                        .and_then(|c| c.name.clone())
                        .filter(|n| !n.is_empty())
                        .map(Value::from)
                        .or_else(|| m.xuid.as_ref().map(|x| json!(self.name(x))))
                        .unwrap_or(Value::Null);
                    json!({"index": m.index, "xuid": m.xuid, "name": name, "bubble": m.bubble,
                           "machine": m.machine.map(|b| frontier_shell::log::hex(&b))})
                })
                .collect();
            let mut res: Vec<_> = inst.reserved.clone();
            res.sort_by_key(|r| r.index.unwrap_or(0));
            let res: Vec<Value> = res
                .iter()
                .map(|r| json!({"index": r.index, "machine": frontier_shell::log::hex(&r.machine), "by": r.by, "age_s": r.age_s.map(|a| round_to(a, 1))}))
                .collect();
            out.push(json!({"key": inst.key, "activity": inst.activity_index, "activity_name": self.activity_name(inst.activity_index),
                "host_id": format!("0x{:016X}", inst.host_id), "members": members, "reserved": if res.is_empty() { Value::Null } else { json!(res) },
                "pending": inst.pending, "age_s": if inst.created > 0.0 { json!(round_to(now - inst.created, 1)) } else { Value::Null }}));
        }
        Ok(json!({"count": out.len(), "instances": out}))
    }

    fn cmd_find(&self, args: &[String]) -> Res {
        if args.is_empty() {
            return Err(Refused::new("usage", "find <name | XUID | prefix>"));
        }
        let x = self.resolve(&args.join(" "), false)?;
        Ok(self.describe_player(&x, &self.online()))
    }

    async fn cmd_where(&self, args: &[String]) -> Res {
        if args.is_empty() {
            return Err(Refused::new("usage", "where <player>"));
        }
        let x = self.resolve(&args.join(" "), false)?;
        let mem = self.membership(&x);
        let mut out = json!({"xuid": x, "name": self.name(&x), "instance": mem.as_ref().map(|(i, _)| i.key.clone()),
            "bubble": mem.as_ref().and_then(|(_, m)| m.bubble),
            "state": if mem.is_some() { "activity" } else if self.online().contains_key(&x) { "orbit" } else { "offline" }});
        if !self.hub.players().contains(&x) {
            out["pos"] = Value::Null;
            out["why"] = json!("no notice link");
            return Ok(out);
        }
        let (pos, why) = self.where_of(&x).await?;
        out["pos"] = pos.map_or(Value::Null, |p| r3(p, 3));
        if let Some(w) = why {
            out["why"] = json!(w);
        }
        Ok(out)
    }

    /// `_admin_invite` -> (deliver, reached, body)
    fn admin_invite(
        &self,
        host: &str,
        invitee: &str,
        force: bool,
    ) -> Result<(String, usize, Map<String, Value>), Refused> {
        if !self.facts.has_broker() {
            return Err(Refused::new(
                "no_broker",
                "no invite broker runs (the fireteam layer xdr_fireteam.broker, or roster_x360)",
            ));
        }
        let deliver = if self.hub.caps(invitee).iter().any(|c| c == CAP_INVITE) {
            "notice"
        } else {
            "ready"
        };
        let Some(ans) = self.facts.admin_invite(host, invitee, deliver, force) else {
            return Err(Refused::new(
                "no_broker",
                "no invite broker runs (the fireteam layer xdr_fireteam.broker, or roster_x360)",
            ));
        };
        if ans.code != 200 {
            let reason = ans
                .body
                .get("reason")
                .filter(|v| frontier_shell::config::truthy(v))
                .map(py_str)
                .unwrap_or_else(|| "refused".into());
            let mut r = Refused::new(&reason, format!("broker {}", ans.code));
            for k in ["members", "capacity", "open", "retry_after", "host"] {
                if let Some(v) = ans.body.get(k) {
                    r.extra.insert(k.into(), v.clone());
                }
            }
            return Err(r);
        }
        let mut deliver = deliver.to_string();
        let mut sent = 0;
        if deliver == "notice" {
            let inv = ans.invite.clone().unwrap_or_default();
            sent = self.hub.send(
                invitee,
                &json!({"type": "invite", "xinvite_hex": frontier_shell::log::hex(&inv)}),
            );
            if sent == 0 {
                deliver = "notice (not reached)".into();
            }
        }
        Ok((deliver, sent, ans.body))
    }

    async fn cmd_join(self: &Arc<Self>, admin: &str, args: &[String], serial: &Value) -> Res {
        let (rest, force) = flags(args);
        if rest.is_empty() {
            return Err(Refused::new("usage", "join <player> [force]"));
        }
        let target = self.resolve(&rest.join(" "), false)?;
        if target == admin {
            return Err(Refused::new("self", "that is the admin"));
        }
        let Some((tinst, _)) = self.membership(&target) else {
            return Err(Refused::new("target_in_orbit", format!("{} is in no activity (nothing to join; an invite into a fireteam whose host is in orbit fails, BEACON_FT-7)", self.name(&target))));
        };
        let need = self.hub.caps(admin).iter().any(|c| c == CAP_INVITE);
        self.admin_identity(admin, need)?;
        let ainst = self.admin_membership(admin).map(|(i, _)| i);
        if ainst.as_ref().is_some_and(|a| a.id == tinst.id) {
            return Err(Refused::new(
                "already_in",
                "the admin is a member of that instance already",
            ));
        }
        if let Some(a) = ainst.as_ref().filter(|_| !force) {
            return Err(Refused::new(
                "admin_not_in_orbit",
                format!(
                    "the admin console is in another activity ({}): go to orbit first, or force",
                    py_repr(&a.key)
                ),
            ));
        }
        let (deliver, sent, body) = self.admin_invite(&target, admin, force)?;
        let jid = self.new_job("join", args, admin, serial);
        self.step(
            &jid,
            "join",
            "invite",
            vec![
                ("host", json!(target)),
                ("invitee", json!(admin)),
                ("deliver", json!(deliver)),
                ("reached", json!(sent)),
                ("etag", body.get("etag").cloned().unwrap_or(Value::Null)),
                (
                    "members",
                    body.get("members").cloned().unwrap_or(Value::Null),
                ),
            ],
        );
        let key = tinst.key.clone();
        let me = self.clone();
        let (admin_s, target_s, jid2, key2, deliver2) = (
            admin.to_string(),
            target.clone(),
            jid.clone(),
            key.clone(),
            deliver.clone(),
        );
        let etag = body.get("etag").and_then(Value::as_str).map(String::from);
        let tid = tinst.id;
        let body_f: BoxFuture<Res> = Box::pin(async move {
            let wait_s = me.cfg().f("join_wait_s", 150.0);
            let m2 = me.clone();
            let a2 = admin_s.clone();
            let got = me
                .wait(
                    &move || m2.admin_membership(&a2).is_some_and(|(i, _)| i.id == tid),
                    wait_s,
                    1.0,
                )
                .await;
            let guard = me.facts.invited_by(&admin_s, &target_s);
            if got {
                let am = me.admin_membership(&admin_s).map(|(_, m)| m);
                me.step(
                    &jid2,
                    "join",
                    "member",
                    vec![
                        ("instance", key2.clone()),
                        ("member", json!(am.as_ref().and_then(|m| m.index))),
                    ],
                );
                let m3 = me.clone();
                let a3 = admin_s.clone();
                me.wait(
                    &move || {
                        m3.admin_membership(&a3)
                            .and_then(|(_, m)| m.bubble)
                            .is_some()
                    },
                    60.0,
                    2.0,
                )
                .await;
                let am = me.admin_membership(&admin_s).map(|(_, m)| m);
                me.finish_job(&jid2, true, Some(json!({"instance": key2, "member": am.as_ref().and_then(|m| m.index),
                    "bubble": am.as_ref().and_then(|m| m.bubble), "guard": guard, "fireteam": me.fireteam_of(&admin_s)})), None, None);
            } else {
                let dropped = me.facts.drop_invite(&admin_s, etag.as_deref(), tid);
                me.finish_job(&jid2, false, Some(json!({"instance": key2, "guard_before_drop": guard, "invite_dropped": dropped})), Some("timeout"),
                    Some(&format!("the admin console did not become a member of {} within {} s (deliver {deliver2}); the invite record is dropped",
                        py_repr(&key2), py_f0(wait_s))));
            }
            Ok(Value::Null)
        });
        self.run_job(jid.clone(), body_f).await;
        Ok(
            json!({"job": jid, "target": target, "name": self.name(&target), "instance": key, "deliver": deliver, "reached": sent}),
        )
    }

    fn shared_mode(&self) -> Option<&'static str> {
        match self.settings().get("ah_shared_instance") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => None,
            Some(Value::String(s)) if s == "off" || s == "solo" => None,
            Some(Value::String(s)) if s == "scenario" => Some("scenario"),
            Some(Value::String(s)) if s == "fireteam" => Some("fireteam"),
            Some(Value::Number(n)) if n.as_f64() == Some(0.0) => None,
            _ => Some("activity"),
        }
    }

    async fn cmd_goto(self: &Arc<Self>, admin: &str, args: &[String], serial: &Value) -> Res {
        let (rest, force) = flags(args);
        if rest.is_empty() {
            return Err(Refused::new("usage", "goto <player> [force]"));
        }
        let target = self.resolve(&rest.join(" "), false)?;
        if target == admin {
            return Err(Refused::new("self", "that is the admin"));
        }
        let Some((tinst, tm)) = self.membership(&target) else {
            return Err(Refused::new(
                "target_in_orbit",
                format!("{} is in no activity", self.name(&target)),
            ));
        };
        self.admin_identity(admin, true)?;
        let amem = self.admin_membership(admin);
        if let Some((ai, _)) = amem.as_ref().filter(|(ai, _)| ai.id != tinst.id) {
            return Err(Refused::new("admin_not_in_orbit", format!("the admin console is in another activity {}: go to orbit first (a chain from inside a shared instance would end it for every member)", py_repr(&ai.key))));
        }
        if !self.hub.players().iter().any(|p| p == admin) {
            return Err(Refused::new(
                "no_notice_link",
                "the admin console has no notice link",
            ));
        }
        let key = tinst.key.clone();
        if let Some((_, am)) = &amem {
            if am.bubble.is_some() && am.bubble != tm.bubble && !force {
                return Err(Refused::new("different_bubble", format!("admin in bubble {}, {} in bubble {}: a transfer order moves EVERY member of the instance (NOTES_BA BA-6); walk over, or goto ... force",
                    py_str(&json!(am.bubble)), self.name(&target), py_str(&json!(tm.bubble))))
                    .with("admin_bubble", json!(am.bubble)).with("target_bubble", json!(tm.bubble)));
            }
        }
        let by_join = amem.is_none() && self.cfg().s("goto_orbit", "join") != "chain";
        if amem.is_none() && !by_join && self.shared_mode().is_none() {
            return Err(Refused::new("not_shared", "this world shares no instances between strangers (ah_shared_instance off): goto_orbit \"join\""));
        }
        let invite = if by_join {
            Some(self.admin_invite(&target, admin, force)?)
        } else {
            None
        };
        let jid = self.new_job("goto", args, admin, serial);
        let idx = tinst.activity_index;
        if let Some((d, s, b)) = &invite {
            self.step(
                &jid,
                "goto",
                "invite",
                vec![
                    ("host", json!(target)),
                    ("invitee", json!(admin)),
                    ("deliver", json!(d)),
                    ("reached", json!(s)),
                    ("etag", b.get("etag").cloned().unwrap_or(Value::Null)),
                ],
            );
        }
        let route = if amem.is_some() {
            "same instance".to_string()
        } else if let Some((d, _, _)) = &invite {
            format!("join from orbit (deliver {d})")
        } else {
            format!("chain {} from orbit", py_str(&json!(idx)))
        };
        let me = self.clone();
        let (admin_s, target_s, jid2, key2) =
            (admin.to_string(), target.clone(), jid.clone(), key.clone());
        let tid = tinst.id;
        let body: BoxFuture<Res> = Box::pin(async move {
            me.goto_body(&jid2, &admin_s, &target_s, tid, key2, idx, invite, force)
                .await
        });
        self.run_job(jid.clone(), body).await;
        Ok(
            json!({"job": jid, "target": target, "name": self.name(&target), "instance": key, "route": route}),
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn goto_body(
        self: Arc<Self>,
        jid: &str,
        admin: &str,
        target: &str,
        tid: u64,
        key: Value,
        idx: Option<i64>,
        invite: Option<(String, usize, Map<String, Value>)>,
        force: bool,
    ) -> Res {
        let a = admin.to_string();
        let member_of = {
            let me = self.clone();
            let a = a.clone();
            move || me.admin_membership(&a).is_some_and(|(i, _)| i.id == tid)
        };
        let abubble = {
            let me = self.clone();
            let a = a.clone();
            move || me.admin_membership(&a).and_then(|(_, m)| m.bubble)
        };
        if self.admin_membership(admin).is_none() && invite.is_some() {
            let (deliver, _s, body) = invite.clone().unwrap_or_default();
            let wait_s = self.cfg().f("join_wait_s", 150.0);
            if !self.wait(&member_of, wait_s, 1.0).await {
                let dropped =
                    self.facts
                        .drop_invite(admin, body.get("etag").and_then(Value::as_str), tid);
                return Err(Refused::new("timeout", format!("the admin console did not join {}'s fireteam within {} s (deliver {deliver}); the invite record is dropped",
                    self.name(target), py_f0(wait_s))).with("invite_dropped", dropped));
            }
            let mi = self.admin_membership(admin).and_then(|(_, m)| m.index);
            self.step(
                jid,
                "goto",
                "member",
                vec![
                    ("instance", key.clone()),
                    ("member", json!(mi)),
                    ("via", json!("join")),
                ],
            );
        } else if self.admin_membership(admin).is_none() {
            let achar = self.current_char(admin);
            let (Some(achar), Some(idx)) = (achar.clone(), idx) else {
                return Err(Refused::new(
                    if achar.is_none() {
                        "no_character"
                    } else {
                        "no_activity"
                    },
                    "the admin has no character / the instance no activity index",
                ));
            };
            let wait_s = self.cfg().f("goto_wait_s", 240.0);
            if self.shared_mode() == Some("fireteam") {
                let until = self.env.now() + wait_s;
                self.st().goto_pending.insert(
                    admin.to_string(),
                    GotoPending {
                        key: key.clone(),
                        instance_id: tid,
                        until,
                    },
                );
            }
            let chain_serial = format!("admin:{jid}:chain");
            self.facts.queue_command(
                QueueKind::Character,
                QueuedCommand {
                    serial: chain_serial.clone(),
                    cmd: "chain".into(),
                    args: vec![idx.to_string(), "noend".into(), "orbit".into()],
                    player: achar.id.to_string(),
                    from_beat: Some("admin".into()),
                },
            );
            self.step(
                jid,
                "goto",
                "chain",
                vec![
                    ("activity", json!(idx)),
                    ("activity_name", self.activity_name(Some(idx))),
                    ("player", json!(achar.id)),
                    ("serial", json!(chain_serial)),
                ],
            );
            let got = self.wait(&member_of, wait_s, 2.0).await;
            self.st().goto_pending.remove(admin);
            if !got {
                let other = self.admin_membership(admin).map(|(i, _)| i.key);
                return Err(Refused::new("timeout", format!("the admin console is not a member of {} after {} s ({}; the admin's client needs the chain pokes)",
                    py_repr(&key), py_f0(wait_s), match other { Some(k) => format!("it is in {}", py_repr(&k)), None => "still in orbit".into() })));
            }
            let mi = self.admin_membership(admin).and_then(|(_, m)| m.index);
            self.step(
                jid,
                "goto",
                "member",
                vec![("instance", key.clone()), ("member", json!(mi))],
            );
            let mut settle = false;
            let end = self.env.now() + 60.0;
            loop {
                let (p, _) = self.where_of(admin).await?;
                if p.is_some_and(|p| !is_zero(p)) {
                    settle = true;
                    break;
                }
                if self.env.now() >= end {
                    break;
                }
                self.env.sleep(2.0).await;
            }
            self.step(jid, "goto", "spawned", vec![("ok", json!(settle))]);
        }
        if abubble().is_none() {
            let wait_s = self.cfg().f("spawn_wait_s", 120.0);
            let b2 = abubble.clone();
            let got = self.wait(&move || b2().is_some(), wait_s, 2.0).await;
            self.step(
                jid,
                "goto",
                "bubble",
                vec![("ok", json!(got)), ("bubble", json!(abubble()))],
            );
        }
        let am2 = self.admin_membership(admin).map(|(_, m)| m);
        let tm2 = self.membership(target);
        let Some((ti, tm2)) = tm2.filter(|(ti, _)| ti.id == tid) else {
            let _ = tm2;
            return Err(Refused::new(
                "target_left",
                format!("{} left the instance", self.name(target)),
            ));
        };
        let _ = ti;
        let ab = am2.as_ref().and_then(|m| m.bubble);
        if ab != tm2.bubble {
            if !force {
                return Err(Refused::new("different_bubble", format!("the admin is in {}'s instance (bubble {}, target bubble {}); a transfer moves every member (BA-6): goto ... force, or walk",
                    self.name(target), py_str(&json!(ab)), py_str(&json!(tm2.bubble))))
                    .with("instance", key.clone()).with("admin_bubble", json!(ab)).with("target_bubble", json!(tm2.bubble)));
            }
            let achar = am2
                .as_ref()
                .and_then(|m| m.character.clone())
                .or_else(|| self.current_char(admin));
            let tserial = format!("admin:{jid}:transfer");
            let tb = tm2.bubble.unwrap_or(0);
            self.facts.queue_command(
                QueueKind::Host,
                QueuedCommand {
                    serial: tserial.clone(),
                    cmd: "transfer".into(),
                    args: vec![tb.to_string()],
                    player: achar.map_or("None".into(), |c| c.id.to_string()),
                    from_beat: None,
                },
            );
            self.step(
                jid,
                "goto",
                "transfer",
                vec![
                    ("bubble", json!(tm2.bubble)),
                    ("serial", json!(tserial)),
                    ("note", json!("moves every member of the instance (BA-6)")),
                ],
            );
            let me = self.clone();
            let (a2, t2) = (admin.to_string(), target.to_string());
            let same = move || {
                me.admin_membership(&a2).and_then(|(_, m)| m.bubble)
                    == me.membership(&t2).and_then(|(_, m)| m.bubble)
            };
            if !self.wait(&same, 90.0, 2.0).await {
                return Err(Refused::new(
                    "transfer_timeout",
                    "the admin is not in the target's bubble 90 s after the transfer order",
                ));
            }
        }
        let mut res = self.place_next_to(jid, "goto", admin, target, 3).await?;
        res.insert("instance".into(), key);
        res.insert("bubble".into(), json!(abubble()));
        let ok = res.get("ok").is_some_and(|v| v == &json!(true));
        let why = res.get("why").map(py_str);
        if ok {
            self.finish_job(jid, true, Some(Value::Object(res)), None, None);
        } else {
            self.finish_job(
                jid,
                false,
                Some(Value::Object(res)),
                Some("placement"),
                why.as_deref(),
            );
        }
        Ok(Value::Null)
    }

    async fn cmd_pull(self: &Arc<Self>, admin: &str, args: &[String], serial: &Value) -> Res {
        let (rest, force) = flags(args);
        if rest.is_empty() {
            return Err(Refused::new("usage", "pull <player> [force]"));
        }
        let target = self.resolve(&rest.join(" "), false)?;
        if target == admin {
            return Err(Refused::new("self", "that is the admin"));
        }
        self.admin_identity(admin, false)?;
        let Some((ainst, _)) = self.admin_membership(admin) else {
            return Err(Refused::new(
                "admin_not_in_instance",
                "the admin console is in no activity (nothing to pull into)",
            ));
        };
        let tinst = self.membership(&target).map(|(i, _)| i);
        if tinst.as_ref().is_some_and(|t| t.id == ainst.id) {
            return Err(Refused::new(
                "already_in",
                format!("{} is in the admin's instance already", self.name(&target)),
            ));
        }
        if let Some(t) = tinst.as_ref().filter(|_| !force) {
            return Err(Refused::new(
                "target_not_in_orbit",
                format!(
                    "{} is in another activity {}: they would leave it (force to pull anyway)",
                    self.name(&target),
                    py_repr(&t.key)
                ),
            ));
        }
        let (deliver, sent, body) = self.admin_invite(admin, &target, force)?;
        let key = ainst.key.clone();
        let jid = self.new_job("pull", args, admin, serial);
        self.step(
            &jid,
            "pull",
            "invite",
            vec![
                ("host", json!(admin)),
                ("invitee", json!(target)),
                ("deliver", json!(deliver)),
                ("reached", json!(sent)),
                ("etag", body.get("etag").cloned().unwrap_or(Value::Null)),
                (
                    "members",
                    body.get("members").cloned().unwrap_or(Value::Null),
                ),
            ],
        );
        let me = self.clone();
        let (admin_s, target_s, jid2, key2) =
            (admin.to_string(), target.clone(), jid.clone(), key.clone());
        let aid = ainst.id;
        let etag = body.get("etag").and_then(Value::as_str).map(String::from);
        let job: BoxFuture<Res> = Box::pin(async move {
            let wait_s = me.cfg().f("join_wait_s", 150.0);
            let m2 = me.clone();
            let t2 = target_s.clone();
            let got = me
                .wait(
                    &move || m2.membership(&t2).is_some_and(|(i, _)| i.id == aid),
                    wait_s,
                    1.0,
                )
                .await;
            if got {
                let tm = me.membership(&target_s).map(|(_, m)| m);
                me.finish_job(
                    &jid2,
                    true,
                    Some(json!({"instance": key2, "member": tm.and_then(|m| m.index),
                    "guard": me.facts.invited_by(&target_s, &admin_s).unwrap_or(false)})),
                    None,
                    None,
                );
            } else {
                let dropped = me.facts.drop_invite(&target_s, etag.as_deref(), aid);
                me.finish_job(&jid2, false, Some(json!({"instance": key2, "invite_dropped": dropped})), Some("timeout"),
                    Some(&format!("{} did not become a member of {} within {} s; the invite record is dropped", me.name(&target_s), py_repr(&key2), py_f0(wait_s))));
            }
            Ok(Value::Null)
        });
        self.run_job(jid.clone(), job).await;
        Ok(
            json!({"job": jid, "target": target, "name": self.name(&target), "instance": key, "deliver": deliver, "reached": sent,
                  "etag": body.get("etag").cloned().unwrap_or(Value::Null), "members": body.get("members").cloned().unwrap_or(Value::Null)}),
        )
    }

    fn cmd_say(&self, args: &[String]) -> Res {
        if args.len() < 2 {
            return Err(Refused::new("usage", "say <player | all> <text>"));
        }
        let text: String = args[1..].join(" ").trim().chars().take(120).collect();
        let who = &args[0];
        let targets: Vec<String> = if who.eq_ignore_ascii_case("all") {
            self.hub
                .players()
                .into_iter()
                .filter(|p| hex16(p).is_some())
                .collect()
        } else {
            vec![self.resolve(who, false)?]
        };
        let mut reached = Map::new();
        let mut consoles = 0;
        for p in &targets {
            let n = self.hub.show(p, "admin", &text, "SERVER ADMIN", 8.0);
            if n > 0 {
                consoles += 1;
            }
            reached.insert(p.clone(), json!(n));
        }
        if !who.eq_ignore_ascii_case("all")
            && reached.get(&targets[0]).is_none_or(|v| v == &json!(0))
        {
            return Err(Refused::new(
                "no_notice_link",
                format!("{} has no notice link", self.name(&targets[0])),
            ));
        }
        Ok(json!({"text": text, "reached": reached, "consoles": consoles}))
    }

    async fn cmd_lead(&self, admin: &str) -> Res {
        if self.cfg().s("lead_via", "leader") == "self" {
            return Err(Refused::new("self_route_unsupported", "lead_via \"self\" cannot work: only the current leader's console can hand the lead over (SA2-4)"));
        }
        let has = |p: &str| self.hub.caps(p).iter().any(|c| c == CAP_FIRETEAM);
        let ident = self.admin_identity(admin, has(admin))?;
        let (leader, members, source);
        if has(admin) {
            let st = self
                .request(
                    admin,
                    "fireteam",
                    json!({"op": "state"})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                )
                .await?;
            let Some(st) = st else {
                return Err(Refused::new(
                    "no_answer",
                    "no op \"state\" reply from the admin's console",
                ));
            };
            if !st.get("ok").is_some_and(frontier_shell::config::truthy) {
                let why = st
                    .get("why")
                    .filter(|v| frontier_shell::config::truthy(v))
                    .map(py_str);
                return Err(Refused::new(
                    why.as_deref().unwrap_or("no_fireteam"),
                    format!(
                        "the admin's console: {}",
                        why.as_deref().unwrap_or("no fireteam")
                    ),
                ));
            }
            let l = st.get("leader").and_then(hex16_value);
            members = st
                .get("members")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(hex16_value).collect::<Vec<_>>())
                .unwrap_or_default();
            source = "the admin's console (op state)".to_string();
            if st
                .get("self_leader")
                .is_some_and(frontier_shell::config::truthy)
                || l.as_deref() == Some(admin)
            {
                return Ok(
                    json!({"already_leader": true, "leader": admin, "members": members, "source": source, "identity": ident}),
                );
            }
            let Some(l) = l else {
                return Err(Refused::new(
                    "no_fireteam",
                    "the admin's console names no leader",
                ));
            };
            leader = l;
        } else {
            let Some(ft) = self.fireteam_of(admin) else {
                return Err(Refused::new("no_fireteam", "the admin console is in no fireteam (join first); its client has no 'fireteam' cap to ask"));
            };
            leader = ft["leader"].as_str().unwrap_or("").to_string();
            members = ft["members"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            source = "worldserver.FIRETEAM_LEADERS (the admin's client has no 'fireteam' cap; stale after an in-game Promote, NOTES_R1 R1-12)".to_string();
            if leader == admin {
                return Ok(
                    json!({"already_leader": true, "leader": admin, "members": members, "source": source}),
                );
            }
        }
        if hex16(&leader).is_none() || !has(&leader) {
            let lname = if hex16(&leader).is_some() {
                self.name(&leader)
            } else {
                leader.clone()
            };
            let mut fallback: Vec<Value> = members
                .iter()
                .filter(|m| *m != admin && **m != leader)
                .map(|m| json!(format!("pull {m}")))
                .collect();
            fallback.push(json!(format!(
                "(the leader {leader} cannot be pulled while it hosts)"
            )));
            return Err(Refused::new(
                "no_fireteam_cap",
                format!("the leader {lname}'s client has no 'fireteam' cap; {LEAD_FALLBACK}"),
            )
            .with("leader", json!(leader))
            .with("source", json!(source))
            .with("fallback", json!(fallback)));
        }
        let msg = self
            .request(
                &leader,
                "fireteam",
                json!({"op": "promote", "xuid": admin})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            )
            .await?;
        let Some(msg) = msg else {
            return Err(Refused::new(
                "no_answer",
                format!("no reply from {}'s client", self.name(&leader)),
            )
            .with("leader", json!(leader))
            .with("source", json!(source)));
        };
        let ok = msg.get("ok").is_some_and(frontier_shell::config::truthy);
        let mut out = json!({"ok": ok, "why": msg.get("why").cloned().unwrap_or(Value::Null), "confirmed": msg.get("confirmed").cloned().unwrap_or(Value::Null),
            "old_leader": leader, "old_leader_name": self.name(&leader), "members": members, "source": source});
        if !ok {
            let why = msg
                .get("why")
                .map(py_str)
                .filter(|s| s != "None")
                .unwrap_or_default();
            let mut r = Refused::new("promote_refused", why);
            r.extra = out.as_object().cloned().unwrap_or_default();
            return Err(r);
        }
        out["told_old_leader"] = json!(self.hub.show(
            &leader,
            "admin",
            "AN ADMIN TOOK THE FIRETEAM LEAD",
            "SERVER ADMIN",
            8.0
        ));
        Ok(out)
    }

    fn cmd_job(&self, args: &[String]) -> Res {
        let st = self.st();
        if args.is_empty() {
            let jobs: Vec<Value> = st
                .job_order
                .iter()
                .filter_map(|j| st.jobs.get(j))
                .map(|j| json!({"id": j["id"], "cmd": j["cmd"], "args": j["args"], "state": j["state"]}))
                .collect();
            return Ok(json!({ "jobs": jobs }));
        }
        st.jobs
            .get(&args[0])
            .cloned()
            .ok_or_else(|| Refused::new("no_such_job", args[0].clone()))
    }

    fn chat(&self) -> Result<Arc<dyn ChatApi>, Refused> {
        self.chat.get().cloned().ok_or_else(|| {
            Refused::new(
                "chat_off",
                "the chat layer is not running (server/layers/chat.txt: bap-gateway.xdr_chat)",
            )
        })
    }

    /// CG-1: `give <player> <item | index | custom:<name>> [n]` from the control directory (chat_cmd /give's ledger, SocialFacts::give_item:
    /// delivered at the player's next world tick; a custom item gets the row of the receiving character's class). n 1..10.
    fn cmd_give(&self, admin: &str, args: &[String]) -> Res {
        if args.len() < 2 {
            return Err(Refused::new(
                "usage",
                "give <player> <item | index | custom:name> [n]",
            ));
        }
        let target = self.resolve(&args[0], false)?;
        let mut rest = args[1..].to_vec();
        let mut n = 1i64;
        if rest.len() >= 2
            && rest
                .last()
                .is_some_and(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_digit()))
        {
            n = rest.pop().and_then(|l| l.parse().ok()).unwrap_or(1);
        }
        if !(1..=10).contains(&n) {
            return Err(Refused::new("usage", "give 1 to 10 at a time"));
        }
        match self.facts.give_item(&target, &rest.join(" "), n, admin) {
            None => Err(Refused::new(
                "off",
                "gifts are off on this world (no gift ledger)",
            )),
            Some(Err(why)) => Err(Refused::new("no_item", why)),
            Some(Ok(g)) => Ok(
                json!({"gift": g.gift, "index": g.index, "name": g.name, "n": n, "to": target, "to_name": self.name(&target)}),
            ),
        }
    }

    fn cmd_mute(&self, admin: &str, args: &[String]) -> Res {
        if args.is_empty() {
            return Err(Refused::new("usage", "mute <player> [minutes | perm]"));
        }
        let api = self.chat()?;
        let mut rest = args.to_vec();
        let mut minutes = None;
        if rest.len() > 1 {
            let last = rest[rest.len() - 1].trim().to_lowercase();
            if ["perm", "permanent", "forever"].contains(&last.as_str()) {
                minutes = Some(f64::INFINITY);
                rest.pop();
            } else {
                if let Some(m) = py_float_parse(&last) {
                    minutes = Some(m);
                    rest.pop();
                }
                if let Some(m) = minutes {
                    if !(m > 0.0 && m <= 10.0 * 365.0 * 24.0 * 60.0) {
                        return Err(Refused::new("usage", "minutes must be > 0 (or perm)"));
                    }
                }
            }
        }
        let target = self.resolve(&rest.join(" "), false)?;
        Ok(api.mute(&target, minutes, admin))
    }

    fn cmd_unmute(&self, admin: &str, args: &[String]) -> Res {
        if args.is_empty() {
            return Err(Refused::new("usage", "unmute <player>"));
        }
        let api = self.chat()?;
        Ok(api.unmute(&self.resolve(&args.join(" "), false)?, admin))
    }

    fn cmd_chatlog(&self, args: &[String]) -> Res {
        let api = self.chat()?;
        let (mut n, mut rest) = (50i64, args.to_vec());
        if let Some(first) = rest.first() {
            if let Some(v) = py_int_parse(first) {
                n = v;
                rest.remove(0);
            }
        }
        if !(0 < n && n <= 1000) {
            return Err(Refused::new("usage", "chatlog [N (1-1000)] [player]"));
        }
        let who = if rest.is_empty() {
            None
        } else {
            Some(self.resolve(&rest.join(" "), false)?)
        };
        let mut out = api.chatlog(n, who.as_deref());
        if let Some(w) = &who {
            out["name"] = json!(self.name(w));
        }
        Ok(out)
    }

    fn cmd_chatsay(&self, admin: &str, args: &[String]) -> Res {
        let text = args.join(" ").trim().to_string();
        if text.is_empty() {
            return Err(Refused::new("usage", "chatsay <text>"));
        }
        let out = self.chat()?.say(&text, admin);
        if !out.get("ok").is_some_and(frontier_shell::config::truthy) {
            return Err(Refused::new(
                "empty",
                "nothing is left of the text after cleaning",
            ));
        }
        Ok(out)
    }

    /// `run_command`: one command line -> the result line. Never fails.
    pub async fn run_command(self: &Arc<Self>, doc: &Value) -> Value {
        let serial = doc.get("serial").cloned().unwrap_or(Value::Null);
        let cmd = doc.get("cmd").cloned().unwrap_or(Value::Null);
        let mut out = Map::new();
        out.insert("serial".into(), serial.clone());
        out.insert("cmd".into(), cmd.clone());
        let res = self.dispatch(doc, &serial, &cmd).await;
        match &res {
            Ok(v) => {
                out.insert("ok".into(), json!(true));
                out.insert("result".into(), v.clone());
            }
            Err(r) => {
                out.insert("ok".into(), json!(false));
                out.insert("error".into(), json!(r.code));
                out.insert("detail".into(), json!(r.detail));
                if !r.extra.is_empty() {
                    out.insert("extra".into(), Value::Object(r.extra.clone()));
                }
            }
        }
        out.insert(
            "identity".into(),
            json!(if self.identity_world() {
                "verified"
            } else {
                "unverified"
            }),
        );
        out.insert("t".into(), json!(round_to(self.env.now(), 3)));
        let cname = cmd.as_str().unwrap_or("");
        let logged = match &res {
            Ok(v) if ["who", "instances", "chatlog"].contains(&cname) => {
                json!({"count": v.get("count").cloned().unwrap_or(Value::Null)})
            }
            Ok(v) => v.clone(),
            Err(_) => Value::Null,
        };
        self.line(
            "result",
            fields(vec![
                ("serial", serial),
                ("cmd", cmd),
                ("ok", out["ok"].clone()),
                ("error", out.get("error").cloned().unwrap_or(Value::Null)),
                ("detail", out.get("detail").cloned().unwrap_or(Value::Null)),
                ("result", logged),
            ]),
        );
        Value::Object(out)
    }

    async fn dispatch(self: &Arc<Self>, doc: &Value, serial: &Value, cmd: &Value) -> Res {
        let Some(name) = cmd.as_str().filter(|c| COMMANDS.contains(c)) else {
            return Err(Refused::new(
                "unknown_command",
                format!("known: {}", COMMANDS.join(", ")),
            ));
        };
        let args: Vec<String> = match doc.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(a)) => a.iter().map(py_str).collect(),
            Some(v) if !frontier_shell::config::truthy(v) => Vec::new(),
            Some(_) => return Err(Refused::new("usage", "args must be a list")),
        };
        let admin = self.admin_for(doc.get("as").unwrap_or(&Value::Null))?;
        self.line(
            "command",
            fields(vec![
                ("serial", serial.clone()),
                ("cmd", json!(name)),
                ("args", json!(args)),
                ("admin", json!(admin)),
            ]),
        );
        match name {
            "admins" => self.cmd_admins(),
            "who" => self.cmd_who(),
            "instances" => self.cmd_instances(),
            "find" => self.cmd_find(&args),
            "where" => self.cmd_where(&args).await,
            "join" => self.cmd_join(&admin, &args, serial).await,
            "goto" => self.cmd_goto(&admin, &args, serial).await,
            "pull" => self.cmd_pull(&admin, &args, serial).await,
            "say" => self.cmd_say(&args),
            "lead" => self.cmd_lead(&admin).await,
            "job" => self.cmd_job(&args),
            "mute" => self.cmd_mute(&admin, &args),
            "unmute" => self.cmd_unmute(&admin, &args),
            "mutes" => self.chat()?.mutes().pipe(Ok),
            "chatlog" => self.cmd_chatlog(&args),
            "give" => self.cmd_give(&admin, &args),
            _ => self.cmd_chatsay(&admin, &args),
        }
    }

    // ---- SA2 watch events, the loop's housekeeping ---------------------------------------------------------------------------------------
    /// `on_fireteam_event`
    pub fn on_fireteam_event(&self, player: &str, msg: &Value) {
        let Some(x) = hex16(player) else { return };
        if self.identity_world() {
            let (b, u) = self.hub.link_status(&x);
            if u > 0 || b == 0 {
                self.line(
                    "fireteam_event",
                    fields(vec![
                        ("player", json!(x)),
                        ("kept", json!(false)),
                        (
                            "why",
                            json!("not every connection of this XUID is gateway-bound"),
                        ),
                    ]),
                );
                return;
            }
        }
        let rec = FtEvent {
            leader: msg.get("leader").and_then(hex16_value),
            members: msg
                .get("members")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(hex16_value).collect())
                .unwrap_or_default(),
            t: self.env.now(),
        };
        self.st().ft_events.insert(x, rec);
    }

    /// `_watch_tick` -> requests sent
    pub fn watch_tick(&self) -> usize {
        if !self
            .cfg()
            .raw
            .get("fireteam_watch")
            .is_none_or(frontier_shell::config::truthy)
        {
            return 0;
        }
        let now_with: HashSet<String> = self
            .hub
            .players()
            .into_iter()
            .filter(|p| hex16(p).is_some() && self.hub.caps(p).iter().any(|c| c == CAP_FIRETEAM))
            .collect();
        let mut new: Vec<String> = {
            let st = self.st();
            now_with.difference(&st.watching).cloned().collect()
        };
        new.sort();
        let mut n = 0;
        for p in &new {
            if self.hub.request_noreply(
                p,
                "fireteam",
                json!({"op": "watch", "on": true})
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
            ) {
                n += 1;
            }
        }
        let mut st = self.st();
        st.ft_events.retain(|p, _| now_with.contains(p));
        st.watching = now_with;
        n
    }

    /// `_note_seen` + `_expire_goto`
    pub fn housekeeping(&self) {
        let now = self.env.now();
        let on: Vec<String> = self.online().into_keys().collect();
        let mut st = self.st();
        for x in on {
            match st.seen.get_mut(&x) {
                Some(rec) if now - rec.1 <= 120.0 => rec.1 = now,
                _ => {
                    st.seen.insert(x, (now, now));
                }
            }
        }
        st.goto_pending.retain(|_, p| now < p.until);
    }

    /// `_admin_share` (SHARE_FILTER under ah_shared_instance "fireteam" with goto_orbit "chain"): an admin with a pending goto is let
    /// into exactly that instance. frontier-host asks this before its own filter.
    pub fn share_pass(&self, xuid: &str, instance_id: u64, key: &Value) -> bool {
        let now = self.env.now();
        let st = self.st();
        st.goto_pending
            .get(&xuid.to_ascii_uppercase())
            .is_some_and(|p| now < p.until && p.instance_id == instance_id && &p.key == key)
    }
}

trait Pipe: Sized {
    fn pipe<R>(self, f: impl FnOnce(Self) -> R) -> R {
        f(self)
    }
}
impl<T> Pipe for T {}

/// Python float(s) for a word (accepts "1", "2.5", "1e3", "inf" is refused by the caller's range check)
fn py_float_parse(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let l = t.to_lowercase();
    match l.as_str() {
        "inf" | "+inf" | "infinity" | "+infinity" => return Some(f64::INFINITY),
        "-inf" | "-infinity" => return Some(f64::NEG_INFINITY),
        "nan" | "+nan" | "-nan" => return Some(f64::NAN),
        _ => {}
    }
    t.replace('_', "").parse().ok()
}

/// Python int(s)
fn py_int_parse(s: &str) -> Option<i64> {
    s.trim().replace('_', "").parse().ok()
}
