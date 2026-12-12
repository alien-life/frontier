//! Row entries of the content files (`ah_rows`, a beat's "rows", the sandbox's placements) -> [`SensorRow`]s:
//! `activityhost._subst` (the "$" facts), `_resolve_row` (slot selectors, Auth, Sense, reset) and the value builders of
//! `tools/ah_ref.py` (`squad_body`, `actor_body`, `object_body`, `sequence_body`, `player_objective_body`, `trigger_body`,
//! `cinematic_body`, `player_sensor_body`, `lifetime_body`, `device_record`). Values are offset-keyed [`Record`]s; the
//! adapter encodes them with the row's Auth definition.

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_instance::{OpaqueValue, Record, RowBody, SensorRow, SlotKey};
use serde_json::{Map, Value};

use crate::json;
use crate::slots::{slot_key, SlotList};

// Auth / Sense definitions (tools/ah_ref.py)
pub const LIFETIME_TYPE: u16 = 16;
pub const LIFETIME_AUTH: u32 = 0x8080_08A3;
/// HardWipeGlobals (slot type 34; darkness_x360 `hard_wipe_body`)
pub const HARD_WIPE_AUTH: u32 = 0x8080_04A4;
pub const PLAYER_TYPE: u16 = 12;
pub const PLAYER_AUTH: u32 = 0x8080_22A5;
pub const PLAYER_SENSE: u32 = 0x8080_2C30;
pub const SQUAD_AUTH: u32 = 0x8080_071E;
pub const SQUAD_SENSE: u32 = 0x8080_0357;
pub const ACTOR_TYPE: u16 = 2;
pub const ACTOR_AUTH: u32 = 0x8080_0868;
pub const ACTOR_SENSE: u32 = 0x8080_05D9;
pub const OBJECT_AUTH: u32 = 0x8080_07D9;
pub const OBJECT_SENSE: u32 = 0x8080_0387;
pub const SEQUENCE_AUTH: u32 = 0x8080_29A1;
pub const PLAYER_OBJECTIVE_AUTH: u32 = 0x8080_2A1B;
pub const TRIGGER_TYPE: u16 = 29;
pub const TRIGGER_AUTH: u32 = 0x8080_0463;
pub const CINEMATIC_AUTH: u32 = 0x8080_254D;
pub const DEVICE_RECORD: u32 = 0x8080_279A;
pub const AI_OBJECTIVE_AUTH: u32 = 0x8080_04FA;
pub const MONITOR_SENSE: u32 = 0x8080_05C3;
/// the FNV offset basis: the client's "no name"
pub const NO_HASH: u32 = 0x811C_9DC5;

/// `BUILDER_AUTH` / `BUILDER_HAS_SENSE`.
fn builder_auth(name: &str) -> Option<(u32, bool)> {
    Some(match name {
        "player_sensor" => (PLAYER_AUTH, true),
        "lifetime" => (LIFETIME_AUTH, false),
        "hard_wipe" => (HARD_WIPE_AUTH, false),
        "squad" => (SQUAD_AUTH, true),
        "object" => (OBJECT_AUTH, true),
        "actor" => (ACTOR_AUTH, true),
        "sequence" => (SEQUENCE_AUTH, false),
        "player_objective" => (PLAYER_OBJECTIVE_AUTH, false),
        "trigger" => (TRIGGER_AUTH, false),
        "cinematic" => (CINEMATIC_AUTH, false),
        _ => return None,
    })
}

/// The values "$name" may stand for (`activityhost._facts`; every one an integer).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts(pub BTreeMap<String, i64>);

impl Facts {
    pub fn set(&mut self, k: impl Into<String>, v: i64) {
        self.0.insert(k.into(), v);
    }

    pub fn time(&self) -> i64 {
        self.0.get("time").copied().unwrap_or(0)
    }

    /// R201: "$beat_time:<compiled name>" (and for a sandbox file's beat "$beat_time:<its own name>").
    pub fn with_beat_times<'a>(
        mut self,
        times: impl Iterator<Item = (&'a String, &'a u32)>,
    ) -> Facts {
        for (beat, t) in times {
            self.0.insert(format!("beat_time:{beat}"), *t as i64);
            if beat.starts_with("sandbox:") && beat.matches(':').count() >= 2 {
                if let Some(own) = beat.splitn(3, ':').nth(2) {
                    self.0
                        .entry(format!("beat_time:{own}"))
                        .or_insert(*t as i64);
                }
            }
        }
        self
    }
}

pub fn slot_ref(k: &SlotKey) -> Record {
    Record::st([
        (0, Record::Int(k.bundle as i128)),
        (4, Record::int(k.kind as i64)),
        (6, Record::int(k.index as i64)),
    ])
}

/// `Host.no_slot()`: name hash = the FNV basis, type -1, index -1.
pub fn no_slot() -> Record {
    Record::st([
        (0, Record::Int(NO_HASH as i128)),
        (4, Record::int(-1)),
        (6, Record::int(-1)),
    ])
}

fn fact(text: &str, facts: &Facts) -> Result<i64, String> {
    let name = &text[1..];
    if let Some(v) = facts.0.get(name) {
        return Ok(*v);
    }
    let (mut base, mut off) = (name, 0i64);
    for sign in ['+', '-'] {
        if let Some(p) = name.rfind(sign) {
            let (head, tail) = (&name[..p], &name[p + 1..]);
            if !head.is_empty() && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                base = head;
                off = tail.parse::<i64>().map_err(|e| e.to_string())?;
                if sign == '-' {
                    off = -off;
                }
                break;
            }
        }
    }
    let v = facts.0.get(base).ok_or_else(|| {
        let known: Vec<String> = facts.0.keys().map(|k| format!("${k}")).collect();
        format!("unknown fact {text} (known: {})", known.join(", "))
    })?;
    let total = v + off;
    Ok(if total > 0xFFFF_FFFF {
        total & 0xFFFF_FFFF
    } else {
        total
    })
}

/// `_subst`: a JSON value of a row entry with "$name" / "$name+N" replaced by facts, "$slot:B/T/I" by a slot reference and
/// "$noslot" by the client's "no slot", {"$bytes": hex} by a byte struct. Object keys stay as written (offsets are read by
/// [`to_record`]; builder keywords by the builder).
pub fn subst(v: &Value, facts: &Facts) -> Result<Value, String> {
    Ok(match v {
        Value::String(s) if s.starts_with("$slot:") => {
            let k = slot_key(v).ok_or_else(|| format!("bad slot reference {s}"))?;
            serde_json::json!({"0": k.bundle, "4": k.kind, "6": k.index})
        }
        Value::String(s) if s == "$noslot" => {
            serde_json::json!({"0": NO_HASH, "4": -1, "6": -1})
        }
        Value::String(s) if s.starts_with('$') => Value::from(fact(s, facts)?),
        Value::Object(o) if o.len() == 1 && o.contains_key("$bytes") => {
            let hex: String = o["$bytes"]
                .as_str()
                .unwrap_or("")
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let mut m = Map::new();
            for i in 0..hex.len() / 2 {
                let b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16)
                    .map_err(|e| format!("$bytes: {e}"))?;
                m.insert(i.to_string(), Value::from(b));
            }
            Value::Object(m)
        }
        Value::Object(o) => {
            let mut m = Map::new();
            for (k, x) in o {
                m.insert(k.clone(), subst(x, facts)?);
            }
            Value::Object(m)
        }
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|x| subst(x, facts))
                .collect::<Result<_, _>>()?,
        ),
        other => other.clone(),
    })
}

/// An offset-keyed JSON value (after [`subst`]) -> a [`Record`]. Integers -> Int, other numbers -> Real, bools -> 0 / 1,
/// objects with integer keys ("0x44", "68") -> Struct, lists -> List.
pub fn to_record(v: &Value) -> Result<Record, String> {
    Ok(match v {
        Value::Bool(b) => Record::int(*b as i64),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Record::int(i)
            } else if let Some(u) = n.as_u64() {
                Record::Int(u as i128)
            } else {
                Record::Real(n.as_f64().unwrap_or(0.0) as f32)
            }
        }
        // a polymorphic member as the Python's codec value writes it: {"definition": handle, "body": {...}}
        Value::Object(o)
            if o.len() == 2 && o.contains_key("definition") && o.contains_key("body") =>
        {
            let d = json::u32_of(&o["definition"]).ok_or("bad polymorphic definition")?;
            Record::poly(d, to_record(&o["body"])?)
        }
        // a type-38 actor command entry (tools/actor_commands.py's value form, e.g. the actor command list at +0x90 of
        // Auth 0x80800868 in sandbox carrier_b7): {"kind", "condition", "command", "wait"}; the Python's _subst keeps
        // these keywords and ActorCommandCodec._from reads them (kind default -1 = refused by the codec, condition 0)
        Value::Object(o) if is_command(o) => command_record(o)?,
        Value::Object(o) => {
            let mut m = BTreeMap::new();
            for (k, x) in o {
                let off = json::int_text(k)
                    .and_then(|o| u32::try_from(o).ok())
                    .ok_or_else(|| format!("member key {k:?} is not an offset"))?;
                m.insert(off, to_record(x)?);
            }
            Record::Struct(m)
        }
        Value::Array(a) => Record::List(
            a.iter()
                .map(|x| to_record(x).map(Some))
                .collect::<Result<_, _>>()?,
        ),
        Value::Null => return Err("null in a row value".into()),
        Value::String(s) => return Err(format!("text {s:?} in a row value")),
    })
}

const COMMAND_KEYS: [&str; 4] = ["kind", "condition", "command", "wait"];

fn is_command(o: &Map<String, Value>) -> bool {
    o.contains_key("kind") && o.keys().all(|k| COMMAND_KEYS.contains(&k.as_str()))
}

/// `ActorCommandCodec._from`'s reading of an entry -> the codec's `Value::Command`, carried opaque in the row (the host
/// adapter's `value_of` hands a `Record::Other` holding a codec value to the encoder as it is).
fn command_record(o: &Map<String, Value>) -> Result<Record, String> {
    let small = |k: &str, default: i64| -> Result<i8, String> {
        let v = match o.get(k) {
            None | Some(Value::Null) => default,
            Some(x) => {
                json::int(x).ok_or_else(|| format!("command entry: {k} is not an integer"))?
            }
        };
        i8::try_from(v).map_err(|_| format!("command entry: {k} {v} out of range"))
    };
    let body = |k: &str| -> Result<frontier_codec::Value, String> {
        match o.get(k) {
            None | Some(Value::Null) => Ok(frontier_codec::Value::empty()),
            Some(x) => Ok(codec_value(&to_record(x)?)),
        }
    };
    Ok(Record::Other(OpaqueValue(Arc::new(
        frontier_codec::Value::Command {
            kind: small("kind", -1)?,
            condition: small("condition", 0)?,
            command: Box::new(body("command")?),
            wait: Box::new(body("wait")?),
        },
    ))))
}

/// A [`Record`] -> the codec's value (the same tree; the host adapter's `values::value_of`, needed here only for a command
/// entry's payloads).
pub fn codec_value(r: &Record) -> frontier_codec::Value {
    use frontier_codec::Value as V;
    match r {
        Record::Int(i) => V::Int(*i),
        Record::Real(f) => V::Real(*f),
        Record::Struct(m) => V::Struct(m.iter().map(|(k, x)| (*k, codec_value(x))).collect()),
        Record::List(l) => V::List(l.iter().map(|x| x.as_ref().map(codec_value)).collect()),
        Record::Other(o) => match (o.0.downcast_ref::<V>(), r.as_poly()) {
            (Some(v), _) => v.clone(),
            (None, Some(p)) => V::Poly {
                definition: Some(frontier_codec::Handle(p.definition)),
                body: Some(Box::new(codec_value(&p.body))),
            },
            (None, None) => V::empty(),
        },
    }
}

/// The command entry a row value carries (a [`Record::Other`] built from a {"kind", ...} entry), for tests and logs.
pub fn as_command(r: &Record) -> Option<&frontier_codec::Value> {
    match r {
        Record::Other(o) => o.0.downcast_ref::<frontier_codec::Value>(),
        _ => None,
    }
}

// ---- builders (tools/ah_ref.py) -------------------------------------------------------------------------------------

struct Args<'a> {
    name: &'a str,
    map: Map<String, Value>,
}

impl<'a> Args<'a> {
    fn new(name: &'a str, v: &Value) -> Result<Args<'a>, String> {
        match v {
            Value::Object(m) => Ok(Args {
                name,
                map: m.clone(),
            }),
            Value::Null => Ok(Args {
                name,
                map: Map::new(),
            }),
            _ => Err(format!("builder {name}: args is not an object")),
        }
    }

    fn take(&mut self, k: &str) -> Option<Value> {
        self.map.remove(k).filter(|v| !v.is_null())
    }

    fn int(&mut self, k: &str, default: i64) -> Result<i64, String> {
        match self.take(k) {
            None => Ok(default),
            Some(v) => {
                json::int(&v).ok_or_else(|| format!("builder {}: {k} is not an integer", self.name))
            }
        }
    }

    fn opt_int(&mut self, k: &str) -> Result<Option<i64>, String> {
        match self.take(k) {
            None => Ok(None),
            Some(v) => json::int(&v)
                .map(Some)
                .ok_or_else(|| format!("builder {}: {k} is not an integer", self.name)),
        }
    }

    fn flag(&mut self, k: &str, default: bool) -> bool {
        match self.take(k) {
            None => default,
            Some(v) => json::truthy(Some(&v)),
        }
    }

    fn record(&mut self, k: &str) -> Result<Option<Record>, String> {
        self.take(k).map(|v| to_record(&v)).transpose()
    }

    /// Python's TypeError on an unexpected keyword.
    fn done(self) -> Result<(), String> {
        match self.map.keys().next() {
            None => Ok(()),
            Some(k) => Err(format!("builder {}: unexpected argument {k:?}", self.name)),
        }
    }
}

fn put(v: &mut Record, off: u32, x: Record) {
    if let Record::Struct(m) = v {
        m.insert(off, x);
    }
}

/// `v.update(extra)`: the members of `extra` replace the builder's.
fn update(v: &mut Record, extra: Option<Record>) {
    if let (Record::Struct(m), Some(Record::Struct(e))) = (v, extra) {
        m.extend(e);
    }
}

fn counted(items: Vec<Record>) -> Record {
    Record::st([
        (0, Record::int(items.len() as i64)),
        (4, Record::List(items.into_iter().map(Some).collect())),
    ])
}

fn int_list(v: &Value) -> Result<Vec<i64>, String> {
    v.as_array()
        .ok_or("expected a list")?
        .iter()
        .map(|x| json::int(x).ok_or_else(|| "expected integers".to_string()))
        .collect()
}

/// `squad_body`.
pub fn squad_body(counts: Option<&[i64]>, generation: Option<i64>, mode: i64, hold: i64) -> Record {
    let mut v = Record::st([(0x5C, Record::int(mode)), (0x5D, Record::int(hold))]);
    if let Some(c) = counts {
        put(
            &mut v,
            0x2C,
            counted(c.iter().map(|x| Record::int(*x)).collect()),
        );
    }
    if let Some(g) = generation {
        put(&mut v, 0x44, Record::int(g));
    }
    v
}

fn build_squad(a: &mut Args) -> Result<Record, String> {
    let counts = match a.take("counts") {
        None => None,
        Some(v) => Some(int_list(&v)?),
    };
    if counts.as_ref().is_some_and(|c| c.len() > 8) {
        return Err("a squad has at most 8 cells".into());
    }
    let generation = if a.map.contains_key("generation") {
        a.opt_int("generation")?
    } else {
        Some(1)
    };
    let mode = a.int("mode", 0)?;
    let hold = a.int("hold", 0)?;
    let mut v = squad_body(counts.as_deref(), generation, mode, hold);
    if let Some(h) = a.take("hashes") {
        let hs: Vec<Record> = h
            .as_array()
            .ok_or("hashes is not a list")?
            .iter()
            .map(|x| json::u32_of(x).map(|u| Record::Int(u as i128)))
            .collect::<Option<_>>()
            .ok_or("hashes: bad hash")?;
        if hs.len() > 6 {
            return Err("a squad carries at most 6 name hashes".into());
        }
        put(&mut v, 0x10, counted(hs));
    }
    if let Some(seed) = a.opt_int("seed")? {
        put(&mut v, 0x48, Record::Int((seed as u32) as i128));
    }
    if let Some(x) = a.opt_int("x4c")? {
        put(&mut v, 0x4C, Record::int(x));
    }
    if let Some(s) = a.record("ai_setting")? {
        put(&mut v, 0x40, s);
    }
    if let Some(loc) = a.take("location") {
        let l = loc
            .as_array()
            .filter(|l| l.len() == 3)
            .ok_or("location is [reference, a, b]")?;
        if !l[0].is_null() {
            put(&mut v, 0, to_record(&l[0])?);
        }
        put(&mut v, 0x54, to_record(&l[1])?);
        put(&mut v, 0x58, to_record(&l[2])?);
    }
    let extra = a.record("extra")?;
    update(&mut v, extra);
    Ok(v)
}

pub fn actor_body(spawn: bool, generation: i64, hold: i64, mode: i64) -> Record {
    Record::st([
        (0, Record::int(generation)),
        (4, Record::int(mode)),
        (5, Record::int(hold)),
        (6, Record::int(spawn as i64)),
    ])
}

fn build_actor(a: &mut Args) -> Result<Record, String> {
    let spawn = a.flag("spawn", true);
    let generation = a.int("generation", 1)?;
    let hold = a.int("hold", 0)?;
    let mode = a.int("mode", 0)?;
    let mut v = actor_body(spawn, generation, hold, mode);
    let extra = a.record("extra")?;
    update(&mut v, extra);
    Ok(v)
}

/// `device_record`: one property record of a world object (definition 0x8080279A, polymorphic).
pub fn device_record(switch: Option<f64>, serial: i64, snap: bool, a: f64) -> Record {
    let body = Record::st([
        (0, Record::int(0)),
        (4, Record::int(0)),
        (8, Record::Real(a as f32)),
        (0xC, Record::int(0)),
        (0x10, Record::int(0)),
        (0x14, Record::Real(0.0)),
        (0x18, Record::int(if switch.is_none() { 0 } else { serial })),
        (
            0x1C,
            Record::int(if snap && switch.is_some() { serial } else { 0 }),
        ),
        (0x20, Record::Real(switch.unwrap_or(0.0) as f32)),
    ]);
    Record::poly(DEVICE_RECORD, body)
}

pub fn object_body(
    exists: bool,
    generation: i64,
    reference: Option<Record>,
    records: Vec<Record>,
) -> Record {
    let n = records.len();
    let mut plist = Record::st([(0, Record::int(n as i64))]);
    if n > 0 {
        put(
            &mut plist,
            0x10,
            Record::List(records.into_iter().map(Some).collect()),
        );
    }
    Record::st([
        (0, Record::int(generation)),
        (4, Record::int(exists as i64)),
        (8, reference.unwrap_or_else(no_slot)),
        (0x10, plist),
    ])
}

/// A JSON device record as `device_record()` returns it ({"definition": .., "body": {..}}) or its keyword form
/// ({"switch", "serial", "snap", "a"}).
fn record_arg(v: &Value) -> Result<Record, String> {
    if let Some(def) = v.get("definition") {
        let d = json::u32_of(def).ok_or("record definition")?;
        let body = to_record(v.get("body").unwrap_or(&Value::Null))?;
        return Ok(Record::poly(d, body));
    }
    Ok(device_record(
        v.get("switch").and_then(json::float),
        v.get("serial").and_then(json::int).unwrap_or(1),
        json::truthy(v.get("snap")),
        v.get("a").and_then(json::float).unwrap_or(1.0),
    ))
}

fn build_object(a: &mut Args) -> Result<Record, String> {
    let exists = a.flag("exists", true);
    let generation = a.int("generation", 1)?;
    let reference = a.record("reference")?;
    let records = match a.take("records") {
        None => Vec::new(),
        Some(v) => v
            .as_array()
            .ok_or("records is not a list")?
            .iter()
            .map(record_arg)
            .collect::<Result<_, _>>()?,
    };
    if records.len() > 3 {
        return Err("an object row carries at most 3 property records".into());
    }
    let mut v = object_body(exists, generation, reference, records);
    let extra = a.record("extra")?;
    update(&mut v, extra);
    Ok(v)
}

pub fn sequence_body(
    start: i64,
    serial: i64,
    variants: &[(i64, i64)],
    reference: Option<Record>,
) -> Record {
    Record::st([
        (0, Record::int(start)),
        (4, Record::int(serial & 0xFF)),
        (
            8,
            counted(
                variants
                    .iter()
                    .map(|(x, y)| Record::st([(0, Record::int(*x)), (4, Record::int(*y))]))
                    .collect(),
            ),
        ),
        (0x24, reference.unwrap_or_else(no_slot)),
    ])
}

fn build_sequence(a: &mut Args) -> Result<Record, String> {
    let start = a
        .opt_int("start")?
        .ok_or("builder sequence: start is missing")?;
    let serial = a.int("serial", 1)?;
    let variants = match a.take("variants") {
        None => Vec::new(),
        Some(v) => v
            .as_array()
            .ok_or("variants is not a list")?
            .iter()
            .map(|p| {
                let l = int_list(p)?;
                if l.len() == 2 {
                    Ok((l[0], l[1]))
                } else {
                    Err("a variant is [hash, bits]".to_string())
                }
            })
            .collect::<Result<_, _>>()?,
    };
    let reference = a.record("reference")?;
    let mut v = sequence_body(start, serial, &variants, reference);
    let extra = a.record("extra")?;
    update(&mut v, extra);
    Ok(v)
}

/// XeniaDestiny m5_objectives_x360 (PT6-C3): a chain's own waypoint marker (args "marker") - the captured image's layout:
/// state + ten 0x40-byte marker entries at +0x40, the first the marker, the others "unused".
fn marker_value(
    marker: &Value,
    slot: SlotKey,
    state: i64,
    marker_sub: i64,
) -> Result<Record, String> {
    let bubble = marker
        .get("bubble")
        .and_then(json::int)
        .ok_or("args.marker needs a bubble and either a target or a pos [x, y, z]")?;
    let pos3 = |p: Option<&Value>| -> Option<[f64; 3]> {
        let l = p?.as_array()?;
        if l.len() != 3 {
            return None;
        }
        Some([
            json::float(&l[0])?,
            json::float(&l[1])?,
            json::float(&l[2])?,
        ])
    };
    let (target, kind, pos) =
        if let Some(t) = marker.get("target").filter(|t| json::truthy(Some(t))) {
            let k = slot_key(t).ok_or("args.marker target is not a slot")?;
            (
                slot_ref(&k),
                marker.get("kind").and_then(json::int).unwrap_or(5),
                pos3(marker.get("pos")).unwrap_or([0.0; 3]),
            )
        } else {
            let p = pos3(marker.get("pos"))
                .ok_or("args.marker without a target needs pos [x, y, z]")?;
            (
                slot_ref(&slot),
                marker.get("kind").and_then(json::int).unwrap_or(1),
                p,
            )
        };
    if !(1..=15).contains(&kind) {
        return Err(format!(
            "args.marker kind {kind} is not a 1.00 kind byte (1..15; 0 is dropped by the client)"
        ));
    }
    let vec3 = |p: [f64; 3]| {
        Record::st([
            (0, Record::Real(p[0] as f32)),
            (4, Record::Real(p[1] as f32)),
            (8, Record::Real(p[2] as f32)),
        ])
    };
    let unused = || {
        Record::st([
            (0, Record::int(0)),
            (1, Record::int(0)),
            (4, no_slot()),
            (0xC, Record::int(-1)),
            (0x10, vec3([0.0; 3])),
            (0x20, no_slot()),
        ])
    };
    let first = Record::st([
        (0, Record::int(kind)),
        (1, Record::int(marker_sub)),
        (0xC, Record::int(bubble)),
        (0x10, vec3(pos)),
        (0x20, target),
    ]);
    let mut entries = BTreeMap::new();
    entries.insert(0u32, first);
    for i in 1..10u32 {
        entries.insert(i * 0x40, unused());
    }
    Ok(Record::st([
        (0, Record::int(state)),
        (0x40, Record::Struct(entries)),
    ]))
}

fn build_player_objective(
    a: &mut Args,
    slot: SlotKey,
    ctx: &RowCtx,
    image: Option<Record>,
) -> Result<Record, String> {
    let marker = a.take("marker");
    let state = a.int("state", 1)?;
    let players = a.int("players", -1)?;
    let mut v = match &marker {
        Some(m) => marker_value(m, slot, state, ctx.marker_sub)?,
        None => match image {
            // m5_objectives `merged_entry`: the captured image under the builder's members
            Some(mut img) => {
                put(&mut img, 0, Record::int(state));
                img
            }
            None => Record::st([(0, Record::int(state))]),
        },
    };
    put(&mut v, 0x2C0, Record::int(players));
    if let Some(r) = a.record("reference")? {
        put(&mut v, 4, r);
    }
    if let Some(t) = a.record("target")? {
        put(&mut v, 0x38, t);
    }
    if let Some(p) = a.opt_int("progress")? {
        put(&mut v, 0x2C4, Record::int(p));
    }
    // (m5_objectives: "image" picked the captured image in resolve_row)
    a.take("image");
    let extra = a.record("extra")?;
    update(&mut v, extra);
    Ok(v)
}

pub fn trigger_body(armed: bool, since: i64) -> Record {
    Record::st([(0, Record::int(armed as i64)), (4, Record::int(since))])
}

fn build_cinematic(a: &mut Args) -> Result<Record, String> {
    let start = a
        .opt_int("start")?
        .ok_or("builder cinematic: start is missing")?;
    let serial = a.int("serial", 1)?;
    let playing = a.flag("playing", true);
    let team = a.int("team", -1)?;
    let mut v = Record::st([
        (0, Record::int(start)),
        (4, Record::int(serial)),
        (8, Record::int(playing as i64)),
        (9, Record::int(0)),
        (0xC, no_slot()),
        (0x14, Record::int(team)),
        (0x18, Record::st([(0, Record::int(0))])),
        (0x9C, Record::st([(0, Record::int(0))])),
    ]);
    let extra = a.record("extra")?;
    update(&mut v, extra);
    Ok(v)
}

/// `player_sensor_body`: binds the member whose character id is `player_id` to a player sensor (slot type 12).
pub fn player_sensor_body(
    player_id: i64,
    faction: i64,
    assigned: bool,
    bubble: i64,
    ready: bool,
) -> Record {
    Record::st([
        (
            0,
            Record::st([
                (0, Record::int(bubble)),
                (4, Record::int(0)),
                (8, Record::int(ready as i64)),
                (9, Record::int(ready as i64)),
                (0xA, Record::int(0)),
            ]),
        ),
        (0x10, Record::st([(0, Record::Real(0.0))])),
        (
            0x18,
            Record::st([
                (0, Record::int(player_id)),
                (8, Record::int(0)),
                (9, Record::int(faction)),
                (0xC, Record::st([(0, Record::int(0))])),
            ]),
        ),
        (0x48, Record::int(assigned as i64)),
        (0x4C, Record::int(-1)),
    ])
}

fn build_player_sensor(a: &mut Args) -> Result<Record, String> {
    let player_id = a
        .opt_int("player_id")?
        .ok_or("builder player_sensor: player_id is missing")?;
    let faction = a.int("faction", 0)?;
    let assigned = a.flag("assigned", true);
    let bubble = a.int("bubble", -1)?;
    let ready = a.flag("ready", true);
    let has_object = a.flag("has_object", false);
    let u32_4 = a.int("u32_4", 0)?;
    let u8_20 = a.int("u8_20", 0)?;
    let mut v = player_sensor_body(player_id, faction, assigned, bubble, ready);
    if let Record::Struct(m) = &mut v {
        if let Some(Record::Struct(b)) = m.get_mut(&0) {
            b.insert(4, Record::int(u32_4));
            b.insert(0xA, Record::int(has_object as i64));
        }
        if let Some(Record::Struct(p)) = m.get_mut(&0x18) {
            p.insert(8, Record::int(u8_20));
        }
    }
    let extra = a.record("extra")?;
    update(&mut v, extra);
    Ok(v)
}

/// `lifetime_body` (a Lifetime row a content file writes itself; the instance builds the usual one).
fn build_lifetime(a: &mut Args, flag: i64) -> Result<Record, String> {
    let state = a
        .opt_int("state")?
        .ok_or("builder lifetime: state is missing")?;
    let flag = a.int("flag", flag)?;
    let mut v = Record::st([
        (0, Record::int(state)),
        (1, Record::int(flag)),
        (4, Record::int(a.int("s32_4", 0)?)),
        (8, Record::int(a.int("u32_8", 0)?)),
        (0xC, Record::int(a.int("s32_c", 0)?)),
        (0x10, Record::st([(0, Record::int(0))])),
        (0x984, Record::int(-1)),
        (0x988, Record::Int(NO_HASH as i128)),
    ]);
    if let Some(t) = a.take("time_of_day") {
        let t = json::float(&t).ok_or("time_of_day")?;
        put(&mut v, 0x98C, Record::int(1));
        put(&mut v, 0x990, Record::Real(t as f32));
    }
    let tail: Vec<(String, Value)> = a.map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (k, x) in tail {
        if let Some(off) = k
            .strip_prefix('x')
            .and_then(|h| u32::from_str_radix(h, 16).ok())
        {
            put(&mut v, off, to_record(&x)?);
            a.map.remove(&k);
        }
    }
    Ok(v)
}

/// What resolving a row needs besides the entry: the dump, the facts, and settings the builders read.
pub struct RowCtx<'a> {
    pub slots: &'a SlotList,
    pub facts: &'a Facts,
    /// R191 ah_lifetime_joinable: the Lifetime flag of a "lifetime" builder row that names none
    pub lifetime_flag: i64,
    /// xdr_m5_marker_sub
    pub marker_sub: i64,
    /// m5_objectives: the scenario's objective images document (crate::m5_images) and xdr_m5_marker_kind
    pub images: Option<&'a Value>,
    pub marker_kind: Option<&'a Value>,
}

/// `_resolve_row`: one row entry -> a sensor row.
pub fn resolve_row(entry: &Value, ctx: &RowCtx) -> Result<SensorRow, String> {
    let e = entry.as_object().ok_or("a row entry is an object")?;
    let sel = e.get("slot").and_then(Value::as_object).ok_or(
        r#""slot" is missing: {"bundle", "type", "index"} | {"type", "nth"} | {"slot": n}"#,
    )?;
    let (key, info) =
        if sel.contains_key("bundle") && sel.contains_key("index") && sel.contains_key("type") {
            let k = slot_key(e.get("slot").unwrap_or(&Value::Null)).ok_or("bad slot")?;
            (k, ctx.slots.get(&k))
        } else {
            if ctx.slots.is_empty() {
                return Err("this slot selector needs the sensor dump (ah_sensors_file)".into());
            }
            let found = if let Some(n) = sel.get("slot").and_then(json::int) {
                ctx.slots.all().iter().find(|s| s.slot == Some(n))
            } else if let Some(t) = sel.get("type").and_then(json::int) {
                let nth = sel.get("nth").and_then(json::int).unwrap_or(0).max(0) as usize;
                ctx.slots
                    .all()
                    .iter()
                    .filter(|s| s.key.kind as i64 == t)
                    .nth(nth)
            } else {
                return Err(format!("slot selector {sel:?}"));
            };
            let s = found.ok_or_else(|| format!("no slot in the sensor dump matches {sel:?}"))?;
            (s.key, Some(s))
        };
    let builder = e.get("builder").and_then(Value::as_str);
    if e.contains_key("payload_hex") || e.contains_key("image_hex") {
        return Err("payload_hex / image_hex rows are not supported by the Rust server (write a value or a builder)".into());
    }
    let mut auth = e
        .get("auth")
        .and_then(json::u32_of)
        .or(info.and_then(|s| s.auth));
    if auth.is_none() {
        auth = builder.and_then(builder_auth).map(|b| b.0);
    }
    let marker = builder == Some("player_objective")
        && e.get("args").and_then(|a| a.get("marker")).is_some();
    if marker {
        // m5_objectives' synthetic image: auth 80802A1B, has_sense false
        auth = Some(PLAYER_OBJECTIVE_AUTH);
    }
    // m5_objectives `merged_entry`: a captured image of (slot, state) for an explicit type-32 slot (X5-5)
    let image = match (builder, ctx.images) {
        (Some("player_objective"), Some(doc)) if !marker && sel.contains_key("bundle") => {
            crate::m5_images::lookup(doc, key, e.get("args").unwrap_or(&Value::Null))
                .map(|img| crate::m5_images::image_record(img, ctx.marker_kind, ctx.marker_sub))
                .transpose()?
        }
        _ => None,
    };
    if image.is_some() {
        auth = Some(PLAYER_OBJECTIVE_AUTH);
    }
    let sense = !marker
        && image.is_none()
        && match e.get("has_sense") {
            Some(v) => json::truthy(Some(v)),
            None => match info {
                Some(s) => s.sense.is_some(),
                None => builder.and_then(builder_auth).is_some_and(|b| b.1),
            },
        };
    let reset = e
        .get("reset")
        .map(|v| json::truthy(Some(v)))
        .unwrap_or(true);
    let value = if let Some(name) = builder {
        let mut raw_args = e.get("args").cloned().unwrap_or(Value::Null);
        if name == "player_sensor" {
            // pvp_match_x360 `_resolve_row`: the team faction on a PvP row
            if let Some(b) = ctx.facts.0.get(crate::pvp::FACT) {
                crate::pvp::remap_faction(&mut raw_args, *b);
            }
        }
        let args = subst(&raw_args, ctx.facts)?;
        let mut a = Args::new(name, &args)?;
        let v = match name {
            "squad" => build_squad(&mut a)?,
            "actor" => build_actor(&mut a)?,
            "object" => build_object(&mut a)?,
            "sequence" => build_sequence(&mut a)?,
            "player_objective" => build_player_objective(&mut a, key, ctx, image)?,
            "trigger" => {
                let armed = a.flag("armed", true);
                let since = a.int("since", 1)?;
                trigger_body(armed, since)
            }
            "cinematic" => build_cinematic(&mut a)?,
            "player_sensor" => build_player_sensor(&mut a)?,
            "lifetime" => build_lifetime(&mut a, ctx.lifetime_flag)?,
            "hard_wipe" => {
                let (x, y) = (a.int("a", 0)?, a.int("b", 0)?);
                let (total, start) = (a.opt_int("total")?, a.opt_int("start")?);
                let mark = a.int("m", 0)?;
                let timer = total.zip(start);
                crate::darkness::hard_wipe_record(x != 0, y != 0, timer, mark)
            }
            other => return Err(format!("builder {other:?} (known: actor, cinematic, hard_wipe, lifetime, object, player_objective, player_sensor, sequence, squad, trigger)")),
        };
        a.done()?;
        Some(v)
    } else if let Some(v) = e.get("value") {
        Some(to_record(&subst(v, ctx.facts)?)?)
    } else {
        None
    };
    let auth = match (auth, &value) {
        (Some(a), _) => a,
        (None, None) => 0,
        (None, Some(_)) => {
            return Err("a body needs the Auth definition (auth, or a dump that names it)".into())
        }
    };
    Ok(SensorRow {
        slot: key,
        auth,
        body: match value {
            Some(v) => RowBody::Value(v),
            None => RowBody::Reset,
        },
        reset,
        sense,
    })
}

/// `_snapshot`'s "standing" rows: a row laid over the rows built so far. A slot named again replaces the earlier row in
/// place; a change-only row (reset false, same Auth, both with a body) is MERGED over it (a snapshot is the whole state,
/// so the earlier row's members stay and the changed ones lie on top).
pub fn lay_row(rows: &mut Vec<SensorRow>, row: SensorRow) {
    if let Some(before) = rows.iter_mut().find(|r| r.slot == row.slot) {
        if !row.reset && before.auth == row.auth {
            if let (RowBody::Value(old), RowBody::Value(new)) = (&mut before.body, &row.body) {
                old.merge(new);
                return;
            }
        }
        *before = row;
    } else {
        rows.push(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn facts() -> Facts {
        let mut f = Facts::default();
        f.set("time", 120);
        f.set("player_id", 77);
        f
    }

    #[test]
    fn subst_forms() {
        let f = facts().with_beat_times([(&"sandbox:x:pe_start".to_string(), &55u32)].into_iter());
        assert_eq!(subst(&json!("$time+10"), &f).unwrap(), json!(130));
        assert_eq!(subst(&json!("$time-1"), &f).unwrap(), json!(119));
        assert_eq!(subst(&json!("$beat_time:pe_start"), &f).unwrap(), json!(55));
        assert!(subst(&json!("$nope"), &f).is_err());
        assert_eq!(
            to_record(&subst(&json!({"0x8": "$slot:0BADF00D/1/5"}), &f).unwrap()).unwrap(),
            Record::st([(8, slot_ref(&slot_key(&json!("0BADF00D/1/5")).unwrap()))])
        );
        assert_eq!(
            to_record(&subst(&json!({"$bytes": "0a0b"}), &f).unwrap()).unwrap(),
            Record::st([(0, Record::int(10)), (1, Record::int(11))])
        );
    }

    #[test]
    fn squad_builder_and_resolve() {
        let slots = SlotList::from_dump(&json!({"slots": [
            {"slot": 5, "bundle": "0BADF00D", "type": 1, "index": 5, "bubble": 14, "auth": "8080071E", "sense": "80800357"},
            {"slot": 6, "bundle": "0BADF00D", "type": 12, "index": 6, "bubble": -1, "auth": "808022A5", "sense": "80802C30"},
            {"slot": 8, "bundle": "0BADF00D", "type": 12, "index": 8, "bubble": -1, "auth": "808022A5", "sense": "80802C30"}]}))
        .unwrap();
        let f = facts();
        let ctx = RowCtx {
            slots: &slots,
            facts: &f,
            lifetime_flag: 0,
            marker_sub: 0,
            images: None,
            marker_kind: None,
        };
        let row = resolve_row(
            &json!({"slot": {"bundle": "0BADF00D", "type": 1, "index": 5}, "builder": "squad",
                    "args": {"counts": [2, 1], "generation": 3, "seed": "$time+7"}}),
            &ctx,
        )
        .unwrap();
        assert_eq!(row.auth, SQUAD_AUTH);
        assert!(row.sense && row.reset);
        let RowBody::Value(v) = &row.body else {
            panic!()
        };
        assert_eq!(v.int_at(&[0x44]), Some(3));
        assert_eq!(v.int_at(&[0x2C, 0]), Some(2));
        assert_eq!(v.int_at(&[0x48]), Some(127));
        // {"type": 12, "nth": 1}: the second player sensor slot
        let row = resolve_row(
            &json!({"slot": {"type": 12, "nth": 1}, "builder": "player_sensor", "args": {"player_id": "$player_id", "faction": 1}}),
            &ctx,
        )
        .unwrap();
        assert_eq!(row.slot.index, 8);
        let RowBody::Value(v) = &row.body else {
            panic!()
        };
        assert_eq!(v.int_at(&[0x18, 0]), Some(77));
        assert_eq!(v.int_at(&[0x18, 9]), Some(1));
        assert!(resolve_row(
            &json!({"slot": {"type": 12, "nth": 1}, "builder": "squad", "args": {"bogus": 1}}),
            &ctx
        )
        .is_err());
        // a reset row with no body
        let row = resolve_row(
            &json!({"slot": {"bundle": "0BADF00D", "type": 1, "index": 5}}),
            &ctx,
        )
        .unwrap();
        assert_eq!(row.body, RowBody::Reset);
    }

    #[test]
    fn lay_row_merges_change_only_rows() {
        let k = slot_key(&json!("0BADF00D/1/5")).unwrap();
        let mut rows = vec![SensorRow {
            slot: k,
            auth: SQUAD_AUTH,
            body: RowBody::Value(squad_body(Some(&[2]), Some(1), 0, 0)),
            reset: true,
            sense: true,
        }];
        lay_row(
            &mut rows,
            SensorRow {
                slot: k,
                auth: SQUAD_AUTH,
                body: RowBody::Value(Record::st([(0x54, Record::int(9))])),
                reset: false,
                sense: true,
            },
        );
        assert_eq!(rows.len(), 1);
        let RowBody::Value(v) = &rows[0].body else {
            panic!()
        };
        assert_eq!(v.int_at(&[0x44]), Some(1));
        assert_eq!(v.int_at(&[0x54]), Some(9));
        assert!(rows[0].reset);
    }

    #[test]
    fn marker_objective() {
        let slots = SlotList::default();
        let f = facts();
        let ctx = RowCtx {
            slots: &slots,
            facts: &f,
            lifetime_flag: 0,
            marker_sub: 0,
            images: None,
            marker_kind: None,
        };
        let row = resolve_row(
            &json!({"slot": {"bundle": "6F9FB620", "type": 32, "index": 6}, "builder": "player_objective",
                    "args": {"state": 3, "players": -1, "marker": {"bubble": 19, "pos": [1.0, 2.0, 3.0]}}}),
            &ctx,
        )
        .unwrap();
        let RowBody::Value(v) = &row.body else {
            panic!()
        };
        assert_eq!(v.int_at(&[0]), Some(3));
        assert_eq!(v.int_at(&[0x40, 0, 0]), Some(1));
        assert_eq!(v.int_at(&[0x40, 0, 0xC]), Some(19));
        assert_eq!(v.int_at(&[0x40, 0x240, 0xC]), Some(-1));
        assert_eq!(v.int_at(&[0x2C0]), Some(-1));
    }
}
