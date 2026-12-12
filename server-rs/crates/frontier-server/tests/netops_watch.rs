//! netops_x360's unit_watch / unit_set (NETOPS-1 / NETOPS-2) over a real notice port: the watch goes to the console holding the
//! bubble (the activity host's holder), its events come back into the instance as Command "netops_watch_event" only from that console,
//! the watch follows the holder when it moves; unit_set to the holder answers once with Command "netops_set_reply".
//! X7: holds (netops_x360 `hold` / `Hold.update` / `route_hold` / `release`) kept applied on the holder across a holder move, an update,
//! a refusal (retried after hold_retry_s) and a reconnect; the release restores on every console it was applied on.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_shell::notice_hub::NoticeHub;
use frontier_shell::{config, Core, Server, Services};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use frontier_instance::Command;
use frontier_server::netops_watch::{HostView, WatchCfg, Watcher};
use serde_json::{json, Value};

const P1: &str = "0009F10000000002";
const P2: &str = "0009F10000000003";

struct Client {
    rd: BufReader<tokio::net::tcp::OwnedReadHalf>,
    wr: tokio::net::tcp::OwnedWriteHalf,
}

impl Client {
    async fn open(port: u16, xuid: &str, caps: &[&str]) -> Client {
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (rd, mut wr) = s.into_split();
        let hello = json!({"hello": {"player": xuid, "caps": caps}});
        wr.write_all(format!("SRX1 XUID {xuid}\n{hello}\n").as_bytes())
            .await
            .unwrap();
        Client {
            rd: BufReader::new(rd),
            wr,
        }
    }
    async fn line(&mut self) -> Option<Value> {
        let mut l = String::new();
        match tokio::time::timeout(Duration::from_secs(3), self.rd.read_line(&mut l)).await {
            Ok(Ok(n)) if n > 0 => serde_json::from_str(&l).ok(),
            _ => None,
        }
    }
    async fn send(&mut self, v: Value) {
        self.wr
            .write_all(format!("{v}\n").as_bytes())
            .await
            .unwrap();
    }
}

async fn hub() -> (NoticeHub, Server, std::path::PathBuf) {
    hub_named("watch").await
}

async fn hub_named(name: &str) -> (NoticeHub, Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-netops-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rules = dir.join("rules.json");
    std::fs::write(&rules, r#"{"rules": [{"name": "bap-gateway", "handler": "handlers/bap.py:handle", "settings": {}}]}"#).unwrap();
    let cfgf = dir.join("config.json");
    std::fs::write(
        &cfgf,
        r#"{"tcp_port": 0, "sniff_timeout": 0.3, "rules_reload_s": 0}"#,
    )
    .unwrap();
    let args: Vec<String> = [
        "--run-dir", &dir.display().to_string(), "--rules", &rules.display().to_string(), "--config", &cfgf.display().to_string(),
        "--rule-set", r#"bap-gateway.xdr_notice={"host": "127.0.0.1", "port": 0, "identity_from": ["127.0.0.1"]}"#,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let core = Core::open(config::load(&args, &HashMap::new()).unwrap()).unwrap();
    let hub = NoticeHub::new(
        core.notice.clone(),
        core.settings_rx.clone(),
        core.log.clone(),
    );
    let mut s = Services::stubs(&core.log);
    s.notice = Arc::new(hub.clone());
    let server = Server::start(core, s).await.unwrap();
    (hub, server, dir)
}

async fn wait_for(hub: &NoticeHub, p: &str) {
    for _ in 0..300 {
        if hub.connections(p) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{p} never registered");
}

#[derive(Default)]
struct Host {
    holder: Mutex<Option<String>>,
    cmds: Mutex<Vec<(u64, String, Value)>>,
}
impl HostView for Host {
    fn holder_xuid(&self, _h: u64, _b: Option<u8>) -> Option<String> {
        self.holder.lock().unwrap().clone()
    }
    fn member_xuids(&self, _h: u64) -> Vec<String> {
        vec![P1.into(), P2.into()]
    }
    fn command(&self, h: u64, c: Command) -> bool {
        if let Command::Feature { name, args } = c {
            self.cmds
                .lock()
                .unwrap()
                .push((h, name, serde_json::from_str(&args[0]).unwrap()));
        }
        true
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watch_follows_the_holder_and_set_answers() {
    let (hub, server, dir) = hub().await;
    let port = server.notice.unwrap().port();
    let mut c1 = Client::open(port, P1, &["unit_watch", "unit_set"]).await;
    let mut c2 = Client::open(port, P2, &["unit_watch"]).await;
    wait_for(&hub, P1).await;
    wait_for(&hub, P2).await;
    let log = frontier_shell::log::Logger::open(
        &dir.join("w.jsonl"),
        64,
        frontier_shell::log::BlobPolicy {
            hex: false,
            limit: 0,
        },
    )
    .unwrap();
    let host = Arc::new(Host::default());
    *host.holder.lock().unwrap() = Some(P1.into());
    let w = Watcher::new(
        WatchCfg::from_settings(&serde_json::Map::new()),
        hub.clone(),
        host.clone(),
        log,
    );
    w.on_event("netops_watch", &json!({"host_id": 7, "tag": "phogoth", "squad": "7AE7A451/1/4", "bubble": 8, "thresholds": [0.5]}));
    let r = c1.line().await.unwrap();
    assert_eq!(r["type"], "unit_watch");
    assert_eq!(r["squad"], json!(["7AE7A451", 1, 4]));
    assert_eq!(r["thresholds"], json!([0.5]));
    let id = r["id"].as_str().unwrap().to_string();
    c1.send(json!({"reply": "unit_watch", "req": r["req"], "ok": true, "id": id}))
        .await;
    // an event from the holder is accepted, one from the other console is not
    c2.send(json!({"event": "unit_watch", "id": id, "kind": "health", "fraction": 0.4}))
        .await;
    c1.send(
        json!({"event": "unit_watch", "id": id, "kind": "health", "fraction": 0.5, "crossed": 0.5}),
    )
    .await;
    for _ in 0..300 {
        if host
            .cmds
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.1 == "netops_watch_event")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    {
        let all = host.cmds.lock().unwrap().clone();
        let told: Vec<Value> = all
            .iter()
            .filter(|c| c.1 == "netops_watch_status")
            .map(|c| c.2["status"].clone())
            .collect();
        assert_eq!(
            told,
            [json!("arming"), json!("armed")],
            "the instance is told the watch's status"
        );
        let c: Vec<_> = all
            .into_iter()
            .filter(|c| c.1 == "netops_watch_event")
            .collect();
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].0, 7);
        assert_eq!(
            (
                c[0].2["tag"].clone(),
                c[0].2["fraction"].clone(),
                c[0].2["holder"].clone()
            ),
            (json!("phogoth"), json!(0.5), json!(P1))
        );
    }
    // the authority moves: unwatch on the old holder, the watch on the new one
    *host.holder.lock().unwrap() = Some(P2.into());
    w.reroute_all();
    let u = c1.line().await.unwrap();
    assert_eq!(
        (u["type"].clone(), u["id"].clone()),
        (json!("unit_unwatch"), json!(id))
    );
    let r2 = c2.line().await.unwrap();
    assert_eq!(
        (r2["type"].clone(), r2["id"].clone()),
        (json!("unit_watch"), json!(id))
    );
    // unit_set to the holder: P2 has no unit_set cap -> answered at once with the fallback
    w.on_event("netops_set", &json!({"host_id": 7, "tag": "shield", "squad": "502EF696/1/35", "immune": true, "except": [4]}));
    {
        let c = host.cmds.lock().unwrap();
        let last = c.last().unwrap();
        assert_eq!(last.1, "netops_set_reply");
        assert_eq!(last.2["fallback"][P2], "no_cap");
    }
    *host.holder.lock().unwrap() = Some(P1.into());
    w.on_event("netops_set", &json!({"host_id": 7, "tag": "shield2", "squad": "502EF696/1/35", "immune": true, "except": [4]}));
    let mut s = c1.line().await.unwrap();
    while s["type"] != "unit_set" {
        s = c1.line().await.unwrap();
    }
    assert_eq!(
        (s["immune"].clone(), s["except"].clone()),
        (json!(true), json!([4]))
    );
    c1.send(json!({"reply": "unit_set", "req": s["req"], "ok": true}))
        .await;
    for _ in 0..300 {
        if host
            .cmds
            .lock()
            .unwrap()
            .last()
            .is_some_and(|c| c.2["tag"] == "shield2")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let c = host.cmds.lock().unwrap();
    assert_eq!(c.last().unwrap().2["replies"][P1]["ok"], true);
}

/// the next line of `ty` (skipping others) within 3 s per line
async fn next_of(c: &mut Client, ty: &str) -> Option<Value> {
    for _ in 0..20 {
        let l = c.line().await?;
        if l["type"] == ty {
            return Some(l);
        }
    }
    None
}

/// nothing of `ty` arrives within `ms`
async fn quiet(c: &mut Client, ty: &str, ms: u64) -> bool {
    let end = std::time::Instant::now() + Duration::from_millis(ms);
    loop {
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return true;
        }
        let mut l = String::new();
        match tokio::time::timeout(left, c.rd.read_line(&mut l)).await {
            Ok(Ok(n)) if n > 0 => {
                if serde_json::from_str::<Value>(&l).is_ok_and(|v| v["type"] == ty) {
                    return false;
                }
            }
            Ok(_) => return true,
            Err(_) => return true,
        }
    }
}

/// a received unit_set as the Python's hub got it (no transport keys)
fn sent(step: &str, player: &str, v: &Value) -> Value {
    let mut p = v.as_object().unwrap().clone();
    p.remove("type");
    p.remove("req");
    json!({"step": step, "player": player, "payload": p})
}

/// the parts of Hold.describe() the reference keeps
fn snap(step: &str, w: &Watcher) -> Value {
    let d = &w.holds()[0];
    json!({"step": step, "applied": d["applied"], "ever": d["ever"], "version": d["version"], "fields": d["fields"], "failed": d["failed"]})
}

async fn applied(host: &Host, n: usize) -> Vec<Value> {
    for _ in 0..300 {
        let v: Vec<Value> = host
            .cmds
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.1 == "netops_hold_applied")
            .map(|c| c.2.clone())
            .collect();
        if v.len() >= n {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("fewer than {n} netops_hold_applied");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hold_follows_the_holder_updates_retries_reconnects_and_releases() {
    let (hub, server, dir) = hub_named("hold").await;
    let port = server.notice.unwrap().port();
    let mut c1 = Client::open(port, P1, &["unit_set"]).await;
    let mut c2 = Client::open(port, P2, &["unit_set"]).await;
    wait_for(&hub, P1).await;
    wait_for(&hub, P2).await;
    let log = frontier_shell::log::Logger::open(
        &dir.join("h.jsonl"),
        64,
        frontier_shell::log::BlobPolicy {
            hex: false,
            limit: 0,
        },
    )
    .unwrap();
    let host = Arc::new(Host::default());
    *host.holder.lock().unwrap() = Some(P1.into());
    let cfg = json!({"xdr_netops": {"hold_retry_s": 0.3}});
    let w = Watcher::new(
        WatchCfg::from_settings(cfg.as_object().unwrap()),
        hub.clone(),
        host.clone(),
        log,
    );
    // a restore field or no field is refused (the Python's hold returns None)
    assert!(w
        .hold(&json!({"host_id": 7, "tag": "bad", "squad": "502EF696/1/35", "restore": true}))
        .is_none());
    w.on_event("netops_hold", &json!({"host_id": 7, "tag": "shield", "squad": "502EF696/1/35", "bubble": 8, "immune": true, "except": [4]}));
    let s1 = next_of(&mut c1, "unit_set")
        .await
        .expect("the hold on the holder");
    assert_eq!(
        (
            s1["squad"].clone(),
            s1["immune"].clone(),
            s1["except"].clone()
        ),
        (json!(["502EF696", 1, 35]), json!(true), json!([4]))
    );
    let (mut sends, mut snaps) = (vec![sent("hold", P1, &s1)], Vec::new());
    c1.send(json!({"reply": "unit_set", "req": s1["req"], "ok": true}))
        .await;
    let a = applied(&host, 1).await;
    snaps.push(snap("hold", &w));
    assert_eq!(
        (
            a[0]["tag"].clone(),
            a[0]["player"].clone(),
            a[0]["ok"].clone(),
            a[0]["version"].clone()
        ),
        (json!("shield"), json!(P1), json!(true), json!(1))
    );
    // applied: the router sends nothing again
    w.reroute_all();
    assert!(
        quiet(&mut c1, "unit_set", 300).await,
        "an applied hold is not re-sent"
    );
    // the authority moves: the new holder gets it
    *host.holder.lock().unwrap() = Some(P2.into());
    w.reroute_all();
    let s2 = next_of(&mut c2, "unit_set")
        .await
        .expect("the hold follows the holder");
    assert_eq!(s2["immune"], true);
    sends.push(sent("holder_moves", P2, &s2));
    c2.send(json!({"reply": "unit_set", "req": s2["req"], "ok": true}))
        .await;
    applied(&host, 2).await;
    snaps.push(snap("holder_moves", &w));
    // an update under the same tag: version 2 with the new field, the old ones kept
    w.on_event("netops_hold", &json!({"tag": "shield", "immune": false}));
    let s3 = next_of(&mut c2, "unit_set").await.expect("the update");
    assert_eq!(
        (s3["immune"].clone(), s3["except"].clone()),
        (json!(false), json!([4]))
    );
    // refused: not re-sent before hold_retry_s, re-sent after it
    sends.push(sent("update", P2, &s3));
    c2.send(json!({"reply": "unit_set", "req": s3["req"], "ok": false, "why": "no squad"}))
        .await;
    let a = applied(&host, 3).await;
    snaps.push(snap("update", &w));
    assert_eq!(
        (
            a[2]["ok"].clone(),
            a[2]["version"].clone(),
            a[2]["why_client"].clone()
        ),
        (json!(false), json!(2), json!("no squad"))
    );
    w.reroute_all();
    assert!(
        quiet(&mut c2, "unit_set", 100).await,
        "no retry inside hold_retry_s"
    );
    tokio::time::sleep(Duration::from_millis(350)).await;
    w.reroute_all();
    let s4 = next_of(&mut c2, "unit_set").await.expect("the retry");
    sends.push(sent("retry_late", P2, &s4));
    c2.send(json!({"reply": "unit_set", "req": s4["req"], "ok": true}))
        .await;
    applied(&host, 4).await;
    snaps.push(snap("retry_late", &w));
    // the holder's console reconnects (new notice link): applied again there
    drop(c2);
    for _ in 0..300 {
        if hub.connections(P2) == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut c2 = Client::open(port, P2, &["unit_set"]).await;
    wait_for(&hub, P2).await;
    w.reroute_all();
    let s5 = next_of(&mut c2, "unit_set")
        .await
        .expect("re-applied after the reconnect");
    assert_eq!(s5["immune"], false);
    sends.push(sent("reconnect", P2, &s5));
    c2.send(json!({"reply": "unit_set", "req": s5["req"], "ok": true}))
        .await;
    applied(&host, 5).await;
    snaps.push(snap("reconnect", &w));
    // release: restore on both consoles it was ever applied on
    assert_eq!(w.holds().len(), 1);
    w.on_event("netops_release", &json!({"tag": "shield"}));
    let r1 = next_of(&mut c1, "unit_set")
        .await
        .expect("restore on the first holder");
    let r2 = next_of(&mut c2, "unit_set")
        .await
        .expect("restore on the second");
    assert_eq!(
        (r1["restore"].clone(), r2["restore"].clone()),
        (json!(true), json!(true))
    );
    assert_eq!(r1["squad"], json!(["502EF696", 1, 35]));
    assert!(w.holds().is_empty());
    sends.push(sent("release", P1, &r1));
    sends.push(sent("release", P2, &r2));
    // parity: every unit_set and the hold's state after each step equal netops_x360's own Hold (tools/hold_ref.py)
    let r: Value = serde_json::from_str(include_str!("data/hold_ref.json")).unwrap();
    assert_eq!(Value::Array(sends), r["sends"]);
    assert_eq!(Value::Array(snaps), r["describe"]);
}
