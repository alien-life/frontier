//! frontier-social against the BINARY (X4): the real frontier-server on 127.0.0.1 with a temp run dir, the 360 world's composed rules
//! plus the admin layer (this test's XUID as admin) and the chat layer; two Xenia notice clients (gateway SRX1 + hello with the chat
//! cap). Checks: a chat_send from one console reaches both as a "chat" line; XeniaDestiny/tools/world_admin.py `--run <run dir> who`
//! (the user's / orchestrator's tool, unchanged) answers through the server's control directory with both consoles; `say` reaches a
//! screen. Nothing outside 127.0.0.1; the process is killed at the end.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

const ROOT: &str = "/home/cats/Documents/Development/Destiny";
const ADMIN: &str = "0009F10000000002";
const OTHER: &str = "0009000000C00007";

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &Path) -> (Proc, Value) {
    start_with(dir, &[])
}

fn start_with(dir: &Path, extra: &[String]) -> (Proc, Value) {
    let cfg = dir.join("config.json");
    std::fs::write(&cfg, serde_json::to_vec(&json!({"tcp_port": 0, "identity_from": ["127.0.0.1"], "rules_reload_s": 0, "sniff_timeout": 0.5,
        "path_map": {"/rpcs3/": format!("{ROOT}/")}})).unwrap()).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_frontier-server"))
        .args(["--run-dir", &dir.display().to_string(), "--config", &cfg.display().to_string()])
        .args(["--rules-base", &format!("{ROOT}/destiny_re/server/rules.json")])
        .args(["--rules-patch", &format!("{ROOT}/XeniaDestiny/server/rules_patch_x360.json")])
        .args(["--settings", &format!("{ROOT}/XeniaDestiny/server/settings_x360.txt")])
        .args(["--rule-set", r#"bap-gateway.xdr_notice={"host": "127.0.0.1", "port": 0, "identity_from": ["127.0.0.1"]}"#])
        .args(["--rule-set", &format!("bap-gateway.ws_state_file={}", serde_json::to_string(&dir.join("accounts.json")).unwrap())])
        .args(["--rule-set", &format!(r#"bap-gateway.xdr_admin={{"admins": {{"{ADMIN}": "x4"}}, "poll_s": 0.2}}"#)])
        .args(["--rule-set", r#"bap-gateway.xdr_chat={"tick_s": 0.5}"#])
        .args(extra.iter().flat_map(|e| ["--rule-set".to_string(), e.clone()]))
        .env("FRONTIER_CONTENT_ROOT", format!("{ROOT}/destiny_re"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the frontier-server binary");
    let p = Proc(child);
    let ready = dir.join("server/ready");
    let t0 = Instant::now();
    while !ready.exists() {
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "no ready file after 30 s"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let r: Value = serde_json::from_slice(&std::fs::read(&ready).unwrap()).unwrap();
    (p, r)
}

struct Client(BufReader<TcpStream>);
impl Client {
    async fn open(port: u16, xuid: &str) -> Client {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(format!("SRX1 XUID {xuid}\n{{\"hello\": {{\"player\": \"{xuid}\", \"caps\": [\"chat\", \"markers\"], \"v\": 2}}}}\n").as_bytes())
            .await
            .unwrap();
        Client(BufReader::new(s))
    }
    async fn send(&mut self, v: Value) {
        let mut l = v.to_string();
        l.push('\n');
        self.0.get_mut().write_all(l.as_bytes()).await.unwrap();
    }
    /// the next line of type `ty` within `secs`
    async fn next_of(&mut self, ty: &str, secs: u64) -> Option<Value> {
        let end = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            let mut line = String::new();
            match tokio::time::timeout(left, self.0.read_line(&mut line)).await {
                Ok(Ok(n)) if n > 0 => {
                    if let Ok(v) = serde_json::from_str::<Value>(&line) {
                        if v["type"] == ty {
                            return Some(v);
                        }
                    }
                }
                _ => return None,
            }
        }
    }
}

fn world_admin(run: &PathBuf, args: &[&str]) -> (Option<i32>, Vec<Value>) {
    let out = Command::new("python3")
        .arg(format!("{ROOT}/XeniaDestiny/tools/world_admin.py"))
        .arg("--run")
        .arg(run)
        .args(["--json", "--timeout", "10"])
        .args(args)
        .output()
        .expect("python3");
    let lines = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    (out.status.code(), lines)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn admin_and_chat_against_the_binary() {
    if !Path::new(&format!("{ROOT}/XeniaDestiny/tools/world_admin.py")).exists() {
        eprintln!("skipped: no checkout at {ROOT}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frontier-social-bin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (_p, ready) = start(&dir);
    let np = ready["notice_port"].as_u64().expect("notice port") as u16;
    let mut a = Client::open(np, ADMIN).await;
    let mut b = Client::open(np, OTHER).await;
    // the chat tick greets each new connection with its history
    assert!(
        a.next_of("chat_history", 5).await.is_some(),
        "chat_history to the admin's console"
    );
    assert!(
        b.next_of("chat_history", 5).await.is_some(),
        "chat_history to the other console"
    );

    // one chat line, global: both consoles get it, the sender named by the server
    b.send(json!({"event": "chat_send", "ch": "global", "text": "hello from the rust server", "cid": 1})).await;
    let la = a
        .next_of("chat", 5)
        .await
        .expect("the line reaches the other console");
    let lb = b.next_of("chat", 5).await.expect("the sender's own echo");
    assert_eq!(la["text"], "hello from the rust server");
    assert_eq!(la["from_x"], OTHER);
    assert_eq!(lb["id"], la["id"]);

    // world_admin.py who / say through the control directory
    let run = dir.clone();
    let (code, lines) = tokio::task::spawn_blocking(move || world_admin(&run, &["who"]))
        .await
        .unwrap();
    assert_eq!(code, Some(0), "{lines:?}");
    assert_eq!(lines[0]["result"]["count"], json!(2), "{lines:?}");
    assert_eq!(
        lines[0]["identity"], "verified",
        "this world binds by the gateway's SRX1: {lines:?}"
    );
    let xs: Vec<&str> = lines[0]["result"]["consoles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["xuid"].as_str())
        .collect();
    assert!(xs.contains(&ADMIN) && xs.contains(&OTHER), "{xs:?}");
    let run = dir.clone();
    let (code, lines) = tokio::task::spawn_blocking(move || {
        world_admin(&run, &["say", OTHER, "an", "admin", "is", "here"])
    })
    .await
    .unwrap();
    assert_eq!(code, Some(0), "{lines:?}");
    let shown = b.next_of("show", 5).await.expect("the say notice");
    assert_eq!(shown["title"], "an admin is here");
    let _ = std::fs::remove_dir_all(&dir);
}

/// X7: chat_cmd_x360 /give against the binary (SocialFacts::give_item in frontier-server -> frontier_world::gifts::give_item): the admin's
/// "/give <xuid> <item>" is answered with the Python's line and the gift is owed in chat_gifts.json beside the account file (the receiver's
/// world link delivers it at its next tick: X2-16); an unknown item is refused with find_item's text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn give_against_the_binary() {
    if !Path::new(&format!("{ROOT}/destiny_re/server/rules.json")).exists() {
        eprintln!("skipped: no checkout at {ROOT}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frontier-social-give-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (_p, ready) = start_with(&dir, &[r#"bap-gateway.xdr_chat_cmd={}"#.to_string()]);
    let np = ready["notice_port"].as_u64().expect("notice port") as u16;
    let mut a = Client::open(np, ADMIN).await;
    let _b = Client::open(np, OTHER).await;
    assert!(a.next_of("chat_history", 5).await.is_some());
    a.send(json!({"event": "chat_send", "ch": "global", "text": format!("/give {OTHER} no such item at all"), "cid": 1}))
        .await;
    let r = a.next_of("chat", 5).await.expect("the refusal");
    assert_eq!(r["ch"], "server", "{r}");
    assert!(
        r["text"]
            .as_str()
            .unwrap_or("")
            .contains("no such item at all"),
        "{r}"
    );
    a.send(json!({"event": "chat_send", "ch": "global", "text": format!("/give {OTHER} Gjallarhorn 2"), "cid": 2}))
        .await;
    let r = a.next_of("chat", 5).await.expect("the answer");
    let text = r["text"].as_str().unwrap_or("").to_string();
    assert!(
        text.starts_with("Gjallarhorn x2 for ") && text.contains("placed at their next world tick"),
        "{r}"
    );
    let ledger: Value = serde_json::from_slice(
        &std::fs::read(dir.join("chat_gifts.json")).expect("the gift ledger"),
    )
    .unwrap();
    let s = ledger.to_string();
    assert!(s.contains(OTHER) && s.contains("Gjallarhorn"), "{s}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// X7 (D1's state round trip: no playtime / titles file from the Rust server): with staging's chat_commands.txt settings, chat_cmd_x360's
/// state files appear beside the account file in the Python's names and form (`_write_json`: indent 1, sorted keys, the `_comment`):
/// titles.json at the first tick (seed_alpha: alpha_seeded; on_sign_in: ALPHA to the console), playtime.json at the second (the save is due
/// at once: playtime_saved starts at 0) with the console's seconds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn playtime_and_titles_files_against_the_binary() {
    if !Path::new(&format!(
        "{ROOT}/XeniaDestiny/server/layers/chat_commands.txt"
    ))
    .exists()
    {
        eprintln!("skipped: no checkout at {ROOT}");
        return;
    }
    let dir = std::env::temp_dir().join(format!("frontier-social-state-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // the staging layer's line, as composed
    let layer = std::fs::read_to_string(format!(
        "{ROOT}/XeniaDestiny/server/layers/chat_commands.txt"
    ))
    .unwrap();
    let cmd = layer
        .lines()
        .find(|l| l.starts_with("bap-gateway.xdr_chat_cmd="))
        .expect("the xdr_chat_cmd line")
        .to_string();
    let (_p, ready) = start_with(&dir, &[cmd]);
    let np = ready["notice_port"].as_u64().expect("notice port") as u16;
    let mut a = Client::open(np, OTHER).await;
    assert!(a.next_of("chat_history", 5).await.is_some());
    let (titles, playtime) = (dir.join("titles.json"), dir.join("playtime.json"));
    let t0 = Instant::now();
    while !(titles.exists() && playtime.exists()) && t0.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let t: Value = serde_json::from_slice(&std::fs::read(&titles).expect("titles.json")).unwrap();
    assert!(t["alpha_seeded"].is_string(), "{t}");
    assert!(t["accounts"][OTHER]["have"]["alpha"].is_string(), "{t}");
    assert!(
        t["_comment"].as_str().unwrap_or("").starts_with("CMD-1"),
        "{t}"
    );
    let raw = std::fs::read_to_string(&playtime).expect("playtime.json");
    let p: Value = serde_json::from_str(&raw).unwrap();
    assert!(p["seconds"][OTHER].is_number(), "{p}");
    assert!(p["since"].is_string(), "{p}");
    // the Python's json.dump(doc, indent=1, sort_keys=True)
    assert!(raw.starts_with("{\n \"_comment\": "), "{raw}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Y2 (L1 11:09Z): the assembled binary knows resets run exactly when instance_beacon_x360.py is composed (staging's play_x360.sh
/// --frontier on composes server/layers/instance_beacons.txt; the lane l1rsoc3's composition did not, so its leader got "unavailable"
/// as the Python would): chat_cmd's installed line says beacon true / false like the Python's `_beacon() is not None`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reset_availability_follows_the_beacon_layer() {
    let layer = format!("{ROOT}/XeniaDestiny/server/layers/instance_beacons.txt");
    if !Path::new(&layer).exists() {
        eprintln!("skipped: no checkout at {ROOT}");
        return;
    }
    let handlers = std::fs::read_to_string(&layer)
        .unwrap()
        .lines()
        .find(|l| l.starts_with("bap-gateway.xdr_handlers+="))
        .expect("the layer's handler line")
        .to_string();
    for (with, want) in [(true, true), (false, false)] {
        let dir = std::env::temp_dir().join(format!(
            "frontier-social-reset-{}-{with}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut extra = vec![r#"bap-gateway.xdr_chat_cmd={}"#.to_string()];
        if with {
            // --rule-set has no `+=` (as __main__.py): the layer's list as the whole setting (the base lists no handlers)
            extra.push(handlers.replacen("+=", "=", 1));
        }
        let (p, _ready) = start_with(&dir, &extra);
        let log = dir.join("server/server.jsonl");
        let t0 = Instant::now();
        let line = loop {
            let found = std::fs::read_to_string(&log).ok().and_then(|t| {
                t.lines()
                    .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                    .find(|v| v["note"] == "chat_cmd_admin" && v["op"] == "installed")
            });
            if let Some(v) = found {
                break v;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(10),
                "no chat_cmd installed line"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(line["beacon"], json!(want), "{line}");
        drop(p);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
