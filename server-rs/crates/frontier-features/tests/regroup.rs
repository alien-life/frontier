//! X5-1: the ST-6 regroup (activityhost._mm_regroup) under prod's two wrappers (instance_fireteam_x360's filter, regroup_notice_x360)
//! against the Python. fixtures/regroup_reference.json (fixtures/dump_regroup_reference.py) holds, per scenario, what the Python did on
//! one leave; `regroup::plan` must do the same. Then the feature in an instance: a shared Tower whose matchmaking host closes.

mod common;

use std::collections::BTreeSet;

use common::*;
use frontier_features::regroup::{self, plan, Plan, RegroupCfg, Rem};
use frontier_instance::*;
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/regroup_reference.json");

fn rem(i: i64) -> Rem {
    Rem {
        index: i as u8,
        account_id: 100 + i,
        character_id: 9000 + i,
    }
}

fn trace_of(p: &Plan, cfg: &RegroupCfg, row: i64) -> Vec<Value> {
    let mut t = Vec::new();
    for (what, f) in &p.filter_logs {
        t.push(json!(["filter", what, f]));
    }
    if let Some(s) = &p.skipped {
        t.push(json!(["skipped", s]));
    }
    let g = |x: f64| {
        if x.fract() == 0.0 {
            format!("{}", x as i64)
        } else {
            format!("{x}")
        }
    };
    if let Some(f) = p.first {
        t.push(json!([
            "chain",
            f.character_id,
            [row.to_string(), g(cfg.delay)]
        ]));
    }
    for m in &p.later {
        t.push(json!([
            "later",
            cfg.delay + cfg.stagger,
            m.index,
            [row.to_string(), "noend", "orbit"]
        ]));
    }
    if let Some((to, title, sub, c, ttl)) = &p.notice {
        for m in to {
            t.push(json!([
                "notice", m.index, "regroup", title, sub, c, ttl, "world"
            ]));
        }
    }
    t
}

/// JSON numbers compared as f64 (the Python writes 75.0, Rust 75)
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn regroup_plans_equal_the_python() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut entries = 0;
    let mut scenarios = 0;
    for s in doc.as_array().unwrap() {
        let name = s["name"].as_str().unwrap();
        let settings = s["settings"].as_object().unwrap().clone();
        let row = s["row"].as_i64().unwrap();
        let want: Vec<Value> = s["trace"].as_array().unwrap().clone();
        let Some(cfg) = RegroupCfg::from_settings(&settings, None) else {
            assert!(
                want.is_empty(),
                "{name}: the regroup is off here, the Python did {want:?}"
            );
            scenarios += 1;
            continue;
        };
        let leaver = rem(s["leaver"].as_i64().unwrap());
        let remaining: Vec<Rem> = s["remaining"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| rem(i.as_i64().unwrap()))
            .collect();
        let chained: BTreeSet<i64> = s["chained"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_i64)
            .collect();
        let leaders = s["leaders"].as_object().unwrap().clone();
        let reason = if s["kind14"].as_bool().unwrap() {
            LeaveReason::LeaveRequest
        } else {
            LeaveReason::Closed
        };
        let p = plan(
            &cfg,
            row,
            leaver,
            reason,
            &remaining,
            &|a| chained.contains(&a),
            &|a| leaders.get(&a.to_string()).and_then(Value::as_i64),
        );
        let got = trace_of(&p, &cfg, row);
        assert_eq!(got.len(), want.len(), "{name}: {got:?} vs {want:?}");
        for (g, w) in got.iter().zip(&want) {
            assert!(same(g, w), "{name}: {g} vs {w}");
            entries += 1;
        }
        scenarios += 1;
    }
    assert_eq!(scenarios, 16, "every scenario compared");
    assert_eq!(entries, 36, "every trace entry compared");
}

#[test]
fn pvp_rows_and_text_settings() {
    let s = json!({"ah_mm_regroup": "on", "ah_mm_host": 1, "ah_mm_regroup_rows": ["pvp", 40]});
    let pvp: BTreeSet<i64> = [500, 501].into_iter().collect();
    let c = RegroupCfg::from_settings(s.as_object().unwrap(), Some(&pvp)).unwrap();
    assert_eq!(c.rows, Some([40, 500, 501].into_iter().collect()));
    let off = json!({"ah_mm_regroup": "false", "ah_mm_host": true});
    assert!(RegroupCfg::from_settings(off.as_object().unwrap(), None).is_none());
}

fn customs(out: &[(Millis, Output)], topic: &str) -> usize {
    out.iter()
        .filter(
            |(_, o)| matches!(o, Output::Event(WorldEvent::Custom { topic: t, .. }) if t == topic),
        )
        .count()
}

#[test]
fn shared_tower_host_closes() {
    let settings = json!({"ah_mm_regroup": true, "ah_mm_host": true, "ah_mm_regroup_rows": [0, 40, 41],
                          "xdr_regroup_notice": {"enabled": true}});
    let mut cfg = InstanceConfig {
        idle_interval_ms: 0,
        snapshot_wait_ms: 0,
        ..InstanceConfig::default()
    };
    cfg.mode = Mode::Shared;
    cfg.mm_host = true;
    let mut info = ScenarioInfo::named("tower", 64, 7 << 3);
    info.activity_index = 0;
    let mut inst = Instance::new(
        cfg,
        InstanceInfo {
            host_id: HOST,
            scenario: info,
            wall_offset_ms: 1_700_000_000_000,
        },
        1000,
    );
    inst.add_feature(Box::new(
        regroup::feature(settings.as_object().unwrap(), None, 0).unwrap(),
    ));
    let mut out: Vec<(Millis, Output)> = Vec::new();
    let mut now = 1000;
    for n in 1..=3u64 {
        now += 10;
        let identity = JoinIdentity::new(machine(n as u8), 20 + n as i64, 100 + n as i64);
        for o in inst.handle(
            now,
            Input::Join(JoinRequest {
                link: LinkId(n),
                identity,
                session: HOST,
            }),
        ) {
            out.push((now, o));
        }
    }
    // a member that is not the host leaves: nothing
    now += 10;
    let mark = out.len();
    out.extend(
        inst.handle(now, Input::Closed { link: LinkId(2) })
            .into_iter()
            .map(|o| (now, o)),
    );
    assert_eq!(customs(&out[mark..], "mm_regroup_record"), 0);
    // the host leaves with two left: link 3 is the new host (chain now), nobody else -> no later record; the notice to it
    now += 10;
    let mark = out.len();
    out.extend(
        inst.handle(now, Input::Closed { link: LinkId(1) })
            .into_iter()
            .map(|o| (now, o)),
    );
    let chains: Vec<&ContentEvent> = out[mark..]
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Content(c @ ContentEvent::Chain { .. })) => Some(c),
            _ => None,
        })
        .collect();
    // with one member left the Python does nothing (len(live) < 2)
    assert!(chains.is_empty(), "{chains:?}");
    // three again: 4 and 5 join, 3 is the host now and leaves
    for n in 4..=5u64 {
        now += 10;
        let identity = JoinIdentity::new(machine(n as u8), 20 + n as i64, 100 + n as i64);
        out.extend(
            inst.handle(
                now,
                Input::Join(JoinRequest {
                    link: LinkId(n),
                    identity,
                    session: HOST,
                }),
            )
            .into_iter()
            .map(|o| (now, o)),
        );
    }
    now += 10;
    let mark = out.len();
    out.extend(
        inst.handle(now, Input::Closed { link: LinkId(3) })
            .into_iter()
            .map(|o| (now, o)),
    );
    let ev: Vec<&WorldEvent> = out[mark..]
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(e) => Some(e),
            _ => None,
        })
        .collect();
    let chain = ev
        .iter()
        .find_map(|e| match e {
            WorldEvent::Content(ContentEvent::Chain {
                character_id,
                activity,
                seconds,
                noend,
                ..
            }) => Some((*character_id, *activity, *seconds, *noend)),
            _ => None,
        })
        .expect("the new host's chain");
    assert_eq!(chain, (104, 0, 15.0, false));
    assert_eq!(customs(&out[mark..], "mm_regroup_record"), 1);
    let notices: Vec<i64> = ev
        .iter()
        .filter_map(|e| e.as_notice())
        .map(|n| n.account_id)
        .collect();
    assert_eq!(notices, vec![24, 25]);
}
