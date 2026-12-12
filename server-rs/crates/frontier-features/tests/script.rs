//! The script / beat interpreter and the extra rows, on a real Instance: the scenarios of destiny_re's selftest
//! `activity_host_sensor_snapshot` (ah_player_sensor, ah_rows "after", ah_script after the spawn step) and of the mission
//! scripts' event forms (bubble, beat chains, all / nth, incident match and slot, sense, timer, requires / unless, repeat).

mod common;
use common::*;
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::{json, Value};

fn selftest_slots() -> frontier_features::SlotList {
    dump(json!([
        {"slot": 203, "bundle": "0BADF00D", "type": 16, "index": 3, "bubble": -1, "auth": "808008A3", "sense": null},
        {"slot": 205, "bundle": "0BADF00D", "type": 1, "index": 5, "bubble": 14, "auth": "80800D31", "sense": "80800B09"},
        {"slot": 207, "bundle": "0BADF00D", "type": 1, "index": 7, "bubble": 3, "auth": "80800D31", "sense": null},
        {"slot": 206, "bundle": "0BADF00D", "type": 12, "index": 6, "bubble": -1, "auth": "808022A5", "sense": "80802C30"},
        {"slot": 208, "bundle": "0BADF00D", "type": 12, "index": 8, "bubble": -1, "auth": "808022A5", "sense": "80802C30"}
    ]))
}

/// selftest.py activity_host_snapshot (rule bap-host-snapshot): the snapshot carries the joining player's sensor on the first
/// type-12 slot; the ah_rows entry due 0.3 s after the snapshot goes out as a delta of its own; the Lifetime spawn row
/// ah_spawn_delay after the snapshot; the ah_script beat 0.2 s after the spawn step; a row that cannot be built is reported once.
#[test]
fn selftest_snapshot_rows_spawn_and_beat() {
    let settings = json!({
        "ah_rows": [{"slot": {"type": 12, "nth": 1}, "builder": "player_sensor",
                     "args": {"player_id": "$identity_8", "faction": 1}, "when": {"after": "snapshot", "seconds": 0.3}},
                    {"slot": {"type": 77}, "value": {}}],
        "ah_script": [{"name": "after_spawn", "on": {"event": "spawn", "bubble": 14}, "delay": 0.2,
                       "rows": [{"slot": {"type": 12, "nth": 1}, "builder": "player_sensor",
                                 "args": {"player_id": "$identity_8", "faction": 2}}]}]
    });
    let mut setup = Setup::new("act_selftest", settings, selftest_slots()).solo();
    setup.cfg.spawn_delay_ms = Some(800);
    let mut s = setup.build();
    s.join(1);
    let m = s.mark();
    s.enter(1, 14);
    let t_snap = s.now;
    let snaps = s.snapshots(1, m);
    assert_eq!(snaps.len(), 1);
    let snap = &snaps[0];
    assert_eq!(snap.bubble, Some(14));
    // the shipped default ah_player_sensor: the first type-12 slot binds the joining player (its character id)
    assert_eq!(snap.rows.len(), 1, "{:?}", snap.rows);
    assert_eq!(snap.rows[0].slot, key("0BADF00D/12/6"));
    assert_eq!(snap.rows[0].auth, 0x8080_22A5);
    assert!(snap.rows[0].sense);
    let v = val(&snap.rows[0]);
    assert_eq!(v.int_at(&[0x18, 0]), Some(101));
    assert_eq!(v.int_at(&[0, 0]), Some(14));
    assert_eq!(v.int_at(&[0x18, 9]), Some(0));
    let errors = s.logs("ah_rows_error");
    assert_eq!(errors.len(), 1, "reported once");
    assert_eq!(
        errors[0].get("source"),
        Some(&LogValue::S("ah_rows[1]".into()))
    );

    s.advance(2000);
    let after: Vec<(Millis, HostMsg)> = s.sent(1, m);
    let mut timed_at = None;
    let mut spawn_at = None;
    let mut beat_at = None;
    for (t, msg) in &after {
        if let HostMsg::Rows(r) = msg {
            match r.why {
                RowsWhy::Spawn => spawn_at = Some(*t),
                RowsWhy::Feature => {
                    assert_eq!(r.rows.len(), 1);
                    assert_eq!(r.rows[0].slot, key("0BADF00D/12/8"));
                    match val(&r.rows[0]).int_at(&[0x18, 9]) {
                        Some(1) => timed_at = Some(*t),
                        Some(2) => beat_at = Some(*t),
                        other => panic!("faction {other:?}"),
                    }
                }
                _ => {}
            }
        }
    }
    let (timed, spawn, beat) = (timed_at.unwrap(), spawn_at.unwrap(), beat_at.unwrap());
    assert_eq!(
        timed - t_snap,
        300 - 1,
        "0.3 s after the snapshot (the snapshot went out at the refresh, 1 ms before)"
    );
    assert!(timed < spawn && spawn < beat);
    assert_eq!(beat - spawn, 200);
    let beats = s.logs("ah_beat");
    assert_eq!(beats.len(), 1);
    assert_eq!(
        beats[0].get("beat"),
        Some(&LogValue::S("after_spawn".into()))
    );
    assert_eq!(
        beats[0].get("fired_by"),
        Some(&LogValue::J(r#"{"bubble":14,"event":"spawn"}"#.into()))
    );
    assert_eq!(beats[0].get("rows"), Some(&LogValue::I(1)));
}

fn script_store(beats: Value) -> ContentStore {
    let mut st = ContentStore::new();
    st.add_script(
        "chain.json",
        serde_json::to_vec(&json!({ "beats": beats }))
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    st
}

fn objective(index: u16, state: i64) -> Value {
    json!({"slot": {"bundle": "6F9FB620", "type": 32, "index": index}, "builder": "player_objective",
           "args": {"state": state, "players": -1}})
}

fn chain_scene(beats: Value, mode_solo: bool) -> Scene {
    let mut setup = Setup::new(
        "act_x",
        json!({"ah_script_file": "chain.json", "ah_player_sensor": false}),
        dump(json!([
            {"slot": 1, "bundle": "6F9FB620", "type": 1, "index": 9, "bubble": 19, "auth": "8080071E", "sense": "80800357"},
            {"slot": 2, "bundle": "6F9FB620", "type": 28, "index": 4, "bubble": 19, "auth": "808006EB", "sense": "808005C3"}
        ])),
    );
    setup.store = script_store(beats);
    if mode_solo {
        setup = setup.solo();
    }
    setup.build()
}

/// The command.json shape (PT6-C1 chains): show on the bubble, chained beats with their own delays, an `all` group of a
/// squad wipe and a beat, `requires` and `unless` gates, an incident by name with a "bubble" filter.
#[test]
fn chain_beats_all_requires_unless() {
    let beats = json!([
        {"name": "s1_show", "on": {"event": "bubble", "bubble": 19}, "delay": 2.0, "rows": [objective(6, 1)]},
        {"name": "s1_shown", "on": {"event": "beat", "name": "s1_show"}, "delay": 2.0, "rows": [objective(6, 3)]},
        {"name": "s1_done", "on": {"event": "all", "of": [{"event": "squad_wiped", "slot": "6F9FB620/1/9"},
                                                         {"event": "beat", "name": "s1_shown"}]},
         "delay": 0.5, "requires": "s1_shown", "rows": [objective(6, 0)]},
        {"name": "safety", "on": {"event": "beat", "name": "s1_shown", "delay": 60.0}, "unless": "s1_done", "rows": [objective(7, 3)]},
        {"name": "wipe", "on": {"event": "incident", "match": "player_death", "bubble": 19}, "once": false, "rows": []}
    ]);
    let mut s = chain_scene(beats, true);
    s.join(1);
    let m = s.mark();
    s.enter(1, 19);
    s.advance(1990);
    assert!(s.beats().is_empty(), "the show beat waits its 2 s");
    s.advance(10);
    assert_eq!(s.beats(), vec!["s1_show"]);
    s.advance(2000);
    assert_eq!(s.beats(), vec!["s1_show", "s1_shown"]);
    // the squad: placed with 3 units by the host (none here), the client reports 3 then 0 = a wipe (no incident: no loot,
    // but squad_kill / squad_wiped still fire)
    let squad = key("6F9FB620/1/9");
    s.sense(1, vec![(squad, squad_sense(1, 3))]);
    s.sense(1, vec![(squad, squad_sense(1, 0))]);
    s.advance(499);
    assert_eq!(s.beats().len(), 2);
    s.advance(1);
    assert_eq!(s.beats(), vec!["s1_show", "s1_shown", "s1_done"]);
    // "unless": the safety net (queued 60 s after s1_shown) is out of the script once s1_done fired
    s.advance(70_000);
    assert_eq!(s.beats(), vec!["s1_show", "s1_shown", "s1_done"]);
    let gone = s.logs("ah_beat");
    assert!(gone
        .iter()
        .any(|n| n.get("beat") == Some(&LogValue::S("safety".into()))
            && n.get("sent") == Some(&LogValue::B(false))));
    // rows: objective 6 state 1, 3, 0
    let states: Vec<i64> = s
        .feature_rows(1, m)
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|r| val(r).int_at(&[0]).unwrap()))
        .collect();
    assert_eq!(states, vec![1, 3, 0]);
    // an incident by name only in its bubble: player death in 19 fires "wipe" (once: false = again and again)
    let death = Incident {
        records: vec![vec![270, 649, 750, 977]],
        ..Default::default()
    };
    s.incident(1, death.clone());
    s.advance(600);
    s.incident(1, death);
    s.advance(600);
    assert_eq!(
        s.logs("ah_beat")
            .iter()
            .filter(|n| n.get("beat") == Some(&LogValue::S("wipe".into())))
            .count(),
        2
    );
}

/// "requires": a beat whose gate is closed ignores its event (the Last Array's finish trigger crossed early).
#[test]
fn requires_gate_drops_early_events() {
    let beats = json!([
        {"name": "first", "on": {"event": "bubble", "bubble": 19}, "delay": 5.0, "rows": [objective(1, 1)]},
        {"name": "finish", "on": {"event": "incident", "match": "trigger"}, "requires": "first", "rows": [objective(1, 3)]}
    ]);
    let mut s = chain_scene(beats, true);
    s.join(1);
    s.enter(1, 19);
    let trig = Incident {
        records: vec![vec![1191]],
        ..Default::default()
    };
    s.incident(1, trig.clone());
    s.advance(6000);
    assert_eq!(s.beats(), vec!["first"]);
    s.incident(1, trig);
    s.advance(600);
    assert_eq!(s.beats(), vec!["first", "finish"]);
}

/// "nth": only the N-th matching event counts (the Archon's second death); an event's own "delay" wins over the beat's.
#[test]
fn nth_and_event_delay() {
    let beats = json!([
        {"name": "second_kill", "on": {"event": "squad_kill", "slot": "6F9FB620/1/9", "nth": 2, "delay": 3.0}, "delay": 0.5, "rows": [objective(2, 3)]}
    ]);
    let mut s = chain_scene(beats, true);
    s.join(1);
    s.enter(1, 19);
    let squad = key("6F9FB620/1/9");
    s.sense(1, vec![(squad, squad_sense(1, 4))]);
    s.sense(1, vec![(squad, squad_sense(1, 3))]);
    s.advance(5000);
    assert!(s.beats().is_empty());
    s.sense(1, vec![(squad, squad_sense(1, 2))]);
    s.advance(2999);
    assert!(s.beats().is_empty());
    s.advance(1);
    assert_eq!(s.beats(), vec!["second_kill"]);
}

/// "sense": a player monitor's count rising to 1 fires the beat (R226); it does not fire again while it stays >= 1.
#[test]
fn sense_beat_on_a_monitor() {
    let beats = json!([
        {"name": "plate", "on": {"event": "sense", "slot": "6F9FB620/28/4", "member": "count", "at_least": 1}, "once": false,
         "delay": 0, "rows": [objective(3, 3)]}
    ]);
    let mut s = chain_scene(beats, true);
    s.join(1);
    s.enter(1, 19);
    let mon = key("6F9FB620/28/4");
    let m = |count: i64| {
        Record::st([
            (0, Record::int((count > 0) as i64)),
            (4, Record::int(count)),
        ])
    };
    s.sense(1, vec![(mon, m(1))]);
    s.advance(10);
    s.sense(1, vec![(mon, m(2))]);
    s.advance(10);
    assert_eq!(s.beats(), vec!["plate"]);
    assert_eq!(s.logs("ah_sense_monitor").len(), 2);
    s.sense(1, vec![(mon, m(0))]);
    s.sense(1, vec![(mon, m(1))]);
    s.advance(10);
    assert_eq!(s.beats(), vec!["plate", "plate"]);
}

/// "timer": a beat due N s after a step, and "repeat" while the members stay in the beat's bubble.
#[test]
fn timer_and_repeat() {
    let beats = json!([
        {"name": "late", "on": {"event": "timer", "after": "snapshot", "seconds": 10}, "rows": [objective(4, 1)]},
        {"name": "wave", "on": {"event": "bubble", "bubble": 19}, "delay": 1.0, "repeat": 5,
         "rows": [{"slot": {"bundle": "6F9FB620", "type": 1, "index": 9}, "auth": "8080071E", "has_sense": true,
                   "value": {"0x2C": {"0": 1, "4": [2]}, "0x44": 1}}]}
    ]);
    let mut s = chain_scene(beats, true);
    s.join(1);
    let m = s.mark();
    s.enter(1, 19);
    s.advance(11_500);
    assert_eq!(s.beats(), vec!["wave", "wave", "late", "wave"]);
    // each repeat places the squad again: one generation past the last one sent
    let gens: Vec<i64> = s
        .feature_rows(1, m)
        .iter()
        .flat_map(|(_, rows)| {
            rows.iter()
                .filter(|r| r.slot.kind == 1)
                .map(|r| val(r).int_at(&[0x44]).unwrap())
        })
        .collect();
    assert_eq!(gens, vec![1, 2, 3]);
    // leaving the bubble stops the repeat
    s.enter(1, 20);
    s.advance(20_000);
    assert_eq!(s.beats().iter().filter(|b| *b == "wave").count(), 3);
}

/// Loot, chain, mission end and transfer of a beat become world events / a transfer order; the beat's rows stand in later
/// snapshots.
#[test]
fn beat_effects_and_standing_rows() {
    let beats = json!([
        {"name": "boss_dead", "on": {"event": "bubble", "bubble": 19}, "delay": 0.1, "loot": "boss_table", "loot_to": "instance",
         "chain": {"activity": 427, "seconds": 2}, "mission_end": true, "transfer": {"bubble": 20, "members": "all"},
         "m4_complete": {"activity": 427}, "rows": [objective(5, 3)]}
    ]);
    let mut s = chain_scene(beats, false);
    s.join(1);
    s.join(2);
    s.enter(1, 19);
    s.advance(200);
    let ev = s.content();
    let loot: Vec<i64> = ev
        .iter()
        .filter_map(|e| match e {
            ContentEvent::Loot(l) => Some(l.character_id),
            _ => None,
        })
        .collect();
    assert_eq!(loot, vec![101, 102], "loot_to instance: every member");
    assert!(ev.contains(&ContentEvent::Chain {
        character_id: 101,
        activity: 427,
        seconds: 2.0,
        noend: false,
        beat: "boss_dead".into()
    }));
    assert!(ev.contains(&ContentEvent::MissionEnd {
        character_id: 101,
        beat: "boss_dead".into()
    }));
    let fired = ev.iter().find_map(|e| match e {
        ContentEvent::BeatFired { extra, .. } => extra.clone(),
        _ => None,
    });
    assert!(fired.unwrap().contains("m4_complete"));
    assert!(
        s.inst.view().member(LinkId(1)).unwrap().order.is_some(),
        "transfer ordered"
    );
    assert!(s.inst.view().member(LinkId(2)).unwrap().order.is_some());
    // member 2 enters 19 later: the beat's row stands in its snapshot
    let m = s.mark();
    s.enter(2, 19);
    let snap = s.snapshots(2, m);
    assert!(snap[0]
        .rows
        .iter()
        .any(|r| r.slot == key("6F9FB620/32/5") && val(r).int_at(&[0]) == Some(3)));
}

/// m4_earth LAIR-1 (test_lair1_team_wipe.py's rule): `"team": "all_down"` counts a death only when every live member is down; a
/// respawn (77) or a revive (1277) takes a member off; the down set is cleared at the team wipe; solo counts every death.
#[test]
fn team_all_down_waits_for_every_member() {
    let settings = json!({"ah_player_sensor": false, "ah_script": [
        {"name": "wipe", "on": {"event": "incident", "match": "player_death", "team": "all_down"}, "once": false, "rows": []}]});
    let mut s = Setup::new(
        "cosmo_portal_1",
        settings,
        frontier_features::SlotList::default(),
    )
    .build();
    s.join(1);
    s.enter(1, 7);
    s.join(2);
    s.enter(2, 7);
    let death = Incident {
        records: vec![vec![270, 649, 750, 977]],
        ..Default::default()
    };
    let up = Incident {
        records: vec![vec![77]],
        ..Default::default()
    };
    let fired = |s: &Scene| {
        s.logs("ah_beat")
            .iter()
            .filter(|n| n.get("beat") == Some(&LogValue::S("wipe".into())))
            .count()
    };
    s.incident(1, death.clone());
    s.advance(1_000);
    assert_eq!(fired(&s), 0, "a teammate lives");
    s.incident(1, up);
    s.incident(2, death.clone());
    s.advance(1_000);
    assert_eq!(fired(&s), 0, "1 respawned before 2 died");
    s.incident(1, death.clone());
    s.advance(1_000);
    assert_eq!(fired(&s), 1, "both down: the team wipe");
    assert!(s
        .logs("m4_team")
        .iter()
        .any(|n| n.get("team_wipe").is_some()));
    // cleared: the next single death waits again
    s.incident(2, death.clone());
    s.advance(1_000);
    assert_eq!(fired(&s), 1);
    // solo: every death counts
    s.close(1);
    s.incident(2, death);
    s.advance(1_000);
    assert_eq!(fired(&s), 2);
}

/// m4_earth LAIR-2/3 `cleared`: a phase beat goes on when its slots' own Sense rows say the units are dead (an actor's +0x30), after
/// min_after and `quiet`; it moves up the same beat's later safety net; `absent` fires for a squad reporting 0 alive, none lost.
#[test]
fn cleared_event_follows_the_units() {
    let actor = "74D68DD5/2/49";
    let squad = "74D68DD5/1/40";
    let settings = json!({"ah_player_sensor": false, "ah_script": [
        {"name": "w1", "on": {"event": "bubble", "bubble": 7}, "rows": []},
        {"name": "w1_done", "on": [{"event": "cleared", "after": "w1", "squads": [actor], "min_after": 2, "quiet": 1},
                                   {"event": "beat", "name": "w1", "delay": 120}], "delay": 0.5, "rows": []},
        {"name": "again", "on": {"event": "cleared", "mode": "absent", "after": "w1", "squads": [squad], "for": 5, "min_after": 1},
         "rows": []}]});
    let slots = dump(json!([
        {"slot": 49, "bundle": "74D68DD5", "type": 2, "index": 49, "bubble": 7, "auth": "80800868", "sense": "808005D9"},
        {"slot": 40, "bundle": "74D68DD5", "type": 1, "index": 40, "bubble": 7, "auth": "8080071E", "sense": "80800357"}]));
    let mut s = Setup::new("cosmo_portal_1", settings, slots).solo().build();
    s.join(1);
    s.enter(1, 7);
    s.advance(1_000);
    assert!(s.fired().contains(&"w1".to_string()));
    let (a, q) = (key(actor), key(squad));
    s.sense(
        1,
        vec![
            (a, Record::st([(0, Record::int(1)), (0x30, Record::int(0))])),
            (q, squad_sense(1, 0)),
        ],
    );
    s.advance(2_500);
    assert!(!s.fired().contains(&"w1_done".to_string()), "alive");
    s.sense(
        1,
        vec![(a, Record::st([(0, Record::int(1)), (0x30, Record::int(1))]))],
    );
    for _ in 0..8 {
        s.advance(1_000);
        s.sense(
            1,
            vec![(
                q,
                Record::st([
                    (0, Record::int(1)),
                    (0xC, Record::int(0)),
                    (4, Record::int(1)),
                ]),
            )],
        );
    }
    let fired = s.fired();
    assert!(fired.contains(&"w1_done".to_string()), "{fired:?}");
    assert!(s
        .logs("m4_cleared")
        .iter()
        .any(|n| n.get("beat") == Some(&LogValue::S("w1_done".into()))));
    assert!(
        fired.contains(&"again".to_string()),
        "absent after 5 s of 0 alive, none lost: {fired:?}"
    );
}

/// X8 (m4_earth_x360 record_members, B25): an m4_complete beat -> one "m4_complete" world event per live member, each at the row it
/// launched when that is one of the mission's rows (129 completes 129), else the mission's activity.
#[test]
fn m4_complete_per_member_rows() {
    let beats = json!([
        {"name": "lair_done", "on": {"event": "bubble", "bubble": 19}, "delay": 0.1,
         "m4_complete": {"activity": 128, "rows": [128, 129], "name": "The Devils' Lair"}}
    ]);
    let mut s = chain_scene(beats, false);
    s.inst.set_join_activity(LinkId(2), 129);
    s.join(1);
    s.join(2);
    s.enter(1, 19);
    s.advance(200);
    let got: Vec<serde_json::Value> = s
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            frontier_instance::Output::Event(frontier_instance::WorldEvent::Custom {
                topic,
                data,
            }) if topic.as_str() == frontier_features::script::M4_COMPLETE => {
                frontier_features::cosmo::custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect();
    assert_eq!(got.len(), 2, "{got:?}");
    let rows: Vec<(i64, i64)> = got
        .iter()
        .map(|v| {
            (
                v["character_id"].as_i64().unwrap(),
                v["row"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, vec![(101, 128), (102, 129)]);
    assert_eq!(got[0]["mission"], "The Devils' Lair");
    assert_eq!(got[0]["beat"], "lair_done");
}
