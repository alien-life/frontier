//! Port of destiny_re/server/tests/test_bubble_authority.py (16 tests): authority rows of a shared instance when its members move
//! between bubbles (XeniaDestiny research/admin/NOTES_BA.md). Each test names the Python test it mirrors.

mod common;
use common::*;
use frontier_instance::*;

fn legacy() -> Scene {
    Scene::new(InstanceConfig::default())
}

// ---- TransferAuthority ----

#[test]
fn first_member_in_a_bubble_holds_it_the_second_is_a_physics_client() {
    let mut s = legacy();
    s.enter1("A", 7);
    s.enter1("F", 7);
    assert_eq!(s.rows()[&7], (Some(MA), 1));
    assert_eq!(s.rows()[&64], (Some(MA), 1));
    let snap = snapshots(&s.sent("F", 0));
    assert!(
        !snap.is_empty() && snap.last().unwrap().promote.is_empty(),
        "F's snapshot promotes nothing: {snap:?}"
    );
}

#[test]
fn a_proximity_transfer_changes_no_row() {
    let mut s = legacy();
    s.enter1("A", 7);
    s.enter1("F", 7);
    let before = s.rows();
    let mark = s.mark();
    s.k21("A", 104, Some(56), 3, 2);
    s.k21("A", 104, Some(56), 3, 3);
    s.k21("A", 104, Some(56), 3, 2);
    assert_eq!(s.rows(), before);
    assert!(authority_updates(&s.sent("F", mark)).is_empty());
}

#[test]
fn holder_moves_on_bubble_handed_to_the_member_left_there() {
    let mut s = legacy();
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("A", 13, Some(7), 3, Some(7));
    assert_eq!(s.rows()[&13], (Some(MA), 1));
    assert_eq!(
        s.rows()[&7],
        (Some(MF), 2),
        "bubble 7 to F with sequence + 1"
    );
    let upd = authority_updates(&s.sent("F", 0));
    assert!(
        upd.last().is_some_and(|u| u.promote.contains(&7)),
        "F's own update promotes 7: {upd:?}"
    );
}

#[test]
fn return_to_a_bubble_another_member_holds_leaves_it_with_that_member() {
    let mut s = legacy();
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("A", 13, Some(7), 3, Some(7));
    s.enter("A", 7, Some(13), 4, Some(13));
    assert_eq!(s.rows()[&7].0, Some(MF), "F keeps bubble 7");
    assert_eq!(s.rows()[&13].0, None, "bubble 13 released: nobody is there");
}

// ---- HandoffEntities ----

fn handoff_scene(mode: SharedClaims) -> Scene {
    let mut s = Scene::new(InstanceConfig {
        shared_claims: mode,
        ..InstanceConfig::default()
    });
    s.enter1("A", 7);
    s.enter1("F", 7);
    s
}

fn handoff_purges(s: &Scene, who: &str, mark: usize) -> Vec<(PurgeWhy, u8, u32)> {
    purges(&s.sent(who, mark))
        .into_iter()
        .filter(|p| p.0 == PurgeWhy::Handoff)
        .collect()
}

#[test]
fn default_leaves_the_entities_alone() {
    let mut s = handoff_scene(SharedClaims::SoloBubble);
    s.enter("A", 6, Some(7), 3, Some(7));
    assert!(handoff_purges(&s, "F", 0).is_empty());
    assert!(claims(&s.sent("A", 0)).is_empty());
    assert!(s
        .logs("ah_entity_claim")
        .iter()
        .any(|n| n.get("skipped") == Some(&LogValue::B(true))));
}

#[test]
fn handoff_claims_on_the_leaver_and_purges_on_the_member_left_there() {
    let mut s = handoff_scene(SharedClaims::Handoff);
    let epoch_f = s.epoch("F");
    let mark = s.mark();
    s.enter("A", 6, Some(7), 3, Some(7)); // 32 for 7 with entities 40-59, then the refresh naming 6
    let c = claims(&s.sent("A", mark));
    assert!(
        !c.is_empty(),
        "the leaver gets its claim (as in single player)"
    );
    assert_eq!(c.last().unwrap().3, "40-59");
    let p = handoff_purges(&s, "F", mark);
    assert_eq!(p.len(), 1, "one purge to the member left in bubble 7");
    assert_eq!(p[0].2, 20);
    assert_eq!(
        p[0].1,
        epoch_f.wrapping_add(1),
        "the member's own entity epoch + 1"
    );
    assert_eq!(s.epoch("F"), epoch_f.wrapping_add(1));
    let order: Vec<&str> = steps(&s.sent("F", mark))
        .into_iter()
        .filter(|x| *x == "purge_handoff" || *x == "authority_update")
        .collect();
    assert_eq!(
        &order[..2],
        &["purge_handoff", "authority_update"],
        "the purge goes out before F is promoted for 7"
    );
    assert_eq!(
        s.rows()[&7],
        (Some(MF), 2),
        "authority as before: bubble 7 to F"
    );
}

#[test]
fn handoff_without_anybody_left_is_the_single_player_claim() {
    let mut s = Scene::new(InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        ..InstanceConfig::default()
    });
    s.enter1("A", 7);
    s.enter1("F", 13);
    s.enter("A", 6, Some(7), 3, Some(7));
    assert!(
        handoff_purges(&s, "F", 0).is_empty(),
        "F is not in bubble 7: nothing to purge there"
    );
    assert!(!claims(&s.sent("A", 0)).is_empty());
}

#[test]
fn a_second_purge_counts_the_epoch_up_again() {
    let mut s = handoff_scene(SharedClaims::Handoff);
    let e0 = s.epoch("F");
    s.enter("A", 6, Some(7), 3, Some(7));
    s.enter("A", 7, Some(6), 4, Some(6)); // back (F holds 7 now): nobody in 6, no purge on F
    s.enter("A", 6, Some(7), 5, Some(7)); // A gives up 7 again while F is there
    let seqs: Vec<u8> = handoff_purges(&s, "F", 0).iter().map(|p| p.1).collect();
    assert_eq!(seqs, vec![e0.wrapping_add(1), e0.wrapping_add(2)]);
}

// ---- SimulationMasks ----

fn masks_to(s: &Scene, who: &str, mark: usize) -> Vec<[u32; 3]> {
    memberships(&s.sent(who, mark))
        .iter()
        .map(|m| m.masks)
        .collect()
}

#[test]
fn default_masks_name_every_member() {
    let mut s = legacy();
    s.enter1("A", 7);
    s.enter1("F", 7);
    let mark = s.mark();
    s.enter("A", 6, Some(7), 3, Some(7));
    let m = masks_to(&s, "F", mark);
    assert!(!m.is_empty());
    assert!(m.iter().all(|x| *x == [3, 3, 3]), "{m:?}");
}

#[test]
fn bubble_masks_follow_the_members_bubbles() {
    let mut s = Scene::new(InstanceConfig {
        sim_mask: ScenarioScoped::On,
        ..InstanceConfig::default()
    });
    s.enter1("A", 7);
    s.enter1("F", 7);
    let mark = s.mark();
    s.enter("A", 6, Some(7), 3, Some(7)); // A leaves: F's simulation masks drop A
    assert_eq!(*masks_to(&s, "F", mark).last().unwrap(), [2, 3, 2]);
    let mark = s.mark();
    s.enter("A", 7, Some(6), 4, Some(6)); // A comes back: F's masks name A again
    assert_eq!(*masks_to(&s, "F", mark).last().unwrap(), [3, 3, 3]);
}

#[test]
fn scenario_list_limits_the_mode() {
    for (names, expect) in [
        (vec!["cosmo_patrols_1"], [2, 3, 2]),
        (vec!["city_tower_default1"], [3, 3, 3]),
    ] {
        let only = ScenarioScoped::Only(names.iter().map(|n| n.to_string()).collect());
        let mut s = Scene::new(InstanceConfig {
            sim_mask: only,
            ..InstanceConfig::default()
        });
        s.enter1("A", 7);
        s.enter1("F", 7);
        let mark = s.mark();
        s.enter("A", 6, Some(7), 3, Some(7));
        assert_eq!(
            *masks_to(&s, "F", mark).last().unwrap(),
            expect,
            "scenario list {names:?}"
        );
    }
}

// ---- HeirGuard ----

fn guard_scene(guard: bool) -> Scene {
    let mut s = Scene::new(InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        heir_guard: guard,
        ..InstanceConfig::default()
    });
    s.enter1("A", 7);
    s.enter1("F", 7);
    s
}

/// the beacon set bft7's order: both report the transfer (sub-stage 4), the host enters first (32 for 7, then the 17), then Alice
/// (17, no 32). 13 (handle 104) stands in for bft7's bubble 15.
fn bft7(s: &mut Scene) -> usize {
    let mark = s.mark();
    s.k21("A", 104, Some(56), 3, 4);
    s.k21("F", 104, Some(56), 3, 4);
    s.k32("A", 7);
    s.k17("A", 13);
    s.k21("A", -1, Some(104), 3, 5);
    s.k17("F", 13);
    s.k21("F", -1, Some(104), 3, 5);
    mark
}

#[test]
fn bft7_as_today_alice_is_promoted_then_loses_7_without_a_promote_bit() {
    let mut s = guard_scene(false);
    let mark = bft7(&mut s);
    let sent = s.sent("F", mark);
    assert!(
        authority_updates(&sent)
            .iter()
            .any(|u| u.promote.contains(&7)),
        "flag off: Alice is promoted for 7 while mid-transfer"
    );
    let snap: Vec<Snapshot> = snapshots(&sent)
        .into_iter()
        .filter(|x| x.bubble == Some(13))
        .collect();
    let last = snap.last().expect("F's snapshot for 13");
    assert!(
        !last.promote.contains(&7) && last.released.is_empty(),
        "flag off: her own snapshot releases 7 without a promote bit"
    );
    assert_eq!(s.rows()[&7].0, None);
}

#[test]
fn bft7_with_the_guard_no_mid_transfer_heir() {
    let mut s = guard_scene(true);
    let mark = bft7(&mut s);
    let sent = s.sent("F", mark);
    let promoted = authority_updates(&sent)
        .iter()
        .any(|u| u.promote.contains(&7))
        || snapshots(&sent).iter().any(|x| x.promote.contains(&7));
    assert!(!promoted, "Alice is never promoted for 7");
    assert_eq!(
        s.rows()[&7].0,
        None,
        "bubble 7 released when its holder left with nobody staying"
    );
    assert_eq!(s.rows()[&13].0, Some(MA));
}

#[test]
fn a_row_taken_without_abdicate_goes_back_as_a_real_release() {
    let mut s = guard_scene(true);
    s.enter("A", 6, Some(7), 3, Some(7)); // A leaves 7 the normal way: F (staying) takes 7
    assert_eq!(s.rows()[&7].0, Some(MF));
    let mark = s.mark();
    s.k21("F", 104, Some(56), 2, 4); // F is ordered to 13 and never sends a 32 for 7
    s.k17("F", 13);
    let snap: Vec<Snapshot> = snapshots(&s.sent("F", mark))
        .into_iter()
        .filter(|x| x.bubble == Some(13))
        .collect();
    let last = snap.last().expect("F's snapshot for 13");
    assert_eq!(
        last.released.iter().map(|r| r.0).collect::<Vec<_>>(),
        vec![7],
        "7 goes to F as a real release"
    );
    assert!(last.promote.contains(&7), "with its promote bit");
    let row7 = last.table.iter().find(|e| e.0 == 7).unwrap().1;
    assert!(row7.release && row7.machine.is_none());
    assert_eq!(s.rows()[&7].0, None);
}

#[test]
fn abdicate_means_no_release_row() {
    let mut s = guard_scene(true);
    s.enter("A", 6, Some(7), 3, Some(7));
    let mark = s.mark();
    s.enter("F", 13, Some(7), 2, Some(7)); // F gives 7 up itself (kind 32): nothing to release
    let snap: Vec<Snapshot> = snapshots(&s.sent("F", mark))
        .into_iter()
        .filter(|x| x.bubble == Some(13))
        .collect();
    assert!(snap.last().is_some_and(|x| x.released.is_empty()));
}

#[test]
fn guard_keeps_the_normal_handoff() {
    let mut s = guard_scene(true);
    s.enter("A", 6, Some(7), 3, Some(7));
    assert_eq!(
        s.rows()[&7],
        (Some(MF), 2),
        "the member staying in 7 still takes it over"
    );
    let upd = authority_updates(&s.sent("F", 0));
    assert!(upd.last().is_some_and(|u| u.promote.contains(&7)));
}
