//! Port of destiny_re/server/tests/test_dc1_presence.py (9 tests; DC1, NOTES_DC1.md): how a shared instance notices that a
//! member's console is gone (closed / silent / superseded), and what a rejoin of the same account meets.

mod common;
use common::*;
use frontier_instance::*;

fn left_events(s: &Scene) -> Vec<(u8, LeaveReason)> {
    s.out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::MemberLeft {
                member_index,
                reason,
                ..
            }) => Some((*member_index, *reason)),
            _ => None,
        })
        .collect()
}

fn gone_scene(extra: impl FnOnce(InstanceConfig) -> InstanceConfig) -> Scene {
    let mut s = Scene::new(extra(InstanceConfig {
        member_timeout_ms: 20_000,
        ..InstanceConfig::default()
    }));
    s.enter1("A", 7);
    s.enter1("F", 7);
    s
}

#[test]
fn close_marks_closed() {
    let mut s = gone_scene(|c| c);
    s.close("F");
    assert!(!s.is_member("F"));
    assert_eq!(left_events(&s), vec![(1, LeaveReason::Closed)]);
    assert_eq!(LeaveReason::Closed.gone(), Some("closed"));
    assert_eq!(
        s.inst
            .view()
            .members()
            .iter()
            .map(|m| m.index)
            .collect::<Vec<_>>(),
        vec![0]
    );
}

#[test]
fn kind14_leaves_gone_none() {
    let mut s = gone_scene(|c| c);
    s.send("F", ClientMsg::Leave);
    assert!(!s.is_member("F"));
    assert_eq!(left_events(&s), vec![(1, LeaveReason::LeaveRequest)]);
    assert_eq!(LeaveReason::LeaveRequest.gone(), None);
}

/// A keeps talking; F falls silent
fn a_talks(s: &mut Scene, total: Millis) {
    let mut t = 0;
    while t < total {
        s.advance(4000);
        s.send("A", ClientMsg::Keepalive);
        t += 4001;
    }
}

#[test]
fn other_members_timer_reaps_a_silent_member() {
    let mut s = gone_scene(|c| c);
    a_talks(&mut s, 25_000);
    assert!(!s.is_member("F"));
    assert_eq!(
        left_events(&s),
        vec![(1, LeaveReason::Silent { own_timer: false })]
    );
    assert_eq!(
        LeaveReason::Silent { own_timer: false }.gone(),
        Some("silent")
    );
    assert!(s.is_member("A"));
}

#[test]
fn a_member_under_the_timeout_stays() {
    let mut s = gone_scene(|c| c);
    a_talks(&mut s, 15_000);
    assert!(s.is_member("F"));
}

#[test]
fn own_timer_only_with_the_setting() {
    // a lone console (nobody else's timer runs): A closed, F frozen with its link up
    for on in [false, true] {
        let mut s = gone_scene(|c| InstanceConfig {
            member_timeout_self: on,
            ..c
        });
        s.close("A");
        s.advance(25_000);
        if !on {
            assert!(
                s.is_member("F"),
                "off by default: a member is not dropped by its own timer"
            );
            continue;
        }
        assert!(!s.is_member("F"));
        assert_eq!(
            left_events(&s).last(),
            Some(&(1, LeaveReason::Silent { own_timer: true }))
        );
        assert_eq!(s.inst.next_wake(), None, "a left link's timers stop");
    }
}

#[test]
fn off_an_overdue_lone_member_is_reaped_at_the_next_join() {
    // (deliberate difference W5-1a.6: the Python's joiner's first tick reaped it)
    let mut s = gone_scene(|c| c);
    s.close("A");
    s.advance(25_000);
    assert!(s.is_member("F"));
    s.join("G", MG, 25, 26);
    assert!(!s.is_member("F"));
}

// ---- Rejoin: F's console crashed with its links still up; the same account (and machine) joins again as F2 ----

fn rejoin(supersede: bool) -> Scene {
    let mut s = gone_scene(|c| InstanceConfig {
        supersede_rejoin: supersede,
        ..c
    });
    s.join("F2", MF, 23, 24);
    s
}

#[test]
fn without_the_setting_the_old_member_stays_beside_the_new() {
    let s = rejoin(false);
    let live = s.inst.view().members();
    assert_eq!(live.len(), 3, "the bug: the account is two members at once");
    let mut machines: Vec<[u8; 8]> = live.iter().map(|m| m.identity.machine.0).collect();
    machines.sort();
    let mut want = vec![MA, MF, MF];
    want.sort();
    assert_eq!(machines, want);
    assert!(s.is_member("F"));
}

#[test]
fn supersede_the_old_member_leaves_first() {
    let mut s = rejoin(true);
    assert!(!s.is_member("F"));
    assert_eq!(left_events(&s), vec![(1, LeaveReason::Superseded)]);
    let live = s.inst.view().members();
    assert_eq!(
        live.iter().map(|m| m.link).collect::<Vec<_>>(),
        vec![link("A"), link("F2")]
    );
    // the order of what came out: the old member's leave (and its Detach) before F2's placement / join burst
    let pos = |pred: &dyn Fn(&Output) -> bool| s.out.iter().position(|(_, o)| pred(o)).unwrap();
    let detach = pos(&|o| matches!(o, Output::Detach { link: l, .. } if *l == link("F")));
    let joined = pos(
        &|o| matches!(o, Output::Send { to, msg: HostMsg::JoinResult { .. } } if *to == link("F2")),
    );
    let left = pos(
        &|o| matches!(o, Output::Log(n) if n.note == "ah_instance" && n.get("change") == Some(&LogValue::S("left".into()))),
    );
    assert!(left < joined && detach < joined);
    let sup = s.logs("ah_supersede");
    assert_eq!(sup[0].get("account_id"), Some(&LogValue::I(23)));
    assert_eq!(sup[0].get("member_index"), Some(&LogValue::I(1)));
    // the old link's close later is a no-op (it already left)
    s.close("F");
    assert_eq!(left_events(&s).len(), 1);
    assert_eq!(s.inst.view().members().len(), 2);
}

#[test]
fn supersede_takes_no_row_of_the_new_member() {
    let mut s = rejoin(true);
    s.k21("F2", 13 << 3, None, 2, 4);
    s.k17("F2", 13);
    assert_eq!(
        s.inst.view().holder(13),
        Some(MachineId(MF)),
        "F2 holds bubble 13"
    );
    s.close("F");
    assert_eq!(s.inst.view().holder(13), Some(MachineId(MF)));
}

#[test]
fn another_account_is_not_superseded() {
    let mut s = gone_scene(|c| InstanceConfig {
        supersede_rejoin: true,
        ..c
    });
    s.join("F2", [0x5c, 0, 0, 0, 0, 0, 0, 0xf3], 25, 26);
    assert!(s.is_member("F") && s.is_member("A"));
    assert_eq!(s.inst.view().members().len(), 3);
    assert!(s.logs("ah_supersede").is_empty());
}
