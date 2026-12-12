//! R1-8: a panic anywhere in the process (here: a thread, and one contained by catch_unwind as an actor's is) writes a `panic`
//! line to server.jsonl. Its own test binary: the hook is process-wide.

use frontier_shell::log::{BlobPolicy, Logger};

#[tokio::test]
async fn a_panic_writes_a_line() {
    let dir = std::env::temp_dir().join(format!("x7b_panic_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("server.jsonl");
    let log = Logger::open(
        &path,
        64,
        BlobPolicy {
            hex: false,
            limit: 64,
        },
    )
    .unwrap();
    log.install_panic_hook();
    let _ = std::thread::Builder::new()
        .name("player-x".into())
        .spawn(|| panic!("boom {}", 7))
        .unwrap()
        .join();
    let _ = std::panic::catch_unwind(|| panic!("contained"));
    log.flush().await;
    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .filter(|v: &serde_json::Value| v["event"] == "panic")
        .collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert_eq!(lines[0]["thread"], "player-x");
    assert_eq!(lines[0]["message"], "boom 7");
    assert!(lines[0]["location"]
        .as_str()
        .unwrap()
        .contains("panic_hook.rs"));
    assert_eq!(lines[1]["message"], "contained");
    let _ = std::fs::remove_dir_all(&dir);
}
