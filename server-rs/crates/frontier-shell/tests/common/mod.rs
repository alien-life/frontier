//! Shared helpers of the integration tests: a server on 127.0.0.1 ephemeral ports in a temp run dir, BAP client helpers,
//! a recording / echoing router.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_actor::{spawn, Actor, Addr, Ctx, MailboxOpts, Placement};
use frontier_connect::bap::build_message;
use frontier_shell::config;
use frontier_shell::link::LinkHandle;
use frontier_shell::services::Router;
use frontier_shell::wire::{BapMessage, OutMessage, ReplySource};
use frontier_shell::{Core, Server, Services};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

static N: AtomicU64 = AtomicU64::new(0);

pub fn run_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "frontier-it-{tag}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Settings for a test server: port 0, short sniff timeout, `extra` merged into the --config JSON, `rule_sets` as
/// --rule-set lines.
pub fn settings(dir: &Path, extra: Value, rule_sets: &[&str]) -> config::Settings {
    let rules = dir.join("rules.json");
    std::fs::write(&rules, r#"{"rules": [{"name": "bap-gateway", "handler": "handlers/bap.py:handle", "settings": {}}]}"#).unwrap();
    let mut cfg = serde_json::json!({"tcp_port": 0, "sniff_timeout": 0.3, "bap_stats_interval": 30.0, "rules_reload_s": 0});
    if let (Some(c), Some(e)) = (cfg.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            c.insert(k.clone(), v.clone());
        }
    }
    let cfgf = dir.join("config.json");
    std::fs::write(&cfgf, serde_json::to_vec(&cfg).unwrap()).unwrap();
    let mut args: Vec<String> = vec![
        "--run-dir".into(),
        dir.display().to_string(),
        "--rules".into(),
        rules.display().to_string(),
        "--config".into(),
        cfgf.display().to_string(),
    ];
    for r in rule_sets {
        args.push("--rule-set".into());
        args.push(r.to_string());
    }
    config::load(&args, &HashMap::new()).unwrap()
}

pub async fn start(
    dir: &Path,
    extra: Value,
    rule_sets: &[&str],
    f: impl FnOnce(&Core) -> Services,
) -> Server {
    let core = Core::open(settings(dir, extra, rule_sets)).unwrap();
    let services = f(&core);
    Server::start(core, services).await.unwrap()
}

pub fn log_lines(dir: &Path) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.join("server/server.jsonl")).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

pub fn events<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["event"] == event).collect()
}

pub fn frame(msg: u16, id: u32, body: &[u8]) -> Vec<u8> {
    build_message(msg, id, body, None, 2)
}

/// The echo answer: type + 1, same id, status 200, same payload.
pub fn echo(msg: &BapMessage) -> OutMessage {
    OutMessage {
        msg: msg.msg().wrapping_add(1),
        id: msg.id(),
        status: Some(200),
        payload: msg.payload().to_vec(),
    }
}

/// Reads one BAP frame -> (msg, id, rest of the inner payload).
pub async fn read_frame(s: &mut TcpStream) -> std::io::Result<(u16, u32, Vec<u8>)> {
    let mut h = [0u8; 6];
    s.read_exact(&mut h).await?;
    let len = u32::from_be_bytes([h[2], h[3], h[4], h[5]]) as usize;
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).await?;
    Ok((
        u16::from_be_bytes([p[0], p[1]]),
        u32::from_be_bytes([p[2], p[3], p[4], p[5]]),
        p[6..].to_vec(),
    ))
}

pub async fn connect(addr: std::net::SocketAddr, xuid: Option<&str>) -> TcpStream {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.set_nodelay(true).unwrap();
    if let Some(x) = xuid {
        s.write_all(format!("SRX1 XUID {x}\n").as_bytes())
            .await
            .unwrap();
    }
    s
}

/// True when the server closed `s` (EOF or reset) within `wait`.
pub async fn closed_by_server(s: &mut TcpStream, wait: Duration) -> bool {
    let mut b = [0u8; 256];
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        match tokio::time::timeout_at(deadline, s.read(&mut b)).await {
            Err(_) => return false,
            Ok(Ok(0)) | Ok(Err(_)) => return true,
            Ok(Ok(_)) => continue,
        }
    }
}

/// Records every routed message and answers each with `msg + 1`, same id, status 200, same body. A link whose conn is
/// in `slow` is handled with a blocking sleep first (a stand-in for slow game logic on that link).
/// (conn, msg, id, body)
pub type Seen = (String, u16, u32, Vec<u8>);

#[derive(Default)]
pub struct EchoRouter {
    pub seen: Mutex<Vec<Seen>>,
    pub opened: Mutex<Vec<String>>,
    pub closed: Mutex<Vec<(String, String)>>,
    pub slow: Mutex<HashMap<String, Duration>>,
    pub slow_xuid: Mutex<HashMap<String, Duration>>,
    pub record: bool,
    /// The slow links' work runs in a per-link game actor on its own thread (the wave-2 shape: game logic off the link
    /// path) instead of inside the link actor's `route`.
    pub slow_in_own_actor: bool,
    pub games: Mutex<HashMap<String, Addr<SlowGame>>>,
}

/// A per-link stand-in for slow game logic: sleeps, then answers through the link.
pub struct SlowGame {
    pub delay: Duration,
}

impl Actor for SlowGame {
    type Msg = (LinkHandle, BapMessage);
    fn handle(&mut self, (link, msg): (LinkHandle, BapMessage), _ctx: &mut Ctx<Self>) {
        std::thread::sleep(self.delay);
        let _ = link.respond(&msg, vec![echo(&msg)], ReplySource::Engine);
    }
}

impl Router for EchoRouter {
    fn link_opened(&self, link: &LinkHandle) {
        self.opened.lock().unwrap().push(link.conn().to_string());
    }
    fn route(&self, link: &LinkHandle, msg: BapMessage) {
        let delay = self
            .slow
            .lock()
            .unwrap()
            .get(link.conn())
            .copied()
            .or_else(|| {
                link.xuid()
                    .and_then(|x| self.slow_xuid.lock().unwrap().get(&*x).copied())
            });
        if let Some(d) = delay {
            if self.slow_in_own_actor {
                let mut games = self.games.lock().unwrap();
                let game = games.entry(link.conn().to_string()).or_insert_with(|| {
                    spawn(
                        SlowGame { delay: d },
                        MailboxOpts::new("game", 4096).placed(Placement::OwnThread),
                    )
                    .0
                });
                let _ = game.try_send((link.clone(), msg));
                return;
            }
            std::thread::sleep(d);
        }
        if self.record {
            self.seen.lock().unwrap().push((
                link.conn().to_string(),
                msg.msg(),
                msg.id(),
                msg.payload().to_vec(),
            ));
        }
        let _ = link.respond(&msg, vec![echo(&msg)], ReplySource::Engine);
    }
    fn link_closed(&self, link: &LinkHandle, why: &str) {
        self.closed
            .lock()
            .unwrap()
            .push((link.conn().to_string(), why.to_string()));
    }
}

pub fn services_with(core: &Core, router: Arc<dyn Router>) -> Services {
    let mut s = Services::stubs(&core.log);
    s.router = router;
    s
}
