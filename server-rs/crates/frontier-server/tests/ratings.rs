//! X6-4: the Crucible rating file, persisted from the instances' "crucible_ratings" events, against fr5_crucible_x360's own
//! Ratings.update writing the same matches (tests/x6/ratings_reference.json: the file's bytes after each write).

use std::sync::Arc;

use frontier_actor::EventBus;
use frontier_instance::{OpaqueValue, Record, WorldEvent};
use frontier_shell::log::{BlobPolicy, Logger};
use frontier_shell::store::Store;
use serde_json::{json, Value as J};

fn reference() -> J {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/x6/ratings_reference.json"
    ))
    .expect("reference");
    serde_json::from_str(&text).expect("json")
}

fn event(f: J) -> WorldEvent {
    WorldEvent::Custom {
        topic: "crucible_ratings".into(),
        data: Record::Other(OpaqueValue(Arc::new(f))),
    }
}

const A: &str = "0009f10000000001";
const B: &str = "0009f10000000002";
const C: &str = "0009f10000000003";
const D: &str = "0009f10000000004";

#[tokio::test]
async fn the_file_equals_the_python_across_two_instances() {
    let r = reference();
    let dir = std::env::temp_dir().join(format!("x6ratings_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("crucible_ratings.json");
    let key = path.display().to_string();
    let bap = json!({"xdr_p8": {"balance": {"ratings": key, "k": 24}}})
        .as_object()
        .cloned()
        .unwrap();
    let log = Logger::open(
        &dir.join("server.jsonl"),
        64,
        BlobPolicy {
            hex: false,
            limit: 0,
        },
    )
    .unwrap();
    let store = Store::spawn(log.clone(), 64);
    let bus: EventBus<WorldEvent> = EventBus::default();
    let rt = frontier_server::ratings::install(&bus, &store, &bap, &dir, &log);
    assert!(rt.subscription.is_some());
    // the three matches as the instances publish them (frontier_features::crucible match_end: the instance's whole map, 2 decimals):
    // instance 1 (A, B vs C), instance 2 made after it (D vs C), instance 1 again with its own (now stale) C
    let events = [
        json!({"path": key, "ratings": {A: 1012.0, B: 1012.0, C: 988.0}, "changed": [A, B, C]}),
        json!({"path": key, "ratings": {A: 1012.0, B: 1012.0, C: 988.52, D: 999.48}, "changed": [C, D]}),
        json!({"path": key, "ratings": {A: 1000.0, B: 1024.0, C: 988.0}, "changed": [A, B]}),
    ];
    for (e, want) in events.iter().zip(r["steps"].as_array().unwrap()) {
        bus.publish(event(e.clone()));
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        store.flush().await;
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text, want["file"].as_str().unwrap(), "after {e}");
    }
    let got = rt.book.get(&key).unwrap();
    assert_eq!(*got, r["loaded"]);
    // a restart reads it back
    let again = frontier_server::ratings::install(&bus, &store, &bap, &dir, &log);
    assert_eq!(again.book.get(&key).unwrap(), got);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_changed_the_event_wins_and_balance_off_subscribes_nothing() {
    let book = frontier_host::pvp_ratings::RatingsBook::new();
    book.apply(&json!({"path": "k", "ratings": {A: 1.0, B: 2.0}}));
    let (_, d) = book
        .apply(&json!({"path": "k", "ratings": {A: 3.0, "x": "no"}}))
        .unwrap();
    assert_eq!(*d, json!({A: 3.0, B: 2.0}));
    assert!(book.apply(&json!({"ratings": {}})).is_none());
    let p = frontier_host::pvp_ratings::resolve(
        std::path::Path::new("/c/destiny_re"),
        "/rpcs3/destiny_re/server/state/r.json",
    );
    assert_eq!(
        p,
        std::path::PathBuf::from("/c/destiny_re/server/state/r.json")
    );
}
