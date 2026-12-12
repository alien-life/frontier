//! Y11 (AUDIT_A1 G3 row "omnigul_thralls ... PORTED-UNTESTED vs Python"): SP6 omnigul_thralls on a Rust Instance against the Python's
//! own `link_tick` on destiny_re's real activity host (fixtures/thralls_reference.json, made by fixtures/dump_thralls_reference.py
//! over the layer's setting server/layers/omnigul_thralls.txt and the real bubble-0 / bubble-10 slot lists). Each step's rows - the
//! AI objective rows (task bytes, n) and the squad rows (generation, cells, objective reference, task), the clears' rows included - are
//! equal and in the same order, and each placed squad's own respawn is the Python's policy. The instance part runs on row 125 here
//! (the test harness's activity row; the layer names 346), and `part_for` is checked for 346 / another row separately.

mod common;
use common::*;
use frontier_features::thralls::part_for;
use frontier_features::SlotList;
use frontier_instance::*;
use serde_json::{json, Value};

const SQUAD_AUTH: u32 = 0x8080_071E;
const OBJ_AUTH: u32 = 0x8080_04FA;

fn reference() -> Value {
    serde_json::from_str(include_str!("fixtures/thralls_reference.json")).expect("fixture")
}

fn slot_text(k: &SlotKey) -> String {
    format!("{:08X}/{}/{}", k.bundle, k.kind, k.index)
}

fn ints(r: Option<&Record>) -> Option<Vec<i64>> {
    match r? {
        Record::List(l) => Some(
            l.iter()
                .flatten()
                .filter_map(|c| match c {
                    Record::Int(x) => Some(*x as i64),
                    _ => None,
                })
                .collect(),
        ),
        Record::Struct(m) => Some(
            m.values()
                .filter_map(|c| match c {
                    Record::Int(x) => Some(*x as i64),
                    _ => None,
                })
                .collect(),
        ),
        _ => None,
    }
}

/// The squad / objective rows member 1 got since `mark`, in the fixture's shape.
fn rows(s: &Scene, mark: usize) -> Vec<Value> {
    s.feature_rows(1, mark)
        .into_iter()
        .flat_map(|(_, r)| r)
        .filter_map(|r| {
            let v = val(&r);
            match r.auth {
                OBJ_AUTH => Some(json!({"kind": "objective", "slot": slot_text(&r.slot), "tasks": ints(v.get(0)),
                                        "n": v.int_at(&[0x18])})),
                SQUAD_AUTH => {
                    let obj = match (v.int_at(&[0, 0]), v.int_at(&[0, 4]), v.int_at(&[0, 6])) {
                        (Some(b), Some(t), Some(i)) => json!(format!("{b:08X}/{t}/{i}")),
                        _ => Value::Null,
                    };
                    Some(json!({"kind": "squad", "slot": slot_text(&r.slot), "generation": v.int_at(&[0x44]),
                                "cells": ints(v.get(0x2C).and_then(|w| w.get(4))), "objective": obj, "task": v.int_at(&[0x58])}))
                }
                _ => None,
            }
        })
        .collect()
}

fn settings(py: &Value, script: Value) -> Value {
    let mut raw = py["setting"].clone();
    raw["instance"]["rows"] = json!([125]);
    json!({"ah_player_sensor": false, "xdr_omnigul_thralls": raw, "ah_script": script})
}

fn arena_script() -> Value {
    json!([{"name": "crota_s1_done", "on": {"event": "beat", "name": "arena"}, "rows": []}])
}

fn scene(py: &Value, part: &str, scenario: &str, bubble: u8, members: u64) -> Scene {
    let slots = SlotList::from_dump(&json!({"slots": py["slots"][part]})).expect("slots");
    let mut setup = Setup::new(scenario, settings(py, arena_script()), slots);
    setup.cfg.spawn_delay_ms = Some(500);
    setup.start_bubble = bubble as i32;
    let mut s = setup.build();
    for n in 1..=members {
        s.join(n);
        s.enter(n, bubble);
    }
    s
}

/// Compares one step's rows with the Python's.
fn check(py_step: &Value, got: Vec<Value>, part: &str) {
    check_all(&[py_step], got, part);
}

/// Compares the rows of consecutive Python steps (a clear's rows go out as beats on the next wake, so a clear and the tick after it
/// are one window here) with the rows sent in one window.
fn check_all(py_steps: &[&Value], got: Vec<Value>, part: &str) {
    let want: Vec<Value> = py_steps
        .iter()
        .flat_map(|st| st["rows"].as_array().cloned().unwrap_or_default())
        .collect();
    let names: Vec<String> = py_steps
        .iter()
        .map(|st| format!("{} ({})", st["step"], st["note"]))
        .collect();
    assert_eq!(
        Value::Array(got),
        Value::Array(want),
        "{part}: steps {names:?}"
    );
}

/// A wipe of `squad` (the clients' Sense: units then none) -> the own respawn's seconds (None: not respawned).
fn wipe(s: &mut Scene, squad: &str, generation: i64) -> Option<i64> {
    let k = key(squad);
    let before = s.logs("sandbox_respawn").len();
    s.sense(1, vec![(k, squad_sense(generation, 3))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(k, squad_sense(generation, 0))]);
    let r = s.logs("sandbox_respawn");
    match r.get(before).and_then(|n| n.get("seconds_ms")) {
        Some(LogValue::I(ms)) => Some(*ms / 1000),
        None => None,
        other => panic!("{other:?}"),
    }
}

fn respawn_s(py_step: &Value, squad: &str) -> Option<i64> {
    py_step["respawn"][squad]["seconds"]
        .as_f64()
        .map(|x| x as i64)
}

#[test]
fn patrol_part_equals_the_python() {
    let py = reference();
    let p = &py["parts"]["patrol"];
    let mut s = scene(&py, "patrol", "cosmo_patrols_1", 0, 2);
    // still loading / not settled yet
    let m = s.mark();
    s.advance(1_000);
    check(&p[0], rows(&s, m), "patrol");
    // settled in Skywatch (spawned 10 s + settle_s 12)
    let m = s.mark();
    s.advance(30_000);
    check(&p[1], rows(&s, m), "patrol");
    // the order stands
    let m = s.mark();
    s.advance(5_000);
    check(&p[2], rows(&s, m), "patrol");
    // the bubble cleared: the clear rows (a new generation, counts 0), then placed again
    let m = s.mark();
    s.command("clear_bubble", &["0", "test clear"]);
    s.advance(2_000);
    check_all(&[&p[3], &p[4]], rows(&s, m), "patrol");
    // its own respawn (20 s after a wipe), not the bubble's
    let g = p[4]["placed"][0]["generation"].as_i64().unwrap();
    assert_eq!(
        wipe(&mut s, "D2C22DCF/1/191", g),
        respawn_s(&p[4], "D2C22DCF/1/191")
    );
}

#[test]
fn instance_part_equals_the_python() {
    let py = reference();
    let p = &py["parts"]["instance"];
    let mut s = scene(&py, "instance", "cosmo_portal_2@cosmo", 10, 2);
    let m = s.mark();
    s.advance(30_000);
    check(&p[0], rows(&s, m), "instance");
    // a third member joins: the counts were chosen for this placement, nothing re-placed
    let m = s.mark();
    s.join(3);
    s.enter(3, 10);
    s.advance(20_000);
    let got = rows(&s, m);
    check(&p[1], got.clone(), "instance");
    check(&p[2], got, "instance");
    // the bubble cleared: placed again for three
    let m = s.mark();
    s.command("clear_bubble", &["10", "test clear"]);
    s.advance(2_000);
    check_all(&[&p[3], &p[4]], rows(&s, m), "instance");
    // the arena (crota_s1_done): over; a clear after it places nothing again
    let m = s.mark();
    s.command("script_event", &["beat", "arena"]);
    s.advance(2_000);
    assert!(
        s.fired().iter().any(|b| b.ends_with("crota_s1_done")),
        "{:?}",
        s.fired()
    );
    check(&p[5], rows(&s, m), "instance");
    let m = s.mark();
    s.command("clear_bubble", &["10", "test clear"]);
    s.advance(20_000);
    check_all(&[&p[6], &p[7]], rows(&s, m), "instance");
    // after the end: the host's own policy (none here), as the Python's _respawn_policy (None)
    assert!(py["instance_respawn_after_end"]["74D68DD5/1/36"].is_null());
    let gen = p[6]["rows"][0]["generation"].as_i64().unwrap();
    assert_eq!(wipe(&mut s, "74D68DD5/1/36", gen), None);
}

#[test]
fn instance_part_ends_at_the_end_clear_like_the_python() {
    let py = reference();
    let p = &py["parts"]["endclear"];
    let mut s = scene(&py, "instance", "cosmo_portal_2@cosmo", 10, 1);
    let m = s.mark();
    s.advance(30_000);
    check(&p[0], rows(&s, m), "endclear");
    let m = s.mark();
    s.command("clear_bubble", &["10", "end_clear crota"]);
    s.advance(20_000);
    check_all(&[&p[1], &p[2]], rows(&s, m), "endclear");
}

#[test]
fn instance_respawn_before_the_end_equals_the_python() {
    let py = reference();
    let p = &py["parts"]["instance"];
    let mut s = scene(&py, "instance", "cosmo_portal_2@cosmo", 10, 2);
    s.advance(30_000);
    assert_eq!(
        wipe(&mut s, "74D68DD5/1/36", 1),
        respawn_s(&p[0], "74D68DD5/1/36")
    );
}

#[test]
fn the_layer_parts_select_by_scenario_and_row() {
    let py = reference();
    let st = json!({"xdr_omnigul_thralls": py["setting"]});
    let st = st.as_object().unwrap();
    assert_eq!(
        part_for(st, "cosmo_portal_2@cosmo", 346).map(|p| p.name),
        Some("instance")
    );
    assert!(part_for(st, "cosmo_portal_2@cosmo", 999).is_none());
    assert_eq!(
        part_for(st, "cosmo_patrols_1", 40).map(|p| p.name),
        Some("patrol")
    );
    let mut off = py["setting"].clone();
    off["enabled"] = json!(false);
    assert!(part_for(
        json!({"xdr_omnigul_thralls": off}).as_object().unwrap(),
        "cosmo_patrols_1",
        40
    )
    .is_none());
}
