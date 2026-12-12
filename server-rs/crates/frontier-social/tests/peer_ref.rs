//! Parity with peer_watch_x360.py `observe`: tools/peer_ref.py drove a five-member instance's kind 44 / 45 / 21 observations through the
//! Python and recorded the `peer_watch` lines (tests/data/peer_ref.json); the same observations through frontier_social::peer_watch.

mod common;

use common::first_diff;
use frontier_social::peer_watch::{self, Observation, PeerMember, PeerWatch};
use serde_json::{json, Map, Value};

#[test]
fn peer_watch_matches_the_python() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/peer_ref.json");
    let doc: Value =
        serde_json::from_slice(&std::fs::read(path).expect("peer_ref.json")).expect("json");
    let members: Vec<PeerMember> = doc["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| PeerMember {
            index: m["i"].as_i64(),
            player: m["player"].as_str().map(String::from),
            machine: m["machine"].as_str().map(String::from),
            bubble: m["bubble"].as_i64(),
        })
        .collect();
    let host = doc["host_id"].as_u64().unwrap();
    let cfg =
        peer_watch::config(&json!({"xdr_peer_watch": {}}).as_object().cloned().unwrap()).unwrap();
    let mut pw = PeerWatch::new(cfg);
    let (mut n, mut bad, mut lines) = (0, Vec::new(), 0);
    for (i, (o, want)) in doc["obs"]
        .as_array()
        .unwrap()
        .iter()
        .zip(doc["lines"].as_array().unwrap())
        .enumerate()
    {
        let me = &members[o["m"].as_u64().unwrap() as usize];
        let obs = match o["kind"].as_i64().unwrap() {
            44 => Observation::LagSwitch(
                o["named"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect(),
            ),
            45 => Observation::Quality(
                o["q"][0].as_f64().unwrap(),
                o["q"][1].as_f64().unwrap(),
                o["q"][2].as_f64().unwrap(),
            ),
            21 => Observation::Transfer(
                o["x"][0].as_i64(),
                o["x"][1].as_i64(),
                o["x"][2].as_i64(),
                o["x"][3].as_i64(),
            ),
            _ => Observation::Other,
        };
        let got: Vec<Value> = pw
            .observe(host, me, &obs, &members, o["t"].as_f64().unwrap())
            .into_iter()
            .map(|f| Value::Object(f.into_iter().collect::<Map<String, Value>>()))
            .collect();
        lines += got.len();
        n += 1;
        if let Some(d) = first_diff(want, &json!(got), "") {
            bad.push(format!("obs {i}: {d}"));
        }
    }
    for b in bad.iter().take(10) {
        eprintln!("DIFF {}", b.chars().take(400).collect::<String>());
    }
    eprintln!(
        "peer_ref: {}/{} observations equal ({lines} lines)",
        n - bad.len(),
        n
    );
    assert!(lines >= 4);
    assert!(bad.is_empty());
}
