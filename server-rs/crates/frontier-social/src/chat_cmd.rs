//! CMD-1 slash commands, titles and /reset-instance in the in-game chat (XeniaDestiny/server/handlers/chat_cmd_x360.py;
//! research/chat/PLAN_CHATCMD.md). chat_x360 hands every cleaned line that starts with "/" to [`ChatCmd::on_command`] (never broadcast);
//! answers are private "server" lines to the sender. Off unless `bap-gateway.xdr_chat_cmd` is set AND the chat layer runs.
//!
//! Tiers by the hub connection's XUID: player; leader (checked by /reset-instance and /cancel); admin (xdr_admin.admins, identity-checked
//! like admin_x360; an admin command named by a player answers "No such command"). Titles (CROTA BREAKER / PLAYTESTER / DEV) live in
//! titles<sfx>.json beside the account file (not character state): granted at raid_complete (bus), from raid_first<sfx>.json's
//! CHAMBER OF FLIES entry, xdr_title_seed, ALPHA at sign-in while titles.alpha, DEV to titles.devs (default the admins); shown through
//! chat's line hook (cap "titles": title + title_rgb, else "[Short] name" within 32 code points) and the CMD-2 picker ("titles" / title_set).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::admin::{num, py_str, Admin, LogFn};
use crate::chat::{container_path, Chat, Ctx, CAP_CHAT, CHANNELS};
use crate::facts::SocialFacts;
use crate::hub::{hex16, hex16_value, round_to, BoxFuture, Env, Hub};

mod drops;
mod kc;

pub const CAP_TITLES: &str = "titles";
const NAME_MAX_CP: usize = 32;
const MUTED_OK: [&str; 5] = ["help", "titles", "title", "bug", "kc"];

/// TITLES: (id, name, short, rgb) - the reserved colours of PLAN_CHATCMD section 4
pub const TITLES: [(&str, &str, &str, [u8; 3]); 3] = [
    (
        "crota_breaker",
        "CROTA BREAKER",
        "Crota Breaker",
        [150, 255, 60],
    ),
    // the user 2026-10-31: the alpha title reads PLAYTESTER (id "alpha" kept: the title files and the titles.alpha setting)
    ("alpha", "PLAYTESTER", "Playtester", [235, 95, 125]),
    ("dev", "DEV", "Dev", [175, 120, 255]),
];

fn title(t: &str) -> Option<&'static (&'static str, &'static str, &'static str, [u8; 3])> {
    TITLES.iter().find(|x| x.0 == t)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tier {
    Player,
    Leader,
    Admin,
}

struct CmdDef {
    name: &'static str,
    aliases: &'static [&'static str],
    tier: Tier,
    usage: &'static str,
    help: &'static str,
}

const REGISTRY: [CmdDef; 20] = [
    CmdDef { name: "help", aliases: &["?"], tier: Tier::Player, usage: "/help [command]", help: "the commands you can use" },
    CmdDef { name: "who", aliases: &[], tier: Tier::Player, usage: "/who", help: "who is online and where" },
    CmdDef { name: "where", aliases: &[], tier: Tier::Player, usage: "/where", help: "your activity, instance and bubble" },
    CmdDef { name: "roll", aliases: &[], tier: Tier::Player, usage: "/roll [n]", help: "a number from 1 to n (default 100), shown in this chat" },
    CmdDef { name: "bug", aliases: &[], tier: Tier::Player, usage: "/bug <text>", help: "report a bug; where you are is added" },
    CmdDef { name: "report", aliases: &[], tier: Tier::Player, usage: "/report <player> <text>", help: "report a player" },
    CmdDef { name: "titles", aliases: &[], tier: Tier::Player, usage: "/titles", help: "your titles" },
    CmdDef { name: "title", aliases: &[], tier: Tier::Player, usage: "/title <name | off>", help: "wear one of your titles, or none (/titles lists them)" },
    CmdDef { name: "playtime", aliases: &[], tier: Tier::Player, usage: "/playtime [player]", help: "time played on this world" },
    CmdDef { name: "kc", aliases: &["killcount"], tier: Tier::Player, usage: "/kc [player]", help: "boss kill counts (raid bosses, raid and Nightfall clears)" },
    CmdDef { name: "reset-instance", aliases: &["reset"], tier: Tier::Leader, usage: "/reset-instance", help: "restart your instance if it is stuck (fireteam leader; not after its boss is dead; /cancel stops it)" },
    CmdDef { name: "cancel", aliases: &[], tier: Tier::Leader, usage: "/cancel", help: "stop a reset countdown" },
    CmdDef { name: "give", aliases: &[], tier: Tier::Admin, usage: "/give <player> <item | index> [n]", help: "items onto a player's character" },
    CmdDef { name: "mute", aliases: &[], tier: Tier::Admin, usage: "/mute <player> [minutes | perm]", help: "mute a player's chat" },
    CmdDef { name: "unmute", aliases: &[], tier: Tier::Admin, usage: "/unmute <player>", help: "unmute" },
    CmdDef { name: "say", aliases: &[], tier: Tier::Admin, usage: "/say <text>", help: "a server line to everyone" },
    CmdDef { name: "goto", aliases: &[], tier: Tier::Admin, usage: "/goto <player> [force]", help: "go to a player" },
    CmdDef { name: "join", aliases: &[], tier: Tier::Admin, usage: "/join <player> [force]", help: "join a player's fireteam" },
    CmdDef { name: "pull", aliases: &[], tier: Tier::Admin, usage: "/pull <player> [force]", help: "pull a player into your fireteam" },
    CmdDef { name: "lead", aliases: &[], tier: Tier::Admin, usage: "/lead", help: "become your fireteam's leader" },
];
const HELP_UNLISTED: [&str; 3] = ["help", "titles", "cancel"];

fn lookup(name: &str) -> Option<&'static CmdDef> {
    let n = name.to_lowercase();
    REGISTRY
        .iter()
        .find(|c| c.name == n || c.aliases.contains(&n.as_str()))
}

/// A refusal: a code for the log and the text the player reads.
#[derive(Debug, Clone)]
pub struct Refuse {
    pub code: String,
    pub text: String,
}
fn refuse(code: &str, text: impl Into<String>) -> Refuse {
    Refuse {
        code: code.into(),
        text: text.into(),
    }
}

/// chat_cmd_x360 DEFAULTS merged with `xdr_chat_cmd` (titles merged key by key)
pub fn config(bap: Option<&Map<String, Value>>) -> Option<Map<String, Value>> {
    let raw = bap?.get("xdr_chat_cmd")?.as_object()?;
    let mut cfg = json!({"on": true, "tick_s": 1.0, "reset_countdown_s": 10.0, "reset_cooldown_s": 180.0, "reset_raid_delay_s": 2.0,
        "where_timeout_s": 2.5, "roll_max": 1000000, "who_max": 12, "give_max": 10, "give": true, "give_retry_s": 60.0, "playtime": true,
        "playtime_save_s": 60.0, "reply_max": 200, "titles": {"on": true, "alpha": false, "devs": null, "crota_raid": "CHAMBER OF FLIES"},
        "titles_file": null, "reports_dir": null, "gifts_file": null, "playtime_file": null, "kills_file": null,
        "kc": kc::defaults(), "drops": drops::defaults()})
    .as_object()
    .cloned()
    .unwrap_or_default();
    for (k, v) in raw {
        if k == "titles" || k == "kc" || k == "drops" {
            if let (Some(t), Some(src)) = (
                cfg.get_mut(k.as_str()).and_then(Value::as_object_mut),
                v.as_object(),
            ) {
                t.extend(src.clone());
                continue;
            }
        }
        cfg.insert(k.clone(), v.clone());
    }
    cfg.get("on")
        .is_none_or(frontier_shell::config::truthy)
        .then_some(cfg)
}

/// `_utc`: "%Y-%m-%dT%H:%M:%SZ"
pub fn utc(t: f64) -> String {
    let s = t.floor() as i64;
    let tod = s.rem_euclid(86400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        crate::chat::utc_day(t),
        tod / 3600,
        tod % 3600 / 60,
        tod % 60
    )
}

/// `_chunks`: whitespace collapsed, cut at a space before n
pub fn chunks(text: &str, n: usize) -> Vec<String> {
    let mut t: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = Vec::new();
    while t.chars().count() > n {
        let head: String = t.chars().take(n).collect();
        let cut = head.rfind(' ').filter(|c| *c > 0).unwrap_or(head.len());
        out.push(t[..cut].trim_end().to_string());
        t = t[cut..].trim_start().to_string();
    }
    if !t.is_empty() {
        out.push(t);
    }
    out
}

#[derive(Default)]
struct State {
    titles: Option<Value>,
    playtime: Option<Value>,
    playtime_saved: f64,
    playtime_t: Option<f64>,
    resets: HashMap<u64, Reset>,
    cooldown: HashMap<String, f64>,
    jobs: HashMap<String, (String, String, f64, Value)>,
    seen: BTreeSet<String>,
    links: HashMap<String, Vec<u64>>,
    crota_sig: Option<(u128, u64)>,
    title_seed_done: bool,
    seq: u64,
    boss_dead: HashMap<u64, String>,
    rng: u64,
    /// KC-1: the kill counts document (kills<sfx>.json), loaded on first use; the seed applied once per process
    kills: Option<Value>,
    kc_seed_done: bool,
    /// KC-1: per instance id, the times of its recent legendary-only drop lines (drops.legendary_burst / _window_s)
    drop_times: HashMap<u64, std::collections::VecDeque<f64>>,
}

#[derive(Clone)]
struct Reset {
    by: String,
    who: String,
    admin: bool,
    inst: u64,
    leader: String,
    phase: Option<String>,
    due: f64,
    pos: BTreeMap<String, Value>,
}

/// One command call (`Call`).
struct Call {
    x: String,
    ch: String,
    args: Vec<String>,
    raw: String,
    admin: bool,
}

pub struct ChatCmd {
    pub cfg: Map<String, Value>,
    pub settings: Map<String, Value>,
    pub chat: Arc<Chat>,
    pub admin: Option<Arc<Admin>>,
    pub hub: Arc<dyn Hub>,
    pub facts: Arc<dyn SocialFacts>,
    pub env: Arc<dyn Env>,
    pub log: LogFn,
    pub admins: BTreeMap<String, String>,
    pub titles_path: PathBuf,
    pub reports_dir: PathBuf,
    pub playtime_path: PathBuf,
    pub kills_path: PathBuf,
    st: Mutex<State>,
    /// R1-3: titles / playtime saves go to this writer thread (coalesced), never inline on the caller's (I/O) task
    files: crate::write_behind::FileWriter,
}

fn f(cfg: &Map<String, Value>, k: &str, d: f64) -> f64 {
    cfg.get(k).and_then(num).unwrap_or(d)
}

impl ChatCmd {
    /// `install` (the chat layer must run): paths, hooks into the chat layer. The caller subscribes title_set and the bus events.
    pub fn new(
        cfg: Map<String, Value>,
        settings: Map<String, Value>,
        chat: Arc<Chat>,
        admin: Option<Arc<Admin>>,
        facts: Arc<dyn SocialFacts>,
        log: LogFn,
    ) -> Arc<ChatCmd> {
        let sfx_path = |prefix: &str, ext: &str, over: &str| -> PathBuf {
            if let Some(p) = cfg
                .get(over)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return container_path(p, &settings);
            }
            let acc = crate::chat::accounts_file(&settings);
            let sfx = crate::chat::sfx_of(&acc);
            acc.parent()
                .unwrap_or(std::path::Path::new("."))
                .join(format!("{prefix}{sfx}{ext}"))
        };
        let mut admins = BTreeMap::new();
        if let Some(a) = settings.get("xdr_admin").and_then(Value::as_object) {
            if a.get("on").is_none_or(frontier_shell::config::truthy) {
                for (k, v) in a
                    .get("admins")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    if let Some(x) = hex16(k).filter(|_| k.trim().len() == 16) {
                        admins.insert(x, py_str(v).chars().take(40).collect());
                    }
                }
            }
        }
        let elog = log.clone();
        let files = crate::write_behind::FileWriter::new(
            "chat-cmd-files",
            Arc::new(move |path: &std::path::Path, e: &str| {
                elog(
                    "chat_cmd_error",
                    vec![
                        ("where".into(), json!("write")),
                        ("path".into(), json!(path.to_string_lossy())),
                        ("error".into(), json!(e)),
                    ],
                );
            }),
        );
        let c = Arc::new(ChatCmd {
            files,
            titles_path: sfx_path("titles", ".json", "titles_file"),
            reports_dir: sfx_path("reports", "", "reports_dir"),
            playtime_path: sfx_path("playtime", ".json", "playtime_file"),
            kills_path: sfx_path("kills", ".json", "kills_file"),
            hub: chat.hub.clone(),
            env: chat.env.clone(),
            cfg,
            settings,
            chat,
            admin,
            facts,
            log,
            admins,
            st: Mutex::new(State {
                rng: 0x9E37_79B9_7F4A_7C15 ^ (crate::hub::unix_now() * 1e6) as u64,
                ..State::default()
            }),
        });
        let me = Arc::downgrade(&c);
        c.chat.set_command_hook(Some(Arc::new(
            move |x: &str, ch: &str, text: &str, cid: i64| {
                if let Some(m) = me.upgrade() {
                    let fut =
                        m.clone()
                            .on_command(x.to_string(), ch.to_string(), text.to_string(), cid);
                    if let Err(fut) = spawn_or_back(&*m.env, fut) {
                        // no runtime to spawn on (tests drive on_command themselves)
                        drop(fut);
                    }
                }
            },
        )));
        if c.tcfg()
            .get("on")
            .is_none_or(frontier_shell::config::truthy)
        {
            let me = Arc::downgrade(&c);
            c.chat
                .set_line_hook(Some(Arc::new(
                    move |msg: &Value, caps: &[String]| match me.upgrade() {
                        Some(m) => m.line_hook(msg, caps),
                        None => msg.clone(),
                    },
                )));
        }
        c.line(
            "chat_cmd_admin",
            vec![
                ("op", json!("installed")),
                ("admins", json!(c.admins.keys().collect::<Vec<_>>())),
                ("titles", Value::Object(c.tcfg())),
                ("titles_file", json!(c.titles_path.to_string_lossy())),
                ("reports_dir", json!(c.reports_dir.to_string_lossy())),
                ("gifts_file", Value::Null),
                ("playtime_file", json!(c.playtime_path.to_string_lossy())),
                ("kills_file", json!(c.kills_path.to_string_lossy())),
                ("kc", c.cfg.get("kc").cloned().unwrap_or(Value::Null)),
                ("drops", c.cfg.get("drops").cloned().unwrap_or(Value::Null)),
                // the Python's `_beacon() is not None`: /reset-instance can run here (Y2: was always false)
                ("beacon", json!(c.facts.can_reset())),
                ("admin_layer", json!(c.admin.is_some())),
            ],
        );
        c
    }

    fn st(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn line(&self, note: &str, fl: Vec<(&str, Value)>) {
        (self.log)(
            note,
            fl.into_iter()
                .map(|(k, v)| {
                    (
                        if k == "event" {
                            "ev".into()
                        } else {
                            k.to_string()
                        },
                        v,
                    )
                })
                .collect(),
        );
    }
    fn tcfg(&self) -> Map<String, Value> {
        self.cfg
            .get("titles")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }
    fn titles_on(&self) -> bool {
        self.tcfg()
            .get("on")
            .is_none_or(frontier_shell::config::truthy)
    }
    fn name_of(&self, x: &str) -> String {
        self.chat.name_of(x)
    }
    fn is_admin(&self, x: &str) -> bool {
        self.admins.contains_key(&x.to_ascii_uppercase())
    }
    /// `admin_ok` -> (ok, why)
    fn admin_ok(&self, x: &str) -> (bool, Option<String>) {
        if !self.is_admin(x) {
            return (false, Some("not_admin".into()));
        }
        match &self.admin {
            None => (true, None),
            Some(a) => match a.admin_identity(&x.to_ascii_uppercase(), false) {
                Ok(_) => (true, None),
                Err(r) => (false, Some(r.code)),
            },
        }
    }

    /// `resolve`
    fn resolve(&self, query: &str) -> Result<String, Refuse> {
        let q = query.trim();
        if q.is_empty() {
            return Err(refuse("bad_player", "Name a player."));
        }
        if let Some(a) = &self.admin {
            return a.resolve(q, false).map_err(|r| {
                if r.code == "ambiguous" {
                    let c: Vec<String> = r
                        .extra
                        .get("candidates")
                        .and_then(Value::as_array)
                        .map(|v| v.iter().take(4).map(|c| py_str(&c[1])).collect())
                        .unwrap_or_default();
                    refuse(
                        "ambiguous",
                        format!("More than one player matches {q}: {}.", c.join(", ")),
                    )
                } else {
                    refuse(&r.code, format!("No player {q}."))
                }
            });
        }
        let pool = self.facts.accounts();
        if let Some(x) = hex16(q) {
            if pool.iter().any(|a| a.xuid == x) {
                return Ok(x);
            }
        }
        let ql = q.to_lowercase();
        let names = |a: &crate::facts::AccountView, f: &dyn Fn(&str) -> bool| {
            a.characters
                .iter()
                .any(|c| f(&c.name.clone().unwrap_or_default().to_lowercase()))
        };
        let exact: BTreeSet<String> = pool
            .iter()
            .filter(|a| names(a, &|n| n == ql))
            .map(|a| a.xuid.clone())
            .collect();
        if exact.len() == 1 {
            return Ok(exact.into_iter().next().unwrap_or_default());
        }
        let pre: BTreeSet<String> = pool
            .iter()
            .filter(|a| a.xuid.to_lowercase().starts_with(&ql) || names(a, &|n| n.starts_with(&ql)))
            .map(|a| a.xuid.clone())
            .collect();
        if exact.len() > 1 || pre.len() > 1 {
            return Err(refuse(
                "ambiguous",
                format!("More than one player matches {q}."),
            ));
        }
        pre.into_iter()
            .next()
            .ok_or_else(|| refuse("no_such_player", format!("No player {q}.")))
    }

    /// `reply`: private server lines to the sender
    pub fn reply(&self, x: &str, text: &str) -> usize {
        let n = f(&self.cfg, "reply_max", 200.0) as usize;
        chunks(text, n)
            .iter()
            .map(|p| {
                self.chat
                    .send_line_to(&[x.to_string()], "server", "", "", p, None, false)
            })
            .sum()
    }

    fn channel_line(
        &self,
        targets: &[String],
        ch: &str,
        text: &str,
        info: Option<&Map<String, Value>>,
    ) -> usize {
        self.chat
            .send_line_to(targets, ch, "", "", text, info, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn audit(
        &self,
        x: &str,
        cmd: &str,
        args: &[String],
        ok: bool,
        why: Option<&str>,
        ch: Option<&str>,
        result: Option<Value>,
    ) {
        let mut fl = vec![
            ("from_x", json!(x)),
            (
                "name",
                if x.is_empty() {
                    Value::Null
                } else {
                    json!(self.name_of(x))
                },
            ),
            ("cmd", json!(cmd)),
            (
                "args",
                json!(args
                    .iter()
                    .take(8)
                    .map(|a| a.chars().take(40).collect::<String>())
                    .collect::<Vec<_>>()),
            ),
            ("ok", json!(ok)),
            ("why", json!(why)),
            ("ch", json!(ch)),
        ];
        if let Some(r) = result {
            fl.push(("result", r));
        }
        self.line("chat_cmd", fl);
    }

    /// `place_of`
    fn place_of(&self, x: &str, ctx: &Ctx) -> Map<String, Value> {
        let mut out = Map::new();
        let Some(inst) = ctx.imap.get(x) else {
            out.insert("state".into(), json!("orbit"));
            return out;
        };
        let m = inst.members.iter().find(|m| m.xuid.as_deref() == Some(x));
        let label = self.chat.instance_label(inst);
        out.insert("state".into(), json!("activity"));
        out.insert("activity".into(), json!(inst.activity_index));
        out.insert(
            "label".into(),
            if label.is_empty() {
                Value::Null
            } else {
                json!(label)
            },
        );
        out.insert("instance".into(), json!(inst_tag(inst)));
        out.insert("bubble".into(), json!(m.and_then(|m| m.bubble)));
        out.insert("phase".into(), json!(self.facts.raid_phase(x)));
        out.insert("members".into(), json!(inst.members.len()));
        out
    }

    /// `positions`: each player's `where` (rounded to 2), the ones that answered ok
    async fn positions(&self, xuids: &[String]) -> BTreeMap<String, Value> {
        let timeout = f(&self.cfg, "where_timeout_s", 2.5);
        let mut pending = Vec::new();
        for p in xuids {
            if let Some(fut) = self.hub.request(p, "where", Map::new(), timeout) {
                pending.push((p.clone(), fut));
            }
        }
        let mut out = BTreeMap::new();
        for (p, fut) in pending {
            if let Some(m) = fut
                .await
                .filter(|m| m.get("ok").is_some_and(frontier_shell::config::truthy))
            {
                let v: Option<Vec<f64>> = ["x", "y", "z"]
                    .iter()
                    .map(|k| m.get(*k).and_then(num).map(|f| round_to(f, 2)))
                    .collect();
                if let Some(v) = v {
                    out.insert(p, json!(v));
                }
            }
        }
        out
    }

    // ---- titles --------------------------------------------------------------------------------------------------------------------------
    fn titles_doc<'a>(&self, st: &'a mut State) -> &'a mut Map<String, Value> {
        if st.titles.is_none() {
            let doc = std::fs::read(&self.titles_path)
                .ok()
                .and_then(|d| serde_json::from_slice::<Value>(&d).ok())
                .filter(Value::is_object);
            st.titles = Some(doc.unwrap_or_else(|| json!({})));
        }
        let doc = st.titles.get_or_insert_with(|| json!({}));
        if !doc.is_object() {
            *doc = json!({});
        }
        let m = doc.as_object_mut().expect("object");
        m.entry("accounts").or_insert_with(|| json!({}));
        m
    }
    fn save_titles(&self, st: &mut State) -> bool {
        let path = self.titles_path.clone();
        let doc = self.titles_doc(st);
        doc.insert("_comment".into(), json!("CMD-1 (XeniaDestiny/server/handlers/chat_cmd_x360.py): the chat titles of this world (XUID -> earned titles, the equipped one); granted only by the server, never edited by hand"));
        let v = Value::Object(doc.clone());
        self.write_json(&path, &v)
    }
    /// R1-3: queued to the writer thread (same file form: indent 1, atomic, no .prev); a failure is logged there as
    /// `chat_cmd_error` {where: write}.
    fn write_json(&self, path: &std::path::Path, v: &Value) -> bool {
        self.files
            .submit(path, frontier_shell::store::to_json_indent1(v));
        true
    }

    /// Blocks until every queued titles / playtime write is on disk (shutdown, tests).
    pub fn flush_files(&self) {
        self.files.flush();
    }

    /// File writes done by the writer thread so far (R1-3 tests).
    pub fn files_written(&self) -> u64 {
        self.files.written()
    }
    fn rec(&self, st: &mut State, x: &str) -> Option<Value> {
        self.titles_doc(st)["accounts"]
            .get(x.to_ascii_uppercase())
            .cloned()
    }
    pub fn titles_of(&self, x: &str) -> Vec<&'static str> {
        let mut st = self.st();
        let r = self.rec(&mut st, x).unwrap_or(Value::Null);
        TITLES
            .iter()
            .map(|t| t.0)
            .filter(|t| r["have"].get(*t).is_some())
            .collect()
    }
    pub fn equipped(&self, x: &str) -> Option<&'static str> {
        if !self.titles_on() {
            return None;
        }
        let mut st = self.st();
        let r = self.rec(&mut st, x)?;
        let t = r.get("equipped")?.as_str()?;
        let t = title(t)?.0;
        r["have"].get(t).is_some().then_some(t)
    }
    fn title_obj(t: &str) -> Value {
        let d = title(t).expect("known title");
        json!({"id": d.0, "name": d.1, "rgb": d.3})
    }
    pub fn titles_msg(&self, x: &str) -> Value {
        json!({"type": "titles", "have": self.titles_of(x).iter().map(|t| Self::title_obj(t)).collect::<Vec<_>>(), "equipped": self.equipped(x),
               "all": TITLES.iter().map(|t| Self::title_obj(t.0)).collect::<Vec<_>>(), "name": self.name_of(x)})
    }
    pub fn push_titles(&self, x: &str) -> usize {
        if !self.hub.caps(x).iter().any(|c| c == CAP_TITLES) {
            return 0;
        }
        self.hub.send(x, &self.titles_msg(x))
    }
    fn tell_untold(&self, x: &str) -> usize {
        if !self.hub.caps(x).iter().any(|c| c == CAP_CHAT) {
            return 0;
        }
        let todo: Vec<String> = {
            let mut st = self.st();
            let doc = self.titles_doc(&mut st);
            let Some(r) = doc["accounts"].get_mut(x).and_then(Value::as_object_mut) else {
                return 0;
            };
            let todo: Vec<String> = r
                .get("untold")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if todo.is_empty() {
                return 0;
            }
            r.insert("untold".into(), json!([]));
            self.save_titles(&mut st);
            todo
        };
        todo.iter()
            .filter_map(|t| title(t))
            .map(|d| {
                self.reply(
                    x,
                    &format!("You earned the title {} (/title to change).", d.1),
                )
            })
            .sum()
    }

    /// `grant` -> true when new
    pub fn grant(&self, x: &str, t: &str, why: &str, save: bool, tell: bool) -> bool {
        let Some(x) = hex16(x) else { return false };
        if title(t).is_none() || !self.titles_on() {
            return false;
        }
        let now = self.env.now();
        let eq = {
            let mut st = self.st();
            let doc = self.titles_doc(&mut st);
            let accs = doc["accounts"].as_object_mut().expect("accounts");
            let r = accs.entry(x.clone()).or_insert_with(
                || json!({"have": {}, "equipped": null, "chose": false, "untold": []}),
            );
            if r["have"].get(t).is_some() {
                return false;
            }
            r["have"][t] = json!(utc(now));
            if r["equipped"].is_null() && !r["chose"].as_bool().unwrap_or(false) {
                r["equipped"] = json!(t);
            }
            if !r["untold"].is_array() {
                r["untold"] = json!([]);
            }
            if let Some(a) = r["untold"].as_array_mut() {
                a.push(json!(t));
            }
            let eq = r["equipped"].clone();
            if save {
                self.save_titles(&mut st);
            }
            eq
        };
        self.line(
            "chat_title",
            vec![
                ("op", json!("grant")),
                ("xuid", json!(x)),
                ("title", json!(t)),
                ("why", json!(why)),
                ("equipped", eq),
            ],
        );
        if tell {
            self.tell_untold(&x);
            self.push_titles(&x);
        }
        true
    }

    /// `set_title`
    pub fn set_title(&self, x: &str, t: Option<&str>, why: &str) -> bool {
        let xu = x.to_ascii_uppercase();
        {
            let mut st = self.st();
            let doc = self.titles_doc(&mut st);
            let accs = doc["accounts"].as_object_mut().expect("accounts");
            let r = accs.entry(xu.clone()).or_insert_with(
                || json!({"have": {}, "equipped": null, "chose": false, "untold": []}),
            );
            if let Some(t) = t {
                if r["have"].get(t).is_none() {
                    return false;
                }
            }
            // R1-3: nothing changed (the same title, already chosen) = no write; the log line and the push stay
            let same = r["equipped"] == json!(t) && r["chose"] == json!(true);
            r["equipped"] = json!(t);
            r["chose"] = json!(true);
            if !same {
                self.save_titles(&mut st);
            }
        }
        self.line(
            "chat_title",
            vec![
                ("op", json!("equip")),
                ("xuid", json!(xu)),
                ("title", json!(t)),
                ("why", json!(why)),
            ],
        );
        self.push_titles(x);
        true
    }

    /// `match_title`
    fn match_title(&self, x: &str, q: &str) -> Option<&'static str> {
        let q = q.trim().to_lowercase().replace('_', " ");
        if q.is_empty() {
            return None;
        }
        let have = self.titles_of(x);
        for t in &have {
            let d = title(t)?;
            if q == t.replace('_', " ") || q == d.1.to_lowercase() || q == d.2.to_lowercase() {
                return Some(d.0);
            }
        }
        let pre: Vec<&str> = have
            .iter()
            .filter(|t| {
                title(t).is_some_and(|d| d.1.to_lowercase().starts_with(&q))
                    || t.starts_with(&q.replace(' ', "_"))
            })
            .copied()
            .collect();
        (pre.len() == 1).then(|| pre[0])
    }

    /// `line_hook`
    pub fn line_hook(&self, msg: &Value, caps: &[String]) -> Value {
        let Some(t) = msg
            .get("from_x")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .and_then(|fx| self.equipped(fx))
        else {
            return msg.clone();
        };
        let d = title(t).expect("known");
        let mut out = msg.clone();
        if caps.iter().any(|c| c == CAP_TITLES) {
            out["title"] = json!(d.1);
            out["title_rgb"] = json!(d.3);
        } else {
            let name = format!(
                "[{}] {}",
                d.2,
                msg.get("from").and_then(Value::as_str).unwrap_or("")
            );
            if name.chars().count() <= NAME_MAX_CP {
                out["from"] = json!(name);
            }
        }
        out
    }

    /// `on_title_set`: the CMD-2 picker
    pub fn on_title_set(&self, player: &str, msg: &Value) {
        let Some(x) = hex16(player) else { return };
        let tid = msg.get("id").cloned().unwrap_or(Value::Null);
        let off = match &tid {
            Value::Null => true,
            Value::String(s) => s.is_empty() || s == "off",
            _ => false,
        };
        let ok = if off {
            self.set_title(&x, None, "picker")
        } else {
            match tid.as_str().and_then(title) {
                Some(d) => self.set_title(&x, Some(d.0), "picker"),
                None => false,
            }
        };
        if !ok {
            self.push_titles(&x);
        }
        self.audit(
            &x,
            "title_set",
            &[py_str(&tid)],
            ok,
            if ok { None } else { Some("not_earned") },
            Some("picker"),
            None,
        );
    }

    fn xuids_for(&self, players: &[Value], character_ids: &[Value]) -> Vec<String> {
        let mut xs: Vec<String> = players.iter().filter_map(hex16_value).collect();
        let cids: BTreeSet<i64> = character_ids.iter().filter_map(|c| c.as_i64()).collect();
        if !cids.is_empty() {
            for acc in self.facts.accounts() {
                if acc.characters.iter().any(|c| cids.contains(&c.id)) && !xs.contains(&acc.xuid) {
                    xs.push(acc.xuid.clone());
                }
            }
        }
        xs
    }

    /// bus "raid_complete" {character_ids, players, raid, phase, boss}: CROTA BREAKER on every clear of titles.crota_raid
    pub fn on_raid_complete(&self, ev: &Value) -> Vec<String> {
        let raid = self
            .tcfg()
            .get("crota_raid")
            .and_then(Value::as_str)
            .unwrap_or("CHAMBER OF FLIES")
            .to_string();
        let mut got = Vec::new();
        if ev
            .get("raid")
            .map(py_str)
            .unwrap_or_default()
            .to_lowercase()
            == raid.to_lowercase()
        {
            let none = Vec::new();
            let xs = self.xuids_for(
                ev.get("players").and_then(Value::as_array).unwrap_or(&none),
                ev.get("character_ids")
                    .and_then(Value::as_array)
                    .unwrap_or(&none),
            );
            got = xs
                .iter()
                .filter(|x| {
                    self.grant(
                        x,
                        "crota_breaker",
                        &format!("raid_complete:{raid}"),
                        true,
                        true,
                    )
                })
                .cloned()
                .collect();
            self.line(
                "chat_title",
                vec![
                    ("op", json!("crota_clear")),
                    ("raid", json!(raid)),
                    ("phase", ev.get("phase").cloned().unwrap_or(Value::Null)),
                    ("players", json!(xs)),
                    ("granted", json!(got)),
                ],
            );
        }
        self.sync_crota(true);
        got
    }

    /// bus "boss_kill" / "nightfall_complete": the instance of that character is done for good
    pub fn on_bus_done(&self, topic: &str, ev: &Value) {
        let mut cids: BTreeSet<i64> = ev
            .get("character_ids")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        if let Some(c) = ev.get("character_id").and_then(Value::as_i64) {
            cids.insert(c);
        }
        if cids.is_empty() {
            return;
        }
        for inst in self.facts.instances() {
            if inst
                .members
                .iter()
                .any(|m| m.character.as_ref().is_some_and(|c| cids.contains(&c.id)))
            {
                let what = ev.get("event").and_then(Value::as_str).unwrap_or(topic);
                let sig = format!(
                    "{what}:{}",
                    ev.get("boss")
                        .or_else(|| ev.get("row"))
                        .map(py_str)
                        .filter(|s| s != "None")
                        .unwrap_or_default()
                );
                self.mark_dead(&inst, &sig);
            }
        }
    }

    fn mark_dead(&self, inst: &crate::facts::InstanceView, signal: &str) -> String {
        let mut st = self.st();
        if let Some(s) = st.boss_dead.get(&inst.id) {
            return s.clone();
        }
        st.boss_dead.insert(inst.id, signal.to_string());
        drop(st);
        self.line(
            "chat_cmd_boss_dead",
            vec![
                ("instance", json!(inst_tag(inst))),
                ("signal", json!(signal)),
            ],
        );
        signal.to_string()
    }

    /// `seed_titles`: bap xdr_title_seed {title id: [XUID, ...]} once per start
    pub fn seed_titles(&self) -> usize {
        {
            let mut st = self.st();
            if st.title_seed_done {
                return 0;
            }
            st.title_seed_done = true;
        }
        let Some(raw) = self.settings.get("xdr_title_seed") else {
            return 0;
        };
        let Some(m) = raw.as_object() else {
            self.line(
                "chat_cmd_error",
                vec![
                    ("where", json!("title_seed")),
                    ("error", json!("xdr_title_seed is not an object")),
                ],
            );
            return 0;
        };
        let mut n = 0;
        for (t, xs) in m {
            let (Some(_), Some(xs)) = (title(t), xs.as_array()) else {
                self.line(
                    "chat_cmd_error",
                    vec![
                        ("where", json!("title_seed")),
                        (
                            "error",
                            json!(format!("unknown title or not a list: '{t}'")),
                        ),
                    ],
                );
                continue;
            };
            for x in xs {
                if self.grant(&py_str(x), t, "seed", true, true) {
                    n += 1;
                }
            }
        }
        if n > 0 {
            self.line(
                "chat_title",
                vec![("op", json!("seed")), ("granted", json!(n))],
            );
        }
        n
    }

    fn raid_first_path(&self) -> PathBuf {
        if let Some(p) = self
            .settings
            .get("xdr_raid_first")
            .and_then(|r| r.get("state_file"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return container_path(p, &self.settings);
        }
        let acc = crate::chat::accounts_file(&self.settings);
        acc.parent()
            .unwrap_or(std::path::Path::new("."))
            .join(format!("raid_first{}.json", crate::chat::sfx_of(&acc)))
    }

    /// `sync_crota`: CROTA BREAKER to the record's CHAMBER OF FLIES players (re-read when the file changes)
    pub fn sync_crota(&self, force: bool) -> Vec<String> {
        let raid = self
            .tcfg()
            .get("crota_raid")
            .and_then(Value::as_str)
            .unwrap_or("CHAMBER OF FLIES")
            .to_string();
        let path = self.raid_first_path();
        let Ok(meta) = std::fs::metadata(&path) else {
            return Vec::new();
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let sig = (mtime, meta.len());
        if self.st().crota_sig == Some(sig) && !force {
            return Vec::new();
        }
        let doc: Value = match std::fs::read(&path)
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
        {
            Some(v) => v,
            None => {
                self.line(
                    "chat_cmd_error",
                    vec![
                        ("where", json!("raid_first_record")),
                        ("path", json!(path.to_string_lossy())),
                        ("error", json!("unreadable")),
                    ],
                );
                return Vec::new();
            }
        };
        self.st().crota_sig = Some(sig);
        let Some(entry) = doc
            .get("raids")
            .and_then(|r| r.get(&raid))
            .filter(|e| e.is_object())
        else {
            return Vec::new();
        };
        let none = Vec::new();
        let xs = self.xuids_for(
            entry
                .get("players")
                .and_then(Value::as_array)
                .unwrap_or(&none),
            entry
                .get("character_ids")
                .and_then(Value::as_array)
                .unwrap_or(&none),
        );
        let got: Vec<String> = xs
            .iter()
            .filter(|x| {
                self.grant(
                    x,
                    "crota_breaker",
                    &format!("raid_first:{raid}"),
                    true,
                    true,
                )
            })
            .cloned()
            .collect();
        if !got.is_empty() {
            self.line(
                "chat_title",
                vec![
                    ("op", json!("crota_sync")),
                    ("raid", json!(raid)),
                    ("record", json!(path.to_string_lossy())),
                    ("players", json!(xs)),
                    ("granted", json!(got)),
                ],
            );
        }
        got
    }

    /// `seed_alpha`: ALPHA to every account, once per world, while titles.alpha
    pub fn seed_alpha(&self) -> usize {
        if !self
            .tcfg()
            .get("alpha")
            .is_some_and(frontier_shell::config::truthy)
        {
            return 0;
        }
        if self.st().titles.as_ref().is_some_and(|d| {
            d.get("alpha_seeded")
                .is_some_and(frontier_shell::config::truthy)
        }) {
            return 0;
        }
        {
            let mut st = self.st();
            if self
                .titles_doc(&mut st)
                .get("alpha_seeded")
                .is_some_and(frontier_shell::config::truthy)
            {
                return 0;
            }
        }
        let n = self
            .facts
            .accounts()
            .iter()
            .filter(|a| self.grant(&a.xuid, "alpha", "alpha_seed", false, false))
            .count();
        let now = self.env.now();
        let mut st = self.st();
        self.titles_doc(&mut st)
            .insert("alpha_seeded".into(), json!(utc(now)));
        self.save_titles(&mut st);
        drop(st);
        self.line(
            "chat_title",
            vec![("op", json!("alpha_seed")), ("accounts", json!(n))],
        );
        n
    }

    fn devs(&self) -> BTreeSet<String> {
        match self.tcfg().get("devs") {
            None | Some(Value::Null) => self.admins.keys().cloned().collect(),
            Some(Value::Array(a)) => a.iter().filter_map(hex16_value).collect(),
            Some(v) => hex16_value(v).into_iter().collect(),
        }
    }

    fn on_sign_in(&self, x: &str) {
        if self
            .tcfg()
            .get("alpha")
            .is_some_and(frontier_shell::config::truthy)
        {
            self.grant(x, "alpha", "sign_in", true, false);
        }
        if self.devs().contains(x) {
            self.grant(x, "dev", "dev_list", true, false);
        }
        self.tell_untold(x);
    }

    // ---- reports ---------------------------------------------------------------------------------------------------------------------------
    fn write_report(&self, rec: &Value) -> Option<String> {
        let t = rec["t"].as_f64().unwrap_or(0.0);
        let path = self.reports_dir.join(format!("{}.jsonl", &utc(t)[..10]));
        let res = (|| -> std::io::Result<()> {
            std::fs::create_dir_all(&self.reports_dir)?;
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)?;
            let mut s = serde_json::to_string(rec).unwrap_or_default();
            s.push('\n');
            f.write_all(s.as_bytes())
        })();
        match res {
            Ok(()) => Some(path.to_string_lossy().to_string()),
            Err(e) => {
                self.line(
                    "chat_cmd_error",
                    vec![
                        ("where", json!("report_file")),
                        ("path", json!(path.to_string_lossy())),
                        ("error", json!(e.to_string())),
                    ],
                );
                None
            }
        }
    }

    async fn report(&self, x: &str, kind: &str, text: &str, target: Option<&str>) -> String {
        let ctx = self.chat.ctx();
        let now = self.env.now();
        let rid = {
            let mut st = self.st();
            st.seq += 1;
            format!(
                "{}-{}-{}",
                kind[..1].to_uppercase(),
                utc(now)[11..19].replace(':', ""),
                st.seq
            )
        };
        let mut rec = json!({"id": rid, "kind": kind, "t": round_to(now, 1), "utc": utc(now), "from_x": x, "name": self.name_of(x), "text": text});
        for (k, v) in self.place_of(x, &ctx) {
            rec[k] = v;
        }
        if let Some(t) = target {
            rec["target_x"] = json!(t);
            rec["target_name"] = json!(self.name_of(t));
            let tp = self.place_of(t, &ctx);
            rec["target_state"] = tp.get("state").cloned().unwrap_or(Value::Null);
            rec["target_instance"] = tp.get("instance").cloned().unwrap_or(Value::Null);
        }
        let pos = self.positions(&[x.to_string()]).await;
        rec["pos"] = pos.get(x).cloned().unwrap_or(Value::Null);
        rec["pos_source"] = if pos.contains_key(x) {
            json!("where")
        } else {
            Value::Null
        };
        rec["file"] = json!(self.write_report(&rec));
        let mut fl: Vec<(&str, Value)> = Vec::new();
        let obj = rec.as_object().cloned().unwrap_or_default();
        for (k, v) in obj.iter() {
            if k != "kind" {
                fl.push((k.as_str(), v.clone()));
            }
        }
        fl.push(("report_kind", json!(kind)));
        self.line("player_report", fl);
        self.reply(
            x,
            &format!(
                "Thanks, your {} is saved ({rid}).",
                if kind == "report" {
                    "report"
                } else {
                    "bug report"
                }
            ),
        );
        rid
    }

    // ---- /reset-instance -------------------------------------------------------------------------------------------------------------------
    /// `leader_of`: fleet / FIRETEAM_LEADERS; a solo player leads itself. R1-4: the console's own claimed leader (read first by
    /// the Python) is taken only when it names ANOTHER member of the server-checked fireteam (it can only refuse the caller);
    /// a claim that the caller itself leads counts for nothing - the server's leader decides.
    fn leader_of(&self, x: &str, ctx: &Ctx) -> String {
        let (ft, _how) = self.chat.fireteam_set(x, ctx);
        if ft.len() <= 1 {
            return x.to_string();
        }
        if let Some(l) = self
            .chat
            .client_leader(x)
            .filter(|l| l != x && ft.contains(l))
        {
            return l;
        }
        let Some(acc) = self.facts.account(x) else {
            return x.to_string();
        };
        let aid = acc.account_id;
        let lead = match self.facts.fleet_fireteam(aid) {
            Some(v) => v.first().copied().unwrap_or(aid),
            None => self
                .facts
                .fireteam_leaders()
                .iter()
                .find(|(m, _)| *m == aid)
                .map_or(aid, |(_, l)| *l),
        };
        self.facts
            .account_by_id(lead)
            .map_or_else(|| x.to_string(), |a| a.xuid)
    }

    fn check_reset(
        &self,
        x: &str,
        ctx: &Ctx,
        admin_form: bool,
    ) -> Result<(u64, Option<String>, String), Refuse> {
        let Some(inst) = ctx.imap.get(x).cloned() else {
            return Err(refuse(
                "orbit",
                if admin_form {
                    "That player is in orbit."
                } else {
                    "You are in orbit: there is no instance to reset."
                },
            ));
        };
        if inst
            .activity_index
            .is_some_and(|i| self.facts.pvp_rows().contains(&i))
        {
            return Err(refuse("crucible", "A Crucible match cannot be reset."));
        }
        let lead = self.leader_of(x, ctx);
        if !admin_form && lead != x {
            return Err(refuse(
                "not_leader",
                "Only the fireteam leader can reset the instance.",
            ));
        }
        let (ft, _) = self.chat.fireteam_set(x, ctx);
        if inst.members.iter().any(|m| {
            m.xuid.as_deref() != Some(x) && !m.xuid.as_ref().is_some_and(|mx| ft.contains(mx))
        }) {
            return Err(refuse(
                "stranger",
                "Someone outside your fireteam is in this instance: it cannot be reset.",
            ));
        }
        let phase = self.facts.raid_phase(x);
        let dead = match &phase {
            Some(p) => self
                .facts
                .raid_done(inst.id, p)
                .then(|| format!("xdr_raid_done:{p}")),
            None => {
                // Y2: the state guard is dropped before mark_dead locks it again (it deadlocked the chat layer once a boss had ended)
                let known = self.st().boss_dead.get(&inst.id).cloned();
                known.or_else(|| {
                    self.facts
                        .boss_ended(inst.id)
                        .map(|b| self.mark_dead(&inst, &format!("boss_actor_end:{b}")))
                })
            }
        };
        if dead.is_some() {
            return Err(refuse(
                "boss_dead",
                "The boss of this instance is dead: it cannot be reset.",
            ));
        }
        if !self.facts.can_reset() {
            return Err(refuse(
                "unavailable",
                "Instance resets are not available on this world.",
            ));
        }
        if !admin_form {
            let cd = f(&self.cfg, "reset_cooldown_s", 180.0);
            if let Some(last) = self.st().cooldown.get(&lead).copied() {
                let el = self.env.now() - last;
                if el < cd {
                    return Err(refuse(
                        "cooldown",
                        format!(
                            "Your fireteam reset recently: wait {} s.",
                            (cd - el + 0.999) as i64
                        ),
                    ));
                }
            }
        }
        Ok((inst.id, phase, lead))
    }

    fn ft_targets(&self, inst: u64, x: &str, ctx: &Ctx) -> Vec<String> {
        let mut out: BTreeSet<String> = ctx
            .members
            .get(&inst)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        out.insert(x.to_string());
        out.into_iter().filter(|p| ctx.on.contains(p)).collect()
    }

    async fn start_reset(&self, x: &str, target: Option<String>) -> Result<(), Refuse> {
        let ctx = self.chat.ctx();
        let admin_form = target.is_some();
        let who = target.unwrap_or_else(|| x.to_string());
        if let Some(i) = ctx.imap.get(&who) {
            if self.st().resets.contains_key(&i.id) {
                return Err(refuse(
                    "pending",
                    "A reset of this instance is already counting down: /cancel stops it.",
                ));
            }
        }
        let (inst, phase, lead) = self.check_reset(&who, &ctx, admin_form)?;
        let secs = f(&self.cfg, "reset_countdown_s", 10.0);
        let rec = Reset {
            by: x.into(),
            who: who.clone(),
            admin: admin_form,
            inst,
            leader: lead.clone(),
            phase: phase.clone(),
            due: self.env.now() + secs,
            pos: BTreeMap::new(),
        };
        self.st().resets.insert(inst, rec);
        let text = format!(
            "{} is resetting the instance in {} s - /cancel",
            if admin_form {
                "An admin".to_string()
            } else {
                self.name_of(x)
            },
            secs as i64
        );
        self.channel_line(&self.ft_targets(inst, x, &ctx), "fireteam", &text, None);
        let tag = ctx.imap.get(&who).map(|i| inst_tag(i)).unwrap_or_default();
        self.line(
            "chat_cmd_reset",
            vec![
                ("what", json!("countdown")),
                ("by", json!(x)),
                ("player", json!(who)),
                ("instance", json!(tag)),
                ("phase", json!(phase)),
                ("leader", json!(lead)),
                ("in_s", json!(secs)),
                ("admin", json!(admin_form)),
            ],
        );
        let members = ctx.members.get(&inst).cloned().unwrap_or_default();
        let pos = self.positions(&members).await;
        if let Some(r) = self.st().resets.get_mut(&inst) {
            r.pos = pos;
        }
        Ok(())
    }

    fn cancel_reset(&self, x: &str) -> Result<(), Refuse> {
        let ctx = self.chat.ctx();
        let rec = {
            let mut st = self.st();
            let mut rec = ctx.imap.get(x).and_then(|i| st.resets.get(&i.id).cloned());
            if rec.is_none() && self.is_admin(x) {
                rec = st.resets.values().find(|r| r.by == x).cloned();
            }
            let Some(rec) = rec else {
                return Err(refuse("none", "No reset is counting down."));
            };
            if x != rec.leader && x != rec.by && !self.admin_ok(x).0 {
                return Err(refuse(
                    "not_leader",
                    "Only the fireteam leader can cancel the reset.",
                ));
            }
            st.resets.remove(&rec.inst);
            rec
        };
        let mut targets = self.ft_targets(rec.inst, &rec.by, &ctx);
        if !targets.contains(&x.to_string()) {
            targets.push(x.to_string());
        }
        self.channel_line(
            &targets,
            "fireteam",
            &format!("{} cancelled the reset.", self.name_of(x)),
            None,
        );
        self.line(
            "chat_cmd_reset",
            vec![
                ("what", json!("cancelled")),
                ("by", json!(x)),
                ("instance", json!(rec.inst)),
            ],
        );
        Ok(())
    }

    /// `reset_tick` + `fire_reset`
    pub fn reset_tick(&self) -> Vec<Value> {
        let now = self.env.now();
        let due: Vec<Reset> = {
            let mut st = self.st();
            let d: Vec<Reset> = st
                .resets
                .values()
                .filter(|r| now >= r.due)
                .cloned()
                .collect();
            for r in &d {
                st.resets.remove(&r.inst);
            }
            d
        };
        let mut out = Vec::new();
        for rec in due {
            let ctx = self.chat.ctx();
            let targets = self.ft_targets(rec.inst, &rec.by, &ctx);
            let alive = ctx.members.get(&rec.inst).is_some_and(|m| !m.is_empty());
            let check = if !alive {
                Err(refuse(
                    "empty",
                    "Reset stopped: nobody is left in the instance.",
                ))
            } else {
                self.check_reset(&rec.who, &ctx, true).map(|_| ())
            };
            if let Err(r) = check {
                let text = if r.text.starts_with("Reset stopped") {
                    r.text.clone()
                } else {
                    let mut c = r.text.chars();
                    let first = c
                        .next()
                        .map(|c| c.to_lowercase().collect::<String>())
                        .unwrap_or_default();
                    format!("Reset stopped: {first}{}", c.as_str())
                };
                self.channel_line(&targets, "fireteam", &text, None);
                self.line(
                    "chat_cmd_reset",
                    vec![
                        ("what", json!("stopped")),
                        ("why", json!(r.code)),
                        ("instance", json!(rec.inst)),
                    ],
                );
                out.push(json!({"ok": false, "why": r.code}));
                continue;
            }
            let by = format!("reset:{}", rec.by);
            let res = self
                .facts
                .reset_instance(
                    rec.inst,
                    &rec.who,
                    &by,
                    f(&self.cfg, "reset_raid_delay_s", 2.0),
                )
                .unwrap_or_default();
            if res.ok {
                self.st()
                    .cooldown
                    .insert(rec.leader.clone(), self.env.now());
            }
            let mut extra: Vec<(&str, Value)> = vec![
                ("instance", json!(rec.inst)),
                ("phase", json!(rec.phase)),
                ("by", json!(rec.by)),
                ("player", json!(rec.who)),
                ("admin", json!(rec.admin)),
                ("how", json!(res.how)),
                ("members", json!(rec.pos)),
            ];
            for (k, v) in res.extra.iter() {
                extra.push((k.as_str(), v.clone()));
            }
            self.line("softlock", extra);
            self.channel_line(
                &targets,
                "fireteam",
                if res.ok {
                    "Resetting the instance now."
                } else {
                    "The reset did not start."
                },
                None,
            );
            self.line(
                "chat_cmd_reset",
                vec![
                    ("what", json!(if res.ok { "fired" } else { "failed" })),
                    ("how", json!(res.how)),
                    ("by", json!(rec.by)),
                    ("instance", json!(rec.inst)),
                ],
            );
            out.push(json!({"ok": res.ok, "how": res.how}));
        }
        out
    }

    // ---- the commands ----------------------------------------------------------------------------------------------------------------------
    fn c_help(&self, c: &Call) -> Result<Option<Value>, Refuse> {
        if c.args.first().is_some_and(|a| a.to_lowercase() == "admin") && c.admin {
            self.reply(&c.x, "Admin commands:");
            for k in REGISTRY.iter().filter(|k| k.tier == Tier::Admin) {
                self.reply(&c.x, &format!("{} - {}", k.usage, k.help));
            }
            return Ok(None);
        }
        if let Some(a) = c.args.first() {
            let cmd = lookup(a.trim_start_matches('/'))
                .filter(|k| k.tier != Tier::Admin || c.admin)
                .ok_or_else(|| refuse("unknown", "No such command. /help"))?;
            let also = if cmd.aliases.is_empty() {
                String::new()
            } else {
                format!(" (also /{})", cmd.aliases.join(", /"))
            };
            self.reply(&c.x, &format!("{} - {}{also}", cmd.usage, cmd.help));
            return Ok(None);
        }
        self.reply(&c.x, "Commands (/help <command> for details):");
        for k in REGISTRY.iter().filter(|k| {
            k.tier != Tier::Admin
                && !HELP_UNLISTED.contains(&k.name)
                && (k.name != "kc" || self.kc_on())
        }) {
            self.reply(&c.x, &format!("{} - {}", k.usage, k.help));
        }
        self.reply(
            &c.x,
            "/g /i /f <text> - chat on global / instance / fireteam",
        );
        if c.admin {
            self.reply(&c.x, "/help admin - the admin commands");
        }
        Ok(None)
    }

    fn c_who(&self, c: &Call) -> Result<Option<Value>, Refuse> {
        let ctx = self.chat.ctx();
        let mut online = ctx.online.clone();
        online.sort_by_key(|p| self.name_of(p).to_lowercase());
        let rows: Vec<String> = online
            .iter()
            .map(|p| {
                let place = match ctx.imap.get(p) {
                    Some(i) => {
                        let l = self.chat.instance_label(i);
                        if l.is_empty() {
                            "an activity".to_string()
                        } else {
                            l
                        }
                    }
                    None => "orbit".into(),
                };
                format!("{} ({place})", self.name_of(p))
            })
            .collect();
        let n = f(&self.cfg, "who_max", 12.0) as usize;
        let more = rows.len().saturating_sub(n);
        self.reply(
            &c.x,
            &format!(
                "{} online: {}{}",
                rows.len(),
                rows.iter().take(n).cloned().collect::<Vec<_>>().join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            ),
        );
        Ok(None)
    }

    async fn c_where(&self, c: &Call) -> Result<Option<Value>, Refuse> {
        let ctx = self.chat.ctx();
        let p = self.place_of(&c.x, &ctx);
        let text = if p["state"] == "orbit" {
            "You are in orbit.".to_string()
        } else {
            let label = p
                .get("label")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| format!("activity {}", py_str(&p["activity"])));
            let ph = p
                .get("phase")
                .filter(|v| !v.is_null())
                .map(|v| format!(", raid phase {}", py_str(v)))
                .unwrap_or_default();
            format!(
                "You are in {label} (instance {}, bubble {}{ph}).",
                py_str(&p["instance"]),
                py_str(&p["bubble"])
            )
        };
        let pos = self.positions(std::slice::from_ref(&c.x)).await;
        let tail = pos
            .get(&c.x)
            .and_then(Value::as_array)
            .map(|q| {
                let g = |i: usize| q.get(i).and_then(Value::as_f64).unwrap_or(0.0);
                format!(" Position {:.1}, {:.1}, {:.1}.", g(0), g(1), g(2))
            })
            .unwrap_or_default();
        self.reply(&c.x, &format!("{text}{tail}"));
        Ok(None)
    }

    fn rand(&self, top: i64) -> i64 {
        let mut st = self.st();
        let mut x = st.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        st.rng = x;
        1 + (x % top as u64) as i64
    }

    fn c_roll(&self, c: &Call) -> Result<Option<Value>, Refuse> {
        let max = f(&self.cfg, "roll_max", 1_000_000.0) as i64;
        let usage = || refuse("usage", format!("Usage: /roll [n] (2 to {max})."));
        let top = match c.args.first() {
            Some(a) => a.trim().parse::<i64>().map_err(|_| usage())?,
            None => 100,
        };
        if !(2..=max).contains(&top) {
            return Err(usage());
        }
        let got = self.rand(top);
        let text = format!("{} rolls {got} (1-{top})", self.name_of(&c.x));
        let r = if CHANNELS.contains(&c.ch.as_str()) {
            self.chat.recipients(&c.x, &c.ch, &self.chat.ctx())
        } else {
            None
        };
        match r {
            None => {
                self.reply(&c.x, &text);
            }
            Some((mut t, info)) => {
                if !t.contains(&c.x) {
                    t.insert(0, c.x.clone());
                }
                self.channel_line(&t, &c.ch, &text, Some(&info));
            }
        }
        Ok(Some(json!({"roll": got, "of": top})))
    }

    fn c_titles(&self, c: &Call) {
        let have = self.titles_of(&c.x);
        if have.is_empty() {
            self.reply(&c.x, "You have no titles yet.");
            return;
        }
        let on = self.equipped(&c.x);
        let list: Vec<String> = have
            .iter()
            .filter_map(|t| title(t))
            .map(|d| format!("{}{}", d.1, if Some(d.0) == on { " (worn)" } else { "" }))
            .collect();
        self.reply(
            &c.x,
            &format!(
                "Your titles: {}. /title <name> to wear one, /title off for none.",
                list.join(", ")
            ),
        );
    }

    fn c_title(&self, c: &Call) -> Result<Option<Value>, Refuse> {
        if c.args.is_empty() {
            self.push_titles(&c.x);
            self.c_titles(c);
            return Ok(None);
        }
        let q = c.raw.trim();
        if ["off", "none"].contains(&q.to_lowercase().as_str()) {
            self.set_title(&c.x, None, "command");
            self.reply(&c.x, "Title removed.");
            return Ok(None);
        }
        let t = self.match_title(&c.x, q).ok_or_else(|| {
            refuse(
                "no_title",
                format!("You do not have a title called {q}. /titles"),
            )
        })?;
        self.set_title(&c.x, Some(t), "command");
        self.reply(
            &c.x,
            &format!("You now wear {}.", title(t).map_or("", |d| d.1)),
        );
        Ok(Some(json!({"title": t})))
    }

    fn pt_doc<'a>(&self, st: &'a mut State) -> &'a mut Map<String, Value> {
        if st.playtime.is_none() {
            let doc = std::fs::read(&self.playtime_path)
                .ok()
                .and_then(|d| serde_json::from_slice::<Value>(&d).ok())
                .filter(Value::is_object);
            st.playtime = Some(doc.unwrap_or_else(|| json!({})));
        }
        let now = self.env.now();
        let m = st
            .playtime
            .get_or_insert_with(|| json!({}))
            .as_object_mut()
            .expect("object");
        m.entry("seconds").or_insert_with(|| json!({}));
        m.entry("since").or_insert_with(|| json!(utc(now)));
        m
    }

    /// `playtime_tick`
    pub fn playtime_tick(&self, players: &[String], now: f64) {
        if !self
            .cfg
            .get("playtime")
            .is_none_or(frontier_shell::config::truthy)
        {
            return;
        }
        let mut st = self.st();
        let last = st.playtime_t.replace(now);
        let Some(last) = last else {
            self.pt_doc(&mut st);
            return;
        };
        let dt = (now - last).clamp(0.0, 3.0 * f(&self.cfg, "tick_s", 1.0) + 2.0);
        let doc = self.pt_doc(&mut st);
        if let Some(sec) = doc.get_mut("seconds").and_then(Value::as_object_mut) {
            for p in players {
                let v = sec.get(p).and_then(Value::as_f64).unwrap_or(0.0);
                sec.insert(p.clone(), json!(round_to(v + dt, 1)));
            }
        }
        if now - st.playtime_saved >= f(&self.cfg, "playtime_save_s", 60.0) {
            st.playtime_saved = now;
            let doc = self.pt_doc(&mut st);
            doc.insert("_comment".into(), json!("CMD-1 (chat_cmd_x360.py): seconds each XUID had a notice link on this world, counted since `since`"));
            let v = Value::Object(doc.clone());
            drop(st);
            self.write_json(&self.playtime_path, &v);
        }
    }

    fn c_playtime(&self, c: &Call) -> Result<Option<Value>, Refuse> {
        if !self
            .cfg
            .get("playtime")
            .is_none_or(frontier_shell::config::truthy)
        {
            return Err(refuse("off", "Play time is not counted on this world."));
        }
        let who = if c.args.is_empty() {
            c.x.clone()
        } else {
            self.resolve(&c.raw)?
        };
        let (s, since) = {
            let mut st = self.st();
            let doc = self.pt_doc(&mut st);
            (
                doc["seconds"]
                    .get(&who)
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
                py_str(&doc["since"]).chars().take(10).collect::<String>(),
            )
        };
        let w = if who == c.x {
            "You".to_string()
        } else {
            self.name_of(&who)
        };
        self.reply(
            &c.x,
            &format!(
                "{w}: {:.1} h on this world (counted since {since}).",
                s / 3600.0
            ),
        );
        Ok(None)
    }

    async fn c_admin(&self, c: &Call, cmd: &str) -> Result<Option<Value>, Refuse> {
        let Some(a) = &self.admin else {
            return Err(refuse(
                "admin_off",
                "The admin tools are off on this world.",
            ));
        };
        let args: Vec<String> = if cmd == "chatsay" {
            vec![c.raw.clone()]
        } else {
            c.args.clone()
        };
        let serial = {
            let mut st = self.st();
            st.seq += 1;
            format!("chat:{}", st.seq)
        };
        let res = a
            .run_command(&json!({"serial": serial, "cmd": cmd, "args": args, "as": c.x}))
            .await;
        if !res.get("ok").is_some_and(frontier_shell::config::truthy) {
            let detail = res
                .get("detail")
                .filter(|d| frontier_shell::config::truthy(d))
                .map(|d| format!(" - {}", py_str(d).chars().take(120).collect::<String>()))
                .unwrap_or_default();
            return Err(refuse(
                &py_str(&res["error"]),
                format!("{cmd}: {}{detail}", py_str(&res["error"])),
            ));
        }
        let r = res.get("result").cloned().unwrap_or(json!({}));
        if let Some(job) = r.get("job").filter(|j| frontier_shell::config::truthy(j)) {
            let jid = py_str(job);
            let name = r.get("name").cloned().unwrap_or(Value::Null);
            self.st().jobs.insert(
                jid.clone(),
                (c.x.clone(), cmd.to_string(), self.env.now(), name.clone()),
            );
            let nm = name.as_str().unwrap_or("");
            self.reply(
                &c.x,
                &format!("{cmd} {nm}: started (job {jid}); you will be told when it ends."),
            );
        } else {
            let text = match cmd {
                "mute" => format!(
                    "Muted {} {}.",
                    py_str(&r["name"]),
                    if r["perm"].as_bool().unwrap_or(false) {
                        "until unmuted".to_string()
                    } else {
                        format!(
                            "for {} min",
                            crate::admin::py_g(r["minutes"].as_f64().unwrap_or(0.0))
                        )
                    }
                ),
                "unmute" => format!(
                    "Unmuted {}{}.",
                    py_str(&r["name"]),
                    if r["was_muted"].as_bool().unwrap_or(false) {
                        ""
                    } else {
                        " (was not muted)"
                    }
                ),
                "chatsay" => format!("Said to {} console(s).", py_str(&r["reached"])),
                "lead" => {
                    if r["ok"].as_bool().unwrap_or(false)
                        || r["already_leader"].as_bool().unwrap_or(false)
                    {
                        "You lead the fireteam now.".into()
                    } else {
                        format!("lead: {}", py_str(&r["why"]))
                    }
                }
                _ => format!("{cmd}: done."),
            };
            self.reply(&c.x, &text);
        }
        let keep: Map<String, Value> = r
            .as_object()
            .map(|m| {
                m.iter()
                    .filter(|(k, _)| {
                        ["job", "xuid", "minutes", "perm", "reached", "n"].contains(&k.as_str())
                    })
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Some(json!({"result": keep})))
    }

    /// `jobs_tick`: admin jobs started from the chat -> the outcome to the admin
    pub fn jobs_tick(&self) -> usize {
        let Some(a) = &self.admin else { return 0 };
        let now = self.env.now();
        let jobs: Vec<(String, (String, String, f64, Value))> = self
            .st()
            .jobs
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut n = 0;
        for (jid, (x, cmd, t, name)) in jobs {
            let job = a.job(&jid);
            if job.is_none() || now - t > 900.0 {
                self.st().jobs.remove(&jid);
                continue;
            }
            let job = job.unwrap_or(Value::Null);
            if job["state"] == "running" {
                continue;
            }
            self.st().jobs.remove(&jid);
            let nm = name.as_str().unwrap_or("");
            if job["state"] == "done" {
                self.reply(&x, &format!("{cmd} {nm}: done."));
            } else {
                let res = &job["result"];
                let detail = res
                    .get("detail")
                    .filter(|d| frontier_shell::config::truthy(d))
                    .map(|d| format!(" - {}", py_str(d).chars().take(120).collect::<String>()))
                    .unwrap_or_default();
                self.reply(
                    &x,
                    &format!("{cmd} {nm} failed: {}{detail}", py_str(&res["error"])),
                );
            }
            n += 1;
        }
        n
    }

    /// `on_command`: one cleaned line starting with "/" (chat_x360's command hook)
    pub fn on_command(
        self: Arc<Self>,
        x: String,
        ch: String,
        text: String,
        cid: i64,
    ) -> BoxFuture<()> {
        Box::pin(async move {
            let body = text.get(1..).unwrap_or("").to_string();
            let parts: Vec<String> = body.split_whitespace().map(String::from).collect();
            let mut name = parts.first().map(|p| p.to_lowercase()).unwrap_or_default();
            let args: Vec<String> = parts.iter().skip(1).cloned().collect();
            let raw = match parts.first() {
                Some(p) => body.trim_start()[p.len()..].trim().to_string(),
                None => String::new(),
            };
            let switch = match name.as_str() {
                "g" => Some("global"),
                "i" => Some("instance"),
                "f" => Some("fireteam"),
                _ => None,
            };
            if let Some(sw) = switch {
                self.chat.on_chat_send(
                    &x,
                    &json!({"event": "chat_send", "ch": sw, "text": raw, "cid": cid}),
                    false,
                );
                self.audit(&x, &name, &[], true, None, Some(&ch), None);
                return;
            }
            let cmd = lookup(&name);
            if let Some(c) = cmd {
                name = c.name.to_string();
            }
            if let Some(left) = self.chat.mute_left(&x) {
                if cmd.is_none_or(|c| !MUTED_OK.contains(&c.name)) {
                    self.chat.refuse_pub(
                        &x,
                        cid,
                        "muted",
                        &json!(text),
                        Some(&Chat::left_text(left)),
                        &ch,
                    );
                    self.audit(&x, &name, &args, false, Some("muted"), Some(&ch), None);
                    return;
                }
            }
            if !self.chat.take_token(&x) {
                self.chat
                    .refuse_pub(&x, cid, "rate", &json!(text), None, &ch);
                self.audit(&x, &name, &args, false, Some("rate"), Some(&ch), None);
                return;
            }
            let mut admin = false;
            if cmd.is_some_and(|c| c.tier == Tier::Admin) || self.is_admin(&x) {
                let (ok, why) = self.admin_ok(&x);
                admin = ok;
                if cmd.is_some_and(|c| c.tier == Tier::Admin) && !ok {
                    self.reply(&x, "No such command. /help");
                    self.audit(
                        &x,
                        &name,
                        &args,
                        false,
                        Some(why.as_deref().unwrap_or("not_admin")),
                        Some(&ch),
                        None,
                    );
                    return;
                }
            }
            let Some(cmd) = cmd else {
                self.reply(&x, "No such command. /help");
                self.audit(&x, &name, &args, false, Some("unknown"), Some(&ch), None);
                return;
            };
            let c = Call {
                x: x.clone(),
                ch: ch.clone(),
                args: args.clone(),
                raw: raw.clone(),
                admin,
            };
            let res: Result<Option<Value>, Refuse> = match cmd.name {
                "help" => self.c_help(&c),
                "who" => self.c_who(&c),
                "where" => self.c_where(&c).await,
                "roll" => self.c_roll(&c),
                "bug" => {
                    if c.raw.is_empty() {
                        Err(refuse("usage", "Usage: /bug <what happened>."))
                    } else {
                        let t: String = c.raw.chars().take(500).collect();
                        Ok(Some(json!({"id": self.report(&x, "bug", &t, None).await})))
                    }
                }
                "report" => {
                    if c.args.len() < 2 {
                        Err(refuse("usage", "Usage: /report <player> <what happened>."))
                    } else {
                        match self.resolve(&c.args[0]) {
                            Err(e) => Err(e),
                            Ok(target) => {
                                let t: String =
                                    c.raw[c.args[0].len()..].trim().chars().take(500).collect();
                                let id = self.report(&x, "report", &t, Some(&target)).await;
                                Ok(Some(json!({"id": id, "target": target})))
                            }
                        }
                    }
                }
                "titles" => {
                    self.c_titles(&c);
                    Ok(None)
                }
                "title" => self.c_title(&c),
                "playtime" => self.c_playtime(&c),
                "kc" => self.c_kc(&c),
                "reset-instance" => {
                    let target = if c.args.is_empty() {
                        Ok(None)
                    } else if !c.admin {
                        Err(refuse(
                            "not_admin",
                            "Usage: /reset-instance (no player name).",
                        ))
                    } else {
                        self.resolve(&c.raw).map(Some)
                    };
                    match target {
                        Err(e) => Err(e),
                        Ok(t) => self
                            .start_reset(&x, t.clone())
                            .await
                            .map(|_| Some(json!({"target": t}))),
                    }
                }
                "cancel" => self.cancel_reset(&x).map(|_| None),
                "give" => self.c_give(&c),
                "say" => self.c_admin(&c, "chatsay").await,
                other => self.c_admin(&c, other).await,
            };
            match res {
                Ok(out) => self.audit(&x, cmd.name, &args, true, None, Some(&ch), out),
                Err(r) => {
                    self.reply(&x, &r.text);
                    self.audit(&x, cmd.name, &args, false, Some(&r.code), Some(&ch), None);
                }
            }
        })
    }

    fn c_give(&self, c: &Call) -> Result<Option<Value>, Refuse> {
        if c.args.len() < 2 {
            return Err(refuse("usage", "Usage: /give <player> <item | index> [n]."));
        }
        let x = self.resolve(&c.args[0])?;
        let mut rest = c.args[1..].to_vec();
        let mut n = 1i64;
        if rest.len() >= 2
            && rest
                .last()
                .is_some_and(|l| !l.is_empty() && l.chars().all(|ch| ch.is_ascii_digit()))
        {
            n = rest.pop().and_then(|l| l.parse().ok()).unwrap_or(1);
        }
        let max = f(&self.cfg, "give_max", 10.0) as i64;
        if !(1..=max).contains(&n) {
            return Err(refuse("usage", format!("Give 1 to {max} at a time.")));
        }
        if !self
            .cfg
            .get("give")
            .is_none_or(frontier_shell::config::truthy)
        {
            return Err(refuse("off", "Gifts are off on this world."));
        }
        match self.facts.give_item(&x, &rest.join(" "), n, &c.x) {
            None => Err(refuse("off", "Gifts are off on this world.")),
            Some(Err(why)) => Err(refuse("no_item", why)),
            Some(Ok(g)) => {
                self.reply(
                    &c.x,
                    &format!(
                        "{} x{n} for {}: placed at their next world tick ({}).",
                        g.name,
                        self.name_of(&x),
                        g.gift
                    ),
                );
                Ok(Some(
                    json!({"gift": g.gift, "index": g.index, "n": n, "to": x}),
                ))
            }
        }
    }

    // ---- the tick ----------------------------------------------------------------------------------------------------------------------------
    /// `tick`: resets, admin jobs, sign-ins, the titles push for new links, the world-first record, play time
    pub fn tick(&self) -> Value {
        let resets = self.reset_tick().len();
        let jobs = self.jobs_tick();
        let players: Vec<String> = self
            .hub
            .players()
            .into_iter()
            .filter(|p| hex16(p).is_some())
            .collect();
        let now = self.env.now();
        let (mut signins, mut pushed) = (0, 0);
        if self.titles_on() {
            self.sync_crota(false);
            self.seed_titles();
            self.seed_alpha();
        }
        self.seed_kc();
        if self.titles_on() {
            for p in &players {
                if !self.st().seen.contains(p) {
                    self.on_sign_in(p);
                    signins += 1;
                }
                if self.hub.caps(p).iter().any(|c| c == CAP_TITLES) {
                    let mut ids = self.hub.link_ids(p);
                    ids.sort();
                    let changed = self.st().links.get(p) != Some(&ids);
                    if changed {
                        self.st().links.insert(p.clone(), ids);
                        pushed += self.push_titles(p);
                    }
                }
            }
        }
        {
            let mut st = self.st();
            st.links.retain(|p, _| players.contains(p));
            st.seen = players.iter().cloned().collect();
        }
        self.playtime_tick(&players, now);
        json!({"resets": resets, "jobs": jobs, "signins": signins, "pushed": pushed})
    }
}

/// `inst_tag` (chat_x360): "<key parts joined by />@<created, 3 decimals>"
fn inst_tag(inst: &crate::facts::InstanceView) -> String {
    let key: Vec<String> = inst
        .key
        .as_array()
        .map(|a| a.iter().map(py_str).collect())
        .unwrap_or_default();
    format!("{}@{:.3}", key.join("/"), inst.created)
}

/// Runs `fut` on the environment, or hands it back when the environment does not spawn (tests).
fn spawn_or_back(env: &dyn Env, fut: BoxFuture<()>) -> Result<(), BoxFuture<()>> {
    let slot = Arc::new(Mutex::new(Some(fut)));
    let s2 = slot.clone();
    let w: BoxFuture<()> = Box::pin(async move {
        let f = s2.lock().ok().and_then(|mut g| g.take());
        if let Some(f) = f {
            f.await;
        }
    });
    if env.spawn(w) {
        return Ok(());
    }
    match slot.lock().ok().and_then(|mut g| g.take()) {
        Some(f) => Err(f),
        None => Ok(()),
    }
}
