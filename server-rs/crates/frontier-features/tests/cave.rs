//! X3-8: THE LOOT CAVE on a real Instance (fr7_cave_x360 stream + CaveRunner): the stream's squads placed once a member is settled
//! in the cave bubble (counts, objective, own 5 s respawn), the event comes up, takes them back, holds the stream (no respawn,
//! no placement), places its waves, ends; the stream comes back after stream_resume_s.

mod common;
use common::*;
use frontier_features::cosmo::custom_fields;
use frontier_features::SlotList;
use frontier_instance::*;
use serde_json::{json, Value};

const S15: &str = "34E80EED/1/15";
const S17: &str = "34E80EED/1/17";

fn slots() -> SlotList {
    dump(json!([
        {"slot": 15, "bundle": "34E80EED", "type": 1, "index": 15, "bubble": 0, "auth": "8080071E", "sense": "80800357"},
        {"slot": 17, "bundle": "34E80EED", "type": 1, "index": 17, "bubble": 0, "auth": "8080071E", "sense": "80800357"},
        {"slot": 16, "bundle": "34E80EED", "type": 3, "index": 16, "bubble": 0, "auth": "808004FA", "sense": "80800387"}
    ]))
}

fn settings() -> Value {
    json!({"ah_player_sensor": false,
        "xdr_cosmo": {"features": ["cave"]},
        "xdr_cosmo_cave": {"scenario": "cosmo_patrols_1", "bubble": 0, "table": "cosmo_cave_hot"},
        "xdr_cosmo_cave_stream": {"enabled": true, "scenario": "cosmo_patrols_1", "bubble": 0, "settle_s": 4,
            "squads": {S15: [2, 2, 1], S17: {"cells": [1, 3], "objective": "34E80EED/3/16", "task": 0, "i54": 1}},
            "respawn": {"after": "wipe", "seconds": 5}, "table": "cosmo_cave_stream", "cold": "fr2:cosmo:standard", "cap": 12},
        "xdr_cosmo_cave_event": {"enabled": true, "mode": "cave", "scenario": "cosmo_patrols_1", "bubble": 0, "id": "loot_cave",
            "name": "THE LOOT CAVE", "objective": "CLEAR THE CAVE", "hud": null, "marker": false, "first_after_s": 60, "warn_s": 10,
            "settle_s": 4, "timeout_s": 200, "stream_resume_s": 15, "breaches": false, "fail_at": 999, "breach_s": 9999,
            "tier_by": "time_left", "kill_table": "cosmo_cave_event", "take_back": [S15, S17], "tables": ["fr2:cosmo_event"],
            "waves": [{"squads": [{"squad": S17, "cells": [3, 0], "objective": "34E80EED/3/16", "task": 0}]}]}})
}

fn notices(s: &Scene) -> Vec<Value> {
    s.out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(e) => e
                .as_notice()
                .map(|n| json!({"title": n.title, "sub": n.sub, "account_id": n.account_id})),
            _ => None,
        })
        .collect()
}

fn customs(s: &Scene, topic: &str) -> Vec<Value> {
    s.out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Custom { topic: t, data }) if t == topic => {
                custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect()
}

fn squad_rows(s: &Scene, mark: usize) -> Vec<SensorRow> {
    s.feature_rows(1, mark)
        .into_iter()
        .flat_map(|(_, r)| r)
        .filter(|r| r.auth == 0x8080_071E)
        .collect()
}

#[test]
fn stream_then_event_then_stream() {
    let mut setup = Setup::new("cosmo_patrols_1", settings(), slots());
    setup.cfg.spawn_delay_ms = Some(500);
    setup.start_bubble = 0;
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 0);
    let m0 = s.mark();
    s.advance(20_000);
    // the stream: both squads, their counts; the squad tables announced once
    let rows = squad_rows(&s, m0);
    assert_eq!(rows.len(), 2, "{:?}", s.logs("cosmo_cave"));
    let st = customs(&s, "squad_table");
    assert_eq!(st.len(), 1);
    assert_eq!(st[0]["table"], "cosmo_cave_stream");
    assert_eq!(st[0]["cap"], 12);
    // its own respawn: 5 s after a wipe
    let k = key(S15);
    s.sense(1, vec![(k, squad_sense(1, 5))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(k, squad_sense(1, 0))]);
    let r = s.logs("sandbox_respawn");
    assert_eq!(
        r.last().unwrap().get("seconds_ms"),
        Some(&LogValue::I(5_000))
    );
    // the event: warning at first_after_s, the start takes the stream back and holds it
    s.advance(60_000);
    let notices = notices(&s);
    assert!(
        notices.iter().any(|n| n["title"] == "THE LOOT CAVE"),
        "{notices:?}"
    );
    assert!(s
        .logs("cosmo_cave")
        .iter()
        .any(|n| n.get("stream_held") == Some(&LogValue::B(true))));
    s.advance(15_000);
    let kt = customs(&s, "squad_table");
    assert!(
        kt.iter().any(|t| t["table"] == "cosmo_cave_event"),
        "the wave's kill table: {kt:?}"
    );
    // the wave squad seen then wiped: the event completes; no stream respawn while held
    let k17 = key(S17);
    s.sense(1, vec![(k17, squad_sense(9, 3))]);
    s.advance(4_000);
    let before = s.logs("sandbox_respawn").len();
    s.sense(1, vec![(k17, squad_sense(9, 0))]);
    s.advance(12_000);
    assert_eq!(s.logs("sandbox_respawn").len(), before, "held: no respawn");
    let pe = customs(&s, "public_event");
    assert_eq!(pe.len(), 1, "{:?}", s.logs("cosmo_cave_event"));
    assert_eq!(pe[0]["result"], "complete");
    // stream_resume_s later the stream places again
    let m1 = s.mark();
    s.advance(20_000);
    assert!(s
        .logs("cosmo_cave")
        .iter()
        .any(|n| n.get("stream_held") == Some(&LogValue::B(false))));
    assert!(!squad_rows(&s, m1).is_empty());
}
