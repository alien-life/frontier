//! X7: peer_watch_x360's feed in the assembled server. The server assembled from the 360 world's rules plus staging's peer_watch.txt
//! (`xdr_peer_watch`) installs the activity host's PeerFeed; frontier-host's observations (PeerObs / PeerMemberInfo, X1c's peer.rs) given
//! to that adapter write the `peer_watch` lines of peer_watch_x360.py's own reference run (frontier-social tests/data/peer_ref.json,
//! X4's tools/peer_ref.py) into server.jsonl.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use frontier_host::peer::{PeerFeed, PeerMemberInfo, PeerObs};
use frontier_shell::{config, Core};
use serde_json::{json, Map, Value};

const ROOT: &str = "/home/cats/Documents/Development/Destiny";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn peer_feed_writes_the_pythons_lines() {
    let layer = format!("{ROOT}/XeniaDestiny/server/layers/peer_watch.txt");
    if !Path::new(&layer).exists() {
        eprintln!("skipped: no checkout at {ROOT}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frontier-peer-feed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("config.json");
    std::fs::write(
        &cfg,
        json!({"tcp_port": 0, "rules_reload_s": 0, "path_map": {"/rpcs3/": format!("{ROOT}/")}})
            .to_string(),
    )
    .unwrap();
    let pw_line = std::fs::read_to_string(&layer)
        .unwrap()
        .lines()
        .find(|l| l.starts_with("bap-gateway.xdr_peer_watch="))
        .expect("the xdr_peer_watch line")
        .to_string();
    let args: Vec<String> = vec![
        "--run-dir".into(),
        dir.display().to_string(),
        "--config".into(),
        cfg.display().to_string(),
        "--rules-base".into(),
        format!("{ROOT}/destiny_re/server/rules.json"),
        "--rules-patch".into(),
        format!("{ROOT}/XeniaDestiny/server/rules_patch_x360.json"),
        "--settings".into(),
        format!("{ROOT}/XeniaDestiny/server/settings_x360.txt"),
        "--rule-set".into(),
        format!(
            "bap-gateway.ws_state_file={}",
            serde_json::to_string(&dir.join("accounts.json")).unwrap()
        ),
        "--rule-set".into(),
        r#"bap-gateway.ws_content_root="/home/cats/Documents/Development/Destiny/destiny_re""#
            .into(),
        "--rule-set".into(),
        pw_line,
    ];
    let core = Core::open(config::load(&args, &HashMap::new()).unwrap()).unwrap();
    let a = frontier_server::assemble(&core, frontier_server::Options::default());
    assert!(
        a.peer_feed,
        "the host's peer feed is installed with xdr_peer_watch on"
    );
    let feed =
        frontier_server::peer_feed::SocialPeerFeed(a.social.peer_sink().expect("the peer watch"));

    let doc: Value = serde_json::from_slice(
        &std::fs::read(format!(
            "{ROOT}/XeniaDestiny/server-rs/crates/frontier-social/tests/data/peer_ref.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let members: Vec<PeerMemberInfo> = doc["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| PeerMemberInfo {
            index: m["i"].as_i64(),
            player: m["player"].as_str().map(String::from),
            machine: m["machine"].as_str().map(String::from),
            bubble: m["bubble"].as_i64(),
        })
        .collect();
    let host = doc["host_id"].as_u64().unwrap();
    let mut want: Vec<Value> = Vec::new();
    for (o, lines) in doc["obs"]
        .as_array()
        .unwrap()
        .iter()
        .zip(doc["lines"].as_array().unwrap())
    {
        let me = &members[o["m"].as_u64().unwrap() as usize];
        let obs = match o["kind"].as_i64().unwrap() {
            44 => PeerObs::LagSwitch(
                o["named"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect(),
            ),
            45 => PeerObs::Quality(
                o["q"][0].as_f64().unwrap(),
                o["q"][1].as_f64().unwrap(),
                o["q"][2].as_f64().unwrap(),
            ),
            21 => PeerObs::Transfer(
                o["x"][0].as_i64(),
                o["x"][1].as_i64(),
                o["x"][2].as_i64(),
                o["x"][3].as_i64(),
            ),
            _ => PeerObs::Other,
        };
        feed.observe(host, me, &obs, &members, o["t"].as_f64().unwrap());
        want.extend(lines.as_array().unwrap().iter().cloned());
    }
    feed.forget(host);
    assert!(want.len() >= 4);
    // the lines in server.jsonl (the Logger batches: wait for them)
    let path = dir.join("server/server.jsonl");
    let mut got: Vec<Map<String, Value>> = Vec::new();
    for _ in 0..100 {
        got = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["note"] == "peer_watch")
            .filter_map(|v| v.as_object().cloned())
            .collect();
        if got.len() >= want.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(got.len(), want.len(), "peer_watch lines in server.jsonl");
    for (g, w) in got.iter().zip(&want) {
        for (k, v) in w.as_object().unwrap() {
            assert_eq!(g.get(k), Some(v), "field {k}: {g:?} vs {w}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
