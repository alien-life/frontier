//! X5-6..: the Vault of Glass encounters against the Python. fixtures/vault_reference.json (fixtures/dump_vault_reference.py) drives
//! destiny_re encounters.Gaze / Stages and the Vault handlers' types (labyrinth, well, atheon) with the real sandbox fragments on a fake
//! clock; each step is an event then a tick. The Rust types replay the steps; the log lines' `what`, every action (name, rows, transfer,
//! beat), the checkpoint events and the next wake (`due`) must be the same.

use std::collections::BTreeMap;

use frontier_features::bus::Flat;
use frontier_features::encounter::Action;
use frontier_features::spire_gaze::Gaze;
use frontier_features::vault_atheon::Atheon;
use frontier_features::vault_enc::IncDetail;
use frontier_features::vault_well::Stages;
use frontier_instance::{LogNote, LogValue, SlotKey};
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/vault_reference.json");

fn key(t: &str) -> SlotKey {
    frontier_features::slots::slot_key(&json!(t)).unwrap()
}

fn flat(v: &Value) -> Flat {
    v.as_object()
        .unwrap()
        .iter()
        .map(|(k, x)| {
            (
                frontier_features::json::int_text(k).unwrap() as u32,
                x.as_f64().unwrap(),
            )
        })
        .collect()
}

/// equal, numbers within f32 rounding (a Python value row and a Rust builder row reach the same member as Int / Real)
fn close(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            (x - y).abs() <= 1e-6 * (1.0 + x.abs().max(y.abs()))
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| close(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| close(v, w)))
        }
        _ => a == b,
    }
}

fn assert_close(a: &Value, b: &Value, what: String) {
    assert!(close(a, b), "{what}\n  rust: {a}\n  python: {b}");
}

fn rec_json(r: &frontier_instance::Record) -> Value {
    use frontier_instance::Record;
    match r {
        Record::Int(i) => json!(*i as f64),
        Record::Real(f) => json!(*f as f64),
        Record::Struct(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.to_string(), rec_json(v)))
                .collect(),
        ),
        Record::List(l) => Value::Array(
            l.iter()
                .map(|x| x.as_ref().map_or(Value::Null, rec_json))
                .collect(),
        ),
        other => json!(format!("{other:?}")),
    }
}

/// a row entry as the wire would carry it: resolved by rows::resolve_row (the Python's value rows and the Rust builder rows alike)
fn resolved(row: &Value) -> Value {
    let slots = frontier_features::SlotList::default();
    let mut facts = frontier_features::rows::Facts::default();
    facts.set("time", 1000);
    let ctx = frontier_features::rows::RowCtx {
        slots: &slots,
        facts: &facts,
        lifetime_flag: 0,
        marker_sub: 0,
        images: None,
        marker_kind: None,
    };
    match frontier_features::rows::resolve_row(row, &ctx) {
        Ok(r) => {
            json!({"slot": format!("{:?}", r.slot), "auth": r.auth, "sense": r.sense, "reset": r.reset,
                        "value": match &r.body { frontier_instance::RowBody::Value(v) => rec_json(v), _ => Value::Null }})
        }
        Err(e) => json!({"error": e, "row": row}),
    }
}

/// an action's rows compared resolved and as a set (the Python built some from set iteration: the curse's surviving Oracles)
fn sorted_rows(mut v: Value) -> Value {
    if v[1] == json!("act") {
        if let Some(rows) = v[3].as_array_mut() {
            for r in rows.iter_mut() {
                *r = resolved(r);
            }
            rows.sort_by_key(|r| r.to_string());
        }
    }
    v
}

trait Run {
    fn step(&mut self, st: &[Value], now: f64);
    fn tick(&mut self, now: f64);
    fn take(&mut self) -> (Vec<LogNote>, Vec<Action>);
    fn emits(&mut self) -> Vec<(String, String)>;
    fn due(&self, now: f64) -> Option<f64>;
}

impl Run for Gaze {
    fn step(&mut self, st: &[Value], now: f64) {
        match st[1].as_str().unwrap() {
            "sense" => self.on_sense(
                key(st[2].as_str().unwrap()),
                &flat(&st[3]),
                &flat(&st[4]),
                now,
            ),
            "wiped" => self.on_squad_wiped(key(st[2].as_str().unwrap()), now),
            _ => {}
        }
    }
    fn tick(&mut self, now: f64) {
        Gaze::tick(self, now, &|_| 0);
    }
    fn take(&mut self) -> (Vec<LogNote>, Vec<Action>) {
        Gaze::take(self)
    }
    fn emits(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.checkpoints)
    }
    fn due(&self, now: f64) -> Option<f64> {
        Gaze::due(self, now)
    }
}

impl Run for Stages {
    fn step(&mut self, st: &[Value], now: f64) {
        let k0 = |_: SlotKey| 0;
        match st[1].as_str().unwrap() {
            "sense" => {
                let raw = st
                    .get(5)
                    .filter(|r| !r.is_null())
                    .map(|r| frontier_features::rows::to_record(r).unwrap())
                    .unwrap_or(frontier_instance::Record::st([]));
                self.on_sense(
                    key(st[2].as_str().unwrap()),
                    &flat(&st[3]),
                    &flat(&st[4]),
                    &raw,
                    now,
                    &k0,
                )
            }
            "wiped" => self.on_squad_wiped(key(st[2].as_str().unwrap()), now, &k0),
            "unit_kill" => self.on_unit_kill(now),
            "incident" => self.on_incident(&incident(&st[2]), now, &k0),
            _ => {}
        }
    }
    fn tick(&mut self, now: f64) {
        Stages::tick(self, now, &|_| 0);
    }
    fn take(&mut self) -> (Vec<LogNote>, Vec<Action>) {
        Stages::take(self)
    }
    fn emits(&mut self) -> Vec<(String, String)> {
        Vec::new()
    }
    fn due(&self, now: f64) -> Option<f64> {
        Stages::due(self, now)
    }
}

impl Run for Atheon {
    fn step(&mut self, st: &[Value], now: f64) {
        match st[1].as_str().unwrap() {
            "sense" => {
                let raw = st
                    .get(5)
                    .filter(|r| !r.is_null())
                    .map(|r| frontier_features::rows::to_record(r).unwrap())
                    .unwrap_or(frontier_instance::Record::st([]));
                let lost = frontier_features::encounter::cells_lost(&raw);
                self.on_sense(key(st[2].as_str().unwrap()), &flat(&st[4]), lost, now)
            }
            "wiped" => self.on_squad_wiped(key(st[2].as_str().unwrap()), now),
            "poll" => {
                let held: BTreeMap<SlotKey, Flat> = st[2]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (key(k), flat(v)))
                    .collect();
                self.poll(&held, now)
            }
            _ => {}
        }
    }
    fn tick(&mut self, now: f64) {
        Atheon::tick(self, now, &|_| 0);
    }
    fn take(&mut self) -> (Vec<LogNote>, Vec<Action>) {
        Atheon::take(self)
    }
    fn emits(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.checkpoints)
    }
    fn due(&self, now: f64) -> Option<f64> {
        Atheon::due(self, now)
    }
}

fn what(n: &LogNote) -> String {
    n.fields
        .iter()
        .find_map(|(k, v)| match (k, v) {
            (&"what", LogValue::S(s)) => Some(s.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

fn incident(v: &Value) -> IncDetail {
    IncDetail {
        ints: v
            .get("ints")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default(),
        names: v
            .get("names")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        slots: v
            .get("slots")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|x| key(x.as_str().unwrap())).collect())
            .unwrap_or_default(),
        data_hex: v
            .get("data_hex")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
}

fn replay(name: &str, enc: &mut dyn Run, steps: &[Value]) -> Vec<Value> {
    let _ = name;
    let mut trace = Vec::new();
    for st in steps {
        let st = st.as_array().unwrap();
        let t = st[0].as_f64().unwrap();
        enc.step(st, t);
        enc.tick(t);
        let (logs, acts) = enc.take();
        for l in logs {
            trace.push(json!([t, "log", what(&l)]));
        }
        for a in acts {
            let beat = a.beat.map(Value::Object).unwrap_or(Value::Null);
            let rows = if a.rows.is_empty() && a.name == "gaze:wipe" {
                Value::Null
            } else {
                Value::Array(a.rows)
            };
            trace.push(json!([t, "act", a.name, rows, a.transfer, beat]));
        }
        for (e, c) in enc.emits() {
            trace.push(json!([t, "emit", "vault_checkpoint", e, c]));
        }
        trace.push(json!([
            t,
            "due",
            enc.due(t).map(|d| (d * 1000.0).round() / 1000.0)
        ]));
    }
    trace
}

fn make(
    typ: &str,
    spec: &Map<String, Value>,
    bubble: u8,
    cfg: &Map<String, Value>,
    start_phase: Option<&str>,
    recent: Option<&Value>,
) -> Box<dyn Run> {
    match typ {
        "gaze" => Box::new(Gaze::new(spec.clone(), bubble, None)),
        "labyrinth" => Box::new(Gaze::new(spec.clone(), bubble, Some(cfg))),
        "atheon" => Box::new(Atheon::new(spec.clone(), bubble, cfg)),
        "stages" => Box::new(Stages::new(spec.clone(), bubble, 0.0, None)),
        "well" => {
            let recent: Vec<(f64, IncDetail)> =
                recent.map(|r| vec![(0.0, incident(r))]).unwrap_or_default();
            Box::new(Stages::new(
                spec.clone(),
                bubble,
                0.0,
                Some((start_phase.map(str::to_string), &recent)),
            ))
        }
        other => panic!("type {other}"),
    }
}

#[test]
fn vault_encounters_equal_the_python() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut per: BTreeMap<String, usize> = BTreeMap::new();
    for s in doc.as_array().unwrap() {
        let name = s["name"].as_str().unwrap();
        let typ = s["type"].as_str().unwrap();
        let spec = s["spec"].as_object().unwrap();
        let cfg = s["cfg"].as_object().cloned().unwrap_or_default();
        let recent = s.get("recent").filter(|r| !r.is_null());
        let mut enc = make(
            typ,
            spec,
            s["bubble"].as_u64().unwrap() as u8,
            &cfg,
            s["start_phase"].as_str(),
            recent,
        );
        let got = replay(name, enc.as_mut(), s["steps"].as_array().unwrap());
        let want = s["trace"].as_array().unwrap();
        for (i, (g, w)) in got.iter().zip(want).enumerate() {
            assert_close(
                &sorted_rows(g.clone()),
                &sorted_rows(w.clone()),
                format!("{name} entry {i}"),
            );
        }
        assert_eq!(got.len(), want.len(), "{name}");
        *per.entry(typ.to_string()).or_default() += got.len();
    }
    let _ = incident;
    eprintln!("compared entries per type: {per:?}");
}
