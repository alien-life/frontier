//! X3-5: the defend event machine (cosmo_defend_x360.Runner) against the Python's own Runner: every scenario of
//! fixtures/defend_reference.json (made by fixtures/dump_defend_reference.py) replayed on the same fake clock with the same
//! scripted env; every env call (HUD rows, placements, clears, sequences, notices, waypoints, rewards, public_event, logs) equal
//! and in the same order.

use std::collections::BTreeMap;

use frontier_features::defend::{config, Env, Runner};
use serde_json::{json, Value};

struct Fake {
    here: bool,
    ok: bool,
    alive: BTreeMap<String, i64>,
    lost: BTreeMap<String, i64>,
    calls: Vec<Value>,
}

impl Env for Fake {
    fn present(&mut self) -> Vec<i64> {
        if self.here {
            vec![101, 202]
        } else {
            vec![]
        }
    }
    fn settled(&mut self) -> bool {
        self.ok
    }
    fn place(&mut self, specs: &[Value]) -> Vec<Value> {
        self.calls.push(json!(["place", specs]));
        specs
            .iter()
            .map(|s| json!({"squad": s["squad"], "cells": s["cells"], "objective": s.get("objective"), "task": s.get("task"), "generation": 1}))
            .collect()
    }
    fn alive(&mut self, squad: &str) -> Option<i64> {
        self.alive.get(squad).copied()
    }
    fn clear(&mut self, squads: &[String]) {
        self.calls.push(json!(["clear", squads]));
    }
    fn hud(&mut self, row: Value) {
        self.calls.push(json!(["hud", row]));
    }
    fn sequence(&mut self, slots: &[String]) {
        self.calls.push(json!(["seq", slots]));
    }
    fn form(&mut self, name: &str) {
        self.calls.push(json!(["form", name]));
    }
    fn reward(&mut self, character: i64, tables: &Value, n: i64, tag: &str) -> Value {
        self.calls
            .push(json!(["reward", character, tables, n, tag]));
        tables[0].clone()
    }
    fn emit(&mut self, name: &str, fields: Value) {
        self.calls.push(json!(["emit", name, fields]));
    }
    fn waypoint(&mut self, spec: &Value) {
        self.calls.push(json!(["waypoint", spec]));
    }
    fn notice(&mut self, title: &str, sub: &str, ttl_s: f64, countdown_s: Option<f64>) {
        self.calls
            .push(json!(["notice", title, sub, ttl_s, countdown_s]));
    }
    fn activity_time(&mut self) -> Option<i64> {
        Some(1234)
    }
    fn log(&mut self, fields: Value) {
        self.calls.push(json!(["log", fields]));
    }
    fn lost(&mut self, squad: &str) -> Option<i64> {
        self.lost.get(squad).copied()
    }
}

#[test]
fn runner_traces_equal_the_python() {
    let refs: Value = serde_json::from_slice(
        &std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/defend_reference.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let mut total = 0;
    for (name, sc) in refs.as_object().unwrap() {
        let cfg = config(&sc["config"]).expect("enabled");
        let mut r = Runner::new(cfg);
        let mut env = Fake {
            here: true,
            ok: true,
            alive: BTreeMap::new(),
            lost: BTreeMap::new(),
            calls: Vec::new(),
        };
        let mut pend: Vec<Value> = sc["changes"].as_array().unwrap().clone();
        let secs = sc["seconds"].as_i64().unwrap();
        let mut trace = Vec::new();
        for k in 0..=secs / 2 {
            let t = 2 * k;
            while pend.first().is_some_and(|c| c["t"].as_i64().unwrap() <= t) {
                let ch = pend.remove(0);
                for (sq, n) in ch
                    .get("alive")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    env.alive.insert(sq.clone(), n.as_i64().unwrap());
                }
                for (sq, n) in ch
                    .get("lost")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    env.lost.insert(sq.clone(), n.as_i64().unwrap());
                }
                if let Some(h) = ch.get("here") {
                    env.here = h.as_bool().unwrap();
                }
                if let Some(o) = ch.get("ok") {
                    env.ok = o.as_bool().unwrap();
                }
            }
            let n0 = env.calls.len();
            let phase = r.tick(10000.0 + t as f64, &mut env);
            for c in &env.calls[n0..] {
                let mut row = vec![json!(t), json!(phase.name())];
                row.extend(c.as_array().unwrap().iter().cloned());
                trace.push(Value::Array(row));
            }
        }
        let want = sc["trace"].as_array().unwrap();
        for (i, (a, b)) in trace.iter().zip(want.iter()).enumerate() {
            assert_eq!(a, b, "{name}: call {i} differs");
        }
        assert_eq!(trace.len(), want.len(), "{name}: call count");
        total += want.len();
    }
    eprintln!(
        "defend: {total} env calls equal over {} scenarios",
        refs.as_object().unwrap().len()
    );
}
