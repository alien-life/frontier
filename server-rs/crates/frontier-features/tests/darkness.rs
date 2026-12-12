//! X3-13: darkness_x360 against the Python's own hooks. fixtures/darkness_reference.json (fixtures/dump_darkness_reference.py) holds
//! prod's zones file, the normalised rules and 11 scenarios replayed through `_script_event_hook` / `_snapshot_rows_hook` /
//! `_team_leave` with fake engines; here the same scenarios drive `Darkness` with the same fake env, and every recorded effect
//! (beats with their rows, orders, spawn blocks, raid asks, kills, snapshot bodies, log kinds) must be equal and in order.
//! Then the instance: a Nightfall solo death through a real Instance (hold rows, Lifetime 0 in the snapshot, orbit beat).

mod common;
use common::*;

use frontier_features::darkness::*;
use frontier_instance::*;
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/darkness_reference.json");

struct Fake {
    t: f64,
    members: Vec<u64>,
    sc: Value,
    bubble: std::collections::BTreeMap<u64, Option<u8>>,
    raid_layer: bool,
    raid_due: Option<f64>,
    trace: Vec<Value>,
    kills: Vec<(u64, String)>,
    /// members joined long ago (HBS1: bodiless unless they sent a spawn / death incident)
    aged: Vec<u64>,
}

impl Fake {
    fn rec(&mut self, kind: &str, m: Option<u64>, data: Value) {
        self.trace.push(json!([self.t, kind, m, data]));
    }
}

impl DarkEnv for Fake {
    fn now(&self) -> f64 {
        self.t
    }
    fn members(&self) -> Vec<M> {
        self.members.clone()
    }
    fn age_s(&self, m: M) -> f64 {
        if self.aged.contains(&m) {
            100.0
        } else {
            0.0
        }
    }
    fn ctx(&self, m: M) -> MemberCtx {
        MemberCtx {
            scenario: self.sc["scenario"].as_str().map(str::to_string),
            row: self.sc["row"].as_i64(),
            bubble: self.bubble.get(&m).copied().flatten(),
            tod: self.sc.get("tod").and_then(Value::as_f64),
        }
    }
    fn activity_time(&self) -> Option<i64> {
        Some((1000.0 + self.t * 10.0) as i64)
    }
    fn per_s(&self) -> f64 {
        10.0
    }
    fn beat(&mut self, m: M, name: &str, rows: Vec<Value>, why: Value, delay_s: f64) {
        let d = (delay_s * 1000.0).round() / 1000.0;
        self.rec(
            "beat",
            Some(m),
            json!({"name": name, "rows": rows, "delay": d, "why": why}),
        );
    }
    fn order(&mut self, m: M, bubble: i64, settle_s: f64, delay_s: f64) {
        self.rec(
            "order",
            Some(m),
            json!({"bubble": bubble, "delay": delay_s, "settle": settle_s}),
        );
    }
    fn spawn_block(&mut self, m: M, on: bool) -> bool {
        self.rec("block", Some(m), json!({ "on": on }));
        true
    }
    fn raid_active(&self) -> bool {
        self.raid_layer
    }
    fn raid_wipe(
        &mut self,
        m: M,
        _rule: &str,
        members: usize,
        delay_s: f64,
        notice: &str,
    ) -> Option<RaidAnswer> {
        if !self.raid_layer {
            return None;
        }
        if let Some(d) = self.raid_due.filter(|d| self.t < *d) {
            return Some(RaidAnswer {
                restart_in_s: d - self.t,
                dup: true,
            });
        }
        self.raid_due = Some(self.t + delay_s);
        self.rec(
            "raid",
            Some(m),
            json!({"members": members, "delay_s": delay_s, "notice": notice}),
        );
        Some(RaidAnswer {
            restart_in_s: delay_s,
            dup: false,
        })
    }
    fn schedule_kill(&mut self, m: M, rule: &str, after_s: f64) -> bool {
        if !self.raid_layer {
            return false;
        }
        self.rec("kill_timer", None, json!({ "after_s": after_s }));
        self.kills.push((m, rule.to_string()));
        true
    }
    fn kill(&mut self, m: M, _why: &str) -> bool {
        self.rec("kill", Some(m), json!({}));
        true
    }
    fn log(&mut self, kind: &'static str, member: Option<M>, _note: LogNote) {
        self.trace.push(json!([self.t, "log", member, kind]));
    }
}

fn run(doc: &Value, sc: &Value) -> Vec<Value> {
    let (rules, _) = load_rules(&doc["zones"]);
    let knobs = Knobs {
        raid: sc.get("raid").and_then(Value::as_bool).unwrap_or(true),
        mark: sc
            .get("revive_mark")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        ..Knobs::default()
    };
    let mut d = Darkness::new(rules, knobs);
    let n = sc["members"].as_u64().unwrap();
    let mut env = Fake {
        t: 0.0,
        members: (0..n).collect(),
        sc: sc.clone(),
        bubble: (0..n)
            .map(|m| (m, sc["bubble"].as_u64().map(|b| b as u8)))
            .collect(),
        raid_layer: sc
            .get("raid_layer")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        raid_due: None,
        trace: Vec::new(),
        kills: Vec::new(),
        aged: Vec::new(),
    };
    let slots = [
        SnapSlot {
            kind: 34,
            record: true,
        },
        SnapSlot {
            kind: 34,
            record: false,
        },
        SnapSlot {
            kind: 16,
            record: true,
        },
    ];
    for ev in sc["events"].as_array().unwrap() {
        env.t = ev["t"].as_f64().unwrap();
        let m = ev["m"].as_u64().unwrap();
        match ev["do"].as_str().unwrap() {
            "incident" => {
                let ints: Vec<i64> = ev["ints"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_i64().unwrap())
                    .collect();
                let names: Vec<String> = ev["names"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().into())
                    .collect();
                d.incident(&mut env, m, &ints, &names);
                for (k, rule) in std::mem::take(&mut env.kills) {
                    d.kill_due(&mut env, k, &rule);
                }
            }
            "bubble" => {
                env.bubble.insert(m, ev["bubble"].as_u64().map(|b| b as u8));
            }
            "snapshot" => {
                let b = ev["bubble"].as_u64().map(|b| b as u8);
                env.bubble.insert(m, b);
                let out = d.snapshot(&mut env, m, b, &slots);
                let hard: Vec<Value> = out
                    .hard
                    .iter()
                    .flatten()
                    .map(|(a, b, t, mk)| hard_wipe_value(*a, *b, *t, *mk))
                    .collect();
                let life = if out.life_hold { 0 } else { 3 };
                env.rec("snapshot", Some(m), json!({"hard": hard, "life": life}));
            }
            "leave" => {
                env.members.retain(|x| *x != m);
                d.leave(&mut env, m);
            }
            other => panic!("event {other}"),
        }
    }
    env.trace
}

#[test]
fn rules_equal_the_python() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let (rules, bad) = load_rules(&doc["zones"]);
    assert_eq!(json!(bad), doc["bad"]);
    let want = doc["rules"].as_array().unwrap();
    assert_eq!(rules.len(), want.len());
    for (r, w) in rules.iter().zip(want) {
        let mine = r.to_json();
        for (k, v) in mine.as_object().unwrap() {
            let theirs = w.get(k).cloned().unwrap_or(Value::Null);
            let equal = match (v.as_f64(), theirs.as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => *v == theirs,
            };
            assert!(equal, "rule {} field {k}: {v} vs {theirs}", r.id);
        }
    }
    assert_eq!(wipe_timer(60, 1234), doc["timer"]);
    assert_eq!(hard_wipe_value(true, false, None, 0), doc["null"]);
    for (bad_rule, field) in [
        (
            json!({"id": "x", "scenario": "s", "rows": [1], "bubbles": [1], "wipe": "fall"}),
            "wipe",
        ),
        (
            json!({"id": "x", "scenario": "s", "rows": [], "bubbles": "all"}),
            "rows",
        ),
        (
            json!({"id": "x", "scenario": "s", "rows": [1], "bubbles": "some"}),
            "bubbles",
        ),
        (
            json!({"id": "x", "scenario": "s", "rows": [1], "bubbles": "all", "wipe": "transfer"}),
            "checkpoint",
        ),
    ] {
        assert!(
            validate_rule(&bad_rule).unwrap_err().contains(field),
            "{field}"
        );
    }
}

#[test]
fn scenarios_equal_the_python() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut total = 0;
    for s in doc["scenarios"].as_array().unwrap() {
        let sc = &s["scenario"];
        let name = sc["name"].as_str().unwrap();
        let mine = run(&doc, sc);
        let want = s["trace"].as_array().unwrap();
        for (i, (a, b)) in mine.iter().zip(want).enumerate() {
            assert_eq!(a, b, "{name}: entry {i}");
        }
        assert_eq!(mine.len(), want.len(), "{name}: trace length\n{mine:#?}");
        total += want.len();
    }
    assert_eq!(total, 134, "every reference entry compared");
}

fn incident(ints: &[u16]) -> Incident {
    Incident {
        records: vec![ints.to_vec()],
        names: vec![],
        slots: vec![],
        killer: None,
        victim: None,
        data: vec![],
    }
}

/// The instance env: a Nightfall solo death (hold beat, Lifetime 0 in the next snapshot, the orbit beat 3 s later); the zones
/// file from the content store.
#[test]
fn nightfall_solo_on_an_instance() {
    let dir = std::env::temp_dir().join(format!("x3dark{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    std::fs::write(dir.join("zones.json"), doc["zones"].to_string()).unwrap();
    let settings = json!({"ah_player_sensor": false, "xdr_darkness": {"file": "zones.json"}});
    let slots = dump(json!([
        {"slot": 1, "bundle": "4786C0E0", "type": 34, "index": 1, "bubble": -1, "auth": "808004A4"},
        {"slot": 2, "bundle": "4786C0E0", "type": 16, "index": 3, "bubble": -1, "auth": "808008A3"}
    ]));
    let mut setup = Setup::new("cosmo_portal_1", settings.clone(), slots);
    setup
        .store
        .load_settings(settings.as_object().unwrap(), &|p| dir.join(p));
    let mut sc = setup.solo().build();
    sc.inst.set_join_activity(LinkId(1), 11);
    sc.join(1);
    sc.enter(1, 21);
    let snaps = sc.snapshots(1, 0);
    let last = snaps.last().expect("a snapshot");
    let hard = last
        .rows
        .iter()
        .find(|r| r.slot.kind == 34)
        .expect("the hard-wipe row");
    let RowBody::Value(v) = &hard.body else {
        panic!()
    };
    assert_eq!(
        (v.int_at(&[0]), v.int_at(&[1]), v.int_at(&[2])),
        (Some(1), Some(1), Some(2)),
        "armed, revive mark"
    );
    assert_ne!(last.lifetime.state, 0, "no hold while armed");
    let mark = sc.mark();
    sc.incident(1, incident(&[750]));
    sc.advance(100);
    let rows = sc.feature_rows(1, mark);
    assert!(!rows.is_empty(), "the hold beat went out");
    let held = rows[0].1.iter().find(|r| r.slot.kind == 34).unwrap();
    let RowBody::Value(v) = &held.body else {
        panic!()
    };
    assert_eq!((v.int_at(&[0]), v.int_at(&[1])), (Some(1), Some(0)));
    let m2 = sc.mark();
    sc.send(1, ClientMsg::Refresh { bubble: 21 });
    if let Some(s) = sc.snapshots(1, m2).last() {
        assert_eq!(s.lifetime.state, 0, "the hold: no spawn");
    }
    let m3 = sc.mark();
    sc.advance(3_500);
    let orbit = sc.feature_rows(1, m3);
    assert!(
        orbit
            .iter()
            .any(|(_, r)| r.iter().any(|x| x.slot.kind == 16)),
        "the orbit beat (Lifetime 8): {orbit:?}"
    );
    assert!(sc.logs("darkness").len() >= 3);
}

/// Y9 RAID-DZ `xdr_revive_only`: darkness marks a member whose (scenario, row) names a raid rule, once, while the raid layer is on
/// (`_rule` -> engine.xdr_revive_only); the host's beacon layer reads it from the bus (frontier-host tests/raid_revive.rs).
#[test]
fn a_raid_rule_marks_the_member_revive_only() {
    let dir = std::env::temp_dir().join(format!("y9dark{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let zones = json!({"rules": [
        {"id": "raid_t", "group": "raid", "scenario": "cosmo_portal_1", "rows": [11], "bubbles": "all", "wipe": "raid"},
        {"id": "nf_t", "scenario": "cosmo_portal_1", "rows": [12], "bubbles": "all", "wipe": "orbit", "respawn_kill": true}]});
    std::fs::write(dir.join("zones.json"), zones.to_string()).unwrap();
    let slots = dump(json!([
        {"slot": 1, "bundle": "4786C0E0", "type": 34, "index": 1, "bubble": -1, "auth": "808004A4"}
    ]));
    let run = |raid: bool, row: i32| -> Vec<LogNote> {
        let settings = json!({"ah_player_sensor": false, "xdr_darkness": {"file": "zones.json"},
                              "xdr_instance_beacon": {"raid": raid}});
        let mut setup = Setup::new("cosmo_portal_1", settings.clone(), slots.clone());
        setup
            .store
            .load_settings(settings.as_object().unwrap(), &|p| dir.join(p));
        let mut sc = setup.solo().build();
        sc.inst.set_join_activity(LinkId(1), row);
        sc.join(1);
        sc.enter(1, 21);
        sc.incident(1, incident(&[750]));
        sc.advance(100);
        sc.logs("darkness_revive_only")
    };
    let marked = run(true, 11);
    assert_eq!(marked.len(), 1, "once per member: {marked:?}");
    assert_eq!(marked[0].link, Some(LinkId(1)));
    assert_eq!(marked[0].get("rule"), Some(&LogValue::S("raid_t".into())));
    assert!(
        run(false, 11).is_empty(),
        "no raid layer: the raid rules are off"
    );
    assert!(
        run(true, 12).is_empty(),
        "a revive-only rule outside the raid group (the Nightfall) is not the engine mark"
    );
}

/// COF1-2: the beacon layer's FELL_OUT (a revive-only raider's body below the map while the fireteam is down) is that member's
/// death in a raid rule's zone: with the other members dead the fireteam wipe follows (one raid restart), with a member up the
/// faller is only recorded down, and outside a raid rule it is logged and nothing else.
#[test]
fn a_fall_out_of_the_map_with_the_fireteam_down_is_the_wipe() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let fake = |sc: &str, row: i64| Fake {
        t: 0.0,
        members: vec![0, 1, 2],
        sc: json!({"scenario": sc, "row": row}),
        bubble: (0..3).map(|m| (m, Some(7u8))).collect(),
        raid_layer: true,
        raid_due: None,
        trace: Vec::new(),
        kills: Vec::new(),
        aged: Vec::new(),
    };
    let dark = || {
        let (rules, _) = load_rules(&doc["zones"]);
        Darkness::new(
            rules,
            Knobs {
                raid: true,
                ..Knobs::default()
            },
        )
    };
    let kinds = |env: &Fake, k: &str| -> Vec<Value> {
        env.trace
            .iter()
            .filter(|e| e[1] == json!(k) || e[3] == json!(k))
            .cloned()
            .collect()
    };
    // prod 2026-10-29 18:51Z: two raiders dead in the abyss (raid_sardok, act_moon_m6_reactor row 177), the third falling
    let mut d = dark();
    let mut env = fake("act_moon_m6_reactor", 177);
    env.t = 10.0;
    d.incident(&mut env, 1, &[750], &[]);
    d.incident(&mut env, 2, &[750], &[]);
    assert!(
        kinds(&env, "raid").is_empty(),
        "two of three down: no wipe yet"
    );
    env.t = 25.0;
    d.fell_out(
        &mut env,
        0,
        "no living body for 10 s in bubble 7 (below z -920 (-1316.5): falling out of the map)",
    );
    assert_eq!(kinds(&env, "fell_out").len(), 1);
    assert_eq!(kinds(&env, "team_wipe").len(), 1, "{:?}", env.trace);
    let raid = kinds(&env, "raid");
    assert_eq!(
        raid.len(),
        1,
        "one raid restart for the fireteam: {:?}",
        env.trace
    );
    assert_eq!(raid[0][3]["members"], json!(3));
    let consumed: Vec<Value> = kinds(&env, "beat")
        .into_iter()
        .filter(|b| b[3]["name"] == json!("darkness:consumed"))
        .map(|b| b[2].clone())
        .collect();
    assert_eq!(
        consumed,
        vec![json!(0), json!(1), json!(2)],
        "every member gets the wipe's countdown"
    );

    // a teammate up: the faller is recorded down, no wipe (the beacon layer's respawn in place follows later)
    let mut d = dark();
    let mut env = fake("act_moon_m6_reactor", 177);
    d.incident(&mut env, 1, &[750], &[]);
    d.fell_out(&mut env, 0, "below z");
    assert!(
        kinds(&env, "raid").is_empty() && kinds(&env, "team_wipe").is_empty(),
        "{:?}",
        env.trace
    );
    assert_eq!(kinds(&env, "death").len(), 2);

    // not a raid rule's scenario: logged, nothing else
    let mut d = dark();
    let mut env = fake("cosmo_patrols_1", 40);
    d.fell_out(&mut env, 0, "below z");
    assert_eq!(kinds(&env, "fell_out").len(), 1);
    assert_eq!(env.trace.len(), 1, "{:?}", env.trace);
}

/// HBS1 (prod 2026-10-30 03:53Z, Sardok): a raider that loaded in without a body (black screen, no spawn incident ever) cannot revive
/// and cannot be revived; the two raiders with bodies going down is the wipe. A member that did spawn still holds the wipe back.
#[test]
fn a_member_without_a_body_does_not_hold_the_wipe_back() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let fake = || Fake {
        t: 0.0,
        members: vec![0, 1, 2],
        sc: json!({"scenario": "act_moon_m6_reactor", "row": 177}),
        bubble: (0..3).map(|m| (m, Some(7u8))).collect(),
        raid_layer: true,
        raid_due: None,
        trace: Vec::new(),
        kills: Vec::new(),
        aged: vec![0, 1, 2],
    };
    let dark = || {
        let (rules, _) = load_rules(&doc["zones"]);
        Darkness::new(
            rules,
            Knobs {
                raid: true,
                ..Knobs::default()
            },
        )
    };
    let wipes = |env: &Fake| {
        env.trace
            .iter()
            .filter(|e| e[1] == json!("raid"))
            .count()
    };
    // members 1 and 2 spawned (player_first_spawn: 214 / 721), member 0 never did; both bodies die -> the wipe
    let mut d = dark();
    let mut env = fake();
    for m in [1, 2] {
        d.incident(&mut env, m, &[214, 1277, 721], &["player_first_spawn".to_string()]);
    }
    env.t = 10.0;
    d.incident(&mut env, 1, &[750], &[]);
    assert_eq!(wipes(&env), 0, "one of two bodies still up");
    env.t = 20.0;
    d.incident(&mut env, 2, &[750], &[]);
    assert_eq!(wipes(&env), 1, "{:?}", env.trace);
    // the third member spawned too: the wipe waits for him
    let mut d = dark();
    let mut env = fake();
    for m in [0, 1, 2] {
        d.incident(&mut env, m, &[214, 1277, 721], &["player_first_spawn".to_string()]);
    }
    d.incident(&mut env, 1, &[750], &[]);
    d.incident(&mut env, 2, &[750], &[]);
    assert_eq!(wipes(&env), 0, "{:?}", env.trace);
}
