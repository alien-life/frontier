//! Port of destiny_re/server/tests/test_gone_owner.py (13 tests; DC2, NOTES_DC2.md): what a shared instance does with what a
//! member held when that member is GONE. The four LastInBubbleGone tests about placements (the sandbox's R133 take-back) run
//! through the placements test feature in tests/features.rs.

mod common;
use common::*;
use frontier_instance::*;

/// xdr_aws.sh social (prod): handoff, heir guard (on_leave "clear" is the placements feature's)
fn prod() -> InstanceConfig {
    InstanceConfig {
        shared_claims: SharedClaims::Handoff,
        heir_guard: true,
        ..InstanceConfig::default()
    }
}

/// staging: bt2, lockstep, pool, member index reuse "above"
fn staging() -> InstanceConfig {
    InstanceConfig {
        epoch_lockstep: ScenarioScoped::On,
        index_scheme: IndexScheme::Pool {
            join_grant: 500,
            quarantine_ms: 300_000,
        },
        member_index_reuse: MemberIndexReuse::Above,
        ..InstanceConfig::bt2()
    }
}

/// what reached `who` since `mark` among snapshot / authority_update / purge_leaver (test_gone_owner.py `sends`)
fn sends(s: &Scene, who: &str, mark: usize) -> Vec<HostMsg> {
    s.sent(who, mark)
        .into_iter()
        .filter(|m| matches!(step(m), "snapshot" | "authority_update" | "purge_leaver"))
        .collect()
}

// ---- HolderGone: A (member 0, holder of 7 and the domain) is gone while F is in 7 ----

fn holder_gone(cfg: InstanceConfig) -> (Scene, Console, Vec<HostMsg>) {
    let mut s = Scene::new(cfg);
    let (mut a, mut f) = (Console::new("A"), Console::new("F"));
    s.enter1("A", 7);
    s.enter1("F", 7);
    a.take(&mut s);
    f.take(&mut s);
    let mark = s.mark();
    s.close("A");
    f.take(&mut s);
    let out = sends(&s, "F", mark);
    (s, f, out)
}

#[test]
fn prod_heir_promoted_nothing_purged() {
    let (s, _f, out) = holder_gone(prod());
    assert_eq!(
        steps(&out),
        vec!["authority_update"],
        "prod: only the promote - the gone holder's units stay on F"
    );
    assert_eq!(authority_updates(&out)[0].promote, vec![7, 64]);
    assert_eq!(s.rows()[&7], (Some(MF), 2));
    assert_eq!(s.rows()[&64], (Some(MF), 2));
}

#[test]
fn staging_purge_then_promote() {
    let (_s, f, out) = holder_gone(InstanceConfig {
        leaver_purge_mode: LeaverPurgeMode::Direct,
        ..staging()
    });
    assert_eq!(steps(&out), vec!["purge_leaver", "authority_update"]);
    assert_eq!(purges(&out)[0].2, 500, "the gone member's whole lease");
    assert_eq!(authority_updates(&out)[0].promote, vec![7, 64]);
    assert!(f.halts.is_empty(), "{:?}", f.halts);
}

#[test]
fn staging_promote_then_claim_26_purge() {
    let (mut s, mut f, out) = holder_gone(staging());
    assert_eq!(steps(&out), vec!["authority_update"]);
    assert_eq!(authority_updates(&out)[0].promote, vec![7, 64]);
    let mark = s.mark();
    s.advance(1100);
    f.take(&mut s);
    assert_eq!(
        claims(&s.sent("F", mark))
            .iter()
            .map(|c| c.2)
            .collect::<Vec<_>>(),
        vec![500],
        "the gone member's whole lease"
    );
    s.k26("F", 0..500);
    f.take(&mut s);
    let p: Vec<u32> = purges(&s.sent("F", mark))
        .iter()
        .filter(|p| p.0 == PurgeWhy::Requested)
        .map(|p| p.2)
        .collect();
    assert_eq!(p, vec![500]);
    assert!(f.halts.is_empty(), "{:?}", f.halts);
}

// ---- LastInBubbleGone (the authority part): F holds 7 alone, F is gone; A later walks into 7 ----

#[test]
fn entry_grants_with_a_new_sequence() {
    for cfg in [prod(), staging()] {
        let mut s = Scene::new(cfg);
        let (mut a, mut f) = (Console::new("A"), Console::new("F"));
        s.enter1("A", 7);
        s.enter1("F", 7);
        s.enter("A", 6, Some(7), 3, Some(7));
        a.take(&mut s);
        f.take(&mut s);
        s.close("F");
        a.take(&mut s);
        assert_eq!(s.rows()[&7], (None, 3), "7 released: nobody is in it");
        let mark = s.mark();
        s.enter("A", 7, Some(6), 5, Some(6));
        a.take(&mut s);
        let snap = snapshots(&s.sent("A", mark));
        assert!(snap[0].promote.contains(&7));
        assert_eq!(
            snap[0].table.iter().find(|e| e.0 == 7).unwrap().1.sequence,
            4
        );
        assert!(a.halts.is_empty(), "{:?}", a.halts);
    }
}

// ---- TwinRejoin: F's console came back as F2 (same machine) while F's old member is still here ----

fn twin(cfg: InstanceConfig, a_in_7: bool) -> (Scene, Vec<HostMsg>, Vec<HostMsg>) {
    let mut s = Scene::new(cfg);
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("A", 6, Some(7), 3, Some(7)); // F holds 7
    if a_in_7 {
        s.enter("A", 7, Some(6), 4, Some(6)); // A back in F's 7
    }
    s.join("F2", MF, 23, 25); // the same console, a new link
    assert_eq!(s.inst.view().members().len(), 3);
    s.enter1("F2", 7);
    let (ma, mf) = (s.mark(), s.mark());
    s.close("F"); // the ghost's link closes
    let to_a = sends(&s, "A", ma);
    let to_f = sends(&s, "F2", mf);
    (s, to_a, to_f)
}

#[test]
fn off_the_other_member_takes_the_rejoined_consoles_bubble_without_a_release() {
    let (s, to_a, to_f) = twin(prod(), true);
    assert_eq!(
        s.rows()[&7].0,
        Some(MA),
        "the ghost's leave gave 7 (by machine id) to A"
    );
    assert!(authority_updates(&to_a)
        .last()
        .unwrap()
        .promote
        .contains(&7));
    let last_f = authority_updates(&to_f).last().cloned().unwrap();
    assert!(
        last_f.promote.is_empty(),
        "the rejoined console loses the promote bit ..."
    );
    assert!(
        last_f.released.is_empty(),
        "... with no release: its client keeps simulating 7 (A6) - two simulators"
    );
}

#[test]
fn on_the_rejoined_console_keeps_its_bubble() {
    for cfg in [prod(), staging()] {
        let (s, to_a, _to_f) = twin(
            InstanceConfig {
                gone_owner: true,
                ..cfg
            },
            true,
        );
        assert_eq!(
            s.rows()[&7],
            (Some(MF), 2),
            "7 stays with the rejoined console"
        );
        assert!(authority_updates(&to_a).is_empty(), "no hand-over to A");
    }
}

#[test]
fn on_a_row_the_twin_is_not_in_is_handed_on_with_a_release_for_the_twin() {
    let mut s = Scene::new(InstanceConfig {
        gone_owner: true,
        ..prod()
    });
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("A", 6, Some(7), 3, Some(7)); // F holds 7, A in 6
    s.join("F2", MF, 23, 25);
    s.enter1("F2", 13); // the rejoined console comes back in 13 (not the ghost's 7)
    let mf = s.mark();
    s.close("F");
    assert_eq!(s.rows()[&7], (None, 3), "7 released (nobody in it)");
    assert_eq!(s.rows()[&13].0, Some(MF));
    let out = authority_updates(&s.sent("F2", mf));
    assert_eq!(
        out.last().unwrap().released,
        vec![(7, 3)],
        "the rejoined console gets 7 as a real release (it was promoted for it)"
    );
}

#[test]
fn bt2_preset_does_not_turn_gone_owner_on() {
    assert!(!InstanceConfig::bt2().gone_owner);
}
