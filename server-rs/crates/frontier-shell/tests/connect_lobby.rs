//! The raw service: the Demonware lobby through the lobby-directory actor, against the Python.
//!
//! * `python_ref_lobby`: frontier-connect's python_ref.json lobby scenario (the real lobby_x360 handler: six links, create /
//!   advertise / find with find_wait 15 + tiebreak, DC1 close, a non-lobby link) through `LobbyService` sessions and ONE
//!   directory actor on tokio's paused clock: every frame equal, and a waiting find answers at the Python's time (the
//!   actor's 0.25 s retry timer instead of the Python thread's sleep).
//! * `lobby_over_tcp`: a real stream with the funnel preamble to port 1020: the connection-id frame comes back, the close
//!   reaches the directory (`dw_lobby_x360_closed`), a non-lobby raw stream is `unmatched`.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_connect::lobby::directory::MatchSession;
use frontier_connect::{hex, unhex};
use frontier_shell::config::Settings;
use frontier_shell::connect::{LobbyHooks, LobbyService};
use frontier_shell::services::{ConnInfo, RawAction, RawService, RawSink, RawSinkRx};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

fn fixture() -> Value {
    let p = format!(
        "{}/../frontier-connect/tests/fixtures/python_ref.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn lobby_settings(dir: &std::path::Path, settings: Value) -> Settings {
    let rules = json!({"rules": [
        {"name": "demonware-lobby", "match": {"transport": "tcp", "proto": "raw", "port": [1020, 1021, 3074]},
         "handler": "/rpcs3/XeniaDestiny/server/handlers/lobby_x360.py:handle", "settings": settings},
    ]});
    let rf = dir.join("rules.json");
    std::fs::write(&rf, serde_json::to_vec(&rules).unwrap()).unwrap();
    let cf = dir.join("config.json");
    std::fs::write(
        &cf,
        br#"{"tcp_port": 0, "rules_reload_s": 0, "sniff_timeout": 0.3}"#,
    )
    .unwrap();
    let args: Vec<String> = [
        "--run-dir",
        &dir.display().to_string(),
        "--rules",
        &rf.display().to_string(),
        "--config",
        &cf.display().to_string(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    frontier_shell::config::load(&args, &Default::default()).unwrap()
}

#[derive(Default)]
struct Found(Mutex<Vec<(String, usize)>>);
impl LobbyHooks for Found {
    fn on_found(&self, owner: &str, sessions: &[MatchSession]) {
        self.0
            .lock()
            .unwrap()
            .push((owner.to_string(), sessions.len()));
    }
}

fn drain(rx: &mut RawSinkRx, out: &mut Vec<RawAction>) {
    while let Ok(a) = rx.rx.try_recv() {
        out.push(a);
    }
}

fn sends(actions: &[RawAction]) -> Vec<String> {
    actions
        .iter()
        .filter_map(|a| match a {
            RawAction::Send(b) | RawAction::SendRule(b, _) => Some(hex(b)),
            _ => None,
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn python_ref_lobby() {
    let fx = fixture();
    let lx = &fx["lobby_x360"];
    let dir = common::run_dir("lobby-ref");
    let s = lobby_settings(&dir, lx["settings"].clone());
    let log = frontier_shell::log::Logger::open(
        &dir.join("log.jsonl"),
        4096,
        frontier_shell::log::BlobPolicy {
            hex: false,
            limit: 1024,
        },
    )
    .unwrap();
    let (_tx, rx) = watch::channel(Arc::new(s));
    let hooks = Arc::new(Found::default());
    let svc = LobbyService::new(rx, hooks.clone(), log);
    let base = tokio::time::Instant::now();
    let mut sessions: std::collections::HashMap<
        String,
        (Box<dyn frontier_shell::services::RawSession>, RawSinkRx),
    > = Default::default();
    let mut n = 0;
    for (i, step) in lx["steps"].as_array().unwrap().iter().enumerate() {
        let t = step["t"].as_f64().unwrap() - 1000.0;
        let now = base.elapsed().as_secs_f64();
        if t > now {
            tokio::time::advance(Duration::from_secs_f64(t - now)).await;
        }
        let conn = step["conn"].as_str().unwrap().to_string();
        let entry = sessions.entry(conn.clone()).or_insert_with(|| {
            let (sink, srx): (RawSink, RawSinkRx) = RawSink::channel();
            let info = ConnInfo {
                conn: Arc::from(conn.as_str()),
                peer: String::new(),
                orig_ip: "198.19.0.1".into(),
                orig_port: 1020,
                host: String::new(),
                identity: step["owner"].as_str().map(Arc::from),
            };
            (svc.open(&info, sink), srx)
        });
        let mut out = Vec::new();
        if step["event"] == "close" {
            entry.0.on_close("peer closed");
        } else {
            out.extend(
                entry
                    .0
                    .on_data(&unhex(step["in"].as_str().unwrap()).unwrap()),
            );
        }
        let want: Vec<String> = step["sends"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let t_after = step["t_after"].as_f64().unwrap() - 1000.0;
        // let the actor run; a waiting find answers on its retry timer (the paused clock moves only by these sleeps)
        loop {
            tokio::time::sleep(Duration::from_millis(1)).await;
            drain(&mut entry.1, &mut out);
            if sends(&out).len() >= want.len() || base.elapsed().as_secs_f64() > t_after + 1.0 {
                break;
            }
            if sends(&out).len() < want.len() {
                tokio::time::sleep(Duration::from_millis(249)).await;
            }
        }
        assert_eq!(sends(&out), want, "lobby step {i} ({conn})");
        let waited_to = base.elapsed().as_secs_f64();
        assert!(
            (waited_to - t_after).abs() < 0.3,
            "step {i}: answered at {waited_to}, the Python at {t_after}"
        );
        n += want.len();
    }
    eprintln!(
        "python_ref lobby through LobbyService: {n} frames equal; found hook calls {:?}",
        hooks.0.lock().unwrap()
    );
    assert!(n >= 15);
    assert!(
        !hooks.0.lock().unwrap().is_empty(),
        "a find with sessions reaches the drop-rejoin hook"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lobby_over_tcp() {
    let dir = common::run_dir("lobby-tcp");
    let s = lobby_settings(&dir, json!({"find_sessions": "others"}));
    let core = frontier_shell::Core::open(s).unwrap();
    let mut services = frontier_shell::Services::stubs(&core.log);
    services.raw = Arc::new(LobbyService::new(
        core.settings_rx.clone(),
        Arc::new(frontier_shell::connect::NoLobbyHooks),
        core.log.clone(),
    ));
    let server = frontier_shell::Server::start(core, services).await.unwrap();
    let mut c = tokio::net::TcpStream::connect(server.funnel).await.unwrap();
    c.write_all(b"SRE1 TCP 198.19.0.9 1020 - 7\n\xc8\x00\x00\x00\x00\x00\x01\x00")
        .await
        .unwrap();
    let mut b = [0u8; 15];
    tokio::time::timeout(Duration::from_secs(5), c.read_exact(&mut b))
        .await
        .unwrap()
        .unwrap();
    // the type-4 connection id frame: u32le 11 | 00 | 04 | 0a <u64le 1>
    assert_eq!(hex(&b), "0b00000000040a0100000000000000");
    let mut other = tokio::net::TcpStream::connect(server.funnel).await.unwrap();
    other
        .write_all(b"SRE1 TCP 198.19.0.9 7777 - 8\nhello")
        .await
        .unwrap();
    drop(c);
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(other);
    server.shutdown().await;
    let lines = common::log_lines(&dir);
    let notes: Vec<&str> = common::events(&lines, "handler")
        .iter()
        .filter_map(|l| l["note"].as_str())
        .collect();
    assert!(notes.contains(&"dw_lobby_x360_connection_id"), "{notes:?}");
    assert!(notes.contains(&"dw_lobby_x360_closed"), "{notes:?}");
    let sends = common::events(&lines, "tcp_send");
    assert_eq!(sends[0]["rule"], "demonware-lobby");
    let unmatched = common::events(&lines, "unmatched");
    assert_eq!(unmatched.len(), 1);
    assert_eq!(
        (
            unmatched[0]["transport"].as_str(),
            unmatched[0]["size"].as_u64()
        ),
        (Some("tcp"), Some(5))
    );
}
