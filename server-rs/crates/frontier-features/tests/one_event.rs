//! Z1 (research/playtest/pt_20261028/NOTES_INFIL_STG.md): one event at a time per console / instance between the defend machine
//! (the Hellmouth DEFEND THE TRANSMISSION) and INFILTRATE THE COMPOUND, both in Patrol the Moon bubble 2. Staging 2026-10-28: the
//! Hellmouth DEFEND announced 59 s into a running INFILTRATE (DefendFeature's `hold` counted only its own events).
//!
//! - `runner_traces_equal_the_python`: fixtures/one_event_reference.json (fixtures/dump_one_event_reference.py: the Python's two
//!   Runners on one owner, the defend's `run.hold` of cosmo_defend_x360._tick_one, the infiltrate's own EngineEnv.busy) replayed with
//!   the Rust Runners under the same rule; every env call of both, in order.
//! - `one_event_on_an_instance`: the two features on one Instance (the real wiring: infiltrate::INFIL_PHASE -> DefendFeature's hold,
//!   infiltrate::DEFEND_PHASE -> InfilFeature's busy): the defend waits while the infiltrate runs, then runs; the infiltrate waits
//!   ("held") while a defend runs, then runs.
//! - `infiltrate_notices_reach_their_players`: every INFILTRATE notice the instance publishes (the notice hub's input, frontier-server
//!   hooks.rs route_notices): its text, ttl, countdown and account against the Python's TEXTS / NOTICE_S.

use std::collections::BTreeMap;

use frontier_features::defend;
use frontier_features::infiltrate::{self, InfilEnv};
use serde_json::{json, Map, Value};

// ---- the runners against the Python ----

struct DefFake<'a> {
    sim: &'a Sim,
    calls: Vec<Value>,
}

struct InfFake<'a> {
    sim: &'a Sim,
    busy: Option<String>,
    calls: Vec<Value>,
}

struct Sim {
    here: bool,
    alive: BTreeMap<String, i64>,
}

impl defend::Env for DefFake<'_> {
    fn present(&mut self) -> Vec<i64> {
        if self.sim.here {
            vec![101, 202]
        } else {
            vec![]
        }
    }
    fn settled(&mut self) -> bool {
        true
    }
    fn place(&mut self, specs: &[Value]) -> Vec<Value> {
        self.calls.push(json!(["place", specs]));
        specs
            .iter()
            .map(|s| json!({"squad": s["squad"], "cells": s["cells"], "objective": s.get("objective"), "task": s.get("task"), "generation": 1}))
            .collect()
    }
    fn alive(&mut self, squad: &str) -> Option<i64> {
        self.sim.alive.get(squad).copied()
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
}

impl InfilEnv for InfFake<'_> {
    fn present(&mut self) -> Vec<i64> {
        if self.sim.here {
            vec![101, 202]
        } else {
            vec![]
        }
    }
    fn players(&mut self) -> Vec<String> {
        if self.sim.here {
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
        Vec::new()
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
        self.sim.alive.get(squad).copied()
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

/// numbers compared as numbers (the Python's 2 vs 2.0)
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

fn over(base: &Value, ov: &Value) -> Value {
    let mut m = base.as_object().cloned().unwrap_or_default();
    for (k, v) in ov.as_object().into_iter().flatten() {
        m.insert(k.clone(), v.clone());
    }
    Value::Object(m)
}

const DSLOT: &str = "xdr_defend:moon:hellmouth_defend";

#[test]
fn runner_traces_equal_the_python() {
    let refs: Value =
        serde_json::from_str(include_str!("fixtures/one_event_reference.json")).unwrap();
    let mut total = 0;
    for (name, sc) in refs["scenarios"].as_object().unwrap() {
        let dc = defend::config(&over(&refs["hellmouth"], &sc["defend"])).expect("defend");
        let ic = infiltrate::config(&over(&refs["infil"], &sc["infil"]), Some(&refs["data"]))
            .expect("infil");
        let dname = dc["name"].as_str().unwrap().to_string();
        let mut dr = defend::Runner::new(dc);
        let mut ir = infiltrate::Runner::new(ic);
        let mut sim = Sim {
            here: true,
            alive: BTreeMap::new(),
        };
        let mut pend: Vec<Value> = sc["changes"].as_array().unwrap().clone();
        let secs = sc["seconds"].as_i64().unwrap();
        let mut trace: Vec<Value> = Vec::new();
        let rows = |k: i64, who: &str, phase: &str, calls: &[Value]| -> Vec<Value> {
            calls
                .iter()
                .map(|c| {
                    let mut row = vec![json!(k), json!(who), json!(phase)];
                    row.extend(c.as_array().unwrap().iter().cloned());
                    Value::Array(row)
                })
                .collect()
        };
        for k in 0..=secs {
            let now = 5000.0 + k as f64;
            let mut reads = Vec::new();
            while pend.first().is_some_and(|c| c["t"].as_i64().unwrap() <= k) {
                let ch = pend.remove(0);
                for (sq, n) in ch
                    .get("alive")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                {
                    sim.alive.insert(sq.clone(), n.as_i64().unwrap());
                }
                if let Some(h) = ch.get("here") {
                    sim.here = h.as_bool().unwrap();
                }
                if let Some(rd) = ch.get("read") {
                    reads.push(rd.clone());
                }
            }
            // InfilFeature's busy(): the defend's DEFEND_PHASE fact (up = warn / run, same bubble and scenario)
            let defend_up = matches!(dr.phase, defend::Phase::Warn | defend::Phase::Run);
            let mut ienv = InfFake {
                sim: &sim,
                busy: defend_up.then(|| format!("{DSLOT} ({dname})")),
                calls: Vec::new(),
            };
            for rd in reads {
                let n0 = ienv.calls.len();
                let a = rd[1].as_array().unwrap();
                let pos = [
                    a[0].as_f64().unwrap(),
                    a[1].as_f64().unwrap(),
                    a[2].as_f64().unwrap(),
                ];
                ir.on_read(rd[0].as_str().unwrap(), now, Some(pos), &mut ienv);
                trace.extend(rows(k, "infil", ir.phase.name(), &ienv.calls[n0..]));
            }
            let n0 = ienv.calls.len();
            ir.tick(now, &mut ienv);
            trace.extend(rows(k, "infil", ir.phase.name(), &ienv.calls[n0..]));
            if k % 2 == 0 {
                // DefendFeature's hold: INFIL_PHASE's fact (the infiltrate in run) or another defend event up
                dr.hold = ir.phase == infiltrate::Phase::Run;
                let mut denv = DefFake {
                    sim: &sim,
                    calls: Vec::new(),
                };
                dr.tick(now, &mut denv);
                trace.extend(rows(k, "defend", dr.phase.name(), &denv.calls));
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
    eprintln!("one event: {total} env calls equal");
    assert_eq!(total, 596);
}

// ---- the features on an instance ----

mod common;
use common::*;
use frontier_instance::*;

fn layer(root: &str, file: &str, key: &str) -> Option<Value> {
    let text = std::fs::read_to_string(format!("{root}/layers/{file}")).ok()?;
    let line = text.lines().find(|l| l.starts_with(key))?;
    serde_json::from_str(line.split_once('=')?.1).ok()
}

/// prod's moon_events (both events, the shared overrides `dov`) and moon_infiltrate (compound, overrides `iov`) on moon_patrols_1
fn moon_scene(dov: Value, iov: Value) -> Option<(Scene, Value)> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../server");
    let data = std::fs::read_to_string(format!("{root}/moon_infiltrate/compound.json")).ok()?;
    let mut ev = layer(root, "moon_events.txt", "bap-gateway.xdr_moon_events=")?;
    for (k, v) in dov.as_object().unwrap() {
        ev[k] = v.clone();
    }
    let mut inf = layer(
        root,
        "moon_infiltrate.txt",
        "bap-gateway.xdr_moon_infiltrate=",
    )?;
    inf["events"]["compound"]["data"] = json!("compound.json");
    for (k, v) in iov.as_object().unwrap() {
        inf["events"]["compound"][k] = v.clone();
    }
    let doc: Value = serde_json::from_str(&data).unwrap();
    let mut slots = Vec::new();
    for s in doc["squads"].as_array().unwrap() {
        let k = key(s["squad"].as_str().unwrap());
        slots.push(json!({"slot": k.index, "bundle": format!("{:08X}", k.bundle), "type": 1, "index": k.index, "bubble": 2,
                          "auth": "8080071E", "sense": "80800357"}));
    }
    let settings = json!({"ah_player_sensor": false, "ah_sandbox_file": "sb.json", "xdr_moon_infiltrate": inf,
                          "xdr_moon_events": ev});
    let mut setup = Setup::new("moon_patrols_1", settings.clone(), dump(json!(slots)));
    setup.cfg.spawn_delay_ms = Some(500);
    let dir = std::env::temp_dir().join(format!("z1oneev{}", std::process::id()));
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
    Some((setup.build(), doc))
}

/// (time ms, phase, fields) of one log note's phase lines
fn phases(s: &Scene, note: &str) -> Vec<(Millis, String, Map<String, Value>)> {
    s.out
        .iter()
        .filter_map(|(t, o)| match o {
            Output::Log(n) if n.note == note => {
                let p = match n.get("phase") {
                    Some(LogValue::S(p)) => p.clone(),
                    _ => return None,
                };
                let f = match n.get("fields") {
                    Some(LogValue::S(f)) => serde_json::from_str(f).unwrap_or_default(),
                    _ => Map::new(),
                };
                Some((*t, p, f))
            }
            _ => None,
        })
        .collect()
}

fn first(v: &[(Millis, String, Map<String, Value>)], phase: &str) -> Option<Millis> {
    v.iter().find(|x| x.1 == phase).map(|x| x.0)
}

/// time passes with both consoles talking (a silent member leaves the instance)
fn run(s: &mut Scene, ms: Millis) {
    let end = s.now + ms;
    while s.now < end {
        s.sense(1, vec![]);
        s.sense(2, vec![]);
        let step = end.saturating_sub(s.now).min(5_000);
        s.advance(step);
    }
}

fn hold_marker(s: &mut Scene, account: &str, secs: u32) {
    for _ in 0..secs {
        s.command("where", &[account, "-167.0", "-136.5", "13.5"]);
        run(s, 1_000);
    }
}

#[test]
fn one_event_on_an_instance() {
    // A: the infiltrate comes up first (30 s), the defend comes due (60 s) while it runs -> the defend waits; the hold completes
    // the infiltrate -> the defend's warning follows within its tick
    let Some((mut s, _)) = moon_scene(
        json!({"first_after_s": 60}),
        json!({"first_after_s": 30, "approach_m": 0, "pause_population": false}),
    ) else {
        eprintln!("skipped: no XeniaDestiny/server beside server-rs");
        return;
    };
    s.join(1);
    s.enter(1, 2);
    s.advance(150_000);
    let inf = phases(&s, "moon_infiltrate");
    let def = phases(&s, "cosmo_defend");
    let t_start = first(&inf, "start").expect("the infiltrate started");
    assert!(
        first(&def, "warn").is_none(),
        "the defend waits while the infiltrate runs: {def:?}"
    );
    hold_marker(&mut s, "21", 12);
    let inf = phases(&s, "moon_infiltrate");
    let t_end = first(&inf, "end").expect("the infiltrate ended");
    assert_eq!(
        inf.iter().find(|x| x.1 == "end").unwrap().2["result"],
        "complete"
    );
    s.advance(5_000);
    let def = phases(&s, "cosmo_defend");
    let t_warn = first(&def, "warn").expect("the defend announced after the infiltrate");
    assert!(
        t_start < t_end && t_end <= t_warn && t_warn - t_end <= 2_000,
        "start {t_start} end {t_end} warn {t_warn}"
    );

    // B: the defend comes up first (20 s), the infiltrate comes due (40 s) -> held (one line, the defend's name); the defend fails out
    // of time (60 s) -> the infiltrate starts at its next tick
    let (mut s, _) = moon_scene(
        json!({"first_after_s": 20, "timeout_s": 60}),
        json!({"first_after_s": 40, "approach_m": 0, "pause_population": false}),
    )
    .unwrap();
    s.join(1);
    s.enter(1, 2);
    s.advance(200_000);
    let inf = phases(&s, "moon_infiltrate");
    let def = phases(&s, "cosmo_defend");
    let t_warn = first(&def, "warn").expect("the defend announced");
    let held: Vec<_> = inf.iter().filter(|x| x.1 == "held").collect();
    assert_eq!(held.len(), 1, "one held line: {inf:?}");
    assert_eq!(
        held[0].2["why"],
        "xdr_defend:moon:hellmouth_defend (DEFEND THE TRANSMISSION)"
    );
    assert_eq!(
        held[0].2["hint"],
        "another event runs in this bubble: this one waits (one event at a time)"
    );
    let t_dend = first(&def, "end").expect("the defend ended");
    let t_start = first(&inf, "start").expect("the infiltrate ran after");
    assert!(
        t_warn < held[0].0 && held[0].0 < t_dend && t_dend <= t_start && t_start - t_dend <= 1_500,
        "warn {t_warn} held {} defend end {t_dend} infil start {t_start}",
        held[0].0
    );
    assert_eq!(
        def.iter().filter(|x| x.1 == "warn").count(),
        1,
        "no second defend while the infiltrate runs"
    );
}

// ---- the infiltrate's notices ----

fn notices(s: &Scene, mark: usize) -> Vec<(Millis, Notice)> {
    s.out[mark..]
        .iter()
        .filter_map(|(t, o)| match o {
            Output::Event(e) => e.as_notice().map(|n| (*t, n.clone())),
            _ => None,
        })
        .filter(|(_, n)| n.nid == "moon_infiltrate")
        .collect()
}

/// (account, title, sub, ttl_s, countdown_s) of the notices since `mark`
fn said(s: &Scene, mark: usize) -> Vec<(i64, String, String, f64, Option<f64>)> {
    notices(s, mark)
        .into_iter()
        .map(|(_, n)| {
            assert_eq!(n.cls.as_deref(), Some("world"));
            assert!(!n.cancel);
            (n.account_id, n.title, n.sub, n.ttl_s, n.countdown_s)
        })
        .collect()
}

#[test]
fn infiltrate_notices_reach_their_players() {
    // moon_infiltrate_x360 TEXTS / NOTICE_S: start 8 s to everyone in the bubble, HOLD THE POSITION (hold_s + 0.5, countdown hold_s)
    // and POSITION LOST (3 s) to the holder only, the reminder (4 s) and the end (6 s) to everyone
    let Some((mut s, _)) = moon_scene(
        json!({"first_after_s": 9000}),
        json!({"first_after_s": 30, "approach_m": 0, "pause_population": false, "timeout_s": 100,
               "remind_s": [60]}),
    ) else {
        eprintln!("skipped: no XeniaDestiny/server beside server-rs");
        return;
    };
    let name = "INFILTRATE THE COMPOUND".to_string();
    s.join(1);
    s.join(2);
    s.enter(1, 2);
    s.enter(2, 2);
    let m = s.mark();
    run(&mut s, 60_000);
    let t_start = first(&phases(&s, "moon_infiltrate"), "start").expect("started");
    assert_eq!(
        said(&s, m),
        vec![
            (
                21,
                name.clone(),
                "Fallen hold the compound. Reach the marker.".into(),
                8.0,
                None
            ),
            (
                22,
                name.clone(),
                "Fallen hold the compound. Reach the marker.".into(),
                8.0,
                None
            ),
        ]
    );
    // the holder (account 22) steps on, off (POSITION LOST), on again
    let m = s.mark();
    hold_marker(&mut s, "22", 3);
    s.command("where", &["22", "-160.0", "-136.0", "13.0"]);
    run(&mut s, 1_000);
    s.command("where", &["22", "-167.0", "-136.5", "13.5"]);
    run(&mut s, 500);
    let hold = (
        22,
        "HOLD THE POSITION".to_string(),
        "Stay on the marker".to_string(),
        10.5,
        Some(10.0),
    );
    assert_eq!(
        said(&s, m),
        vec![
            hold.clone(),
            (
                22,
                "POSITION LOST".into(),
                "Get back to the marker".into(),
                3.0,
                None
            ),
            hold.clone(),
        ]
    );
    // the reads stop: the hold goes stale after stale_s (POSITION LOST to the holder); the reminder at 60 s left (timeout 100 s),
    // then out of time
    let m = s.mark();
    let left = t_start + 101_000 - s.now;
    run(&mut s, left);
    let got = said(&s, m);
    assert_eq!(
        got,
        vec![
            (
                22,
                "POSITION LOST".into(),
                "Get back to the marker".into(),
                3.0,
                None
            ),
            (21, name.clone(), "60 s left".into(), 4.0, None),
            (22, name.clone(), "60 s left".into(), 4.0, None),
            (21, name.clone(), "Failed. Out of time.".into(), 6.0, None),
            (22, name.clone(), "Failed. Out of time.".into(), 6.0, None),
        ]
    );
    // a completed run: COMPOUND INFILTRATED to both (the next one after the cooldown)
    let mut s2 = moon_scene(
        json!({"first_after_s": 9000}),
        json!({"first_after_s": 30, "approach_m": 0, "pause_population": false}),
    )
    .unwrap()
    .0;
    s2.join(1);
    s2.join(2);
    s2.enter(1, 2);
    s2.enter(2, 2);
    run(&mut s2, 60_000);
    let m = s2.mark();
    hold_marker(&mut s2, "21", 12);
    let got = said(&s2, m);
    assert_eq!(
        got.first(),
        Some(&(
            21,
            "HOLD THE POSITION".to_string(),
            "Stay on the marker".to_string(),
            10.5,
            Some(10.0)
        ))
    );
    assert_eq!(
        &got[1..],
        &[
            (
                21,
                "COMPOUND INFILTRATED".to_string(),
                "The position is held.".to_string(),
                6.0,
                None
            ),
            (
                22,
                "COMPOUND INFILTRATED".to_string(),
                "The position is held.".to_string(),
                6.0,
                None
            ),
        ]
    );
    // the overlay waypoint (frontier-server waypoints.rs): put with the spec's id and taken at the end with the same owner, so the
    // take removes INFILTRATE's marker and leaves another event's alone (staging 10-28 logged owner "infil:", without the id)
    let wps: Vec<Value> = s2
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Custom { topic, data }) if topic == "notice_waypoint" => {
                frontier_features::cosmo::custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect();
    assert!(wps.len() > 2, "{wps:?}");
    for w in &wps {
        assert_eq!(w["owner"], "infil:infiltrate_the_compound", "{w}");
        assert_eq!(w["character_ids"], json!([101, 102]), "{w}");
    }
    assert_eq!(wps[0]["spec"]["id"], "infil:infiltrate_the_compound");
    assert_eq!(wps[0]["spec"]["label"], "INFILTRATE");
    assert_eq!(wps.last().unwrap()["spec"], Value::Null, "taken at the end");
}
