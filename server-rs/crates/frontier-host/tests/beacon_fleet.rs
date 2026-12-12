//! crate::beacon::fleet = instance_fireteam_x360's enter / leave (X1d, NOTES_X1 X1-29): the scenarios of
#![allow(clippy::type_complexity, clippy::field_reassign_with_default)]
//! server/tests/test_instance_fireteam.py's enter / leave checks, on a recording env (the reference run of the module: tests/fleet_ref.rs).

use std::collections::BTreeMap;

use frontier_host::beacon::fleet::{FJob, FLink, Fleet, FleetCfg, FleetEnv};
use serde_json::{json, Value as J};

#[derive(Default)]
struct E {
    now: f64,
    live: Vec<FLink>,
    leaders: BTreeMap<i64, i64>,
    busy: Option<Vec<Option<i64>>>,
    own_copy: Option<String>,
    asked: Vec<(i64, i64)>,
    jobs: Vec<(f64, FJob)>,
    chains: Vec<(i64, i64, f64, String)>,
    returns: Vec<(i64, String, Option<i64>, Option<[f64; 3]>, String)>,
    notices: Vec<String>,
    logs: Vec<(String, J)>,
}

impl FleetEnv for E {
    fn now(&self) -> f64 {
        self.now
    }
    fn live(&self) -> Vec<FLink> {
        self.live.clone()
    }
    fn leader_of(&self, a: i64) -> i64 {
        self.leaders.get(&a).copied().unwrap_or(a)
    }
    fn fireteam_accounts(&self, leader: i64) -> Vec<i64> {
        let mut v = vec![leader];
        v.extend(
            self.leaders
                .iter()
                .filter(|(_, l)| **l == leader)
                .map(|(m, _)| *m),
        );
        v
    }
    fn instance_accounts(&self, _: i64, _: Option<&str>) -> Option<Vec<Option<i64>>> {
        self.busy.clone()
    }
    fn own_copy(&self, _: i64) -> Option<String> {
        self.own_copy.clone()
    }
    fn where_req(&mut self, _l: &FLink, leader: i64, account: i64, _: f64) -> bool {
        self.asked.push((leader, account));
        true
    }
    fn later(&mut self, d: f64, j: FJob) {
        self.jobs.push((d, j));
    }
    fn chain(&mut self, c: i64, row: i64, s: f64, serial: &str, _: &str) {
        self.chains.push((c, row, s, serial.into()));
    }
    fn chained(&mut self, _: i64) {}
    fn return_one(
        &mut self,
        l: &FLink,
        area: &str,
        gw: Option<i64>,
        entry: Option<[f64; 3]>,
        kind: &str,
    ) {
        self.returns
            .push((l.account.unwrap_or(0), area.into(), gw, entry, kind.into()));
    }
    fn notice(&mut self, _: u64, _: &str, title: &str, _: &str, _: f64) {
        self.notices.push(title.into());
    }
    fn log(&mut self, what: &str, f: J) {
        self.logs.push((what.into(), f));
    }
}

fn link(a: i64, row: i64, bubble: i64) -> FLink {
    FLink {
        link: a as u64,
        account: Some(a),
        character: Some(100 + a),
        row: Some(row),
        bubble: Some(bubble),
        ..FLink::default()
    }
}

fn fleet() -> Fleet {
    let mut areas = BTreeMap::new();
    areas.insert("crota".to_string(), Some(9));
    areas.insert("array".to_string(), Some(9));
    Fleet::new(
        FleetCfg::from_raw(
            json!({"stagger_s": 1.0, "chain_s": 3.0})
                .as_object()
                .unwrap(),
        ),
        areas,
    )
}

#[test]
fn the_leader_takes_the_present_members_in() {
    let mut f = fleet();
    let mut e = E {
        now: 10.0,
        ..E::default()
    };
    e.live = vec![
        link(1, 40, 9),
        link(2, 40, 9),
        link(3, 40, 5),
        FLink {
            transferring: true,
            ..link(4, 40, 9)
        },
    ];
    e.leaders = [(2, 1), (3, 1), (4, 1)].into_iter().collect();
    let r = {
        let l = e.live[0].clone();
        f.enter(&mut e, &l, "crota")
    };
    assert!(r.ok);
    assert_eq!(
        r.present.iter().map(|p| p.1).collect::<Vec<_>>(),
        [Some(1), Some(2), Some(3)]
    );
    assert_eq!(
        r.skipped,
        json!([{"account_id": 4, "character_id": 104, "why": "transferring"}])
    );
    assert_eq!(e.asked, [(1, 1), (1, 2), (1, 3)]);
    f.captured(&mut e, 1, 1, Some([1.0, 2.0, 3.0]), None);
    f.captured(&mut e, 1, 2, None, Some("timeout".into()));
    assert!(e.chains.is_empty(), "the chains wait for every entry point");
    f.captured(&mut e, 1, 3, Some([0.0, 0.0, 0.0]), None);
    assert_eq!(
        e.jobs.iter().map(|j| j.0).collect::<Vec<_>>(),
        [0.0, 1.0, 2.0],
        "ix._later(gap * k): the leader's chain too, at delay 0"
    );
    let first = e.jobs.remove(0).1;
    f.run(&mut e, first);
    assert_eq!(e.chains, [(101, 346, 3.0, "pt5d:enter:346:1".to_string())]);
    e.live[1].transferring = true; // changed by its turn
    for (_, j) in std::mem::take(&mut e.jobs) {
        f.run(&mut e, j);
    }
    assert_eq!(
        e.chains.len(),
        2,
        "member 2 skipped at its turn, member 3 chained"
    );
    assert!(e
        .logs
        .iter()
        .any(|(w, f)| w == "skipped" && f["at"] == "chain" && f["account_id"] == 2));
    // the leader's exit: every member inside goes back to its own entry point
    e.live = vec![link(1, 346, 10), link(3, 346, 10), link(2, 40, 9)];
    let r = {
        let l = e.live[0].clone();
        f.leave(&mut e, &l, true)
    };
    assert!(r.ok && r.returned == 2);
    assert_eq!(
        e.returns[0],
        (
            1,
            "crota".into(),
            Some(9),
            Some([1.0, 2.0, 3.0]),
            "fireteam_leave".into()
        )
    );
    assert_eq!(e.returns[1].3, Some([0.0, 0.0, 0.0]));
}

#[test]
fn refusals_and_the_own_copy() {
    let mut f = fleet();
    let mut e = E::default();
    e.live = vec![link(1, 40, 9), link(2, 40, 9)];
    e.leaders = [(2, 1)].into_iter().collect();
    let r = {
        let l = e.live[1].clone();
        f.enter(&mut e, &l, "crota")
    };
    assert_eq!(r.why.as_deref(), Some("not_leader"));
    assert_eq!(e.notices, ["ONLY THE FIRETEAM LEADER CAN START THIS"]);
    let r = {
        let l = e.live[0].clone();
        f.enter(&mut e, &l, "nowhere")
    };
    assert_eq!(r.why.as_deref(), Some("no_area"));
    e.busy = Some(vec![Some(7)]);
    let r = {
        let l = e.live[0].clone();
        f.enter(&mut e, &l, "crota")
    };
    assert_eq!(r.why.as_deref(), Some("busy"));
    e.own_copy = Some("stranger split (ah_stranger_share_rows)".into());
    let r = {
        let l = e.live[0].clone();
        f.enter(&mut e, &l, "crota")
    };
    assert!(
        r.ok,
        "PF2-5: a stranger inside no longer locks the fireteam out"
    );
    assert!(e.logs.iter().any(|(w, _)| w == "own_copy"));
    // inside already
    let inside = link(1, 346, 10);
    let r = f.enter(&mut e, &inside, "array");
    assert_eq!(r.why.as_deref(), Some("already_inside"));
    // a member alone: only itself; outside an area: refused
    let r = f.leave(&mut e, &link(2, 346, 10), false);
    assert!(r.ok && r.returned == 1);
    assert_eq!(e.returns.last().unwrap().4, "leave_alone");
    let r = f.leave(&mut e, &link(2, 40, 9), false);
    assert_eq!(r.why.as_deref(), Some("not_inside"));
}
