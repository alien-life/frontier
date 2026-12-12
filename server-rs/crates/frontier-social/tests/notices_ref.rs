//! Parity with crucible_notice_x360.py and mission_notice_x360.py: tools/notices_ref.py fed grants to the Python layers (fake hub, fake
//! clock, no timer thread) and recorded the notices and log lines (tests/data/notices_ref.json); the same grants through
//! frontier_social::notices must give the same.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::notices::{self, BeatInfo, Kind, LootGrant, RewardNotices};
use serde_json::{json, Map, Value};

#[test]
fn reward_notices_match_the_python() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/notices_ref.json");
    let doc: Value =
        serde_json::from_slice(&std::fs::read(path).expect("notices_ref.json")).expect("json");
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 100.0,
        ..World::default()
    }));
    let p = doc["player"].as_str().unwrap().to_string();
    world
        .lock()
        .unwrap()
        .conns
        .entry(p.clone())
        .or_default()
        .conns
        .push(false);
    let logs: Arc<Mutex<Vec<Value>>> = Arc::default();
    let mk = |kind: Kind| {
        let l2 = logs.clone();
        let beats = doc["beats"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    BeatInfo {
                        end: v["end"].as_bool().unwrap(),
                        kind: v["kind"].as_str().unwrap().into(),
                        name: v["name"].as_str().map(String::from),
                        scenario: v["scenario"].as_str().map(String::from),
                    },
                )
            })
            .collect();
        RewardNotices::new(
            kind,
            notices::config(kind, &Map::new()).unwrap(),
            beats,
            Arc::new(FakeHub(world.clone())),
            Arc::new(SimEnv(world.clone())),
            Arc::new(move |feature: &str, f: Vec<(String, Value)>| {
                let m: Map<String, Value> = f.into_iter().collect();
                l2.lock().unwrap().push(json!([feature, m]));
            }),
        )
    };
    let (cru, mis) = (mk(Kind::Crucible), mk(Kind::Mission));
    let (mut n, mut bad) = (0, Vec::new());
    for (i, (step, want)) in doc["steps"]
        .as_array()
        .unwrap()
        .iter()
        .zip(doc["outputs"].as_array().unwrap())
        .enumerate()
    {
        world.lock().unwrap().sent.clear();
        logs.lock().unwrap().clear();
        let layer = step["layer"].as_str().unwrap();
        let got = match layer {
            "crucible" | "mission" => {
                let l = if layer == "crucible" { &cru } else { &mis };
                let mut out = json!({});
                match step["op"].as_str().unwrap() {
                    "grant" => l.collect(&LootGrant::from_json(&step["g"]).unwrap()),
                    "flush" => out["reached"] = json!(l.flush(&p)),
                    _ => world.lock().unwrap().clock += step["s"].as_f64().unwrap(),
                }
                let sent: Vec<Value> = world.lock().unwrap().sent.clone();
                out["sent"] = json!(sent);
                out["logs"] =
                    Value::Array(logs.lock().unwrap().iter().map(|l| l[1].clone()).collect());
                out
            }
            "fit" => {
                let parts: Vec<String> = step["parts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                let f = notices::fit(&parts, step["max"].as_u64().unwrap() as usize);
                json!({"fit": f, "fit_m": f})
            }
            _ => json!({"short": notices::short_name(step["name"].as_str().unwrap())}),
        };
        // the Python log lines carry the feature as the logger's first argument: compare the fields
        let mut want = want.clone();
        if let Some(l) = want.get_mut("logs").and_then(Value::as_array_mut) {
            for x in l.iter_mut() {
                let mut m = x[1].as_object().cloned().unwrap();
                m.insert("what".into(), x[1]["what"].clone());
                *x = Value::Object(m);
            }
        }
        n += 1;
        if let Some(d) = first_diff(&want, &got, "") {
            bad.push(format!("step {i} {step}: {d}"));
        }
    }
    for b in &bad {
        eprintln!("DIFF {}", b.chars().take(500).collect::<String>());
    }
    eprintln!(
        "notices_ref: {}/{} steps equal to the Python",
        n - bad.len(),
        n
    );
    assert!(bad.is_empty());
}
