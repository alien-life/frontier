//! Port of destiny_re/server/tests/test_epoch_lockstep.py (15 tests): ah_epoch_lockstep (NOTES_PF3), ah_abdicate_unpromote and the
//! lockstep's scenario scope. RegroupGuard (2 tests, ST-6 `_mm_regroup` chains through control queues) belongs to the fireteam
//! feature in wave 2; the instance gives it `MemberLeft{was_mm_host, remaining}` (tested in tests/instance_core.rs).

mod common;
use common::*;
use frontier_instance::*;

const ROUTE: [(&str, u8, u8); 6] = [
    ("A", 6, 7),
    ("A", 7, 6),
    ("F", 13, 7),
    ("A", 13, 7),
    ("F", 7, 13),
    ("A", 6, 13),
];

fn lockstep_cfg(on: ScenarioScoped) -> InstanceConfig {
    InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        epoch_lockstep: on,
        ..InstanceConfig::default()
    }
}

struct Walk {
    seq: std::collections::BTreeMap<&'static str, u8>,
}

impl Walk {
    fn new() -> Walk {
        Walk {
            seq: [("A", 2), ("F", 2), ("G", 2)].into_iter().collect(),
        }
    }

    /// bubble entries with the abdicate of the bubble left; each console applies what it got after every step
    fn walk(
        &mut self,
        s: &mut Scene,
        consoles: &mut [&mut Console],
        route: &[(&'static str, u8, u8)],
    ) {
        for (who, bubble, prev) in route {
            let n = self.seq.get_mut(who).unwrap();
            *n += 1;
            s.enter(who, *bubble, Some(*prev), *n, Some(*prev));
            for _ in 0..2 {
                for c in consoles.iter_mut() {
                    c.take(s);
                }
            }
        }
    }
}

fn scene(on: bool) -> (Scene, Console, Console) {
    let mut s = Scene::new(lockstep_cfg(if on {
        ScenarioScoped::On
    } else {
        ScenarioScoped::Off
    }));
    let (mut a, mut f) = (Console::answering("A"), Console::answering("F"));
    s.enter1("A", 7);
    s.enter1("F", 7);
    a.take(&mut s);
    f.take(&mut s);
    (s, a, f)
}

#[test]
fn off_the_epochs_drift_apart() {
    let (mut s, mut a, mut f) = scene(false);
    Walk::new().walk(&mut s, &mut [&mut a, &mut f], &ROUTE[..2]);
    assert!(
        a.halts.is_empty() && f.halts.is_empty(),
        "{:?} {:?}",
        a.halts,
        f.halts
    );
    assert_ne!(
        a.s, f.s,
        "flag off: after the return A's S is ahead of F's (ba5: host 3, guest 2)"
    );
}

#[test]
fn on_the_epochs_stay_level_and_every_purge_passes() {
    let (mut s, mut a, mut f) = scene(true);
    let mut w = Walk::new();
    for i in 0..ROUTE.len() {
        w.walk(&mut s, &mut [&mut a, &mut f], &ROUTE[i..i + 1]);
        assert_eq!(a.s, f.s, "after step {} {:?}", i + 1, ROUTE[i]);
        assert_eq!(
            (a.s, f.s),
            (s.epoch("A"), s.epoch("F")),
            "the server's prediction is the console's S"
        );
    }
    assert!(
        a.halts.is_empty() && f.halts.is_empty(),
        "{:?} {:?}",
        a.halts,
        f.halts
    );
    assert!(a.s > 3);
}

#[test]
fn the_levelling_purge_has_an_empty_mask() {
    let (mut s, mut a, mut f) = scene(true);
    Walk::new().walk(&mut s, &mut [&mut a, &mut f], &ROUTE[..2]);
    let lock: Vec<(PurgeWhy, u8, u32)> = purges(&s.sent("F", 0))
        .into_iter()
        .filter(|p| p.0 == PurgeWhy::Lockstep)
        .collect();
    assert!(!lock.is_empty(), "F got a levelling purge");
    assert_eq!(lock.last().unwrap().2, 0);
    let line = s.logs("ah_epoch_lockstep");
    assert!(
        line.iter()
            .any(|n| matches!(n.get("queued"), Some(LogValue::L(q)) if q.contains(&1))),
        "{line:?}"
    );
}

#[test]
fn a_queued_levelling_purge_goes_out_before_the_consoles_own() {
    let (mut s, mut a, mut f) = scene(true);
    s.enter("A", 6, Some(7), 3, Some(7));
    a.take(&mut s); // A answers its claim: A purged; F levelled
    s.send(
        "F",
        ClientMsg::RequestPurge {
            owner: 3,
            mask: EntityMask::from_indices([70, 71]),
        },
    );
    f.take(&mut s);
    assert!(f.halts.is_empty(), "{:?}", f.halts);
    assert_eq!(f.s, s.epoch("F"));
}

#[test]
fn a_late_joiner_starts_level() {
    let (mut s, mut a, mut f) = scene(true);
    let mut w = Walk::new();
    w.walk(&mut s, &mut [&mut a, &mut f], &ROUTE[..3]);
    let top = a.s;
    assert_eq!(top, f.s);
    s.join("G", MG, 25, 26);
    let mut g = Console::answering("G");
    g.take(&mut s);
    assert_eq!(g.s, top, "join_result's epoch byte is the instance's S");
    s.enter1("G", 13);
    g.take(&mut s);
    a.take(&mut s);
    f.take(&mut s);
    w.walk(
        &mut s,
        &mut [&mut a, &mut f, &mut g],
        &[("A", 7, 13), ("G", 6, 13)],
    );
    assert!(a.s == f.s && f.s == g.s, "{} {} {}", a.s, f.s, g.s);
    assert!(a.halts.is_empty() && f.halts.is_empty() && g.halts.is_empty());
}

#[test]
fn off_a_late_joiner_starts_at_one() {
    let (mut s, mut a, mut f) = scene(false);
    Walk::new().walk(&mut s, &mut [&mut a, &mut f], &ROUTE[..3]);
    s.join("G", MG, 25, 26);
    let mut g = Console::answering("G");
    g.take(&mut s);
    assert_eq!(g.s, 1);
}

#[test]
fn a_member_not_in_a_bubble_is_levelled_at_its_first_entry() {
    let mut s = Scene::new(lockstep_cfg(ScenarioScoped::On));
    let (mut a, mut f) = (Console::answering("A"), Console::answering("F"));
    s.enter1("A", 7);
    a.take(&mut s);
    f.take(&mut s); // F joined, no bubble yet
    Walk::new().walk(&mut s, &mut [&mut a, &mut f], &[("A", 6, 7)]); // A alone in 7: its own claim and purge
    assert_eq!(f.s, 1, "F is not in a bubble: not levelled yet");
    s.enter1("F", 6);
    f.take(&mut s);
    assert_eq!(f.s, a.s, "levelled at its first entry");
    assert!(a.halts.is_empty() && f.halts.is_empty());
    // the entrant's own levelling follows its snapshot (the Python's outbox order)
    let st = steps(&s.sent("F", 0));
    let snap = st.iter().rposition(|x| *x == "snapshot").unwrap();
    let lvl = st.iter().rposition(|x| *x == "purge_lockstep").unwrap();
    assert!(snap < lvl);
}

// ---- AbdicateUnpromote (set pf3s1) ----

fn unpromote(on: bool) -> Vec<AuthorityUpdate> {
    let cfg = InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        heir_guard: true,
        abdicate_unpromote: on,
        ..InstanceConfig::default()
    };
    let mut s = Scene::new(cfg);
    s.enter1("F", 7);
    s.enter1("A", 7);
    assert_eq!(s.rows()[&7].0, Some(MF));
    let mark = s.mark();
    s.k21("F", 104, Some(56), 3, 4);
    s.k32("F", 7); // F abdicates 7 (its refresh for 13 comes later)
    s.k21("A", 104, Some(56), 3, 4); // A arrives in 13 first
    s.k17("A", 13);
    let upd = authority_updates(&s.sent("F", mark));
    s.k17("F", 13);
    upd
}

#[test]
fn off_the_stale_promote_is_sent() {
    let upd = unpromote(false);
    assert!(
        upd.first().is_some_and(|u| u.promote.contains(&7)),
        "{upd:?}"
    );
}

#[test]
fn on_no_promote_for_the_abdicated_row() {
    let upd = unpromote(true);
    assert!(
        !upd.is_empty(),
        "A's entry still sends F an authority_update"
    );
    assert!(!upd[0].promote.contains(&7));
}

// ---- LockstepScope ----

fn drift(value: ScenarioScoped) -> bool {
    let mut s = Scene::new(lockstep_cfg(value));
    let (mut a, mut f) = (Console::answering("A"), Console::answering("F"));
    s.enter1("A", 7);
    s.enter1("F", 7);
    a.take(&mut s);
    f.take(&mut s);
    Walk::new().walk(&mut s, &mut [&mut a, &mut f], &ROUTE[..2]);
    assert!(a.halts.is_empty() && f.halts.is_empty());
    a.s != f.s
}

#[test]
fn except_this_scenario_is_off() {
    assert!(drift(ScenarioScoped::Except(
        vec!["cosmo_patrols_1".into()]
    )));
}

#[test]
fn except_another_scenario_is_on() {
    assert!(!drift(ScenarioScoped::Except(
        vec!["cosmo_portal_1".into()]
    )));
}

#[test]
fn only_this_scenario_is_on() {
    assert!(!drift(ScenarioScoped::Only(vec!["cosmo_patrols_1".into()])));
}

#[test]
fn only_another_scenario_is_off() {
    assert!(drift(ScenarioScoped::Only(vec![
        "city_tower_default1".into()
    ])));
}
