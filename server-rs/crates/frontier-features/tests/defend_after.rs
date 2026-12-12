//! Y11 (AUDIT_A1 #12): the Steppes defend's follow-up spawn. cosmo_defend_x360 `EngineEnv.form` = `Engine._command_spawn(cfg, log,
//! mod, host, {"args": [bubble, name]})` runs `after.delay_s` after the event's end while a member is present: the sandbox file's named
//! form (staging: pm_cordon_start, the CORDON patrol mission) placed as run-time beats. The defend feature sends it as the instance
//! command sandbox_ctl `spawn <bubble> <form>` (the host actor runs it right after the event; here the test loops it back the same way),
//! and the script's cmd_form (X5-12, parity-tested against `_command_form` in tests/reference.rs) places the form
//! (here: the runner's link gets the form's squad row).

mod common;
use common::*;
use frontier_features::defend_feature::INSTANCE_COMMAND;
use frontier_features::SlotList;
use frontier_instance::*;
use serde_json::{json, Value};

const SQUAD: &str = "D7F68DA0/1/21";
const CORDON: &str = "D7F68DA0/1/22";

fn slots() -> SlotList {
    dump(json!([
        {"slot": 21, "bundle": "D7F68DA0", "type": 1, "index": 21, "bubble": 7, "auth": "8080071E", "sense": "80800357"},
        {"slot": 22, "bundle": "D7F68DA0", "type": 1, "index": 22, "bubble": 7, "auth": "8080071E", "sense": "80800357"},
        {"slot": 40, "bundle": "D7F68DA0", "type": 3, "index": 40, "bubble": 7, "auth": "808004FA", "sense": "80800387"},
        {"slot": 0, "bundle": "ED3C5B0A", "type": 32, "index": 0, "bubble": 7, "auth": "80802A1B"},
        {"slot": 1, "bundle": "ED3C5B0A", "type": 5, "index": 1, "bubble": 7, "auth": "808029A1"}
    ]))
}

fn scene(after: Value) -> Scene {
    let settings = json!({"ah_player_sensor": false, "ah_sandbox_file": "sb.json",
        "xdr_cosmo_defend": {"enabled": true, "scenario": "cosmo_patrols_1", "bubble": 7, "id": "steppes_defend",
            "structure": {"objective": "D7F68DA0/3/40", "task": 0, "tasks": [1, 1], "centre": [-5.5, -632.0, 9.0]},
            "hud": "ED3C5B0A/32/0", "seq": {"start": "ED3C5B0A/5/1"}, "first_after_s": 20, "warn_s": 10, "settle_s": 4,
            "waves": [{"squads": [{"squad": SQUAD, "cells": [1, 2]}]}], "tables": ["fr2:cosmo_event"],
            "notices": true, "after": after}});
    let mut setup = Setup::new("cosmo_patrols_1", settings, slots());
    setup.cfg.spawn_delay_ms = Some(500);
    setup
        .store
        .add_sandbox(
            "sb.json",
            json!({"forms": {"pm_cordon_start": {"cosmo_patrols_1": {"7": {"squads": [{"select": CORDON, "units": [3]}]}}}},
                   "scenarios": {"cosmo_patrols_1": {"bubbles": {"7": {"beats": []}}}}})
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

/// The instance commands the features sent since `mark` (Output::Event with the loopback topic).
fn commands(s: &Scene, mark: usize) -> Vec<(Millis, String, Vec<String>)> {
    s.out[mark..]
        .iter()
        .filter_map(|(t, o)| match o {
            Output::Event(WorldEvent::Custom {
                topic,
                data: Record::Other(op),
            }) if topic == INSTANCE_COMMAND => match op.0.downcast_ref::<Command>() {
                Some(Command::Feature { name, args }) => Some((*t, name.clone(), args.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Runs the defend to its completion (the wave wiped); returns the time it ended.
fn complete(s: &mut Scene) -> Millis {
    s.advance(52_000);
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.advance(4_000);
    s.sense(1, vec![(sq, squad_sense(1, 0))]);
    for _ in 0..40 {
        s.advance(500);
        if s.logs("cosmo_defend")
            .iter()
            .any(|n| n.get("result") == Some(&LogValue::S("complete".into())))
        {
            return s.now;
        }
    }
    panic!("no completion: {:?}", s.logs("cosmo_defend"));
}

#[test]
fn after_form_spawns_the_cordon_form_after_its_delay() {
    let mut s = scene(json!({"form": "pm_cordon_start", "delay_s": 20}));
    let end = complete(&mut s);
    let m = s.mark();
    s.advance(15_000);
    assert!(commands(&s, m).is_empty(), "not before delay_s");
    s.advance(10_000);
    let cmds = commands(&s, m);
    assert_eq!(cmds.len(), 1, "{:?}", s.logs("cosmo_defend"));
    let (t, name, args) = &cmds[0];
    assert!(
        *t >= end + 19_000 && *t <= end + 21_500,
        "sent delay_s after the end: {t} vs end {end}"
    );
    assert_eq!(name, "sandbox_ctl");
    assert_eq!(&args[1..], ["spawn", "7", "pm_cordon_start"]);
    assert!(
        ["101", "102"].contains(&args[0].as_str()),
        "run by a present member's character: {args:?}"
    );
    let after: Vec<LogNote> = s
        .logs("cosmo_defend")
        .into_iter()
        .filter(|n| n.get("phase") == Some(&LogValue::S("after".into())))
        .collect();
    assert_eq!(after.len(), 1);
    assert!(after[0].get("error").is_none(), "{after:?}");
    // the host actor runs it as Input::Command: the script places the form (place:<slot> beat, the squad row to every member)
    let m2 = s.mark();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    s.command(name, &a);
    s.advance(1_000);
    let res = s.logs("sandbox_result");
    assert_eq!(res.len(), 1, "{res:?}");
    assert_eq!(res[0].get("ok"), Some(&LogValue::B(true)), "{res:?}");
    let rows: Vec<SensorRow> = s
        .feature_rows(1, m2)
        .into_iter()
        .flat_map(|(_, r)| r)
        .filter(|r| r.slot == key(CORDON))
        .collect();
    assert_eq!(rows.len(), 1, "the runner gets the form's squad row");
    assert_eq!(
        val(&rows[0]).get(0x2C).and_then(|w| w.get(4)),
        Some(&Record::List(vec![Some(Record::Int(3))])),
        "the form's units"
    );
    assert!(
        s.fired().iter().any(|b| b.contains("place:D7F68DA0/1/22")),
        "{:?}",
        s.fired()
    );
    // once only
    s.advance(60_000);
    assert_eq!(commands(&s, m).len(), 1);
}

#[test]
fn no_after_form_without_a_member_present_or_without_the_setting() {
    // nobody left in the event's bubble when delay_s is up: the Python skips the form (`if self.env.present()`)
    let mut s = scene(json!({"form": "pm_cordon_start", "delay_s": 20}));
    complete(&mut s);
    let m = s.mark();
    s.enter(1, 8);
    s.enter(2, 8);
    s.advance(30_000);
    assert!(commands(&s, m).is_empty());
    // no "after": nothing
    let mut s = scene(Value::Null);
    complete(&mut s);
    let m = s.mark();
    s.advance(60_000);
    assert!(commands(&s, m).is_empty());
}
