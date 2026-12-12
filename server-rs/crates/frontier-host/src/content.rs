//! Scenario content: which scenario a launch gets (`sre_server/scenarios.py` scan / choose / overlay / variants), what the client
//! is told about it (`activityhost.scenario_for` / `scenario_from_file`), and the scenario's sensor dumps (`sensors_for`: the slot
//! lists of `tools/sensor_dump.py`). Read from disk ONCE: the scenario directories at start ([`Content::load`]), a scenario's dumps
//! the first time an instance of it is made ([`Content::dumps`]); every result is an immutable `Arc`.
//!
//! The scenario roots are the rule's `ah_scenarios_dir` plus XeniaDestiny's extra roots (handlers/m4_earth_x360.py `_install_scenarios`:
//! `xdr_earth_scenarios_dir`, `xdr_earth_scenarios_extra`): a directory of an extra root is added when no earlier root has one of that
//! name, and replaces the rule root's of that name when its scenario.json says `replaces_rule_root`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use frontier_ah::bodies::SlotRef;
use frontier_ah::sensor::SlotInfo;
use frontier_codec::Handle;
use frontier_instance::ScenarioInfo;
use serde_json::{Map, Value as J};

/// activityhost.BUILTIN_SCENARIO (F240): the first mission's table, what an unknown launch is told.
pub const BUILTIN_NAME: &str = "act_cosmo_m0_highway";
pub const BUILTIN_BUBBLES: usize = 22;
/// The Lifetime sensor's slot type (ah_ref LIFETIME_TYPE).
pub const LIFETIME_TYPE: i8 = 16;
/// cosmo_objects_x360 DEFAULT_PATROL, relative to the checkout root (destiny_re's parent).
pub const PATROL_BUBBLES_DEFAULT: &str = "XeniaDestiny/server/scenarios_roam/patrol_bubbles";

/// m4_earth_x360 `default_root()` / its variants file, relative to the destiny_re content root (Y5: no layer names them).
pub const EARTH_ROOT_DEFAULT: &str = "../XeniaDestiny/server/scenarios_earth";
pub const EARTH_VARIANTS_DEFAULT: &str =
    "../XeniaDestiny/server/scenarios_earth/variants_earth.json";

/// `xdr_earth_overlay` (a feature or a list) names `feature` (bap_x360 `_earth_overlay` -> m4_earth_x360.install).
fn earth_listed(settings: &Map<String, J>, feature: &str) -> bool {
    match settings.get("xdr_earth_overlay") {
        Some(J::String(s)) => s == feature,
        Some(J::Array(a)) => a.iter().any(|f| f.as_str() == Some(feature)),
        _ => false,
    }
}

/// venus_launch_x360 `standins()`: {row: {scenario, fallback: true, why}} for `xdr_venus.standins` (default 41 150 151 201 202) on
/// `xdr_venus.scenario` (default venus_patrols_1), `xdr_venus.variants` over them; nothing while Venus is off (REL1-E).
fn venus_standins(settings: &Map<String, J>) -> Map<String, J> {
    let cfg = settings
        .get("xdr_venus")
        .and_then(J::as_object)
        .cloned()
        .unwrap_or_default();
    let mut out = Map::new();
    if frontier_features::json::truthy(cfg.get("off")) {
        return out;
    }
    let rows: Vec<i64> = match cfg.get("standins") {
        Some(J::Array(a)) => a.iter().filter_map(int_of).collect(),
        Some(J::Null) | None => vec![41, 150, 151, 201, 202],
        Some(_) => Vec::new(),
    };
    let scenario = cfg
        .get("scenario")
        .and_then(J::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("venus_patrols_1");
    for r in rows {
        let why = format!(
            "P5: row {r} is exposed by the venus layer's flags and no directory serves it: Patrol Venus stands in"
        );
        out.insert(
            r.to_string(),
            serde_json::json!({"scenario": scenario, "fallback": true, "why": why}),
        );
    }
    if let Some(v) = cfg.get("variants").and_then(J::as_object) {
        for (k, e) in v {
            if e.is_object() {
                out.insert(k.clone(), e.clone());
            }
        }
    }
    out
}

fn read_json(path: &Path) -> Result<J, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// A u32 setting: a number, "0x1A2B3C4D", or the bare 8 hex digits the dump tools print (activityhost._u32).
pub fn u32_of(v: &J) -> Option<u32> {
    match v {
        J::Number(n) => n
            .as_i64()
            .map(|x| x as u32)
            .or_else(|| n.as_u64().map(|x| x as u32)),
        J::String(s) => {
            let t = s.trim();
            match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                Some(h) => u32::from_str_radix(h, 16).ok(),
                None => u32::from_str_radix(t, 16).ok(),
            }
        }
        J::Bool(b) => Some(*b as u32),
        _ => None,
    }
}

/// An integer setting (a number or "0x.." / decimal text; activityhost._number).
pub fn int_of(v: &J) -> Option<i64> {
    match v {
        J::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        J::String(s) => {
            let t = s.trim();
            match t.strip_prefix("0x") {
                Some(h) => i64::from_str_radix(h, 16).ok(),
                None => t.parse().ok(),
            }
        }
        J::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// One scenario directory (scenarios.scan).
#[derive(Debug, Clone)]
pub struct Scenario {
    pub dir: PathBuf,
    pub dir_name: String,
    pub name: String,
    pub activities: Vec<i32>,
    /// what scenario.json lists itself (`_meta_activities`)
    pub meta_activities: Vec<i32>,
    pub meta: Map<String, J>,
    pub transition: Option<PathBuf>,
    pub problems: Vec<String>,
}

/// The transition dump's checksum.host_activity_index (scenarios.dump_activity).
fn dump_activity(doc: &J) -> Option<i32> {
    for holder in [doc.get("transition"), Some(doc)].into_iter().flatten() {
        if let Some(v) = holder
            .get("checksum")
            .and_then(|c| c.get("host_activity_index"))
            .and_then(J::as_i64)
        {
            if v >= 0 {
                return Some(v as i32);
            }
        }
    }
    None
}

fn dump_name(doc: &J) -> Option<String> {
    for holder in [doc.get("transition"), Some(doc)].into_iter().flatten() {
        match holder.get("preloaded") {
            Some(J::String(s)) if !s.is_empty() => return Some(s.clone()),
            Some(J::Object(o)) => {
                if let Some(n) = o.get("name").and_then(J::as_str) {
                    return Some(n.to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn ints(v: Option<&J>) -> Vec<i32> {
    match v {
        Some(J::Array(a)) => a.iter().filter_map(int_of).map(|x| x as i32).collect(),
        Some(x) => int_of(x).map(|x| vec![x as i32]).unwrap_or_default(),
        None => Vec::new(),
    }
}

fn scan_root(root: &Path) -> Vec<Scenario> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    let mut out = Vec::new();
    for name in names {
        let dir = root.join(&name);
        let mut problems = Vec::new();
        let meta_path = dir.join("scenario.json");
        let meta = if meta_path.exists() {
            match read_json(&meta_path) {
                Ok(J::Object(m)) => m,
                Ok(_) => {
                    problems.push("scenario.json: expected an object".into());
                    Map::new()
                }
                Err(e) => {
                    problems.push(format!("scenario.json: {e}"));
                    Map::new()
                }
            }
        } else {
            Map::new()
        };
        let tpath = dir.join("transition.json");
        let trans = if tpath.exists() {
            match read_json(&tpath) {
                Ok(j) => Some(j),
                Err(e) => {
                    problems.push(format!("transition.json: {e}"));
                    None
                }
            }
        } else {
            None
        };
        let meta_activities = {
            let v = meta
                .get("activities")
                .or_else(|| meta.get("activity_index"));
            ints(v)
        };
        let mut activities: Vec<i32> = meta_activities.clone();
        if let Some(n) = name.strip_prefix('a').and_then(|n| n.parse::<i32>().ok()) {
            activities.push(n);
        }
        if let Some(t) = trans.as_ref().and_then(dump_activity) {
            activities.push(t);
        }
        activities.sort();
        activities.dedup();
        let scenario_name = meta
            .get("name")
            .and_then(J::as_str)
            .map(str::to_string)
            .or_else(|| trans.as_ref().and_then(dump_name))
            .unwrap_or_else(|| name.clone());
        out.push(Scenario {
            dir,
            dir_name: name,
            name: scenario_name,
            activities,
            meta_activities,
            meta,
            transition: tpath.exists().then_some(tpath),
            problems,
        });
    }
    out
}

/// How a launch got its scenario (scenarios.choose "how").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    Off,
    Directory,
    Rule,
    Unknown,
}

impl How {
    pub fn name(self) -> &'static str {
        match self {
            How::Off => "off",
            How::Directory => "directory",
            How::Rule => "rule",
            How::Unknown => "unknown",
        }
    }
}

/// scenarios.choose's answer.
#[derive(Debug, Clone)]
pub struct Choice {
    pub how: How,
    pub scenario: Option<Arc<Scenario>>,
    pub dir: Option<PathBuf>,
    /// the settings that replace the rule's for this launch (Python key names)
    pub settings: Map<String, J>,
    pub variant: Option<Map<String, J>>,
    pub fallback: bool,
    pub others: Vec<String>,
    pub hint: Option<String>,
}

/// scenarios.META_SETTINGS
const META_SETTINGS: [(&str, &str); 9] = [
    ("start_bubble", "ah_start_bubble"),
    ("time_of_day", "ah_time_of_day"),
    ("activity_checksum", "ah_activity_checksum"),
    ("family_checksum", "ah_family_checksum"),
    ("bubble_states", "ah_bubble_states"),
    ("server_time", "ah_server_time"),
    ("spawn_delay", "ah_spawn_delay"),
    ("arm_triggers", "ah_arm_triggers"),
    ("start_zone", "ah_start_zone"),
];

/// scenarios.overlay: the settings a scenario directory gives a launch.
fn overlay(s: &Scenario) -> Map<String, J> {
    let mut out = Map::new();
    out.insert(
        "ah_scenario_file".into(),
        s.transition
            .as_ref()
            .map_or(J::Null, |p| J::String(p.display().to_string())),
    );
    out.insert(
        "ah_sensors_file".into(),
        J::String(s.dir.join("sensors_b{bubble}.json").display().to_string()),
    );
    out.insert("ah_scenario".into(), J::Null);
    out.insert("ah_bubble_states".into(), J::Null);
    out.insert("ah_bubble_count".into(), J::Null);
    for (k, setting) in META_SETTINGS {
        if let Some(v) = s.meta.get(k) {
            out.insert(setting.into(), v.clone());
        }
    }
    for (k, setting) in [
        ("script", "ah_script_file"),
        ("rows", "ah_rows_file"),
        ("transfer", "ah_transfer_file"),
    ] {
        if let Some(v) = s.meta.get(k).and_then(J::as_str).filter(|v| !v.is_empty()) {
            let p = Path::new(v);
            let p = if p.is_absolute() {
                p.to_path_buf()
            } else {
                s.dir.join(p)
            };
            out.insert(setting.into(), J::String(p.display().to_string()));
        } else if s.dir.join(format!("{k}.json")).exists() {
            out.insert(
                setting.into(),
                J::String(s.dir.join(format!("{k}.json")).display().to_string()),
            );
        }
    }
    if let Some(J::Object(m)) = s.meta.get("settings") {
        for (k, v) in m {
            if k.starts_with("ah_") {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    if let Some(n) = s.meta.get("name").and_then(J::as_str) {
        out.insert("ah_scenario".into(), J::String(n.into()));
    } else if s.transition.is_none() && !is_a_index(&s.dir_name) {
        out.insert("ah_scenario".into(), J::String(s.dir_name.clone()));
    }
    out
}

fn is_a_index(name: &str) -> bool {
    name.strip_prefix('a')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// scenarios.apply_variant
fn apply_variant(settings: &mut Map<String, J>, var: &Map<String, J>) {
    for (k, setting) in META_SETTINGS {
        if let Some(v) = var.get(k) {
            settings.insert(setting.into(), v.clone());
        }
    }
    if let Some(J::Object(m)) = var.get("settings") {
        for (k, v) in m {
            if k.starts_with("ah_") {
                settings.insert(k.clone(), v.clone());
            }
        }
    }
}

/// A sensor dump's slot list (tools/sensor_dump.py "slots").
#[derive(Debug, Clone, Default)]
pub struct Dump {
    pub path: PathBuf,
    pub slots: Vec<SlotInfo>,
    /// the Lifetime sensor (type 16) of this dump (`_lifetime`)
    pub lifetime: Option<SlotInfo>,
}

fn handle_of(v: Option<&J>) -> Option<Handle> {
    v.and_then(u32_of).map(Handle)
}

pub fn parse_dump(path: &Path, doc: &J) -> Result<Dump, String> {
    let slots = doc
        .get("slots")
        .and_then(J::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| "no slots in the dump".to_string())?;
    let mut out = Dump {
        path: path.to_path_buf(),
        ..Dump::default()
    };
    for s in slots {
        let bundle = s
            .get("bundle")
            .and_then(u32_of)
            .ok_or("a slot without 'bundle'")?;
        let ty = s
            .get("type")
            .and_then(int_of)
            .ok_or("a slot without 'type'")? as i8;
        let index = s
            .get("index")
            .and_then(int_of)
            .ok_or("a slot without 'index'")? as i16;
        if s.get("bubble").is_none() {
            return Err("a slot without 'bubble'".into());
        }
        let info = SlotInfo {
            slot: SlotRef::new(bundle, ty, index),
            bubble: s.get("bubble").and_then(int_of).map(|b| b as i32),
            record: s.get("record").and_then(J::as_bool) != Some(false),
            auth: handle_of(s.get("auth")),
            sense: handle_of(s.get("sense")),
        };
        if ty == LIFETIME_TYPE && out.lifetime.is_none() {
            out.lifetime = Some(info.clone());
        }
        out.slots.push(info);
    }
    Ok(out)
}

/// Every dump of one scenario: by the bubble the file is for (`sensors_b<bubble>.json`), plus one slot -> (Auth, Sense) table over
/// all of them. VERIFIED (NOTES_V2 V2-3): no slot key has two definitions within one scenario's dumps, so the union decodes a
/// kind 6 exactly as the dump of the client's own bubble does, and more (the Python stopped at a slot of another bubble's dump).
#[derive(Debug, Default)]
pub struct ScenarioDumps {
    pub pattern: Option<String>,
    pub by_bubble: BTreeMap<i32, Arc<Dump>>,
    /// a pattern without `{bubble}`: the one dump for every bubble
    pub single: Option<Arc<Dump>>,
    pub defs: HashMap<SlotRef, (Option<Handle>, Option<Handle>)>,
    pub problems: Vec<String>,
}

impl ScenarioDumps {
    /// The dump a link in `bubble` uses (activityhost._resolve_files: "{bubble}" = the bubble it is in / heads for).
    pub fn for_bubble(&self, bubble: i32) -> Option<&Arc<Dump>> {
        self.by_bubble.get(&bubble).or(self.single.as_ref())
    }

    pub fn sense_of(&self, slot: SlotRef) -> Option<Handle> {
        self.defs.get(&slot).and_then(|d| d.1)
    }

    pub fn defs_of(&self, slot: SlotRef) -> Option<(Option<Handle>, Option<Handle>)> {
        self.defs.get(&slot).copied()
    }

    /// The scenario's Lifetime slot (the same global slot in every dump; the first one found).
    pub fn lifetime(&self) -> Option<&SlotInfo> {
        self.single
            .iter()
            .chain(self.by_bubble.values())
            .find_map(|d| d.lifetime.as_ref())
    }

    pub fn has_any(&self) -> bool {
        self.single.is_some() || !self.by_bubble.is_empty()
    }

    /// Every dump of the candidate patterns (activityhost._resolve_files: `ah_sensors_file` is a pattern or a LIST of them; per
    /// bubble the first candidate whose file exists is used, as `_bubble_slots` / `_dumped_bubbles` do). A candidate without
    /// `{bubble}` that exists serves every bubble no earlier candidate has (the candidates after it are never looked at).
    /// A file that exists but cannot be read still takes its bubble (the Python picked it by existence, then failed on it).
    fn load(patterns: &[PathBuf]) -> ScenarioDumps {
        let mut out = ScenarioDumps {
            pattern: (!patterns.is_empty()).then(|| {
                patterns
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            }),
            ..ScenarioDumps::default()
        };
        let add = |out: &mut ScenarioDumps, path: &Path| -> Option<Arc<Dump>> {
            let d = read_json(path).and_then(|j| parse_dump(path, &j));
            match d {
                Ok(d) => {
                    for s in &d.slots {
                        out.defs.entry(s.slot).or_insert((s.auth, s.sense));
                    }
                    Some(Arc::new(d))
                }
                Err(e) => {
                    out.problems.push(format!("{}: {e}", path.display()));
                    None
                }
            }
        };
        let mut claimed = std::collections::BTreeSet::new();
        let mut winners: Vec<(i32, PathBuf)> = Vec::new();
        let mut single: Option<PathBuf> = None;
        for pattern in patterns {
            let pattern = pattern.display().to_string();
            match pattern.split_once("{bubble}") {
                None => {
                    let p = Path::new(&pattern);
                    if p.exists() {
                        single = Some(p.to_path_buf());
                        break;
                    }
                }
                Some((head, tail)) => {
                    let head = Path::new(head);
                    let (dir, prefix) = match head.file_name().and_then(|f| f.to_str()) {
                        Some(f) if !head.as_os_str().to_string_lossy().ends_with('/') => (
                            head.parent().unwrap_or(Path::new(".")).to_path_buf(),
                            f.to_string(),
                        ),
                        _ => (head.to_path_buf(), String::new()),
                    };
                    let mut found: Vec<(i32, PathBuf)> = std::fs::read_dir(&dir)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .filter_map(|e| {
                            let n = e.file_name().into_string().ok()?;
                            let b = n
                                .strip_prefix(&prefix)?
                                .strip_suffix(tail)?
                                .parse::<i32>()
                                .ok()?;
                            Some((b, e.path()))
                        })
                        .collect();
                    found.sort();
                    for (b, p) in found {
                        if claimed.insert(b) {
                            winners.push((b, p));
                        }
                    }
                }
            }
        }
        for (b, p) in winners {
            if let Some(d) = add(&mut out, &p) {
                out.by_bubble.insert(b, d);
            }
        }
        if let Some(p) = single {
            out.single = add(&mut out, &p);
        }
        out
    }
}

/// The candidates of an `ah_sensors_file` value: a pattern, or a list of them (empty / non-string entries skipped, as the
/// Python's `if c`); [] when there is none.
pub fn sensor_candidates(v: Option<&J>) -> Vec<String> {
    let one = |c: &J| match c {
        J::String(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    match v {
        Some(J::Array(a)) => a.iter().filter_map(one).collect(),
        Some(c) => one(c).into_iter().collect(),
        None => Vec::new(),
    }
}

/// The scenario as the client is told (activityhost.scenario_for) and where its values came from.
#[derive(Debug, Clone)]
pub struct Told {
    pub info: ScenarioInfo,
    pub source: String,
    pub checksum_source: String,
    pub problem: Option<String>,
}

/// (name, bubble states) of the picked block, and the activity checksum.
type FileScenario = (Option<String>, Option<Vec<i32>>, Option<u32>);

/// activityhost._scenario_blocks + _block_states + scenario_from_file: (name, states, preloaded?) blocks and the checksums.
fn scenario_from_file(path: &Path, wanted: &str) -> Result<FileScenario, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let docs: Vec<J> = match serde_json::from_str::<J>(&text) {
        Ok(j) => vec![j],
        Err(_) => text
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with('{'))
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect(),
    };
    let mut found: Vec<(String, Vec<i32>, bool)> = Vec::new();
    let mut checksums: Vec<(Option<String>, u32)> = Vec::new();
    fn blocks(doc: &J, out: &mut Vec<(String, Vec<i32>, bool)>) {
        let Some(o) = doc.as_object() else { return };
        let mut push = |b: &J, pre: bool| {
            let Some(count) = b.get("bubble_count").and_then(J::as_i64) else {
                return;
            };
            if !(1..=64).contains(&count) {
                return;
            }
            let states: Option<Vec<i32>> = match b.get("ah_bubble_states") {
                Some(J::Array(a)) => Some(a.iter().filter_map(int_of).map(|x| x as i32).collect()),
                _ => b.get("bubbles").and_then(J::as_array).map(|bs| {
                    bs.iter()
                        .map(|x| {
                            if x.get("state0_valid").and_then(J::as_bool).unwrap_or(false)
                                || x.get("state0_valid").and_then(J::as_i64).unwrap_or(0) != 0
                            {
                                0
                            } else {
                                -1
                            }
                        })
                        .collect()
                }),
            };
            if let (Some(s), Some(n)) = (states, b.get("name").and_then(J::as_str)) {
                if s.len() == count as usize {
                    out.push((n.to_string(), s, pre));
                }
            }
        };
        if let Some(sc) = o.get("scenario").filter(|s| s.is_object()) {
            if let Some(p) = sc.get("preloaded").filter(|p| p.is_object()) {
                push(p, true);
            }
            push(sc, false);
        }
        if let Some(sp) = o.get("spawn") {
            for (k, pre) in [("preloaded", true), ("loaded", false)] {
                if let Some(b) = sp.get(k).filter(|b| b.is_object()) {
                    push(b, pre);
                }
            }
        }
        for (k, pre) in [("preloaded", true), ("loaded", false)] {
            if let Some(b) = o.get(k).filter(|b| b.is_object()) {
                push(b, pre);
            }
        }
        if o.contains_key("bubble_count") {
            push(doc, false);
        }
    }
    for doc in &docs {
        blocks(doc, &mut found);
        if let Some(t) = doc.get("transition") {
            blocks(t, &mut found);
        }
        for holder in [doc.get("transition"), Some(doc)].into_iter().flatten() {
            if let Some(w) = holder
                .get("checksum")
                .and_then(|c| c.get("wanted_activity_checksum"))
                .and_then(u32_of)
            {
                let pre = holder
                    .get("preloaded")
                    .and_then(|p| p.get("name"))
                    .and_then(J::as_str)
                    .map(str::to_string);
                checksums.push((pre, w));
                break;
            }
        }
    }
    let picked = found
        .iter()
        .rev()
        .find(|f| f.0 == wanted)
        .or_else(|| found.iter().rev().find(|f| f.2))
        .cloned();
    let name = picked
        .as_ref()
        .map(|p| p.0.clone())
        .unwrap_or_else(|| wanted.to_string());
    let usable: Vec<u32> = checksums
        .iter()
        .filter(|(s, _)| s.as_deref().is_none_or(|s| s == name))
        .map(|c| c.1)
        .collect();
    if picked.is_none() && usable.is_empty() {
        return Err(if found.is_empty() {
            "no scenario block with a name and a bubble table, and no transition checksum, in the file".into()
        } else {
            format!("the file has neither a preloaded scenario nor one named {wanted:?}")
        });
    }
    Ok((
        picked.as_ref().map(|p| p.0.clone()),
        picked.map(|p| p.1),
        usable.last().copied(),
    ))
}

/// Everything read once: the scenario directories of every root and the variants table. Dumps are read on first use.
pub struct Content {
    /// the destiny_re directory relative settings paths are taken from (items.resolve_path)
    pub base: PathBuf,
    pub scenarios: Vec<Arc<Scenario>>,
    pub rule_root: Option<PathBuf>,
    pub variants: Map<String, J>,
    dumps: Mutex<HashMap<String, Arc<ScenarioDumps>>>,
    files: Mutex<HashMap<PathBuf, Arc<Result<J, String>>>>,
    /// fr5_crucible's newest ratings (X6-4), laid over the content store before each instance (set once by frontier-server)
    ratings: std::sync::OnceLock<Arc<crate::pvp_ratings::RatingsBook>>,
}

impl Content {
    /// items.resolve_path: absolute, or relative to destiny_re/; "{slot}" = $DRE_SLOT or "local".
    pub fn resolve(&self, p: &str) -> PathBuf {
        let p = p.replace(
            "{slot}",
            &std::env::var("DRE_SLOT").unwrap_or_else(|_| "local".into()),
        );
        let path = Path::new(&p);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.base.join(path)
        }
    }

    fn str_list(v: Option<&J>) -> Vec<String> {
        match v {
            Some(J::String(s)) => vec![s.clone()],
            Some(J::Array(a)) => a.iter().filter_map(J::as_str).map(str::to_string).collect(),
            _ => Vec::new(),
        }
    }

    /// Scans the roots the settings name (bap-gateway rule settings, Python key names).
    pub fn load(base: &Path, settings: &Map<String, J>) -> Content {
        let mut c = Content {
            base: base.to_path_buf(),
            scenarios: Vec::new(),
            rule_root: None,
            variants: Map::new(),
            dumps: Mutex::new(HashMap::new()),
            files: Mutex::new(HashMap::new()),
            ratings: std::sync::OnceLock::new(),
        };
        c.rule_root = settings
            .get("ah_scenarios_dir")
            .and_then(J::as_str)
            .map(|r| c.resolve(r));
        let mut out: Vec<Scenario> = c.rule_root.as_deref().map(scan_root).unwrap_or_default();
        let mut extra_roots: Vec<PathBuf> = Vec::new();
        // Y5: m4_earth_x360 "scenarios" scans `xdr_earth_scenarios_dir` or, unset (every layer), its DEFAULT root scenarios_earth/
        let earth_dir = Self::str_list(settings.get("xdr_earth_scenarios_dir"));
        let earth_dir = if earth_dir.is_empty() && earth_listed(settings, "scenarios") {
            vec![EARTH_ROOT_DEFAULT.to_string()]
        } else {
            earth_dir
        };
        for r in earth_dir
            .into_iter()
            .chain(Self::str_list(settings.get("xdr_earth_scenarios_extra")))
        {
            extra_roots.push(c.resolve_file(&r));
        }
        let rule_abs = c
            .rule_root
            .as_ref()
            .and_then(|r| std::fs::canonicalize(r).ok());
        let mut seen: std::collections::HashSet<String> =
            out.iter().map(|s| s.dir_name.clone()).collect();
        let mut over: HashMap<String, Scenario> = HashMap::new();
        let mut extra = Vec::new();
        for r in extra_roots {
            if rule_abs.is_some() && std::fs::canonicalize(&r).ok() == rule_abs {
                continue;
            }
            for s in scan_root(&r) {
                if !seen.contains(&s.dir_name) {
                    seen.insert(s.dir_name.clone());
                    extra.push(s);
                } else if s
                    .meta
                    .get("replaces_rule_root")
                    .and_then(J::as_bool)
                    .unwrap_or(false)
                    && !over.contains_key(&s.dir_name)
                {
                    over.insert(s.dir_name.clone(), s);
                }
            }
        }
        out = out
            .into_iter()
            .map(|s| over.remove(&s.dir_name).unwrap_or(s))
            .collect();
        out.extend(extra);
        // pvp_x360 "scenarios" (X6-3): the Crucible root's directories after the rule and Earth roots, names already seen left
        // out, the rule root itself skipped (`_install_scenarios`' scan wrapper)
        for r in crate::pvp::scenario_roots(settings, &c.base) {
            if rule_abs.is_some() && std::fs::canonicalize(&r).ok() == rule_abs {
                continue;
            }
            for s in scan_root(&r) {
                if seen.insert(s.dir_name.clone()) {
                    out.push(s);
                }
            }
        }
        c.scenarios = out.into_iter().map(Arc::new).collect();
        c.variants = c.variants_table(settings);
        c
    }

    /// scenarios._table under XeniaDestiny's wrappers, in the order bap_x360.handle installs them (Y5): the session's
    /// `ah_activity_variants` (a table or a file); m4_earth_x360 "variants" lays `xdr_earth_variants` (default
    /// scenarios_earth/variants_earth.json) UNDER it and `xdr_earth_start` over the result; then the slices of
    /// `xdr_handlers_early` + `xdr_handlers` in their order: venus_launch_x360 lays its stand-ins (`xdr_venus` standins +
    /// variants; none while Venus is off) UNDER the table, cosmo_roam_x360 "variants" lays `xdr_cosmo.variants` OVER it.
    fn variants_table(&self, settings: &Map<String, J>) -> Map<String, J> {
        let mut t = self.table(settings.get("ah_activity_variants"));
        let earth_on = earth_listed(settings, "variants");
        let mut earth_files = Self::str_list(settings.get("xdr_earth_variants"));
        if earth_on {
            earth_files.truncate(1);
            if earth_files.is_empty() {
                earth_files.push(EARTH_VARIANTS_DEFAULT.to_string());
            }
        }
        for v in earth_files {
            for (k, e) in self.table(Some(&J::String(v))) {
                t.entry(k).or_insert(e);
            }
        }
        if earth_on {
            if let Some(starts) = settings.get("xdr_earth_start").and_then(J::as_object) {
                for (row, bubble) in starts {
                    if let Some(b) = int_of(bubble) {
                        let mut e = t
                            .get(row)
                            .and_then(J::as_object)
                            .cloned()
                            .unwrap_or_default();
                        e.insert("start_bubble".into(), J::from(b << 3));
                        t.insert(row.clone(), J::Object(e));
                    }
                }
            }
        }
        let mut slices: Vec<String> = Vec::new();
        for k in ["xdr_handlers_early", "xdr_handlers"] {
            for m in Self::str_list(settings.get(k)) {
                let m = m.rsplit('/').next().unwrap_or_default().to_string();
                if !slices.contains(&m) {
                    slices.push(m);
                }
            }
        }
        for m in slices {
            match m.as_str() {
                "venus_launch_x360.py" => {
                    for (k, e) in venus_standins(settings) {
                        t.entry(k).or_insert(e);
                    }
                }
                "cosmo_roam_x360.py" => {
                    let Some(mut cosmo) = settings.get("xdr_cosmo").and_then(J::as_object).cloned()
                    else {
                        continue;
                    };
                    if let Some(x) = settings.get("xdr_cosmo_extra").and_then(J::as_object) {
                        cosmo.extend(x.clone());
                    }
                    let on = cosmo
                        .get("features")
                        .and_then(J::as_array)
                        .is_some_and(|f| f.iter().any(|x| x.as_str() == Some("variants")));
                    if let (true, Some(ours)) = (on, cosmo.get("variants").and_then(J::as_object)) {
                        t.extend(ours.clone());
                    }
                }
                _ => {}
            }
        }
        t
    }

    fn table(&self, v: Option<&J>) -> Map<String, J> {
        match v {
            Some(J::Object(m)) => m.clone(),
            Some(J::String(p)) => match read_json(&self.resolve_file(p)) {
                Ok(J::Object(m)) => match m.get("activities") {
                    Some(J::Object(a)) => a.clone(),
                    _ => m,
                },
                _ => Map::new(),
            },
            _ => Map::new(),
        }
    }

    /// The process's crucible ratings book (X6-4): set once; -> false when already set.
    pub fn set_ratings(&self, book: Arc<crate::pvp_ratings::RatingsBook>) -> bool {
        self.ratings.set(book).is_ok()
    }

    pub fn ratings(&self) -> Option<&Arc<crate::pvp_ratings::RatingsBook>> {
        self.ratings.get()
    }

    /// scenarios.variant
    pub fn variant(&self, index: &str) -> Map<String, J> {
        self.variants
            .get(index)
            .and_then(J::as_object)
            .cloned()
            .unwrap_or_default()
    }

    /// scenarios.choose(cfg, activity_index)
    pub fn choose(&self, cfg: &Map<String, J>, activity_index: Option<i32>) -> Choice {
        self.choose_with(cfg, activity_index, None)
    }

    /// scenarios.choose with the activity's variants entry replaced by `var` (pvp_rotation_x360's `_cfg`: the launch's table holds
    /// `dict(var, scenario=<map>, rotation=...)` for the row, [`crate::pvp::PvpRotation::rotated`]).
    pub fn choose_with(
        &self,
        cfg: &Map<String, J>,
        activity_index: Option<i32>,
        var_override: Option<&Map<String, J>>,
    ) -> Choice {
        let mut c = self.choose_scenario(cfg, activity_index, var_override);
        self.patrol_bubbles(cfg, &mut c);
        c
    }

    /// cosmo_objects_x360 `patrol_bubbles` (PT-C; it wraps scenarios.choose): with `xdr_cosmo_objects.features` naming it, the
    /// patrol's launch (directory a40 = cosmo_patrols_1, activity 40) names its sensor files as TWO candidates, its own
    /// `sensors_b{bubble}.json` first, then `patrol_dir/sensors_b{bubble}.json` (default XeniaDestiny/server/scenarios_roam/
    /// patrol_bubbles/): the bubbles a40 lacks (1 5 10 14-18 21) get a snapshot. Unchanged when the pattern is not one string
    /// with `{bubble}` or the directory does not exist.
    fn patrol_bubbles(&self, cfg: &Map<String, J>, c: &mut Choice) {
        let Some(o) = cfg.get("xdr_cosmo_objects").and_then(J::as_object) else {
            return;
        };
        let on = o
            .get("features")
            .and_then(J::as_array)
            .is_some_and(|f| f.iter().any(|x| x.as_str() == Some("patrol_bubbles")));
        if !on || c.how != How::Directory {
            return;
        }
        let Some(sc) = &c.scenario else { return };
        if sc.dir_name != "a40" && sc.name != "cosmo_patrols_1" {
            return;
        }
        let Some(s) = c
            .settings
            .get("ah_sensors_file")
            .and_then(J::as_str)
            .filter(|s| s.contains("{bubble}"))
            .map(str::to_string)
        else {
            return;
        };
        let patrol = match o
            .get("patrol_dir")
            .and_then(J::as_str)
            .filter(|p| !p.is_empty())
        {
            Some(p) => self.resolve_file(p),
            None => self
                .base
                .parent()
                .unwrap_or(&self.base)
                .join(PATROL_BUBBLES_DEFAULT),
        };
        if !patrol.is_dir() {
            return;
        }
        c.settings.insert(
            "ah_sensors_file".into(),
            J::Array(vec![
                J::String(s),
                J::String(patrol.join("sensors_b{bubble}.json").display().to_string()),
            ]),
        );
    }

    fn choose_scenario(
        &self,
        cfg: &Map<String, J>,
        activity_index: Option<i32>,
        var_override: Option<&Map<String, J>>,
    ) -> Choice {
        let base = |how, settings| Choice {
            how,
            scenario: None,
            dir: self.rule_root.clone(),
            settings,
            variant: None,
            fallback: false,
            others: Vec::new(),
            hint: None,
        };
        if self.rule_root.is_none() {
            return base(How::Off, Map::new());
        }
        let Some(index) = activity_index.filter(|i| *i >= 0) else {
            let mut c = base(How::Rule, Map::new());
            c.hint = Some(
                "the client named no activity (no 0x06 on this link yet): the rule's files".into(),
            );
            return c;
        };
        let mut var = var_override
            .cloned()
            .unwrap_or_else(|| self.variant(&index.to_string()));
        let stand_in = if var.get("fallback").and_then(J::as_bool).unwrap_or(false) {
            std::mem::take(&mut var)
        } else {
            Map::new()
        };
        let by_activity = cfg
            .get("ah_scenario_by_activity")
            .and_then(|t| t.get(index.to_string()))
            .and_then(J::as_str)
            .map(str::to_string);
        let named = var
            .get("scenario")
            .and_then(J::as_str)
            .map(str::to_string)
            .or(by_activity);
        let mut found: Vec<&Arc<Scenario>> = self
            .scenarios
            .iter()
            .filter(|s| {
                s.activities.contains(&index)
                    || named
                        .as_ref()
                        .is_some_and(|n| *n == s.name || *n == s.dir_name)
            })
            .collect();
        if var.get("scenario").is_some() {
            let n = named.clone().unwrap_or_default();
            let only: Vec<&Arc<Scenario>> = found
                .iter()
                .copied()
                .filter(|s| s.name == n || s.dir_name == n)
                .collect();
            if !only.is_empty() {
                found = only;
            }
        }
        let a_name = format!("a{index}");
        found.sort_by_key(|s| {
            (
                s.dir_name != a_name,
                !s.meta_activities.contains(&index),
                s.dir_name.clone(),
            )
        });
        let with_variant = |var: &Map<String, J>| {
            (!var.is_empty()).then(|| {
                let mut v = var.clone();
                v.insert("activity_index".into(), J::from(index));
                v
            })
        };
        let unknown_start = cfg
            .get("ah_unknown_start_bubble")
            .and_then(int_of)
            .unwrap_or(0);
        if let Some(s) = found.first() {
            let mut settings = overlay(s);
            settings
                .entry("ah_start_bubble")
                .or_insert(J::from(unknown_start));
            apply_variant(&mut settings, &var);
            return Choice {
                how: How::Directory,
                scenario: Some((*s).clone()),
                dir: Some(s.dir.clone()),
                settings,
                variant: with_variant(&var),
                fallback: false,
                others: found[1..].iter().map(|s| s.dir_name.clone()).collect(),
                hint: None,
            };
        }
        // the rule's own files, when their transition dump was taken for this activity (or names none)
        if let Some(rf) = cfg.get("ah_scenario_file").and_then(|v| match v {
            J::Array(a) => a.first().and_then(J::as_str),
            J::String(s) => Some(s.as_str()),
            _ => None,
        }) {
            let p = self.resolve(rf);
            if p.exists() {
                let taken = read_json(&p).ok().as_ref().and_then(dump_activity);
                if taken.is_none() || taken == Some(index) {
                    let mut settings = Map::new();
                    apply_variant(&mut settings, &var);
                    let mut c = base(How::Rule, settings);
                    c.variant = with_variant(&var);
                    c.hint = Some(format!(
                        "no scenario directory claims activity {index}: the rule's files"
                    ));
                    return c;
                }
            }
        }
        let stand_in = if stand_in.is_empty() {
            self.variant("*")
        } else {
            stand_in
        };
        if stand_in
            .get("fallback")
            .and_then(J::as_bool)
            .unwrap_or(true)
            && named.is_none()
        {
            if let Some(n) = stand_in.get("scenario").and_then(J::as_str) {
                if let Some(s) = self
                    .scenarios
                    .iter()
                    .find(|s| s.name == n || s.dir_name == n)
                {
                    let mut settings = overlay(s);
                    settings
                        .entry("ah_start_bubble")
                        .or_insert(J::from(unknown_start));
                    apply_variant(&mut settings, &stand_in);
                    return Choice {
                        how: How::Directory,
                        scenario: Some(s.clone()),
                        dir: Some(s.dir.clone()),
                        settings,
                        variant: with_variant(&stand_in),
                        fallback: true,
                        others: Vec::new(),
                        hint: Some(format!(
                            "activity {index} has no scenario of its own: the stand-in {}",
                            s.name
                        )),
                    };
                }
            }
        }
        let root = self.rule_root.clone().unwrap_or_default();
        let target = root.join(named.clone().unwrap_or(a_name));
        let mut settings = Map::new();
        settings.insert("ah_scenario_file".into(), J::Null);
        settings.insert(
            "ah_sensors_file".into(),
            J::String(target.join("sensors_b{bubble}.json").display().to_string()),
        );
        settings.insert("ah_start_bubble".into(), J::from(unknown_start));
        settings.insert("ah_activity_checksum".into(), J::Null);
        settings.insert("ah_scenario".into(), named.map_or(J::Null, J::String));
        settings.insert("ah_script_file".into(), J::Null);
        settings.insert("ah_rows_file".into(), J::Null);
        settings.insert("ah_transfer_file".into(), J::Null);
        settings.insert(
            "ah_time_of_day".into(),
            cfg.get("ah_time_of_day").cloned().unwrap_or(J::Null),
        );
        apply_variant(&mut settings, &var);
        Choice {
            how: How::Unknown,
            scenario: None,
            dir: Some(target),
            settings,
            variant: with_variant(&var),
            fallback: false,
            others: Vec::new(),
            hint: Some(format!("activity {index} is not known: the built-in scenario name and the placeholder checksum")),
        }
    }

    /// The dumps of a sensors-file pattern, or of a list of candidate patterns (read once, then shared).
    pub fn dumps(&self, patterns: &[String]) -> Arc<ScenarioDumps> {
        let paths: Vec<PathBuf> = patterns.iter().map(|p| self.resolve_file(p)).collect();
        let key = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if let Ok(m) = self.dumps.lock() {
            if let Some(d) = m.get(&key) {
                return d.clone();
            }
        }
        let d = Arc::new(ScenarioDumps::load(&paths));
        if let Ok(mut m) = self.dumps.lock() {
            m.entry(key).or_insert(d).clone()
        } else {
            d
        }
    }

    /// [`Content::resolve`], and a container path (`/rpcs3/...`, the layers' convention) that does not exist here = beside
    /// destiny_re (cosmo_objects_x360._resolve; in the run container both are the same path).
    pub fn resolve_file(&self, p: &str) -> PathBuf {
        if let Some(rest) = p.strip_prefix("/rpcs3/") {
            if !Path::new(p).exists() {
                if let Some(root) = self.base.parent() {
                    return self.resolve(&root.join(rest).display().to_string());
                }
            }
        }
        self.resolve(p)
    }

    fn file(&self, p: &Path) -> Arc<Result<J, String>> {
        if let Some(f) = self.files.lock().ok().and_then(|m| m.get(p).cloned()) {
            return f;
        }
        let f = Arc::new(read_json(p));
        if let Ok(mut m) = self.files.lock() {
            m.insert(p.to_path_buf(), f.clone());
        }
        f
    }

    /// activityhost.scenario_for over the composed settings of one launch.
    pub fn told(&self, cfg: &Map<String, J>, activity_index: i32) -> Told {
        let mut name = BUILTIN_NAME.to_string();
        let mut states = vec![0; BUILTIN_BUBBLES];
        let mut source =
            "built-in (the first mission's table as dumped from the game, F240)".to_string();
        let mut checksum = 0u32;
        let mut checksum_source =
            "none known: 0 (the client will report an activity checksum mismatch)".to_string();
        let mut problem = None;
        let wanted = cfg
            .get("ah_scenario")
            .and_then(J::as_str)
            .unwrap_or(BUILTIN_NAME)
            .to_string();
        if let Some(p) = cfg.get("ah_scenario_file").and_then(J::as_str) {
            let path = self.resolve(p);
            let _ = self.file(&path);
            match scenario_from_file(&path, &wanted) {
                Ok((n, s, c)) => {
                    if let (Some(n), Some(s)) = (n, s) {
                        name = n;
                        states = s;
                        source = format!("{}", path.display());
                    }
                    if let Some(c) = c {
                        checksum = c;
                        checksum_source = format!(
                            "{} (transition.checksum.wanted_activity_checksum)",
                            path.display()
                        );
                    }
                }
                Err(e) => problem = Some(format!("{}: {e}", path.display())),
            }
        }
        if let Some(n) = cfg
            .get("ah_scenario")
            .and_then(J::as_str)
            .filter(|n| !n.is_empty())
        {
            name = n.to_string();
        }
        if let Some(J::Array(a)) = cfg.get("ah_bubble_states") {
            states = a.iter().filter_map(int_of).map(|x| x as i32).collect();
        } else if let Some(n) = cfg.get("ah_bubble_count").and_then(int_of) {
            let st = cfg.get("ah_bubble_state").and_then(int_of).unwrap_or(0) as i32;
            states = vec![st; n.clamp(0, 64) as usize];
        }
        if let Some(c) = cfg
            .get("ah_activity_checksum")
            .filter(|v| !v.is_null())
            .and_then(u32_of)
        {
            checksum = c;
            checksum_source = "rule setting ah_activity_checksum".into();
        }
        let family = cfg.get("ah_family_checksum").and_then(u32_of).unwrap_or(0);
        let start = cfg.get("ah_start_bubble").and_then(int_of).unwrap_or(0) as i32;
        let start_zone = cfg
            .get("ah_start_zone")
            .filter(|v| !v.is_null())
            .and_then(u32_of);
        let server_time = match cfg.get("ah_server_time") {
            Some(J::String(s)) if s == "clock" => Some(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs()),
            ),
            Some(v) if !v.is_null() => int_of(v).map(|x| x as u64),
            _ => None,
        };
        Told {
            info: ScenarioInfo {
                name,
                bubble_states: states,
                activity_index,
                start_bubble: start,
                activity_checksum: checksum,
                family_checksum: family,
                start_zone,
                server_time,
            },
            source,
            checksum_source,
            problem,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u32_forms() {
        assert_eq!(u32_of(&J::from("8C0CCE4E")), Some(0x8C0C_CE4E));
        assert_eq!(u32_of(&J::from("0x10")), Some(16));
        assert_eq!(u32_of(&J::from(5)), Some(5));
    }
}
