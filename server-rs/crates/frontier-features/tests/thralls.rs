//! SP6 omnigul_thralls on a real Instance (X3-7): the patrol part in Skywatch (bubble 0): placed once a member is settled, with
//! the AI objective row first and the squads on (objective, task), counts scaled by the members, each with its own respawn
//! (20 s after a wipe, not the bubble's); a clear makes them due again; the instance part ends at its until_beat.

mod common;
use common::*;
use frontier_features::SlotList;
use frontier_instance::*;
use serde_json::{json, Value};

const SQ: &str = "D2C22DCF/1/191";

fn slots() -> SlotList {
    dump(json!([
        {"slot": 191, "bundle": "D2C22DCF", "type": 1, "index": 191, "bubble": 0, "auth": "8080071E", "sense": "80800357"},
        {"slot": 18, "bundle": "34E80EED", "type": 3, "index": 18, "bubble": 0, "auth": "808004FA", "sense": "80800387"}
    ]))
}

fn settings() -> Value {
    json!({"ah_player_sensor": false, "xdr_omnigul_thralls": {"enabled": true, "per_member": 1, "max_cell": 8,
        "patrol": {"scenario": "cosmo_patrols_1", "bubble": 0, "settle_s": 4, "respawn": {"after": "wipe", "seconds": 20},
                   "squads": [{"squad": SQ, "cells": [6, 2, 0], "objective": "34E80EED/3/18", "task": 0, "i54": 1}]}}})
}

#[test]
fn patrol_part_places_scaled_squads_with_their_own_respawn() {
    let mut setup = Setup::new("cosmo_patrols_1", settings(), slots());
    setup.cfg.spawn_delay_ms = Some(500);
    setup.start_bubble = 0;
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 0);
    s.join(2);
    s.enter(2, 0);
    let m0 = s.mark();
    s.advance(20_000);
    let rows: Vec<SensorRow> = s
        .feature_rows(1, m0)
        .into_iter()
        .flat_map(|(_, r)| r)
        .collect();
    let obj: Vec<&SensorRow> = rows.iter().filter(|r| r.auth == 0x8080_04FA).collect();
    let sq: Vec<&SensorRow> = rows.iter().filter(|r| r.auth == 0x8080_071E).collect();
    assert_eq!(obj.len(), 1, "{:?}", s.logs("omnigul_thralls"));
    assert_eq!(sq.len(), 1);
    // two members: every non-zero cell + 1
    let cells: Vec<i64> = match val(sq[0]).get(0x2C).and_then(|w| w.get(4)) {
        Some(Record::List(l)) => l
            .iter()
            .flatten()
            .filter_map(|c| match c {
                Record::Int(x) => Some(*x as i64),
                _ => None,
            })
            .collect(),
        other => panic!("{other:?}"),
    };
    assert_eq!(cells, vec![7, 3, 0]);
    assert_eq!(
        val(sq[0]).int_at(&[0, 6]),
        Some(18),
        "the objective reference"
    );
    // not placed again while its order stands
    s.advance(10_000);
    assert_eq!(s.logs("omnigul_thralls").len(), 1);
    // its own respawn: 20 s after the wipe
    let k = key(SQ);
    s.sense(1, vec![(k, squad_sense(1, 10))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(k, squad_sense(1, 0))]);
    let r = s.logs("sandbox_respawn");
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].get("seconds_ms"), Some(&LogValue::I(20_000)));
}

#[test]
fn instance_part_ends_at_its_beat() {
    let mut st = settings();
    st["xdr_omnigul_thralls"]["instance"] = json!({"scenario": "cosmo_portal_2", "rows": [125], "bubble": 0, "settle_s": 1,
        "until_beat": "crota_s1_done", "squads": [{"squad": SQ, "cells": [2], "objective": "34E80EED/3/18", "task": 0}]});
    st["ah_script"] = json!([{"name": "crota_s1_done", "on": {"event": "bubble", "bubble": 0}, "delay": 30.0, "rows": []}]);
    let mut setup = Setup::new("cosmo_portal_2@cosmo", st, slots());
    setup.cfg.spawn_delay_ms = Some(500);
    setup.start_bubble = 0;
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 0);
    s.advance(20_000);
    assert_eq!(s.logs("omnigul_thralls").len(), 1, "placed");
    s.advance(20_000);
    let ended: Vec<LogNote> = s
        .logs("omnigul_thralls")
        .into_iter()
        .filter(|n| n.get("ended").is_some())
        .collect();
    assert_eq!(ended.len(), 1, "{:?}", s.fired());
    // after the end its squads respawn by the bubble's policy (none here): a wipe is not respawned
    let k = key(SQ);
    s.sense(1, vec![(k, squad_sense(1, 2))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(k, squad_sense(1, 0))]);
    assert!(s.logs("sandbox_respawn").is_empty());
}

/// Y11 (AUDIT_A1 #21): omnigul_thralls `link_tick` ends the instance part once instance_beacon's end clear has run
/// (`xdr_end_cleared`), even when until_beat never fired: the clear makes the squads due again, and without the end they would
/// be placed again after the objective is complete. frontier-host area.rs sends the end clear as Command "clear_bubble"
/// [bubble, "end_clear <area>"]; a raid phase's clear ("raid <phase> end") is not an end clear.
#[test]
fn instance_part_ends_at_the_beacon_end_clear() {
    let mut st = settings();
    st["xdr_omnigul_thralls"]["instance"] = json!({"scenario": "cosmo_portal_2", "rows": [125], "bubble": 0, "settle_s": 1,
        "until_beat": "crota_s1_done", "respawn": {"after": "wipe", "seconds": 8},
        "squads": [{"squad": SQ, "cells": [2], "objective": "34E80EED/3/18", "task": 0}]});
    let run = |why: &str| {
        let mut setup = Setup::new("cosmo_portal_2@cosmo", st.clone(), slots());
        setup.cfg.spawn_delay_ms = Some(500);
        setup.start_bubble = 0;
        let mut s = setup.build();
        s.join(1);
        s.enter(1, 0);
        s.advance(20_000);
        let placed = |s: &Scene| {
            s.logs("omnigul_thralls")
                .into_iter()
                .filter(|n| n.get("placed").is_some())
                .count()
        };
        assert_eq!(placed(&s), 1, "placed");
        s.command("clear_bubble", &["0", why]);
        s.advance(30_000);
        let ended: Vec<LogNote> = s
            .logs("omnigul_thralls")
            .into_iter()
            .filter(|n| n.get("ended").is_some())
            .collect();
        (placed(&s), ended)
    };
    let (placed, ended) = run("end_clear crota");
    assert_eq!(placed, 1, "not placed again after the end clear");
    assert_eq!(ended.len(), 1);
    assert_eq!(
        ended[0].get("ended"),
        Some(&LogValue::S("end clear".into()))
    );
    // another clear (the raid's lens clear / restart): the lead-up is placed again, as the Python does
    let (placed, ended) = run("raid crota end");
    assert_eq!(placed, 2, "re-placed after a plain clear");
    assert!(ended.is_empty());
}
