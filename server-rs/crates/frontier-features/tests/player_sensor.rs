//! G1 07:35Z (gate_x1e / gate_x2f s007 t00040 kind-5 #0, slot 4786C0E0/12/5): activityhost._row_entries gives the OTHER members' player
//! sensor rows their character and instance bubble, while the receiving link's own row keeps "$player_id" / "$bubble" = the bubble of
//! the update. A shared instance's first snapshot of bubble 7 must carry bubble 7 in the receiver's own row (Rust had -1).

mod common;

use common::*;
use frontier_instance::*;
use serde_json::json;

#[test]
fn own_player_sensor_row_has_the_snapshot_bubble() {
    let mut setup = Setup::new(
        "cosmo_patrols_1",
        json!({"ah_player_sensor": {"when": "snapshot"}}),
        dump(json!([
            {"slot": 1, "bundle": "4786C0E0", "type": 12, "index": 5, "bubble": -1, "auth": "808022A5", "sense": null},
            {"slot": 2, "bundle": "4786C0E0", "type": 12, "index": 6, "bubble": -1, "auth": "808022A5", "sense": null}
        ])),
    );
    setup.cfg.mode = Mode::Shared;
    let mut s = setup.build();
    s.join(1);
    s.join(2);
    let m = s.mark();
    s.enter(2, 7);
    s.advance(100);
    let snaps = s.snapshots(2, m);
    let snap = snaps
        .into_iter()
        .find(|s| s.bubble == Some(7))
        .expect("a snapshot");
    let own = snap
        .rows
        .iter()
        .find(|r| r.slot.index == 6)
        .expect("member 2's own sensor row (nth 0 + index 1)");
    let RowBody::Value(v) = &own.body else {
        panic!()
    };
    assert_eq!(v.int_at(&[0, 0]), Some(7), "{v:?}");
    let other = snap
        .rows
        .iter()
        .find(|r| r.slot.index == 5)
        .expect("member 1's row");
    let RowBody::Value(v) = &other.body else {
        panic!()
    };
    assert_eq!(
        v.int_at(&[0, 0]),
        Some(-1),
        "member 1 has no bubble yet: {v:?}"
    );
}

/// X9 (G1 08:55Z, replay_runs/g1b_k16 s003 t00421 / s002 t00422 and g1b_k8 s002 t00016): the Python's player sensor rows of a
/// joiner, in order, when a member already in has had a real snapshot (g1b_k8, Python server log 128.8-132.3 s):
/// 1. at the join, `_timed_rows` "late": member 1's engine finds the new entry ah_player_sensor[2] (the joiner's character, bubble
///    -1) in no snapshot and sends it to EVERY member, the joiner included (t624, "entry added after the snapshot");
/// 2. the joiner's FIRST snapshot of any kind - here the waited start-bubble one (ah_snapshot_wait, not an entry) - sends its own
///    row to the others with "$bubble" = that snapshot's bubble (t653 bubble 14; g1b_k16 t861: Rust had sent it only at the
///    joiner's real entry, 912, bubble 3);
/// 3. the joiner's real entry changes its instance bubble, so member 1's entry for it is new again: late, to every member.
#[test]
fn joiner_rows_join_waited_snapshot_entry() {
    let mut setup = Setup::new(
        "cosmo_patrols_1",
        json!({"ah_player_sensor": {"when": "snapshot"}}),
        dump(json!([
            {"slot": 1, "bundle": "4786C0E0", "type": 12, "index": 5, "bubble": -1, "auth": "808022A5", "sense": null},
            {"slot": 2, "bundle": "4786C0E0", "type": 12, "index": 6, "bubble": -1, "auth": "808022A5", "sense": null}
        ])),
    );
    setup.cfg.mode = Mode::Shared;
    setup.cfg.snapshot_wait_ms = 3000;
    setup.start_bubble = 14 << 3;
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 3);
    s.advance(100);
    let bubble_of = |rows: &[(Millis, Vec<SensorRow>)]| -> Vec<(u16, Option<i64>, Option<i64>)> {
        rows.iter()
            .flat_map(|(_, r)| r.iter())
            .map(|r| {
                let RowBody::Value(v) = &r.body else { panic!() };
                (r.slot.index, v.int_at(&[0, 0]), v.int_at(&[0x18, 0]))
            })
            .collect()
    };
    // 1. the join
    let m0 = s.mark();
    s.join(2);
    s.advance(10);
    assert_eq!(
        bubble_of(&s.feature_rows(1, m0)),
        vec![(6, Some(-1), Some(102))]
    );
    assert_eq!(
        bubble_of(&s.feature_rows(2, m0)),
        vec![(6, Some(-1), Some(102))]
    );
    // 2. the joiner's refresh before it is in a bubble: withheld, then the start bubble's snapshot after the wait
    let m = s.mark();
    s.send(2, ClientMsg::Refresh { bubble: -1 });
    s.advance(2900);
    assert!(
        s.feature_rows(1, m).is_empty(),
        "nothing before the wait runs out"
    );
    s.advance(200);
    let waited: Vec<Snapshot> = s.snapshots(2, m);
    assert_eq!(waited.len(), 1, "the waited snapshot");
    assert_eq!(waited[0].bubble, Some(14));
    assert!(!waited[0].entry);
    assert_eq!(
        bubble_of(&s.feature_rows(1, m)),
        vec![(6, Some(14), Some(102))]
    );
    assert!(s.feature_rows(2, m).is_empty(), "to the others only");
    // 3. its real entry: the joiner's row with its new bubble, late, to both
    let m2 = s.mark();
    s.enter(2, 3);
    s.advance(100);
    assert_eq!(
        bubble_of(&s.feature_rows(1, m2)),
        vec![(6, Some(3), Some(102))]
    );
    assert_eq!(
        bubble_of(&s.feature_rows(2, m2)),
        vec![(6, Some(3), Some(102))]
    );
}

/// X9 (g1b_k16): with no member that has had a real snapshot (the members already in have only their waited snapshots), no
/// engine sends late rows: the joiner's row goes out only with its first snapshot (Python t861, the only row in that window).
#[test]
fn no_late_rows_without_a_real_snapshot() {
    let mut setup = Setup::new(
        "cosmo_patrols_1",
        json!({"ah_player_sensor": {"when": "snapshot"}}),
        dump(json!([
            {"slot": 1, "bundle": "4786C0E0", "type": 12, "index": 5, "bubble": -1, "auth": "808022A5", "sense": null},
            {"slot": 2, "bundle": "4786C0E0", "type": 12, "index": 6, "bubble": -1, "auth": "808022A5", "sense": null}
        ])),
    );
    setup.cfg.mode = Mode::Shared;
    setup.cfg.snapshot_wait_ms = 3000;
    setup.start_bubble = 14 << 3;
    let mut s = setup.build();
    s.join(1);
    s.send(1, ClientMsg::Refresh { bubble: -1 });
    s.advance(3100);
    let m = s.mark();
    s.join(2);
    s.send(2, ClientMsg::Refresh { bubble: -1 });
    s.advance(3100);
    let rows = s.feature_rows(1, m);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(s.feature_rows(2, m).is_empty());
}
