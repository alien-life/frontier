//! R1-9: an account change the accounts writer has not written yet (its 50 ms debounce, or a Dirty still in its mailbox) is on
//! disk after a SIGTERM shutdown: main's `server.shutdown_with(assembly.flush_state())` writes the book before the Store's last
//! flush. Here the change is committed to the book with no Dirty at all (the worst case), then the server is shut down.

use std::collections::HashMap;
use std::path::Path;

use frontier_shell::{config, Core, Server};
use serde_json::{json, Value};

const ROOT: &str = "/home/cats/Documents/Development/Destiny";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_writes_the_book() {
    if !Path::new(&format!("{ROOT}/XeniaDestiny/server/settings_x360.txt")).exists() {
        eprintln!("skipped: no checkout at {ROOT}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frontier-shutdown-flush-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("config.json");
    std::fs::write(
        &cfg,
        json!({"tcp_port": 0, "rules_reload_s": 0, "path_map": {"/rpcs3/": format!("{ROOT}/")}})
            .to_string(),
    )
    .unwrap();
    let state = dir.join("accounts.json");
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
        "bap-gateway.ws_persist=true".into(),
        "--rule-set".into(),
        format!(
            "bap-gateway.ws_state_file={}",
            serde_json::to_string(&state).unwrap()
        ),
        "--rule-set".into(),
        r#"bap-gateway.ws_content_root="/home/cats/Documents/Development/Destiny/destiny_re""#
            .into(),
    ];
    let core = Core::open(config::load(&args, &HashMap::new()).unwrap()).unwrap();
    let a = frontier_server::assemble(&core, frontier_server::Options::default());
    let (world, path) = a
        .accounts
        .clone()
        .expect("ws_persist: the book and its file");
    assert_eq!(path, state);
    let server = Server::start(core, a.services.clone()).await.unwrap();
    let pid = frontier_host::service::xuid_platform_id("0009F10000000777", 36).unwrap();
    world.book.commit(&frontier_world::model::Account::new(
        0x777,
        &pid,
        1_800_000_000.0,
    ));
    server.shutdown_with(a.flush_state()).await;
    let doc: Value =
        serde_json::from_slice(&std::fs::read(&state).expect("accounts.json written")).unwrap();
    assert!(doc.to_string().contains(&0x777.to_string()), "{doc}");
    let _ = std::fs::remove_dir_all(&dir);
}
