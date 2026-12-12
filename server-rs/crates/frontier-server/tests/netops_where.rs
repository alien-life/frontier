//! netops kill_player (netops_x360.py NETOPS-1: cap check, the request's fields, the fallbacks) and the "where" poller
//! (moon_infiltrate_x360 _ask: request "where" -> Command::Feature where [account, x, y, z]) over a real notice port.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_instance::Command;
use frontier_server::netops::{Netops, NetopsCfg};
use frontier_server::where_poll::WherePoller;
use frontier_shell::accounts::{AccountLookup, AccountOwner};
use frontier_shell::notice_hub::NoticeHub;
use frontier_shell::{config, Core, Server, Services};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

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

struct Accounts;
impl AccountLookup for Accounts {
    fn account_id(&self, _p: &[u8]) -> Option<i64> {
        None
    }
    fn owner(&self, id: i64) -> Option<AccountOwner> {
        let xuid = match id {
            2 => P1,
            3 => P2,
            _ => return None,
        };
        Some(AccountOwner {
            platform_id: Vec::new(),
            xuid: xuid.into(),
            characters: Vec::new(),
        })
    }
}

async fn hub() -> (NoticeHub, Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-netops-{}", std::process::id()));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kill_player_and_where_reads() {
    let (hub, server, dir) = hub().await;
    let port = server.notice.unwrap().port();
    let mut c1 = Client::open(port, P1, &["kill_player"]).await;
    let mut c2 = Client::open(port, P2, &["markers"]).await;
    wait_for(&hub, P1).await;
    wait_for(&hub, P2).await;
    let log = frontier_shell::log::Logger::open(
        &dir.join("netops.jsonl"),
        64,
        frontier_shell::log::BlobPolicy {
            hex: false,
            limit: 0,
        },
    )
    .unwrap();
    let s = json!({"xdr_handlers": ["netops_x360.py"], "xdr_netops": {"on": true}});
    let n = Netops::new(
        NetopsCfg::from_settings(s.as_object().unwrap()),
        hub.clone(),
        Arc::new(Accounts),
        log.clone(),
    );
    // the fallbacks: no cap, no link, bad source, off
    assert_eq!(n.kill_player(P2, None, "t", None).fallback, Some("no_cap"));
    assert_eq!(
        n.kill_player("0009F100000000FF", None, "t", None).fallback,
        Some("no_link")
    );
    assert_eq!(
        n.kill_player(P1, Some("nowhere"), "t", None).fallback,
        Some("bad_source")
    );
    let off = Netops::new(None, hub.clone(), Arc::new(Accounts), log.clone());
    assert_eq!(off.kill_player(P1, None, "t", None).fallback, Some("off"));
    // netops_kill {account_id 2} -> the request on P1's console, its reply reaches the callback path
    n.on_event(
        "netops_kill",
        &json!({"account_id": 2, "character_id": 9, "why": "downed raider respawn"}),
    );
    let req = c1.line().await.unwrap();
    assert_eq!(req["type"], "kill_player");
    assert_eq!(req["source"], "ambient");
    assert_eq!(req["why"], "downed raider respawn");
    let got: Arc<Mutex<Option<Value>>> = Arc::default();
    let g2 = got.clone();
    let out = n.kill_player(
        P1,
        Some("self"),
        "again",
        Some(Box::new(move |m| *g2.lock().unwrap() = m)),
    );
    assert!(out.req > 0 && out.fallback.is_none());
    let req = c1.line().await.unwrap();
    c1.send(
        json!({"reply": "kill_player", "req": req["req"], "ok": true, "dead": true, "attempts": 1}),
    )
    .await;
    for _ in 0..300 {
        if got.lock().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(got.lock().unwrap().as_ref().unwrap()["dead"], true);

    // where: account 3's console answers a position, account 2 answers no body
    let cmds: Arc<Mutex<Vec<(u64, Command)>>> = Arc::default();
    let c2c = cmds.clone();
    let poller = WherePoller::new(
        hub.clone(),
        Arc::new(Accounts),
        Arc::new(|a| Some(100 + a as u64)),
        Arc::new(move |h, c| {
            c2c.lock().unwrap().push((h, c));
            true
        }),
        tokio::runtime::Handle::current(),
    );
    poller.on_poll(
        &json!({"account_ids": [3, 2], "period_s": 30.0, "owner": "infil:a", "timeout_s": 2.0}),
    );
    let w = c2.line().await.unwrap();
    assert_eq!(w["type"], "where");
    c2.send(
        json!({"reply": "where", "req": w["req"], "ok": true, "x": 1.5, "y": -2.0, "z": 30.25}),
    )
    .await;
    let w1 = c1.line().await.unwrap();
    assert_eq!(w1["type"], "where");
    c1.send(json!({"reply": "where", "req": w1["req"], "ok": false}))
        .await;
    for _ in 0..300 {
        if cmds.lock().unwrap().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut c = cmds.lock().unwrap().clone();
    c.sort_by_key(|x| x.0);
    let args = |i: usize| match &c[i].1 {
        Command::Feature { name, args } => (name.clone(), args.clone()),
        _ => panic!(),
    };
    assert_eq!(c[0].0, 102);
    assert_eq!(args(0), ("where".to_string(), vec!["2".to_string()]));
    assert_eq!(c[1].0, 103);
    assert_eq!(args(1).1, ["3", "1.5", "-2", "30.25"]);
    // stop: an empty set ends the owner's loops (no further requests within the period)
    poller.on_poll(&json!({"account_ids": [], "owner": "infil:a"}));
    let _ = std::fs::remove_dir_all(&dir);
}
