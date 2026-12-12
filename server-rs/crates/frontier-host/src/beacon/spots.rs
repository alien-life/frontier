//! instance_beacon_x360's spot data: `load_beacons` (server/instances/beacons.json: entries, exits, WALL-B objectives),
//! `merge_extra_beacons` (`extra_beacons_files`), `load_world_beacons` (CROTA-B1 world beacons, RAID2-S / HELL-1 / HELL-2 triggers) and
//! the geometry the prompt poll judges reads by (`trigger_inside`, `trigger_crossed`, `trigger_near`, `death_ints_match`, `death_in_pit`).
//! Pure: a file in, plain structs out; a malformed entry is an `Err` (the caller keeps the previous set, as the Python's reload).

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value as J};

/// DEATH_INTS_ANY / DEATH_INTS_NONE (HELL-2): a death by the map carries 510 / 1187 and none of 649 kill, 239 / 1273 suicide, 1336 netops.
pub const DEATH_INTS_ANY: [i64; 2] = [510, 1187];
pub const DEATH_INTS_NONE: [i64; 4] = [649, 239, 1273, 1336];

/// A `launch` value (CROTA-R5): a row number, "return" or a raid phase id.
#[derive(Clone, Debug, PartialEq)]
pub enum LaunchValue {
    Row(i64),
    Name(String),
}

impl LaunchValue {
    pub fn text(&self) -> String {
        match self {
            LaunchValue::Row(r) => r.to_string(),
            LaunchValue::Name(s) => s.clone(),
        }
    }
}

/// A world beacon's `to` (or a fallback / respawn): a transfer (bubble, zone, place) or a launch.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct To {
    pub bubble: Option<i64>,
    pub zone: Option<u32>,
    pub launch: Option<LaunchValue>,
    pub place: Option<[f64; 3]>,
    pub quiet: Vec<String>,
    pub place_mode: Option<String>,
    pub fallback: Option<Box<To>>,
}

/// A trigger's volume (RAID2-S box: axis index -> (lo, hi); HELL-1 vertical cylinder).
#[derive(Clone, Debug, PartialEq)]
pub enum Trigger {
    Box(Vec<(usize, (f64, f64))>),
    Cylinder {
        cx: f64,
        cy: f64,
        r: f64,
        z: (f64, f64),
    },
}

/// HELL-2 `_death_spec`: the pit of a death trigger.
#[derive(Clone, Debug, PartialEq)]
pub struct DeathSpec {
    pub cx: f64,
    pub cy: f64,
    pub r: f64,
    pub z: (f64, f64),
    pub window_s: f64,
    pub fall_min_m: f64,
    pub ints_any: Vec<i64>,
    pub ints_none: Vec<i64>,
}

/// HELL-1 `_trigger_opts`.
#[derive(Clone, Debug, PartialEq)]
pub struct TriggerOpts {
    pub leader_only: bool,
    pub near_m: f64,
    pub near_up_m: f64,
    pub near_down_m: f64,
    pub near_poll_s: Option<f64>,
    pub crossing: bool,
    pub crossing_max_s: f64,
    pub bubbles: Vec<i64>,
    pub chain_s: Option<f64>,
    pub gate_notice: Option<String>,
    pub trace: i64,
    pub death: Option<DeathSpec>,
    pub fire_on: Vec<String>,
}

/// WALL-B objective `do`.
#[derive(Clone, Debug, PartialEq)]
pub struct Do {
    pub cmd: String,
    pub args: Vec<String>,
    pub runner: String,
}

/// One spot of any kind (the Python's spot dicts; the fields a kind does not use stay at their defaults).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Spot {
    pub area: String,
    /// "entry" | "exit" (the marker's look) | "objective"
    pub kind: String,
    pub label: String,
    pub prompt: String,
    /// world beacons: the notice ("" = none, RAID4)
    pub notice: String,
    pub pos: Option<[f64; 3]>,
    pub bubble: Option<i64>,
    pub bubbles: Vec<i64>,
    pub scenario: Option<String>,
    pub at_arrival: bool,
    pub radius_m: Option<f64>,
    pub marker: bool,
    // world beacons (CROTA-B1 .. HELL-2)
    pub to: To,
    pub fallback_notice: Option<String>,
    pub gate: bool,
    pub requires: Option<String>,
    pub quiet_s: Option<f64>,
    pub stranded_below_z: Option<f64>,
    pub respawn: Option<To>,
    pub trigger: Option<Trigger>,
    pub opts: Option<TriggerOpts>,
    pub requires_setting: Option<String>,
    pub unless_setting: Option<String>,
    // WALL-B objectives
    pub after: Option<String>,
    pub until: Vec<String>,
    pub do_: Option<Do>,
    pub event: Option<String>,
    pub once: bool,
}

/// `load_beacons`' result: {"radius_m", "entry", "exit", "objective", "warp"}.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spots {
    pub radius_m: f64,
    pub entry: BTreeMap<String, Spot>,
    pub exit: BTreeMap<String, Spot>,
    pub objective: BTreeMap<String, Spot>,
    pub warp: BTreeMap<String, Spot>,
}

impl Spots {
    /// STATE["beacons"][kind][area]
    pub fn get(&self, kind: &str, area: &str) -> Option<&Spot> {
        match kind {
            "entry" => self.entry.get(area),
            "exit" => self.exit.get(area),
            "objective" => self.objective.get(area),
            "warp" => self.warp.get(area),
            _ => None,
        }
    }
}

fn f(v: &J) -> Result<f64, String> {
    match v {
        J::Number(n) => n.as_f64().ok_or_else(|| "not a number".to_string()),
        J::String(s) => s.trim().parse::<f64>().map_err(|e| e.to_string()),
        J::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        _ => Err(format!("{v} is not a number")),
    }
}

fn i(v: &J) -> Result<i64, String> {
    match v {
        J::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|x| x.trunc() as i64))
            .ok_or_else(|| "not an int".to_string()),
        J::String(s) => s.trim().parse::<i64>().map_err(|e| e.to_string()),
        J::Bool(b) => Ok(i64::from(*b)),
        _ => Err(format!("{v} is not an int")),
    }
}

fn hex32(v: &J) -> Result<u32, String> {
    let s = match v {
        J::String(s) => s.clone(),
        other => other.to_string(),
    };
    u32::from_str_radix(s.trim().trim_start_matches("0x"), 16).map_err(|e| format!("zone {s}: {e}"))
}

fn truthy(v: Option<&J>) -> bool {
    match v {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(J::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        Some(J::String(s)) => !s.is_empty(),
        Some(J::Array(a)) => !a.is_empty(),
        Some(J::Object(o)) => !o.is_empty(),
    }
}

fn text(v: &J) -> String {
    match v {
        J::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// `str(b.get(k) or default)`
fn text_or(o: &Map<String, J>, k: &str, d: &str) -> String {
    o.get(k)
        .filter(|v| truthy(Some(v)))
        .map_or_else(|| d.to_string(), text)
}

fn pos3(v: &J, what: &str) -> Result<[f64; 3], String> {
    let a = v
        .as_array()
        .ok_or_else(|| format!("{what} needs 3 numbers"))?;
    if a.len() != 3 {
        return Err(format!("{what} needs 3 numbers"));
    }
    Ok([f(&a[0])?, f(&a[1])?, f(&a[2])?])
}

fn pair(v: Option<&J>) -> Option<(f64, f64)> {
    let a = v?.as_array()?;
    if a.len() != 2 {
        return None;
    }
    Some((f(&a[0]).ok()?, f(&a[1]).ok()?))
}

/// `_quiet_list`
fn quiet_list(q: Option<&J>) -> Vec<String> {
    match q {
        None | Some(J::Null) => Vec::new(),
        Some(J::Array(a)) => a.iter().map(text).collect(),
        Some(v) => vec![text(v)],
    }
}

/// `_launch_value`
fn launch_value(bid: &str, v: &J) -> Result<LaunchValue, String> {
    match v {
        J::Number(n) if n.is_i64() => Ok(LaunchValue::Row(n.as_i64().unwrap_or(0))),
        J::String(s) if !s.trim().is_empty() => {
            let t = s.trim();
            if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) {
                Ok(LaunchValue::Row(s.parse().unwrap_or(0)))
            } else {
                Ok(LaunchValue::Name(t.to_string()))
            }
        }
        _ => Err(format!(
            "world beacon {bid}: launch {v} is not a row, 'return' or a phase id"
        )),
    }
}

/// `_fallback_spec`
fn fallback_spec(bid: &str, fb: Option<&J>) -> Result<Option<To>, String> {
    let Some(fb) = fb.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let o = fb
        .as_object()
        .ok_or_else(|| format!("world beacon {bid}: fallback is not an object"))?;
    if let Some(l) = o.get("launch").filter(|v| !v.is_null()) {
        return Ok(Some(To {
            launch: Some(launch_value(bid, l)?),
            ..To::default()
        }));
    }
    let b = i(o.get("bubble").unwrap_or(&J::Null))?;
    if !(0..64).contains(&b) {
        return Err(format!(
            "world beacon {bid}: fallback.bubble {b} is not 0..63"
        ));
    }
    let place = match o.get("place").filter(|v| !v.is_null()) {
        Some(p) => Some(pos3(p, &format!("world beacon {bid}: fallback.place"))?),
        None => None,
    };
    let mode = o.get("place_mode").filter(|v| !v.is_null()).map(text);
    if mode.as_deref().is_some_and(|m| m != "direct") {
        return Err(format!("world beacon {bid}: place_mode is not direct"));
    }
    Ok(Some(To {
        bubble: Some(b),
        zone: match o.get("zone").filter(|v| !v.is_null()) {
            Some(z) => Some(hex32(z)?),
            None => None,
        },
        launch: None,
        place,
        quiet: quiet_list(o.get("quiet")),
        place_mode: mode,
        fallback: None,
    }))
}

/// `_death_spec`
fn death_spec(bid: &str, d: Option<&J>) -> Result<Option<DeathSpec>, String> {
    let Some(d) = d.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let o = d
        .as_object()
        .ok_or_else(|| format!("world beacon {bid}: trigger.death is not an object"))?;
    let (Some(c), Some(z), Some(r)) = (
        pair(o.get("center")),
        pair(o.get("z")),
        o.get("radius").filter(|v| !v.is_null()),
    ) else {
        return Err(format!(
            "world beacon {bid}: trigger.death needs center [x, y], radius and z [lo, hi]"
        ));
    };
    let r = f(r)?;
    if r.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        || z.0.partial_cmp(&z.1) != Some(std::cmp::Ordering::Less)
    {
        return Err(format!(
            "world beacon {bid}: trigger.death radius must be > 0 and z [lo, hi] with lo < hi"
        ));
    }
    let ints = |k: &str, d: &[i64]| -> Result<Vec<i64>, String> {
        match o.get(k).filter(|v| !v.is_null()) {
            Some(J::Array(a)) => a.iter().map(i).collect(),
            Some(_) => Err(format!(
                "world beacon {bid}: trigger.death.{k} is not a list"
            )),
            None => Ok(d.to_vec()),
        }
    };
    let out = DeathSpec {
        cx: c.0,
        cy: c.1,
        r,
        z,
        window_s: o.get("window_s").map(f).transpose()?.unwrap_or(3.0),
        fall_min_m: o.get("fall_min_m").map(f).transpose()?.unwrap_or(2.0),
        ints_any: ints("ints_any", &DEATH_INTS_ANY)?,
        ints_none: ints("ints_none", &DEATH_INTS_NONE)?,
    };
    if !(0.5..=10.0).contains(&out.window_s) {
        return Err(format!(
            "world beacon {bid}: trigger.death.window_s must be 0.5..10"
        ));
    }
    if out.fall_min_m < 0.0 {
        return Err(format!(
            "world beacon {bid}: trigger.death.fall_min_m must be >= 0"
        ));
    }
    Ok(Some(out))
}

/// `_trigger_opts`
fn trigger_opts(bid: &str, t: &J) -> Result<Option<TriggerOpts>, String> {
    let Some(o) = t.as_object() else {
        return Ok(None);
    };
    let death = death_spec(bid, o.get("death"))?;
    let fire_on: Vec<String> = match o.get("fire_on").filter(|v| !v.is_null()) {
        None => vec![if death.is_some() { "death" } else { "band" }.to_string()],
        Some(J::String(s)) => vec![s.clone()],
        Some(J::Array(a)) => a.iter().map(text).collect(),
        Some(v) => vec![text(v)],
    };
    if fire_on.is_empty() || fire_on.iter().any(|v| v != "band" && v != "death") {
        return Err(format!(
            "world beacon {bid}: trigger.fire_on must name band and / or death"
        ));
    }
    if fire_on.iter().any(|v| v == "death") && death.is_none() {
        return Err(format!(
            "world beacon {bid}: trigger.fire_on death needs trigger.death"
        ));
    }
    let fo = |k: &str, d: f64| -> Result<f64, String> {
        o.get(k)
            .filter(|v| !v.is_null())
            .map(f)
            .transpose()
            .map(|v| v.unwrap_or(d))
    };
    let out = TriggerOpts {
        leader_only: truthy(o.get("leader_only")),
        near_m: fo("near_m", 0.0)?,
        near_up_m: fo("near_up_m", 10.0)?,
        near_down_m: fo("near_down_m", 40.0)?,
        near_poll_s: o
            .get("near_poll_s")
            .filter(|v| !v.is_null())
            .map(f)
            .transpose()?,
        // COF1-1: a BOX trigger catches a crossing between two reads unless `crossing` says false (the Python's boxes had no
        // crossing: a read had to land inside); a cylinder keeps the Python's default (off unless `crossing` is true)
        crossing: match o.get("crossing").filter(|v| !v.is_null()) {
            Some(v) => truthy(Some(v)),
            None => matches!(
                o.get("shape").filter(|v| !v.is_null()).map(text).as_deref(),
                None | Some("box")
            ),
        },
        crossing_max_s: fo("crossing_max_s", 1.0)?,
        bubbles: o
            .get("bubbles")
            .and_then(J::as_array)
            .map(|a| a.iter().map(i).collect::<Result<Vec<_>, _>>())
            .transpose()?
            .unwrap_or_default(),
        chain_s: o
            .get("chain_s")
            .filter(|v| !v.is_null())
            .map(f)
            .transpose()?,
        gate_notice: o.get("gate_notice").filter(|v| truthy(Some(v))).map(text),
        trace: o
            .get("trace")
            .filter(|v| !v.is_null())
            .map(i)
            .transpose()?
            .unwrap_or(0),
        death,
        fire_on,
    };
    if out.near_poll_s.is_some_and(|x| !(0.05..=2.0).contains(&x)) {
        return Err(format!(
            "world beacon {bid}: trigger.near_poll_s must be 0.05..2.0"
        ));
    }
    if out.chain_s.is_some_and(|x| !(0.0..=30.0).contains(&x)) {
        return Err(format!("world beacon {bid}: trigger.chain_s must be 0..30"));
    }
    if !out.bubbles.iter().all(|b| (0..64).contains(b)) {
        return Err(format!("world beacon {bid}: trigger.bubbles must be 0..63"));
    }
    Ok(Some(out))
}

/// `_trigger_spec` (+ `_cylinder_spec`)
fn trigger_spec(bid: &str, t: Option<&J>) -> Result<Option<Trigger>, String> {
    let Some(t) = t.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let o = t
        .as_object()
        .ok_or_else(|| format!("world beacon {bid}: trigger is not an object"))?;
    let shape = o.get("shape").filter(|v| !v.is_null()).map(text);
    match shape.as_deref() {
        None | Some("box") => {}
        Some("cylinder") => {
            let (Some(c), Some(z), Some(r)) = (
                pair(o.get("center")),
                pair(o.get("z")),
                o.get("radius").filter(|v| !v.is_null()),
            ) else {
                return Err(format!("world beacon {bid}: a cylinder trigger needs center [x, y], radius and z [lo, hi]"));
            };
            let r = f(r)?;
            if r.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
                || z.0.partial_cmp(&z.1) != Some(std::cmp::Ordering::Less)
            {
                return Err(format!(
                    "world beacon {bid}: cylinder radius must be > 0 and z [lo, hi] with lo < hi"
                ));
            }
            return Ok(Some(Trigger::Cylinder {
                cx: c.0,
                cy: c.1,
                r,
                z,
            }));
        }
        Some(s) => {
            return Err(format!(
                "world beacon {bid}: trigger.shape {s} is not box or cylinder"
            ))
        }
    }
    let mut out = Vec::new();
    for (k, ax) in ["x", "y", "z"].iter().enumerate() {
        let Some(v) = o.get(*ax).filter(|v| !v.is_null()) else {
            continue;
        };
        match pair(Some(v)) {
            Some((lo, hi)) if lo < hi => out.push((k, (lo, hi))),
            _ => {
                return Err(format!(
                    "world beacon {bid}: trigger.{ax} must be [lo, hi] with lo < hi"
                ))
            }
        }
    }
    if out.is_empty() {
        return Err(format!("world beacon {bid}: trigger names no axis"));
    }
    Ok(Some(Trigger::Box(out)))
}

fn read_json(path: &Path) -> Result<J, String> {
    let t = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&t).map_err(|e| format!("{}: {e}", path.display()))
}

/// `load_world_beacons`: {"beacons": [...]} -> id -> spot.
pub fn load_world_beacons(path: &Path) -> Result<BTreeMap<String, Spot>, String> {
    let raw = read_json(path)?;
    let mut out = BTreeMap::new();
    for b in raw
        .get("beacons")
        .and_then(J::as_array)
        .into_iter()
        .flatten()
    {
        let o = b.as_object().ok_or("a world beacon is not an object")?;
        let bid = text(o.get("id").ok_or("a world beacon has no id")?);
        let to = o
            .get("to")
            .and_then(J::as_object)
            .ok_or_else(|| format!("world beacon {bid}: no to"))?;
        let launch = match to.get("launch").filter(|v| !v.is_null()) {
            Some(l) => Some(launch_value(&bid, l)?),
            None => None,
        };
        let tb = if launch.is_some() {
            None
        } else {
            let b = i(to.get("bubble").unwrap_or(&J::Null))?;
            if !(0..64).contains(&b) {
                return Err(format!("world beacon {bid}: to.bubble {b} is not 0..63"));
            }
            Some(b)
        };
        let mode = to.get("place_mode").filter(|v| !v.is_null()).map(text);
        if mode.as_deref().is_some_and(|m| m != "direct") {
            return Err(format!("world beacon {bid}: place_mode is not direct"));
        }
        let place = match to.get("place").filter(|v| !v.is_null()) {
            Some(p) => Some(pos3(p, &format!("world beacon {bid}: pos / place"))?),
            None => None,
        };
        let label = text_or(o, "label", &bid.to_uppercase());
        let notice = if o.contains_key("notice") && !truthy(o.get("notice")) {
            String::new()
        } else {
            o.get("notice")
                .filter(|v| truthy(Some(v)))
                .map_or_else(|| label.clone(), text)
        };
        let prompt = o
            .get("prompt")
            .filter(|v| truthy(Some(v)))
            .map(text)
            .or_else(|| o.get("label").filter(|v| truthy(Some(v))).map(text))
            .unwrap_or_else(|| bid.to_uppercase());
        let bubble = i(o
            .get("bubble")
            .ok_or_else(|| format!("world beacon {bid}: no bubble"))?)?;
        let trig = o.get("trigger").filter(|v| !v.is_null());
        let spot = Spot {
            area: bid.clone(),
            kind: if o.get("kind").and_then(J::as_str) == Some("exit") {
                "exit"
            } else {
                "entry"
            }
            .into(),
            label,
            prompt,
            notice,
            marker: o.get("marker").is_none_or(|v| truthy(Some(v))),
            scenario: Some(text(
                o.get("scenario")
                    .ok_or_else(|| format!("world beacon {bid}: no scenario"))?,
            )),
            bubble: Some(bubble),
            bubbles: vec![bubble],
            pos: Some(pos3(
                o.get("pos").unwrap_or(&J::Null),
                &format!("world beacon {bid}: pos / place"),
            )?),
            at_arrival: false,
            radius_m: None,
            to: To {
                bubble: tb,
                zone: match to.get("zone").filter(|v| !v.is_null()) {
                    Some(z) => Some(hex32(z)?),
                    None => None,
                },
                launch,
                place,
                quiet: quiet_list(to.get("quiet")),
                place_mode: mode,
                fallback: fallback_spec(&bid, to.get("fallback"))?.map(Box::new),
            },
            fallback_notice: o.get("fallback_notice").filter(|v| !v.is_null()).map(text),
            gate: truthy(o.get("gate")),
            requires: o.get("requires").filter(|v| !v.is_null()).map(text),
            quiet_s: o
                .get("quiet_s")
                .filter(|v| !v.is_null())
                .map(f)
                .transpose()?,
            stranded_below_z: o
                .get("stranded_below_z")
                .filter(|v| !v.is_null())
                .map(f)
                .transpose()?,
            respawn: fallback_spec(&bid, o.get("respawn"))?,
            trigger: trigger_spec(&bid, trig)?,
            opts: match trig {
                Some(t) => trigger_opts(&bid, t)?,
                None => None,
            },
            requires_setting: o
                .get("requires_setting")
                .filter(|v| truthy(Some(v)))
                .map(text),
            unless_setting: o
                .get("unless_setting")
                .filter(|v| truthy(Some(v)))
                .map(text),
            ..Spot::default()
        };
        out.insert(bid, spot);
    }
    Ok(out)
}

/// `load_objectives` (WALL-B)
fn load_objectives(raw: &J) -> Result<BTreeMap<String, Spot>, String> {
    let mut out = BTreeMap::new();
    for (oid, b) in raw
        .get("objectives")
        .and_then(J::as_object)
        .into_iter()
        .flatten()
    {
        if oid.starts_with('_') {
            continue;
        }
        let o = b
            .as_object()
            .ok_or_else(|| format!("objective {oid}: not an object"))?;
        let pos = o.get("pos").filter(|v| truthy(Some(v)));
        if pos.and_then(J::as_array).is_none_or(|a| a.len() != 3) || !truthy(o.get("area")) {
            return Err(format!("objective {oid}: needs area and pos [x, y, z]"));
        }
        let act = o
            .get("active")
            .and_then(J::as_object)
            .cloned()
            .unwrap_or_default();
        let dov = o.get("do").filter(|v| truthy(Some(v)));
        let do_ = match dov {
            Some(d) => {
                let cmd = d.get("cmd").map(text).unwrap_or_default();
                let runner = d.get("runner").map_or_else(|| "bubble".to_string(), text);
                if !["devices", "transfer", "objects", "spawn"].contains(&cmd.as_str())
                    || (runner != "bubble" && runner != "self")
                {
                    return Err(format!("objective {oid}: do.cmd must be devices / transfer / objects / spawn and runner bubble / self"));
                }
                Some(Do {
                    cmd,
                    args: d
                        .get("args")
                        .and_then(J::as_array)
                        .map(|a| a.iter().map(text).collect())
                        .unwrap_or_default(),
                    runner,
                })
            }
            None => None,
        };
        let until = match act.get("until") {
            None | Some(J::Null) => Vec::new(),
            Some(J::Array(a)) => a.iter().map(text).collect(),
            Some(v) => vec![text(v)],
        };
        let label = o
            .get("label")
            .filter(|v| truthy(Some(v)))
            .map_or_else(|| oid.clone(), text)
            .to_uppercase();
        let prompt = o
            .get("prompt")
            .filter(|v| truthy(Some(v)))
            .or_else(|| o.get("label").filter(|v| truthy(Some(v))))
            .map_or_else(|| oid.clone(), text)
            .to_uppercase();
        out.insert(
            oid.clone(),
            Spot {
                area: text(&o["area"]),
                kind: "objective".into(),
                label,
                prompt,
                pos: Some(pos3(
                    pos.unwrap_or(&J::Null),
                    &format!("objective {oid}: pos"),
                )?),
                bubble: o
                    .get("bubble")
                    .filter(|v| !v.is_null())
                    .map(i)
                    .transpose()?,
                radius_m: o
                    .get("radius_m")
                    .filter(|v| !v.is_null())
                    .map(f)
                    .transpose()?,
                after: act.get("after").filter(|v| !v.is_null()).map(text),
                until,
                do_,
                event: o.get("event").filter(|v| truthy(Some(v))).map(text),
                once: o.get("once").is_none_or(|v| truthy(Some(v))),
                notice: o
                    .get("notice")
                    .filter(|v| truthy(Some(v)))
                    .map(text)
                    .unwrap_or_default(),
                marker: true,
                ..Spot::default()
            },
        );
    }
    Ok(out)
}

/// `load_beacons(path)` (without the world file: `warp` is filled by the caller).
pub fn load_beacons(path: &Path) -> Result<Spots, String> {
    let raw = read_json(path)?;
    let mut out = Spots {
        radius_m: raw.get("radius_m").map(f).transpose()?.unwrap_or(3.0),
        ..Spots::default()
    };
    for (key, kind) in [("entries", "entry"), ("exits", "exit")] {
        for (area, b) in raw.get(key).and_then(J::as_object).into_iter().flatten() {
            let o = b
                .as_object()
                .ok_or_else(|| format!("{kind} {area}: not an object"))?;
            let label = text_or(o, "label", &area.to_uppercase());
            let prompt = o
                .get("prompt")
                .filter(|v| truthy(Some(v)))
                .or_else(|| o.get("label").filter(|v| truthy(Some(v))))
                .map_or_else(|| area.to_uppercase(), text);
            let pos = match o.get("pos").filter(|v| truthy(Some(v))) {
                Some(p) => Some(pos3(p, &format!("{kind} {area}: pos"))?),
                None => None,
            };
            let spot = Spot {
                area: area.clone(),
                kind: kind.into(),
                label,
                prompt,
                pos,
                bubble: o
                    .get("bubble")
                    .filter(|v| !v.is_null())
                    .map(i)
                    .transpose()?,
                bubbles: o
                    .get("bubbles")
                    .and_then(J::as_array)
                    .map(|a| a.iter().map(i).collect::<Result<Vec<_>, _>>())
                    .transpose()?
                    .unwrap_or_default(),
                scenario: o.get("scenario").filter(|v| truthy(Some(v))).map(text),
                at_arrival: truthy(o.get("at_arrival")),
                marker: true,
                once: true,
                ..Spot::default()
            };
            if kind == "entry" {
                out.entry.insert(area.clone(), spot);
            } else {
                out.exit.insert(area.clone(), spot);
            }
        }
    }
    out.objective = load_objectives(&raw)?;
    Ok(out)
}

/// `merge_extra_beacons`: the extra files' entries / exits / objectives laid over `spots`, in order; a bad file is skipped (its error returned
/// for the `spots` line).
pub fn merge_extra(spots: &mut Spots, paths: &[std::path::PathBuf]) -> Vec<(String, String)> {
    let mut errors = Vec::new();
    for p in paths {
        match load_beacons(p) {
            Ok(x) => {
                spots.entry.extend(x.entry);
                spots.exit.extend(x.exit);
                spots.objective.extend(x.objective);
            }
            Err(e) => errors.push((p.display().to_string(), e)),
        }
    }
    errors
}

pub fn dist3(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

pub fn dist2(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// `trigger_inside`
pub fn trigger_inside(spot: &Spot, pos: &[f64; 3]) -> bool {
    match &spot.trigger {
        None => false,
        Some(Trigger::Cylinder { cx, cy, r, z }) => {
            (pos[0] - cx).hypot(pos[1] - cy) <= *r && z.0 <= pos[2] && pos[2] <= z.1
        }
        Some(Trigger::Box(b)) => b
            .iter()
            .all(|(k, (lo, hi))| *lo <= pos[*k] && pos[*k] <= *hi),
    }
}

/// `trigger_crossed` (steps 16): a descent whose straight path passed through the cylinder. COF1-1: for a BOX, the straight
/// path from `prev` to `pos` meets the box in any direction (an exact slab test; the Python's boxes had no crossing).
pub fn trigger_crossed(spot: &Spot, prev: &[f64; 3], pos: &[f64; 3]) -> bool {
    if let Some(Trigger::Box(b)) = &spot.trigger {
        return box_crossed(b, prev, pos);
    }
    if !matches!(spot.trigger, Some(Trigger::Cylinder { .. })) || pos[2] >= prev[2] {
        return false;
    }
    let steps = 16.0;
    (1..16).any(|k| {
        let fr = k as f64 / steps;
        let p = [
            prev[0] + (pos[0] - prev[0]) * fr,
            prev[1] + (pos[1] - prev[1]) * fr,
            prev[2] + (pos[2] - prev[2]) * fr,
        ];
        trigger_inside(spot, &p)
    })
}

/// COF1-1: the segment `a` -> `b` (parameter 0..1) meets the axis-aligned box (the named axes; an unnamed axis is unbounded).
pub fn box_crossed(b: &[(usize, (f64, f64))], a: &[f64; 3], e: &[f64; 3]) -> bool {
    let (mut t0, mut t1) = (0.0f64, 1.0f64);
    for (k, (lo, hi)) in b {
        let (p, d) = (a[*k], e[*k] - a[*k]);
        if d.abs() < 1e-12 {
            if p < *lo || p > *hi {
                return false;
            }
            continue;
        }
        let (u, w) = ((lo - p) / d, (hi - p) / d);
        t0 = t0.max(u.min(w));
        t1 = t1.min(u.max(w));
        if t0 > t1 {
            return false;
        }
    }
    true
}

/// `trigger_near`. COF1-1: a BOX with `near_poll_s` is near within `near_m` of every face (opt-in: no shipped box sets it).
pub fn trigger_near(spot: &Spot, pos: &[f64; 3]) -> bool {
    if let (Some(Trigger::Box(b)), Some(o)) = (&spot.trigger, &spot.opts) {
        return o.near_poll_s.is_some_and(|x| x != 0.0)
            && b.iter()
                .all(|(k, (lo, hi))| lo - o.near_m <= pos[*k] && pos[*k] <= hi + o.near_m);
    }
    let (Some(Trigger::Cylinder { cx, cy, r, z }), Some(o)) = (&spot.trigger, &spot.opts) else {
        return false;
    };
    if !o.near_poll_s.is_some_and(|x| x != 0.0) {
        return false;
    }
    (pos[0] - cx).hypot(pos[1] - cy) <= r + o.near_m
        && z.0 - o.near_down_m <= pos[2]
        && pos[2] <= z.1 + o.near_up_m
}

/// `death_ints_match`
pub fn death_ints_match(spec: &DeathSpec, ints: &[i64]) -> bool {
    ints.iter().any(|v| spec.ints_any.contains(v))
        && !ints.iter().any(|v| spec.ints_none.contains(v))
}

/// `death_in_pit`: Ok(evidence json) or Err(why).
pub fn death_in_pit(
    spec: &DeathSpec,
    reads: &[(f64, [f64; 3])],
    t_death: f64,
) -> Result<J, String> {
    let win: Vec<&(f64, [f64; 3])> = reads
        .iter()
        .filter(|(t, _)| t_death - spec.window_s <= *t && *t <= t_death + 0.05)
        .collect();
    if win.is_empty() {
        return Err(format!(
            "no read in the {:.1} s before the death",
            spec.window_s
        ));
    }
    let mut top = -1e9_f64;
    let mut seen_in: Option<[f64; 3]> = None;
    for (t, p) in &win {
        top = top.max(p[2]);
        let inside = (p[0] - spec.cx).hypot(p[1] - spec.cy) <= spec.r
            && spec.z.0 <= p[2]
            && p[2] <= spec.z.1;
        if !inside {
            continue;
        }
        if seen_in.is_none() {
            seen_in = Some(*p);
        }
        if top - p[2] >= spec.fall_min_m {
            return Ok(
                serde_json::json!({"read": [r2(p[0]), r2(p[1]), r2(p[2])], "read_before_s": r3(t_death - t), "top_z": r2(top),
                                         "drop_m": r2(top - p[2])}),
            );
        }
    }
    if let Some(p) = seen_in {
        return Err(format!(
            "in the pit volume at [{}, {}, {}] but no fall of {:.1} m in the window",
            pyf(r2(p[0])),
            pyf(r2(p[1])),
            pyf(r2(p[2])),
            spec.fall_min_m
        ));
    }
    let (lt, last) = win[win.len() - 1];
    Err(format!(
        "no read in the pit volume (last [{}, {}, {}], {:.2} s before)",
        pyf(r2(last[0])),
        pyf(r2(last[1])),
        pyf(r2(last[2])),
        t_death - lt
    ))
}

pub fn r1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

pub fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

pub fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Python's `repr(float)` for the numbers these lines print (a whole number keeps its ".0").
pub fn pyf(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e16 {
        format!("{x:.1}")
    } else {
        format!("{x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn xd() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    #[test]
    fn the_shipped_files_load() {
        let d = xd().join("server/instances");
        if !d.join("beacons.json").exists() {
            return;
        }
        let mut s = load_beacons(&d.join("beacons.json")).unwrap();
        assert_eq!(
            s.entry.keys().cloned().collect::<Vec<_>>(),
            ["array", "crota", "rasputin"]
        );
        assert_eq!(s.radius_m, 3.0);
        assert_eq!(s.entry["crota"].label, "OMNIGUL'S WILL");
        let errs = merge_extra(&mut s, &[d.join("wall_beacons.json")]);
        assert!(errs.is_empty(), "{errs:?}");
        assert!(s.entry.contains_key("wall") && s.objective.contains_key("wall_gate"));
        let w = load_world_beacons(&d.join("moon_beacons.json")).unwrap();
        let jump = &w["hellmouth_jump"];
        assert!(matches!(jump.trigger, Some(Trigger::Cylinder { .. })));
        let o = jump.opts.as_ref().unwrap();
        assert!(o.fire_on.contains(&"death".to_string()) && o.death.is_some());
        assert_eq!(jump.requires_setting.as_deref(), Some("hellmouth_jump"));
        assert_eq!(
            w["chamber"].unless_setting.as_deref(),
            Some("hellmouth_jump")
        );
    }

    #[test]
    fn geometry() {
        let s = Spot {
            trigger: Some(Trigger::Cylinder {
                cx: 0.0,
                cy: 0.0,
                r: 5.0,
                z: (-10.0, -5.0),
            }),
            opts: Some(TriggerOpts {
                leader_only: false,
                near_m: 2.0,
                near_up_m: 10.0,
                near_down_m: 40.0,
                near_poll_s: Some(0.1),
                crossing: true,
                crossing_max_s: 1.0,
                bubbles: vec![],
                chain_s: None,
                gate_notice: None,
                trace: 0,
                death: None,
                fire_on: vec!["band".into()],
            }),
            ..Spot::default()
        };
        assert!(trigger_inside(&s, &[1.0, 1.0, -7.0]));
        assert!(!trigger_inside(&s, &[1.0, 1.0, 0.0]));
        assert!(trigger_crossed(&s, &[0.0, 0.0, 0.0], &[0.0, 0.0, -20.0]));
        assert!(!trigger_crossed(&s, &[0.0, 0.0, -20.0], &[0.0, 0.0, 0.0]));
        assert!(trigger_near(&s, &[6.5, 0.0, 3.0]));
        let d = DeathSpec {
            cx: 0.0,
            cy: 0.0,
            r: 5.0,
            z: (-50.0, -10.0),
            window_s: 3.0,
            fall_min_m: 2.0,
            ints_any: vec![510],
            ints_none: vec![649],
        };
        assert!(death_ints_match(&d, &[750, 510]) && !death_ints_match(&d, &[510, 649]));
        assert!(death_in_pit(
            &d,
            &[(9.0, [0.0, 0.0, 0.0]), (9.5, [0.0, 0.0, -20.0])],
            10.0
        )
        .is_ok());
        assert!(death_in_pit(&d, &[(1.0, [0.0, 0.0, 0.0])], 10.0).is_err());
    }

    #[test]
    fn box_crossing_and_near() {
        // COF1-1: raid_light's box (moon_beacons.json)
        let b = vec![
            (0, (-24.0, 16.0)),
            (1, (352.5, 2000.0)),
            (2, (-1000.0, -750.0)),
        ];
        let mut s = Spot {
            trigger: Some(Trigger::Box(b.clone())),
            ..Spot::default()
        };
        assert!(trigger_crossed(
            &s,
            &[-2.5, 351.0, -872.0],
            &[30.0, 380.0, -1010.0]
        ));
        assert!(trigger_crossed(
            &s,
            &[-2.5, 351.0, -872.0],
            &[-2.0, 2100.0, -870.0]
        ));
        assert!(
            trigger_crossed(&s, &[-2.0, 2100.0, -870.0], &[-2.5, 351.0, -872.0]),
            "any direction"
        );
        assert!(!trigger_crossed(
            &s,
            &[-2.5, 340.0, -872.0],
            &[40.0, 345.0, -1100.0]
        ));
        assert!(!trigger_crossed(
            &s,
            &[-2.5, 300.0, -872.0],
            &[-2.5, 352.4, -872.0]
        ));
        assert!(
            box_crossed(&b, &[0.0, 400.0, -800.0], &[0.0, 400.0, -800.0]),
            "a still read inside"
        );
        // the defaults: a box crosses unless `crossing` is false; a cylinder only with `crossing` true
        let o = trigger_opts("t", &json!({"x": [0, 1], "y": [0, 1]}))
            .unwrap()
            .unwrap();
        assert!(o.crossing);
        let o = trigger_opts("t", &json!({"x": [0, 1], "crossing": false}))
            .unwrap()
            .unwrap();
        assert!(!o.crossing);
        let o = trigger_opts(
            "t",
            &json!({"shape": "cylinder", "center": [0, 0], "radius": 1, "z": [0, 1]}),
        )
        .unwrap()
        .unwrap();
        assert!(!o.crossing);
        // the near poll on a box is opt-in (near_poll_s), within near_m of every face
        assert!(!trigger_near(&s, &[-2.5, 350.0, -872.0]));
        s.opts = trigger_opts("t", &json!({"near_poll_s": 0.1, "near_m": 15.0})).unwrap();
        assert!(trigger_near(&s, &[-2.5, 340.0, -872.0]));
        assert!(!trigger_near(&s, &[-2.5, 330.0, -872.0]));
    }
}
