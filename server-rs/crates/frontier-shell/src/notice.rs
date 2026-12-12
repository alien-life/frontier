//! The notice port: Xenia's notice client (JSON lines; XeniaDestiny/server/handlers/notice_x360.py `Hub`). The shell does
//! what the Python's Hub does with a connection - the gateway's SRX1 line, the hello, the per-player registry, the caps,
//! the limits - and hands every other line to the [`NoticeRouter`] (the wave-2 notice hub: policy, requests, admin).
//!
//! Configured by `bap-gateway.xdr_notice` (absent, not an object, or `"on": false` = no listener), keys and defaults as
//! notice_x360.py DEFAULTS: host, port (18090), identity_from, require_identity, max_connections (256), hello_timeout_s (15).
//!
//! Sending (`NoticeConns::send`) never waits: each connection has a bounded line queue (`notice_out_queue`); a full queue
//! drops that connection (counted `dropped`), as the Python's send timeout did.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::config::{truthy, Settings};
use crate::fields;
use crate::log::Logger;
use crate::services::NoticeRouter;

#[derive(Debug, Clone)]
pub struct NoticeConfig {
    pub host: String,
    pub port: u16,
    pub identity_from: Vec<String>,
    pub require_identity: bool,
    pub max_connections: usize,
    pub hello_timeout: Duration,
}

impl NoticeConfig {
    /// notice_x360.py `config`: DEFAULTS merged with `xdr_notice`, None when absent or off.
    pub fn from_settings(s: &Settings) -> Option<NoticeConfig> {
        let raw = s.bap().get("xdr_notice")?.as_object()?;
        if !raw.get("on").is_none_or(truthy) {
            return None;
        }
        let num = |k: &str, d: f64| raw.get(k).and_then(Value::as_f64).unwrap_or(d);
        Some(NoticeConfig {
            host: raw
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or("127.0.0.1")
                .to_string(),
            port: num("port", 18090.0) as u16,
            identity_from: raw
                .get("identity_from")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            require_identity: raw.get("require_identity").is_some_and(truthy),
            max_connections: num("max_connections", 256.0) as usize,
            hello_timeout: Duration::from_secs_f64(num("hello_timeout_s", 15.0).max(0.0)),
        })
    }
}

/// One Xenia notice connection.
pub struct NoticeConn {
    pub serial: u64,
    pub peer: String,
    /// The XUID the gateway's SRX1 line named (then a hello must name the same player).
    bound: Mutex<Option<Arc<str>>>,
    player: Mutex<Option<Arc<str>>>,
    caps: Mutex<Vec<String>>,
    out: mpsc::Sender<Bytes>,
    cancel: CancellationToken,
}

impl NoticeConn {
    pub fn bound(&self) -> Option<Arc<str>> {
        self.bound.lock().ok().and_then(|b| b.clone())
    }
    pub fn player(&self) -> Option<Arc<str>> {
        self.player.lock().ok().and_then(|p| p.clone())
    }
    pub fn caps(&self) -> Vec<String> {
        self.caps.lock().map(|c| c.clone()).unwrap_or_default()
    }
    /// One JSON line to this connection. false: it was dropped (queue full) or is gone.
    pub fn send(&self, msg: &Value) -> bool {
        let mut line = serde_json::to_vec(msg).unwrap_or_default();
        line.push(b'\n');
        match self.out.try_send(Bytes::from(line)) {
            Ok(()) => true,
            Err(_) => {
                self.cancel.cancel();
                false
            }
        }
    }
    pub fn close(&self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub struct NoticeCounts {
    pub accepted: AtomicU64,
    pub hello: AtomicU64,
    pub bad_line: AtomicU64,
    pub sent: AtomicU64,
    pub dropped: AtomicU64,
    pub bound: AtomicU64,
    pub identity_refused: AtomicU64,
    pub hello_foreign: AtomicU64,
    pub refused_full: AtomicU64,
    pub hello_timeout: AtomicU64,
    pub accept_error: AtomicU64,
    /// R1-3: client lines dropped by a connection's rate limit ([`LineRate`])
    pub rate_dropped: AtomicU64,
    /// R1-6: older connections of a player closed for [`MAX_CONNS_PER_PLAYER`]
    pub per_player_closed: AtomicU64,
}

/// R1-6: notice connections one player (XUID) may hold; a newer one closes the oldest. Xenia's notice client holds ONE
/// (xdr_notice.cc, relayed by the launcher as one gateway stream) and reconnects at once when it ends, so a stale one and its
/// replacement can overlap briefly; 4 leaves room for that while one player can no longer fill `max_connections` (256).
pub const MAX_CONNS_PER_PLAYER: usize = 4;

/// R1-3: a token bucket (tokens per second, burst), on the caller's clock.
#[derive(Debug, Clone)]
pub struct Bucket {
    rate: f64,
    burst: f64,
    tokens: f64,
    at: tokio::time::Instant,
}

impl Bucket {
    pub fn new(rate: f64, burst: f64, now: tokio::time::Instant) -> Bucket {
        Bucket {
            rate,
            burst,
            tokens: burst,
            at: now,
        }
    }
    pub fn take(&mut self, now: tokio::time::Instant) -> bool {
        let dt = now.saturating_duration_since(self.at).as_secs_f64();
        self.at = now;
        self.tokens = (self.tokens + dt * self.rate).min(self.burst);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// R1-3: every client line after the first passes `all`; the events that change server state (and may write a state file)
/// also pass `state`. The Xenia client sends unit_watch hits at <= 20/s per watch (<= 8 watches, xdr_netops.cc), fireteam
/// only when it changed (xdr_fireteam.cc), title_set / input_mode on a player's action; chat_send has its own limit
/// (chat.rs "rate"). Excess lines are dropped and counted (`rate_dropped`), one `notice` log line per connection per
/// [`RATE_LOG_WINDOW`].
pub struct LineRate {
    all: Bucket,
    state: Bucket,
    dropped: u64,
    logged_at: Option<tokio::time::Instant>,
}

pub const RATE_ALL: (f64, f64) = (400.0, 800.0);
pub const RATE_STATE: (f64, f64) = (5.0, 20.0);
pub const RATE_LOG_WINDOW: Duration = Duration::from_secs(10);
/// The events [`LineRate`]'s `state` bucket applies to.
pub const STATE_EVENTS: &[&str] = &["title_set", "input_mode", "fireteam"];

impl LineRate {
    pub fn new(now: tokio::time::Instant) -> LineRate {
        LineRate {
            all: Bucket::new(RATE_ALL.0, RATE_ALL.1, now),
            state: Bucket::new(RATE_STATE.0, RATE_STATE.1, now),
            dropped: 0,
            logged_at: None,
        }
    }

    /// Whether this line may go on. `event` = its "event" field if it has one (a cheap scan, not a parse).
    pub fn admit(&mut self, event: Option<&str>, now: tokio::time::Instant) -> bool {
        if !self.all.take(now) {
            return false;
        }
        match event {
            Some(e) if STATE_EVENTS.contains(&e) => self.state.take(now),
            _ => true,
        }
    }

    /// Counts a dropped line; `Some(n)` = log now (n dropped since the last log line).
    pub fn dropped(&mut self, now: tokio::time::Instant) -> Option<u64> {
        self.dropped += 1;
        if self
            .logged_at
            .is_some_and(|t| now.saturating_duration_since(t) < RATE_LOG_WINDOW)
        {
            return None;
        }
        self.logged_at = Some(now);
        Some(std::mem::take(&mut self.dropped))
    }
}

/// The value of a line's top-level `"event":"..."` without parsing it (the line is parsed once, later, if admitted).
fn event_name(line: &[u8]) -> Option<&str> {
    let key = b"\"event\"";
    let i = line.windows(key.len()).position(|w| w == key)? + key.len();
    let rest = &line[i..];
    let rest = &rest[rest.iter().position(|b| !b.is_ascii_whitespace())?..];
    let rest = rest.strip_prefix(b":")?;
    let rest = &rest[rest.iter().position(|b| !b.is_ascii_whitespace())?..];
    let rest = rest.strip_prefix(b"\"")?;
    let end = rest.iter().position(|&b| b == b'"')?;
    std::str::from_utf8(&rest[..end]).ok()
}

#[derive(Default)]
struct Registry {
    open: HashMap<u64, Arc<NoticeConn>>,
    by_player: HashMap<Arc<str>, Vec<Arc<NoticeConn>>>,
}

/// The per-player registry of notice connections: what the wave-2 notice hub sends through.
#[derive(Clone, Default)]
pub struct NoticeConns {
    reg: Arc<Mutex<Registry>>,
    pub counts: Arc<NoticeCounts>,
}

impl NoticeConns {
    /// A message to every connection of `player`. -> connections reached.
    pub fn send(&self, player: &str, msg: &Value) -> usize {
        let conns: Vec<Arc<NoticeConn>> = self
            .reg
            .lock()
            .map(|r| r.by_player.get(player).cloned().unwrap_or_default())
            .unwrap_or_default();
        let mut n = 0;
        for c in conns {
            if c.send(msg) {
                n += 1;
                self.counts.sent.fetch_add(1, Relaxed);
            } else {
                self.counts.dropped.fetch_add(1, Relaxed);
            }
        }
        n
    }
    pub fn players(&self) -> Vec<String> {
        let mut p: Vec<String> = self
            .reg
            .lock()
            .map(|r| r.by_player.keys().map(|k| k.to_string()).collect())
            .unwrap_or_default();
        p.sort();
        p
    }
    pub fn connections(&self, player: &str) -> usize {
        self.reg
            .lock()
            .map(|r| r.by_player.get(player).map_or(0, Vec::len))
            .unwrap_or(0)
    }
    /// notice_x360 / admin_x360 `link_status`: (connections the gateway's SRX1 line bound to this XUID, plain hellos naming it).
    pub fn link_status(&self, player: &str) -> (usize, usize) {
        let conns: Vec<Arc<NoticeConn>> = self
            .reg
            .lock()
            .map(|r| r.by_player.get(player).cloned().unwrap_or_default())
            .unwrap_or_default();
        let bound = conns
            .iter()
            .filter(|c| c.bound().is_some_and(|b| b.eq_ignore_ascii_case(player)))
            .count();
        (bound, conns.len() - bound)
    }
    /// notice_x360 `link_ids`: the serials of the player's connections.
    pub fn link_ids(&self, player: &str) -> Vec<u64> {
        self.reg
            .lock()
            .map(|r| {
                r.by_player
                    .get(player)
                    .map(|cs| cs.iter().map(|c| c.serial).collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    }
    /// The union of the caps the player's connections named in their hello.
    pub fn caps(&self, player: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .reg
            .lock()
            .map(|r| {
                r.by_player
                    .get(player)
                    .map(|cs| cs.iter().flat_map(|c| c.caps()).collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        out.sort();
        out.dedup();
        out
    }
    fn open_count(&self) -> usize {
        self.reg.lock().map(|r| r.open.len()).unwrap_or(usize::MAX)
    }
    fn add_open(&self, c: &Arc<NoticeConn>) {
        if let Ok(mut r) = self.reg.lock() {
            r.open.insert(c.serial, c.clone());
        }
    }
    fn bind(&self, c: &Arc<NoticeConn>, player: Arc<str>) -> usize {
        let Ok(mut r) = self.reg.lock() else { return 0 };
        if let Some(old) = c.player() {
            if *old != *player {
                if let Some(v) = r.by_player.get_mut(&old) {
                    v.retain(|x| x.serial != c.serial);
                }
            }
        }
        if let Ok(mut p) = c.player.lock() {
            *p = Some(player.clone());
        }
        let v = r.by_player.entry(player).or_default();
        if !v.iter().any(|x| x.serial == c.serial) {
            v.push(c.clone());
        }
        // R1-6: the oldest beyond the cap are closed (their tasks end and drop_conn forgets them)
        while v.len() > MAX_CONNS_PER_PLAYER {
            let old = v.remove(0);
            old.close();
            self.counts.per_player_closed.fetch_add(1, Relaxed);
        }
        v.len()
    }
    fn drop_conn(&self, c: &NoticeConn) {
        if let Ok(mut r) = self.reg.lock() {
            r.open.remove(&c.serial);
            if let Some(p) = c.player() {
                if let Some(v) = r.by_player.get_mut(&p) {
                    v.retain(|x| x.serial != c.serial);
                    if v.is_empty() {
                        r.by_player.remove(&p);
                    }
                }
            }
        }
    }
}

fn is_hex16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The accept loop of the notice port.
#[allow(clippy::too_many_arguments)]
pub async fn serve(
    listener: TcpListener,
    cfg: NoticeConfig,
    conns: NoticeConns,
    router: Arc<dyn NoticeRouter>,
    log: Logger,
    out_queue: usize,
    cancel: CancellationToken,
    tracker: TaskTracker,
) {
    let mut serial = 0u64;
    loop {
        let (sock, peer) = tokio::select! {
            _ = cancel.cancelled() => return,
            r = listener.accept() => match r {
                Ok(x) => x,
                Err(_) => {
                    // out of descriptors: the listener stays (notice_x360.py _accept_loop)
                    conns.counts.accept_error.fetch_add(1, Relaxed);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            },
        };
        conns.counts.accepted.fetch_add(1, Relaxed);
        if conns.open_count() >= cfg.max_connections {
            conns.counts.refused_full.fetch_add(1, Relaxed);
            continue;
        }
        serial += 1;
        let (tx, rx) = mpsc::channel(out_queue.max(1));
        let conn = Arc::new(NoticeConn {
            serial,
            peer: peer.ip().to_string(),
            bound: Mutex::new(None),
            player: Mutex::new(None),
            caps: Mutex::new(Vec::new()),
            out: tx,
            cancel: cancel.child_token(),
        });
        conns.add_open(&conn);
        let (cfg, conns, router, log) = (cfg.clone(), conns.clone(), router.clone(), log.clone());
        tracker.spawn(async move {
            serve_conn(sock, conn, rx, cfg, conns, router, log).await;
        });
    }
}

enum First {
    Bound(Arc<str>),
    Ordinary,
    Drop,
}

async fn serve_conn(
    sock: TcpStream,
    conn: Arc<NoticeConn>,
    mut out_rx: mpsc::Receiver<Bytes>,
    cfg: NoticeConfig,
    conns: NoticeConns,
    router: Arc<dyn NoticeRouter>,
    log: Logger,
) {
    let _ = sock.set_nodelay(true);
    let (mut rd, mut wr) = sock.into_split();
    let cancel = conn.cancel.clone();
    let wcancel = cancel.clone();
    let writer = tokio::spawn(async move {
        loop {
            let line = tokio::select! {
                _ = wcancel.cancelled() => break,
                l = out_rx.recv() => match l { Some(l) => l, None => break },
            };
            if wr.write_all(&line).await.is_err() {
                wcancel.cancel();
                break;
            }
        }
    });
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = vec![0u8; 4096];
    let mut first = true;
    let hello_deadline = tokio::time::Instant::now() + cfg.hello_timeout;
    let mut rate = LineRate::new(tokio::time::Instant::now());
    'read: loop {
        let wait = async {
            if cfg.hello_timeout.is_zero() || conn.player().is_some() {
                std::future::pending::<()>().await
            } else {
                tokio::time::sleep_until(hello_deadline).await
            }
        };
        let n = tokio::select! {
            _ = cancel.cancelled() => break,
            _ = wait => {
                conns.counts.hello_timeout.fetch_add(1, Relaxed);
                break;
            }
            r = rd.read(&mut chunk) => match r { Ok(0) | Err(_) => break, Ok(n) => n },
        };
        buf.extend_from_slice(&chunk[..n]);
        while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=nl).take(nl).collect();
            if first {
                first = false;
                match first_line(&conn, &line, &cfg, &conns, &log) {
                    First::Drop => break 'read,
                    First::Bound(x) => {
                        if let Ok(mut b) = conn.bound.lock() {
                            *b = Some(x.clone());
                        }
                        conns.bind(&conn, x);
                        conns.counts.bound.fetch_add(1, Relaxed);
                        continue;
                    }
                    First::Ordinary => {}
                }
            }
            let now = tokio::time::Instant::now();
            if !rate.admit(event_name(&line), now) {
                conns.counts.rate_dropped.fetch_add(1, Relaxed);
                if let Some(n) = rate.dropped(now) {
                    log.note(
                        "hub",
                        "notice",
                        fields![
                            ("what", "rate"),
                            ("dropped", n),
                            ("player", conn.player().as_deref().unwrap_or("")),
                            ("peer", conn.peer.as_str()),
                            ("line_event", event_name(&line).unwrap_or("")),
                            ("hint", "R1-3: client lines over the connection's rate limit are dropped (notice.rs LineRate)")
                        ],
                    );
                }
                continue;
            }
            on_line(&conn, &line, &conns, &router, &log);
        }
        if buf.len() > 65536 {
            break;
        }
    }
    if rate.dropped > 0 {
        // R1-3: the drops since the last rate line (the window had not rolled over)
        log.note(
            "hub",
            "notice",
            fields![
                ("what", "rate"),
                ("dropped", rate.dropped),
                ("player", conn.player().as_deref().unwrap_or("")),
                ("peer", conn.peer.as_str()),
                ("at_close", true)
            ],
        );
    }
    cancel.cancel();
    let _ = writer.await;
    router.on_close(&conn);
    conns.drop_conn(&conn);
}

/// notice_x360.py `_identity_line`.
fn first_line(
    conn: &NoticeConn,
    line: &[u8],
    cfg: &NoticeConfig,
    conns: &NoticeConns,
    log: &Logger,
) -> First {
    let srx1 = line.starts_with(b"SRX1 ");
    if srx1 && cfg.identity_from.contains(&conn.peer) {
        let text = String::from_utf8_lossy(line);
        let parts: Vec<&str> = text.trim().split(' ').collect();
        if parts.len() == 3 && parts[1] == "XUID" && is_hex16(parts[2]) {
            return First::Bound(Arc::from(parts[2].to_ascii_uppercase().as_str()));
        }
    }
    if srx1 || cfg.require_identity {
        let n = conns.counts.identity_refused.fetch_add(1, Relaxed) + 1;
        if n <= 20 || n % 1000 == 0 {
            log.note(
                "hub",
                "notice",
                fields![("what", "identity"), ("refused", true), ("peer", conn.peer.as_str()), ("count", n),
                        ("hint", "SECURITY_AUDIT B2: an SRX1 line from an address that is not the gateway (identity_from), or none with require_identity")],
            );
        }
        return First::Drop;
    }
    First::Ordinary
}

/// notice_x360.py `_line`: hello here; admin / reply / event lines go to the router.
fn on_line(
    conn: &Arc<NoticeConn>,
    raw: &[u8],
    conns: &NoticeConns,
    router: &Arc<dyn NoticeRouter>,
    log: &Logger,
) {
    let msg: Option<Value> = serde_json::from_slice(raw).ok();
    let Some(Value::Object(obj)) = msg else {
        conns.counts.bad_line.fetch_add(1, Relaxed);
        return;
    };
    if obj.contains_key("admin") || obj.contains_key("reply") {
        router.on_line(conn, Value::Object(obj));
        return;
    }
    if obj.contains_key("event") {
        if conn.player().is_none() {
            conns.counts.bad_line.fetch_add(1, Relaxed); // an event before the hello has no player to route to
            return;
        }
        router.on_line(conn, Value::Object(obj));
        return;
    }
    let Some(Value::Object(hello)) = obj.get("hello") else {
        conns.counts.bad_line.fetch_add(1, Relaxed);
        return;
    };
    let player = hello
        .get("player")
        .map(|p| p.as_str().map_or_else(|| p.to_string(), str::to_string))
        .unwrap_or_default();
    let player = player.trim().to_ascii_uppercase();
    if !is_hex16(&player) {
        conns.counts.bad_line.fetch_add(1, Relaxed);
        let shown: String = player.chars().take(32).collect();
        log.note(
            "hub",
            "notice",
            fields![
                ("what", "hello"),
                ("refused", true),
                ("player", shown),
                ("hint", "PT2-A: the player id is 16 hex digits (the XUID)")
            ],
        );
        return;
    }
    if let Some(b) = conn.bound() {
        if *b != *player {
            conns.counts.bad_line.fetch_add(1, Relaxed);
            conns.counts.hello_foreign.fetch_add(1, Relaxed);
            log.note("hub", "notice", fields![("what", "hello"), ("refused", true), ("player", player.as_str()), ("bound", &*b),
                                             ("hint", "SECURITY_AUDIT B2: the hello names another player than the gateway's SRX1 line")]);
            return;
        }
    }
    let caps: Vec<String> = match hello.get("caps") {
        Some(Value::Array(a)) => a
            .iter()
            .map(|c| c.as_str().map_or_else(|| c.to_string(), str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    if let Ok(mut c) = conn.caps.lock() {
        *c = caps.clone();
    }
    let n = conns.bind(conn, Arc::from(player.as_str()));
    conns.counts.hello.fetch_add(1, Relaxed);
    let mut sorted = caps;
    sorted.sort();
    log.note(
        "hub",
        "notice",
        fields![
            ("what", "hello"),
            ("player", player.as_str()),
            ("connections", n),
            ("caps", sorted),
            ("v", hello.get("v").cloned().unwrap_or(Value::Null))
        ],
    );
    router.on_hello(conn);
}

#[cfg(test)]
mod rate_tests {
    use super::*;

    #[test]
    fn event_names() {
        assert_eq!(
            event_name(br#"{"event":"title_set","id":"off"}"#),
            Some("title_set")
        );
        assert_eq!(
            event_name(br#"{"id":1, "event" : "fireteam"}"#),
            Some("fireteam")
        );
        assert_eq!(event_name(br#"{"hello":{"player":"x"}}"#), None);
        assert_eq!(event_name(br#"{"event":"#), None);
    }

    /// R1-3: a title_set flood passes at most the state bucket's burst + rate; unit_watch at the client's real worst case
    /// (8 watches x 20 hits/s + thresholds) passes whole; one log line per window.
    #[test]
    fn line_rate() {
        let t0 = tokio::time::Instant::now();
        let mut r = LineRate::new(t0);
        let mut passed = 0;
        let mut logs = 0;
        for i in 0..3000u32 {
            let now = t0 + Duration::from_micros(u64::from(i) * 1666); // 3000 lines in 5 s
            if r.admit(Some("title_set"), now) {
                passed += 1;
            } else if r.dropped(now).is_some() {
                logs += 1;
            }
        }
        assert!(passed <= 20 + 5 * 5 + 1, "{passed}");
        assert_eq!(logs, 1);
        let mut r = LineRate::new(t0);
        for i in 0..2000u32 {
            let now = t0 + Duration::from_micros(u64::from(i) * 5000); // 200 lines/s for 10 s
            assert!(r.admit(Some("unit_watch"), now), "line {i}");
        }
        // a fireteam change now and then is never dropped
        let mut r = LineRate::new(t0);
        for i in 0..100u32 {
            assert!(r.admit(
                Some("fireteam"),
                t0 + Duration::from_millis(u64::from(i) * 500)
            ));
        }
    }
}

#[cfg(test)]
mod cap_tests {
    use super::*;

    fn conn(serial: u64) -> (Arc<NoticeConn>, mpsc::Receiver<Bytes>) {
        let (tx, rx) = mpsc::channel(4);
        (
            Arc::new(NoticeConn {
                serial,
                peer: "127.0.0.1".into(),
                bound: Mutex::new(None),
                player: Mutex::new(None),
                caps: Mutex::new(Vec::new()),
                out: tx,
                cancel: CancellationToken::new(),
            }),
            rx,
        )
    }

    /// R1-6: one player's 10th connection leaves MAX_CONNS_PER_PLAYER registered, the oldest closed; another player is
    /// unaffected.
    #[test]
    fn per_player_cap_closes_the_oldest() {
        let conns = NoticeConns::default();
        let p: Arc<str> = Arc::from("0009F10000000002");
        let mut all = Vec::new();
        for i in 1..=10 {
            let (c, rx) = conn(i);
            conns.add_open(&c);
            assert!(conns.bind(&c, p.clone()) <= MAX_CONNS_PER_PLAYER);
            all.push((c, rx));
        }
        assert_eq!(conns.connections(&p), MAX_CONNS_PER_PLAYER);
        assert_eq!(conns.link_ids(&p), vec![7, 8, 9, 10]);
        for (c, _) in &all[..6] {
            assert!(c.cancel.is_cancelled(), "old {} closed", c.serial);
        }
        for (c, _) in &all[6..] {
            assert!(!c.cancel.is_cancelled());
        }
        assert_eq!(conns.counts.per_player_closed.load(Relaxed), 6);
        let (o, _rx) = conn(99);
        assert_eq!(conns.bind(&o, Arc::from("0009F10000000003")), 1);
        // the closed ones' tasks end: drop_conn keeps the live ones
        for (c, _) in &all[..6] {
            conns.drop_conn(c);
        }
        assert_eq!(conns.connections(&p), MAX_CONNS_PER_PLAYER);
    }
}
