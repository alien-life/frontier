//! Loot tables (sre_server/loot.py): the configuration of the rule's settings and the loot file, which events fire which
//! table (Triggers.due), and one roll of a table (roll) with CPython's generator. Applying a roll is the Session's
//! (`loot_grant`, worldserver `_loot_grant`).
//!
//! The events are the activity host's `ContentEvent::Loot` (V5) in the Python's dict form ([`LootIn`]). Not ported: the
//! manual "file" trigger (a harness touch file) and "timer" triggers (they need the per-player timer; NOTES_V4).

use std::collections::BTreeMap;
use std::path::Path;

use frontier_instance::{LootEvent, LootSource, SlotKey};
use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::{int_of, truthy, WsConfig};
use crate::pyrandom::PyRandom;
use crate::rules::resolve_path;

const TRIGGER_TYPES: [&str; 5] = ["file", "timer", "incident", "squad_kill", "squad_wiped"];

/// loot.INCIDENT_WORDS (F361, F379).
pub fn incident_words() -> BTreeMap<&'static str, i64> {
    [
        ("player_left", 0),
        ("progression_terminal", 18),
        ("patrol_complete", 76),
        ("player_respawned", 77),
        ("combatants_melee", 78),
        ("sequence", 91),
        ("inspection", 108),
        ("ability_resurrection", 141),
        ("rescue", 151),
        ("bounty_complete", 166),
        ("player_spawned", 214),
        ("loot", 218),
        ("none", 238),
        ("suicide", 239),
        ("any_kill", 270),
        ("cinematic_finished", 318),
        ("debug", 326),
        ("activity_complete", 342),
        ("phase_end", 411),
        ("capture", 476),
        ("betrayal", 511),
        ("item_action", 516),
        ("ambush_kill", 543),
        ("cinematic_skip", 602),
        ("progression", 616),
        ("recover", 620),
        ("achievement", 647),
        ("kill", 649),
        ("player_joined", 651),
        ("activity_generic", 654),
        ("item_equipped", 680),
        ("player_spawned_initial", 721),
        ("resurrection_ally", 726),
        ("player_died", 750),
        ("achievement_resurrection", 811),
        ("cinematic_started", 947),
        ("assist_damage", 951),
        ("resurrection", 972),
        ("emote", 986),
        ("enter_orbit", 993),
        ("hard_wipe", 1061),
        ("player_trigger", 1191),
        ("interaction", 1259),
        ("pvp_suicide", 1273),
        ("player_resurrected", 1277),
        ("activity_failed", 1284),
        ("worldserver_kill", 1296),
        ("in_ghost", 1313),
        ("self_resurrection", 1325),
        ("ambient_kill", 1336),
        ("flanked_kill", 1346),
    ]
    .into_iter()
    .collect()
}

/// loot.INCIDENT_RULES in order: name -> (all, none, exact).
/// (name, all of, none of, exactly)
type IncidentRule = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
);
const INCIDENT_RULES: [IncidentRule; 7] = [
    ("player_first_spawn", &["player_spawned_initial"], &[], &[]),
    ("player_respawn", &["player_respawned"], &[], &[]),
    ("player_death", &["player_died"], &[], &[]),
    ("unit_death", &["kill"], &["player_died"], &[]),
    ("trigger", &[], &[], &["player_trigger"]),
    ("player_spawn", &["player_spawned"], &[], &[]),
    ("death", &["any_kill"], &[], &[]),
];

/// loot.incident_names.
pub fn incident_names(record: &[i64]) -> Vec<&'static str> {
    let w = incident_words();
    let idx = |names: &[&str]| -> Vec<i64> {
        names
            .iter()
            .map(|n| w.get(n).copied().unwrap_or(-1))
            .collect()
    };
    let mut out = Vec::new();
    for (name, all, none, exact) in INCIDENT_RULES {
        if !exact.is_empty() && record != idx(exact).as_slice() {
            continue;
        }
        if idx(all).iter().any(|v| !record.contains(v))
            || idx(none).iter().any(|v| record.contains(v))
        {
            continue;
        }
        out.push(name);
    }
    out
}

/// A host-link loot event as loot.post receives it.
#[derive(Clone, Debug, PartialEq)]
pub struct LootIn {
    pub source: String,
    pub slot: Option<(i64, i64, i64)>,
    pub count: i64,
    pub alive: Option<i64>,
    pub was: Option<i64>,
    pub records: Vec<Vec<i64>>,
    pub slots: Vec<(i64, i64, i64)>,
    pub names: Vec<String>,
    pub table: Option<String>,
    pub beat: Option<String>,
    pub nonce: Option<Json>,
    pub shared: Option<Json>,
    /// fr2 kind_loot (its loot.post wrapper): the kill's FR2 table and the victim's unit label
    pub fr2_table: Option<String>,
    pub fr2_label: Option<String>,
}

fn slot_of(s: &SlotKey) -> (i64, i64, i64) {
    (i64::from(s.bundle), i64::from(s.kind), i64::from(s.index))
}

/// SP4 (activityhost `_loot_share` + loot.post's copies): the characters that roll a share of a kill's loot, and the "shared"
/// dict of their triggers. The scope: the squad table's own "share" ("bubble" / "instance" / "killer"; boss = its "legendary" /
/// "boss"), else a boss table's `boss_scope`, else the instance policy's `scope`. -> [(character, shared)]
pub fn share_targets(cfg: &LootConfig, e: &LootEvent) -> Vec<(i64, Json)> {
    share_targets_with(cfg, e, &no_override)
}

/// A squad-table override consulted before the loot file's own (fr7_cave's loot.Config.squad_table wrapper:
/// crate::cave::Cave::squad_table). (slot, "kill" | "wiped") -> the table, already checked against the loot config.
pub type SquadOverride<'a> = dyn Fn(Option<(i64, i64, i64)>, &str) -> Option<String> + 'a;

/// No override (the loot file alone).
pub fn no_override(_: Option<(i64, i64, i64)>, _: &str) -> Option<String> {
    None
}

/// [`share_targets`] with the cave's squad tables.
pub fn share_targets_with(
    cfg: &LootConfig,
    e: &LootEvent,
    ov: &SquadOverride<'_>,
) -> Vec<(i64, Json)> {
    use frontier_instance::ShareScope;
    let Some(sh) = e.share.as_ref() else {
        return Vec::new();
    };
    let slot = match &e.source {
        LootSource::SquadKill { slot, .. } => slot.as_ref().map(slot_of),
        LootSource::SquadWiped { slot, .. } => Some(slot_of(slot)),
        _ => None,
    };
    let (mut boss, mut scope) = (false, sh.scope);
    if slot.is_some() {
        let table = cfg
            .squad_table_with(slot, "kill", ov)
            .or_else(|| cfg.squad_table_with(slot, "wiped", ov));
        let doc = table
            .as_ref()
            .and_then(|t| cfg.tables.get(t))
            .cloned()
            .unwrap_or(Json::Null);
        let flagged =
            doc.get("legendary").is_some_and(truthy) || doc.get("boss").is_some_and(truthy);
        match doc.get("share").and_then(Json::as_str) {
            Some("bubble") => (boss, scope) = (flagged, ShareScope::Bubble),
            Some("instance") => (boss, scope) = (flagged, ShareScope::Instance),
            Some("killer") => (boss, scope) = (flagged, ShareScope::Killer),
            _ if table.is_some() && flagged => (boss, scope) = (true, sh.boss_scope),
            _ => {}
        }
    }
    let to: Vec<i64> = match scope {
        ShareScope::Bubble if sh.bubble.is_some() => sh.bubble_members.clone(),
        ShareScope::Instance => sh.instance_members.clone(),
        _ => Vec::new(),
    };
    let name = match scope {
        ShareScope::Bubble => "bubble",
        ShareScope::Instance => "instance",
        ShareScope::Killer => "killer",
    };
    let shared =
        json!({"from": e.character_id, "scope": name, "boss": boss, "xp": boss || sh.kill_xp_all});
    let mut out: Vec<(i64, Json)> = Vec::new();
    for c in to {
        if c != e.character_id && !out.iter().any(|o| o.0 == c) {
            out.push((c, shared.clone()));
        }
    }
    out
}

impl LootIn {
    /// The killer's own loot event through fr2 kind_loot's loot.post wrapper: a claimed kill (one with a death nonce: the
    /// Python's stash is keyed by it) carries its table "fr2:{stage}:{rank}" from the kill's facts (X3's victim_label / bubble /
    /// scenario). Shared copies (SP4) and kills without a nonce roll the plain tables, as in the Python.
    pub fn from_event_fr2(e: &LootEvent, rules: &crate::rules::Rules) -> LootIn {
        let mut l = LootIn::from_event(e);
        if let (
            Some(f),
            LootSource::SquadKill {
                victim_label,
                bubble,
                scenario: Some(scenario),
                ..
            },
            Some(_),
        ) = (
            rules.opts.econ.fr2.as_ref().filter(|f| f.on("kind_loot")),
            &e.source,
            e.nonce,
        ) {
            l.fr2_table = Some(crate::econ::fr2::kill_table(
                f,
                scenario,
                *bubble,
                victim_label.as_deref(),
            ));
            l.fr2_label = victim_label.clone();
        }
        l
    }

    /// V5's LootEvent -> the Python event dict's fields.
    pub fn from_event(e: &LootEvent) -> LootIn {
        let nonce = e
            .nonce
            .map(|n| json!({"serial": n.serial, "kind": n.kind, "id": n.id}));
        let mut l = LootIn {
            source: String::new(),
            slot: None,
            count: 1,
            alive: None,
            was: None,
            records: Vec::new(),
            slots: Vec::new(),
            names: Vec::new(),
            table: None,
            beat: None,
            nonce,
            shared: None,
            fr2_table: None,
            fr2_label: None,
        };
        match &e.source {
            LootSource::SquadKill {
                slot,
                count,
                alive,
                was,
                ..
            } => {
                l.source = "squad_kill".into();
                l.slot = slot.as_ref().map(slot_of);
                l.count = *count;
                l.alive = *alive;
                l.was = *was;
            }
            LootSource::SquadWiped { slot, was } => {
                l.source = "squad_wiped".into();
                l.slot = Some(slot_of(slot));
                l.was = *was;
            }
            LootSource::Incident {
                records,
                slots,
                names,
            } => {
                l.source = "incident".into();
                l.records = records
                    .iter()
                    .map(|r| r.iter().map(|v| i64::from(*v)).collect())
                    .collect();
                l.slots = slots.iter().map(slot_of).collect();
                l.names = names.clone();
            }
            LootSource::Table { table, beat } => {
                l.source = "table".into();
                l.table = Some(table.clone());
                l.beat = Some(beat.clone());
            }
        }
        l
    }
}

fn slot_json(s: Option<(i64, i64, i64)>) -> Json {
    match s {
        Some((b, t, i)) => json!([format!("{b:08X}"), t, i]),
        None => Json::Null,
    }
}

/// loot._slot_key: ["ECF574B5", 1, 28] / "ECF574B5/1/28" / {"bundle", "type", "index"} -> (bundle, type, index).
pub fn slot_key(v: &Json) -> Option<(i64, i64, i64)> {
    let parts: Vec<Json> = match v {
        Json::String(s) => s.split('/').map(|p| json!(p)).collect(),
        Json::Array(a) => a.clone(),
        Json::Object(o) => vec![
            o.get("bundle")?.clone(),
            o.get("type")?.clone(),
            o.get("index")?.clone(),
        ],
        _ => return None,
    };
    let bundle = match parts.first()? {
        Json::String(s) => i64::from_str_radix(s.trim(), 16).ok()?,
        v => int_of(v)?,
    };
    let num = |v: &Json| match v {
        Json::String(s) => s.trim().parse::<i64>().ok(),
        v => int_of(v),
    };
    Some((bundle, num(parts.get(1)?)?, num(parts.get(2)?)?))
}

/// loot._slot_fits.
fn slot_fits(wanted: Option<&Json>, slot: Option<(i64, i64, i64)>) -> bool {
    let Some(w) = wanted.filter(|w| truthy(w)) else {
        return true;
    };
    let many: Vec<Json> = match w {
        Json::Array(a)
            if !a.is_empty()
                && matches!(a[0], Json::Array(_) | Json::Object(_) | Json::String(_))
                && !(a.len() == 3 && a[1].is_i64()) =>
        {
            a.clone()
        }
        other => vec![other.clone()],
    };
    let set: Vec<(i64, i64, i64)> = many.iter().filter_map(slot_key).collect();
    slot.is_some_and(|s| set.contains(&s))
}

/// loot.Config.
#[derive(Clone, Debug, Default)]
pub struct LootConfig {
    pub tables: BTreeMap<String, Json>,
    pub triggers: Vec<Map<String, Json>>,
    pub items: BTreeMap<i64, Json>,
    pub squads: BTreeMap<(i64, i64, i64), Map<String, Json>>,
    pub kinds: BTreeMap<String, Map<String, Json>>,
    pub seed: Option<i128>,
    pub problems: Vec<String>,
    /// X2b: cosmo_roam_x360's features (xdr_cosmo.features, when the handler is listed): own_tables, guaranteed, boss_legend
    pub cosmo: std::collections::BTreeSet<String>,
    /// X2b: raid_gear_x360 "materials" (independent extra drops of a table's "materials" list)
    pub raid_materials: bool,
    /// X8: fr2 engram_kinds (crate::vendor::Decrypt::engram_kinds), laid in by Rules
    pub engram_kinds: BTreeMap<String, Vec<String>>,
}

fn implicit(name: &str) -> Option<&'static str> {
    match name {
        "squad_kill" => Some("squad_kill"),
        "squad_wiped" => Some("squad_wiped"),
        n if n.starts_with("incident:") => Some("incident"),
        _ => None,
    }
}

impl LootConfig {
    pub fn enabled(&self) -> bool {
        !self.tables.is_empty()
    }

    /// loot.config_for.
    pub fn from_config(cfg: &WsConfig, root: &Path) -> LootConfig {
        let mut out = LootConfig::default();
        let mut doc = Json::Null;
        if let Some(p) = cfg.str("ws_loot_file").filter(|s| !s.is_empty()) {
            let path = resolve_path(root, p);
            match std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|b| serde_json::from_slice::<Json>(&b).map_err(|e| e.to_string()))
            {
                Ok(d) if d.is_object() => doc = d,
                Ok(_) => out.problems.push(format!(
                    "ws_loot_file {}: a loot file is an object with \"tables\"",
                    path.display()
                )),
                Err(e) => out
                    .problems
                    .push(format!("ws_loot_file {}: {e}", path.display())),
            }
        }
        let mut tables: Map<String, Json> = doc
            .get("tables")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(t) = cfg.get("ws_loot_tables").as_object() {
            for (k, v) in t {
                tables.insert(k.clone(), v.clone());
            }
        }
        for (name, t) in tables {
            if t.is_object() {
                out.tables.insert(name, t);
            } else {
                out.problems
                    .push(format!("table '{name}' is not an object"));
            }
        }
        if let Some(m) = doc.get("items").and_then(Json::as_object) {
            for (k, v) in m {
                if let (Ok(i), true) = (k.parse::<i64>(), v.is_object()) {
                    out.items.insert(i, v.clone());
                }
            }
        }
        let mut squads: Map<String, Json> = doc
            .get("squads")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(s) = cfg.get("ws_loot_squads").as_object() {
            squads.extend(s.clone());
        }
        for (key, entry) in squads {
            let entry = match entry {
                Json::String(s) => json!({"kill": s}),
                e => e,
            };
            match (slot_key(&json!(key)), entry.as_object()) {
                (Some(slot), Some(e)) => {
                    out.squads.insert(slot, e.clone());
                }
                _ => out.problems.push(format!("squads['{key}']: expected \"<bundle hex>/<type>/<index>\": {{\"kind\" | \"kill\" | \"wiped\"}}")),
            }
        }
        let mut kinds: Map<String, Json> = doc
            .get("kinds")
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        if let Some(k) = cfg.get("ws_loot_kinds").as_object() {
            kinds.extend(k.clone());
        }
        for (key, entry) in kinds {
            let entry = match entry {
                Json::String(s) => json!({"kill": s}),
                e => e,
            };
            if let Some(e) = entry.as_object() {
                out.kinds.insert(key, e.clone());
            }
        }
        out.seed = match cfg.raw().get("ws_loot_seed") {
            Some(v) if !v.is_null() => int_of(v).map(i128::from),
            Some(_) => None,
            None => doc.get("seed").and_then(int_of).map(i128::from),
        };
        let triggers = if !cfg.get("ws_loot_triggers").is_null() {
            cfg.get("ws_loot_triggers").clone()
        } else {
            doc.get("triggers").cloned().unwrap_or(Json::Null)
        };
        let mut listed: Vec<Map<String, Json>> = Vec::new();
        for (i, t) in triggers
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            let Some(t) = t.as_object() else {
                out.problems.push(format!(
                    "triggers[{i}]: type must be one of {}",
                    TRIGGER_TYPES.join(", ")
                ));
                continue;
            };
            let ty = t.get("type").and_then(Json::as_str).unwrap_or("");
            if !TRIGGER_TYPES.contains(&ty) {
                out.problems.push(format!(
                    "triggers[{i}]: type must be one of {}",
                    TRIGGER_TYPES.join(", ")
                ));
                continue;
            }
            if !t
                .get("table")
                .and_then(Json::as_str)
                .is_some_and(|n| out.tables.contains_key(n))
            {
                out.problems.push(format!(
                    "triggers[{i}]: no table named {:?}",
                    t.get("table")
                ));
                continue;
            }
            listed.push(t.clone());
        }
        if listed.is_empty() && !out.tables.is_empty() && !triggers.is_array() {
            let table = if out.tables.contains_key("manual") {
                Some("manual".to_string())
            } else {
                out.tables.keys().find(|n| implicit(n).is_none()).cloned()
            };
            if let Some(t) = table {
                listed.push(
                    json!({"type": "file", "table": t, "default": true})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                );
            }
        }
        let have: Vec<String> = listed
            .iter()
            .filter_map(|t| t.get("table").and_then(Json::as_str).map(str::to_string))
            .collect();
        for name in out.tables.keys() {
            if have.contains(name) {
                continue;
            }
            match implicit(name) {
                Some(k @ ("squad_kill" | "squad_wiped")) => listed.push(
                    json!({"type": k, "table": name, "implied_by_name": true})
                        .as_object()
                        .cloned()
                        .unwrap_or_default(),
                ),
                Some("incident") => {
                    let key = &name["incident:".len()..];
                    let rule = INCIDENT_RULES.iter().any(|r| r.0 == key);
                    let m = if rule {
                        Some(json!(key))
                    } else {
                        crate::config::parse_int_text(key).map(|n| json!({"0": n}))
                    };
                    match m {
                        Some(m) => listed.push(json!({"type": "incident", "match": m, "table": name, "implied_by_name": true})
                            .as_object().cloned().unwrap_or_default()),
                        None => out.problems.push(format!("table '{name}': expected incident:<number> or incident:<name>")),
                    }
                }
                _ => {}
            }
        }
        for t in listed {
            match t.get("type").and_then(Json::as_str) {
                Some("timer")
                    if !t
                        .get("every")
                        .and_then(Json::as_f64)
                        .is_some_and(|e| e > 0.0) =>
                {
                    out.problems.push(format!(
                        "timer trigger for table {:?} needs \"every\" > 0 seconds",
                        t.get("table")
                    ));
                }
                _ => out.triggers.push(t),
            }
        }
        out
    }

    /// Config.squad_table.
    pub fn squad_table(&self, slot: Option<(i64, i64, i64)>, what: &str) -> Option<String> {
        let entry = slot
            .and_then(|s| self.squads.get(&s))
            .cloned()
            .unwrap_or_default();
        let name = entry
            .get(what)
            .and_then(Json::as_str)
            .map(str::to_string)
            .or_else(|| {
                let kind = entry.get("kind").map(|k| match k {
                    Json::String(s) => s.clone(),
                    o => o.to_string(),
                })?;
                self.kinds
                    .get(&kind)?
                    .get(what)
                    .and_then(Json::as_str)
                    .map(str::to_string)
            })?;
        self.tables.contains_key(&name).then_some(name)
    }

    /// Config.squad_table as wrapped: the override first (fr7_cave), then the loot file's.
    pub fn squad_table_with(
        &self,
        slot: Option<(i64, i64, i64)>,
        what: &str,
        ov: &SquadOverride<'_>,
    ) -> Option<String> {
        ov(slot, what).or_else(|| self.squad_table(slot, what))
    }

    /// loot.Triggers.due for the host-link events (file / timer triggers are not ported). -> [(table, trigger)]
    pub fn due(&self, events: &[LootIn]) -> Vec<(String, Map<String, Json>)> {
        self.due_with(events, &no_override)
    }

    /// [`LootConfig::due`] with a squad-table override (the WorldServer passes the loot cave's, crate::cave::Cave::squad_table).
    pub fn due_with(
        &self,
        events: &[LootIn],
        ov: &SquadOverride<'_>,
    ) -> Vec<(String, Map<String, Json>)> {
        // cosmo_roam own_tables (the OUTERMOST due wrapper): a squad with a table of its own rolls it, not the FR2 kill table
        let stripped: Vec<LootIn>;
        let events = if self.cosmo.contains("own_tables")
            && events.iter().any(|e| {
                e.fr2_table.is_some()
                    && (e.source == "squad_kill" || e.source == "squad_wiped")
                    && self
                        .squad_table_with(
                            e.slot,
                            if e.source == "squad_kill" {
                                "kill"
                            } else {
                                "wiped"
                            },
                            ov,
                        )
                        .is_some()
            }) {
            stripped = events
                .iter()
                .map(|e| {
                    let own = (e.source == "squad_kill" || e.source == "squad_wiped")
                        && self
                            .squad_table_with(
                                e.slot,
                                if e.source == "squad_kill" {
                                    "kill"
                                } else {
                                    "wiped"
                                },
                                ov,
                            )
                            .is_some();
                    let mut e = e.clone();
                    if own {
                        e.fr2_table = None;
                        e.fr2_label = None;
                    }
                    e
                })
                .collect();
            &stripped[..]
        } else {
            events
        };
        // fr2 kind_loot (its Triggers.due wrapper): a squad kill that carries its FR2 table rolls that table, count times, first
        let (mine, rest): (Vec<&LootIn>, Vec<&LootIn>) = events.iter().partition(|e| {
            e.source == "squad_kill"
                && e.fr2_table
                    .as_ref()
                    .is_some_and(|t| self.tables.contains_key(t))
        });
        if !mine.is_empty() {
            let mut out = Vec::new();
            for e in mine {
                for _ in 0..e.count.max(1) {
                    let mut t = Map::new();
                    t.insert("type".into(), json!("squad_kill"));
                    t.insert("slot".into(), slot_json(e.slot));
                    t.insert("alive".into(), json!(e.alive));
                    t.insert("was".into(), json!(e.was));
                    t.insert("nonce".into(), e.nonce.clone().unwrap_or(Json::Null));
                    t.insert("fr2".into(), json!(true));
                    t.insert("label".into(), json!(e.fr2_label));
                    if let Some(sh) = e.shared.as_ref().filter(|v| crate::config::truthy(v)) {
                        t.insert("shared".into(), sh.clone());
                    }
                    out.push((e.fr2_table.clone().unwrap_or_default(), t));
                }
            }
            let rest: Vec<LootIn> = rest.into_iter().cloned().collect();
            out.extend(self.due_with(&rest, ov));
            return out;
        }
        let mut out = Vec::new();
        let mut own = Vec::new();
        let shared = |e: &LootIn, m: &mut Map<String, Json>| {
            if let Some(s) = &e.shared {
                m.insert("shared".into(), s.clone());
            }
        };
        for (n, e) in events.iter().enumerate() {
            if e.source == "squad_kill" || e.source == "squad_wiped" {
                let what = if e.source == "squad_kill" {
                    "kill"
                } else {
                    "wiped"
                };
                if let Some(table) = self.squad_table_with(e.slot, what, ov) {
                    own.push(n);
                    let kind = e
                        .slot
                        .and_then(|s| self.squads.get(&s))
                        .and_then(|en| en.get("kind"))
                        .cloned();
                    for _ in 0..e.count.max(1) {
                        let mut m = Map::new();
                        m.insert("type".into(), json!(e.source));
                        m.insert("slot".into(), slot_json(e.slot));
                        m.insert("alive".into(), json!(e.alive));
                        m.insert("was".into(), json!(e.was));
                        m.insert("unit_kind".into(), kind.clone().unwrap_or(Json::Null));
                        m.insert("own_table".into(), json!(true));
                        m.insert("nonce".into(), e.nonce.clone().unwrap_or(Json::Null));
                        shared(e, &mut m);
                        out.push((table.clone(), m));
                    }
                }
            } else if e.source == "table" {
                if let Some(t) = e.table.as_ref().filter(|t| self.tables.contains_key(*t)) {
                    let mut m = Map::new();
                    m.insert("type".into(), json!("beat"));
                    m.insert("beat".into(), json!(e.beat));
                    shared(e, &mut m);
                    out.push((t.clone(), m));
                }
            }
        }
        for trig in &self.triggers {
            let kind = trig.get("type").and_then(Json::as_str).unwrap_or("");
            let table = trig
                .get("table")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            match kind {
                "file" | "timer" => {}
                "incident" => {
                    for e in events.iter().filter(|e| e.source == "incident") {
                        for record in &e.records {
                            if trig.get("slot").is_some_and(truthy)
                                && !e
                                    .slots
                                    .iter()
                                    .any(|s| slot_fits(trig.get("slot"), Some(*s)))
                            {
                                continue;
                            }
                            if incident_matches(trig.get("match"), record, e) {
                                let mut m = Map::new();
                                m.insert("type".into(), json!("incident"));
                                m.insert("record".into(), json!(record));
                                m.insert(
                                    "match".into(),
                                    trig.get("match").cloned().unwrap_or(Json::Null),
                                );
                                m.insert("squad".into(), slot_json(e.slot));
                                m.insert(
                                    "slots".into(),
                                    if e.slots.is_empty() {
                                        Json::Null
                                    } else {
                                        Json::Array(
                                            e.slots.iter().map(|s| slot_json(Some(*s))).collect(),
                                        )
                                    },
                                );
                                m.insert("nonce".into(), e.nonce.clone().unwrap_or(Json::Null));
                                out.push((table.clone(), m));
                            }
                        }
                    }
                }
                k => {
                    for (n, e) in events.iter().enumerate() {
                        if own.contains(&n) && !trig.get("slot").is_some_and(truthy) {
                            continue;
                        }
                        if e.source == k && slot_fits(trig.get("slot"), e.slot) {
                            for _ in 0..e.count.max(1) {
                                let mut m = Map::new();
                                m.insert("type".into(), json!(k));
                                m.insert("slot".into(), slot_json(e.slot));
                                m.insert("alive".into(), json!(e.alive));
                                m.insert("was".into(), json!(e.was));
                                m.insert("nonce".into(), e.nonce.clone().unwrap_or(Json::Null));
                                shared(e, &mut m);
                                out.push((table.clone(), m));
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

/// loot.incident_matches.
fn incident_matches(m: Option<&Json>, record: &[i64], e: &LootIn) -> bool {
    match m {
        None | Some(Json::Null) => true,
        Some(Json::String(s)) if s == "any" => true,
        Some(Json::Object(o)) if o.is_empty() => true,
        Some(Json::String(s)) => {
            if INCIDENT_RULES.iter().any(|r| r.0 == s) {
                if e.names.is_empty() {
                    incident_names(record).contains(&s.as_str())
                } else {
                    e.names.iter().any(|n| n == s)
                }
            } else {
                incident_words()
                    .get(s.as_str())
                    .is_some_and(|w| record.contains(w))
            }
        }
        Some(Json::Array(a)) => {
            let want: Vec<i64> = a.iter().filter_map(int_of).collect();
            record.len() >= want.len() && record[..want.len()] == want[..]
        }
        Some(Json::Object(o)) => o.iter().all(|(k, want)| {
            let Ok(pos) = k.parse::<usize>() else {
                return false;
            };
            let Some(v) = record.get(pos) else {
                return false;
            };
            match want {
                Json::Array(a) => a.iter().filter_map(int_of).any(|x| x == *v),
                w => int_of(w) == Some(*v),
            }
        }),
        _ => true,
    }
}

/// One roll's result (loot.roll).
#[derive(Clone, Debug, Default)]
pub struct Rolled {
    pub xp: i64,
    pub progression: Option<i64>,
    pub currency: Option<(Json, i64)>,
    /// (entry position, random, drop (None = nothing), quantity)
    pub drops: Vec<(usize, f64, Option<Json>, i64)>,
    pub randoms: Vec<Json>,
}

fn round6(r: f64) -> f64 {
    (r * 1e6).round() / 1e6
}

/// loot._amount.
fn amount(spec: &Json, rng: &mut PyRandom, randoms: &mut Vec<Json>) -> i64 {
    let spec = match spec {
        Json::Object(o) if o.contains_key("min") || o.contains_key("max") => {
            let lo = o.get("min").cloned().unwrap_or(json!(0));
            let hi = o.get("max").cloned().unwrap_or_else(|| lo.clone());
            json!([lo, hi])
        }
        Json::Object(o) => o
            .get("amount")
            .or_else(|| o.get("quantity"))
            .cloned()
            .unwrap_or(json!(0)),
        s => s.clone(),
    };
    if let Some(a) = spec.as_array().filter(|a| a.len() == 2) {
        let (mut lo, mut hi) = (int_of(&a[0]).unwrap_or(0), int_of(&a[1]).unwrap_or(0));
        if hi < lo {
            std::mem::swap(&mut lo, &mut hi);
        }
        let r = rng.random();
        randoms.push(json!(round6(r)));
        return lo + (hi - lo).min((r * (hi - lo + 1) as f64) as i64);
    }
    int_of(&spec).unwrap_or(0)
}

const CLASS_NAMES: [(&str, i64); 3] = [("titan", 0), ("hunter", 1), ("warlock", 2)];

fn class_fits(entry: &Json, klass: i64) -> bool {
    let Some(w) = entry.get("classes").filter(|w| truthy(w)) else {
        return true;
    };
    let list = match w {
        Json::Array(a) => a.clone(),
        o => vec![o.clone()],
    };
    list.iter().any(|x| match x {
        Json::String(s) if !s.chars().all(|c| c.is_ascii_digit()) => {
            CLASS_NAMES.iter().find(|c| c.0 == s).map(|c| c.1) == Some(klass)
        }
        v => int_of(v) == Some(klass),
    })
}

/// items.engram_index with the roll's generator.
pub(crate) fn engram_index(
    tier: &str,
    kind: &Json,
    rng: &mut PyRandom,
    second: bool,
    allowed: &BTreeMap<String, Vec<String>>,
) -> Option<(i64, String)> {
    // fr2 engram_kinds' wrapper (X8, C-X6b-4): a kind None / "any" picks among the kinds with a decode pool of the tier
    let narrowed;
    let kind = match (kind, allowed.get(&tier.to_lowercase())) {
        (Json::Null, Some(ok)) => {
            narrowed = json!(ok);
            &narrowed
        }
        (Json::String(a), Some(ok)) if a == "any" => {
            narrowed = json!(ok);
            &narrowed
        }
        _ => kind,
    };
    let tier_off = crate::content::ENGRAM_TIERS
        .iter()
        .find(|t| t.0 == tier.to_lowercase())?
        .1;
    let mut kinds: Vec<&str> = crate::content::ENGRAM_KINDS.iter().map(|k| k.0).collect();
    kinds.sort();
    let kind = match kind {
        Json::Null => kinds[(rng.random() * kinds.len() as f64) as usize % kinds.len()].to_string(),
        Json::String(s) if s == "any" => {
            kinds[(rng.random() * kinds.len() as f64) as usize % kinds.len()].to_string()
        }
        Json::Array(a) if !a.is_empty() => a[(rng.random() * a.len() as f64) as usize % a.len()]
            .as_str()?
            .to_string(),
        Json::String(s) => s.clone(),
        _ => return None,
    };
    let base = crate::content::ENGRAM_KINDS.iter().find(|k| k.0 == kind)?.1;
    Some((
        base + tier_off
            + if second {
                crate::content::ENGRAM_SECOND_SET
            } else {
                0
            },
        kind,
    ))
}

/// loot.roll: one roll of table `name` (nothing applied).
pub fn roll(cfg: &LootConfig, name: &str, rng: &mut PyRandom, klass: Option<i64>) -> Rolled {
    let mut out = Rolled::default();
    let Some(table) = cfg.tables.get(name) else {
        return out;
    };
    if let Some(xp) = table.get("xp").filter(|x| truthy(x)) {
        out.xp = amount(xp, rng, &mut out.randoms);
        if let Some(p) = xp.get("progression").and_then(int_of) {
            out.progression = Some(p);
        }
    }
    if let Some(c) = table.get("currency").filter(|c| c.is_object()) {
        let q = amount(c, rng, &mut out.randoms);
        out.currency = Some((c.clone(), q));
    }
    let all: Vec<Json> = table
        .get("drops")
        .and_then(Json::as_array)
        .map(|a| a.iter().filter(|d| d.is_object()).cloned().collect())
        .unwrap_or_default();
    let drops: Vec<(usize, Json)> = all
        .iter()
        .enumerate()
        .filter(|(_, d)| klass.is_none_or(|k| class_fits(d, k)))
        .map(|(i, d)| (i, d.clone()))
        .collect();
    let weight = |d: &Json| {
        d.get("weight")
            .and_then(Json::as_f64)
            .unwrap_or(1.0)
            .max(0.0)
    };
    let total: f64 = drops.iter().map(|(_, d)| weight(d)).sum();
    let rolls = if !drops.is_empty() && total > 0.0 {
        table.get("rolls").and_then(int_of).unwrap_or(1).max(0)
    } else {
        0
    };
    for _ in 0..rolls {
        let r = rng.random();
        out.randoms.push(json!(round6(r)));
        let (mark, mut acc) = (r * total, 0.0);
        let mut chosen = drops.len() - 1;
        for (i, (_, d)) in drops.iter().enumerate() {
            acc += weight(d);
            if mark < acc {
                chosen = i;
                break;
            }
        }
        let (number, mut drop) = drops[chosen].clone();
        if drop.get("engram").is_some_and(|e| !e.is_null())
            && drop.get("index").is_none_or(Json::is_null)
        {
            let tier = drop
                .get("engram")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            if let Some((index, kind)) = engram_index(
                &tier,
                drop.get("kind").unwrap_or(&Json::Null),
                rng,
                drop.get("second_set").is_some_and(truthy),
                &cfg.engram_kinds,
            ) {
                out.randoms.push(json!(format!("engram:{kind}")));
                drop["index"] = json!(index);
            }
        }
        let nothing = drop.get("index").is_none_or(Json::is_null)
            && drop.get("hash").is_none_or(Json::is_null);
        if nothing {
            out.drops.push((number, round6(r), None, 0));
        } else {
            let q = amount(
                drop.get("quantity").unwrap_or(&json!(1)),
                rng,
                &mut out.randoms,
            );
            out.drops.push((number, round6(r), Some(drop), q));
        }
    }
    out
}

/// cosmo_roam's loot.roll wrapper: a table's "guaranteed" drops first; with boss_legend its "legendary" (the character's first roll of
/// the table, else its chance; the count in the items state "boss_first") and its "bonus" drops. `state`: the character's items state
/// (None: no character in reach, the legendary at its chance). -> (the roll, the legendary note)
pub fn roll_cosmo(
    cfg: &LootConfig,
    name: &str,
    rng: &mut PyRandom,
    klass: Option<i64>,
    state: Option<&mut Map<String, Json>>,
) -> (Rolled, Option<Json>) {
    let mut out = roll(cfg, name, rng, klass);
    if !cfg.cosmo.contains("guaranteed") && !cfg.cosmo.contains("boss_legend") {
        materials_roll(cfg, name, rng, &mut out);
        return (out, None);
    }
    let table = cfg.tables.get(name).cloned().unwrap_or(Json::Null);
    let mut k = 0usize;
    for entry in table
        .get("guaranteed")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        if entry.is_object()
            && (entry.get("index").is_some_and(|v| !v.is_null())
                || entry.get("hash").is_some_and(|v| !v.is_null()))
        {
            out.drops.insert(k, (1000 + k, 0.0, Some(entry.clone()), 1));
            k += 1;
        }
    }
    let mut legend = None;
    let boss = cfg.cosmo.contains("boss_legend");
    if let Some(spec) = table
        .get("legendary")
        .filter(|s| s.is_object() && s.get("index").is_some_and(|v| !v.is_null()) && boss)
    {
        let r = rng.random();
        out.randoms.push(json!(round6(r)));
        let has_char = state.is_some();
        let mut kills = 0;
        if let Some(st) = state {
            let seen = st.entry("boss_first").or_insert_with(|| json!({}));
            if !seen.is_object() {
                *seen = json!({});
            }
            kills = seen.get(name).and_then(int_of).unwrap_or(0);
            seen[name] = json!(kills + 1);
        }
        let chance = spec.get("chance").and_then(Json::as_f64).unwrap_or(0.25);
        let first = spec.get("first").is_none_or(truthy) && has_char && kills == 0;
        let dropped = first || r < chance;
        if dropped {
            out.drops.insert(
                k,
                (
                    1000 + k,
                    round6(r),
                    Some(json!({"index": spec.get("index").and_then(int_of)})),
                    1,
                ),
            );
        }
        if has_char {
            legend = Some(
                json!({"table": name, "kills": kills + 1, "dropped": dropped, "first": first}),
            );
        }
    }
    if boss {
        if let Some(bonus) = table
            .get("bonus")
            .and_then(Json::as_array)
            .filter(|b| !b.is_empty())
        {
            let rolls = table
                .get("bonus_rolls")
                .and_then(int_of)
                .unwrap_or(1)
                .max(1);
            for _ in 0..rolls {
                for b in bonus {
                    let Some(bo) = b.as_object() else { continue };
                    let r = rng.random();
                    out.randoms.push(json!(round6(r)));
                    if r * 100.0 >= bo.get("chance").and_then(Json::as_f64).unwrap_or(100.0) {
                        continue;
                    }
                    let mut drop: Map<String, Json> = bo
                        .iter()
                        .filter(|(k, _)| *k != "chance")
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect();
                    if drop.get("engram").is_some_and(|e| !e.is_null())
                        && drop.get("index").is_none_or(Json::is_null)
                    {
                        let tier = drop
                            .get("engram")
                            .and_then(Json::as_str)
                            .unwrap_or("")
                            .to_string();
                        let kind = drop.get("kind").cloned().unwrap_or(Json::Null);
                        if let Some((index, kname)) = engram_index(
                            &tier,
                            &kind,
                            rng,
                            drop.get("second_set").is_some_and(truthy),
                            &cfg.engram_kinds,
                        ) {
                            out.randoms.push(json!(format!("engram:{kname}")));
                            drop.insert("index".into(), json!(index));
                        }
                    }
                    let n = 2000 + out.drops.len();
                    out.drops.push((n, round6(r), Some(Json::Object(drop)), 1));
                }
            }
        }
    }
    materials_roll(cfg, name, rng, &mut out);
    (out, legend)
}

/// raid_gear_x360 materials_roll (its loot.roll wrapper sits outside cosmo_roam's): each "materials" entry rolls its chance, then its
/// quantity; a hit is a stack drop.
fn materials_roll(cfg: &LootConfig, name: &str, rng: &mut PyRandom, out: &mut Rolled) {
    if !cfg.raid_materials {
        return;
    }
    let Some(list) = cfg
        .tables
        .get(name)
        .and_then(|t| t.get("materials"))
        .and_then(Json::as_array)
        .cloned()
    else {
        return;
    };
    for (k, m) in list.iter().enumerate() {
        let Some(mo) = m
            .as_object()
            .filter(|o| o.get("index").is_some_and(|v| !v.is_null()))
        else {
            continue;
        };
        let r = rng.random();
        out.randoms.push(json!(round6(r)));
        if r * 100.0 >= mo.get("chance").and_then(Json::as_f64).unwrap_or(100.0) {
            continue;
        }
        let q = amount(
            mo.get("quantity").unwrap_or(&json!(1)),
            rng,
            &mut out.randoms,
        );
        if q <= 0 {
            continue;
        }
        let mut drop: Map<String, Json> = mo
            .iter()
            .filter(|(k, _)| *k != "chance" && *k != "quantity")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        drop.entry("stack").or_insert(json!(true));
        out.drops
            .push((3000 + k, round6(r), Some(Json::Object(drop)), q));
    }
}

/// loot.item_info: what is known of a drop entry's item.
pub fn item_info(
    cfg: &LootConfig,
    cat: &Catalog,
    entry: &Json,
) -> Result<Map<String, Json>, String> {
    let index = match entry.get("index").filter(|v| !v.is_null()) {
        Some(i) => int_of(i).ok_or("an item needs \"index\"")?,
        None => return Err("an item needs \"index\" (or \"hash\" with a catalog file)".into()),
    };
    let mut info = cat
        .item(index)
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    if info.get("pattern").is_some_and(|p| !p.is_null())
        && !info.get("pattern_source").is_some_and(truthy)
    {
        info.insert("pattern_source".into(), json!(cat.source));
    }
    let listed = cfg
        .items
        .get(&index)
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    let from_game = info
        .get("pattern_source")
        .and_then(Json::as_str)
        .is_some_and(|s| s.contains("read from the game"));
    for (k, v) in &listed {
        if !(k == "pattern" && from_game) {
            info.insert(k.clone(), v.clone());
        }
    }
    if listed.get("pattern").is_some_and(|p| !p.is_null()) && !from_game {
        info.insert("pattern_source".into(), json!("the loot file's items"));
    }
    for key in [
        "bucket",
        "slot",
        "equip_slot",
        "instanced",
        "name",
        "pattern",
    ] {
        if let Some(v) = entry.get(key).filter(|v| !v.is_null()) {
            info.insert(key.into(), v.clone());
            if key == "pattern" {
                info.insert("pattern_source".into(), json!("the drop entry"));
            }
        }
    }
    if entry.get("stack").is_some_and(truthy) || entry.get("quantity").is_some_and(|q| !q.is_null())
    {
        info.insert("instanced".into(), json!(false));
    }
    info.insert("index".into(), json!(index));
    Ok(info)
}

impl LootIn {
    /// The Python event dict (what loot.post receives; tests and tools) -> LootIn.
    pub fn from_json(e: &Json) -> LootIn {
        let slot = e.get("slot").and_then(slot_key);
        LootIn {
            source: e
                .get("source")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string(),
            slot,
            count: e.get("count").and_then(int_of).unwrap_or(1),
            alive: e.get("alive").and_then(int_of),
            was: e.get("was").and_then(int_of),
            records: e
                .get("records")
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .map(|r| {
                            r.as_array()
                                .map(|x| x.iter().filter_map(int_of).collect())
                                .unwrap_or_default()
                        })
                        .collect()
                })
                .unwrap_or_default(),
            slots: e
                .get("slots")
                .and_then(Json::as_array)
                .map(|a| a.iter().filter_map(slot_key).collect())
                .unwrap_or_default(),
            names: e
                .get("names")
                .and_then(Json::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|n| n.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            table: e.get("table").and_then(Json::as_str).map(str::to_string),
            beat: e.get("beat").and_then(Json::as_str).map(str::to_string),
            nonce: e.get("nonce").filter(|n| n.is_object()).cloned(),
            shared: e.get("shared").filter(|n| n.is_object()).cloned(),
            fr2_table: e
                .get("fr2_table")
                .and_then(Json::as_str)
                .map(str::to_string),
            fr2_label: e
                .get("fr2_label")
                .and_then(Json::as_str)
                .map(str::to_string),
        }
    }
}
