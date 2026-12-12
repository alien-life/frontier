//! X3-16: moon_infiltrate_x360's Runner against the Python's: fixtures/infiltrate_reference.json (fixtures/dump_infiltrate_reference.py,
//! prod's layer over compound.json) replayed on the same fake clock (1 s ticks) with the same scripted env and the same `where`
//! reads; every env call (polls, pause, objectives, placements, retasks with the dwell draws of random.Random(22), notices,
//! waypoints, rewards, public_event, take-back, restore, logs) equal and in order.

use frontier_features::infiltrate::{config, InfilEnv, Runner};
use serde_json::{json, Value};
use std::collections::BTreeMap;

struct Fake {
    here: bool,
    busy: Option<String>,
    alive: BTreeMap<String, i64>,
    calls: Vec<Value>,
}

impl InfilEnv for Fake {
    fn present(&mut self) -> Vec<i64> {
        if self.here {
            vec![101, 202]
        } else {
            vec![]
        }
    }
    fn players(&mut self) -> Vec<String> {
        if self.here {
            vec!["P1".into(), "P2".into()]
        } else {
            vec![]
        }
    }
    fn player_cid(&mut self, p: &str) -> Option<i64> {
        match p {
            "P1" => Some(101),
            "P2" => Some(202),
            _ => None,
        }
    }
    fn settled(&mut self) -> bool {
        true
    }
    fn busy(&mut self) -> Option<String> {
        self.busy.clone()
    }
    fn poll(&mut self, players: &[String], period_s: f64) {
        let mut p = players.to_vec();
        p.sort();
        self.calls.push(json!(["poll", p, period_s]));
    }
    fn pause(&mut self) -> Vec<String> {
        self.calls.push(json!(["pause"]));
        vec!["BB01BFEA/1/99".into()]
    }
    fn objectives(&mut self) {
        self.calls.push(json!(["objectives"]));
    }
    fn place(&mut self, specs: &[Value]) -> Vec<Value> {
        self.calls.push(json!(["place", specs]));
        specs
            .iter()
            .map(|s| json!({"squad": s["squad"], "cells": s["cells"], "objective": s["objective"], "task": s["task"]}))
            .collect()
    }
    fn retask(&mut self, squad: &str, wp: &Value) {
        self.calls.push(json!([
            "retask",
            squad,
            wp["objective"],
            wp["task"],
            wp.get("c")
        ]));
    }
    fn alive(&mut self, squad: &str) -> Option<i64> {
        self.alive.get(squad).copied()
    }
    fn clear(&mut self, squads: &[String]) {
        self.calls.push(json!(["clear", squads]));
    }
    fn restore(&mut self, saved: &[String]) -> String {
        let mut s = saved.to_vec();
        s.sort();
        self.calls.push(json!(["restore", s]));
        "placed".into()
    }
    fn notice(
        &mut self,
        title: &str,
        sub: &str,
        ttl_s: f64,
        countdown_s: Option<f64>,
        players: Option<&[String]>,
    ) {
        self.calls
            .push(json!(["notice", title, sub, ttl_s, countdown_s, players]));
    }
    fn waypoint(&mut self, spec: &Value) {
        self.calls.push(json!(["waypoint", spec]));
    }
    fn reward(&mut self, character: i64, groups: &Value, n: i64, tag: &str) -> Value {
        self.calls
            .push(json!(["reward", character, groups, n, tag]));
        groups[0].clone()
    }
    fn emit(&mut self, name: &str, fields: Value) {
        self.calls.push(json!(["emit", name, fields]));
    }
    fn log(&mut self, fields: Value) {
        self.calls.push(json!(["log", fields]));
    }
}

fn pos(v: &Value) -> Option<[f64; 3]> {
    let a = v.as_array()?;
    Some([a[0].as_f64()?, a[1].as_f64()?, a[2].as_f64()?])
}

/// numbers compared as numbers (the Python's 2 vs 2.0 in a list of floats)
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn runner_traces_equal_the_python() {
    let refs: Value =
        serde_json::from_str(include_str!("fixtures/infiltrate_reference.json")).unwrap();
    let data = &refs["data"];
    let mut total = 0;
    for (name, sc) in refs["scenarios"].as_object().unwrap() {
        let cfg = config(&sc["config"], Some(data)).expect("enabled");
        let mut r = Runner::new(cfg);
        let mut env = Fake {
            here: true,
            busy: None,
            alive: BTreeMap::new(),
            calls: Vec::new(),
        };
        let mut pend: Vec<Value> = sc["changes"].as_array().unwrap().clone();
        let secs = sc["seconds"].as_i64().unwrap();
        let mut trace = Vec::new();
        for k in 0..=secs {
            let now = 5000.0 + k as f64;
            let n0 = env.calls.len();
            while pend.first().is_some_and(|c| c["t"].as_i64().unwrap() <= k) {
                let ch = pend.remove(0);
                for (sq, n) in ch
                    .get("alive")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    env.alive.insert(sq.clone(), n.as_i64().unwrap());
                }
                if let Some(h) = ch.get("here") {
                    env.here = h.as_bool().unwrap();
                }
                if let Some(b) = ch.get("busy") {
                    env.busy = b.as_str().map(str::to_string);
                }
                if let Some(rd) = ch.get("read") {
                    r.on_read(rd[0].as_str().unwrap(), now, pos(&rd[1]), &mut env);
                }
            }
            let phase = r.tick(now, &mut env);
            for c in &env.calls[n0..] {
                let mut row = vec![json!(k), json!(phase.name())];
                row.extend(c.as_array().unwrap().iter().cloned());
                trace.push(Value::Array(row));
            }
        }
        let want = sc["trace"].as_array().unwrap();
        for (i, (a, b)) in trace.iter().zip(want.iter()).enumerate() {
            assert!(
                same(a, b),
                "{name}: call {i} differs\n  rust:   {a}\n  python: {b}"
            );
        }
        assert_eq!(trace.len(), want.len(), "{name}: call count");
        total += want.len();
    }
    eprintln!("infiltrate: {total} env calls equal");
    assert_eq!(total, 867);
}

mod common;
use common::*;
use frontier_features::cosmo::custom_fields;
use frontier_instance::*;

/// X3-16 on an Instance: prod's layer over compound.json; a member settles in bubble 2, its `where` read within approach_m starts
/// the event (the bubble paused, the compound's squads placed with their objective rows, "where_poll" asked of the hub), a squad
/// reported alive is retasked (a change-only row) after its first dwell, ten seconds of reads on the marker complete it (rewards +
/// the holder's, a public_event).
#[test]
fn infiltrate_on_an_instance() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../server");
    let (Ok(layer), Ok(data)) = (
        std::fs::read_to_string(format!("{root}/layers/moon_infiltrate.txt")),
        std::fs::read_to_string(format!("{root}/moon_infiltrate/compound.json")),
    ) else {
        eprintln!("skipped: no XeniaDestiny/server beside server-rs");
        return;
    };
    let line = layer
        .lines()
        .find(|l| l.starts_with("bap-gateway.xdr_moon_infiltrate="))
        .unwrap();
    let mut raw: Value = serde_json::from_str(line.split_once('=').unwrap().1).unwrap();
    raw["events"]["compound"]["data"] = json!("compound.json");
    let doc: Value = serde_json::from_str(&data).unwrap();
    let mut slots = Vec::new();
    for s in doc["squads"].as_array().unwrap() {
        let k = key(s["squad"].as_str().unwrap());
        slots.push(json!({"slot": k.index, "bundle": format!("{:08X}", k.bundle), "type": 1, "index": k.index, "bubble": 2,
                          "auth": "8080071E", "sense": "80800357"}));
    }
    for o in doc["objectives"].as_object().unwrap().keys() {
        let k = key(o);
        slots.push(json!({"slot": 900 + k.index, "bundle": format!("{:08X}", k.bundle), "type": 3, "index": k.index, "bubble": 2,
                          "auth": "808004FA", "sense": "80800387"}));
    }
    let settings = json!({"ah_player_sensor": false, "ah_sandbox_file": "sb.json", "xdr_moon_infiltrate": raw});
    let mut setup = Setup::new("moon_patrols_1", settings.clone(), dump(json!(slots)));
    setup.cfg.spawn_delay_ms = Some(500);
    let dir = std::env::temp_dir().join(format!("x3infil{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("compound.json"), &data).unwrap();
    setup
        .store
        .load_settings(settings.as_object().unwrap(), &|p| dir.join(p));
    setup
        .store
        .add_sandbox(
            "sb.json",
            json!({"scenarios": {"moon_patrols_1": {"bubbles": {"2": {"beats": []}}}}})
                .to_string()
                .as_bytes(),
            None,
        )
        .unwrap();
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 2);
    s.advance(14_000);
    let customs = |s: &Scene, topic: &str| -> Vec<Value> {
        s.out
            .iter()
            .filter_map(|(_, o)| match o {
                Output::Event(WorldEvent::Custom { topic: t, data }) if t == topic => {
                    custom_fields(data).cloned()
                }
                _ => None,
            })
            .collect()
    };
    assert!(
        !customs(&s, "where_poll").is_empty(),
        "the idle poll asked of the hub"
    );
    let mark = s.mark();
    s.command("where", &["21", "-120.0", "-120.0", "12.0"]);
    s.advance(1_500);
    let squad_rows: Vec<SensorRow> = s
        .feature_rows(1, mark)
        .into_iter()
        .flat_map(|r| r.1)
        .filter(|r| r.auth == 0x8080_071E)
        .collect();
    assert_eq!(
        squad_rows.len(),
        doc["squads"].as_array().unwrap().len(),
        "every compound squad placed"
    );
    let first = doc["squads"][0]["squad"].as_str().unwrap();
    s.sense(1, vec![(key(first), squad_sense(1, 3))]);
    let m2 = s.mark();
    s.advance(40_000);
    let retasks: Vec<SensorRow> = s
        .feature_rows(1, m2)
        .into_iter()
        .flat_map(|r| r.1)
        .filter(|r| r.slot == key(first) && !r.reset)
        .collect();
    assert!(
        !retasks.is_empty(),
        "the alive squad walked to its next waypoint (a change-only row)"
    );
    for t in 0..12 {
        s.command("where", &["21", "-167.0", "-136.5", "13.5"]);
        s.advance(1_000);
        let _ = t;
    }
    let pe = customs(&s, "public_event");
    assert_eq!(pe.len(), 1, "{pe:?}");
    assert_eq!(pe[0]["result"], "complete");
    assert_eq!(pe[0]["holder"], "21");
    assert_eq!(
        customs(&s, "defend_reward").len(),
        2,
        "the roll and the holder's"
    );
}
