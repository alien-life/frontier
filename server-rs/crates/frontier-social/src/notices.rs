//! Reward notices on the notice hub, from the WorldServer's own grant records:
//! - crucible_notice_x360.py (EC10): a Crucible match end's grants (beats xdr_match_end / _bonus / _gear) -> ONE notice MATCH REWARDS after
//!   they settle (`settle_s`), e.g. "+8 CRUCIBLE MARKS / +120 REPUTATION / +105 GLIMMER / +1200 XP / LEGENDARY: EXODUS HELM".
//! - mission_notice_x360.py (X632, EVR-1): a strike / story mission's completion beat (an Earth script beat with "m4_complete") opens a reward
//!   window that the economy's completion income (beats "econ_income:*", within `recent_s` before or while open) joins -> STRIKE REWARDS /
//!   MISSION REWARDS; a public event's income row -> EVENT REWARDS; a boss table's drop sent to the vault or lost -> BOSS LOOT / LOOT LOST.
//!
//! The Python wrapped worldserver.Engine._loot_grant and read the grant's `loot_roll` line (granted / not_granted). In Rust the WorldServer
//! publishes each grant as the custom world event "loot_grant" ([`LootGrant::from_event`]; REQUEST X2b): the XUID, character, table,
//! trigger beat, the two lists as the loot_roll line has them, and the catalog facts (name, tier, instanced) of the item indices in them.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Map, Value};

use crate::admin::{num, py_str, LogFn};
use crate::hub::{Env, Hub};

const SEP: &str = " / ";
const MATCH_BEATS: [&str; 3] = ["xdr_match_end", "xdr_match_end_bonus", "xdr_match_end_gear"];
const INCOME_PREFIX: &str = "econ_income:";
pub const TOPIC: &str = "loot_grant";

/// One grant as the WorldServer reports it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LootGrant {
    pub xuid: String,
    pub character_id: Option<i64>,
    pub table: String,
    pub beat: String,
    pub granted: Vec<Value>,
    pub not_granted: Vec<Value>,
    /// item index -> {"name", "tier", "instanced"} (catalog.item)
    pub items: HashMap<i64, Value>,
}

impl LootGrant {
    pub fn from_json(v: &Value) -> Option<LootGrant> {
        Some(LootGrant {
            xuid: v.get("xuid")?.as_str()?.to_ascii_uppercase(),
            character_id: v.get("character_id").and_then(Value::as_i64),
            table: v.get("table").map(py_str).unwrap_or_default(),
            beat: v
                .get("beat")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            granted: v
                .get("granted")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            not_granted: v
                .get("not_granted")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            items: v
                .get("items")
                .and_then(Value::as_object)
                .map(|m| {
                    m.iter()
                        .filter_map(|(k, v)| Some((k.parse().ok()?, v.clone())))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
    pub fn from_event(ev: &frontier_instance::WorldEvent) -> Option<LootGrant> {
        match ev {
            frontier_instance::WorldEvent::Custom {
                topic,
                data: frontier_instance::Record::Other(o),
            } if topic == TOPIC => LootGrant::from_json(o.0.downcast_ref::<Value>()?),
            _ => None,
        }
    }
    fn item(&self, index: Option<i64>) -> Value {
        index
            .and_then(|i| self.items.get(&i).cloned())
            .unwrap_or_else(|| json!({}))
    }
}

/// One described reward.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Xp {
        progression: i64,
        amount: i64,
    },
    Stack {
        label: String,
        quantity: i64,
    },
    /// the line's text for the item; vaulted = it went to the vault / the Postmaster
    Item {
        text: String,
        vaulted: bool,
    },
}

fn int(v: Option<&Value>) -> i64 {
    v.and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_f64().map(|f| f as i64))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    })
    .unwrap_or(0)
}
fn truthy(v: Option<&Value>) -> bool {
    v.is_some_and(frontier_shell::config::truthy)
}

/// Which layer: the labels and the item text differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Crucible,
    Mission,
}

impl Kind {
    fn progression_label(&self, p: i64) -> String {
        match (self, p) {
            (_, 109) => "XP".into(),
            (Kind::Crucible, 120) => "REPUTATION".into(),
            (Kind::Mission, 119) => "VANGUARD REP".into(),
            (Kind::Mission, 120) => "CRUCIBLE REP".into(),
            _ => format!("PROGRESSION {p}"),
        }
    }
    fn currency_label(&self, i: i64) -> Option<&'static str> {
        match (self, i) {
            (_, 899) => Some("GLIMMER"),
            (Kind::Mission, 900) => Some("VANGUARD MARKS"),
            (_, 901) => Some("CRUCIBLE MARKS"),
            _ => None,
        }
    }
    fn order(&self) -> &'static [&'static str] {
        match self {
            Kind::Crucible => &["CRUCIBLE MARKS", "REPUTATION", "GLIMMER", "XP"],
            Kind::Mission => &[
                "VANGUARD MARKS",
                "CRUCIBLE MARKS",
                "GLIMMER",
                "VANGUARD REP",
                "CRUCIBLE REP",
                "XP",
            ],
        }
    }
}

/// `describe`: one `granted` entry -> an [`Entry`] or None
pub fn describe(kind: Kind, entry: &Value, g: &LootGrant) -> Option<Entry> {
    let what = entry.get("what").and_then(Value::as_str).unwrap_or("");
    if what == "xp" {
        let p = int(entry.get("progression"));
        return Some(Entry::Xp {
            progression: if p == 0 { 109 } else { p },
            amount: int(entry.get("amount")),
        });
    }
    if what != "currency" && what != "drop" {
        return None;
    }
    let index = entry
        .get("index")
        .filter(|v| !v.is_null())
        .map(|v| int(Some(v)));
    let info = g.item(index);
    let name = entry
        .get("name")
        .filter(|v| truthy(Some(v)))
        .or_else(|| info.get("name").filter(|v| truthy(Some(v))))
        .map(py_str);
    let item_n = || {
        format!(
            "ITEM {}",
            index.map_or("None".to_string(), |i| i.to_string())
        )
    };
    let stack = what == "currency"
        || info.get("instanced") == Some(&json!(false))
        || index.is_some_and(|i| kind.currency_label(i).is_some());
    if stack {
        let label = index
            .and_then(|i| kind.currency_label(i))
            .map(String::from)
            .unwrap_or_else(|| match &name {
                Some(n) => {
                    if kind == Kind::Mission {
                        n.trim().to_uppercase()
                    } else {
                        n.to_uppercase()
                    }
                }
                None => item_n(),
            });
        return Some(Entry::Stack {
            label,
            quantity: int(entry.get("quantity")),
        });
    }
    let tier = info
        .get("tier")
        .map(py_str)
        .filter(|t| t != "None")
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    match kind {
        Kind::Crucible => {
            let nm = name.map(|n| n.to_uppercase()).unwrap_or_else(item_n);
            Some(Entry::Item {
                text: if tier.is_empty() {
                    nm
                } else {
                    format!("{tier}: {nm}")
                },
                vaulted: false,
            })
        }
        Kind::Mission => {
            let nm = name.map(|n| short_name(&n)).unwrap_or_else(item_n);
            let text = if tier == "LEGENDARY" || tier == "EXOTIC" {
                format!("{tier}: {nm}")
            } else {
                nm
            };
            let ov = entry.get("overflow");
            let vaulted = truthy(ov);
            let where_ = if ov.map(py_str).unwrap_or_default().starts_with("postmaster") {
                " (POSTMASTER)"
            } else {
                " (VAULT)"
            };
            Some(Entry::Item {
                text: if vaulted {
                    format!("{text}{where_}")
                } else {
                    text
                },
                vaulted,
            })
        }
    }
}

/// `short_name`: upper case, without the engram rows' ", second set"
pub fn short_name(name: &str) -> String {
    let mut s = name.to_string();
    loop {
        let low = s.to_lowercase();
        let Some(i) = low.find("second set") else {
            break;
        };
        let mut start = i;
        let b = s.as_bytes();
        while start > 0 && (b[start - 1] as char).is_whitespace() {
            start -= 1;
        }
        if start > 0 && b[start - 1] == b',' {
            start -= 1;
        }
        s = format!("{}{}", &s[..start], &s[i + "second set".len()..]);
    }
    let s = s.replace("()", "");
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

/// `describe_lost`: one `not_granted` drop -> the catalog name, "<TIER> ENGRAM" or "AN ITEM"
pub fn describe_lost(refused: &Value, g: &LootGrant) -> Option<String> {
    if refused.get("what").and_then(Value::as_str) != Some("drop") {
        return None;
    }
    let entry = refused.get("entry").cloned().unwrap_or(json!({}));
    let index = entry
        .get("index")
        .filter(|v| !v.is_null())
        .map(|v| int(Some(v)));
    let name = g
        .item(index)
        .get("name")
        .map(py_str)
        .filter(|n| n != "None")
        .unwrap_or_default()
        .trim()
        .to_string();
    if !name.is_empty() {
        return Some(short_name(&name));
    }
    Some(match entry.get("engram").filter(|v| truthy(Some(v))) {
        Some(e) => format!("{} ENGRAM", py_str(e).to_uppercase()),
        None => "AN ITEM".into(),
    })
}

/// `fit`: the parts joined by " / ", cut to max_chars with a "+N MORE" piece
pub fn fit(parts: &[String], max_chars: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        let rest = parts.len() - i - 1;
        let tail = if rest > 0 {
            SEP.len() + format!("+{rest} MORE").chars().count()
        } else {
            0
        };
        let mut probe = out.clone();
        probe.push(p.clone());
        if probe.join(SEP).chars().count() + tail > max_chars && !out.is_empty() {
            break;
        }
        out.push(p.clone());
    }
    let rest = parts.len() - out.len();
    if rest > 0 {
        out.push(format!("+{rest} MORE"));
    }
    out.join(SEP)
}

/// `line_of`: the items (then, for missions, the lost drops), then the stacks and experience summed
pub fn line_of(kind: Kind, entries: &[Entry], lost: &[String], max_chars: usize) -> String {
    let mut rep: Vec<(String, i64)> = Vec::new();
    let mut stacks: Vec<(String, i64)> = Vec::new();
    let mut items = Vec::new();
    let add = |v: &mut Vec<(String, i64)>, k: &str, n: i64| match v.iter_mut().find(|(l, _)| l == k)
    {
        Some(e) => e.1 += n,
        None => v.push((k.to_string(), n)),
    };
    for e in entries {
        match e {
            Entry::Xp {
                progression,
                amount,
            } => add(&mut rep, &kind.progression_label(*progression), *amount),
            Entry::Stack { label, quantity } => add(&mut stacks, label, *quantity),
            Entry::Item { text, .. } => items.push(text.clone()),
        }
    }
    let mut tail = Vec::new();
    for label in kind.order() {
        if let Some(i) = stacks.iter().position(|(l, _)| l == label) {
            let (_, v) = stacks.remove(i);
            if v != 0 {
                tail.push(format!("+{v} {label}"));
            } else {
                stacks.insert(i, (label.to_string(), 0));
            }
        }
        if let Some(i) = rep.iter().position(|(l, _)| l == label) {
            let (_, v) = rep.remove(i);
            if v != 0 {
                tail.push(format!("+{v} {label}"));
            } else {
                rep.insert(i, (label.to_string(), 0));
            }
        }
    }
    tail.extend(
        stacks
            .iter()
            .filter(|(_, v)| *v != 0)
            .map(|(k, v)| format!("+{v} {k}")),
    );
    tail.extend(
        rep.iter()
            .filter(|(_, v)| *v != 0)
            .map(|(k, v)| format!("+{v} {k}")),
    );
    let mut parts = items;
    parts.extend(lost.iter().map(|n| format!("LOST, NO ROOM: {n}")));
    parts.extend(tail);
    if parts.is_empty() {
        "NOTHING WAS GRANTED".into()
    } else {
        fit(&parts, max_chars)
    }
}

/// A mission beat (`script_beats`): end = it records a completion (m4_complete), kind strike / mission / event, the mission name.
#[derive(Debug, Clone, PartialEq)]
pub struct BeatInfo {
    pub end: bool,
    pub kind: String,
    pub name: Option<String>,
    pub scenario: Option<String>,
}

/// `script_beats`: every beat of server/scenarios_earth/*/script.json that rolls a table or records a completion
pub fn script_beats(root: &Path) -> BTreeMap<String, BeatInfo> {
    let mut out = BTreeMap::new();
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    dirs.sort();
    for d in dirs {
        let Ok(data) = std::fs::read(d.join("script.json")) else {
            continue;
        };
        let Ok(doc) = serde_json::from_slice::<Value>(&data) else {
            continue;
        };
        let scen = d
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let beats = doc
            .get("beats")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let name = beats.iter().find_map(|b| {
            b.get("m4_complete")
                .filter(|m| m.is_object())
                .and_then(|m| m.get("name"))
                .map(py_str)
        });
        let kind = if scen.starts_with("cosmo_portal_") {
            "strike"
        } else {
            "mission"
        };
        for b in &beats {
            if truthy(b.get("loot")) || truthy(b.get("m4_complete")) {
                if let Some(n) = b.get("name").and_then(Value::as_str) {
                    out.insert(
                        n.to_string(),
                        BeatInfo {
                            end: truthy(b.get("m4_complete")),
                            kind: kind.into(),
                            name: name.clone(),
                            scenario: Some(scen.clone()),
                        },
                    );
                }
            }
        }
    }
    out
}

/// income held before a window opens: (t, entries, lost, table)
type Held = (f64, Vec<Entry>, Vec<String>, String);

struct Pending {
    entries: Vec<Entry>,
    lost: Vec<String>,
    tables: Vec<String>,
    char: Option<i64>,
    info: Option<BeatInfo>,
    gen: u64,
}

/// One of the two notice layers.
pub struct RewardNotices {
    pub kind: Kind,
    pub cfg: Map<String, Value>,
    pub beats: BTreeMap<String, BeatInfo>,
    hub: Arc<dyn Hub>,
    env: Arc<dyn Env>,
    log: LogFn,
    pending: Mutex<HashMap<String, Pending>>,
    /// income held before a window: player -> [(t, entries, lost, table)]
    recent: Mutex<HashMap<String, Vec<Held>>>,
    gen: Mutex<u64>,
}

/// `config_of`: None when off (xdr_crucible_notice / xdr_mission_notice {"on": false}); the notice hub must run too (the caller checks).
pub fn config(kind: Kind, bap: &Map<String, Value>) -> Option<Map<String, Value>> {
    let (key, defaults) = match kind {
        Kind::Crucible => (
            "xdr_crucible_notice",
            json!({"settle_s": 1.0, "ttl_s": 10.0, "max_chars": 100}),
        ),
        Kind::Mission => (
            "xdr_mission_notice",
            json!({"settle_s": 1.5, "ttl_s": 12.0, "lost_ttl_s": 8.0, "recent_s": 5.0, "max_chars": 100, "event_rows": ["d3.public_event_"]}),
        ),
    };
    let mut cfg = defaults.as_object().cloned().unwrap_or_default();
    if let Some(raw) = bap.get(key).and_then(Value::as_object) {
        if raw
            .get("on")
            .is_some_and(|v| !frontier_shell::config::truthy(v))
        {
            return None;
        }
        cfg.extend(
            raw.iter()
                .filter(|(k, _)| k.as_str() != "on")
                .map(|(k, v)| (k.clone(), v.clone())),
        );
    }
    Some(cfg)
}

impl RewardNotices {
    pub fn new(
        kind: Kind,
        cfg: Map<String, Value>,
        beats: BTreeMap<String, BeatInfo>,
        hub: Arc<dyn Hub>,
        env: Arc<dyn Env>,
        log: LogFn,
    ) -> Arc<RewardNotices> {
        Arc::new(RewardNotices {
            kind,
            cfg,
            beats,
            hub,
            env,
            log,
            pending: Mutex::new(HashMap::new()),
            recent: Mutex::new(HashMap::new()),
            gen: Mutex::new(0),
        })
    }
    fn feature(&self) -> &'static str {
        match self.kind {
            Kind::Crucible => "crucible_notice",
            Kind::Mission => "mission_notice",
        }
    }
    fn line(&self, what: &str, f: Vec<(&str, Value)>) {
        let mut v: Vec<(String, Value)> = vec![("what".into(), json!(what))];
        v.extend(f.into_iter().map(|(k, v)| (k.to_string(), v)));
        (self.log)(self.feature(), v);
    }
    fn f(&self, k: &str, d: f64) -> f64 {
        self.cfg.get(k).and_then(num).unwrap_or(d)
    }
    fn max_chars(&self) -> usize {
        let m = self.f("max_chars", 100.0) as usize;
        if m == 0 {
            100
        } else {
            m
        }
    }

    /// `event_row`: the income beat of a public event's row
    pub fn event_row(&self, beat: &str) -> bool {
        let Some(rest) = beat.strip_prefix(INCOME_PREFIX) else {
            return false;
        };
        self.cfg
            .get("event_rows")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|p| rest.starts_with(&py_str(p))))
    }

    /// Does this layer read a grant of this beat (the wrapper's test)?
    pub fn wants(&self, beat: &str) -> bool {
        match self.kind {
            Kind::Crucible => MATCH_BEATS.contains(&beat),
            Kind::Mission => {
                !beat.is_empty()
                    && (beat.starts_with(INCOME_PREFIX) || self.beats.contains_key(beat))
            }
        }
    }

    /// `_collect` (one grant): held, joined to the player's window (the settle timer re-armed), or a BOSS LOOT / LOOT LOST notice.
    pub fn collect(self: &Arc<Self>, g: &LootGrant) {
        if !self.wants(&g.beat) || g.xuid.is_empty() {
            return;
        }
        let entries: Vec<Entry> = g
            .granted
            .iter()
            .filter_map(|e| describe(self.kind, e, g))
            .collect();
        let lost: Vec<String> = if self.kind == Kind::Mission {
            g.not_granted
                .iter()
                .filter_map(|r| describe_lost(r, g))
                .collect()
        } else {
            Vec::new()
        };
        let player = g.xuid.clone();
        let now = self.env.now();
        if self.kind == Kind::Crucible {
            {
                let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                let e = p.entry(player.clone()).or_insert(Pending {
                    entries: vec![],
                    lost: vec![],
                    tables: vec![],
                    char: None,
                    info: None,
                    gen: 0,
                });
                e.entries.extend(entries.clone());
                e.char = g.character_id;
                e.tables.push(g.table.clone());
            }
            self.line(
                "grant",
                vec![
                    ("table", json!(g.table)),
                    ("beat", json!(g.beat)),
                    ("character_id", json!(g.character_id)),
                    ("entries", json!(entries.len())),
                    ("player", json!(player)),
                ],
            );
            self.arm(&player);
            return;
        }
        let info = if self.event_row(&g.beat) {
            Some(BeatInfo {
                end: true,
                kind: "event".into(),
                name: None,
                scenario: None,
            })
        } else {
            self.beats.get(&g.beat).cloned()
        };
        let keep = self.f("recent_s", 5.0);
        if g.beat.starts_with(INCOME_PREFIX) && info.is_none() {
            {
                let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                match p.get_mut(&player) {
                    None => {
                        drop(p);
                        let mut r = self.recent.lock().unwrap_or_else(|e| e.into_inner());
                        let list = r.entry(player.clone()).or_default();
                        list.retain(|x| now - x.0 <= keep);
                        list.push((now, entries.clone(), lost.clone(), g.table.clone()));
                        drop(r);
                        self.line(
                            "income_held",
                            vec![
                                ("player", json!(player)),
                                ("table", json!(g.table)),
                                ("entries", json!(entries.len())),
                            ],
                        );
                        return;
                    }
                    Some(e) => {
                        e.entries.extend(entries.clone());
                        e.lost.extend(lost.clone());
                        e.tables.push(g.table.clone());
                    }
                }
            }
            self.line(
                "income_joined",
                vec![
                    ("player", json!(player)),
                    ("table", json!(g.table)),
                    ("entries", json!(entries.len())),
                ],
            );
            self.arm(&player);
            return;
        }
        if let Some(info) = info.clone().filter(|i| i.end) {
            {
                let held = self
                    .recent
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&player)
                    .unwrap_or_default();
                let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                let e = p.entry(player.clone()).or_insert(Pending {
                    entries: vec![],
                    lost: vec![],
                    tables: vec![],
                    char: None,
                    info: Some(info.clone()),
                    gen: 0,
                });
                for (t, en, lo, tab) in held {
                    if now - t <= keep {
                        e.entries.extend(en);
                        e.lost.extend(lo);
                        e.tables.push(tab);
                    }
                }
                e.entries.extend(entries.clone());
                e.lost.extend(lost.clone());
                e.tables.push(g.table.clone());
                e.char = g.character_id;
                e.info = Some(info.clone());
            }
            self.line(
                "grant",
                vec![
                    ("table", json!(g.table)),
                    ("beat", json!(g.beat)),
                    ("character_id", json!(g.character_id)),
                    ("entries", json!(entries.len())),
                    ("lost", json!(lost)),
                    ("player", json!(player)),
                    ("kind", json!(info.kind)),
                ],
            );
            self.arm(&player);
            return;
        }
        let vaulted: Vec<String> = entries
            .iter()
            .filter_map(|e| match e {
                Entry::Item {
                    text,
                    vaulted: true,
                } => Some(text.clone()),
                _ => None,
            })
            .collect();
        if info.is_some() && (!lost.is_empty() || !vaulted.is_empty()) {
            let mut parts = vaulted.clone();
            parts.extend(lost.iter().map(|n| format!("LOST, NO ROOM: {n}")));
            let sub = fit(&parts, self.max_chars());
            let title = if !lost.is_empty() && vaulted.is_empty() {
                "LOOT LOST"
            } else {
                "BOSS LOOT"
            };
            let ttl = self.f("lost_ttl_s", 8.0);
            let reached = self.hub.show(&player, "loot_lost", title, &sub, ttl);
            self.line(
                "lost",
                vec![
                    ("player", json!(player)),
                    ("character_id", json!(g.character_id)),
                    ("table", json!(g.table)),
                    ("beat", json!(g.beat)),
                    ("title", json!(title)),
                    ("sub", json!(sub)),
                    ("ttl_s", json!(ttl)),
                    ("reached", json!(reached)),
                ],
            );
        }
    }

    /// `_arm`: (re)starts the player's settle timer; settle 0 flushes at once
    pub fn arm(self: &Arc<Self>, player: &str) {
        let settle = match self.kind {
            Kind::Crucible => self.f("settle_s", 1.0),
            Kind::Mission => self.f("settle_s", 1.5),
        };
        if settle <= 0.0 {
            self.flush(player);
            return;
        }
        let gen = {
            let mut g = self.gen.lock().unwrap_or_else(|e| e.into_inner());
            *g += 1;
            *g
        };
        {
            let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            match p.get_mut(player) {
                Some(e) => e.gen = gen,
                None => return,
            }
        }
        let me = self.clone();
        let pl = player.to_string();
        self.env.spawn(Box::pin(async move {
            me.env.sleep(settle).await;
            let due = me
                .pending
                .lock()
                .map(|p| p.get(&pl).is_some_and(|e| e.gen == gen))
                .unwrap_or(false);
            if due {
                me.flush(&pl);
            }
        }));
    }

    /// `_flush`: the player's reward notice -> connections reached
    pub fn flush(&self, player: &str) -> usize {
        let Some(p) = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(player)
        else {
            return 0;
        };
        let title = match self.kind {
            Kind::Crucible => "MATCH REWARDS",
            Kind::Mission => match p.info.as_ref().map(|i| i.kind.as_str()) {
                Some("strike") => "STRIKE REWARDS",
                Some("event") => "EVENT REWARDS",
                _ => "MISSION REWARDS",
            },
        };
        let sub = line_of(self.kind, &p.entries, &p.lost, self.max_chars());
        let ttl = match self.kind {
            Kind::Crucible => self.f("ttl_s", 10.0),
            Kind::Mission => self.f("ttl_s", 12.0),
        };
        let nid = match self.kind {
            Kind::Crucible => "crucible_rewards",
            Kind::Mission => "mission_rewards",
        };
        let reached = self.hub.show(player, nid, title, &sub, ttl);
        let mut f = vec![
            ("player", json!(player)),
            ("character_id", json!(p.char)),
            ("title", json!(title)),
            ("sub", json!(sub)),
            ("ttl_s", json!(ttl)),
            ("reached", json!(reached)),
            ("tables", json!(p.tables)),
        ];
        if self.kind == Kind::Mission {
            f.push(("mission", json!(p.info.and_then(|i| i.name))));
        }
        self.line("show", f);
        reached
    }
}

/// KBM D2 (PLAN_KBM 3.5): the Crucible shows who plays with mouse and keyboard. Whenever the member set or a member's input mode of a
/// Crucible instance (an activity of pvp_rows) changes, each member gets one line "CRUCIBLE: Name [KB] / Name [PAD] ..." - a private
/// server chat line on a console with the chat cap, else a notice (id "crucible_inputs"). Mixed input is allowed: nothing is enforced.
/// Event-driven: MemberJoined / MemberLeft / input_mode mark the world dirty; the next round (2 s) compares each match's signature.
pub struct CrucibleInputs {
    facts: Arc<dyn crate::facts::SocialFacts>,
    hub: Arc<dyn Hub>,
    modes: crate::input_mode::InputModes,
    chat: Option<Arc<crate::chat::Chat>>,
    log: LogFn,
    dirty: std::sync::atomic::AtomicBool,
    last: Mutex<HashMap<u64, String>>,
}

impl CrucibleInputs {
    pub fn new(
        facts: Arc<dyn crate::facts::SocialFacts>,
        hub: Arc<dyn Hub>,
        modes: crate::input_mode::InputModes,
        chat: Option<Arc<crate::chat::Chat>>,
        log: LogFn,
    ) -> Arc<CrucibleInputs> {
        Arc::new(CrucibleInputs {
            facts,
            hub,
            modes,
            chat,
            log,
            dirty: true.into(),
            last: Mutex::new(HashMap::new()),
        })
    }
    pub fn mark(&self) {
        self.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    /// One round: -> lines sent
    pub fn tick(&self) -> usize {
        if !self.dirty.swap(false, std::sync::atomic::Ordering::Relaxed) {
            return 0;
        }
        let pvp = self.facts.pvp_rows();
        let mut seen = Vec::new();
        let mut n = 0;
        for inst in self.facts.instances() {
            if !inst.activity_index.is_some_and(|i| pvp.contains(&i)) {
                continue;
            }
            seen.push(inst.id);
            let mut xs: Vec<String> = inst.members.iter().filter_map(|m| m.xuid.clone()).collect();
            xs.sort();
            xs.dedup();
            // chat_x360 name_of also without the chat layer (L1 10:53Z: the XUID was shown)
            let name = |x: &str| match &self.chat {
                Some(c) => c.name_of(x),
                None => crate::chat::display_name(&*self.facts, x),
            };
            let mut parts: Vec<(String, String)> = xs
                .iter()
                .map(|x| {
                    (
                        name(x),
                        format!("{} [{}]", name(x), self.modes.mode(x).tag()),
                    )
                })
                .collect();
            parts.sort();
            let sig = parts
                .iter()
                .map(|p| p.1.clone())
                .collect::<Vec<_>>()
                .join(SEP);
            if self
                .last
                .lock()
                .map(|l| l.get(&inst.id) == Some(&sig))
                .unwrap_or(true)
                || xs.is_empty()
            {
                continue;
            }
            if let Ok(mut l) = self.last.lock() {
                l.insert(inst.id, sig.clone());
            }
            let text = format!(
                "CRUCIBLE: {}",
                fit(&parts.into_iter().map(|p| p.1).collect::<Vec<_>>(), 180)
            );
            for x in &xs {
                let has_chat = self.hub.caps(x).iter().any(|c| c == crate::chat::CAP_CHAT);
                match (&self.chat, has_chat) {
                    (Some(c), true) => {
                        c.send_line_to(
                            std::slice::from_ref(x),
                            "server",
                            "",
                            "",
                            &text,
                            None,
                            false,
                        );
                    }
                    _ => {
                        self.hub.show(
                            x,
                            "crucible_inputs",
                            "CRUCIBLE",
                            &text["CRUCIBLE: ".len()..],
                            6.0,
                        );
                    }
                }
                n += 1;
            }
            (self.log)(
                "crucible_notice",
                vec![
                    ("what".into(), json!("inputs")),
                    ("host_id".into(), json!(format!("0x{:016X}", inst.host_id))),
                    ("line".into(), json!(text)),
                    ("members".into(), json!(xs.len())),
                ],
            );
        }
        if let Ok(mut l) = self.last.lock() {
            l.retain(|k, _| seen.contains(k));
        }
        n
    }
}
