//! The sandbox document (`ah_sandbox_file`, `destiny_re/server/sre_server/sandbox.py`): what the server places in a scenario's
//! bubbles, how squads respawn, forms, and the placement rows. Pure functions over the loaded JSON; the beats they become
//! and the placement bookkeeping live in the script feature ([`crate::script`]), as the Python built the sandbox "on the
//! mission-script engine".

use std::collections::{BTreeMap, BTreeSet};

use frontier_instance::{SlotKey, TimeOfDay};
use serde_json::{json, Map, Value};

use crate::content::SandboxDoc;
use crate::json;
use crate::rng::Rng;
use crate::rows::{ACTOR_AUTH, ACTOR_TYPE, AI_OBJECTIVE_AUTH, OBJECT_AUTH, SQUAD_AUTH};
use crate::slots::{key_text, slot_key, SlotInfo};

/// a squad placement's u32 +0x48 = slot index x 65213 + time (F375)
pub const SEED_MULTIPLIER: i64 = 65213;

fn empty() -> Map<String, Value> {
    Map::new()
}

fn obj(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// BUILTIN_FORMS: "start" for the patrol's bubble 7 (research F453 / F454 / R75).
fn builtin_forms() -> Value {
    let b7 = "D7F68DA0";
    json!({"start": {"cosmo_patrols_1": {"7": {
        "in_snapshot": true,
        "squads": [
            {"select": format!("{b7}/1/17"), "objective": format!("{b7}/3/20"), "units": [1, 2, 1], "generation": 1, "i54": 1, "task": 1},
            {"select": format!("{b7}/1/35"), "objective": format!("{b7}/3/36"), "units": [2, 1], "generation": 1, "i54": 1, "task": 1},
            {"select": format!("{b7}/1/43"), "objective": format!("{b7}/3/44"), "units": [2, 1], "generation": 1, "i54": 1, "task": 0},
            {"select": format!("{b7}/1/31"), "objective": format!("{b7}/3/32"), "units": [0, 0], "generation": 0, "i54": -1, "task": -1, "seed": false},
            {"select": format!("{b7}/1/47"), "objective": format!("{b7}/3/48"), "units": [0, 0], "generation": 0, "i54": -1, "task": -1, "seed": false}],
        "objectives": [{"slot": format!("{b7}/3/20"), "tasks": [1, 1], "n": 1}, {"slot": format!("{b7}/3/32"), "tasks": [1, 1], "n": 1},
                       {"slot": format!("{b7}/3/36"), "tasks": [1, 1], "n": 1}, {"slot": format!("{b7}/3/44"), "tasks": [1], "n": 1},
                       {"slot": format!("{b7}/3/48"), "tasks": [1], "n": 1}]}}}})
}

/// the nine trip mines of the first mission's corridor: a switch ARMS them (game-modding R72)
fn arming_device(k: &SlotKey) -> bool {
    k.bundle == 0xFC0E_45A3 && k.kind == 4 && (11..20).contains(&k.index)
}

/// `map_index`: every rule whose `from` <= index adds its `add`.
fn map_index(bundle: &str, index: i64, index_map: &Value) -> i64 {
    let rules = index_map
        .get(bundle.to_uppercase())
        .and_then(Value::as_array);
    index
        + rules
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let r = r.as_array()?;
                let (from, add) = (json::int(r.first()?)?, json::int(r.get(1)?)?);
                (index >= from).then_some(add)
            })
            .sum::<i64>()
}

fn map_text(t: &str, index_map: &Value) -> String {
    let (pre, rest) = match t.strip_prefix("$slot:") {
        Some(r) => ("$slot:", r),
        None => ("", t),
    };
    let parts: Vec<&str> = rest.split('/').collect();
    if parts.len() == 3
        && parts[0].len() == 8
        && parts[0].chars().all(|c| c.is_ascii_hexdigit())
        && parts[1].chars().all(|c| c.is_ascii_digit())
        && parts[2].chars().all(|c| c.is_ascii_digit())
        && !parts[1].is_empty()
        && !parts[2].is_empty()
    {
        let b = parts[0].to_uppercase();
        let i: i64 = parts[2].parse().unwrap_or(0);
        return format!("{pre}{b}/{}/{}", parts[1], map_index(&b, i, index_map));
    }
    t.to_string()
}

/// `remap_slots`: every slot reference of the document with its index mapped through index_map.
pub fn remap_slots(v: &Value, index_map: &Value) -> Value {
    fn walk(v: &Value, key: Option<&str>, m: &Value) -> Value {
        match v {
            Value::String(s) => Value::String(map_text(s, m)),
            Value::Array(a) => {
                if matches!(key, Some("slot" | "select" | "objective"))
                    && a.len() == 3
                    && a[0].is_string()
                    && a[2].is_i64()
                {
                    let b = a[0].as_str().unwrap_or("");
                    let i = a[2].as_i64().unwrap_or(0);
                    return json!([a[0], a[1], map_index(b, i, m)]);
                }
                Value::Array(a.iter().map(|x| walk(x, key, m)).collect())
            }
            Value::Object(o) => {
                if o.contains_key("bundle")
                    && o.contains_key("type")
                    && o.get("index").is_some_and(Value::is_i64)
                {
                    let mut out = o.clone();
                    let b = match &o["bundle"] {
                        Value::String(s) => s.clone(),
                        other => format!("{:08X}", json::int(other).unwrap_or(0) as u32),
                    };
                    out.insert(
                        "index".into(),
                        Value::from(map_index(&b, o["index"].as_i64().unwrap_or(0), m)),
                    );
                    return Value::Object(out);
                }
                Value::Object(
                    o.iter()
                        .map(|(k, x)| {
                            let y = if k == "index_map" {
                                x.clone()
                            } else {
                                walk(x, Some(k), m)
                            };
                            (k.clone(), y)
                        })
                        .collect(),
                )
            }
            other => other.clone(),
        }
    }
    walk(v, None, index_map)
}

/// `content_counts` of a "content_file": research's squad_rows_<session>.json (first placement with cells per squad) or a
/// `sensor_dump.py --squads` output (wanted_per_cell).
pub fn content_file_counts(data: &Value) -> BTreeMap<SlotKey, Vec<i64>> {
    let rows = data
        .get("rows")
        .or_else(|| data.get("squads"))
        .unwrap_or(data);
    let mut out = BTreeMap::new();
    for row in rows.as_array().into_iter().flatten() {
        let Some(r) = row.as_object() else { continue };
        let Some(key) = r.get("bundle").and_then(|b| {
            slot_key(&json!([
                b,
                r.get("type").cloned().unwrap_or(json!(1)),
                r.get("index")?
            ]))
        }) else {
            continue;
        };
        let cells = if r.contains_key("fields") {
            r.get("fields").and_then(|f| f.get("cells"))
        } else {
            r.get("wanted_per_cell")
        };
        let Some(cells) = cells.and_then(Value::as_array) else {
            continue;
        };
        let c: Vec<i64> = cells.iter().filter_map(json::int).collect();
        if c.iter().any(|x| *x != 0) && !out.contains_key(&key) {
            out.insert(key, c);
        }
    }
    out
}

fn merge_bubbles(out: &mut Map<String, Value>, named: &Map<String, Value>) {
    let mut bubbles = obj(out.get("bubbles"));
    for (k, v) in obj(named.get("bubbles")) {
        bubbles.insert(k, v);
    }
    for (k, v) in named {
        out.insert(k.clone(), v.clone());
    }
    out.insert("bubbles".into(), Value::Object(bubbles));
}

/// Where a document keeps cosmo_roam_x360's section hooks (content::cosmo_mark; set by the content store, never in a file).
pub const COSMO_MARK: &str = "$xdr_cosmo";

/// `cosmo_roam_x360.base_name`: the scenario without "@variant" and "#part".
pub fn base_name(scenario: &str) -> &str {
    let s = scenario.split('@').next().unwrap_or(scenario);
    s.split('#').next().unwrap_or(s)
}

/// cosmo_roam_x360 `_install_extras`' scenario_section: the "<base>#cosmo" section's beats appended (names the section
/// already has win), its "bosses" / "squad_respawn" merged over the section's, its "beat_overrides" laid over the beats by
/// name; with exit_on_boss the `cosmo_exit_on_boss` beat enabled.
fn cosmo_extras(out: &mut Map<String, Value>, doc: &Value, scenario: &str, mark: &Value) {
    if !json::truthy(mark.get("extras")) {
        return;
    }
    let base = base_name(scenario);
    let extra = doc
        .get("scenarios")
        .and_then(|s| s.get(format!("{base}#cosmo")))
        .and_then(Value::as_object);
    if let Some(extra) = extra.filter(|_| !base.is_empty() && !scenario.ends_with("#cosmo")) {
        let mut beats: Vec<Value> = out
            .get("beats")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let names: Vec<Value> = beats
            .iter()
            .filter_map(|b| {
                b.as_object()
                    .map(|o| o.get("name").cloned().unwrap_or(Value::Null))
            })
            .collect();
        for b in extra
            .get("beats")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if b.is_object() && !names.contains(b.get("name").unwrap_or(&Value::Null)) {
                beats.push(b.clone());
            }
        }
        for key in ["bosses", "squad_respawn"] {
            if let Some(x) = extra.get(key).and_then(Value::as_object) {
                let mut m = obj(out.get(key));
                for (k, v) in x {
                    m.insert(k.clone(), v.clone());
                }
                out.insert(key.into(), Value::Object(m));
            }
        }
        if let Some(over) = extra
            .get("beat_overrides")
            .and_then(Value::as_object)
            .filter(|o| !o.is_empty())
        {
            for b in beats.iter_mut() {
                let o = b
                    .get("name")
                    .and_then(Value::as_str)
                    .and_then(|n| over.get(n))
                    .and_then(Value::as_object)
                    .cloned();
                if let (Some(o), Some(bo)) = (o, b.as_object_mut()) {
                    for (k, v) in o {
                        bo.insert(k, v);
                    }
                }
            }
        }
        out.insert("beats".into(), Value::Array(beats));
    }
    if json::truthy(mark.get("exit_on_boss")) {
        if let Some(Value::Array(beats)) = out.get_mut("beats") {
            for b in beats.iter_mut() {
                if b.get("name").and_then(Value::as_str) == Some("cosmo_exit_on_boss") {
                    if let Some(o) = b.as_object_mut() {
                        o.insert("enabled".into(), Value::Bool(true));
                    }
                }
            }
        }
    }
}

/// cosmo_roam_x360 `_install_squad_respawn`: a bubble's policy, replaced for one squad by the section's "squad_respawn"
/// {"B/T/I": {"after": "wipe" | "kill", "seconds": 900}} when the document carries the hook (no policy stays none).
pub fn squad_respawn(
    doc: &Value,
    scenario: &str,
    key: &SlotKey,
    policy: Option<Respawn>,
) -> Option<Respawn> {
    let policy = policy?;
    if !doc
        .get(COSMO_MARK)
        .is_some_and(|m| json::truthy(m.get("squad_respawn")))
    {
        return Some(policy);
    }
    for (text, spec) in obj(scenario_section(doc, scenario).get("squad_respawn")) {
        let Some(spec) = spec.as_object() else {
            continue;
        };
        if slot_key(&Value::String(text)) == Some(*key) {
            return Some(Respawn {
                after_wipe: spec.get("after").and_then(Value::as_str) != Some("kill"),
                seconds: spec.get("seconds").and_then(json::float).unwrap_or(900.0),
            });
        }
    }
    Some(policy)
}

/// `scenario_section`: the section of a scenario laid over "*"; H109 variant keys "<scenario>@<x>".
pub fn scenario_section(doc: &Value, scenario: &str) -> Map<String, Value> {
    let sections = obj(doc.get("scenarios"));
    let mut out = obj(sections.get("*"));
    let mut chain: Vec<Option<&Value>> = Vec::new();
    if let Some((base, _)) = scenario.split_once('@') {
        let var = sections.get(scenario);
        let inherit = var
            .and_then(|v| v.get("inherit"))
            .is_none_or(|i| i != &Value::Bool(false));
        if var.is_none() || !var.is_some_and(Value::is_object) || inherit {
            chain.push(sections.get(base));
        }
        chain.push(var);
    } else if !scenario.is_empty() {
        chain.push(sections.get(scenario));
    }
    for named in chain.into_iter().flatten() {
        if let Some(n) = named.as_object() {
            merge_bubbles(&mut out, n);
        }
    }
    out.remove("inherit");
    if let Some(mark) = doc.get(COSMO_MARK) {
        cosmo_extras(&mut out, doc, scenario, mark);
        crate::hooks::after_extras(&mut out, scenario, mark);
    }
    out
}

/// `form_section`: a named form for a scenario's bubble: the document's "forms" first, then the built-in ones.
pub fn form_section(
    doc: &Value,
    name: &str,
    scenario: &str,
    bubble: i64,
) -> Option<Map<String, Value>> {
    let base = scenario.split('@').next().unwrap_or(scenario);
    let builtin = builtin_forms();
    for forms in [doc.get("forms").cloned().unwrap_or(json!({})), builtin] {
        let per = forms.get(name).cloned().unwrap_or(json!({}));
        for key in [scenario, base, "*"] {
            if key.is_empty() {
                continue;
            }
            if let Some(s) = per
                .get(key)
                .and_then(|k| k.get(bubble.to_string()))
                .and_then(Value::as_object)
            {
                return Some(s.clone());
            }
        }
    }
    None
}

fn list_of(m: &Map<String, Value>, k: &str) -> Vec<Value> {
    m.get(k)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// `bubble_section`: the bubble's section over the scenario's "*" bubble, with its named form merged under it.
pub fn bubble_section(doc: &Value, scenario: &str, bubble: i64) -> Map<String, Value> {
    let section = scenario_section(doc, scenario);
    let bubbles = obj(section.get("bubbles"));
    let mut out = obj(bubbles.get("*"));
    for (k, v) in obj(bubbles.get(&bubble.to_string())) {
        out.insert(k, v);
    }
    if let Some(form_name) = out.get("form").and_then(Value::as_str).map(str::to_string) {
        match form_section(doc, &form_name, scenario, bubble) {
            Some(form) => {
                let mut merged = form.clone();
                for (k, v) in &out {
                    if k != "form" {
                        merged.insert(k.clone(), v.clone());
                    }
                }
                for k in ["squads", "objectives", "rows"] {
                    let mut l = list_of(&form, k);
                    l.extend(list_of(&out, k));
                    merged.insert(k.into(), Value::Array(l));
                }
                merged.insert("form_name".into(), Value::String(form_name));
                out = merged;
            }
            None => {
                out.insert("form_missing".into(), Value::String(form_name));
            }
        }
    }
    out
}

/// `bubbles_named`: the bubble indices the document names for a scenario (not "*").
pub fn bubbles_named(doc: &Value, scenario: &str) -> Vec<i64> {
    let mut out: Vec<i64> = obj(scenario_section(doc, scenario).get("bubbles"))
        .keys()
        .filter_map(|k| k.parse::<i64>().ok())
        .collect();
    out.sort_unstable();
    out
}

/// A respawn policy: after "wipe" (the squad's last unit) or "kill" (every unit), `seconds` later.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Respawn {
    pub after_wipe: bool,
    pub seconds: f64,
}

/// `respawn_policy`.
pub fn respawn_policy(doc: &Value, scenario: &str, bubble: i64) -> Option<Respawn> {
    if doc.get("global").and_then(|g| g.get("respawn")) == Some(&Value::Bool(false)) {
        return None;
    }
    let policy = bubble_section(doc, scenario, bubble)
        .get("respawn")
        .cloned();
    match policy {
        None | Some(Value::Null) | Some(Value::Bool(false)) => None,
        Some(Value::String(s)) if s == "never" => None,
        Some(Value::Object(o)) => Some(Respawn {
            after_wipe: o.get("after").and_then(Value::as_str) != Some("kill"),
            seconds: o.get("seconds").and_then(json::float).unwrap_or(60.0),
        }),
        Some(_) => Some(Respawn {
            after_wipe: true,
            seconds: 60.0,
        }),
    }
}

/// `_leave_policy`: the bubble's "on_leave", else the scenario's, else the setting.
pub fn leave_policy(doc: Option<&Value>, scenario: &str, bubble: i64, setting: &str) -> String {
    if let Some(doc) = doc {
        let b = bubble_section(doc, scenario, bubble);
        let found = b
            .get("on_leave")
            .filter(|v| json::truthy(Some(v)))
            .cloned()
            .or_else(|| {
                scenario_section(doc, scenario)
                    .get("on_leave")
                    .filter(|v| json::truthy(Some(v)))
                    .cloned()
            });
        if let Some(Value::String(s)) = found {
            return s;
        }
    }
    setting.to_string()
}

/// `ah_overrides`: the instance settings the document sets for a scenario - the time of day (per bubble where a bubble
/// names its own) and the arming of triggers (`ah_arm_triggers`'s value form). For the router / V2: InstanceConfig.time_of_day
/// and the features' `ah_arm_triggers` setting.
pub fn ah_overrides(doc: &Value, scenario: &str) -> (Option<TimeOfDay>, Option<Value>) {
    let section = scenario_section(doc, scenario);
    let default = section.get("time_of_day").and_then(json::float);
    let mut per = Vec::new();
    let mut arm = Map::new();
    for (k, b) in obj(section.get("bubbles")) {
        if k == "*" {
            continue;
        }
        let Ok(idx) = k.parse::<u8>() else { continue };
        if let Some(t) = b.get("time_of_day").and_then(json::float) {
            per.push((idx, t as f32));
        }
        if let Some(a) = b.get("arm_triggers") {
            arm.insert(k.clone(), Value::Bool(json::truthy(Some(a))));
        }
    }
    let tod = if per.is_empty() {
        default.map(|d| TimeOfDay::All(d as f32))
    } else {
        Some(TimeOfDay::PerBubble {
            bubbles: per,
            default: default.map(|d| d as f32),
        })
    };
    let arm_v = if !arm.is_empty() {
        arm.insert(
            "default".into(),
            Value::Bool(json::truthy(section.get("arm_triggers"))),
        );
        Some(Value::Object(arm))
    } else {
        section
            .get("arm_triggers")
            .map(|a| Value::Bool(json::truthy(Some(a))))
    };
    (tod, arm_v)
}

/// `select`: the slots of `slots` (one bubble's) a selector names: "all", "B/T/I", a list of those, {"index": n | [..]},
/// {"bundle": ".."}.
pub fn select(
    spec: Option<&Value>,
    slots: &[&SlotInfo],
    slot_type: u16,
) -> (Vec<SlotKey>, Vec<String>) {
    let own: Vec<SlotKey> = slots
        .iter()
        .filter(|s| s.key.kind == slot_type && s.record)
        .map(|s| s.key)
        .collect();
    match spec {
        None | Some(Value::Null) => return (own, Vec::new()),
        Some(Value::String(s)) if s == "all" || s == "*" => return (own, Vec::new()),
        Some(Value::Object(o)) => {
            let wanted: Option<BTreeSet<i64>> = o.get("index").map(|w| {
                json::one_or_many(Some(w))
                    .iter()
                    .filter_map(|x| json::int(x))
                    .collect()
            });
            let bundle = o
                .get("bundle")
                .filter(|b| json::truthy(Some(b)))
                .and_then(|b| slot_key(&json!([b, 0, 0])))
                .map(|k| k.bundle);
            return (
                own.into_iter()
                    .filter(|k| {
                        wanted
                            .as_ref()
                            .is_none_or(|w| w.contains(&(k.index as i64)))
                            && bundle.is_none_or(|b| k.bundle == b)
                    })
                    .collect(),
                Vec::new(),
            );
        }
        _ => {}
    }
    let spec = spec.unwrap_or(&Value::Null);
    let items: Vec<&Value> = match spec {
        Value::Array(a) if !(a.len() == 3 && a[1].is_number()) => a.iter().collect(),
        other => vec![other],
    };
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for it in items {
        match slot_key(it) {
            Some(k) => out.push(k),
            None => problems.push(format!("select {it}: expected \"<bundle>/<type>/<index>\"")),
        }
    }
    (out, problems)
}

/// R231 / F777: "units": null (or "cells": false) = a squad placed WITHOUT cells.
pub fn cellless(entry: &Map<String, Value>) -> bool {
    entry.get("cells") == Some(&Value::Bool(false)) || entry.get("units") == Some(&Value::Null)
}

fn slot_json(k: &SlotKey) -> Value {
    json!({"bundle": format!("{:08X}", k.bundle), "type": k.kind, "index": k.index})
}

fn ref_json(k: &SlotKey) -> Value {
    json!({"0": k.bundle, "4": k.kind, "6": k.index})
}

/// `squad_value`: the Auth value of a squad placement, as a row "value" ("$time+N" where the seed goes). -> (value, problems)
pub fn squad_value(
    key: &SlotKey,
    entry: &Map<String, Value>,
    generation: i64,
    counts: &[i64],
    slots: &[&SlotInfo],
) -> (Value, Vec<String>) {
    let mut problems = Vec::new();
    let mut location = None;
    if let Some(task) = entry.get("task").filter(|t| !t.is_null()) {
        let objective = entry
            .get("objective")
            .filter(|o| json::truthy(Some(o)))
            .and_then(slot_key)
            .or_else(|| {
                slots
                    .iter()
                    .find(|s| s.key.kind == 3 && s.key.bundle == key.bundle)
                    .map(|s| s.key)
            });
        match objective {
            None => problems.push(format!(
                "{}: task {task} needs an AI-objective slot (\"objective\"); placed without",
                key_text(key)
            )),
            Some(o) => {
                let i54 = entry.get("i54").and_then(json::int).unwrap_or(0);
                location = Some((o, i54, json::int(task).unwrap_or(0)));
            }
        }
    }
    let seed = entry.get("seed").is_none_or(|s| json::truthy(Some(s)));
    let hold = entry.get("hold").and_then(json::int).unwrap_or(0);
    let mut v = Map::new();
    v.insert("92".into(), json!(0)); // +0x5C mode
    v.insert("93".into(), json!(hold)); // +0x5D hold
    if !cellless(entry) {
        v.insert("44".into(), json!({"0": counts.len(), "4": counts})); // +0x2C
    }
    v.insert("68".into(), json!(generation)); // +0x44
    if let Some((o, a, b)) = location {
        v.insert("0".into(), ref_json(&o));
        v.insert("84".into(), json!(a)); // +0x54
        v.insert("88".into(), json!(b)); // +0x58
        v.insert("76".into(), json!(1)); // +0x4C
    }
    if seed {
        v.insert(
            "72".into(),
            json!(format!("$time+{}", key.index as i64 * SEED_MULTIPLIER)),
        ); // +0x48
    }
    (Value::Object(v), problems)
}

/// One placed squad (`placed[key]`): what the respawn and the take-back rebuild it from.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub counts: Vec<i64>,
    pub entry: Map<String, Value>,
    pub generation: i64,
    pub bubble: i64,
    pub cleared: bool,
    pub source: String,
    /// its own respawn (squad_objectives' spec "respawn"): None = the bubble's policy
    pub respawn: Option<OwnRespawn>,
}

/// A placement's own respawn rule (squad_objectives `policy_for`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OwnRespawn {
    Never,
    Policy(Respawn),
}

impl OwnRespawn {
    /// A spec's "respawn": "never" | {"after", "seconds"} | null.
    pub fn from_json(v: Option<&Value>) -> Option<OwnRespawn> {
        match v? {
            Value::String(s) if s == "never" => Some(OwnRespawn::Never),
            Value::Object(o) => Some(OwnRespawn::Policy(Respawn {
                after_wipe: o.get("after").and_then(Value::as_str) != Some("kill"),
                seconds: o.get("seconds").and_then(json::float).unwrap_or(60.0),
            })),
            _ => None,
        }
    }
}

/// `pick_count`: k, [lo, hi], or a share 0 < p < 1 of n.
pub fn pick_count(spec: Option<&Value>, n: usize, rng: &mut Rng) -> usize {
    match spec {
        None | Some(Value::Null) | Some(Value::Bool(_)) => n,
        Some(Value::Array(a)) if a.len() == 2 => {
            let (x, y) = (json::int(&a[0]).unwrap_or(0), json::int(&a[1]).unwrap_or(0));
            let (lo, hi) = (x.min(y), x.max(y));
            rng.randint(lo, hi).clamp(0, n as i64) as usize
        }
        Some(Value::Number(f)) if f.is_f64() && f.as_f64().is_some_and(|p| p > 0.0 && p < 1.0) => {
            let p = f.as_f64().unwrap_or(0.0);
            let whole = (p * n as f64) as usize;
            let extra = (rng.random() < p * n as f64 - whole as f64) as usize;
            (whole + extra).min(n)
        }
        Some(v) => json::int(v)
            .map(|k| k.clamp(0, n as i64) as usize)
            .unwrap_or(n),
    }
}

/// The rows, notes and placements of one placement (`placement_rows`).
#[derive(Clone, Debug, Default)]
pub struct Placement {
    pub rows: Vec<Value>,
    pub notes: Vec<String>,
    pub placed: BTreeMap<SlotKey, Placed>,
    /// the keys of `placed` in placement order (the Python's `placed` dict order; X9: take-backs clear in this order)
    pub order: Vec<SlotKey>,
}

/// `unit_budget`: the bubble section's "unit_budget", else the scenario's, else ah_unit_budget.
fn unit_budget(doc: &Value, setting: i64, scenario: &str, section: &Map<String, Value>) -> i64 {
    if let Some(v) = section.get("unit_budget") {
        return json::int(v).unwrap_or(0).max(0);
    }
    if let Some(v) = scenario_section(doc, scenario).get("unit_budget") {
        return json::int(v).unwrap_or(0).max(0);
    }
    setting
}

struct PlanItem {
    key: SlotKey,
    entry: Map<String, Value>,
    counts: Vec<i64>,
    drawn: bool,
}

/// `trim_to_budget` (F714): drawn squads first (the last listed first), then explicit ones; a squad is left out whole
/// while that does not go below the budget, else its last cells are lowered.
fn trim_to_budget(
    plan: Vec<PlanItem>,
    budget: i64,
    notes: &mut Vec<String>,
) -> (Vec<PlanItem>, Vec<PlanItem>) {
    let mut total: i64 = plan.iter().map(|p| p.counts.iter().sum::<i64>()).sum();
    if budget <= 0 || total <= budget {
        return (plan, Vec::new());
    }
    let asked = total;
    let mut plan: Vec<Option<PlanItem>> = plan.into_iter().map(Some).collect();
    let n = plan.len();
    let order: Vec<usize> = (0..n)
        .rev()
        .filter(|i| plan[*i].as_ref().is_some_and(|p| p.drawn))
        .chain(
            (0..n)
                .rev()
                .filter(|i| plan[*i].as_ref().is_some_and(|p| !p.drawn)),
        )
        .collect();
    let mut gone = Vec::new();
    let (mut dropped, mut lowered) = (Vec::new(), Vec::new());
    for i in order {
        if total <= budget {
            break;
        }
        let Some(p) = plan[i].as_mut() else { continue };
        let units: i64 = p.counts.iter().sum();
        if units <= total - budget {
            total -= units;
            dropped.push(key_text(&p.key));
            gone.push(i);
            continue;
        }
        for c in (0..p.counts.len()).rev() {
            let take = p.counts[c].min(total - budget);
            p.counts[c] -= take;
            total -= take;
            if total <= budget {
                break;
            }
        }
        lowered.push(key_text(&p.key));
    }
    let mut note = format!(
        "unit budget {budget}: asked {asked} units, placed {total}; left out {} squad(s)",
        dropped.len()
    );
    if !dropped.is_empty() {
        note += &format!(
            " ({})",
            dropped
                .iter()
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !lowered.is_empty() {
        note += &format!(", lowered {}", lowered.join(", "));
    }
    notes.push(note);
    let mut kept = Vec::new();
    let mut out = Vec::new();
    for (i, p) in plan.into_iter().enumerate() {
        if let Some(p) = p {
            if gone.contains(&i) {
                out.push(p);
            } else {
                kept.push(p);
            }
        }
    }
    (kept, out)
}

/// Where a placement comes from: the bubble's own section, or another section (a form, a "then" step, an encounter's).
pub enum SectionSource<'a> {
    Bubble,
    Given(&'a Map<String, Value>),
}

/// `placement_rows`: the rows (row entries, "$time" unresolved) of what the sandbox places in `bubble` (or of a given section).
#[allow(clippy::too_many_arguments)]
pub fn placement_rows(
    sd: &SandboxDoc,
    unit_budget_setting: i64,
    scenario: &str,
    bubble: i64,
    slots: &[&SlotInfo],
    generations: &BTreeMap<SlotKey, i64>,
    source: SectionSource,
    rng: &mut Rng,
) -> Placement {
    let doc = &sd.doc;
    let (section, own) = match source {
        SectionSource::Bubble => (bubble_section(doc, scenario, bubble), true),
        SectionSource::Given(s) => (s.clone(), json::truthy(s.get("in_snapshot"))),
    };
    let budget = if own {
        unit_budget(doc, unit_budget_setting, scenario, &section)
    } else {
        0
    };
    let listed: BTreeSet<SlotKey> = slots.iter().map(|s| s.key).collect();
    let strict = (json::truthy(doc.get("strict_slots"))
        || json::truthy(scenario_section(doc, scenario).get("strict_slots")))
        && !listed.is_empty();
    let mut dropped = Vec::new();
    let absent = |k: &SlotKey, dropped: &mut Vec<String>| {
        if strict && !listed.contains(k) {
            dropped.push(key_text(k));
            true
        } else {
            false
        }
    };
    let default_units: Vec<i64> = json::one_or_many(doc.get("default_units"))
        .iter()
        .filter_map(|x| json::int(x))
        .collect();
    let default_units = if default_units.is_empty() {
        vec![1]
    } else {
        default_units
    };
    let mut out = Placement::default();
    // expand_groups (R142)
    let mut entries: Vec<(Map<String, Value>, bool)> = Vec::new();
    let (mut undrawn, mut drawn_obj) = (BTreeSet::new(), BTreeSet::new());
    for e in list_of(&section, "squads") {
        match e.as_object() {
            Some(g) if g.get("of").is_some_and(Value::is_array) => {
                let members: Vec<Map<String, Value>> = g["of"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m.as_object().cloned())
                    .collect();
                let k = pick_count(g.get("pick"), members.len(), rng);
                let chosen: Vec<usize> = if k < members.len() {
                    rng.sample(members.len(), k)
                } else {
                    (0..members.len()).collect()
                };
                let mut names = Vec::new();
                for (i, m) in members.into_iter().enumerate() {
                    let o = m
                        .get("objective")
                        .filter(|o| json::truthy(Some(o)))
                        .and_then(slot_key);
                    if chosen.contains(&i) {
                        if let Some(o) = o {
                            drawn_obj.insert(o);
                        }
                        names.push(m.get("select").map(|s| s.to_string()).unwrap_or_default());
                        entries.push((m, true));
                    } else if let Some(o) = o {
                        undrawn.insert(o);
                    }
                }
                let label = g
                    .get("name")
                    .and_then(Value::as_str)
                    .map(|n| format!(" {n}"))
                    .unwrap_or_default();
                out.notes.push(format!(
                    "group{label}: {k} of {} entries drawn ({})",
                    g["of"].as_array().map_or(0, Vec::len),
                    names.iter().take(8).cloned().collect::<Vec<_>>().join(", ")
                ));
            }
            Some(m) => {
                if let Some(o) = m
                    .get("objective")
                    .filter(|o| json::truthy(Some(o)))
                    .and_then(slot_key)
                {
                    drawn_obj.insert(o);
                }
                entries.push((m.clone(), false));
            }
            None => out.notes.push(format!("squads: {e} is not an object")),
        }
    }
    let mut skipped_objectives: BTreeSet<SlotKey> =
        undrawn.difference(&drawn_obj).copied().collect();
    let mut plan = Vec::new();
    let mut unknown = Vec::new();
    for (entry, grouped) in entries {
        let (mut keys, problems) = select(entry.get("select").or(Some(&json!("all"))), slots, 1);
        out.notes.extend(problems);
        keys.retain(|k| !absent(k, &mut dropped));
        let picked = entry.get("pick").is_some_and(|p| !p.is_null());
        if picked {
            let k = pick_count(entry.get("pick"), keys.len(), rng);
            if k < keys.len() {
                let idx = rng.sample(keys.len(), k);
                let mut chosen: Vec<SlotKey> = idx.into_iter().map(|i| keys[i]).collect();
                chosen.sort();
                keys = chosen;
            }
        }
        for key in keys {
            if cellless(&entry) {
                plan.push(PlanItem {
                    key,
                    entry: entry.clone(),
                    counts: Vec::new(),
                    drawn: picked || grouped,
                });
                continue;
            }
            let units = entry.get("units").cloned().unwrap_or(json!("content"));
            let counts = if units == json!("content") {
                match sd.counts.get(&key) {
                    Some(c) => c.clone(),
                    None => {
                        unknown.push(key_text(&key));
                        default_units.clone()
                    }
                }
            } else {
                json::one_or_many(Some(&units))
                    .iter()
                    .filter_map(|x| json::int(x))
                    .collect()
            };
            plan.push(PlanItem {
                key,
                entry: entry.clone(),
                counts,
                drawn: picked || grouped,
            });
        }
    }
    if budget > 0 {
        let (kept, gone) = trim_to_budget(plan, budget, &mut out.notes);
        let named: BTreeSet<SlotKey> = kept
            .iter()
            .filter_map(|p| p.entry.get("objective").and_then(slot_key))
            .collect();
        for p in &gone {
            if let Some(o) = p.entry.get("objective").and_then(slot_key) {
                if !named.contains(&o) {
                    skipped_objectives.insert(o);
                }
            }
        }
        plan = kept;
    }
    for p in plan {
        let generation = generations
            .get(&p.key)
            .copied()
            .unwrap_or_else(|| p.entry.get("generation").and_then(json::int).unwrap_or(1));
        let (value, problems) = squad_value(&p.key, &p.entry, generation, &p.counts, slots);
        out.notes.extend(problems);
        out.rows.push(json!({"slot": slot_json(&SlotKey { kind: 1, ..p.key }), "auth": format!("{SQUAD_AUTH:08X}"),
                             "has_sense": true, "value": value}));
        if !out.placed.contains_key(&p.key) {
            out.order.push(p.key);
        }
        out.placed.insert(
            p.key,
            Placed {
                counts: p.counts,
                entry: p.entry,
                generation,
                bubble,
                cleared: false,
                source: String::new(),
                respawn: None,
            },
        );
    }
    if !unknown.is_empty() {
        out.notes.push(format!(
            "content count not known for {} squad(s), placed with {:?} unit(s) per cell: {}",
            unknown.len(),
            default_units,
            unknown
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for spec in list_of(&section, "objectives") {
        let Some(key) = spec.get("slot").and_then(slot_key) else {
            out.notes.push(format!(
                "objectives: {spec} is not {{\"slot\", \"tasks\", \"n\"}}"
            ));
            continue;
        };
        if absent(&key, &mut dropped) || skipped_objectives.contains(&key) {
            continue;
        }
        let has_sense = slots
            .iter()
            .find(|s| s.key == key)
            .map(|s| s.sense.is_some())
            .unwrap_or(true);
        let mut tasks = Map::new();
        for (i, t) in json::one_or_many(spec.get("tasks")).iter().enumerate() {
            tasks.insert(i.to_string(), json!(json::int(t).unwrap_or(0)));
        }
        let mut value = Map::new();
        value.insert("0".into(), Value::Object(tasks));
        value.insert(
            "24".into(),
            json!(spec.get("n").and_then(json::int).unwrap_or(1)),
        ); // +0x18
        out.rows.push(
            json!({"slot": slot_json(&key), "auth": format!("{AI_OBJECTIVE_AUTH:08X}"),
                             "has_sense": has_sense, "value": Value::Object(value)}),
        );
    }
    for spec in list_of(&section, "rows") {
        let Some(s) = spec.as_object().filter(|s| s.contains_key("slot")) else {
            out.notes.push(format!("rows: {spec} has no slot"));
            continue;
        };
        let key = s.get("slot").and_then(slot_key);
        if key.is_some_and(|k| absent(&k, &mut dropped)) {
            continue;
        }
        let mut e = s.clone();
        if let Some(k) = key {
            e.insert("slot".into(), slot_json(&k));
        }
        out.rows.push(Value::Object(e));
    }
    for raw in list_of(&section, "actors") {
        let entry = match raw {
            Value::Object(o) => o,
            other => {
                let mut m = empty();
                m.insert("select".into(), other);
                m
            }
        };
        let (mut keys, problems) = select(
            entry.get("select").or(Some(&json!("all"))),
            slots,
            ACTOR_TYPE,
        );
        out.notes.extend(problems);
        let actor_auth = Some(ACTOR_AUTH);
        keys.retain(|k| {
            k.kind == ACTOR_TYPE
                && !absent(k, &mut dropped)
                && slots
                    .iter()
                    .find(|s| s.key == *k)
                    .map(|s| s.auth)
                    .is_none_or(|a| a.is_none() || a == actor_auth)
        });
        if let Some(ex) = entry.get("except").filter(|e| !e.is_null()) {
            let (skip, problems) = select(Some(ex), slots, ACTOR_TYPE);
            out.notes.extend(problems);
            keys.retain(|k| !skip.contains(k));
        }
        if entry.get("pick").is_some_and(|p| !p.is_null()) {
            let k = pick_count(entry.get("pick"), keys.len(), rng);
            if k < keys.len() {
                let idx = rng.sample(keys.len(), k);
                let mut chosen: Vec<SlotKey> = idx.into_iter().map(|i| keys[i]).collect();
                chosen.sort();
                keys = chosen;
            }
        }
        let sel_all = matches!(entry.get("select"), None | Some(Value::Null))
            || entry
                .get("select")
                .and_then(Value::as_str)
                .is_some_and(|s| s == "all" || s == "*");
        if keys.is_empty() && sel_all {
            out.notes.push(if slots.is_empty() {
                "actors: no slot list for this bubble yet (ah_sensors_file): nothing to spawn"
                    .into()
            } else {
                "actors: the bubble's slot list has no actor slot (type 2)".into()
            });
        }
        let spawn = entry.get("spawn").is_none_or(|s| json::truthy(Some(s)));
        let generation = entry.get("generation").and_then(json::int).unwrap_or(1);
        for k in &keys {
            out.rows
                .push(json!({"slot": slot_json(k), "builder": "actor",
                                 "args": {"spawn": spawn, "generation": generation}}));
        }
        if !keys.is_empty() {
            out.notes
                .push(format!("actors: {} actor slot(s) spawned", keys.len()));
        }
    }
    if !dropped.is_empty() {
        out.notes.push(format!(
            "strict_slots: {} row(s) left out, their slots are not in this bubble's slot list with that type (check index_map): {}",
            dropped.len(),
            dropped.iter().take(10).cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    if let Some(m) = section.get("form_missing") {
        out.notes.push(format!(
            "form {m}: no such form for this scenario and bubble"
        ));
    }
    for device in list_of(&section, "devices") {
        let spec = match &device {
            Value::Object(o) => o.clone(),
            other => {
                let mut m = empty();
                m.insert("slot".into(), other.clone());
                m
            }
        };
        let Some(key) = spec.get("slot").and_then(slot_key) else {
            out.notes.push(format!("devices: {device} is not a slot"));
            continue;
        };
        if absent(&key, &mut dropped) {
            continue;
        }
        if arming_device(&key) && !json::truthy(spec.get("arm")) {
            out.notes.push(format!(
                "devices: {} left out - switching it ARMS it (a trip mine of the first mission's bubble 3, R72); \"arm\": true in its entry if that is meant",
                key_text(&key)
            ));
            continue;
        }
        let switch = match spec.get("value") {
            Some(Value::Null) => Value::Null,
            Some(v) => json!(json::float(v).unwrap_or(1.0)),
            None => json!(1.0),
        };
        out.rows.push(json!({"slot": slot_json(&key), "auth": format!("{OBJECT_AUTH:08X}"), "has_sense": true,
                             "builder": "object", "args": {"exists": true,
                             "generation": spec.get("generation").and_then(json::int).unwrap_or(1),
                             "records": [{"switch": switch, "serial": spec.get("serial").and_then(json::int).unwrap_or(1)}]}}));
    }
    out
}

/// The clear form of a placed squad (`_clear_keys`): a new generation, wanted counts 0, removal mode 0, no task / seed.
pub fn clear_row(key: &SlotKey, info: &Placed, generation: i64, slots: &[&SlotInfo]) -> Value {
    let mut entry = info.entry.clone();
    entry.insert("task".into(), Value::Null);
    entry.insert("seed".into(), Value::Bool(false));
    entry.insert("hold".into(), json!(0));
    let n = info.counts.len().max(1);
    let (value, _p) = squad_value(key, &entry, generation, &vec![0; n], slots);
    json!({"slot": slot_json(key), "auth": format!("{SQUAD_AUTH:08X}"), "has_sense": true, "value": value})
}

/// A squad's placement row again (`_sandbox_loss`'s respawn: the same entry and counts, a new generation).
pub fn squad_row(
    key: &SlotKey,
    info: &Placed,
    generation: i64,
    slots: &[&SlotInfo],
) -> (Value, Vec<String>) {
    let (value, problems) = squad_value(key, &info.entry, generation, &info.counts, slots);
    (
        json!({"slot": slot_json(key), "auth": format!("{SQUAD_AUTH:08X}"), "has_sense": true, "value": value}),
        problems,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slots::SlotList;

    fn doc() -> SandboxDoc {
        SandboxDoc {
            doc: json!({
                "global": {"respawn": true},
                "scenarios": {
                    "*": {"bubbles": {"*": {"delay": 1.0}}},
                    "cosmo_x": {"time_of_day": 0.4, "on_leave": "clear", "bubbles": {
                        "7": {"squads": [{"select": "0BADF00D/1/5", "units": [2, 1]}], "respawn": {"after": "kill", "seconds": 30},
                              "devices": ["0BADF00D/4/2"], "time_of_day": 0.25},
                        "9": {"form": "start2", "arm_triggers": true}}},
                    "cosmo_x@120": {"bubbles": {"7": {"respawn": "never"}}}},
                "forms": {"start2": {"*": {"9": {"squads": [{"select": "0BADF00D/1/9", "units": 3}]}}}}}),
            counts: BTreeMap::new(),
        }
    }

    #[test]
    fn sections_forms_policies() {
        let d = doc();
        let b7 = bubble_section(&d.doc, "cosmo_x", 7);
        assert_eq!(b7.get("delay"), Some(&json!(1.0)));
        assert_eq!(
            respawn_policy(&d.doc, "cosmo_x", 7),
            Some(Respawn {
                after_wipe: false,
                seconds: 30.0
            })
        );
        assert_eq!(respawn_policy(&d.doc, "cosmo_x@120", 7), None);
        let b9 = bubble_section(&d.doc, "cosmo_x", 9);
        assert_eq!(b9.get("form_name"), Some(&json!("start2")));
        assert_eq!(list_of(&b9, "squads").len(), 1);
        assert_eq!(bubbles_named(&d.doc, "cosmo_x"), vec![7, 9]);
        assert_eq!(leave_policy(Some(&d.doc), "cosmo_x", 7, "keep"), "clear");
        let (tod, arm) = ah_overrides(&d.doc, "cosmo_x");
        assert_eq!(
            tod,
            Some(TimeOfDay::PerBubble {
                bubbles: vec![(7, 0.25)],
                default: Some(0.4)
            })
        );
        assert_eq!(arm, Some(json!({"9": true, "default": false})));
        assert!(form_section(&d.doc, "start", "cosmo_patrols_1", 7).is_some());
    }

    #[test]
    fn placement_of_a_bubble() {
        let d = doc();
        let slots = SlotList::from_dump(&json!({"slots": [
            {"slot": 1, "bundle": "0BADF00D", "type": 1, "index": 5, "bubble": 7, "auth": "8080071E", "sense": "80800357"},
            {"slot": 2, "bundle": "0BADF00D", "type": 4, "index": 2, "bubble": 7, "auth": "808007D9", "sense": "80800387"}]}))
        .unwrap();
        let b = slots.bubble(7);
        let mut rng = Rng::new(1);
        let p = placement_rows(
            &d,
            0,
            "cosmo_x",
            7,
            &b,
            &BTreeMap::new(),
            SectionSource::Bubble,
            &mut rng,
        );
        assert_eq!(p.rows.len(), 2);
        let k = slot_key(&json!("0BADF00D/1/5")).unwrap();
        assert_eq!(p.placed[&k].counts, vec![2, 1]);
        assert_eq!(
            p.rows[0]["value"]["72"],
            json!(format!("$time+{}", 5 * SEED_MULTIPLIER))
        );
        assert_eq!(p.rows[1]["builder"], json!("object"));
    }

    #[test]
    fn budget_trims_drawn_first() {
        let mut notes = Vec::new();
        let k = |i| SlotKey {
            bundle: 1,
            kind: 1,
            index: i,
        };
        let plan = vec![
            PlanItem {
                key: k(1),
                entry: empty(),
                counts: vec![4],
                drawn: false,
            },
            PlanItem {
                key: k(2),
                entry: empty(),
                counts: vec![3],
                drawn: true,
            },
        ];
        let (kept, gone) = trim_to_budget(plan, 4, &mut notes);
        assert_eq!(kept.len(), 1);
        assert_eq!(gone[0].key, k(2));
        assert!(notes[0].starts_with("unit budget 4: asked 7 units, placed 4"));
    }

    #[test]
    fn index_map_remaps() {
        let d = json!({"index_map": {"634863C2": [[16, 1]]}, "scenarios": {"x": {"bubbles": {"1": {
            "squads": [{"select": "634863C2/1/20"}, {"select": "634863C2/1/3"}], "devices": [{"slot": ["634863C2", 4, 17]}]}}}}});
        let m = remap_slots(&d, &d["index_map"]);
        let s = &m["scenarios"]["x"]["bubbles"]["1"];
        assert_eq!(s["squads"][0]["select"], json!("634863C2/1/21"));
        assert_eq!(s["squads"][1]["select"], json!("634863C2/1/3"));
        assert_eq!(s["devices"][0]["slot"], json!(["634863C2", 4, 18]));
    }
}
