//! Datagrams of one connection: the Server relay (one UDP socket per host port, toward the game server's funnel) and the Peer
//! relay (console to console by virtual IP), with a per-sender rate limit on the peer path. Datagrams too large for QUIC
//! datagrams travel on a uni stream (Target::Datagrams), in both directions.
//!
//! STALL-1 (research/playtest/pt_20261026/NOTES_STALL.md): nothing here waits on another connection. A large datagram for a
//! connection goes into that connection's own queue, drained by its own writer task; a full queue drops the datagram (as UDP
//! would) instead of holding up the sender's relay loop. Every connection logs a `relay stats` line every STATS_EVERY.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use frontier_proto::frames::{write_stream_datagram, Datagram, Target};
use quinn::Connection;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};

use crate::conn::Counters;
use crate::Shared;

/// Server sockets per connection, and how long one may sit unused.
pub const MAX_SERVER_SOCKETS: usize = 64;
pub const SERVER_SOCKET_IDLE: Duration = Duration::from_secs(120);
/// Peer relay limit per sender: datagrams per second and bytes per second.
pub const PEER_PPS: f64 = 2000.0;
pub const PEER_BPS: f64 = 2_000_000.0;
/// Large datagrams queued toward one connection before new ones are dropped.
pub const BIG_QUEUE: usize = 64;
/// How often each connection logs its `relay stats` line (only when it moved traffic); FRONTIER_GW_STATS_MS overrides it
/// (a closer look during an incident, and the tests).
pub const STATS_EVERY: Duration = Duration::from_secs(30);

fn stats_every() -> Duration {
    std::env::var("FRONTIER_GW_STATS_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|ms| *ms >= 100)
        .map(Duration::from_millis)
        .unwrap_or(STATS_EVERY)
}
/// A large-datagram write that took this long marks the stats line as a `relay trouble` warning.
pub const SLOW_WRITE: Duration = Duration::from_millis(250);

/// Traffic handed TO one connection by every relay (its own server replies and the other consoles' peer datagrams).
#[derive(Default)]
pub struct LinkStats {
    pub to_dgram: AtomicU64,
    pub to_dgram_err: AtomicU64,
    pub to_big_queued: AtomicU64,
    pub to_big_written: AtomicU64,
    pub to_big_dropped: AtomicU64,
    pub to_big_failed: AtomicU64,
    /// the slowest large-datagram write and the deepest queue since the last stats line (reset by it)
    pub big_write_max_us: AtomicU64,
    pub big_backlog_max: AtomicU64,
    /// when the write in progress started (micros since `epoch()`, 0 = none): a write stuck on flow control never finishes,
    /// so the stats line also counts the age of this one
    pub big_write_since_us: AtomicU64,
}

/// The process's time origin for the in-progress write stamp.
fn epoch() -> Instant {
    static E: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *E.get_or_init(Instant::now)
}

fn micros_since_epoch() -> u64 {
    (epoch().elapsed().as_micros() as u64).max(1)
}

/// One live connection as the relays see it: the connection plus the queue of datagrams too large for `send_datagram`,
/// which the link's writer task puts on one uni stream (opened on first need, again after a failure).
pub struct Link {
    pub conn: Connection,
    big: mpsc::Sender<Bytes>,
    pub stats: Arc<LinkStats>,
}

impl Link {
    /// The link and its writer task (call inside the runtime). The writer ends when the link is dropped or the connection closes.
    pub fn new(conn: Connection) -> Link {
        let (tx, rx) = mpsc::channel::<Bytes>(BIG_QUEUE);
        let stats = Arc::new(LinkStats::default());
        tokio::spawn(write_big(conn.clone(), rx, stats.clone()));
        Link { conn, big: tx, stats }
    }

    /// Hands one encoded datagram to this connection without waiting: a QUIC datagram when it fits, else onto the link's
    /// large-datagram queue. False when it was dropped (a refused datagram, or the queue is full).
    pub fn send(&self, encoded: &[u8]) -> bool {
        if encoded.len() <= self.conn.max_datagram_size().unwrap_or(0) {
            let ok = self.conn.send_datagram(Bytes::copy_from_slice(encoded)).is_ok();
            (if ok { &self.stats.to_dgram } else { &self.stats.to_dgram_err }).fetch_add(1, Ordering::Relaxed);
            return ok;
        }
        match self.big.try_send(Bytes::copy_from_slice(encoded)) {
            Ok(()) => {
                self.stats.to_big_queued.fetch_add(1, Ordering::Relaxed);
                self.stats.big_backlog_max.fetch_max((BIG_QUEUE - self.big.capacity()) as u64, Ordering::Relaxed);
                true
            }
            Err(_) => {
                self.stats.to_big_dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }
}

/// The link's large-datagram writer. Only this task waits on the connection's stream flow control.
async fn write_big(conn: Connection, mut rx: mpsc::Receiver<Bytes>, stats: Arc<LinkStats>) {
    let mut stream: Option<quinn::SendStream> = None;
    while let Some(d) = rx.recv().await {
        let t0 = Instant::now();
        stats.big_write_since_us.store(micros_since_epoch(), Ordering::Relaxed);
        if stream.is_none() {
            let Ok(mut s) = conn.open_uni().await else { return };
            if s.write_all(&[Target::Datagrams as u8]).await.is_ok() {
                stream = Some(s);
            }
        }
        let ok = match stream.as_mut() {
            Some(s) => write_stream_datagram(s, &d).await.is_ok(),
            None => false,
        };
        if ok {
            stats.to_big_written.fetch_add(1, Ordering::Relaxed);
        } else {
            stats.to_big_failed.fetch_add(1, Ordering::Relaxed);
            stream = None;
        }
        stats.big_write_since_us.store(0, Ordering::Relaxed);
        stats.big_write_max_us.fetch_max(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// The sender of this connection.
#[derive(Clone, Copy)]
pub struct Me {
    pub aid: u64,
    pub vip: u32,
}

struct ServerSock {
    sock: Arc<UdpSocket>,
    last: Arc<Mutex<Instant>>,
    /// Dropping this stops the reply reader task.
    _stop: oneshot::Sender<()>,
}

impl ServerSock {
    fn idle(&self) -> Duration {
        self.last.lock().unwrap_or_else(|e| e.into_inner()).elapsed()
    }
}

struct Bucket {
    level: f64,
    cap: f64,
    rate: f64,
    at: Instant,
}

impl Bucket {
    fn refill(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.at).as_secs_f64();
        self.level = (self.level + dt * self.rate).min(self.cap);
        self.at = now;
    }
}

/// Token buckets for one sender's peer traffic.
pub struct Limiter {
    pkts: Bucket,
    bytes: Bucket,
}

impl Limiter {
    pub fn new(now: Instant) -> Limiter {
        Limiter {
            pkts: Bucket { level: PEER_PPS, cap: PEER_PPS, rate: PEER_PPS, at: now },
            bytes: Bucket { level: PEER_BPS, cap: PEER_BPS, rate: PEER_BPS, at: now },
        }
    }

    /// True (and the tokens are taken) when one datagram of `n` bytes is within the limit.
    pub fn allow(&mut self, n: usize, now: Instant) -> bool {
        self.pkts.refill(now);
        self.bytes.refill(now);
        if self.pkts.level >= 1.0 && self.bytes.level >= n as f64 {
            self.pkts.level -= 1.0;
            self.bytes.level -= n as f64;
            true
        } else {
            false
        }
    }
}

struct Relay {
    link: Arc<Link>,
    shared: Arc<Shared>,
    me: Me,
    tag: Arc<str>,
    counters: Arc<Counters>,
    socks: HashMap<u16, ServerSock>,
    limiter: Limiter,
    last: Option<Snapshot>,
}

/// Routes the connection's datagrams (QUIC datagrams and those that arrive on the uni stream, via `inbox`) until the
/// connection closes, and logs the connection's `relay stats` every STATS_EVERY.
pub async fn run(link: Arc<Link>, shared: Arc<Shared>, me: Me, tag: Arc<str>, counters: Arc<Counters>, mut inbox: mpsc::Receiver<Vec<u8>>) {
    let mut relay =
        Relay { link: link.clone(), shared, me, tag, counters, socks: HashMap::new(), limiter: Limiter::new(Instant::now()), last: None };
    let mut sweep = tokio::time::interval(Duration::from_secs(10));
    let mut stats = tokio::time::interval(stats_every());
    let mut inbox_open = true;
    loop {
        tokio::select! {
            d = link.conn.read_datagram() => match d {
                Ok(b) => relay.handle(&b).await,
                Err(_) => break,
            },
            m = inbox.recv(), if inbox_open => match m {
                Some(v) => relay.handle(&v).await,
                None => inbox_open = false,
            },
            _ = sweep.tick() => {
                relay.socks.retain(|_, s| s.idle() < SERVER_SOCKET_IDLE);
            }
            _ = stats.tick() => relay.log_stats(),
        }
    }
}

/// The counters a stats line compares with the previous line.
#[derive(Clone, Copy)]
struct Snapshot {
    at: Instant,
    dg_in: u64,
    big_in: u64,
    peer_out: u64,
    dg_out: u64,
    drop_bad: u64,
    drop_rate: u64,
    drop_no_peer: u64,
    drop_peer_full: u64,
    drop_server: u64,
    drop_reply: u64,
    to_dgram: u64,
    to_dgram_err: u64,
    to_big_written: u64,
    to_big_dropped: u64,
    to_big_failed: u64,
    lost_packets: u64,
    congestion_events: u64,
    tx_bytes: u64,
    rx_bytes: u64,
}

impl Relay {
    fn dropped(&self, why: &AtomicU64) {
        why.fetch_add(1, Ordering::Relaxed);
        self.counters.dg_dropped.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> Snapshot {
        let c = &self.counters;
        let l = &self.link.stats;
        let q = self.link.conn.stats();
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Snapshot {
            at: Instant::now(),
            dg_in: g(&c.dg_in),
            big_in: g(&c.big_in),
            peer_out: g(&c.peer_out),
            dg_out: g(&c.dg_out),
            drop_bad: g(&c.drop_bad),
            drop_rate: g(&c.drop_rate),
            drop_no_peer: g(&c.drop_no_peer),
            drop_peer_full: g(&c.drop_peer_full),
            drop_server: g(&c.drop_server),
            drop_reply: g(&c.drop_reply),
            to_dgram: g(&l.to_dgram),
            to_dgram_err: g(&l.to_dgram_err),
            to_big_written: g(&l.to_big_written),
            to_big_dropped: g(&l.to_big_dropped),
            to_big_failed: g(&l.to_big_failed),
            lost_packets: q.path.lost_packets,
            congestion_events: q.path.congestion_events,
            tx_bytes: q.udp_tx.bytes,
            rx_bytes: q.udp_rx.bytes,
        }
    }

    /// One `relay stats` line (or a `relay trouble` warning) with what moved since the previous line: from the console
    /// (datagrams in, large frames in, peer datagrams relayed, drops by reason), to the console (QUIC datagrams, large frames,
    /// their drops, the slowest large write, the deepest large queue) and the QUIC path (rtt, cwnd, mtu, losses, congestion).
    /// Nothing is logged for a window without traffic or drops.
    fn log_stats(&mut self) {
        let s = self.snapshot();
        let Some(p) = self.last.replace(s) else { return };
        let d = |a: u64, b: u64| a.saturating_sub(b);
        let since = self.link.stats.big_write_since_us.load(Ordering::Relaxed);
        let in_flight_us = if since == 0 { 0 } else { micros_since_epoch().saturating_sub(since) };
        let big_write_max_ms = self.link.stats.big_write_max_us.swap(0, Ordering::Relaxed).max(in_flight_us) / 1000;
        let big_backlog_max = self.link.stats.big_backlog_max.swap(0, Ordering::Relaxed);
        let drops_from = d(s.drop_bad, p.drop_bad)
            + d(s.drop_rate, p.drop_rate)
            + d(s.drop_no_peer, p.drop_no_peer)
            + d(s.drop_peer_full, p.drop_peer_full)
            + d(s.drop_server, p.drop_server)
            + d(s.drop_reply, p.drop_reply);
        let drops_to = d(s.to_dgram_err, p.to_dgram_err) + d(s.to_big_dropped, p.to_big_dropped) + d(s.to_big_failed, p.to_big_failed);
        let moved = d(s.dg_in, p.dg_in) + d(s.to_dgram, p.to_dgram) + d(s.to_big_written, p.to_big_written);
        if moved == 0 && drops_from == 0 && drops_to == 0 {
            return;
        }
        let path = self.link.conn.stats().path;
        let trouble = drops_to > 0
            || d(s.drop_peer_full, p.drop_peer_full) > 0
            || d(s.drop_rate, p.drop_rate) > 0
            || big_write_max_ms >= SLOW_WRITE.as_millis() as u64;
        macro_rules! line {
            ($lvl:ident, $msg:literal) => {
                tracing::$lvl!(
                    aid = self.me.aid,
                    tag = %self.tag,
                    window_ms = s.at.saturating_duration_since(p.at).as_millis() as u64,
                    dg_in = d(s.dg_in, p.dg_in),
                    big_in = d(s.big_in, p.big_in),
                    peer_out = d(s.peer_out, p.peer_out),
                    dg_out = d(s.dg_out, p.dg_out),
                    drop_bad = d(s.drop_bad, p.drop_bad),
                    drop_rate = d(s.drop_rate, p.drop_rate),
                    drop_no_peer = d(s.drop_no_peer, p.drop_no_peer),
                    drop_peer_full = d(s.drop_peer_full, p.drop_peer_full),
                    drop_server = d(s.drop_server, p.drop_server),
                    drop_reply = d(s.drop_reply, p.drop_reply),
                    to_dgram = d(s.to_dgram, p.to_dgram),
                    to_dgram_err = d(s.to_dgram_err, p.to_dgram_err),
                    to_big = d(s.to_big_written, p.to_big_written),
                    to_big_dropped = d(s.to_big_dropped, p.to_big_dropped),
                    to_big_failed = d(s.to_big_failed, p.to_big_failed),
                    big_write_max_ms,
                    big_backlog_max,
                    rtt_ms = path.rtt.as_millis() as u64,
                    min_rtt_ms = path.min_rtt.as_millis() as u64,
                    cwnd = path.cwnd,
                    mtu = path.current_mtu,
                    lost = d(s.lost_packets, p.lost_packets),
                    congestion = d(s.congestion_events, p.congestion_events),
                    tx_kb = d(s.tx_bytes, p.tx_bytes) / 1024,
                    rx_kb = d(s.rx_bytes, p.rx_bytes) / 1024,
                    $msg
                )
            };
        }
        if trouble {
            line!(warn, "relay trouble");
        } else {
            line!(info, "relay stats");
        }
    }

    async fn handle(&mut self, bytes: &[u8]) {
        self.counters.dg_in.fetch_add(1, Ordering::Relaxed);
        match Datagram::decode(bytes) {
            Some(Datagram::Server { host_port, data }) => self.server_out(host_port, data).await,
            Some(Datagram::Peer { vip, port_a, port_b, data }) => self.peer_out(vip, port_a, port_b, data),
            None => self.dropped(&self.counters.drop_bad),
        }
    }

    async fn server_out(&mut self, host_port: u16, data: &[u8]) {
        if !self.socks.contains_key(&host_port) {
            if self.socks.len() >= MAX_SERVER_SOCKETS {
                self.dropped(&self.counters.drop_server);
                return;
            }
            match open_server_sock(self.link.clone(), &self.shared, host_port, self.counters.clone()).await {
                Ok(s) => {
                    self.socks.insert(host_port, s);
                }
                Err(e) => {
                    tracing::warn!(host_port, error = %e, "server socket failed");
                    self.dropped(&self.counters.drop_server);
                    return;
                }
            }
        }
        let Some(s) = self.socks.get(&host_port) else { return };
        *s.last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        if s.sock.send(data).await.is_err() {
            self.dropped(&self.counters.drop_server);
        }
    }

    fn peer_out(&mut self, dst_vip: u32, dst_port: u16, src_port: u16, data: &[u8]) {
        if !self.limiter.allow(data.len(), Instant::now()) {
            self.dropped(&self.counters.drop_rate);
            return;
        }
        let Some(dst) = self.shared.registry.conn_for_vip(dst_vip) else {
            self.dropped(&self.counters.drop_no_peer);
            return;
        };
        // the receiver sees the sender's virtual IP and the ports swapped: port_a = sender's port, port_b = receiver's port
        let out = Datagram::Peer { vip: self.me.vip, port_a: src_port, port_b: dst_port, data }.encode();
        if dst.send(&out) {
            self.counters.peer_out.fetch_add(1, Ordering::Relaxed);
        } else {
            self.dropped(&self.counters.drop_peer_full);
        }
    }
}

async fn open_server_sock(link: Arc<Link>, shared: &Shared, host_port: u16, counters: Arc<Counters>) -> std::io::Result<ServerSock> {
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    sock.connect(SocketAddr::new(IpAddr::V4(shared.upstream), shared.funnel_port)).await?;
    let sock = Arc::new(sock);
    let last = Arc::new(Mutex::new(Instant::now()));
    let (stop_tx, mut stop_rx) = oneshot::channel::<()>();
    let reader_sock = sock.clone();
    let reader_last = last.clone();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 65536];
        loop {
            tokio::select! {
                _ = &mut stop_rx => break,
                r = reader_sock.recv(&mut buf) => match r {
                    Ok(n) => {
                        *reader_last.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                        let d = Datagram::Server { host_port, data: &buf[..n] }.encode();
                        if link.send(&d) {
                            counters.dg_out.fetch_add(1, Ordering::Relaxed);
                        } else {
                            counters.drop_reply.fetch_add(1, Ordering::Relaxed);
                            counters.dg_dropped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    // a connected UDP socket reports ICMP refusals as errors; keep reading
                    Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
                },
            }
        }
    });
    Ok(ServerSock { sock, last, _stop: stop_tx })
}
