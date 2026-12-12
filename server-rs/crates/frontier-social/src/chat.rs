//! CH-1 the in-game text chat's server half (XeniaDestiny/server/handlers/chat_x360.py; research/chat/PLAN_CHAT.md): instance / fireteam
//! / global lines over the notice link (cap "chat"), cleaning, a token bucket and a duplicate limit per player, admin mutes that survive a
//! restart (chat_mutes<sfx>.json), the chat log (`chat` lines + chat<sfx>/<UTC date>.jsonl), chat_history to each new connection and
//! chat_state on change / every state_push_s. Off unless `bap-gateway.xdr_chat` is set.
//!
//! Contract (unchanged): client event {"event": "chat_send", "ch", "text", "cid"}; server {"type": "chat", "id", "ch", "from", "from_x",
//! "text", "t"}, {"type": "chat_ack", "cid", "ok": false, "why", "msg"} (refusals only), {"type": "chat_state", "ch": {...}},
//! {"type": "chat_history", "lines": [...]}. CMD-1's seams: a command hook (a cleaned "/" line is handed over, never broadcast) and a
//! line hook (each recipient's copy of a player line: titles).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::admin::{num, py_str, ChatApi, LogFn};
use crate::facts::{InstanceView, SocialFacts};
use crate::hub::{hex16, hex16_value, round_to, Env, Hub};

pub const CAP_CHAT: &str = "chat";
const CAP_FIRETEAM: &str = "fireteam";
pub const CHANNELS: [&str; 3] = ["instance", "fireteam", "global"];
/// KC-1 [`Chat::note`]: the client keeps 160 code points of a chat_ack msg
pub const NOTE_MAX_CP: usize = 160;

const BUILTIN_LABELS: [(&str, &str); 9] = [
    ("0", "THE TOWER"),
    ("40", "PATROL: COSMODROME"),
    ("42", "PATROL: VENUS"),
    ("121", "VAULT OF GLASS"),
    ("234", "THE DEVILS' LAIR"),
    ("145", "THE LAST ARRAY"),
    ("346", "OMNIGUL'S WILL"),
    ("331", "RASPUTIN'S BUNKER"),
    ("326", "CHAMBER OF FLIES"),
];

pub fn ack_text(why: &str) -> &'static str {
    match why {
        "muted" => "You are muted.",
        "rate" => "Slow down: wait a moment before sending more.",
        "dup" => "You already said that.",
        "empty" => "Nothing to send.",
        "no_channel" => "You are not in an instance.",
        "off" => "This chat is off.",
        _ => "",
    }
}

/// chat_x360 DEFAULTS merged with `xdr_chat`.
pub fn config(bap: Option<&Map<String, Value>>) -> Option<Map<String, Value>> {
    let raw = bap?.get("xdr_chat")?.as_object()?;
    let mut cfg = json!({"on": true, "channels": CHANNELS, "max_chars": 200, "max_raw": 2000, "burst": 10, "refill_s": 1.5, "dup_max": 3,
        "dup_window_s": 30.0, "history_n": 30, "history_window_s": 1800.0, "history_keep": 600, "tick_s": 2.0, "state_push_s": 30.0,
        "mute_default_min": 60.0, "notify_mute": true, "fireteam_watch": true, "fireteam_keep_s": 600.0, "session_max_age_s": 120.0,
        "state_file": null, "log_dir": null, "log_days": 14, "instance_labels": {}})
    .as_object()
    .cloned()
    .unwrap_or_default();
    cfg.extend(raw.clone());
    cfg.get("on")
        .is_none_or(frontier_shell::config::truthy)
        .then_some(cfg)
}

/// `clean`: -> (text, None) | ("", "empty") | ("", "too_long")
pub fn clean(text: &Value, max_chars: usize, max_raw: usize) -> (String, Option<&'static str>) {
    let Value::String(t) = text else {
        return (String::new(), Some("empty"));
    };
    // Python len() counts code points (a lone surrogate cannot reach here: JSON decoding replaced it)
    if t.chars().count() > max_raw {
        return (String::new(), Some("too_long"));
    }
    let mut out = String::new();
    for ch in t.nfc() {
        let o = ch as u32;
        if [0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x85].contains(&o) {
            out.push(' ');
        } else if (0x202A..0x202F).contains(&o)
            || (0x2066..0x206A).contains(&o)
            || (0x200B..0x2010).contains(&o)
            || o == 0xFEFF
            || o == 0x2028
            || o == 0x2029
            || o < 0x20
            || (0x7F..=0x9F).contains(&o)
        {
            continue;
        } else {
            out.push(ch);
        }
    }
    // " ".join(s.split()): Python's str.split() splits on Unicode whitespace
    let mut t: String = out
        .split(py_space)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if t.chars().count() > max_chars {
        t = t
            .chars()
            .take(max_chars)
            .collect::<String>()
            .trim_end_matches(py_space)
            .to_string();
    }
    if t.is_empty() {
        (String::new(), Some("empty"))
    } else {
        (t, None)
    }
}

/// Python str.isspace() for one character (str.split() / rstrip()).
fn py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c as u32, 0x1C..=0x1F)
}

/// `_day`: the UTC date of unix seconds.
pub fn utc_day(t: f64) -> String {
    let days = (t / 86400.0).floor() as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// The world's account file (ws_state_file, else <content root>/server/state/accounts.json) as chat_x360 `_state_paths` reads it.
pub fn accounts_file(bap: &Map<String, Value>) -> PathBuf {
    if let Some(p) = bap
        .get("ws_state_file")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return container_path(p, bap);
    }
    content_root(bap).join("server/state/accounts.json")
}

/// frontier-host's content root (ws_content_root, FRONTIER_CONTENT_ROOT, ./destiny_re, .)
pub fn content_root(bap: &Map<String, Value>) -> PathBuf {
    if let Some(p) = bap.get("ws_content_root").and_then(Value::as_str) {
        return PathBuf::from(p);
    }
    if let Ok(p) = std::env::var("FRONTIER_CONTENT_ROOT") {
        return PathBuf::from(p);
    }
    let d = Path::new("destiny_re");
    if d.is_dir() {
        return d.to_path_buf();
    }
    PathBuf::from(".")
}

/// `_container_path`: /rpcs3/<x> -> beside destiny_re when this machine has no /rpcs3
pub fn container_path(p: &str, bap: &Map<String, Value>) -> PathBuf {
    match p.strip_prefix("/rpcs3/") {
        Some(rest) if !Path::new("/rpcs3").is_dir() => {
            let root = content_root(bap);
            root.parent()
                .map_or_else(|| PathBuf::from(rest), |r| r.join(rest))
        }
        _ => PathBuf::from(p),
    }
}

/// `_sfx`: accounts<sfx>.json -> <sfx>; another stem -> "_<stem>"
pub fn sfx_of(accounts: &Path) -> String {
    let stem = accounts
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    match stem.strip_prefix("accounts") {
        Some(rest) => rest.to_string(),
        None => format!("_{stem}"),
    }
}

/// `_state_paths`: (mutes file, chat log directory)
pub fn state_paths(bap: &Map<String, Value>, cfg: &Map<String, Value>) -> (PathBuf, PathBuf) {
    let acc = accounts_file(bap);
    let sfx = sfx_of(&acc);
    let d = acc.parent().map(Path::to_path_buf).unwrap_or_default();
    let mutes = match cfg
        .get("state_file")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(p) => container_path(p, bap),
        None => d.join(format!("chat_mutes{sfx}.json")),
    };
    let logs = match cfg
        .get("log_dir")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        Some(p) => container_path(p, bap),
        None => d.join(format!("chat{sfx}")),
    };
    (mutes, logs)
}

/// The command hook (CMD-1): (player, channel, cleaned text, cid).
pub type CommandHook = Arc<dyn Fn(&str, &str, &str, i64) + Send + Sync>;
/// The line hook (CMD-1 titles): (line, recipient caps) -> the line that recipient gets.
pub type LineHook = Arc<dyn Fn(&Value, &[String]) -> Value + Send + Sync>;

#[derive(Clone, Debug)]
struct Mute {
    until: Option<f64>,
    by: Value,
    t: Value,
    name: Value,
}

#[derive(Default)]
struct State {
    seq: i64,
    history: VecDeque<Value>,
    buckets: HashMap<String, (f64, f64)>,
    recent: HashMap<String, VecDeque<(f64, String)>>,
    mutes: BTreeMap<String, Mute>,
    ft_events: HashMap<String, (Option<String>, Vec<String>, f64)>,
    /// R1-4: client fireteam claims refused (they named players outside the server's fireteam)
    claim_refused: u64,
    ft_seen: HashMap<String, (BTreeSet<String>, f64)>,
    links: HashMap<String, Vec<u64>>,
    state_sig: HashMap<String, String>,
    state_t: HashMap<String, f64>,
    prune_day: Option<String>,
    counts: BTreeMap<String, u64>,
}

/// What one send / one tick reads once (`Ctx`).
pub struct Ctx {
    pub online: Vec<String>,
    pub on: BTreeSet<String>,
    /// xuid -> its instance (newest created wins)
    pub imap: HashMap<String, Arc<InstanceView>>,
    /// instance id -> member xuids
    pub members: HashMap<u64, Vec<String>>,
    xnkid: Mutex<HashMap<String, Option<[u8; 8]>>>,
}

pub struct Chat {
    pub cfg: Map<String, Value>,
    pub settings: Map<String, Value>,
    pub hub: Arc<dyn Hub>,
    pub facts: Arc<dyn SocialFacts>,
    pub env: Arc<dyn Env>,
    pub log: LogFn,
    pub mutes_path: Option<PathBuf>,
    pub log_dir: Option<PathBuf>,
    pub cmd_hook: RwLock<Option<CommandHook>>,
    pub line_hook: RwLock<Option<LineHook>>,
    st: Mutex<State>,
}

fn f(cfg: &Map<String, Value>, k: &str, d: f64) -> f64 {
    cfg.get(k).and_then(num).unwrap_or(d)
}

impl Chat {
    /// `install`: paths, the mutes file, the first prune. The caller subscribes the hub events and runs the tick.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        cfg: Map<String, Value>,
        settings: Map<String, Value>,
        hub: Arc<dyn Hub>,
        facts: Arc<dyn SocialFacts>,
        env: Arc<dyn Env>,
        log: LogFn,
        paths: Option<(PathBuf, PathBuf)>,
    ) -> Arc<Chat> {
        let (m, l) = paths.unwrap_or_else(|| state_paths(&settings, &cfg));
        let c = Arc::new(Chat {
            cfg,
            settings,
            hub,
            facts,
            env,
            log,
            mutes_path: Some(m),
            log_dir: Some(l),
            cmd_hook: RwLock::new(None),
            line_hook: RwLock::new(None),
            st: Mutex::new(State::default()),
        });
        c.load_mutes();
        let day = utc_day(c.env.now());
        c.st().prune_day = Some(day);
        c.prune(None);
        let n = c.st().mutes.len();
        c.line(
            "chat_admin",
            vec![
                ("op", json!("installed")),
                (
                    "channels",
                    c.cfg.get("channels").cloned().unwrap_or(Value::Null),
                ),
                (
                    "mutes_file",
                    json!(c.mutes_path.as_ref().map(|p| p.to_string_lossy())),
                ),
                (
                    "log_dir",
                    json!(c.log_dir.as_ref().map(|p| p.to_string_lossy())),
                ),
                ("mutes", json!(n)),
                ("hub", json!(true)),
                ("fleet", json!(false)),
                ("burst", c.cfg.get("burst").cloned().unwrap_or(Value::Null)),
                (
                    "refill_s",
                    c.cfg.get("refill_s").cloned().unwrap_or(Value::Null),
                ),
            ],
        );
        c
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn line(&self, note: &str, f: Vec<(&str, Value)>) {
        (self.log)(
            note,
            f.into_iter()
                .map(|(k, v)| {
                    (
                        if k == "event" {
                            "ev".to_string()
                        } else {
                            k.to_string()
                        },
                        v,
                    )
                })
                .collect(),
        );
    }

    fn count(&self, k: &str) {
        *self.st().counts.entry(k.to_string()).or_default() += 1;
    }

    pub fn counts(&self) -> BTreeMap<String, u64> {
        self.st().counts.clone()
    }

    pub fn set_command_hook(&self, h: Option<CommandHook>) {
        if let Ok(mut g) = self.cmd_hook.write() {
            *g = h;
        }
    }
    pub fn set_line_hook(&self, h: Option<LineHook>) {
        if let Ok(mut g) = self.line_hook.write() {
            *g = h;
        }
    }

    // ---- who is who ----------------------------------------------------------------------------------------------------------------------
    /// `name_of`: the roster's gamertag, else the current character's name (15), else "Guardian xxxx"
    pub fn name_of(&self, xuid: &str) -> String {
        display_name(&*self.facts, xuid)
    }

    pub fn instance_label(&self, inst: &InstanceView) -> String {
        let Some(idx) = inst.activity_index else {
            return String::new();
        };
        let mut labels: HashMap<String, String> = BUILTIN_LABELS
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        if let Some(m) = self
            .settings
            .get("xdr_roster")
            .and_then(|r| r.get("activity_names"))
            .and_then(Value::as_object)
        {
            labels.extend(m.iter().map(|(k, v)| (k.clone(), py_str(v).to_uppercase())));
        }
        if let Some(m) = self.cfg.get("instance_labels").and_then(Value::as_object) {
            labels.extend(m.iter().map(|(k, v)| (k.clone(), py_str(v))));
        }
        if let Some(l) = labels.get(&idx.to_string()) {
            return l.chars().take(40).collect();
        }
        if self.facts.pvp_rows().contains(&idx) {
            "CRUCIBLE".into()
        } else {
            String::new()
        }
    }

    pub fn ctx(&self) -> Ctx {
        let online = self.chat_players();
        let mut insts = self.facts.instances();
        insts.sort_by(|a, b| {
            a.created
                .partial_cmp(&b.created)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut imap: HashMap<String, Arc<InstanceView>> = HashMap::new();
        for inst in insts {
            let inst = Arc::new(inst);
            for m in &inst.members {
                if let Some(x) = &m.xuid {
                    imap.insert(x.clone(), inst.clone());
                }
            }
        }
        let mut members: HashMap<u64, Vec<String>> = HashMap::new();
        let mut keys: Vec<&String> = imap.keys().collect();
        keys.sort();
        for x in keys {
            members.entry(imap[x].id).or_default().push(x.clone());
        }
        Ctx {
            on: online.iter().cloned().collect(),
            online,
            imap,
            members,
            xnkid: Mutex::new(HashMap::new()),
        }
    }

    /// `_published`: the XNKID of the fireteam session the account's current character published in a fresh 702
    fn published(&self, xuid: &str) -> Option<[u8; 8]> {
        let acc = self.facts.account(xuid)?;
        let ch = acc.current(true)?;
        let age = f(&self.cfg, "session_max_age_s", 0.0);
        if age > 0.0 && self.env.now() - ch.profile_t > age {
            return None;
        }
        let data = ch.session.as_ref().filter(|d| d.len() >= 60)?;
        if !data[..8].iter().any(|b| *b != 0) || !data[8..12].iter().any(|b| *b != 0) {
            return None;
        }
        let mut k = [0u8; 8];
        k.copy_from_slice(&data[..8]);
        Some(k)
    }

    fn xnkid(&self, ctx: &Ctx, x: &str) -> Option<[u8; 8]> {
        if let Some(v) = ctx.xnkid.lock().ok().and_then(|m| m.get(x).copied()) {
            return v;
        }
        let v = self.published(x);
        if let Ok(mut m) = ctx.xnkid.lock() {
            m.insert(x.to_string(), v);
        }
        v
    }

    /// `_server_fireteam`
    fn server_fireteam(&self, xuid: &str, ctx: &Ctx) -> (BTreeSet<String>, String) {
        let mut out: BTreeSet<String> = [xuid.to_string()].into();
        let mut how = Vec::new();
        if let Some(acc) = self.facts.account(xuid) {
            let aid = acc.account_id;
            let (accs, src): (BTreeSet<i64>, &str) = match self.facts.fleet_fireteam(aid) {
                Some(v) => (v.into_iter().collect(), "fleet"),
                None => {
                    let leaders = self.facts.fireteam_leaders();
                    let lead = leaders
                        .iter()
                        .find(|(m, _)| *m == aid)
                        .map_or(aid, |(_, l)| *l);
                    let mut s: BTreeSet<i64> = [lead].into();
                    s.extend(leaders.iter().filter(|(_, l)| *l == lead).map(|(m, _)| *m));
                    (s, "family7")
                }
            };
            if accs.contains(&aid) && accs.len() > 1 {
                out.extend(
                    accs.iter()
                        .filter_map(|a| self.facts.account_by_id(*a).map(|a| a.xuid)),
                );
                how.push(src);
            }
        }
        if let Some(mine) = self.xnkid(ctx, xuid) {
            let got: Vec<String> = ctx
                .online
                .iter()
                .filter(|p| *p != xuid && self.xnkid(ctx, p) == Some(mine))
                .cloned()
                .collect();
            if !got.is_empty() {
                out.extend(got);
                how.push("session");
            }
        }
        (
            out,
            if how.is_empty() {
                "self".into()
            } else {
                how.join("+")
            },
        )
    }

    /// `fireteam_set`. R1-4 (a security fix, notes/STAGING_EXCEPTIONS.md CANDIDATES): the Python returned the console's own
    /// `fireteam` event first, so a modified client could list any XUIDs (fireteam chat to strangers, /reset-instance's
    /// "stranger" check passed). Here the claim is taken only when every member it names is in the SERVER's fireteam (fleet /
    /// family-7 / session, or the server's last seen within fireteam_keep_s): a claim can narrow the set, never widen it.
    pub fn fireteam_set(&self, xuid: &str, ctx: &Ctx) -> (BTreeSet<String>, String) {
        let x = xuid.to_ascii_uppercase();
        let claim = self
            .st()
            .ft_events
            .get(&x)
            .filter(|e| !e.1.is_empty())
            .cloned();
        let (server, how) = self.server_fireteam_set(&x, ctx);
        if let Some((_, members, _)) = claim {
            let mut s: BTreeSet<String> = members.into_iter().collect();
            s.insert(x.clone());
            if s.is_subset(&server) {
                return (s, "client".into());
            }
            let n = {
                let mut st = self.st();
                st.claim_refused += 1;
                st.claim_refused
            };
            if n <= 20 || n % 1000 == 0 {
                self.line(
                    "chat_fireteam_claim",
                    vec![
                        ("xuid", json!(x)),
                        ("refused", json!(true)),
                        ("claimed", json!(s.iter().collect::<Vec<_>>())),
                        ("server", json!(server.iter().collect::<Vec<_>>())),
                        ("how", json!(how)),
                        ("count", json!(n)),
                        ("hint", json!("R1-4: the console's fireteam event names players outside the server's fireteam; the server's view is used")),
                    ],
                );
            }
        }
        (server, how)
    }

    /// The server's own view of the player's fireteam (fleet / family-7 / session, else the server's last seen within
    /// fireteam_keep_s): what authorization uses (R1-4).
    pub fn server_fireteam_set(&self, xuid: &str, ctx: &Ctx) -> (BTreeSet<String>, String) {
        let x = xuid.to_ascii_uppercase();
        let (out, how) = self.server_fireteam(&x, ctx);
        let now = self.env.now();
        if out.len() > 1 {
            self.st().ft_seen.insert(x, (out.clone(), now));
            return (out, how);
        }
        if let Some((s, t)) = self.st().ft_seen.get(&x).cloned() {
            if now - t <= f(&self.cfg, "fireteam_keep_s", 0.0) {
                return (s, "last_seen".into());
            }
        }
        (out, how)
    }

    /// The leader the console's own fireteam event named (a hint: CMD-1 leader_of takes it only to name ANOTHER member, R1-4).
    pub fn client_leader(&self, xuid: &str) -> Option<String> {
        self.st()
            .ft_events
            .get(&xuid.to_ascii_uppercase())
            .and_then(|e| e.0.clone())
    }

    /// `_refuse(x, cid, why, text, ch=ch, msg=msg)` for CMD-1 (an ack with the refusal)
    pub fn refuse_pub(
        &self,
        player: &str,
        cid: i64,
        why: &str,
        text: &Value,
        msg: Option<&str>,
        ch: &str,
    ) {
        self.refuse(
            player,
            cid,
            why,
            text,
            true,
            None,
            msg,
            vec![("ch", json!(ch))],
        );
    }

    /// `on_fireteam_event`
    pub fn on_fireteam_event(&self, player: &str, msg: &Value) {
        let Some(x) = hex16(player) else { return };
        let members: Vec<String> = msg
            .get("members")
            .and_then(Value::as_array)
            .map(|a| a.iter().take(16).filter_map(hex16_value).collect())
            .unwrap_or_default();
        let now = self.env.now();
        let mut st = self.st();
        if members.is_empty() {
            st.ft_events.remove(&x);
        } else {
            // R1-4: the claim no longer feeds the "last seen" fireteam (ft_seen holds the server's own view only)
            st.ft_events.insert(
                x.clone(),
                (msg.get("leader").and_then(hex16_value), members, now),
            );
        }
    }

    pub fn chat_players(&self) -> Vec<String> {
        self.hub
            .players()
            .into_iter()
            .filter(|p| hex16(p).is_some() && self.hub.caps(p).iter().any(|c| c == CAP_CHAT))
            .collect()
    }

    fn inst_tag(inst: &InstanceView) -> String {
        let key: Vec<String> = inst
            .key
            .as_array()
            .map(|a| a.iter().map(py_str).collect())
            .unwrap_or_default();
        format!("{}@{:.3}", key.join("/"), inst.created)
    }

    /// `recipients` -> (targets, info) or None (no such channel for the sender)
    pub fn recipients(
        &self,
        xuid: &str,
        ch: &str,
        ctx: &Ctx,
    ) -> Option<(Vec<String>, Map<String, Value>)> {
        let x = xuid.to_ascii_uppercase();
        match ch {
            "global" => Some((ctx.on.iter().cloned().collect(), Map::new())),
            "instance" => {
                let inst = ctx.imap.get(&x)?;
                let mut t: Vec<String> = ctx
                    .members
                    .get(&inst.id)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|m| ctx.on.contains(m))
                    .collect();
                t.sort();
                let mut info = Map::new();
                info.insert("inst".into(), json!(Self::inst_tag(inst)));
                info.insert("label".into(), json!(self.instance_label(inst)));
                Some((t, info))
            }
            "fireteam" => {
                let (ft, how) = self.fireteam_set(&x, ctx);
                let t: Vec<String> = ft.iter().filter(|m| ctx.on.contains(*m)).cloned().collect();
                let mut info = Map::new();
                info.insert("fireteam".into(), json!(ft));
                info.insert("source".into(), json!(how));
                Some((t, info))
            }
            _ => None,
        }
    }

    /// `channel_state`
    pub fn channel_state(&self, xuid: &str, ctx: &Ctx) -> Value {
        let x = xuid.to_ascii_uppercase();
        let inst = match ctx.imap.get(&x) {
            None => json!({"n": 0, "label": ""}),
            Some(i) => {
                json!({"n": ctx.members.get(&i.id).map_or(0, |m| m.iter().filter(|y| ctx.on.contains(*y)).count()), "label": self.instance_label(i)})
            }
        };
        let (ft, _) = self.fireteam_set(&x, ctx);
        json!({"type": "chat_state", "ch": {"global": {"n": ctx.on.len()}, "instance": inst,
               "fireteam": {"n": ft.iter().filter(|m| ctx.on.contains(*m)).count()}}})
    }

    pub fn clean(&self, text: &Value) -> (String, Option<&'static str>) {
        clean(
            text,
            f(&self.cfg, "max_chars", 200.0) as usize,
            f(&self.cfg, "max_raw", 2000.0) as usize,
        )
    }

    // ---- mutes ---------------------------------------------------------------------------------------------------------------------------
    /// `_load_mutes` (at install; tests call it to re-read the file as a restart would)
    pub fn load_mutes(&self) {
        let Some(path) = &self.mutes_path else { return };
        let Ok(data) = std::fs::read(path) else {
            return;
        };
        let doc: Value = match serde_json::from_slice(&data) {
            Ok(v) => v,
            Err(e) => {
                self.count("error");
                self.line(
                    "chat_error",
                    vec![
                        ("where", json!("mutes_file")),
                        ("path", json!(path.to_string_lossy())),
                        ("error", json!(format!("ValueError: {e}"))),
                    ],
                );
                return;
            }
        };
        let mut st = self.st();
        st.mutes.clear();
        if let Some(m) = doc.get("mutes").and_then(Value::as_object) {
            for (x, rec) in m {
                if let (Some(x), Some(r)) = (hex16(x), rec.as_object()) {
                    st.mutes.insert(
                        x,
                        Mute {
                            until: r.get("until").and_then(num),
                            by: r.get("by").cloned().unwrap_or(Value::Null),
                            t: r.get("t").cloned().unwrap_or(Value::Null),
                            name: r.get("name").cloned().unwrap_or(Value::Null),
                        },
                    );
                }
            }
        }
    }

    fn save_mutes(&self, st: &State) -> bool {
        let Some(path) = &self.mutes_path else {
            return false;
        };
        let now = self.env.now();
        let mut m = Map::new();
        for (x, r) in &st.mutes {
            if r.until.is_none_or(|u| u > now) {
                m.insert(
                    x.clone(),
                    json!({"until": r.until, "by": r.by, "t": r.t, "name": r.name}),
                );
            }
        }
        let doc = json!({"_comment": "CH-1 (XeniaDestiny/server/handlers/chat_x360.py): chat mutes of this world (XUID -> until, unix s; null = until unmute). Written by the admin commands mute / unmute; expired entries are dropped on the next write.",
                         "mutes": m});
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        match frontier_shell::store::write_json_atomic(
            path,
            &frontier_shell::store::to_json_indent1(&doc),
            false,
        ) {
            Ok(()) => true,
            Err(e) => {
                self.line(
                    "chat_error",
                    vec![
                        ("where", json!("mutes_save")),
                        ("path", json!(path.to_string_lossy())),
                        ("error", json!(e.to_string())),
                    ],
                );
                false
            }
        }
    }

    /// `mute_left`: None, Some(inf) or the seconds left
    pub fn mute_left(&self, xuid: &str) -> Option<f64> {
        let x = xuid.to_ascii_uppercase();
        let mut st = self.st();
        let rec = st.mutes.get(&x)?.clone();
        let Some(until) = rec.until else {
            return Some(f64::INFINITY);
        };
        let left = until - self.env.now();
        if left <= 0.0 {
            st.mutes.remove(&x);
            return None;
        }
        Some(left)
    }

    pub fn left_text(left: f64) -> String {
        if left.is_infinite() {
            return "You are muted.".into();
        }
        let mins = ((left + 59.0) / 60.0).floor() as i64;
        if left < 60.0 {
            return "You are muted for less than a minute.".into();
        }
        format!(
            "You are muted for {mins} more minute{}.",
            if mins == 1 { "" } else { "s" }
        )
    }

    // ---- the chat log --------------------------------------------------------------------------------------------------------------------
    fn write_day(&self, rec: &Value) -> bool {
        let Some(d) = &self.log_dir else { return false };
        let t = rec.get("t").and_then(num).unwrap_or_else(|| self.env.now());
        let day = utc_day(t);
        let res = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(d)?;
            use std::io::Write;
            let mut fh = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(d.join(format!("{day}.jsonl")))?;
            let mut s = serde_json::to_string(rec).unwrap_or_default();
            s.push('\n');
            fh.write_all(s.as_bytes())
        })();
        match res {
            Ok(()) => {
                let again = {
                    let mut st = self.st();
                    let a = st.prune_day.as_deref() != Some(day.as_str());
                    if a {
                        st.prune_day = Some(day);
                    }
                    a
                };
                if again {
                    self.prune(None);
                }
                true
            }
            Err(e) => {
                let n = {
                    let mut st = self.st();
                    let c = st.counts.entry("log_error".into()).or_default();
                    *c += 1;
                    *c
                };
                if n <= 20 {
                    self.line(
                        "chat_error",
                        vec![
                            ("where", json!("day_file")),
                            ("directory", json!(d.to_string_lossy())),
                            ("error", json!(e.to_string())),
                        ],
                    );
                }
                false
            }
        }
    }

    /// `prune`: removes the day files older than log_days -> names removed
    pub fn prune(&self, now: Option<f64>) -> Vec<String> {
        let Some(d) = &self.log_dir else {
            return Vec::new();
        };
        let Ok(rd) = std::fs::read_dir(d) else {
            return Vec::new();
        };
        let keep = f(&self.cfg, "log_days", 14.0) as i64;
        let cutoff = utc_day(now.unwrap_or_else(|| self.env.now()) - keep as f64 * 86400.0);
        let mut names: Vec<String> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        let mut gone = Vec::new();
        for n in names {
            if n.chars().count() == 16
                && n.ends_with(".jsonl")
                && n[..10] < *cutoff
                && std::fs::remove_file(d.join(&n)).is_ok()
            {
                gone.push(n);
            }
        }
        if !gone.is_empty() {
            self.line(
                "chat_admin",
                vec![
                    ("op", json!("prune")),
                    ("removed", json!(gone)),
                    ("keep_days", json!(keep)),
                ],
            );
        }
        gone
    }

    fn admin_record(&self, op: &str, by: &str, target: Option<&str>, kw: Vec<(&str, Value)>) {
        let mut rec = Map::new();
        rec.insert("kind".into(), json!("admin"));
        rec.insert("t".into(), json!(round_to(self.env.now(), 1)));
        rec.insert("op".into(), json!(op));
        rec.insert("by".into(), json!(by));
        rec.insert("target".into(), json!(target));
        rec.insert("name".into(), json!(target.map(|t| self.name_of(t))));
        let mut lf = vec![
            ("op", json!(op)),
            ("by", json!(by)),
            ("target", json!(target)),
        ];
        for (k, v) in kw {
            rec.insert(k.into(), v.clone());
            lf.push((k, v));
        }
        self.line("chat_admin", lf);
        self.write_day(&Value::Object(rec));
    }

    // ---- sending -------------------------------------------------------------------------------------------------------------------------
    /// `_send_line_to` -> recipients reached
    #[allow(clippy::too_many_arguments)]
    pub fn send_line_to(
        &self,
        targets: &[String],
        ch: &str,
        from_name: &str,
        from_x: &str,
        text: &str,
        info: Option<&Map<String, Value>>,
        log: bool,
    ) -> usize {
        let deco = if from_x.is_empty() {
            None
        } else {
            self.line_hook.read().ok().and_then(|g| g.clone())
        };
        let now = self.env.now();
        let mut st = self.st();
        st.seq += 1;
        let msg = json!({"type": "chat", "id": st.seq, "ch": ch, "from": from_name, "from_x": from_x, "text": text, "t": now as i64});
        let mut reached = 0;
        for p in targets {
            let caps = self.hub.caps(p);
            if caps.iter().any(|c| c == CAP_CHAT) {
                let m = match &deco {
                    Some(d) => d(&msg, &caps),
                    None => msg.clone(),
                };
                if self.hub.send(p, &m) > 0 {
                    reached += 1;
                }
            }
        }
        let get = |k: &str| info.and_then(|i| i.get(k)).cloned().unwrap_or(Value::Null);
        if log {
            let mut hist = msg.clone();
            hist["to"] = if ch == "instance" || ch == "fireteam" {
                json!(targets)
            } else {
                Value::Null
            };
            hist["inst"] = get("inst");
            st.history.push_back(hist);
            while st.history.len() > 600 {
                st.history.pop_front();
            }
            let mut rec = json!({"kind": "line", "t": msg["t"], "id": msg["id"], "ch": ch, "from_x": from_x, "from": from_name, "n": targets.len(),
                                 "reached": reached, "text": text});
            if ch == "instance" || ch == "fireteam" {
                rec["to"] = json!(targets);
            }
            let label = get("label");
            if label.as_str().is_some_and(|l| !l.is_empty()) {
                rec["label"] = label.clone();
            }
            *st.counts.entry("lines".into()).or_default() += 1;
            drop(st);
            self.write_day(&rec);
            let nz = |v: Value| {
                if v.as_str() == Some("") {
                    Value::Null
                } else {
                    v
                }
            };
            self.line(
                "chat",
                vec![
                    ("ch", json!(ch)),
                    ("from_x", nz(json!(from_x))),
                    ("name", nz(json!(from_name))),
                    ("n", json!(targets.len())),
                    ("reached", json!(reached)),
                    ("id", msg["id"].clone()),
                    ("text", json!(text)),
                    (
                        "label",
                        if label.as_str().is_some_and(|l| !l.is_empty()) {
                            label
                        } else {
                            Value::Null
                        },
                    ),
                    ("source", get("source")),
                ],
            );
        } else {
            *st.counts.entry("lines".into()).or_default() += 1;
        }
        reached
    }

    /// KC-1: a grey personal line. The shipping client (alpha.8, xdr_chat.cc HandleAck) draws a refused chat_ack's `msg` as a grey
    /// local "[chat]" line and nothing else, so a note is a chat_ack with cid -1 (no line of the player's own matches it) and
    /// why "note"; at most NOTE_MAX_CP code points per line (the client cuts msg at 160). -> lines delivered
    pub fn note(&self, player: &str, text: &str) -> usize {
        if !self.hub.caps(player).iter().any(|c| c == CAP_CHAT) {
            return 0;
        }
        crate::chat_cmd::chunks(text, NOTE_MAX_CP)
            .iter()
            .map(|t| {
                self.hub.send(
                    player,
                    &json!({"type": "chat_ack", "cid": -1, "ok": false, "why": "note", "msg": t}),
                )
            })
            .sum()
    }

    fn ack(&self, player: &str, cid: i64, why: &str, msg: &str) -> usize {
        self.hub.send(player, &json!({"type": "chat_ack", "cid": cid, "ok": false, "why": why, "msg": msg.chars().take(120).collect::<String>()}))
    }

    #[allow(clippy::too_many_arguments)]
    fn refuse(
        &self,
        player: &str,
        cid: i64,
        why: &str,
        text: &Value,
        ack: bool,
        ack_why: Option<&str>,
        msg: Option<&str>,
        kw: Vec<(&str, Value)>,
    ) {
        self.count(&format!("refused_{why}"));
        let shown = match text {
            Value::String(s) => s.clone(),
            other => py_repr_text(other),
        };
        let mut lf = vec![
            ("why", json!(why)),
            ("from_x", json!(player)),
            ("cid", json!(cid)),
            ("chars", json!(shown.chars().count())),
            ("text", json!(shown.chars().take(200).collect::<String>())),
        ];
        lf.extend(kw);
        self.line("chat_refused", lf);
        if ack {
            let w = ack_why.unwrap_or(why);
            self.ack(player, cid, w, msg.unwrap_or_else(|| ack_text(why)));
        }
    }

    fn bucket_take(&self, st: &mut State, x: &str) -> bool {
        let burst = f(&self.cfg, "burst", 10.0);
        let refill = f(&self.cfg, "refill_s", 1.5).max(0.001);
        let now = self.env.now();
        let (tokens, t) = st.buckets.get(x).copied().unwrap_or((burst, now));
        let tokens = burst.min(tokens + (now - t) / refill);
        if tokens < 1.0 {
            st.buckets.insert(x.to_string(), (tokens, now));
            return false;
        }
        st.buckets.insert(x.to_string(), (tokens - 1.0, now));
        true
    }

    /// The token bucket for CMD-1's commands (one token per command).
    pub fn take_token(&self, x: &str) -> bool {
        let mut st = self.st();
        self.bucket_take(&mut st, x)
    }

    fn dup(&self, st: &mut State, x: &str, text: &str) -> bool {
        let now = self.env.now();
        let win = f(&self.cfg, "dup_window_s", 30.0);
        let q = st.recent.entry(x.to_string()).or_default();
        while q.front().is_some_and(|(t, _)| now - t > win) {
            q.pop_front();
        }
        let key = casefold(text);
        q.iter().filter(|(_, k)| *k == key).count() as f64 >= f(&self.cfg, "dup_max", 3.0)
    }

    /// `on_chat_send`; `commands` false = CMD-1's /g /i /f (a slash line is chat)
    pub fn on_chat_send(&self, player: &str, msg: &Value, commands: bool) {
        let Some(x) = hex16(player) else {
            self.count("refused_no_player");
            return;
        };
        let cid = msg.get("cid").and_then(cid_of).unwrap_or(0);
        let text = msg.get("text").cloned().unwrap_or(Value::Null);
        if !self.hub.caps(&x).iter().any(|c| c == CAP_CHAT) {
            self.refuse(&x, cid, "no_cap", &text, false, None, None, vec![]);
            return;
        }
        let ch_v = msg.get("ch").cloned().unwrap_or(Value::Null);
        let ch = ch_v
            .as_str()
            .filter(|c| CHANNELS.contains(c))
            .map(String::from);
        let Some(ch) = ch else {
            self.refuse(
                &x,
                cid,
                "no_channel",
                &text,
                true,
                None,
                Some("No such chat."),
                vec![(
                    "ch",
                    json!(py_str(&ch_v).chars().take(16).collect::<String>()),
                )],
            );
            return;
        };
        if commands {
            if let Some(hook) = self.cmd_hook.read().ok().and_then(|g| g.clone()) {
                let (ct, bad) = self.clean(&text);
                if bad.is_none() && ct.starts_with('/') {
                    hook(&x, &ch, &ct, cid);
                    return;
                }
            }
        }
        let on = self
            .cfg
            .get("channels")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .map(|a| a.iter().any(|c| c.as_str() == Some(&ch)))
            .unwrap_or(true);
        if !on {
            self.refuse(
                &x,
                cid,
                "off",
                &text,
                true,
                None,
                None,
                vec![("ch", json!(ch))],
            );
            return;
        }
        if let Some(left) = self.mute_left(&x) {
            self.refuse(
                &x,
                cid,
                "muted",
                &text,
                true,
                None,
                Some(&Self::left_text(left)),
                vec![("ch", json!(ch))],
            );
            return;
        }
        let (clean_t, bad) = self.clean(&text);
        if bad == Some("too_long") {
            self.refuse(
                &x,
                cid,
                "too_long",
                &text,
                false,
                None,
                None,
                vec![("ch", json!(ch))],
            );
            return;
        }
        if bad.is_some() {
            self.refuse(
                &x,
                cid,
                "empty",
                &text,
                true,
                None,
                None,
                vec![("ch", json!(ch))],
            );
            return;
        }
        let ctx = self.ctx();
        let Some((mut targets, info)) = self.recipients(&x, &ch, &ctx) else {
            self.refuse(
                &x,
                cid,
                "no_channel",
                &json!(clean_t),
                true,
                None,
                None,
                vec![("ch", json!(ch))],
            );
            return;
        };
        {
            let mut st = self.st();
            if self.dup(&mut st, &x, &clean_t) {
                drop(st);
                self.refuse(
                    &x,
                    cid,
                    "dup",
                    &json!(clean_t),
                    true,
                    Some("rate"),
                    None,
                    vec![("ch", json!(ch))],
                );
                return;
            }
            if !self.bucket_take(&mut st, &x) {
                drop(st);
                self.refuse(
                    &x,
                    cid,
                    "rate",
                    &json!(clean_t),
                    true,
                    None,
                    None,
                    vec![("ch", json!(ch))],
                );
                return;
            }
            let now = self.env.now();
            let q = st.recent.entry(x.clone()).or_default();
            q.push_back((now, casefold(&clean_t)));
            while q.len() > 64 {
                q.pop_front();
            }
        }
        if !targets.contains(&x) {
            targets.insert(0, x.clone());
        }
        let name = self.name_of(&x);
        self.send_line_to(&targets, &ch, &name, &x, &clean_t, Some(&info), true);
    }

    // ---- the tick ------------------------------------------------------------------------------------------------------------------------
    /// `history_for`
    pub fn history_for(&self, xuid: &str, ctx: &Ctx) -> Vec<Value> {
        let n = f(&self.cfg, "history_n", 30.0) as usize;
        let win = f(&self.cfg, "history_window_s", 1800.0);
        let now = self.env.now();
        let (ft, _) = self.fireteam_set(xuid, ctx);
        let tag = ctx.imap.get(xuid).map(|i| Self::inst_tag(i));
        let lines: Vec<Value> = self
            .st()
            .history
            .iter()
            .filter(|h| now - h["t"].as_f64().unwrap_or(0.0) <= win)
            .cloned()
            .collect();
        let last_n = |v: Vec<Value>| -> Vec<Value> {
            let k = v.len().saturating_sub(n);
            v[k..].to_vec()
        };
        let glob = last_n(
            lines
                .iter()
                .filter(|h| h["ch"] == "global" || h["ch"] == "server")
                .cloned()
                .collect(),
        );
        let fire = last_n(
            lines
                .iter()
                .filter(|h| {
                    h["ch"] == "fireteam"
                        && (h["from_x"].as_str().is_some_and(|f| ft.contains(f))
                            || h["to"]
                                .as_array()
                                .is_some_and(|a| a.iter().any(|t| t.as_str() == Some(xuid))))
                })
                .cloned()
                .collect(),
        );
        let inst = last_n(
            lines
                .iter()
                .filter(|h| {
                    h["ch"] == "instance" && tag.is_some() && h["inst"].as_str() == tag.as_deref()
                })
                .cloned()
                .collect(),
        );
        let mut all: Vec<Value> = glob.into_iter().chain(fire).chain(inst).collect();
        all.sort_by_key(|h| h["id"].as_i64().unwrap_or(0));
        all.into_iter()
            .map(|h| json!({"type": h["type"], "id": h["id"], "ch": h["ch"], "from": h["from"], "from_x": h["from_x"], "text": h["text"], "t": h["t"]}))
            .collect()
    }

    /// `tick` -> {"history", "state", "watch"} messages sent
    pub fn tick(&self) -> Value {
        let (mut nh, mut ns, mut nw) = (0, 0, 0);
        let now = self.env.now();
        let ctx = self.ctx();
        let deco = self.line_hook.read().ok().and_then(|g| g.clone());
        for p in &ctx.online {
            let mut ids = self.hub.link_ids(p);
            ids.sort();
            let known = self.st().links.get(p).cloned().unwrap_or_default();
            let new = ids.iter().any(|i| !known.contains(i));
            if new
                && self
                    .cfg
                    .get("fireteam_watch")
                    .is_none_or(frontier_shell::config::truthy)
                && self.hub.caps(p).iter().any(|c| c == CAP_FIRETEAM)
                && self.hub.request_noreply(
                    p,
                    "fireteam",
                    json!({"op": "watch", "on": true})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                )
            {
                nw += 1;
            }
            if new {
                let mut hist = self.history_for(p, &ctx);
                if let Some(d) = &deco {
                    let caps = self.hub.caps(p);
                    hist = hist
                        .into_iter()
                        .map(|h| {
                            if h["from_x"].as_str().is_some_and(|s| !s.is_empty()) {
                                d(&h, &caps)
                            } else {
                                h
                            }
                        })
                        .collect();
                }
                self.hub
                    .send(p, &json!({"type": "chat_history", "lines": hist}));
                nh += 1;
                let mut st = self.st();
                st.links.insert(p.clone(), ids.clone());
                st.state_sig.remove(p);
            }
            let msg = self.channel_state(p, &ctx);
            let sig = msg.to_string();
            let (old, t) = {
                let st = self.st();
                (
                    st.state_sig.get(p).cloned(),
                    st.state_t.get(p).copied().unwrap_or(0.0),
                )
            };
            if old.as_deref() != Some(sig.as_str()) || now - t >= f(&self.cfg, "state_push_s", 30.0)
            {
                if self.hub.send(p, &msg) > 0 {
                    ns += 1;
                }
                let mut st = self.st();
                st.state_sig.insert(p.clone(), sig);
                st.state_t.insert(p.clone(), now);
            }
        }
        let keep = f(&self.cfg, "fireteam_keep_s", 0.0);
        let prune_now = {
            let mut st = self.st();
            let gone: Vec<String> = st
                .links
                .keys()
                .filter(|p| !ctx.on.contains(*p))
                .cloned()
                .collect();
            for p in gone {
                st.links.remove(&p);
                st.state_sig.remove(&p);
                st.state_t.remove(&p);
                st.ft_events.remove(&p);
            }
            st.ft_seen.retain(|_, (_, t)| now - *t <= keep);
            st.buckets.retain(|_, (_, t)| now - *t <= 600.0);
            let day = utc_day(now);
            let p = self.log_dir.is_some() && st.prune_day.as_deref() != Some(day.as_str());
            if p {
                st.prune_day = Some(day);
            }
            p
        };
        if prune_now {
            self.prune(Some(now));
        }
        json!({"history": nh, "state": ns, "watch": nw})
    }
}

impl ChatApi for Chat {
    fn mute(&self, xuid: &str, minutes: Option<f64>, by: &str) -> Value {
        let x = xuid.to_ascii_uppercase();
        let minutes = minutes.unwrap_or_else(|| f(&self.cfg, "mute_default_min", 60.0));
        let perm = minutes.is_infinite();
        let now = self.env.now();
        let name = self.name_of(&x);
        let (rec, saved) = {
            let mut st = self.st();
            let rec = Mute {
                until: if perm {
                    None
                } else {
                    Some(round_to(now + minutes * 60.0, 1))
                },
                by: json!(by),
                t: json!(round_to(now, 1)),
                name: json!(name),
            };
            st.mutes.insert(x.clone(), rec.clone());
            let saved = self.save_mutes(&st);
            (rec, saved)
        };
        let mut out = json!({"xuid": x, "name": rec.name, "until": rec.until, "perm": perm, "minutes": if perm { Value::Null } else { json!(minutes) }, "saved": saved});
        self.admin_record(
            "mute",
            by,
            Some(&x),
            vec![
                ("minutes", if perm { Value::Null } else { json!(minutes) }),
                ("perm", json!(perm)),
            ],
        );
        if self
            .cfg
            .get("notify_mute")
            .is_none_or(frontier_shell::config::truthy)
        {
            let text = Self::left_text(self.mute_left(&x).unwrap_or(0.0));
            out["told"] = json!(self.send_line_to(
                std::slice::from_ref(&x),
                "server",
                "",
                "",
                &text,
                None,
                false
            ));
        }
        out
    }

    fn unmute(&self, xuid: &str, by: &str) -> Value {
        let x = xuid.to_ascii_uppercase();
        let (was, saved) = {
            let mut st = self.st();
            let was = st.mutes.remove(&x);
            let saved = self.save_mutes(&st);
            (was, saved)
        };
        self.admin_record(
            "unmute",
            by,
            Some(&x),
            vec![("was_muted", json!(was.is_some()))],
        );
        let mut out = json!({"xuid": x, "name": self.name_of(&x), "was_muted": was.is_some(), "saved": saved});
        if was.is_some()
            && self
                .cfg
                .get("notify_mute")
                .is_none_or(frontier_shell::config::truthy)
        {
            out["told"] = json!(self.send_line_to(
                std::slice::from_ref(&x),
                "server",
                "",
                "",
                "You can chat again.",
                None,
                false
            ));
        }
        out
    }

    fn mutes(&self) -> Value {
        let now = self.env.now();
        let xs: Vec<String> = self.st().mutes.keys().cloned().collect();
        let mut rows = Vec::new();
        for x in xs {
            let Some(left) = self.mute_left(&x) else {
                continue;
            };
            let r = self.st().mutes.get(&x).cloned();
            let Some(r) = r else { continue };
            let since = now - r.t.as_f64().unwrap_or(now);
            rows.push(json!({"xuid": x, "name": self.name_of(&x), "perm": left.is_infinite(),
                "minutes_left": if left.is_infinite() { Value::Null } else { json!(round_to(left / 60.0, 1)) }, "by": r.by, "since_s": round_to(since, 1)}));
        }
        json!({"mutes": rows, "count": rows.len(), "file": self.mutes_path.as_ref().map(|p| p.to_string_lossy())})
    }

    fn chatlog(&self, n: i64, xuid: Option<&str>) -> Value {
        let n = n.clamp(1, 1000) as usize;
        let mut out: Vec<Value> = Vec::new();
        if let Some(d) = self.log_dir.as_ref().filter(|d| d.is_dir()) {
            let mut names: Vec<String> = std::fs::read_dir(d)
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .map(|e| e.file_name().to_string_lossy().to_string())
                        .filter(|n| n.ends_with(".jsonl"))
                        .collect()
                })
                .unwrap_or_default();
            names.sort();
            names.reverse();
            for name in names {
                let Ok(text) = std::fs::read_to_string(d.join(&name)) else {
                    continue;
                };
                let mut rows: Vec<Value> = text
                    .lines()
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect();
                if let Some(x) = xuid {
                    rows.retain(|r| {
                        r.get("from_x").and_then(Value::as_str) == Some(x)
                            || r.get("target").and_then(Value::as_str) == Some(x)
                    });
                }
                rows.extend(out);
                out = rows;
                if out.len() >= n {
                    break;
                }
            }
        }
        let k = out.len().saturating_sub(n);
        let lines = out[k..].to_vec();
        json!({"lines": lines, "count": lines.len(), "directory": self.log_dir.as_ref().map(|p| p.to_string_lossy()), "player": xuid})
    }

    fn say(&self, text: &str, by: &str) -> Value {
        let (t, bad) = self.clean(&json!(text));
        if let Some(b) = bad {
            return json!({"ok": false, "why": b});
        }
        let online = self.chat_players();
        self.admin_record("say", by, None, vec![("text", json!(t))]);
        let mut info = Map::new();
        info.insert("source".into(), json!("admin"));
        let reached = self.send_line_to(&online, "server", "", "", &t, Some(&info), true);
        json!({"ok": true, "id": self.st().seq, "n": online.len(), "reached": reached, "text": t})
    }
}

/// `_cid`: an int within +-2**53, else 0
fn cid_of(v: &Value) -> Option<i64> {
    let i = match v {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite())
                .map(|f| f.trunc() as i64)
        }),
        Value::String(s) => s.trim().parse().ok(),
        Value::Bool(b) => Some(i64::from(*b)),
        _ => None,
    }?;
    Some(if i.abs() < (1i64 << 53) { i } else { 0 })
}

/// Python str.casefold() for the duplicate check (lowercase; the special foldings of the Python table that matter here: sharp s)
fn casefold(s: &str) -> String {
    s.to_lowercase().replace('ß', "ss")
}

/// `repr(text)` of a non-string text in the refusal line
fn py_repr_text(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        other => crate::admin::py_repr(other),
    }
}

/// chat_x360 `name_of`: the name the roster shows for a XUID (never a name a client sent): the roster's gamertag, else the current
/// character's name (15 characters), else "Guardian <last 4>".
pub fn display_name(facts: &dyn SocialFacts, xuid: &str) -> String {
    let x = xuid.to_ascii_uppercase();
    if let Some(n) = facts.roster_gamertag(&x) {
        return n;
    }
    if let Some(n) = facts
        .account(&x)
        .and_then(|a| a.current(true).and_then(|c| c.name.clone()))
        .filter(|n| !n.is_empty())
    {
        return n.chars().take(15).collect();
    }
    let c: Vec<char> = x.chars().collect();
    format!(
        "Guardian {}",
        c[c.len().saturating_sub(4)..].iter().collect::<String>()
    )
}
