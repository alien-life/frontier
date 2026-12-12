//! Port of destiny_re/server/tests/test_bubble_protocol.py (44 tests; the 6 placement tests SharedReplace / ReplaceGeneration
//! are in tests/features.rs, run through the placements test feature): the bubble transfer protocol of
//! XeniaDestiny/research/mp360/BUBBLE_PROTOCOL.md (transfer orders T1-T5, leaver purge L1 / H2 / H6, levelling E2, A1b).

mod common;
use common::*;
use frontier_instance::*;

const B13: i32 = 13 << 3;

/// 0x35BFEC as executed in run_transfer_order_code.py (test_bubble_protocol.py OrderMachine)
#[derive(Default)]
struct OrderMachine {
    stage: u8,
    done: bool,
}

impl OrderMachine {
    fn frame(&mut self, state: u8, arrived: bool) {
        if self.stage == 0 && (state == 1 || state == 2) && !self.done {
            self.stage = 1;
        } else if self.stage == 1 {
            self.stage = 2;
        } else if self.stage == 2 && arrived {
            self.stage = 3;
        } else if self.stage == 3 && state == 3 {
            self.stage = 0;
            self.done = true;
        }
    }
}

fn last_state(s: &Scene, mark: usize) -> u8 {
    *order_states(&s.sent("F", mark)).last().unwrap_or(&0)
}

// ---- TransferOrderPerMember ----

fn order_scene(cfg: InstanceConfig) -> (Scene, OrderMachine, Vec<u8>) {
    let mut s = Scene::new(cfg);
    s.enter1("A", 7);
    s.enter1("F", 7);
    let mark = s.mark();
    s.start_order("A", 13);
    let mut m = OrderMachine::default();
    m.frame(last_state(&s, mark), false);
    m.frame(last_state(&s, mark), false);
    s.arrive("A", B13); // the host's arrival: its link's order to state 3 (relayed or not)
    s.k17("F", 13); // the guest's own refresh in the same burst (pf3s2: gen 23 right after gen 22)
    m.frame(last_state(&s, mark), true); // the guest's console arrives: stage 3
    s.arrive("F", B13);
    for _ in 0..3 {
        m.frame(last_state(&s, mark), true);
    }
    let states = order_states(&s.sent("F", mark));
    (s, m, states)
}

fn per_member() -> InstanceConfig {
    InstanceConfig {
        transfer_per_member: true,
        ..InstanceConfig::default()
    }
}

#[test]
fn legacy_the_guest_never_sees_its_state_3() {
    let (s, m, states) = order_scene(InstanceConfig::default());
    assert!(
        !m.done,
        "legacy: the guest's order machine stays at stage 3 (the strike 0x4c): {states:?}"
    );
    assert!(
        s.order("F").is_none(),
        "legacy: the guest's link holds no order of its own"
    );
}

#[test]
fn per_member_the_guest_gets_its_own_state_3() {
    let (s, m, states) = order_scene(per_member());
    assert!(
        m.done,
        "per member: the guest's order machine finishes: {states:?}"
    );
    assert_eq!(states[0], 1);
    let first3 = states.iter().position(|x| *x == 3).unwrap();
    assert!(
        !states[..first3].contains(&0),
        "no membership before the guest's state 3 clears its order: {states:?}"
    );
    assert_eq!(s.order("F").unwrap().state, 3);
    assert_eq!(
        s.order("F").unwrap().sync,
        s.order("A").unwrap().sync,
        "one order, one sync byte for every member"
    );
}

#[test]
fn per_member_settles_each_console_on_its_own_timer() {
    let (mut s, _m, _states) = order_scene(per_member());
    s.advance(10_000); // (the settle time has passed: each member's own timer)
    assert!(s.order("A").is_none());
    assert!(s.order("F").is_none());
}

#[test]
fn an_order_without_an_arrival_report_goes_to_state_3_before_the_clients_120_s() {
    let mut s = Scene::new(InstanceConfig {
        transfer_arrival_limit_ms: Some(100_000),
        ..per_member()
    });
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.start_order("A", 13);
    let mark = s.mark();
    s.advance(99_000);
    assert_eq!(s.order("F").unwrap().state, 1, "not before the limit");
    s.advance(1_100); // (F's console never reported its arrival)
    assert_eq!(s.order("F").unwrap().state, 3);
    assert!(order_states(&s.sent("F", mark)).contains(&3));
    // (the Python ticked F's link only, so A's order stayed at 1 there; here A's own limit runs on A's own timer)
}

#[test]
fn scope_member_orders_only_that_console() {
    let mut s = Scene::new(InstanceConfig {
        transfer_scope: TransferScope::Member,
        ..per_member()
    });
    s.enter1("A", 7);
    s.enter1("F", 7);
    let mark = s.mark();
    s.start_order("A", 13);
    assert!(s.order("A").is_some());
    assert!(s.order("F").is_none());
    assert!(
        !order_states(&s.sent("F", mark)).contains(&1),
        "F is not ordered (BT1's solo walks: S3)"
    );
}

#[test]
fn a_targeted_order_keeps_its_targets_and_shares_one_sync() {
    let mut s = Scene::new(per_member());
    s.enter1("A", 7);
    s.enter1("F", 7);
    let spec = TransferSpec {
        bubble: 13,
        zone: None,
        targets: OrderTargets::All,
        targeted: true,
        delay_ms: 5000,
        settle_ms: None,
    };
    s.input(Input::Command(Command::Transfer(spec)));
    let qa = s.inst.core().pending_orders(link("A"));
    let qf = s.inst.core().pending_orders(link("F"));
    assert_eq!((qa.len(), qf.len()), (1, 1));
    assert_eq!(qa[0].1, qf[0].1, "one sync");
    assert!(qa[0].1.is_some());
}

#[test]
fn leaver_membership_carries_each_receivers_order_not_the_leavers() {
    let mut s = Scene::new(per_member());
    s.enter1("A", 7);
    s.enter1("F", 7);
    // A alone is ordered (the Python cleared F's copy by hand); A, still ordered, leaves
    let spec = TransferSpec {
        bubble: 13,
        zone: None,
        targets: OrderTargets::Links(vec![link("A")]),
        targeted: true,
        delay_ms: 0,
        settle_ms: None,
    };
    s.input(Input::Command(Command::Transfer(spec)));
    assert_eq!(s.order("A").unwrap().state, 1);
    let mark = s.mark();
    s.close("A");
    assert_eq!(
        order_states(&s.sent("F", mark)),
        vec![0],
        "the leave membership names F's order (none), not A's state 1"
    );
}

// ---- LeaverPurge (BT2-L1, direct) ----

fn leave_scene(cfg: InstanceConfig) -> (Scene, Console, usize) {
    let mut s = Scene::new(cfg);
    let mut f = Console::new("F");
    s.enter1("A", 7);
    s.enter1("F", 7);
    f.take(&mut s);
    let mark = s.mark();
    s.close("A");
    f.take(&mut s);
    (s, f, mark)
}

fn leaver_purges(s: &Scene, mark: usize) -> Vec<(PurgeWhy, u8, u32)> {
    purges(&s.sent("F", mark))
        .into_iter()
        .filter(|p| matches!(p.0, PurgeWhy::Leaver { .. }))
        .collect()
}

fn direct() -> InstanceConfig {
    InstanceConfig {
        leaver_purge: true,
        leaver_purge_mode: LeaverPurgeMode::Direct,
        ..InstanceConfig::default()
    }
}

#[test]
fn off_nothing_is_purged() {
    let (s, _f, mark) = leave_scene(InstanceConfig::default());
    assert!(leaver_purges(&s, mark).is_empty());
}

#[test]
fn on_the_leavers_indices_are_purged_on_the_member_still_there() {
    let (s, f, mark) = leave_scene(direct());
    let p = leaver_purges(&s, mark);
    assert_eq!(p.len(), 1);
    assert_eq!(
        p[0].2, 4096,
        "member 0's slice (ah_entity_slots_per_member 4096)"
    );
    assert!(f.halts.is_empty(), "{:?}", f.halts);
    assert_eq!(f.s, 2);
    assert_eq!(s.rows()[&7].0, Some(MF), "F holds 7 after the leave");
    let st = steps(&s.sent("F", 0));
    let purge = st.iter().position(|x| *x == "purge_leaver").unwrap();
    let last_upd = st.iter().rposition(|x| *x == "authority_update").unwrap();
    assert!(
        purge < last_upd,
        "the purge comes before the heir's promote"
    );
}

#[test]
fn pool_scheme_purges_exactly_the_leavers_lease() {
    let (s, f, mark) = leave_scene(InstanceConfig {
        index_scheme: IndexScheme::Pool {
            join_grant: 500,
            quarantine_ms: 300_000,
        },
        ..direct()
    });
    assert_eq!(leaver_purges(&s, mark)[0].2, 500);
    assert!(f.halts.is_empty());
}

// ---- LeaverPurgeHandshake (CRASH-P2) ----

fn handshake(extra: impl FnOnce(InstanceConfig) -> InstanceConfig) -> (Scene, Console, usize) {
    leave_scene(extra(InstanceConfig {
        leaver_purge: true,
        ..InstanceConfig::default()
    }))
}

fn pool(c: InstanceConfig) -> InstanceConfig {
    InstanceConfig {
        index_scheme: IndexScheme::Pool {
            join_grant: 500,
            quarantine_ms: 300_000,
        },
        ..c
    }
}

#[test]
fn the_leave_burst_carries_no_purge_and_no_claim() {
    let (s, _f, mark) = handshake(|c| c);
    let st = steps(&s.sent("F", mark));
    assert!(st.contains(&"membership"));
    assert!(st.contains(&"authority_update"));
    assert!(
        !st.iter()
            .any(|x| *x == "purge_leaver" || *x == "claim_leaver"),
        "{st:?}"
    );
    assert_eq!(s.inst.core().leaver_claims_pending(link("F")), 1);
    assert_eq!(
        s.rows()[&7].0,
        Some(MF),
        "F holds 7 after the leave (the promote is not held back)"
    );
}

#[test]
fn claim_after_the_delay_then_the_consoles_26_then_the_purge() {
    let (mut s, mut f, mark) = handshake(|c| c);
    s.advance(900);
    f.take(&mut s);
    assert!(
        claims(&s.sent("F", mark)).is_empty(),
        "not before ah_leaver_claim_delay"
    );
    s.advance(200);
    f.take(&mut s);
    let c = claims(&s.sent("F", mark));
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].0, ClaimWhy::Leaver { send: 1 });
    assert_eq!(c[0].2, 4096, "member 0's slice");
    assert_eq!(
        c[0].1, f.s,
        "a claim carries the console's current S (R159), it does not move it"
    );
    s.k26("F", 0..4096);
    f.take(&mut s);
    let p = purges(&s.sent("F", mark));
    assert_eq!(
        p.iter().map(|x| (x.0, x.2)).collect::<Vec<_>>(),
        vec![(PurgeWhy::Requested, 4096)]
    );
    assert!(f.halts.is_empty());
    assert_eq!(f.s, 2);
    assert_eq!(s.inst.core().leaver_claims_pending(link("F")), 0);
    assert!(
        s.inst
            .core()
            .purged_back_of(link("F"))
            .intersect(&EntityMask::range(0, 4096))
            .is_empty(),
        "not F's to grant"
    );
    let st = steps(&s.sent("F", mark));
    let i = |x: &str| st.iter().position(|y| *y == x).unwrap();
    assert!(i("membership") < i("claim_leaver") && i("claim_leaver") < i("purge_abandoned"));
}

#[test]
fn the_leaver_26_is_answered_without_ah_claim_abandoned() {
    let mut s = Scene::bare(InstanceConfig {
        leaver_purge: true,
        ..InstanceConfig::default()
    });
    s.inst = {
        // (the scene's own settings turn the claims on: this test turns them off)
        let info = InstanceInfo {
            host_id: 1,
            scenario: ScenarioInfo::named("cosmo_patrols_1", 64, 56),
            wall_offset_ms: 0,
        };
        let cfg = InstanceConfig {
            claim_abandoned: false,
            claim_abdicated: false,
            ..scene_config(InstanceConfig {
                leaver_purge: true,
                ..InstanceConfig::default()
            })
        };
        Instance::new(cfg, info, s.now)
    };
    let mut s = s.joined();
    let mut f = Console::new("F");
    s.enter1("A", 7);
    s.enter1("F", 7);
    f.take(&mut s);
    let mark = s.mark();
    s.close("A");
    s.advance(1100);
    f.take(&mut s);
    s.k26("F", 0..4096);
    f.take(&mut s);
    assert_eq!(
        purges(&s.sent("F", mark))
            .iter()
            .map(|p| p.2)
            .collect::<Vec<_>>(),
        vec![4096]
    );
    assert!(f.halts.is_empty());
}

#[test]
fn no_26_the_claim_again_then_the_fallback_purge() {
    let (mut s, mut f, mark) = handshake(pool);
    s.advance(1100);
    f.take(&mut s);
    s.advance(5100);
    f.take(&mut s);
    let c = claims(&s.sent("F", mark));
    assert_eq!(
        c.iter().map(|x| x.0).collect::<Vec<_>>(),
        vec![ClaimWhy::Leaver { send: 1 }, ClaimWhy::Leaver { send: 2 }]
    );
    assert!(purges(&s.sent("F", mark)).is_empty());
    s.advance(5100);
    f.take(&mut s);
    let p = purges(&s.sent("F", mark));
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].0, PurgeWhy::Leaver { fallback: true });
    assert_eq!(p[0].2, 500);
    assert!(f.halts.is_empty());
    assert_eq!(s.inst.core().leaver_claims_pending(link("F")), 0);
}

#[test]
fn a_partial_26_purges_what_it_names_and_the_pool_keeps_the_rest_as_fs() {
    let (mut s, mut f, mark) = handshake(pool);
    s.advance(1100);
    f.take(&mut s);
    s.k26("F", 0..300);
    f.take(&mut s);
    assert_eq!(
        purges(&s.sent("F", mark))
            .iter()
            .map(|p| p.2)
            .collect::<Vec<_>>(),
        vec![300]
    );
    let p = s.inst.core().pool();
    let kept = EntityMask::range(300, 500);
    assert_eq!(
        p.held_by(link("F")).intersect(&kept),
        kept,
        "kept by F's console: not granted to anyone else"
    );
    assert!(p.pending_indices().intersect(&kept).is_empty());
    s.advance(30_000);
    assert!(
        !purges(&s.sent("F", mark))
            .iter()
            .any(|p| p.0 == PurgeWhy::Leaver { fallback: true }),
        "answered: no fallback"
    );
}

#[test]
fn a_hold_keeps_claim_and_fallback_back_and_lifting_it_sends_the_claim() {
    let (mut s, mut f, mark) = handshake(|c| c);
    s.hold("F", true);
    for age in [1100, 6000, 6000, 6000] {
        s.advance(age);
        f.take(&mut s);
    }
    assert!(!steps(&s.sent("F", mark))
        .iter()
        .any(|x| *x == "claim_leaver" || *x == "purge_leaver"));
    assert!(s
        .logs("ah_leaver_purge")
        .iter()
        .any(|n| n.get("change") == Some(&LogValue::S("held".into()))));
    s.hold("F", false);
    s.advance(1);
    f.take(&mut s);
    assert_eq!(
        claims(&s.sent("F", mark)).len(),
        1,
        "the hold is over: the claim"
    );
}

#[test]
fn hold_setting_off_ignores_the_hooks() {
    let (mut s, mut f, mark) = handshake(|c| InstanceConfig {
        leaver_purge_hold: false,
        ..c
    });
    s.hold("F", true);
    s.advance(1100);
    f.take(&mut s);
    assert_eq!(claims(&s.sent("F", mark)).len(), 1);
}

#[test]
fn a_claim_pending_past_give_up_is_dropped() {
    let (mut s, _f, _mark) = handshake(|c| c);
    s.hold("F", true);
    s.advance(121_000);
    assert_eq!(s.inst.core().leaver_claims_pending(link("F")), 0);
    assert!(s
        .logs("ah_leaver_purge")
        .iter()
        .any(|n| n.get("change") == Some(&LogValue::S("dropped".into()))));
}

#[test]
fn direct_mode_is_bt2_l1_as_before() {
    let (s, _f, mark) = handshake(|c| InstanceConfig {
        leaver_purge_mode: LeaverPurgeMode::Direct,
        ..c
    });
    let st = steps(&s.sent("F", mark));
    assert_eq!(st.iter().filter(|x| **x == "purge_leaver").count(), 1);
    let i = |x: &str| st.iter().position(|y| *y == x).unwrap();
    assert!(
        i("purge_leaver") < i("membership"),
        "in the leave's burst, before the membership"
    );
    assert_eq!(s.inst.core().leaver_claims_pending(link("F")), 0);
}

// ---- AdvanceEpoch ----

#[test]
fn the_member_behind_gets_advances_s_plus_one() {
    let cfg = InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        epoch_lockstep: ScenarioScoped::On,
        epoch_level_kind: LevelKind::Advance,
        ..InstanceConfig::default()
    };
    let mut s = Scene::new(cfg);
    let (mut a, mut f) = (Console::new("A"), Console::new("F"));
    s.enter1("A", 7);
    s.enter1("F", 7);
    a.take(&mut s);
    f.take(&mut s);
    s.enter("A", 6, Some(7), 3, Some(7));
    a.take(&mut s);
    f.take(&mut s);
    let st: Vec<&str> = steps(&s.sent("A", 0))
        .into_iter()
        .chain(steps(&s.sent("F", 0)))
        .collect();
    assert!(st.contains(&"advance_epoch"));
    assert!(!st.contains(&"purge_lockstep"));
    assert!(
        a.halts.is_empty() && f.halts.is_empty(),
        "{:?} {:?}",
        a.halts,
        f.halts
    );
}

// ---- LivePath ----

#[test]
fn the_preset_applies() {
    // test_the_preset_applies_over_the_handlers_merged_defaults: the typed config has no "merged defaults" problem (a key is
    // set or not by the loader); the preset's values:
    let b = InstanceConfig::bt2();
    assert!(b.transfer_per_member && b.leaver_purge && b.abandon_purge_all && b.heir_guard);
    let keep = InstanceConfig {
        leaver_purge: false,
        ..InstanceConfig::bt2()
    }; // ah_bubble_protocol_keep=["ah_leaver_purge"]
    assert!(!keep.leaver_purge && keep.transfer_per_member);
}

#[test]
fn a_sandbox_ctl_order_is_every_members_own() {
    let mut s = Scene::new(InstanceConfig::bt2());
    s.enter1("A", 7);
    s.enter1("F", 7);
    let mark = s.mark();
    s.start_order("A", 20);
    assert!(
        s.order("A").is_some(),
        "the host link took the command and started the order"
    );
    assert!(
        s.order("F").is_some(),
        "the guest holds the order as its own"
    );
    assert_eq!(s.order("F").unwrap().sync, s.order("A").unwrap().sync);
    s.k17("F", -1);
    s.k21("F", 20 << 3, Some(7 << 3), 3, 4);
    s.k17("F", 20);
    s.arrive("A", 20 << 3);
    let states = order_states(&s.sent("F", mark));
    assert!(
        !states.is_empty() && !states.contains(&0),
        "every membership to the guest carries its live order: {states:?}"
    );
    s.arrive("F", 20 << 3);
    assert_eq!(*order_states(&s.sent("F", mark)).last().unwrap(), 3);
}

// ---- OverlayRelay ----

#[test]
fn a_pushed_membership_is_built_for_each_receiver() {
    let mut s = Scene::new(InstanceConfig::bt2());
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.start_order("A", 13);
    s.arrive("F", B13); // (F arrived: its state 3; A, the sender, is still in state 1)
    let mark = s.mark();
    s.command("push", &[]);
    let m = memberships(&s.sent("F", mark));
    assert_eq!(
        m.iter()
            .map(|b| b.order.map(|o| o.state))
            .collect::<Vec<_>>(),
        vec![Some(3)],
        "F gets its own state 3, not A's 1"
    );
    assert_eq!(memberships(&s.sent("A", mark))[0].order.unwrap().state, 1);
}

#[test]
fn legacy_relays_the_sources_order() {
    let mut s = Scene::new(InstanceConfig::default());
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.start_order("A", 13);
    let mark = s.mark();
    s.command("push", &[]);
    let to_f = memberships(&s.sent("F", mark));
    let to_a = memberships(&s.sent("A", mark));
    assert_eq!(
        to_f[0].order, to_a[0].order,
        "legacy: one body for everyone (the source's order)"
    );
    assert_eq!(to_f[0].generation, to_a[0].generation);
}

// ---- EmptiedBubble ----

fn emptied(purge_all: bool) -> (Vec<(PurgeWhy, u8, u32)>, Console) {
    let cfg = InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        epoch_lockstep: ScenarioScoped::On,
        abandon_purge_all: purge_all,
        ..InstanceConfig::default()
    };
    let mut s = Scene::new(cfg);
    let mut f = Console::new("F");
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("F", 13, Some(7), 3, Some(7));
    f.take(&mut s);
    let mark = s.mark();
    s.enter("A", 6, Some(7), 3, Some(7));
    f.take(&mut s);
    (
        purges(&s.sent("F", mark))
            .into_iter()
            .filter(|p| p.0 == PurgeWhy::Handoff)
            .collect(),
        f,
    )
}

#[test]
fn off_the_member_elsewhere_gets_no_purge() {
    assert!(emptied(false).0.is_empty());
}

#[test]
fn on_the_member_elsewhere_purges_the_abandoned_units() {
    let (p, f) = emptied(true);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].2, 20);
    assert!(f.halts.is_empty(), "{:?}", f.halts);
}

#[test]
fn bt2_turns_abandon_purge_all_on() {
    assert!(InstanceConfig::bt2().abandon_purge_all);
}

// ---- LeaverEverHeld ----

fn ever_held(purge_all: bool) -> u32 {
    let cfg = InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        leaver_purge: true,
        leaver_purge_mode: LeaverPurgeMode::Direct,
        abandon_purge_all: purge_all,
        ..pool(InstanceConfig::default())
    };
    let mut s = Scene::new(cfg);
    s.enter1("A", 7);
    s.enter1("F", 7);
    let gone: Vec<u16> = s
        .inst
        .core()
        .pool()
        .held_by(link("A"))
        .iter()
        .take(20)
        .collect();
    let reused = gone[0];
    s.inst.core_mut().debug_pool_defer(link("A"), gone, 0); // (what kind 19 does with A's purged indices)
    s.inst.core_mut().debug_pool_give(link("F"), reused); // (one of them granted to F since)
    let mark = s.mark();
    s.close("A");
    purges(&s.sent("F", mark))
        .iter()
        .find(|p| matches!(p.0, PurgeWhy::Leaver { .. }))
        .unwrap()
        .2
}

#[test]
fn without_purge_all_every_index_it_ever_held_but_not_ones_another_member_holds() {
    assert_eq!(
        ever_held(false),
        499,
        "500 granted, one of them held by F now"
    );
}

#[test]
fn with_purge_all_the_ones_already_purged_everywhere_are_left_out() {
    assert_eq!(ever_held(true), 480);
}

// ---- MemberScopeSync (BT2-T5) ----

#[test]
fn the_mover_sees_the_other_members_sync_equal_to_its_order() {
    let mut s = Scene::new(InstanceConfig {
        transfer_scope: TransferScope::Member,
        ..per_member()
    });
    s.enter1("A", 7);
    s.enter1("F", 7);
    let mark = s.mark();
    s.start_order("A", 13);
    let sync = s.order("A").unwrap().sync;
    let to_a = memberships(&s.sent("A", mark));
    let f_entry = to_a
        .last()
        .unwrap()
        .client_data
        .iter()
        .find(|e| e.index == 1)
        .cloned()
        .expect("F has reported its record");
    assert_eq!(
        f_entry.sync_override,
        Some(sync),
        "A's view of F carries A's order sync"
    );
    let f_own = TransferBlock::of(&s.inst.view().member(link("F")).unwrap().record).unwrap();
    assert_ne!(f_own.sync, Some(sync), "F's own record is untouched");
    let to_f = memberships(&s.sent("F", mark));
    assert!(
        to_f.last()
            .unwrap()
            .client_data
            .iter()
            .all(|e| e.sync_override.is_none()),
        "F's own view is its own record"
    );
}

// ---- RegrantAfterEntry (BT2-G1) ----

fn ordered_return(s: &mut Scene, who: &str, entry_first: bool) {
    s.k21(who, 7 << 3, Some(6 << 3), 4, 2);
    s.k17(who, -1);
    s.k21(who, 7 << 3, Some(-1), 4, 2);
    if entry_first {
        s.k21(who, 7 << 3, Some(-1), 4, 4);
        s.k17(who, 7);
    } else {
        s.k17(who, 7);
        s.k21(who, 7 << 3, Some(-1), 4, 4);
    }
    s.k21(who, -1, Some(7 << 3), 4, 5);
}

fn regrant_scene(entry_first: bool, on: bool) -> (Scene, Vec<LogNote>) {
    let cfg = InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        epoch_lockstep: ScenarioScoped::On,
        regrant_after_entry: on,
        ..InstanceConfig::default()
    };
    let mut s = Scene::new(cfg);
    s.enter1("A", 7);
    s.enter1("F", 6);
    s.enter("A", 6, Some(7), 3, Some(7)); // A walks into F's 6 (7 emptied)
    let before = s.logs("ah_regrant_after_entry").len();
    ordered_return(&mut s, "A", entry_first);
    let r = s.logs("ah_regrant_after_entry")[before..].to_vec();
    (s, r)
}

#[test]
fn legacy_no_regrant() {
    assert!(regrant_scene(false, false).1.is_empty());
}

#[test]
fn grant_before_entry_is_granted_again_at_the_entry_report() {
    let (s, r) = regrant_scene(false, true);
    assert_eq!(r.len(), 1, "{r:?}");
    assert_eq!(r[0].get("bubble"), Some(&LogValue::I(7)));
    assert_eq!(s.rows()[&7].0, Some(MA));
    let ups: Vec<AuthorityUpdate> = authority_updates(&s.sent("A", 0))
        .into_iter()
        .filter(|u| u.why == AuthorityWhy::RegrantAfterEntry)
        .collect();
    assert!(
        ups.last().is_some_and(|u| u.promote.contains(&7)),
        "{ups:?}"
    );
    assert_eq!(
        Some(&LogValue::I(s.rows()[&7].1 as i64)),
        r[0].get("sequence")
    );
}

#[test]
fn entry_reported_first_needs_no_regrant() {
    assert!(
        regrant_scene(true, true).1.is_empty(),
        "bt2m1's order: the snapshot follows the entry report"
    );
}

#[test]
fn a_walked_entry_needs_no_regrant() {
    let mut s = Scene::new(InstanceConfig {
        regrant_after_entry: true,
        ..InstanceConfig::default()
    });
    s.enter1("A", 7);
    s.enter("A", 6, Some(7), 3, Some(7));
    s.enter("A", 7, Some(6), 4, Some(6));
    assert!(s.logs("ah_regrant_after_entry").is_empty());
}

#[test]
fn solo_grant_before_entry_is_granted_again() {
    let mut s = Scene::bare(InstanceConfig {
        mode: Mode::Solo,
        regrant_after_entry: true,
        ..InstanceConfig::default()
    });
    s.join("A", MA, 21, 22);
    s.enter1("A", 7);
    s.enter("A", 6, Some(7), 3, Some(7));
    let mark = s.mark();
    let before = s.logs("ah_regrant_after_entry").len();
    ordered_return(&mut s, "A", false);
    let r = s.logs("ah_regrant_after_entry")[before..].to_vec();
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].get("bubble"), Some(&LogValue::I(7)));
    assert_eq!(r[0].get("solo"), Some(&LogValue::B(true)));
    assert_eq!(
        steps(&s.sent("A", mark))
            .iter()
            .filter(|x| **x == "regrant_after_entry")
            .count(),
        1
    );
}

#[test]
fn bt2_turns_regrant_on_and_legacy_changes_nothing() {
    assert!(InstanceConfig::bt2().regrant_after_entry);
    let l = InstanceConfig::default();
    assert!(!l.regrant_after_entry && !l.abandon_purge_all && !l.abdicate_unpromote);
}
