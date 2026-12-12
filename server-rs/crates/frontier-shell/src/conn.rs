//! Listeners and connection tasks (server.py `_accept_loop`, `_tcp_conn`, `_stream`, `_http_loop`, `_raw_loop`,
//! `_bap_loop`).
//!
//! Per connection, in order: the total cap at accept (`max_connections`), the gateway's SRX1 identity line
//! (`identity_from` / `identity_required`), the per-player cap (`max_connections_per_key`: the bound XUID, else the peer
//! address), the emulator's SRE1 preamble (funnel listeners), `tcp_open`, first-bytes sniffing, then the protocol driver,
//! and `tcp_close` with the first close reason. Refusals are counted (`refused`: the first 20 of each kind, then every
//! 1000th). The accept loop survives EMFILE and friends (it waits 0.2 s and goes on).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_actor::{spawn, MailboxOpts};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::config::ServerConfig;
use crate::directory::Directory;
use crate::fields;
use crate::link::{self, LinkActor, LinkConfig, LinkHandle, LinkShared};
use crate::log::{Fields, Logger};
use crate::services::{ConnInfo, HttpCtx, RawAction, Services};
use crate::wire::{self, PreambleParse, Sniff, Srx1};

/// Connection caps (server.py `_take_slot` / `_give_slot`, `_note_refusal`).
pub struct Limiter {
    max_total: usize,
    max_key: usize,
    open: AtomicUsize,
    per_key: Mutex<HashMap<String, usize>>,
    refusals: Mutex<HashMap<&'static str, u64>>,
    log: Logger,
}

/// A held connection slot; dropping it gives the slot back.
pub struct Slot {
    limiter: Arc<Limiter>,
    key: Option<String>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(k) = self.key.take() {
            if let Ok(mut m) = self.limiter.per_key.lock() {
                match m.get_mut(&k) {
                    Some(n) if *n > 1 => *n -= 1,
                    _ => {
                        m.remove(&k);
                    }
                }
            }
        } else {
            self.limiter.open.fetch_sub(1, Relaxed);
        }
    }
}

impl Limiter {
    pub fn new(max_total: usize, max_key: usize, log: Logger) -> Arc<Limiter> {
        Arc::new(Limiter {
            max_total,
            max_key,
            open: AtomicUsize::new(0),
            per_key: Mutex::new(HashMap::new()),
            refusals: Mutex::new(HashMap::new()),
            log,
        })
    }
    pub fn open(&self) -> usize {
        self.open.load(Relaxed)
    }
    fn take_total(self: &Arc<Self>) -> Option<Slot> {
        let mut cur = self.open.load(Relaxed);
        loop {
            if cur >= self.max_total {
                return None;
            }
            match self
                .open
                .compare_exchange_weak(cur, cur + 1, Relaxed, Relaxed)
            {
                Ok(_) => {
                    return Some(Slot {
                        limiter: self.clone(),
                        key: None,
                    })
                }
                Err(now) => cur = now,
            }
        }
    }
    fn take_key(self: &Arc<Self>, key: &str) -> Option<Slot> {
        let mut m = self.per_key.lock().ok()?;
        let n = m.entry(key.to_string()).or_insert(0);
        if *n >= self.max_key {
            return None;
        }
        *n += 1;
        Some(Slot {
            limiter: self.clone(),
            key: Some(key.to_string()),
        })
    }
    /// One refused connection: counted; logged the first 20 times per kind and then every 1000th.
    pub fn refuse(&self, kind: &'static str, mut fields: Fields) {
        let n = match self.refusals.lock() {
            Ok(mut m) => {
                let n = m.entry(kind).or_insert(0);
                *n += 1;
                *n
            }
            Err(_) => return,
        };
        if n <= 20 || n % 1000 == 0 {
            let mut all: Fields = fields![("kind", kind), ("count", n)];
            all.append(&mut fields);
            self.log.write("refused", all);
        }
    }
    pub fn refusals(&self, kind: &str) -> u64 {
        self.refusals
            .lock()
            .map(|m| m.get(kind).copied().unwrap_or(0))
            .unwrap_or(0)
    }
}

/// Everything a connection task needs.
#[derive(Clone)]
pub struct ConnEnv {
    pub cfg: Arc<ServerConfig>,
    pub log: Logger,
    pub services: Services,
    pub directory: Directory,
    pub limiter: Arc<Limiter>,
    pub cancel: CancellationToken,
    pub conn_seq: Arc<AtomicU64>,
    pub link_cfg: LinkConfig,
    /// handlers/bap.py settings of the `bap-gateway` rule, for every link's SignInServer
    pub sign_in: wire::SignInConfig,
}

/// The accept loop of one TCP listener (`kind`: "funnel" or "direct").
pub async fn accept_loop(
    listener: TcpListener,
    kind: &'static str,
    env: ConnEnv,
    tracker: TaskTracker,
) {
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    loop {
        let accepted = tokio::select! {
            _ = env.cancel.cancelled() => return,
            r = listener.accept() => r,
        };
        let (sock, peer) = match accepted {
            Ok(x) => x,
            Err(e) => {
                // out of descriptors (EMFILE / ENFILE), memory or buffers: the listener stays (SECURITY_AUDIT B3)
                env.limiter.refuse(
                    "accept_error",
                    fields![("listener", kind), ("port", port), ("error", e.to_string())],
                );
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let Some(slot) = env.limiter.take_total() else {
            env.limiter.refuse(
                "max_connections",
                fields![
                    ("listener", kind),
                    ("peer", peer.to_string()),
                    ("limit", env.cfg.max_connections)
                ],
            );
            drop(sock);
            continue;
        };
        let n = env.conn_seq.fetch_add(1, Relaxed) + 1;
        let conn_id: Arc<str> = Arc::from(format!("t{n:05}").as_str());
        let env2 = env.clone();
        tracker.spawn(async move {
            tcp_conn(sock, peer, kind, port, conn_id, env2).await;
            drop(slot);
        });
    }
}

enum More {
    Got,
    Timeout,
    Closed,
}

async fn read_more(sock: &mut TcpStream, head: &mut Vec<u8>, deadline: Instant) -> More {
    let mut chunk = [0u8; 4096];
    match tokio::time::timeout_at(deadline, sock.read(&mut chunk)).await {
        Err(_) => More::Timeout,
        Ok(Ok(0)) | Ok(Err(_)) => More::Closed,
        Ok(Ok(n)) => {
            head.extend_from_slice(&chunk[..n]);
            More::Got
        }
    }
}

struct ConnState {
    conn: Arc<str>,
    orig_ip: String,
    orig_port: u16,
    host: String,
    sock_id: i64, // signed, as Xenia writes it (frontier-connect Preamble.sock_id)
    preamble: bool,
    identity: Option<Arc<str>>,
    rx: u64,
    tx: u64,
}

async fn tcp_conn(
    mut sock: TcpStream,
    peer: std::net::SocketAddr,
    kind: &'static str,
    lport: u16,
    conn: Arc<str>,
    env: ConnEnv,
) {
    let cfg = env.cfg.clone();
    let _ = sock.set_nodelay(true);
    let peer_s = peer.to_string();
    let peer_ip = peer.ip().to_string();
    let local_ip = sock
        .local_addr()
        .map(|a| a.ip().to_string())
        .unwrap_or_default();
    let sniff_timeout = Duration::from_secs_f64(cfg.sniff_timeout.max(0.0));
    let mut head: Vec<u8> = Vec::new();

    // 0. the gateway's identity line (SECURITY_AUDIT B1), then this player's (or address's) share of the connections
    let mut identity: Option<Arc<str>> = None;
    let mut refusal: Option<&str> = None;
    if cfg.identity_from.contains(&peer_ip) {
        let deadline = Instant::now() + sniff_timeout;
        loop {
            match wire::parse_srx1(&head) {
                Srx1::Identity { xuid, consumed } => {
                    head.drain(..consumed);
                    identity = Some(Arc::from(xuid.to_hex().as_str()));
                    break;
                }
                Srx1::Malformed => {
                    refusal = Some("a malformed identity line");
                    break;
                }
                Srx1::NotSrx1 => break,
                Srx1::NeedMore => match read_more(&mut sock, &mut head, deadline).await {
                    More::Got => continue,
                    More::Timeout | More::Closed if !head.is_empty() => {
                        refusal = Some("a malformed identity line");
                        break;
                    }
                    _ => break,
                },
            }
        }
        if refusal.is_none() && identity.is_none() && cfg.identity_required {
            refusal = Some("no identity line from the gateway (identity_required)");
        }
    } else if cfg.identity_required {
        refusal = Some("not from the gateway (identity_required)");
    }
    if let Some(why) = refusal {
        env.limiter.refuse(
            "identity",
            fields![("conn", &*conn), ("peer", peer_s.as_str()), ("why", why)],
        );
        return;
    }
    let key = identity
        .as_deref()
        .map_or_else(|| peer_ip.clone(), str::to_string);
    let Some(_key_slot) = env.limiter.take_key(&key) else {
        env.limiter.refuse(
            "max_connections_per_key",
            fields![
                ("conn", &*conn),
                ("peer", peer_s.as_str()),
                ("key", key.as_str()),
                ("limit", cfg.max_connections_per_key)
            ],
        );
        return;
    };

    // 1. the funnel preamble (direct listeners only look at bytes already there)
    let mut st = ConnState {
        conn: conn.clone(),
        orig_ip: local_ip,
        orig_port: lport,
        host: String::new(),
        sock_id: 0,
        preamble: false,
        identity: identity.clone(),
        rx: 0,
        tx: 0,
    };
    let pre_deadline = Instant::now()
        + if kind == "funnel" {
            sniff_timeout
        } else {
            Duration::from_millis(50)
        };
    loop {
        match wire::parse_preamble(&head) {
            PreambleParse::Preamble(p) => {
                head.drain(..p.consumed);
                st.orig_ip = p.ip.to_string();
                st.orig_port = p.port;
                st.host = p.host;
                st.sock_id = p.sock_id;
                st.preamble = true;
                break;
            }
            PreambleParse::NotPreamble => break,
            PreambleParse::NeedMore => match read_more(&mut sock, &mut head, pre_deadline).await {
                More::Got => continue,
                _ => break,
            },
        }
    }
    env.log.write(
        "tcp_open",
        fields![
            ("conn", &*conn),
            ("listener", kind),
            ("listen_port", lport),
            ("peer", peer_s.as_str()),
            ("orig_ip", st.orig_ip.as_str()),
            ("orig_port", st.orig_port),
            ("host", st.host.as_str()),
            ("sock_id", st.sock_id),
            ("preamble", st.preamble),
            (
                "identity",
                identity.as_deref().map_or(Value::Null, Value::from)
            ),
        ],
    );

    // 2. sniff the first client bytes (a silent client gets idle_timeout)
    let reason = 'conn: {
        let idle = Duration::from_secs_f64(cfg.idle_timeout.max(0.0));
        if head.is_empty() {
            match read_more(&mut sock, &mut head, Instant::now() + idle).await {
                More::Got => {}
                More::Timeout => break 'conn "idle timeout".to_string(),
                More::Closed => break 'conn "peer closed before sending".to_string(),
            }
        }
        let sniff_cfg = wire::SniffConfig {
            bap_ports: cfg.bap.ports.clone(),
            bap_sniff: cfg.bap.sniff,
        };
        let settle = Instant::now() + Duration::from_millis(300);
        let mut verdict = wire::sniff(&head, st.orig_port, &sniff_cfg, false);
        while verdict == Sniff::NeedMore {
            match read_more(&mut sock, &mut head, settle).await {
                More::Got => verdict = wire::sniff(&head, st.orig_port, &sniff_cfg, false),
                // server.py: a slow first segment gets 0.3 s, then the verdict is taken on what is there
                More::Timeout => verdict = wire::sniff(&head, st.orig_port, &sniff_cfg, true),
                More::Closed => break 'conn "peer closed".to_string(),
            }
            if verdict == Sniff::NeedMore && Instant::now() >= settle {
                verdict = Sniff::Raw;
            }
        }
        st.rx = head.len() as u64;
        drive(verdict, &mut sock, head, &mut st, &env).await
    };
    env.log.write(
        "tcp_close",
        fields![
            ("conn", &*conn),
            ("reason", reason),
            ("rx", st.rx),
            ("tx", st.tx)
        ],
    );
}

async fn drive(
    verdict: Sniff,
    sock: &mut TcpStream,
    head: Vec<u8>,
    st: &mut ConnState,
    env: &ConnEnv,
) -> String {
    match verdict {
        Sniff::Tls => {
            env.log.write(
                "tls_error",
                fields![("conn", &*st.conn), ("error", "TLS is not terminated by frontier-server (the 360 path is plaintext behind the gateway)")],
            );
            "tls handshake failed".into()
        }
        // the BAP link watches the server's cancel itself (its reader / writer tokens are children), so its actor is
        // always closed through the link; HTTP and raw streams are simply dropped on shutdown
        Sniff::Bap => bap_link(sock, head, st, env).await,
        Sniff::Http => tokio::select! {
            biased;
            _ = env.cancel.cancelled() => "server stopping".to_string(),
            r = http_loop(sock, head, st, env) => r,
        },
        Sniff::Raw | Sniff::NeedMore => tokio::select! {
            biased;
            _ = env.cancel.cancelled() => "server stopping".to_string(),
            r = raw_loop(sock, head, st, env) => r,
        },
    }
}

// ---- BAP ------------------------------------------------------------------------------------------------------------

static LINK_SEQ: AtomicU64 = AtomicU64::new(0);

async fn bap_link(
    sock: &mut TcpStream,
    head: Vec<u8>,
    st: &mut ConnState,
    env: &ConnEnv,
) -> String {
    env.log.write(
        "bap_open",
        fields![
            ("conn", &*st.conn),
            ("orig_ip", st.orig_ip.as_str()),
            ("orig_port", st.orig_port),
            ("host", st.host.as_str()),
            (
                "note",
                "BAP link: reader -> link actor -> writer (frontier-server)"
            )
        ],
    );
    let id = LINK_SEQ.fetch_add(1, Relaxed) + 1;
    let shared = Arc::new(LinkShared::new(
        id,
        st.conn.clone(),
        st.orig_ip.clone(),
        st.identity.clone(),
        env.cancel.child_token(),
    ));
    let (wtx, wrx) = mpsc::channel(env.link_cfg.out_queue.max(1));
    let mut sign_in = wire::SignInServer::new(env.sign_in.clone());
    sign_in.identity = st.identity.as_deref().and_then(wire::Xuid::parse);
    let actor = LinkActor::new(
        shared.clone(),
        sign_in,
        env.services.signon.clone(),
        wtx,
        env.services.router.clone(),
        env.directory.clone(),
        env.log.clone(),
        env.link_cfg.clone(),
    );
    let (addr, mut exit) = spawn(
        actor,
        MailboxOpts::new(st.conn.to_string(), env.link_cfg.mailbox),
    );
    let handle = LinkHandle::new(shared.clone(), addr);
    let (rd, wr) = sock.split();
    let head_len = head.len() as u64;
    let idle = Duration::from_secs_f64(env.cfg.idle_timeout.max(0.0));
    let reader = link::read_loop(
        rd,
        head,
        handle.clone(),
        idle,
        env.log.clone(),
        env.link_cfg.frame_log,
    );
    let writer = link::write_loop(wr, wrx, shared.clone());
    // the reader and the writer run concurrently on this task (both are I/O only; the actor runs on its own task)
    let (r, ()) = tokio::join!(
        async {
            let r = reader.await;
            handle.close(&r);
            r
        },
        writer
    );
    exit.wait().await;
    st.rx = head_len + shared.rx_bytes.load(Relaxed);
    st.tx = shared.tx_bytes.load(Relaxed);
    shared.reason().unwrap_or(r)
}

// ---- raw (the Demonware lobby) --------------------------------------------------------------------------------------

async fn raw_loop(
    sock: &mut TcpStream,
    head: Vec<u8>,
    st: &mut ConnState,
    env: &ConnEnv,
) -> String {
    let cfg = &env.cfg;
    let lobby = cfg.lobby_ports.contains(&st.orig_port);
    let info = ConnInfo {
        conn: st.conn.clone(),
        peer: String::new(),
        orig_ip: st.orig_ip.clone(),
        orig_port: st.orig_port,
        host: st.host.clone(),
        identity: st.identity.clone(),
    };
    let (sink, mut later) = crate::services::RawSink::channel();
    let mut session = env.services.raw.open(&info, sink);
    let idle_timeout = Duration::from_secs_f64(cfg.idle_timeout.max(0.0));
    let quiet_after = Duration::from_secs_f64(cfg.lobby_quiet_log.max(0.0));
    let lobby_idle = Duration::from_secs_f64(cfg.lobby_idle_timeout.max(0.0));
    let mut pending = head;
    let mut last_rx = Instant::now();
    let mut quiet_logged = false;
    let mut buf = vec![0u8; 64 * 1024];
    let reason = loop {
        if !pending.is_empty() {
            let data = std::mem::take(&mut pending);
            if lobby && quiet_logged {
                env.log.write(
                    "dw_lobby_resumed",
                    fields![
                        ("conn", &*st.conn),
                        ("after_idle", last_rx.elapsed().as_secs_f64())
                    ],
                );
                quiet_logged = false;
            }
            last_rx = Instant::now();
            env.log.write(
                "tcp_data",
                fields![
                    ("conn", &*st.conn),
                    ("tls", false),
                    ("orig_ip", st.orig_ip.as_str()),
                    ("orig_port", st.orig_port),
                    ("host", st.host.as_str()),
                    ("data", env.log.blob(&data))
                ],
            );
            let actions = session.on_data(&data);
            if let Some(why) = raw_actions(sock, actions, st, env).await {
                break why;
            }
        }
        // the next moment the idle rules need a look (server.py _raw_loop, lobby_idle_action)
        let wake = if !lobby {
            last_rx + idle_timeout
        } else if !quiet_logged {
            last_rx + quiet_after.min(lobby_idle)
        } else {
            (last_rx + lobby_idle).max(Instant::now() + Duration::from_secs(30))
        };
        tokio::select! {
            r = sock.read(&mut buf) => match r {
                Ok(0) => break "peer closed".into(),
                Err(e) => break format!("socket error: {e}"),
                Ok(n) => {
                    st.rx += n as u64;
                    pending.extend_from_slice(&buf[..n]);
                }
            },
            a = later.rx.recv() => {
                let Some(a) = a else { continue };
                if let Some(why) = raw_actions(sock, vec![a], st, env).await {
                    break why;
                }
                if later.overflowed() {
                    break "raw sink full".into();
                }
            }
            _ = tokio::time::sleep_until(wake) => {
                let idle = last_rx.elapsed();
                if !lobby {
                    break "idle timeout".into();
                }
                if !quiet_logged && idle >= quiet_after {
                    quiet_logged = true;
                    env.log.write(
                        "dw_lobby_quiet",
                        fields![("conn", &*st.conn), ("idle", idle.as_secs_f64()), ("bap_links_open", env.directory.bap_open()),
                                ("hint", "the console sent nothing on its lobby link (its keepalive comes every 40 s); kept open while its BAP links are (caterpillar, R139-promo)")],
                    );
                }
                if idle >= lobby_idle && env.directory.bap_open() == 0 {
                    break "idle timeout (lobby, no BAP link open)".into();
                }
            }
        }
    };
    session.on_close(&reason);
    reason
}

/// Writes a raw session's actions in order. -> a close reason.
async fn raw_actions(
    sock: &mut TcpStream,
    actions: Vec<RawAction>,
    st: &mut ConnState,
    env: &ConnEnv,
) -> Option<String> {
    for a in actions {
        match a {
            RawAction::Send(_) | RawAction::SendRule(..) => {
                let (out, rule) = match a {
                    RawAction::SendRule(o, r) => (o, r),
                    RawAction::Send(o) => (o, "frontier".to_string()),
                    _ => continue,
                };
                if let Err(e) = sock.write_all(&out).await {
                    return Some(format!("send failed: {e}"));
                }
                st.tx += out.len() as u64;
                env.log.write(
                    "tcp_send",
                    fields![
                        ("conn", &*st.conn),
                        ("rule", rule),
                        ("data", env.log.blob(&out))
                    ],
                );
            }
            RawAction::Note(name, f) => env.log.note(&st.conn, name, f),
            RawAction::NoteW1(n) => env.log.note_w1(&st.conn, n),
            RawAction::Log(event, f) => {
                let mut all: Fields = fields![("conn", &*st.conn)];
                all.extend(f);
                env.log.write(event, all);
            }
            RawAction::Close(why) => return Some(why),
        }
    }
    None
}

// ---- HTTP -----------------------------------------------------------------------------------------------------------

/// server.py `_http_loop` over W1's sans-IO `HttpConn`: bytes in, requests out; the service answers; `HttpConn::respond`
/// renders (Content-Length / Date / Connection as the Python adds them).
async fn http_loop(
    sock: &mut TcpStream,
    head: Vec<u8>,
    st: &mut ConnState,
    env: &ConnEnv,
) -> String {
    use frontier_connect::http::{http_date, HttpConn, HttpEvent};
    let idle = Duration::from_secs_f64(env.cfg.idle_timeout.max(0.0));
    let mut http = HttpConn::new();
    let mut events = http.feed(&head);
    let mut buf = vec![0u8; 16384];
    loop {
        for ev in std::mem::take(&mut events) {
            match ev {
                HttpEvent::Send(b) => {
                    if let Err(e) = sock.write_all(&b).await {
                        return format!("send failed: {e}");
                    }
                    st.tx += b.len() as u64;
                }
                HttpEvent::NotHttp(rest) => return raw_loop(sock, rest, st, env).await,
                HttpEvent::Error(e) => return format!("internal error: {e}"),
                HttpEvent::Request(req) => {
                    let host = match req.host() {
                        "" => st.host.clone(),
                        h => h.to_string(),
                    };
                    let url = format!(
                        "http://{}:{}{}",
                        if host.is_empty() { &st.orig_ip } else { &host },
                        st.orig_port,
                        req.target
                    );
                    let hdr: Vec<Value> = req
                        .header_list
                        .iter()
                        .map(|(k, v)| Value::from(vec![k.clone(), v.clone()]))
                        .collect();
                    env.log.write(
                        "http_request",
                        fields![
                            ("conn", &*st.conn),
                            ("scheme", "http"),
                            ("method", req.method.as_str()),
                            ("target", req.target.as_str()),
                            ("version", req.version.as_str()),
                            ("host", host.as_str()),
                            ("conn_host", st.host.as_str()),
                            ("orig_ip", st.orig_ip.as_str()),
                            ("orig_port", st.orig_port),
                            ("url", url),
                            ("headers", hdr),
                            ("body", env.log.blob(&req.body))
                        ],
                    );
                    let ctx = HttpCtx {
                        conn: st.conn.clone(),
                        tls: false,
                        conn_host: st.host.clone(),
                        host,
                        orig_ip: st.orig_ip.clone(),
                        orig_port: st.orig_port,
                        identity: st.identity.clone(),
                    };
                    let reply = env.services.http.handle(ctx, req.clone()).await;
                    for n in reply.notes {
                        env.log.note_w1(&st.conn, n);
                    }
                    match &reply.action {
                        crate::services::HttpAction::Respond => {}
                        crate::services::HttpAction::Silence
                        | crate::services::HttpAction::Close => {
                            let close = reply.action == crate::services::HttpAction::Close;
                            env.log.write(
                                "http_response",
                                fields![
                                    ("conn", &*st.conn),
                                    ("rule", reply.rule.clone().map_or(Value::Null, Value::from)),
                                    ("action", if close { "close" } else { "silence" })
                                ],
                            );
                            if close {
                                return "closed by rule".into();
                            }
                            continue;
                        }
                        crate::services::HttpAction::Raw(raw) => {
                            if let Err(e) = sock.write_all(raw).await {
                                return format!("send failed: {e}");
                            }
                            st.tx += raw.len() as u64;
                            env.log.write(
                                "http_response",
                                fields![
                                    ("conn", &*st.conn),
                                    ("rule", reply.rule.clone().map_or(Value::Null, Value::from)),
                                    ("action", "respond"),
                                    ("status", Value::Null),
                                    ("headers", Vec::<Value>::new()),
                                    ("body", env.log.blob(raw))
                                ],
                            );
                            if req.client_close() {
                                return "closed after response".into();
                            }
                            continue;
                        }
                    }
                    let secs = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs() as i64);
                    let date = http_date(secs);
                    let (raw, close) = http.respond(&req, &reply.resp, &date);
                    if let Err(e) = sock.write_all(&raw).await {
                        return format!("send failed: {e}");
                    }
                    st.tx += raw.len() as u64;
                    let hj: Vec<Value> = reply
                        .resp
                        .logged_headers(close, &date)
                        .into_iter()
                        .map(|(k, v)| Value::from(vec![k, v]))
                        .collect();
                    env.log.write(
                        "http_response",
                        fields![
                            ("conn", &*st.conn),
                            ("rule", reply.rule.map_or(Value::Null, Value::from)),
                            ("action", "respond"),
                            ("status", reply.resp.status),
                            ("headers", hj),
                            ("body", env.log.blob(&reply.resp.body))
                        ],
                    );
                    if close {
                        return "closed after response".into();
                    }
                }
            }
        }
        let n = match tokio::time::timeout(idle, sock.read(&mut buf)).await {
            Err(_) => return "idle timeout".into(),
            Ok(Ok(0)) => return "peer closed".into(),
            Ok(Err(e)) => return format!("socket error: {e}"),
            Ok(Ok(n)) => n,
        };
        st.rx += n as u64;
        events = http.feed(&buf[..n]);
    }
}
