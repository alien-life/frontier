//! XeniaDestiny M5 W1 the Earth missions' objective images (XeniaDestiny/server/handlers/m5_objectives_x360.py `merged_entry`): a
//! `player_objective` row entry (slot type 32, no value, no "$" facts in its args) of a scenario that has a captured image of (slot, state)
//! in `<earth root>/<scenario>/objective_images.json` starts from that image - the waypoint markers (+0x40, ten 0x40-byte entries) the
//! script's builder rows lack - and the builder's members are laid over it; the row then goes as a value with Auth 0x80802A1B and no Sense.
//! `args["image"]` = "3#1" picks a later image of the state. Marker entries the image does not name are the "unused" entry; a captured
//! v230 kind becomes the 1.00 kind byte by `xdr_m5_marker_kind` ("diamond" default = 5, "plus1", "same", or a map), the state byte by
//! `xdr_m5_marker_sub`. On when the Earth overlay is (`xdr_earth_overlay`) or `xdr_m5_objectives` is set, off with
//! `xdr_m5_objectives` false / "off" / 0. The chain's own synthetic markers (args "marker") are rows.rs `marker_value`.

use serde_json::{json, Map, Value};

use crate::json as js;
use crate::rows::{to_record, NO_HASH};
use frontier_instance::{Record, SlotKey};

pub const AUTH: u32 = 0x8080_2A1B;
pub const DEFAULT_ROOT: &str = "../XeniaDestiny/server/scenarios_earth";
const ENTRIES: u32 = 10;
const STRIDE: u32 = 0x40;
const DIAMOND: i64 = 5;

fn off(settings: &Map<String, Value>) -> bool {
    match settings.get("xdr_m5_objectives") {
        Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => s == "off",
        Some(Value::Number(n)) => n.as_f64() == Some(0.0),
        _ => false,
    }
}

/// `_m5_objectives_overlay` + `merged_entry`'s switch: the images are merged in this composition.
pub fn enabled(settings: &Map<String, Value>) -> bool {
    let set = settings
        .get("xdr_m5_objectives")
        .is_some_and(|v| !v.is_null());
    (js::truthy(settings.get("xdr_earth_overlay")) || set) && !off(settings)
}

/// The images files to load: `xdr_m5_images_file` (one file for every launch), else every `<root>/<dir>/objective_images.json`
/// under `xdr_earth_scenarios_dir` (the content store lists the root's directories).
pub fn single_file(settings: &Map<String, Value>) -> Option<String> {
    settings
        .get("xdr_m5_images_file")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn root(settings: &Map<String, Value>) -> String {
    settings
        .get("xdr_earth_scenarios_dir")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ROOT)
        .to_string()
}

/// The content-store key of a scenario's images document.
pub fn store_key(dir_name: &str) -> String {
    format!("m5_images:{dir_name}")
}

/// The scenario directory an instance's section names (`scenario_choice` dir / name: the base before "@" and "#").
pub fn dir_name(section: &str) -> &str {
    section
        .split('@')
        .next()
        .unwrap_or("")
        .split('#')
        .next()
        .unwrap_or("")
}

/// `merged_entry`'s choice: the image of (slot, state / args.image) when the entry is one it applies to.
pub fn lookup<'a>(doc: &'a Value, slot: SlotKey, args: &Value) -> Option<&'a Value> {
    if slot.kind != 32 {
        return None;
    }
    if args.as_object().is_some_and(|a| {
        a.values()
            .any(|v| v.as_str().is_some_and(|s| s.starts_with('$')))
    }) {
        return None;
    }
    let key = format!("{:08X}/32/{}", slot.bundle, slot.index);
    let states = doc.get("rows")?.get(&key)?.as_object()?;
    let state = args.get("state").and_then(js::int).unwrap_or(1);
    let which = match args.get("image").filter(|v| js::truthy(Some(v))) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => state.to_string(),
    };
    states.get(&which)
}

/// `_norm_keys`: offsets stay text here (to_record reads them), "_" notes dropped, "$slot:B/T/I" -> the slot reference, a list of
/// three numbers -> {0, 4, 8} reals.
fn norm(v: &Value) -> Value {
    match v {
        Value::String(s) if s.starts_with("$slot:") => {
            let p: Vec<&str> = s[6..].split('/').collect();
            let b = p
                .first()
                .and_then(|x| u32::from_str_radix(x, 16).ok())
                .unwrap_or(0);
            let t = p.get(1).and_then(|x| x.parse::<i64>().ok()).unwrap_or(-1);
            let i = p.get(2).and_then(|x| x.parse::<i64>().ok()).unwrap_or(-1);
            json!({"0": b, "4": t, "6": i})
        }
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .map(|(k, x)| (k.clone(), norm(x)))
                .collect(),
        ),
        Value::Array(a) if a.len() == 3 && a.iter().all(Value::is_number) => {
            json!({"0": a[0].as_f64(), "4": a[1].as_f64(), "8": a[2].as_f64()})
        }
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        x => x.clone(),
    }
}

/// `kind_map(setting)(v230 kind)`
pub fn kind_of(setting: Option<&Value>, v230: i64) -> i64 {
    let diamond = |k: i64| if k >= 0 { DIAMOND } else { 0 };
    match setting {
        None | Some(Value::Null) => diamond(v230),
        Some(Value::String(s)) if s == "diamond" => diamond(v230),
        Some(Value::String(s)) if s == "plus1" => {
            if v230 >= 0 {
                v230 + 1
            } else {
                0
            }
        }
        Some(Value::String(s)) if s == "same" => v230.max(0),
        Some(Value::Object(m)) => m
            .iter()
            .find(|(k, _)| js::int_text(k) == Some(v230))
            .and_then(|(_, v)| js::int(v))
            .unwrap_or_else(|| diamond(v230)),
        _ => diamond(v230),
    }
}

fn vec3(p: [f32; 3]) -> Record {
    Record::st([
        (0, Record::Real(p[0])),
        (4, Record::Real(p[1])),
        (8, Record::Real(p[2])),
    ])
}

fn no_slot() -> Record {
    Record::st([
        (0, Record::Int(NO_HASH as i128)),
        (4, Record::int(-1)),
        (6, Record::int(-1)),
    ])
}

fn unused() -> Record {
    Record::st([
        (0, Record::int(0)),
        (1, Record::int(0)),
        (4, no_slot()),
        (0xC, Record::int(-1)),
        (0x10, vec3([0.0; 3])),
        (0x20, no_slot()),
    ])
}

fn as_real(r: Record) -> Record {
    match r {
        Record::Int(i) => Record::Real(i as f32),
        Record::Struct(m) => Record::Struct(m.into_iter().map(|(k, v)| (k, as_real(v))).collect()),
        x => x,
    }
}

/// The image as a row value: normalised, its markers completed (`apply_markers`). The builder's members go over it afterwards.
pub fn image_record(img: &Value, kind: Option<&Value>, sub: i64) -> Result<Record, String> {
    let mut rec = to_record(&norm(img))?;
    let marks_json = img
        .get("0x40")
        .or_else(|| img.get("64"))
        .and_then(Value::as_object);
    let Record::Struct(top) = &mut rec else {
        return Err("an objective image is an object".into());
    };
    let Some(marks_json) = marks_json.filter(|m| !m.is_empty()) else {
        top.remove(&0x40);
        return Ok(rec);
    };
    let marks = match top.remove(&0x40) {
        Some(Record::Struct(m)) => m,
        _ => Default::default(),
    };
    let mut full = std::collections::BTreeMap::new();
    for i in 0..ENTRIES {
        let o = i * STRIDE;
        let Some(Record::Struct(e)) = marks.get(&o) else {
            full.insert(o, unused());
            continue;
        };
        let Record::Struct(mut out) = unused() else {
            unreachable!()
        };
        for (k, v) in e {
            out.insert(
                *k,
                if *k == 0x10 {
                    as_real(v.clone())
                } else {
                    v.clone()
                },
            );
        }
        let raw = marks_json
            .iter()
            .find(|(k, _)| js::int_text(k) == Some(o as i64))
            .map(|(_, v)| v);
        if let Some(v230) = raw.and_then(|e| e.get("_v230_kind")).and_then(js::int) {
            out.insert(0, Record::int(kind_of(kind, v230)));
        }
        out.insert(1, Record::int(sub));
        full.insert(o, Record::Struct(out));
    }
    top.insert(0x40, Record::Struct(full));
    Ok(rec)
}
