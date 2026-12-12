//! X3-5: the defend event on a real Instance (cosmo_defend_x360 EngineEnv + squad_objectives.place): two members settle in the
//! Steppes, the warning (HUD state 1, the intro sequence, the notice), the wave placed on the structure's AI objective (objective
//! row first, then the squad on (objective, task) with a new generation, no respawn), the wipe by the clients' alive count, the
//! completion (HUD 3/1, the clear, a reward and a public_event per participant), the scenario's pe_* beats switched off.

mod common;
use common::*;
use frontier_features::cosmo::custom_fields;
use frontier_features::SlotList;
use frontier_instance::*;
use serde_json::{json, Value};

const SQUAD: &str = "D7F68DA0/1/21";

fn slots() -> SlotList {
    dump(json!([
        {"slot": 21, "bundle": "D7F68DA0", "type": 1, "index": 21, "bubble": 7, "auth": "8080071E", "sense": "80800357"},
        {"slot": 40, "bundle": "D7F68DA0", "type": 3, "index": 40, "bubble": 7, "auth": "808004FA", "sense": "80800387"},
        {"slot": 0, "bundle": "ED3C5B0A", "type": 32, "index": 0, "bubble": 7, "auth": "80802A1B"},
        {"slot": 1, "bundle": "ED3C5B0A", "type": 5, "index": 1, "bubble": 7, "auth": "808029A1"}
    ]))
}

fn scene() -> Scene {
    let settings = json!({"ah_player_sensor": false, "ah_script": [{"name": "pe_start", "on": {"event": "bubble", "bubble": 7}, "rows": []}],
        "ah_sandbox_file": "sb.json",
        "xdr_cosmo_defend": {"enabled": true, "scenario": "cosmo_patrols_1", "bubble": 7, "id": "steppes_defend",
            "structure": {"objective": "D7F68DA0/3/40", "task": 0, "tasks": [1, 1], "centre": [-5.5, -632.0, 9.0]},
            "hud": "ED3C5B0A/32/0", "seq": {"start": "ED3C5B0A/5/1"}, "first_after_s": 20, "warn_s": 10, "settle_s": 4,
            "waves": [{"squads": [{"squad": SQUAD, "cells": [1, 2]}]}], "tables": ["fr2:cosmo_event"],
            "disable_beats": ["pe_start"], "notices": true}});
    let mut setup = Setup::new("cosmo_patrols_1", settings, slots());
    setup.cfg.spawn_delay_ms = Some(500);
    setup
        .store
        .add_sandbox(
            "sb.json",
            json!({"scenarios": {"cosmo_patrols_1": {"bubbles": {"7": {"beats": []}},
            "beats": [{"name": "pe_start", "on": {"event": "bubble", "bubble": 7}, "rows": []},
                      {"name": "pe_other", "on": {"event": "bubble", "bubble": 7}, "rows": []}]}}})
            .to_string()
            .as_bytes(),
            None,
        )
        .unwrap();
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 7);
    s.join(2);
    s.enter(2, 7);
    s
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

fn rows_of(s: &Scene, n: u64, mark: usize, auth: u32) -> Vec<SensorRow> {
    s.feature_rows(n, mark)
        .into_iter()
        .flat_map(|(_, r)| r)
        .filter(|r| r.auth == auth)
        .collect()
}

#[test]
fn steppes_defend_runs_on_the_instance() {
    let mut s = scene();
    let m0 = s.mark();
    s.advance(15_000);
    assert!(notices(&s).is_empty(), "not before first_after_s");
    s.advance(25_000);
    // the warning: HUD state 1 (no Sense bit: FR23-J), the sequence row, the notice with the countdown
    let hud = rows_of(&s, 1, m0, 0x8080_2A1B);
    assert!(!hud.is_empty(), "{:?}", s.logs("cosmo_defend"));
    assert!(!hud[0].sense);
    assert_eq!(val(&hud[0]).int_at(&[0]), Some(1));
    assert!(
        !rows_of(&s, 2, m0, 0x8080_29A1).is_empty(),
        "the intro sequence to every member"
    );
    let n = notices(&s);
    assert_eq!(n[0]["title"], "DEFEND THE TRANSMISSION");
    let accounts: Vec<i64> = n
        .iter()
        .take(2)
        .map(|x| x["account_id"].as_i64().unwrap())
        .collect();
    assert_eq!(accounts, vec![21, 22], "one notice per member present");
    // the run: the objective row, then the squad on (objective 3/40, task 0) with generation 1
    let m1 = s.mark();
    s.advance(12_000);
    let obj = rows_of(&s, 1, m1, 0x8080_04FA);
    let squad = rows_of(&s, 1, m1, 0x8080_071E);
    assert_eq!(obj.len(), 1, "{:?}", s.logs("squad_objective"));
    assert_eq!(squad.len(), 1);
    let v = val(&squad[0]);
    assert_eq!(v.int_at(&[0x44]), Some(1), "generation");
    assert_eq!(v.int_at(&[0, 4]), Some(3), "the objective's slot reference");
    assert_eq!(v.int_at(&[0, 6]), Some(40));
    // the clients see the squad, then wipe it: the event completes after confirm_s
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.advance(4_000);
    s.sense(1, vec![(sq, squad_sense(1, 0))]);
    let m2 = s.mark();
    s.advance(20_000);
    let pe = customs(&s, "public_event");
    assert_eq!(pe.len(), 2, "{:?}", s.logs("cosmo_defend"));
    assert!(pe
        .iter()
        .all(|e| e["result"] == "complete" && e["tier"] == "gold"));
    let rw = customs(&s, "defend_reward");
    assert_eq!(rw.len(), 2);
    assert_eq!(rw[0]["rolls"], 2);
    assert_eq!(rw[0]["tag"], "steppes_defend:gold");
    // the squad taken back (clear form: a new generation) and no sandbox respawn of it later
    let cleared = rows_of(&s, 1, m2, 0x8080_071E);
    assert_eq!(cleared.len(), 1);
    assert_eq!(val(&cleared[0]).int_at(&[0x44]), Some(2));
    s.advance(120_000);
    assert!(s.logs("sandbox_respawn").is_empty());
    // the scenario's own pe_start is off; its other beats are not
    assert!(
        !s.fired().iter().any(|b| b.ends_with(":pe_start")),
        "{:?}",
        s.fired()
    );
    assert!(
        s.fired().iter().any(|b| b.ends_with(":pe_other")),
        "{:?}",
        s.fired()
    );
}

/// X3-14: THE CHAIN (moon_events_x360, prod's layer) on an Instance: the hold starts on the chain (bubble 5), the hold notice, every
/// stream of phase 0 placed at once on the bubble's AI objective (lanes east / west / near), the Hellmouth defend (bubble 2) idle.
#[test]
fn the_chain_hold_on_an_instance() {
    let layer = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../server/layers/moon_events.txt"
    ));
    let Ok(layer) = layer else {
        eprintln!("skipped: no XeniaDestiny/server/layers/moon_events.txt");
        return;
    };
    let line = layer
        .lines()
        .find(|l| l.starts_with("bap-gateway.xdr_moon_events="))
        .expect("the setting");
    let mut moon: Value = serde_json::from_str(line.split_once('=').unwrap().1).unwrap();
    // a test's shared overrides (as `xdr_moon_events+={"first_after_s": 20}`): every event faster
    moon["first_after_s"] = json!(10);
    moon["warn_s"] = json!(5);
    moon["settle_s"] = json!(2);
    let cfgs = frontier_features::defend_feature::defend_configs(
        json!({ "xdr_moon_events": moon.clone() })
            .as_object()
            .unwrap(),
        "moon_patrols_1",
    );
    let keys: Vec<&str> = cfgs.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(
        keys,
        [
            "xdr_defend:moon:hellmouth_defend",
            "xdr_defend:moon:the_chain"
        ]
    );
    let slots = dump(json!([
        {"slot": 12, "bundle": "651AC41F", "type": 1, "index": 12, "bubble": 5, "auth": "8080071E", "sense": "80800357"},
        {"slot": 16, "bundle": "651AC41F", "type": 1, "index": 16, "bubble": 5, "auth": "8080071E", "sense": "80800357"},
        {"slot": 7, "bundle": "651AC41F", "type": 1, "index": 7, "bubble": 5, "auth": "8080071E", "sense": "80800357"},
        {"slot": 0, "bundle": "651AC41F", "type": 3, "index": 0, "bubble": 5, "auth": "808004FA", "sense": "80800387"}
    ]));
    let settings =
        json!({"ah_player_sensor": false, "ah_sandbox_file": "sb.json", "xdr_moon_events": moon});
    let mut setup = Setup::new("moon_patrols_1", settings, slots);
    setup.cfg.spawn_delay_ms = Some(500);
    setup
        .store
        .add_sandbox(
            "sb.json",
            json!({"scenarios": {"moon_patrols_1": {"bubbles": {"5": {"beats": []}}}}})
                .to_string()
                .as_bytes(),
            None,
        )
        .unwrap();
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 5);
    let mark = s.mark();
    s.advance(30_000);
    let titles: Vec<Value> = notices(&s);
    assert!(
        titles
            .iter()
            .any(|n| n["title"] == "THE CHAIN" && n["sub"] == "Hold the chain."),
        "the hold notice: {titles:?}"
    );
    let squads: Vec<SlotKey> = rows_of(&s, 1, mark, 0x8080_071E)
        .iter()
        .map(|r| r.slot)
        .collect();
    for k in ["651AC41F/1/12", "651AC41F/1/16", "651AC41F/1/7"] {
        assert!(squads.contains(&key(k)), "{k} placed: {squads:?}");
    }
}
