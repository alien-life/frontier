//! (e) The Spire encounter (encounters.py, R236 / R242 solo rules) on a real Instance: it starts with its bubble's sandbox
//! beat, a plate's monitor activates its pillar (device row), the solo Praetorian comes after praetorian_delay, a capture
//! "solo" loses the plate when nobody stands on it, the progress completes (seconds_by_active) into the success rows and the
//! transfer.

mod common;
use common::*;
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::json;

fn scene(capture_after: f64) -> Scene {
    let doc = json!({"scenarios": {"venus_raid_1": {"bubbles": {"28": {
        "devices": ["726E51DE/4/1"],
        "encounter": {"type": "spire", "plates": ["726E51DE/28/57"],
            "pillars": [{"object": "726E51DE/4/21", "objective": "726E51DE/3/20", "task": 1,
                         "praetorian": {"squad": "726E51DE/1/12", "cells": [1]}}],
            "praetorian_cap": 1, "praetorian_delay": 5, "praetorian_every": 10, "capture": "solo", "capture_after": capture_after,
            "progress": {"seconds_by_active": [30]}, "escorts": {"every": null},
            "success": {"devices": ["726E51DE/4/0"], "transfer": {"bubble": 29}}}}}}}});
    let mut setup = Setup::new(
        "venus_raid_1",
        json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false}),
        dump(json!([
            {"slot": 1, "bundle": "726E51DE", "type": 28, "index": 57, "bubble": 28, "auth": "808006EB", "sense": "808005C3"},
            {"slot": 2, "bundle": "726E51DE", "type": 1, "index": 12, "bubble": 28, "auth": "8080071E", "sense": "80800357"}
        ])),
    )
    .solo();
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc.to_string().as_bytes(), None)
        .unwrap();
    setup.store = st;
    setup.build()
}

fn plate(on: bool) -> Record {
    Record::st([(0, Record::int(on as i64)), (4, Record::int(on as i64))])
}

#[test]
fn spire_solo_plate_praetorian_complete() {
    let mut s = scene(60.0);
    s.join(1);
    s.enter(1, 28);
    s.advance(1100);
    assert_eq!(s.fired(), vec!["sandbox:venus_raid_1:28"]);
    s.sense(1, vec![(key("726E51DE/28/57"), plate(true))]);
    s.advance(10);
    assert!(s.fired().contains(&"spire:plate:0".to_string()));
    s.advance(5_000);
    assert!(
        s.fired().contains(&"spire:praetorian:0".to_string()),
        "{:?}",
        s.fired()
    );
    s.advance(26_000);
    let f = s.fired();
    assert!(
        f.contains(&"spire:complete".to_string()),
        "{f:?} {:?} next {:?} now {}",
        s.logs("vog_spire"),
        s.inst.next_wake(),
        s.now
    );
    assert!(f.contains(&"spire:transfer".to_string()));
    assert!(
        s.inst.view().member(LinkId(1)).unwrap().order.is_some(),
        "the success transfer was ordered"
    );
    let whats: Vec<String> = s
        .logs("vog_spire")
        .iter()
        .filter_map(|n| match n.get("what") {
            Some(LogValue::S(w)) => Some(w.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(whats.first().map(String::as_str), Some("start"));
    assert!(
        whats.contains(&"plate_on".into())
            && whats.contains(&"praetorian".into())
            && whats.contains(&"complete".into())
    );
}

#[test]
fn spire_solo_capture_loses_an_unwatched_plate() {
    let mut s = scene(10.0);
    s.join(1);
    s.enter(1, 28);
    s.advance(1100);
    s.sense(1, vec![(key("726E51DE/28/57"), plate(true))]);
    s.advance(6_000);
    s.sense(1, vec![(key("726E51DE/28/57"), plate(false))]);
    s.advance(11_000);
    let lost = s
        .logs("vog_spire")
        .iter()
        .any(|n| n.get("what") == Some(&LogValue::S("plate_lost".into())));
    assert!(
        lost,
        "the Praetorian alive capture_after s with nobody on the plate takes it"
    );
    assert!(!s.fired().contains(&"spire:complete".to_string()));
}

/// The day cycle (cosmo_roam day_cycle, REL2 step 0.0005 / 2400 s): one feature timer per instance; each spawned console gets
/// a Lifetime delta per quantised change (~1 per 1.2 s), not a per-link poll.
#[test]
fn day_cycle_one_timer_lifetime_deltas() {
    let settings = json!({"ah_player_sensor": false, "xdr_cosmo": {"features": ["day_cycle"], "day_cycle": {"enabled": true,
        "period_s": 2400.0, "step": 0.0005, "curve": [[0.0, 0.88], [0.2, 1.08], [0.3, 1.18], [0.9, 1.78], [1.0, 1.88]]}}});
    let mut setup = Setup::new(
        "cosmo_patrols_1",
        settings,
        dump(json!([
        {"slot": 1, "bundle": "726E51DE", "type": 16, "index": 1, "bubble": -1, "auth": "808008A3", "sense": null}])),
    );
    setup.cfg.spawn_delay_ms = Some(100);
    let mut s = setup.build();
    s.join(1);
    s.join(2);
    s.enter(1, 7);
    s.enter(2, 7);
    s.advance(500);
    let m = s.mark();
    s.advance(12_000);
    for n in [1, 2] {
        let tod: Vec<f32> = s
            .sent(n, m)
            .into_iter()
            .filter_map(|(_, msg)| match msg {
                HostMsg::Rows(r) if r.why == RowsWhy::TimeOfDay => {
                    r.lifetime.and_then(|l| l.time_of_day)
                }
                _ => None,
            })
            .collect();
        assert!(
            (9..=11).contains(&tod.len()),
            "member {n}: {} deltas",
            tod.len()
        );
        assert!(tod.windows(2).all(|w| w[0] != w[1]));
    }
    assert!(
        s.inst.core().debug_timers().len() <= 8,
        "no per-link polling"
    );
}

/// X5-6 / X5-8: the Vault's own types through the driver on a real Instance (xdr_vault_v3): the Labyrinth's exit (a monitor with
/// every player in it) orders the skip transfer, raises the vault_checkpoint and the EC9 boss_kill; then the Throne's beat replaces
/// it with Atheon, whose start monitor had reported BEFORE the encounter existed (poll), and its portal transfer's {"first": 1, "tag"}
/// becomes the lowest member's character.
#[test]
fn vault_labyrinth_exit_then_atheon_poll_and_portal_members() {
    let doc = json!({"scenarios": {"venus_raid_1": {"bubbles": {
        "17": {"devices": ["DAFF45EA/4/1"], "encounter": {"type": "labyrinth", "replace": true, "deadline": 10,
            "squads": ["DAFF45EA/1/27"],
            "exit": {"monitor": "43E66B43/28/85", "member": "all", "at_least": 1, "checkpoint": "labyrinth",
                     "success": {"transfer": {"bubble": 18, "zone": "E2207C3B", "members": "all"},
                                 "skip_transfer": {"bubble": 18, "zone": "D40694CE", "members": "all"}}}}},
        "18": {"devices": ["E9B6F45D/4/1"], "encounter": {"type": "atheon", "replace": true,
            "start": {"monitor": "E9B6F45D/28/111", "member": "any", "at_least": 1, "delay": 2},
            "boss": {"squad": "E9B6F45D/1/8", "actor": "E9B6F45D/2/9"},
            "teleport": {"first": 3, "every": 60, "count": 1, "rule": "first"},
            "portals": [{"name": "past", "bubble": 18, "zone": "811C9DC5", "oracles": [{"select": "E9B6F45D/1/10", "units": [1]}]}]}}
    }}}});
    let mut setup = Setup::new(
        "venus_raid_1",
        json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false,
               "xdr_vault_v3": {"features": ["labyrinth", "atheon"], "solo": false, "puzzle": "skip"}}),
        dump(json!([
            {"slot": 1, "bundle": "43E66B43", "type": 28, "index": 85, "bubble": 17, "auth": "808006EB", "sense": "808005C3"},
            {"slot": 2, "bundle": "E9B6F45D", "type": 28, "index": 111, "bubble": 18, "auth": "808006EB", "sense": "808005C3"}
        ])),
    );
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc.to_string().as_bytes(), None)
        .unwrap();
    setup.store = st;
    let mut s = setup.build();
    s.join(1);
    s.join(2);
    s.enter(1, 17);
    s.enter(2, 17);
    s.advance(1100);
    assert!(
        s.fired().contains(&"sandbox:venus_raid_1:17".to_string()),
        "{:?}",
        s.fired()
    );
    let mon = |all: i64| {
        Record::st([
            (0, Record::int(1)),
            (1, Record::int(all)),
            (4, Record::int(2)),
        ])
    };
    s.sense(1, vec![(key("43E66B43/28/85"), mon(1))]);
    s.advance(100);
    assert!(
        s.fired().contains(&"labyrinth:exit".to_string()),
        "{:?}",
        s.fired()
    );
    let customs: Vec<String> = s
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Custom { topic, .. }) => Some(topic.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        customs.iter().filter(|t| *t == "boss_kill").count(),
        2,
        "{customs:?}"
    );
    assert!(customs.contains(&"vault_checkpoint".to_string()));
    // the Throne: its start monitor reports before the bubble's beat makes the encounter
    s.enter(1, 18);
    s.sense(
        1,
        vec![(
            key("E9B6F45D/28/111"),
            Record::st([(0, Record::int(1)), (4, Record::int(1))]),
        )],
    );
    s.enter(2, 18);
    s.advance(1100);
    assert!(
        s.fired().contains(&"sandbox:venus_raid_1:18".to_string()),
        "{:?}",
        s.fired()
    );
    s.advance(3_000);
    assert!(
        s.fired().contains(&"atheon:spawn".to_string()),
        "poll started the intro: {:?}",
        s.fired()
    );
    s.advance(4_000);
    assert!(
        s.fired().contains(&"atheon:teleport:1".to_string()),
        "{:?}",
        s.fired()
    );
    let orders: Vec<bool> = [1u64, 2]
        .iter()
        .map(|n| s.inst.view().member(LinkId(*n)).unwrap().order.is_some())
        .collect();
    assert_eq!(
        orders,
        vec![true, false],
        "first: 1 -> the lowest member only"
    );
}
