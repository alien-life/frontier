//! Differential check against the Python: tests/fixtures/python_reference.json holds, per scenario and member, every message
//! destiny_re's activity host sent (in delivery order), reduced to domain fields. It was produced by
//! tests/fixtures/dump_python_reference.py (run with /tmp/uc_venv/bin/python; it drives the Python's own
//! tests/test_bubble_authority.py scene). The same scenarios run here; the reduced sequences must be equal.

mod common;
use common::*;
use frontier_instance::*;
use serde_json::{json, Value};

fn reduce(m: &HostMsg) -> Value {
    let st = step(m);
    let auth = |t: &AuthTable| -> Value {
        t.iter()
            .map(|(b, r)| (b.to_string(), json!(r.sequence)))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    let mut v = json!({ "step": st });
    let o = v.as_object_mut().unwrap();
    match m {
        HostMsg::Membership(b) => {
            o.insert("generation".into(), json!(b.generation));
            o.insert(
                "rows".into(),
                json!(b
                    .rows
                    .iter()
                    .map(|r| json!([
                        r.handle,
                        r.acks
                            .iter()
                            .map(|(k, s)| json!([k, s]))
                            .collect::<Vec<_>>()
                    ]))
                    .collect::<Vec<_>>()),
            );
            o.insert("order".into(), json!(b.order.map(|x| x.state).unwrap_or(0)));
        }
        HostMsg::Snapshot(s) => {
            o.insert("promote".into(), json!(s.promote));
            o.insert("authority".into(), auth(&s.table));
            if !s.released.is_empty() {
                o.insert(
                    "released".into(),
                    s.released
                        .iter()
                        .map(|(b, q)| (b.to_string(), json!(q)))
                        .collect::<serde_json::Map<_, _>>()
                        .into(),
                );
            }
        }
        HostMsg::Authority(a) => {
            o.insert("promote".into(), json!(a.promote));
            o.insert("authority".into(), auth(&a.table));
            if !a.released.is_empty() {
                o.insert(
                    "released".into(),
                    a.released
                        .iter()
                        .map(|(b, q)| (b.to_string(), json!(q)))
                        .collect::<serde_json::Map<_, _>>()
                        .into(),
                );
            }
        }
        HostMsg::Purge { sequence, mask, .. } => {
            o.insert("sequence".into(), json!(sequence));
            o.insert("count".into(), json!(mask.count()));
        }
        HostMsg::AdvanceEpoch { sequence } => {
            o.insert("sequence".into(), json!(sequence));
            o.insert("count".into(), Value::Null);
        }
        HostMsg::Claim { epoch, mask, .. } => {
            o.insert("epoch".into(), json!(epoch));
            o.insert("count".into(), json!(mask.count()));
        }
        HostMsg::JoinResult { epoch, .. } => {
            o.insert("epoch".into(), json!(epoch));
        }
        _ => {}
    }
    v
}

fn ours(s: &Scene, who: &str) -> Vec<Value> {
    s.sent(who, 0).iter().map(reduce).collect()
}

fn python(scenario: &str, who: &str) -> Vec<Value> {
    let doc: Value = serde_json::from_str(include_str!("fixtures/python_reference.json")).unwrap();
    let mut v: Vec<Value> = doc[scenario][who]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["step"] != "manager_reply")
        .cloned()
        .collect();
    // the Python's authority "table" of a solo-shaped snapshot is a dict of every row: normalise the absent "released"
    for m in v.iter_mut() {
        if let Some(o) = m.as_object_mut() {
            if o.get("released")
                .is_some_and(|r| r.as_object().is_some_and(|x| x.is_empty()))
            {
                o.remove("released");
            }
        }
    }
    v
}

fn compare(scenario: &str, s: &Scene) {
    for who in ["A", "F"] {
        let (p, r) = (python(scenario, who), ours(s, who));
        for (i, (a, b)) in p.iter().zip(r.iter()).enumerate() {
            let mut b = b.clone();
            if a.get("rows").is_some_and(|x| x.is_null()) {
                b["rows"] = Value::Null; // (not in the Python's log line: see the dump script)
            }
            let b = &b;
            assert_eq!(a, b, "{scenario} member {who} message {i}");
        }
        assert_eq!(
            p.len(),
            r.len(),
            "{scenario} member {who}: python {} messages, rust {}",
            p.len(),
            r.len()
        );
    }
}

#[test]
fn legacy_walk_matches_the_python() {
    let mut s = Scene::new(InstanceConfig::default());
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("A", 13, Some(7), 3, Some(7));
    s.enter("A", 7, Some(13), 4, Some(13));
    s.k21("A", 104, Some(56), 5, 2);
    compare("legacy_walk", &s);
}

#[test]
fn staging_gone_matches_the_python() {
    let cfg = InstanceConfig {
        epoch_lockstep: ScenarioScoped::On,
        index_scheme: IndexScheme::Pool {
            join_grant: 500,
            quarantine_ms: 300_000,
        },
        member_index_reuse: MemberIndexReuse::Above,
        ..InstanceConfig::bt2()
    };
    let mut s = Scene::new(cfg);
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.enter("A", 6, Some(7), 3, Some(7));
    s.k26("A", 40..60);
    s.close("A");
    s.advance(1100);
    s.k26("F", 0..500);
    compare("staging_gone", &s);
}

#[test]
fn order_per_member_matches_the_python() {
    let mut s = Scene::new(InstanceConfig {
        transfer_per_member: true,
        ..InstanceConfig::default()
    });
    s.enter1("A", 7);
    s.enter1("F", 7);
    s.start_order("A", 13);
    s.arrive("A", 13 << 3);
    s.k17("F", 13);
    s.arrive("F", 13 << 3);
    compare("order_per_member", &s);
}
