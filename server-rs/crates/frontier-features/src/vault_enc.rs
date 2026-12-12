//! What the Vault of Glass encounters share (destiny_re encounters.py `Spire._gen` / `_squad_row` / `_device_row` / `_sequence_row`,
//! `take`, the host's shared dicts): the generation rule, the row forms, the log / action buffers, and the client's incident as the
//! encounters read it (`incident_fits`, vault_well_x360). The encounter types themselves: spire_gaze.rs (Gaze, Labyrinth),
//! vault_well.rs (Stages, the Templar's Well), vault_atheon.rs (Atheon); encounter.rs drives every type (`_encounter_event` /
//! `_encounter_tick`).

use std::collections::{BTreeMap, BTreeSet};

use frontier_instance::{LogNote, SlotKey};
use serde_json::{json, Map, Value};

use crate::bus::Flat;
use crate::encounter::Action;
use crate::json as js;
use crate::rows::OBJECT_AUTH;
use crate::sandbox;
use crate::slots::{key_text, slot_key};

pub const SQUAD_AUTH_HEX: &str = "8080071E";
pub const AI_OBJECTIVE_AUTH_HEX: &str = "808004FA";
pub const ACTOR_DEAD: u32 = 0x30;

pub fn slot_json(k: &SlotKey) -> Value {
    json!({"bundle": format!("{:08X}", k.bundle), "type": k.kind, "index": k.index})
}

pub fn key(v: Option<&Value>) -> Option<SlotKey> {
    v.and_then(slot_key)
}

pub fn fnum(m: &Map<String, Value>, k: &str, d: f64) -> f64 {
    m.get(k)
        .filter(|v| !v.is_null())
        .and_then(js::float)
        .unwrap_or(d)
}

pub fn obj(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

pub fn list(v: Option<&Value>) -> Vec<Value> {
    v.and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `int(e.get("units") or [1])` summed / as a list
pub fn units(e: &Map<String, Value>) -> Vec<i64> {
    let u: Vec<i64> = list(e.get("units")).iter().filter_map(js::int).collect();
    if u.is_empty()
        && !e
            .get("units")
            .is_some_and(|x| x.as_array().is_some_and(|a| !a.is_empty()))
    {
        vec![1]
    } else {
        u
    }
}

/// One client incident as the encounters read it (`_script_event("incident", ints, names, slots, data_hex)`: one per record).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IncDetail {
    pub ints: Vec<i64>,
    pub names: Vec<String>,
    pub slots: Vec<SlotKey>,
    pub data_hex: String,
}

/// vault_well_x360 `incident_fits(match, detail)`
pub fn incident_fits(m: Option<&Value>, d: &IncDetail) -> bool {
    let Some(m) = m.filter(|m| js::truthy(Some(m))) else {
        return true;
    };
    if let Some(want) = m.get("ints").filter(|v| !v.is_null()) {
        let want: Vec<i64> = list(Some(want)).iter().filter_map(js::int).collect();
        if d.ints.len() < want.len() || d.ints[..want.len()] != want[..] {
            return false;
        }
    }
    if let Some(n) = m
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if !d.names.iter().any(|x| x == n) {
            return false;
        }
    }
    if let Some(t) = m.get("trigger").filter(|v| js::truthy(Some(v))) {
        match slot_key(t) {
            Some(k) if d.slots.contains(&k) => {}
            _ => return false,
        }
    }
    if let Some(h) = m.get("data_contains").filter(|v| js::truthy(Some(v))) {
        let h = h
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| h.to_string());
        if !d.data_hex.to_lowercase().contains(&h.to_lowercase()) {
            return false;
        }
    }
    true
}

/// vault_well_x360 `rule_passes`: {"member": 4 | "0x4", "equals" | "at_least" | "at_most": n} on a Sense state (a member never
/// reported holds 0).
pub fn rule_passes(rule: Option<&Value>, values: &Flat) -> bool {
    let Some(rule) = rule.filter(|r| js::truthy(Some(r))) else {
        return false;
    };
    let member = rule.get("member").and_then(js::int).unwrap_or(4) as u32;
    let v = values.get(&member).copied().unwrap_or(0.0);
    let tests: Vec<(&str, f64)> = ["at_least", "at_most", "equals"]
        .into_iter()
        .filter_map(|k| {
            rule.get(k)
                .filter(|x| !x.is_null())
                .and_then(js::float)
                .map(|x| (k, x))
        })
        .collect();
    if tests.is_empty() {
        return v >= 1.0;
    }
    tests.iter().all(|(k, x)| match *k {
        "at_least" => v >= *x,
        "at_most" => v <= *x,
        _ => v == *x,
    })
}

/// `rule_fires`: the change turns the rule true.
pub fn rule_fires(rule: Option<&Value>, before: &Flat, after: &Flat) -> bool {
    rule_passes(rule, after) && !rule_passes(rule, before)
}

/// The state every encounter keeps the same way.
#[derive(Debug, Default)]
pub struct Base {
    pub note: &'static str,
    pub spec: Map<String, Value>,
    pub bubble: u8,
    pub generation: BTreeMap<SlotKey, i64>,
    /// the merged Sense the encounter itself kept (only Gaze / Spire / Atheon fill it; `_gen` reads +0x0 from it)
    pub sense: BTreeMap<SlotKey, Flat>,
    pub device_serials: BTreeMap<SlotKey, i64>,
    pub object_generations: BTreeMap<SlotKey, i64>,
    pub message_serials: BTreeMap<SlotKey, i64>,
    pub logs: Vec<LogNote>,
    pub actions: Vec<Action>,
    pub done: bool,
}

impl Base {
    pub fn new(note: &'static str, spec: Map<String, Value>, bubble: u8) -> Base {
        Base {
            note,
            spec,
            bubble,
            ..Default::default()
        }
    }

    /// A log line of this encounter (`_log(what, ...)`): add fields with the LogNote builders, then `push`.
    pub fn line(&self, what: &str) -> LogNote {
        LogNote::new(self.note).s("what", what)
    }

    pub fn push(&mut self, n: LogNote) {
        self.logs.push(n);
    }

    pub fn act(&mut self, name: String, rows: Vec<Value>, what: &str) {
        self.actions.push(Action {
            name,
            rows,
            what: what.into(),
            transfer: None,
            beat: None,
        });
    }

    pub fn act_full(
        &mut self,
        name: String,
        rows: Vec<Value>,
        what: &str,
        beat: Option<Map<String, Value>>,
        transfer: Option<Value>,
    ) {
        self.actions.push(Action {
            name,
            rows,
            what: what.into(),
            transfer,
            beat,
        });
    }

    /// `_gen`: one past the highest of the encounter's own count (1 at first), the host's (`known`) and the client's (+0x0).
    pub fn gen(&mut self, k: SlotKey, known: i64) -> i64 {
        let reported = self
            .sense
            .get(&k)
            .and_then(|s| s.get(&0))
            .map(|v| *v as i64)
            .unwrap_or(0);
        let g = self
            .generation
            .get(&k)
            .copied()
            .unwrap_or(1)
            .max(known)
            .max(reported)
            + 1;
        self.generation.insert(k, g);
        g
    }

    /// `_squad_row(host, mod, key, entry)`
    pub fn squad_row(&mut self, k: SlotKey, entry: &Map<String, Value>, known: i64) -> Value {
        let g = self.gen(k, known);
        let counts: Vec<i64> = list(entry.get("units"))
            .iter()
            .filter_map(js::int)
            .collect();
        let (value, _p) = sandbox::squad_value(&k, entry, g, &counts, &[]);
        json!({"slot": slot_json(&k), "auth": SQUAD_AUTH_HEX, "has_sense": true, "value": value})
    }

    /// the clear form of a squad: a new generation, no seed, `cells` zero counts
    pub fn clear_row(&mut self, k: SlotKey, cells: usize, known: i64) -> Value {
        let g = self.gen(k, known);
        let mut e = Map::new();
        e.insert("seed".into(), Value::Bool(false));
        let (value, _p) = sandbox::squad_value(&k, &e, g, &vec![0; cells.max(1)], &[]);
        json!({"slot": slot_json(&k), "auth": SQUAD_AUTH_HEX, "has_sense": true, "value": value})
    }

    /// `_device_row(key, value)`: channel C serial + 1, the object's current generation
    pub fn device_row(&mut self, k: SlotKey, value: f64) -> Value {
        let serial = self.device_serials.get(&k).copied().unwrap_or(0) + 1;
        self.device_serials.insert(k, serial);
        let generation = self.object_generations.get(&k).copied().unwrap_or(1).max(1);
        json!({"slot": slot_json(&k), "auth": format!("{OBJECT_AUTH:08X}"), "has_sense": true, "builder": "object",
               "args": {"exists": true, "generation": generation, "records": [{"switch": value, "serial": serial}]}})
    }

    /// vault_well `_object_row(key, exists)`: the object on / off with a generation above the held one
    pub fn object_row(&mut self, k: SlotKey, exists: bool, known: i64) -> Value {
        let g = self
            .object_generations
            .get(&k)
            .copied()
            .unwrap_or(0)
            .max(known)
            + 1;
        self.object_generations.insert(k, g);
        json!({"slot": slot_json(&k), "auth": format!("{OBJECT_AUTH:08X}"), "has_sense": true, "builder": "object",
               "args": {"exists": exists, "generation": g}})
    }

    /// `_sequence_row(key, serial)`
    pub fn sequence_row(k: SlotKey, serial: i64) -> Value {
        json!({"slot": slot_json(&k), "builder": "sequence", "args": {"start": "$time", "serial": serial % 0xFF}})
    }

    /// the next serial of a message sequence (shared `message_serials`) and its row
    pub fn message_row(&mut self, k: SlotKey) -> Value {
        let s = self.message_serials.get(&k).copied().unwrap_or(0) + 1;
        self.message_serials.insert(k, s);
        Self::sequence_row(k, s)
    }

    pub fn take(&mut self) -> (Vec<LogNote>, Vec<Action>) {
        (
            std::mem::take(&mut self.logs),
            std::mem::take(&mut self.actions),
        )
    }
}

pub fn texts(keys: &BTreeSet<SlotKey>) -> String {
    keys.iter().map(key_text).collect::<Vec<_>>().join(",")
}

/// `sandbox.objective_value(tasks, n)`: the Auth value of an AI objective row (0x808004FA): the task bytes, +0x18 = n.
pub fn objective_value(tasks: &[i64], n: Option<i64>) -> Value {
    let t: Map<String, Value> = tasks
        .iter()
        .enumerate()
        .map(|(i, x)| (i.to_string(), json!(x)))
        .collect();
    let mut v = Map::new();
    v.insert("0".into(), Value::Object(t));
    if let Some(n) = n {
        v.insert("24".into(), json!(n));
    }
    Value::Object(v)
}
