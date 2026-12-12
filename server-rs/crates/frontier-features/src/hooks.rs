//! The section hooks XeniaDestiny's handlers lay over `sandbox.scenario_section` (each wraps the function at install; the
//! later installed runs last), in prod's load order: cosmo_roam_x360 `extras` (sandbox::cosmo_extras) and `area_tasks`
//! (SP5), cosmo_objects_x360 `sandbox_rows` and `instance_fill` (PT-C, PT2-C), cosmo_light_x360 `breach_lights` (PT2-B).
//!
//! What the hooks need (settings + their data files) is put into the sandbox document once by the content store, under
//! [`crate::sandbox::COSMO_MARK`] ([`build_mark`]); the document's store key names the settings ([`hooks_key`]), so an instance
//! never reads a file and two worlds with different settings never share a document.

use serde_json::{json, Map, Value};

use crate::json as js;
use crate::sandbox::base_name;
use crate::slots::{key_text, slot_key};

/// The settings the hooks read (a different value = a different document).
const KEYS: [&str; 5] = [
    "xdr_cosmo",
    "xdr_cosmo_extra",
    "xdr_cosmo_area_tasks",
    "xdr_cosmo_objects",
    "xdr_cosmo_light",
];

/// Default data files, relative to the destiny_re content root (the handlers' `../scenarios_roam/...`).
pub const ROAM_OBJECTS_DEFAULT: &str = "../XeniaDestiny/server/scenarios_roam/roam_objects.json";
pub const COSMO_LIGHT_DEFAULT: &str = "../XeniaDestiny/server/scenarios_roam/cosmo_light.json";
pub const SQUAD_TASKS_DEFAULT: &str = "../XeniaDestiny/server/scenarios_roam/squad_tasks.json";

fn fnv(text: &str) -> String {
    let mut x: u64 = 0xCBF2_9CE4_8422_2325;
    for b in text.as_bytes() {
        x = (x ^ *b as u64).wrapping_mul(0x0100_0000_01B3);
    }
    format!("{x:016x}")
}

/// The part of the store key that names the hooks' settings, or None when no hook is on.
pub fn hooks_key(settings: &Map<String, Value>) -> Option<String> {
    let cosmo = crate::cosmo::CosmoCfg::from_settings(settings);
    let on = cosmo
        .as_ref()
        .is_some_and(|c| c.has("extras") || c.has("squad_respawn"))
        || settings
            .get("xdr_cosmo_area_tasks")
            .is_some_and(|a| js::truthy(a.get("enabled")))
        || settings
            .get("xdr_cosmo_objects")
            .is_some_and(Value::is_object)
        || settings
            .get("xdr_cosmo_light")
            .is_some_and(Value::is_object);
    if !on {
        return None;
    }
    let mut sub = Map::new();
    for k in KEYS {
        if let Some(v) = settings.get(k) {
            sub.insert(k.into(), v.clone());
        }
    }
    Some(fnv(&Value::Object(sub).to_string()))
}

fn features(v: Option<&Value>) -> Vec<String> {
    v.and_then(|c| c.get("features"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

fn data_file(
    cfg: &Value,
    default: &str,
    read: &dyn Fn(&str) -> Result<Value, String>,
    problems: &mut Vec<String>,
) -> Value {
    let p = cfg
        .get("data")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(default);
    match read(p) {
        Ok(v) if v.is_object() => v,
        Ok(_) => Value::Object(Map::new()),
        Err(e) => {
            problems.push(format!("{p}: {e}"));
            Value::Object(Map::new())
        }
    }
}

/// The document's hook data: {"extras", "exit_on_boss", "squad_respawn", "area_tasks", "objects", "light"} (None when no
/// hook is on). `read` loads a JSON file the settings name (a failure leaves that hook without data, as the Python's {}).
pub fn build_mark(
    settings: &Map<String, Value>,
    read: &dyn Fn(&str) -> Result<Value, String>,
    problems: &mut Vec<String>,
) -> Option<Value> {
    hooks_key(settings)?;
    let cosmo = crate::cosmo::CosmoCfg::from_settings(settings);
    let extras = cosmo.as_ref().is_some_and(|c| c.has("extras"));
    let mut mark = json!({
        "extras": extras,
        "exit_on_boss": extras && cosmo.as_ref().is_some_and(|c| c.exit_on_boss),
        "squad_respawn": cosmo.as_ref().is_some_and(|c| c.has("squad_respawn")),
    });
    if let Some(at) = settings
        .get("xdr_cosmo_area_tasks")
        .filter(|a| js::truthy(a.get("enabled")))
    {
        let tasks = read(SQUAD_TASKS_DEFAULT)
            .ok()
            .and_then(|d| d.get("bundles").cloned())
            .unwrap_or(Value::Null);
        if let Some(cfg) = area_tasks_cfg(at, &tasks) {
            mark["area_tasks"] = cfg;
        }
    }
    if let Some(o) = settings.get("xdr_cosmo_objects").filter(|o| o.is_object()) {
        let f = features(Some(o));
        if f.iter()
            .any(|x| x == "sandbox_rows" || x == "instance_fill")
        {
            mark["objects"] = json!({
                "sandbox_rows": f.iter().any(|x| x == "sandbox_rows"),
                "instance_fill": f.iter().any(|x| x == "instance_fill"),
                "delay_s": o.get("delay_s").cloned().unwrap_or(Value::Null),
                "data": data_file(o, ROAM_OBJECTS_DEFAULT, read, problems),
            });
        }
    }
    if let Some(l) = settings.get("xdr_cosmo_light").filter(|o| o.is_object()) {
        if features(Some(l)).iter().any(|x| x == "breach_lights") {
            mark["light"] = data_file(l, COSMO_LIGHT_DEFAULT, read, problems);
        }
    }
    Some(mark)
}

/// `squad_objectives.pair` without a slot list: the disc's pairing, else the type-3 slot after the squad.
fn pair(text: &str, tasks: &Value) -> Option<String> {
    let k = slot_key(&Value::String(text.into()))?;
    let hit = tasks
        .get(format!("{:08X}", k.bundle))
        .and_then(|b| b.get("pair"))
        .and_then(|p| p.get(key_text(&k)));
    match hit {
        Some(Value::Array(a)) if !a.is_empty() => a[0].as_str().map(str::to_string),
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => Some(format!("{:08X}/3/{}", k.bundle, k.index as u32 + 1)),
    }
}

fn tasks_of(objective: &str, tasks: &Value) -> usize {
    let Some(k) = slot_key(&Value::String(objective.into())) else {
        return 0;
    };
    tasks
        .get(format!("{:08X}", k.bundle))
        .and_then(|b| b.get("objectives"))
        .and_then(|o| o.get(key_text(&k)))
        .and_then(|o| o.get("tasks"))
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// cosmo_roam `area_tasks_cfg`: {scenario base: {bubble: {squad: {"objective", "task", "i54", "tasks"}}}} or None.
pub fn area_tasks_cfg(raw: &Value, tasks: &Value) -> Option<Value> {
    let mut out = Map::new();
    for (scen, bubbles) in raw
        .get("areas")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        for (b, squads) in bubbles.as_object().into_iter().flatten() {
            let Some(b) = b.trim().parse::<i64>().ok() else {
                continue;
            };
            for (q, spec) in squads.as_object().into_iter().flatten() {
                let spec = match spec {
                    Value::Object(o) => o.clone(),
                    other => {
                        let mut m = Map::new();
                        m.insert("task".into(), other.clone());
                        m
                    }
                };
                let Some(key) = slot_key(&Value::String(q.clone())) else {
                    continue;
                };
                let Some(task) = spec.get("task").filter(|t| !t.is_null()).and_then(js::int) else {
                    continue;
                };
                let text = key_text(&key);
                let obj = spec
                    .get("objective")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| pair(&text, tasks));
                let Some(obj) = obj.and_then(|o| slot_key(&Value::String(o))) else {
                    continue;
                };
                let obj = key_text(&obj);
                let n = tasks_of(&obj, tasks);
                let entry = json!({
                    "objective": obj,
                    "task": task,
                    "i54": spec.get("i54").and_then(js::int).unwrap_or(1),
                    "tasks": if n == 0 { 2 } else { n.clamp(1, 24) },
                });
                let per = out
                    .entry(base_name(scen).to_string())
                    .or_insert_with(|| json!({}));
                if let Some(p) = per.as_object_mut() {
                    let bm = p.entry(b.to_string()).or_insert_with(|| json!({}));
                    if let Some(bm) = bm.as_object_mut() {
                        bm.insert(text, entry);
                    }
                }
            }
        }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

fn bubbles_of(out: &Map<String, Value>) -> Map<String, Value> {
    out.get("bubbles")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

fn list(m: &Map<String, Value>, k: &str) -> Vec<Value> {
    m.get(k)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// cosmo_roam `apply_area_tasks`.
fn area_tasks(out: &mut Map<String, Value>, scenario: &str, at: &Value) {
    let Some(per) = at.get(base_name(scenario)).and_then(Value::as_object) else {
        return;
    };
    if !out.get("bubbles").is_some_and(Value::is_object) {
        return;
    }
    let mut bubbles = bubbles_of(out);
    for (b, squads) in per {
        let Some(squads) = squads.as_object() else {
            continue;
        };
        let Some(mut bs) = bubbles.get(b).and_then(Value::as_object).cloned() else {
            continue;
        };
        let mut entries = Vec::new();
        let mut hit: Vec<String> = Vec::new();
        for e in list(&bs, "squads") {
            let Some(eo) = e
                .as_object()
                .filter(|o| !o.get("of").is_some_and(Value::is_array))
            else {
                entries.push(e);
                continue;
            };
            let sel = eo.get("select");
            let names: Option<Vec<String>> = match sel {
                Some(Value::String(s)) => Some(vec![s.clone()]),
                Some(Value::Array(a)) if a.iter().all(Value::is_string) => Some(
                    a.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect(),
                ),
                _ => None,
            };
            let Some(names) = names.filter(|n| !n.is_empty()) else {
                entries.push(e);
                continue;
            };
            let parsed: Vec<Option<String>> = names
                .iter()
                .map(|x| slot_key(&Value::String(x.clone())).map(|k| key_text(&k)))
                .collect();
            let all = parsed.iter().all(Option::is_some);
            let mine: Vec<(String, String)> = if all {
                names
                    .iter()
                    .zip(parsed.iter().flatten())
                    .filter(|(_, t)| squads.contains_key(*t))
                    .map(|(x, t)| (x.clone(), t.clone()))
                    .collect()
            } else {
                Vec::new()
            };
            let rest: Vec<&String> = names
                .iter()
                .filter(|x| !mine.iter().any(|(m, _)| m == *x))
                .collect();
            if !rest.is_empty() {
                let mut r = eo.clone();
                let v = if rest.len() > 1 || sel.is_some_and(Value::is_array) {
                    Value::Array(rest.iter().map(|x| Value::String((*x).clone())).collect())
                } else {
                    Value::String(rest[0].clone())
                };
                r.insert("select".into(), v);
                entries.push(Value::Object(r));
            }
            for (x, t) in mine {
                let spec = &squads[&t];
                let mut r = eo.clone();
                r.insert("select".into(), Value::String(x));
                for k in ["objective", "task", "i54"] {
                    r.insert(k.into(), spec.get(k).cloned().unwrap_or(Value::Null));
                }
                if let Some(o) = spec.get("objective").and_then(Value::as_str) {
                    if !hit.iter().any(|h| h == o) {
                        hit.push(o.to_string());
                    }
                }
                entries.push(Value::Object(r));
            }
        }
        bs.insert("squads".into(), Value::Array(entries));
        let mut rows = list(&bs, "objectives");
        let have: Vec<String> = rows
            .iter()
            .filter_map(|o| o.as_object())
            .map(|o| match o.get("slot") {
                Some(Value::String(s)) => s.to_uppercase(),
                Some(other) => other.to_string().to_uppercase(),
                None => "NONE".into(),
            })
            .collect();
        hit.sort();
        for obj in hit.iter().filter(|o| !have.contains(o)) {
            let n = squads
                .values()
                .find(|t| t.get("objective").and_then(Value::as_str) == Some(obj))
                .and_then(|t| t.get("tasks"))
                .and_then(js::int)
                .unwrap_or(2)
                .max(0) as usize;
            rows.push(json!({"slot": obj, "tasks": vec![1; n], "n": 1}));
        }
        bs.insert("objectives".into(), Value::Array(rows));
        bubbles.insert(b.clone(), Value::Object(bs));
    }
    out.insert("bubbles".into(), Value::Object(bubbles));
}

/// cosmo_objects `sandbox_rows`: the data's devices / squads / objectives per bubble of this exact section, "assign",
/// delay_s, a respawn the bubble lacks.
fn sandbox_rows(out: &mut Map<String, Value>, scenario: &str, o: &Value) {
    let Some(extra) = o
        .get("data")
        .and_then(|d| d.get(scenario))
        .and_then(|s| s.get("bubbles"))
        .and_then(Value::as_object)
        .filter(|e| !e.is_empty())
    else {
        return;
    };
    let delay = o.get("delay_s").and_then(js::float);
    let mut bubbles = bubbles_of(out);
    for (b, spec) in extra {
        let Some(spec) = spec.as_object() else {
            continue;
        };
        let mut cur = bubbles
            .get(b)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        for key in ["devices", "squads", "objectives"] {
            if js::truthy(spec.get(key)) {
                let mut have = list(&cur, key);
                for e in spec
                    .get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if !have.contains(e) {
                        have.push(e.clone());
                    }
                }
                cur.insert(key.into(), Value::Array(have));
            }
        }
        if let (Some(a), true) = (
            spec.get("assign").filter(|a| js::truthy(Some(a))),
            js::truthy(cur.get("squads")),
        ) {
            let picks: Vec<&Value> = a
                .get("select")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .collect();
            let squads: Vec<Value> = list(&cur, "squads")
                .into_iter()
                .map(|e| match e.as_object() {
                    Some(eo) if eo.get("select").is_some_and(|s| picks.contains(&s)) => {
                        let mut r = eo.clone();
                        r.insert(
                            "objective".into(),
                            a.get("objective").cloned().unwrap_or(Value::Null),
                        );
                        r.insert("task".into(), a.get("task").cloned().unwrap_or(json!(1)));
                        r.insert("i54".into(), a.get("i54").cloned().unwrap_or(json!(1)));
                        Value::Object(r)
                    }
                    _ => e,
                })
                .collect();
            cur.insert("squads".into(), Value::Array(squads));
        }
        if let Some(d) = delay {
            if js::truthy(spec.get("devices")) || js::truthy(spec.get("squads")) {
                cur.insert("delay".into(), json!(d));
            }
        }
        if js::truthy(spec.get("respawn")) && cur.get("respawn").is_none_or(Value::is_null) {
            cur.insert("respawn".into(), spec["respawn"].clone());
        }
        bubbles.insert(b.clone(), Value::Object(cur));
    }
    out.insert("bubbles".into(), Value::Object(bubbles));
}

/// cosmo_objects `instance_fill`: the open world's squads in the bubbles a free-roam area does not populate itself.
fn instance_fill(out: &mut Map<String, Value>, scenario: &str, o: &Value) {
    let Some(fill) = o
        .get("data")
        .and_then(|d| d.get(scenario))
        .and_then(|s| s.get("fill"))
        .filter(|f| js::truthy(f.get("bubbles")))
    else {
        return;
    };
    let own: Vec<String> = fill
        .get("own")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|b| match b {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .collect();
    let mut bubbles = bubbles_of(out);
    for (b, spec) in fill
        .get("bubbles")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let mut cur = bubbles
            .get(b)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let Some(spec) = spec.as_object() else {
            continue;
        };
        if own.contains(b) || js::truthy(cur.get("squads")) || !js::truthy(spec.get("squads")) {
            continue;
        }
        cur.insert("squads".into(), spec["squads"].clone());
        for key in ["objectives", "rows", "respawn", "delay"] {
            if spec.get(key).is_some_and(|v| !v.is_null())
                && cur.get(key).is_none_or(Value::is_null)
            {
                cur.insert(key.into(), spec[key].clone());
            }
        }
        bubbles.insert(b.clone(), Value::Object(cur));
    }
    out.insert("bubbles".into(), Value::Object(bubbles));
}

/// cosmo_light `breach_lights`: the data's devices per bubble of this exact section.
fn breach_lights(out: &mut Map<String, Value>, scenario: &str, light: &Value) {
    let Some(spec) = light
        .get("sections")
        .and_then(|s| s.get(scenario))
        .and_then(|s| s.get("bubbles"))
        .and_then(Value::as_object)
        .filter(|b| !b.is_empty())
    else {
        return;
    };
    let mut bubbles = bubbles_of(out);
    for (b, add) in spec {
        let Some(add) = add.as_object() else {
            continue;
        };
        let mut cur = bubbles
            .get(b)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut have = list(&cur, "devices");
        for e in add
            .get("devices")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if !have.contains(e) {
                have.push(e.clone());
            }
        }
        cur.insert("devices".into(), Value::Array(have));
        bubbles.insert(b.clone(), Value::Object(cur));
    }
    out.insert("bubbles".into(), Value::Object(bubbles));
}

/// Every hook after cosmo_roam's extras, in prod's install order.
pub fn after_extras(out: &mut Map<String, Value>, scenario: &str, mark: &Value) {
    if scenario.is_empty() {
        return;
    }
    if let Some(at) = mark.get("area_tasks").filter(|a| a.is_object()) {
        area_tasks(out, scenario, at);
    }
    if let Some(o) = mark.get("objects").filter(|o| o.is_object()) {
        if js::truthy(o.get("sandbox_rows")) {
            sandbox_rows(out, scenario, o);
        }
        if js::truthy(o.get("instance_fill")) {
            instance_fill(out, scenario, o);
        }
    }
    if let Some(l) = mark.get("light").filter(|l| l.is_object()) {
        breach_lights(out, scenario, l);
    }
}
