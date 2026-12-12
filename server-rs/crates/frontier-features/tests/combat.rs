//! Combat on a real Instance: destiny_re's selftest `activity_host_kill_credit` and the checks of
//! server/research/run_kill_credit_replay.py (H87 / F780) on synthetic identities, plus the squad-row rules of
//! `_squad_changes` (death window, late claim, host change, holder only, cells wipe).

mod common;
use common::*;
use frontier_features::SlotList;
use frontier_instance::*;
use serde_json::{json, Value};

const SQUAD: &str = "D7F68DA0/1/35";

fn slots() -> SlotList {
    dump(json!([
        {"slot": 35, "bundle": "D7F68DA0", "type": 1, "index": 35, "bubble": 7, "auth": "8080071E", "sense": "80800357"},
        {"slot": 36, "bundle": "D7F68DA0", "type": 2, "index": 36, "bubble": 7, "auth": "80800868", "sense": "808005D9"}
    ]))
}

fn scene(extra: Value, solo: bool) -> Scene {
    let mut settings =
        json!({"ws_loot_tables": {"squad_kill": {"xp": 5}}, "ah_player_sensor": false});
    for (k, v) in extra.as_object().unwrap() {
        settings[k] = v.clone();
    }
    let mut setup = Setup::new("cosmo_patrols_1", settings, slots());
    if solo {
        setup = setup.solo();
    }
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 7);
    if !solo {
        s.join(2);
        s.enter(2, 7);
    }
    s
}

fn kill_loot(s: &Scene) -> Vec<(i64, Option<LootNonce>, bool, Option<SlotKey>)> {
    s.content()
        .into_iter()
        .filter_map(|e| match e {
            ContentEvent::Loot(LootEvent {
                character_id,
                source:
                    LootSource::SquadKill {
                        slot, unclaimed, ..
                    },
                nonce,
                ..
            }) => Some((character_id, nonce, unclaimed, slot)),
            _ => None,
        })
        .collect()
}

fn incident_loot(s: &Scene) -> Vec<i64> {
    s.content()
        .into_iter()
        .filter_map(|e| match e {
            ContentEvent::Loot(LootEvent {
                character_id,
                source: LootSource::Incident { .. },
                ..
            }) => Some(character_id),
            _ => None,
        })
        .collect()
}

/// check 2: M2's kill reported on M1's link (M1 holds the bubble), M1's squad row falls 3 -> 2: squad_kill to M2, without a
/// nonce; the incident's own loot event to M2 as well; nothing of the kill to M1.
#[test]
fn members_kill_goes_to_the_killer() {
    let mut s = scene(json!({}), false);
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.incident(1, kill(Some(102)));
    s.sense(1, vec![(sq, squad_sense(1, 2))]);
    assert_eq!(kill_loot(&s), vec![(102, None, false, Some(sq))]);
    assert_eq!(incident_loot(&s), vec![102]);
    let deaths = s.logs("ah_death");
    assert!(
        matches!(deaths[0].get("credit"), Some(LogValue::S(r)) if r.starts_with("the killer: member 1"))
    );
    // Y8: the Python's squad field is ["BUNDLE", type, index] (plan_t1's is_boss_death reads sq[:1] / sq[1:2])
    let Some(LogValue::J(sqj)) = deaths[0].get("squad") else {
        panic!("squad {:?}", deaths[0].get("squad"));
    };
    let want: Vec<serde_json::Value> = SQUAD
        .split('/')
        .enumerate()
        .map(|(i, p)| {
            if i == 0 {
                json!(p)
            } else {
                json!(p.parse::<i64>().unwrap())
            }
        })
        .collect();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(sqj).unwrap(),
        json!(want)
    );
}

/// check 3: M1's own kill: to M1, with M1's nonce (a drop at the kill).
#[test]
fn own_kill_keeps_the_nonce() {
    let mut s = scene(json!({}), false);
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(sq, squad_sense(1, 2))]);
    let l = kill_loot(&s);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].0, 101);
    assert!(l[0].1.is_some(), "the sender's own kill keeps its nonce");
}

/// check 4: ah_kill_credit = "sender": M2's kill goes to M1 (the old rule), with M1's nonce.
#[test]
fn sender_rule() {
    let mut s = scene(json!({"ah_kill_credit": "sender"}), false);
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.incident(1, kill(Some(102)));
    s.sense(1, vec![(sq, squad_sense(1, 2))]);
    let l = kill_loot(&s);
    assert_eq!((l[0].0, l[0].1.is_some()), (101, true));
}

/// checks 5 + 6 and the selftest's non-member / AI cases: solo, a killer who is no member, an AI kill: the sender's.
#[test]
fn solo_non_member_and_ai_stay_the_senders() {
    for (solo, attacker) in [(true, Some(102)), (false, Some(999)), (false, None)] {
        let mut s = scene(json!({}), solo);
        let sq = key(SQUAD);
        s.sense(1, vec![(sq, squad_sense(1, 3))]);
        s.incident(1, kill(attacker));
        s.sense(1, vec![(sq, squad_sense(1, 2))]);
        let l = kill_loot(&s);
        assert_eq!(
            (l[0].0, l[0].1.is_some()),
            (101, true),
            "solo {solo} attacker {attacker:?}"
        );
    }
}

/// check 7: no squad row within ah_death_window: the unclaimed kill still rolls (for M2), and a fall within
/// ah_late_claim_window is tied to it without a second roll.
#[test]
fn unclaimed_kill_rolls_and_late_fall_is_tied() {
    let mut s = scene(json!({}), false);
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.incident(1, kill(Some(102)));
    s.advance(1500);
    assert_eq!(kill_loot(&s), vec![(102, None, true, None)]);
    s.sense(1, vec![(sq, squad_sense(1, 2))]);
    assert_eq!(kill_loot(&s).len(), 1, "no second roll");
    let late = s.logs("ah_death");
    assert!(late
        .iter()
        .any(|n| n.get("late") == Some(&LogValue::B(true))));
}

/// R84: a fall with no kill incident is no kill of the player's (no loot), but the squad events still fire for the script.
#[test]
fn unattributed_fall_rolls_nothing() {
    let mut s = scene(json!({}), false);
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.sense(1, vec![(sq, squad_sense(1, 2))]);
    assert!(kill_loot(&s).is_empty());
}

/// Only the console that holds the squad's bubble simulates it: M2's rows for it (M1 holds 7) are ignored.
#[test]
fn non_holder_rows_ignored() {
    let mut s = scene(json!({}), false);
    let sq = key(SQUAD);
    s.sense(2, vec![(sq, squad_sense(1, 3))]);
    s.incident(2, kill(Some(102)));
    s.sense(2, vec![(sq, squad_sense(1, 2))]);
    assert!(kill_loot(&s).is_empty());
    s.advance(1500);
    let l = kill_loot(&s);
    assert_eq!(
        (l.len(), l[0].0, l[0].2),
        (1, 102, true),
        "the incident expired unclaimed and still rolled"
    );
}

/// A host's own order (a new generation in a placement row, fewer units) explains the fall that follows: no kill.
#[test]
fn host_change_is_no_kill() {
    let mut s = scene(
        json!({"ah_script": [
            {"name": "place", "on": {"event": "bubble", "bubble": 7}, "delay": 0.1,
             "rows": [{"slot": {"bundle": "D7F68DA0", "type": 1, "index": 35}, "auth": "8080071E", "has_sense": true,
                       "value": {"0x2C": {"0": 1, "4": [3]}, "0x44": 1}}]},
            {"name": "fewer", "on": {"event": "beat", "name": "place"}, "delay": 1.0,
             "rows": [{"slot": {"bundle": "D7F68DA0", "type": 1, "index": 35}, "auth": "8080071E", "has_sense": true,
                       "value": {"0x2C": {"0": 1, "4": [1]}, "0x44": 1}}]}]}),
        true,
    );
    let sq = key(SQUAD);
    s.advance(200);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.advance(1000);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(sq, squad_sense(1, 1))]);
    // an incident claims the fall: a kill even after the host's change (the incident decides, run 024929Z-play)
    assert_eq!(kill_loot(&s).len(), 1);
    // a second fall without an incident inside the host-change window: the host's own
    let mut s2 = scene(
        json!({"ah_script": [
            {"name": "place", "on": {"event": "bubble", "bubble": 7}, "delay": 0.1,
             "rows": [{"slot": {"bundle": "D7F68DA0", "type": 1, "index": 35}, "auth": "8080071E", "has_sense": true,
                       "value": {"0x2C": {"0": 1, "4": [3]}, "0x44": 1}}]},
            {"name": "fewer", "on": {"event": "beat", "name": "place"}, "delay": 1.0,
             "rows": [{"slot": {"bundle": "D7F68DA0", "type": 1, "index": 35}, "auth": "8080071E", "has_sense": true,
                       "value": {"0x2C": {"0": 1, "4": [1]}, "0x44": 1}}]},
            {"name": "on_kill", "on": {"event": "squad_kill", "slot": SQUAD}, "delay": 0, "rows": []}]}),
        true,
    );
    s2.advance(200);
    s2.sense(1, vec![(sq, squad_sense(1, 3))]);
    s2.advance(1000);
    s2.sense(1, vec![(sq, squad_sense(1, 1))]);
    s2.advance(10);
    assert_eq!(
        s2.fired(),
        vec!["place", "fewer"],
        "a host change raises no squad_kill"
    );
    // and a real kill afterwards does
    s2.incident(1, kill(Some(101)));
    s2.sense(1, vec![(sq, squad_sense(1, 0))]);
    s2.advance(10);
    assert_eq!(s2.fired(), vec!["place", "fewer", "on_kill"]);
}

/// M5 (W5): a squad the client never counts (no +0xC) is wiped when as many units are lost as the host asked for.
#[test]
fn cells_wipe_without_an_alive_count() {
    let mut s = scene(
        json!({"ah_script": [
            {"name": "place", "on": {"event": "bubble", "bubble": 7}, "delay": 0.1,
             "rows": [{"slot": {"bundle": "D7F68DA0", "type": 1, "index": 35}, "auth": "8080071E", "has_sense": true,
                       "value": {"0x2C": {"0": 2, "4": [1, 1]}, "0x44": 1}}]},
            {"name": "boss_dead", "on": {"event": "squad_wiped", "slot": SQUAD}, "delay": 0, "rows": []}]}),
        true,
    );
    s.advance(200);
    let sq = key(SQUAD);
    let lost = |a: i64, b: i64| {
        Record::st([
            (0, Record::int(1)),
            (
                0x18,
                Record::st([(
                    4,
                    Record::List(vec![Some(Record::int(a)), Some(Record::int(b))]),
                )]),
            ),
        ])
    };
    s.sense(1, vec![(sq, lost(1, 0))]);
    s.advance(10);
    assert_eq!(s.fired(), vec!["place"]);
    s.sense(1, vec![(sq, lost(1, 1))]);
    s.advance(10);
    assert_eq!(s.fired(), vec!["place", "boss_dead"]);
}

/// SP4 ah_loot_share: the kill names the other members as share candidates (bubble / instance).
#[test]
fn loot_share_candidates() {
    let mut s = scene(json!({"ah_loot_share": true}), false);
    let sq = key(SQUAD);
    s.sense(1, vec![(sq, squad_sense(1, 3))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(sq, squad_sense(1, 2))]);
    let share = s.content().into_iter().find_map(|e| match e {
        ContentEvent::Loot(LootEvent {
            source: LootSource::SquadKill { .. },
            share,
            ..
        }) => share,
        _ => None,
    });
    let share = share.expect("a share");
    assert_eq!(share.scope, ShareScope::Bubble);
    assert_eq!(share.bubble, Some(7));
    assert_eq!(share.bubble_members, vec![102]);
    assert_eq!(share.instance_members, vec![102]);
}

/// X2's FR2 request: `activityhost.unit_label` (python3: _fnv1("fallen_vandal_major") = hash, unit_label -> label, race, major).
#[test]
fn unit_label_as_the_python() {
    use frontier_features::combat::{fnv1, unit_label};
    let h = fnv1("fallen_vandal_major");
    assert_eq!(h, 0x21E8_8E7A, "python3 activityhost._fnv1");
    assert_eq!(
        unit_label(h),
        Some((
            "fallen_vandal_major".to_string(),
            Some("fallen"),
            Some(true)
        ))
    );
    assert_eq!(
        unit_label(fnv1("taken_thrall")).map(|l| (l.1, l.2)),
        Some((None, None))
    );
    assert_eq!(unit_label(0x811C_9DC5), None, "a player's hash is no unit");
}
