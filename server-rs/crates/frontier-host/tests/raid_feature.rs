//! The raid layer as an instance feature (frontier_host::raid::RaidFeature) inside a real frontier-instance Instance (frontier-instance's
//! two-member test scene, read-only): squad_kill / squad_wiped bus events in, the darkness seam and host commands as loopback commands,
//! chains as ContentEvent::Chain, the launch countdown as notices, raid_complete on the bus; the darkness world event "raid_wipe" as the
//! actor loops it back -> one restart and the relaunch.

#[path = "../../frontier-instance/tests/common/mod.rs"]
mod common;

use std::sync::Arc;

use common::*;
use frontier_features::bus::{Claimed, SquadKill, SQUAD_KILL, SQUAD_WIPED};
use frontier_host::raid::{loopback_command, LaunchBook, RaidCfg, RaidLayer, RaidSpec};
use frontier_instance::*;
use serde_json::json;

/// Raises the combat feature's bus events on Command "kill" [link, bundle hex, type, index, claimed].
struct Driver;

impl Feature for Driver {
    fn name(&self) -> &'static str {
        "driver"
    }
    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let InstanceEvent::Command { name, args } = ev else {
            return;
        };
        if name != "kill" {
            return;
        }
        let k = SquadKill {
            link: LinkId(args[0].parse().unwrap()),
            slot: SlotKey {
                bundle: u32::from_str_radix(&args[1], 16).unwrap(),
                kind: args[2].parse().unwrap(),
                index: args[3].parse().unwrap(),
            },
            count: 1,
            wiped: true,
            bubble: Some(8),
            death: (args[4] == "1").then_some(Claimed {
                character: Some(22),
                nonce: None,
            }),
        };
        api.raise_any(SQUAD_KILL, Arc::new(k.clone()));
        api.raise_any(SQUAD_WIPED, Arc::new(k));
    }
}

fn layer() -> RaidLayer {
    let world = json!({"raid": {"name": "CHAMBER OF FLIES", "next_s": 12, "complete_s": 30, "notice_delay_s": 4,
        "complete_title": "RAID COMPLETE", "complete_sub": "{boss} SLAIN - RETURNING TO THE HELLMOUTH",
        "return": {"row": 41, "start_bubble": 2, "start_zone": "767553F6"},
        "phases": [
            {"id": "phogoth", "label": "THE SUMMONING PITS", "scenario": "moon_portal_2", "row": 176, "boss": "7AE7A451/1/4", "boss_name": "PHOGOTH"},
            {"id": "crota", "label": "THE SWORD OF CROTA", "scenario": "act_moon_m4_uppercitadel", "row": 186, "boss": "502EF696/1/35", "boss_name": "CROTA"}]}});
    RaidLayer {
        spec: Arc::new(RaidSpec::from_doc(&world).unwrap().unwrap()),
        cfg: RaidCfg::default(),
        book: LaunchBook::default(),
    }
}

fn kill(s: &mut Scene, slot: (&str, u16, u16), claimed: bool) {
    s.input(Input::Command(Command::Feature {
        name: "kill".into(),
        args: vec![
            "1".into(),
            slot.0.into(),
            slot.1.to_string(),
            slot.2.to_string(),
            if claimed { "1" } else { "0" }.into(),
        ],
    }));
}

fn events(s: &Scene, from: usize) -> Vec<WorldEvent> {
    s.out[from..]
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

fn chains(ev: &[WorldEvent]) -> Vec<(i64, i64, f32)> {
    ev.iter()
        .filter_map(|e| match e {
            WorldEvent::Content(ContentEvent::Chain {
                character_id,
                activity,
                seconds,
                ..
            }) => Some((*character_id, *activity, *seconds)),
            _ => None,
        })
        .collect()
}

fn loops(ev: &[WorldEvent]) -> Vec<String> {
    ev.iter()
        .filter_map(loopback_command)
        .map(|c| match c {
            Command::Feature { name, .. } => name,
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn a_phase_boss_kill_counts_down_then_chains_every_member() {
    let l = layer();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("moon_portal_2", None)))
        .joined();
    s.enter1("A", 8);
    let m = s.mark();
    kill(&mut s, ("7AE7A451", 1, 4), false);
    assert!(loops(&events(&s, m)).is_empty(), "a despawn ends nothing");
    assert_eq!(
        s.logs("instance_beacon_raid_phase")
            .last()
            .unwrap()
            .get("what"),
        Some(&LogValue::S("not_slain".into()))
    );
    let m = s.mark();
    kill(&mut s, ("7AE7A451", 1, 4), true);
    assert_eq!(loops(&events(&s, m)), ["darkness_raid_done"]);
    s.advance(4_000);
    let n: Vec<Notice> = events(&s, m)
        .iter()
        .filter_map(|e| e.as_notice().cloned())
        .collect();
    assert_eq!(n.len(), 2, "the countdown to both members");
    assert_eq!((n[0].nid.as_str(), n[0].countdown_s), ("slain", Some(12.0)));
    s.advance(12_000);
    // A now, F 1 s later; chain_s max(3, stagger 1 * (2 - 1) + lead 1.5) = 3 (HELL-3)
    assert_eq!(chains(&events(&s, m)), [(22, 186, 3.0)]);
    s.advance(1_000);
    assert_eq!(chains(&events(&s, m)), [(22, 186, 3.0), (24, 186, 3.0)]);
    assert_eq!(l.book.pending(24).map(|p| p.row), Some(186));
}

#[test]
fn the_last_boss_publishes_raid_complete_and_returns_to_the_hellmouth() {
    let l = layer();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("act_moon_m4_uppercitadel", None)))
        .joined();
    let m = s.mark();
    kill(&mut s, ("502EF696", 1, 35), true);
    let rc: Vec<serde_json::Value> = events(&s, m)
        .iter()
        .filter_map(|e| match e {
            WorldEvent::Custom { topic, data } if topic == "raid_complete" => {
                frontier_features::cosmo::custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        rc,
        [
            json!({"character_ids": [22, 24], "players": [], "raid": "CHAMBER OF FLIES", "phase": "crota", "boss": "CROTA"})
        ]
    );
    s.advance(35_000);
    assert_eq!(chains(&events(&s, m)), [(22, 41, 3.0), (24, 41, 3.0)]);
    // the return's arrival: start bubble 2 (handle 16), zone 767553F6, once
    let (start, line) = l.arrival(22, 41, 1_700_000_100.0);
    assert_eq!(start, Some((16, Some(0x7675_53F6))));
    assert_eq!(line.unwrap()["end"], "launched");
    assert_eq!(l.arrival(22, 41, 1_700_000_100.0).0, None);
}

fn boss_kills(ev: &[WorldEvent]) -> Vec<serde_json::Value> {
    ev.iter()
        .filter_map(|e| match e {
            WorldEvent::Custom { topic, data } if topic == "raid_boss_kill" => {
                frontier_features::cosmo::custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect()
}

/// KC-1: every phase's boss kill publishes raid_boss_kill once (a second kill of the slain boss does not), the last one with last true
#[test]
fn each_phase_boss_kill_publishes_raid_boss_kill_once() {
    let l = layer();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("moon_portal_2", None)))
        .joined();
    let m = s.mark();
    kill(&mut s, ("7AE7A451", 1, 4), false);
    assert!(
        boss_kills(&events(&s, m)).is_empty(),
        "a despawn is no kill"
    );
    kill(&mut s, ("7AE7A451", 1, 4), true);
    kill(&mut s, ("7AE7A451", 1, 4), true);
    assert_eq!(
        boss_kills(&events(&s, m)),
        [
            json!({"character_ids": [22, 24], "players": [], "raid": "CHAMBER OF FLIES", "phase": "phogoth", "boss": "PHOGOTH", "last": false})
        ]
    );
    let l = layer();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("act_moon_m4_uppercitadel", None)))
        .joined();
    let m = s.mark();
    kill(&mut s, ("502EF696", 1, 35), true);
    assert_eq!(
        boss_kills(&events(&s, m)),
        [
            json!({"character_ids": [22, 24], "players": [], "raid": "CHAMBER OF FLIES", "phase": "crota", "boss": "CROTA", "last": true})
        ]
    );
}

#[test]
fn darkness_wipe_restarts_once_and_relaunches_into_the_phase() {
    let l = layer();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("moon_portal_2", None)))
        .joined();
    let m = s.mark();
    let wipe = |s: &mut Scene, by: i64| {
        s.input(Input::Command(Command::Feature {
            name: "raid_wipe".into(),
            args: vec![json!({"account_ids": [21, 23], "by": by, "scenario": "moon_portal_2", "rule": "raid",
                              "members": 2, "delay_s": 6.0, "notice": ""})
            .to_string()],
        }));
    };
    wipe(&mut s, 21);
    s.advance(2_000);
    wipe(&mut s, 23);
    let what: Vec<LogValue> = s
        .logs("instance_beacon_raid_restart")
        .iter()
        .filter_map(|n| n.get("what").cloned())
        .collect();
    assert_eq!(
        what,
        [
            LogValue::S("restart".into()),
            LogValue::S("same_wipe".into())
        ]
    );
    s.advance(5_000);
    assert_eq!(chains(&events(&s, m)), [(22, 176, 3.0), (24, 176, 3.0)]);
}

#[test]
fn outside_a_raid_phase_darkness_is_told_at_the_first_join() {
    let l = layer();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(l.feature("moon_patrols_1", None)));
    let m = s.mark();
    s.join("A", MA, 21, 22);
    s.join("F", MF, 23, 24);
    assert_eq!(loops(&events(&s, m)), ["darkness_raid_done"]);
}

/// kind 6 from `who`: the squad row (generation 1, alive) of `slot`
fn squad_row(s: &mut Scene, who: &str, slot: (&str, u16, u16), alive: i64) {
    let row = SenseRow {
        slot: SlotKey {
            bundle: u32::from_str_radix(slot.0, 16).unwrap(),
            kind: slot.1,
            index: slot.2,
        },
        value: Record::st([(0, Record::int(1)), (0xC, Record::int(alive))]),
    };
    s.send(
        who,
        ClientMsg::Sense(Arc::new(SenseUpdate { rows: vec![row] })),
    );
}

fn phase_whats(s: &Scene) -> Vec<String> {
    s.logs("instance_beacon_raid_phase")
        .iter()
        .filter_map(|n| match n.get("what") {
            Some(LogValue::S(w)) => Some(w.clone()),
            _ => None,
        })
        .collect()
}

/// Y9 (A1 #9): instance_beacon_x360 `_vanish_check` "back": the boss squad at 0 alive with no claimed kill, and within vanish_s the
/// origin console's own squad row shows it alive again (a passing 0) -> nothing placed (before: a second Phogoth mid-fight).
#[test]
fn a_boss_back_within_vanish_s_is_not_placed_again() {
    let l = layer();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("moon_portal_2", None)))
        .joined();
    s.enter1("A", 8);
    let m = s.mark();
    kill(&mut s, ("7AE7A451", 1, 4), false);
    squad_row(&mut s, "A", ("7AE7A451", 1, 4), 1);
    s.advance(16_000);
    assert_eq!(phase_whats(&s), ["not_slain", "vanish_back"]);
    assert!(
        !loops(&events(&s, m)).iter().any(|c| c == "sandbox_ctl"),
        "no spawn: {:?}",
        loops(&events(&s, m))
    );
}

/// ... and a boss gone for good (still 0 on the origin console, alive only on another console's row) is placed again by the
/// bubble's holder (`vanish_replace`, the host's own `spawn 8 <slot> -`).
#[test]
fn a_boss_gone_for_good_is_placed_again() {
    let l = layer();
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("moon_portal_2", None)))
        .joined();
    s.enter1("A", 8);
    let m = s.mark();
    squad_row(&mut s, "A", ("7AE7A451", 1, 4), 0);
    squad_row(&mut s, "F", ("7AE7A451", 1, 4), 2);
    kill(&mut s, ("7AE7A451", 1, 4), false);
    s.advance(16_000);
    let w = phase_whats(&s);
    assert_eq!(w[..2], ["not_slain", "vanish_replace"], "{w:?}");
    assert!(
        loops(&events(&s, m)).iter().any(|c| c == "sandbox_ctl"),
        "the spawn on the holder: {:?}",
        loops(&events(&s, m))
    );
}
