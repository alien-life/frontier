//! R1-3: a client's title_set flood. Before: every event rewrote titles.json (temp + fsync + rename) inline on the caller
//! (REVIEW_R1 probe: 896 fsync'd rewrites in 5 s from one notice connection). After: an unchanged title is no write, and
//! the writes go to chat_cmd's writer thread (coalesced), so the caller never waits on the disk.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use frontier_social::chat::{self, Chat};
use frontier_social::chat_cmd::{self, ChatCmd};
use serde_json::{json, Value};

const X: &str = "0009F10000000005";

#[test]
fn title_set_flood_writes_once() {
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 1_800_000_000.0,
        ..World::default()
    }));
    let tmp = std::env::temp_dir().join(format!("x7b_titleflood_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let bap = json!({
        "ws_state_file": tmp.join("accounts.json"),
        "xdr_chat": {"channels": ["instance", "fireteam", "global"]},
        "xdr_chat_cmd": {"titles": {"alpha": true}},
    })
    .as_object()
    .cloned()
    .unwrap();
    let log: frontier_social::admin::LogFn = Arc::new(|_: &str, _: Vec<(String, Value)>| {});
    let hub = Arc::new(FakeHub(world.clone()));
    let facts = Arc::new(Facts(world.clone()));
    let env = Arc::new(SimEnv(world.clone()));
    let c = Chat::new(
        chat::config(Some(&bap)).unwrap(),
        bap.clone(),
        hub,
        facts.clone(),
        env,
        log.clone(),
        None,
    );
    let k = ChatCmd::new(
        chat_cmd::config(Some(&bap)).unwrap(),
        bap.clone(),
        c,
        None,
        facts,
        log,
    );
    assert!(k.grant(X, "alpha", "test", true, false));
    k.flush_files();
    let base = k.files_written();
    let t0 = Instant::now();
    for _ in 0..3000 {
        k.on_title_set(X, &json!({"event": "title_set", "id": "alpha"}));
    }
    let took = t0.elapsed();
    k.flush_files();
    // the first picker call sets `chose` (one change), the other 2999 change nothing
    assert!(
        k.files_written() - base <= 1,
        "writes {}",
        k.files_written() - base
    );
    // off / on alternating: every call is a change, yet the caller does not wait for fsync and the writes coalesce
    let t1 = Instant::now();
    for i in 0..3000 {
        let id = if i % 2 == 0 { "off" } else { "alpha" };
        k.on_title_set(X, &json!({"event": "title_set", "id": id}));
    }
    let took2 = t1.elapsed();
    k.flush_files();
    let w = k.files_written() - base;
    assert!(w < 3000, "coalesced: {w}");
    assert!(
        took < Duration::from_secs(2) && took2 < Duration::from_secs(2),
        "{took:?} {took2:?}"
    );
    let doc: Value = serde_json::from_slice(&std::fs::read(&k.titles_path).unwrap()).unwrap();
    assert_eq!(
        doc["accounts"][X]["equipped"],
        json!("alpha"),
        "the last state is on disk"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

/// the user 2026-10-31: the alpha title reads PLAYTESTER (its id stays "alpha")
#[test]
fn the_alpha_title_reads_playtester() {
    let t = frontier_social::chat_cmd::TITLES
        .iter()
        .find(|t| t.0 == "alpha")
        .unwrap();
    assert_eq!((t.1, t.2, t.3), ("PLAYTESTER", "Playtester", [235, 95, 125]));
}
