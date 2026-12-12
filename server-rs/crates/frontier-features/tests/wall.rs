//! X5-2: wall_x360 against the Python. fixtures/wall_reference.json (fixtures/dump_wall_reference.py): config_of, the beacon's mark and
//! the launch's decide on a fake clock, variant_of / with_variant, daily_reset, rewards_for, and complete() on three members (loot posts,
//! the delayed notices, the auto leave). The completion runs here in an instance: the Wall feature's world events + notices, with the
//! WorldServer's part (rewards_for + the posts + the reward notice) played by the test from the event's fields.

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_features::bus::{BeatFired, BEAT};
use frontier_features::cosmo::custom_fields;
use frontier_features::wall::{self, Marks};
use frontier_instance::*;
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/wall_reference.json");
const HOST: u64 = 0x0300_0000_0000_1234;

fn doc() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn obj(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// numbers compared as f64 (the Python writes 240.0 where JSON from Rust keeps 240)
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
fn config_variant_daily_rewards_equal_the_python() {
    let d = doc();
    let mut n = 0;
    for pair in d["config_of"].as_array().unwrap() {
        let mut s = Map::new();
        if !pair[0].is_null() {
            s.insert("xdr_wall".into(), pair[0].clone());
        }
        let got = wall::config_of(&s)
            .map(Value::Object)
            .unwrap_or(Value::Null);
        assert!(
            same(&got, &pair[1]),
            "config_of({}) = {got} vs {}",
            pair[0],
            pair[1]
        );
        n += 1;
    }
    let cfg = wall::config_of(&obj(
        &json!({"xdr_wall": {"overlay_consoles": ["0009F10000000009", "0009f1000000000a"]}}),
    ))
    .unwrap();
    let v = &d["variant_of"];
    assert!(same(&Value::Object(wall::variant_of(&cfg, false)), &v[0]));
    assert!(same(&Value::Object(wall::variant_of(&cfg, true)), &v[1]));
    let raw = obj(
        &json!({"x": 1, "ah_activity_variants": {"40": {"sandbox": "p"}, "126": {"sandbox": "old"}}}),
    );
    let base = obj(&raw["ah_activity_variants"]);
    assert!(same(
        &Value::Object(wall::with_variant(&raw, &base, &cfg, true)),
        &d["with_variant"]
    ));
    n += 3;
    for t in d["daily_reset"].as_array().unwrap() {
        assert_eq!(
            wall::daily_reset(t[0].as_f64().unwrap(), t[1].as_i64().unwrap()),
            t[2].as_i64().unwrap(),
            "{t}"
        );
        n += 1;
    }
    let mut rec = Map::new();
    for r in d["rewards_for"].as_array().unwrap() {
        let (tables, daily, day) = wall::rewards_for(&mut rec, r[0].as_f64().unwrap(), &cfg);
        assert!(
            same(
                &json!({"tables": tables, "daily": daily, "day": day}),
                &r[1]
            ),
            "{r}"
        );
        assert!(same(&Value::Object(rec.clone()), &r[2]), "{r}");
        n += 1;
    }
    assert_eq!(n, 5 + 3 + 15 + 5);
}

#[test]
fn marks_and_decisions_equal_the_python() {
    let d = doc();
    let cfg = wall::config_of(&obj(
        &json!({"xdr_wall": {"overlay_consoles": ["0009F10000000009", "0009f1000000000a"]}}),
    ))
    .unwrap();
    let mut marks = Marks::default();
    let mut n = 0;
    for s in d["marks"].as_array().unwrap() {
        let now = s[0].as_f64().unwrap();
        match s[1].as_str().unwrap() {
            "mark" => {
                let members: Vec<(i64, Option<String>)> = s[3]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| (m[0].as_i64().unwrap(), m[1].as_str().map(str::to_string)))
                    .collect();
                let (k, _boss, _line) = marks.mark(&cfg, s[2].as_str().unwrap(), &members, now);
                assert_eq!(k as i64, s[4].as_i64().unwrap(), "{s}");
                let pending: BTreeMap<String, bool> = marks
                    .pending
                    .iter()
                    .map(|(c, m)| (format!("{c:016x}"), m.boss))
                    .collect();
                let want: BTreeMap<String, bool> = s[5]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_bool().unwrap()))
                    .collect();
                assert_eq!(pending, want, "{s}");
            }
            "decide" => {
                let got = marks.decide(&cfg, s[3].as_i64().unwrap(), s[2].as_i64().unwrap(), now);
                let (wall_, boss, decided) = match &got {
                    Some(dd) => (dd.wall, dd.boss, true),
                    None => (false, false, false),
                };
                assert_eq!(
                    (wall_, boss, decided),
                    (
                        s[4].as_bool().unwrap(),
                        s[5].as_bool().unwrap(),
                        s[6].as_bool().unwrap()
                    ),
                    "{s}"
                );
            }
            other => panic!("{other}"),
        }
        n += 1;
    }
    assert_eq!(n, 12);
}

/// fires a beat when told (the script's BeatFired)
struct Fire;
impl Feature for Fire {
    fn name(&self) -> &'static str {
        "fire"
    }
    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        if let InstanceEvent::Command { name, args } = ev {
            if name == "fire" {
                api.raise_any(
                    BEAT,
                    Arc::new(BeatFired {
                        name: args[0].clone(),
                        source: None,
                        bubble: None,
                        rows: Arc::new(Vec::new()),
                    }),
                );
            }
        }
    }
}

fn run(settings: Value, records: &mut BTreeMap<i64, Map<String, Value>>, now_s: f64) -> Vec<Value> {
    let mut cfg = InstanceConfig {
        idle_interval_ms: 0,
        snapshot_wait_ms: 0,
        ..InstanceConfig::default()
    };
    cfg.mode = Mode::Shared;
    let info = InstanceInfo {
        host_id: HOST,
        scenario: ScenarioInfo::named("act_cosmo_m0_highway", 64, 112),
        wall_offset_ms: 1_700_000_000_000,
    };
    let mut inst = Instance::new(cfg, info, 1000);
    let s = obj(&settings);
    assert!(
        wall::feature(&s, "act_cosmo_m0_highway").is_none(),
        "the story's section: no Wall feature"
    );
    inst.add_feature(Box::new(Fire));
    inst.add_feature(Box::new(
        wall::feature(&s, "act_cosmo_m0_highway@wall").unwrap(),
    ));
    let mut now: Millis = 1000;
    let mut out: Vec<(Millis, Output)> = Vec::new();
    for i in 0..3u8 {
        now += 1;
        let identity = JoinIdentity::new(
            [0x5c, 0, 0, 0, 0, 0, 0, i + 1],
            300 + i as i64,
            800 + i as i64,
        );
        out.extend(
            inst.handle(
                now,
                Input::Join(JoinRequest {
                    link: LinkId(i as u64 + 1),
                    identity,
                    session: HOST,
                }),
            )
            .into_iter()
            .map(|o| (now, o)),
        );
    }
    now += 1;
    let t0 = now;
    for name in ["other_beat", "wall_boss_done", "wall_boss_done"] {
        out.extend(
            inst.handle(
                now,
                Input::Command(Command::Feature {
                    name: "fire".into(),
                    args: vec![name.into()],
                }),
            )
            .into_iter()
            .map(|o| (now, o)),
        );
    }
    for _ in 0..100 {
        let Some(t) = inst.next_wake() else { break };
        if t > t0 + 60_000 {
            break;
        }
        now = t.max(now);
        out.extend(inst.handle(now, Input::Wake).into_iter().map(|o| (now, o)));
    }
    // the trace in the Python's form: the WorldServer's posts at the completion, then the delayed effects sorted by delay
    let mut posts = Vec::new();
    let mut later: Vec<(f64, usize, Value)> = Vec::new();
    for (t, o) in &out {
        let Output::Event(e) = o else { continue };
        let at = t.saturating_sub(t0) as f64 / 1000.0;
        if let Some(n) = e.as_notice() {
            later.push((
                at,
                later.len(),
                json!([
                    "notice",
                    n.account_id + 500,
                    n.nid,
                    n.title,
                    n.sub,
                    n.countdown_s,
                    n.ttl_s,
                    n.cls
                ]),
            ));
            continue;
        }
        let WorldEvent::Custom { topic, data } = e else {
            continue;
        };
        let f = custom_fields(data).unwrap();
        match topic.as_str() {
            "wall_complete" => {
                let cid = f["character_id"].as_i64().unwrap();
                let wcfg = obj(
                    &json!({"clear_table": f["clear_table"], "daily_table": f["daily_table"], "daily_hour": f["daily_hour"]}),
                );
                let (tables, daily, _) =
                    wall::rewards_for(records.entry(cid).or_default(), now_s, &wcfg);
                for tb in tables {
                    posts.push(json!(["post", cid, tb, f["beat"]]));
                }
                if let Some(r) = f.get("reward_notice").filter(|r| !r.is_null()) {
                    let sub = if daily { &r["sub_daily"] } else { &r["sub"] };
                    later.push((
                        r["delay_s"].as_f64().unwrap(),
                        later.len(),
                        json!([
                            "notice", cid, r["nid"], r["title"], sub, null, r["ttl_s"], r["cls"]
                        ]),
                    ));
                }
            }
            "auto_leave" => later.push((
                at,
                later.len(),
                json!(["auto_leave", f["character_id"], f["area"]]),
            )),
            _ => {}
        }
    }
    later.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
    let mut trace = posts;
    for (at, _, e) in later {
        trace.push(json!(["at", at]));
        trace.push(e);
    }
    trace
}

#[test]
fn completion_equals_the_python() {
    let d = doc();
    let now_s = d["rewards_for"][4][0].as_f64().unwrap();
    let mut records: BTreeMap<i64, Map<String, Value>> = BTreeMap::new();
    let mut n = 0;
    for c in d["complete"].as_array().unwrap() {
        records.insert(
            801,
            obj(&json!({"day": wall::daily_reset(now_s, 17), "clears": 4, "last": 0})),
        );
        let settings = json!({"xdr_wall": {"auto_leave_s": c["auto_leave_s"], "reward_notice": c["reward_notice"]}});
        let got = run(settings, &mut records, now_s);
        let want = c["trace"].as_array().unwrap();
        assert_eq!(got.len(), want.len(), "{}: {got:?}\nvs {want:?}", c["name"]);
        for (g, w) in got.iter().zip(want) {
            assert!(same(g, w), "{}: {g} vs {w}", c["name"]);
            n += 1;
        }
    }
    assert_eq!(n, 23 + 9);
}
