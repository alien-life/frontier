//! The launcher's local edge (PLAN_LAUNCHER sections 3 and 4): one QUIC connection to the gateway, and on 127.0.0.1 the three
//! things Xenia's release mode talks to: the funnel's TCP port (SRE1 connections -> streams), its UDP port (SRU1 datagrams ->
//! server datagrams, or peer datagrams for the virtual 10.99/16 addresses) and the notice hub (TCP -> a stream). Nothing else
//! is reachable from Xenia, and the edge talks only to the pinned gateway.

use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frontier_proto::frames::{self, sru1, Control, Datagram, Target, Welcome};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

/// What the UI shows and the session needs.
#[derive(Default)]
pub struct Stats {
    pub streams: AtomicU64,
    pub bytes_up: AtomicU64,
    pub bytes_down: AtomicU64,
    pub dgrams_up: AtomicU64,
    pub dgrams_down: AtomicU64,
    pub peer_up: AtomicU64,
    pub peer_down: AtomicU64,
    pub dropped: AtomicU64,
    pub rtt_ms: AtomicU64,
    pub closed: AtomicBool,
    pub close_reason: Mutex<Option<String>>,
    pub notices: Mutex<Vec<String>>,
    /// Where an invite is written for Xenia (the session directory's invite.bin); set by the session before Xenia starts.
    pub invite_path: Mutex<Option<std::path::PathBuf>>,
    /// The Play screen's invite line ("Joining X's fireteam").
    pub invite_status: Mutex<Option<String>>,
    pub invites: AtomicU64,
    /// STALL-1 (research/playtest/pt_20261026/NOTES_STALL.md): datagrams too large for a QUIC datagram, queued to the oversize
    /// writer / dropped because its queue was full / lost to a failed stream write; QUIC datagrams the connection refused
    pub oversize_up: AtomicU64,
    pub oversize_dropped: AtomicU64,
    pub oversize_failed: AtomicU64,
    pub dgram_err: AtomicU64,
    /// the slowest oversize write since the last edge.tsv row (reset by it), and when the write in progress started (0 = none)
    pub oversize_write_max_us: AtomicU64,
    pub oversize_since_us: AtomicU64,
    /// Where the edge appends its counters every EDGE_ROW (the session's log directory's edge.tsv); set by the session.
    pub edge_log: Mutex<Option<std::path::PathBuf>>,
}

impl Stats {
    fn close(&self, why: String) {
        let mut r = self.close_reason.lock().unwrap();
        if r.is_none() {
            *r = Some(why);
        }
        self.closed.store(true, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Ports {
    pub funnel_tcp: u16,
    pub funnel_udp: u16,
    pub notice: u16,
    /// XDR_UDP_PORT_BASE: a guest UDP port X is bound on 127.0.0.1:(base + X).
    pub udp_base: u16,
}

pub struct Edge {
    rt: tokio::runtime::Runtime,
    conn: quinn::Connection,
    endpoint: quinn::Endpoint,
    pub welcome: Welcome,
    pub ports: Ports,
    pub stats: Arc<Stats>,
}

#[derive(Debug)]
pub struct EdgeError {
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for EdgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

fn err(code: &str, message: impl Into<String>) -> EdgeError {
    EdgeError { code: code.into(), message: message.into() }
}

/// A guest port is mapped to host port base + X for X in 1..=MAX_MAPPED; any other host port is an ephemeral socket.
const MAX_MAPPED: u16 = 10_000;
/// Oversize datagrams queued toward the gateway before new ones are dropped (STALL-1: Xenia's UDP loop never waits on the stream).
const OVERSIZE_QUEUE: usize = 64;
/// How often edge.tsv gets a row.
#[cfg(not(test))]
const EDGE_ROW: Duration = Duration::from_secs(5);
#[cfg(test)]
const EDGE_ROW: Duration = Duration::from_millis(300);

/// The process's time origin for the in-progress oversize write stamp.
fn micros() -> u64 {
    static E: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    (E.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64).max(1)
}

fn pick_udp_base() -> Option<u16> {
    // base + 1000 / 1001 (the game's peer sockets) and base + 3074 (QoS) must be free on 127.0.0.1
    (24_000u16..=50_000).step_by(1000).find(|b| {
        [1000u16, 1001, 3074].iter().all(|p| std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, b + p)).is_ok())
    })
}

impl Edge {
    /// Connects, signs in with `ticket` and opens the local ports. Blocking (call it off the UI thread).
    pub fn connect(gateway: &str, pin_hex: &str, ticket: &str) -> Result<Edge, EdgeError> {
        let pin = frontier_proto::pin::PinnedCert::from_hex(pin_hex)
            .ok_or_else(|| err("build", "This launcher was built without the server's key. Download it again from the website."))?;
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().thread_name("edge").build()
            .map_err(|e| err("internal", format!("cannot start the network thread: {e}")))?;
        let stats = Arc::new(Stats::default());
        let (endpoint, conn, welcome, ports) = rt.block_on(Self::open(gateway, pin, ticket, stats.clone()))?;
        Ok(Edge { rt, conn, endpoint, welcome, ports, stats })
    }

    async fn open(gateway: &str, pin: Arc<frontier_proto::pin::PinnedCert>, ticket: &str, stats: Arc<Stats>)
        -> Result<(quinn::Endpoint, quinn::Connection, Welcome, Ports), EdgeError> {
        let addr: SocketAddr = tokio::net::lookup_host(gateway).await.ok().and_then(|mut a| a.find(|x| x.is_ipv4()))
            .ok_or_else(|| err("network", format!("Cannot find the server ({gateway}). Check your internet connection.")))?;
        let tls = quinn::crypto::rustls::QuicClientConfig::try_from(frontier_proto::pin::client_config(pin))
            .map_err(|e| err("internal", format!("TLS setup: {e}")))?;
        let mut client = quinn::ClientConfig::new(Arc::new(tls));
        let mut transport = quinn::TransportConfig::default();
        transport.keep_alive_interval(Some(Duration::from_secs(5)));
        transport.max_idle_timeout(Some(Duration::from_secs(30).try_into().unwrap()));
        transport.datagram_receive_buffer_size(Some(1 << 20));
        transport.datagram_send_buffer_size(1 << 20);
        client.transport_config(Arc::new(transport));
        let mut endpoint = quinn::Endpoint::client((Ipv4Addr::UNSPECIFIED, 0).into())
            .map_err(|e| err("network", format!("cannot open a UDP socket: {e}")))?;
        endpoint.set_default_client_config(client);
        let connecting = endpoint.connect(addr, "frontier-gateway").map_err(|e| err("network", format!("connect: {e}")))?;
        let conn = match tokio::time::timeout(Duration::from_secs(12), connecting).await {
            Err(_) => return Err(err("network", format!("The server at {gateway} does not answer. It may be down, or UDP port {} is blocked on your network.", addr.port()))),
            Ok(Err(e)) => {
                let s = e.to_string();
                return Err(if s.contains("pinned") || s.contains("certificate") {
                    err("pin", "The server's identity does not match this launcher. Download the current launcher from the website.")
                } else {
                    err("network", format!("Could not connect to the server: {s}"))
                });
            }
            Ok(Ok(c)) => c,
        };
        let (mut send, mut recv) = conn.open_bi().await.map_err(|e| err("network", format!("control stream: {e}")))?;
        frames::write_control(&mut send, &Control::Hello {
            proto: frontier_proto::PROTO,
            launcher_version: crate::config::VERSION.into(),
            ticket: ticket.into(),
        }).await.map_err(|e| err("network", format!("sign-in: {e}")))?;
        let welcome = match tokio::time::timeout(Duration::from_secs(15), frames::read_control(&mut recv)).await {
            Ok(Ok(Some(Control::Welcome(w)))) => *w,
            Ok(Ok(Some(Control::Error { code, message }))) => return Err(err(&code, message)),
            Ok(Ok(other)) => return Err(err("protocol", format!("unexpected reply from the server: {other:?}"))),
            Ok(Err(e)) => return Err(err("network", format!("sign-in: {e}"))),
            Err(_) => return Err(err("network", "The server did not answer the sign-in.")),
        };
        welcome.manifest.validate().map_err(|e| err("manifest", format!("The server's session data is damaged: {e}")))?;
        let udp_base = pick_udp_base().ok_or_else(|| err("ports", "No free local ports for the game (24000-51000)."))?;
        let lh = (Ipv4Addr::LOCALHOST, 0);
        let funnel = TcpListener::bind(lh).await.map_err(|e| err("ports", e.to_string()))?;
        let notice = TcpListener::bind(lh).await.map_err(|e| err("ports", e.to_string()))?;
        let udp = Arc::new(UdpSocket::bind(lh).await.map_err(|e| err("ports", e.to_string()))?);
        let ports = Ports {
            funnel_tcp: funnel.local_addr().unwrap().port(),
            funnel_udp: udp.local_addr().unwrap().port(),
            notice: notice.local_addr().unwrap().port(),
            udp_base,
        };
        let (oversize_tx, oversize_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(OVERSIZE_QUEUE);
        tokio::spawn(write_oversize(conn.clone(), oversize_rx, stats.clone()));
        tokio::spawn(edge_rows(conn.clone(), stats.clone()));
        let shared = Arc::new(Shared {
            conn: conn.clone(),
            stats: stats.clone(),
            udp: udp.clone(),
            base: udp_base,
            ephemeral: Mutex::new(HashSet::new()),
            oversize: oversize_tx,
        });
        tokio::spawn(control_loop(send, recv, conn.clone(), stats.clone()));
        tokio::spawn(accept_loop(funnel, Target::Funnel, shared.clone()));
        tokio::spawn(accept_loop(notice, Target::Notice, shared.clone()));
        tokio::spawn(udp_up(shared.clone()));
        tokio::spawn(datagrams_down(shared.clone()));
        tokio::spawn(uni_down(shared.clone()));
        let s2 = stats.clone();
        let c2 = conn.clone();
        tokio::spawn(async move {
            let why = c2.closed().await;
            s2.close(match why {
                quinn::ConnectionError::ApplicationClosed(a) => String::from_utf8_lossy(&a.reason).into_owned(),
                quinn::ConnectionError::TimedOut => "The connection to the server timed out.".into(),
                e => format!("The connection to the server ended ({e})."),
            });
        });
        Ok((endpoint, conn, welcome, ports))
    }

    pub fn rtt_ms(&self) -> u64 {
        self.conn.rtt().as_millis() as u64
    }

    pub fn close(self, why: &str) {
        self.conn.close(0u32.into(), why.as_bytes());
        let ep = self.endpoint.clone();
        self.rt.block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(2), ep.wait_idle()).await;
        });
        self.rt.shutdown_timeout(Duration::from_secs(1));
    }
}

struct Shared {
    conn: quinn::Connection,
    stats: Arc<Stats>,
    udp: Arc<UdpSocket>,
    base: u16,
    /// Host ports of Xenia sockets outside the mapped range that sent peer traffic (QoS probes, port-0 sockets).
    ephemeral: Mutex<HashSet<u16>>,
    /// The queue of datagrams too large for a QUIC datagram; `write_oversize` puts them on one uni stream.
    oversize: tokio::sync::mpsc::Sender<Vec<u8>>,
}

impl Shared {
    /// Hands one datagram to the gateway without waiting: a QUIC datagram when it fits, else onto the oversize queue (a full queue
    /// drops it, as UDP would). Never awaits, so a slow stream cannot hold up Xenia's other traffic (STALL-1).
    fn send(&self, d: Datagram<'_>) {
        let enc = d.encode();
        let max = self.conn.max_datagram_size().unwrap_or(0);
        if enc.len() <= max {
            if self.conn.send_datagram(enc.into()).is_err() {
                self.stats.dgram_err.fetch_add(1, Ordering::Relaxed);
                self.stats.dropped.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        if self.oversize.try_send(enc).is_ok() {
            self.stats.oversize_up.fetch_add(1, Ordering::Relaxed);
        } else {
            self.stats.oversize_dropped.fetch_add(1, Ordering::Relaxed);
            self.stats.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// An incoming datagram (QUIC datagram or oversize stream) to Xenia.
    async fn deliver(&self, b: &[u8]) {
        match Datagram::decode(b) {
            Some(Datagram::Server { host_port, data }) => {
                self.stats.dgrams_down.fetch_add(1, Ordering::Relaxed);
                let _ = self.udp.send_to(data, (Ipv4Addr::LOCALHOST, host_port)).await;
            }
            Some(Datagram::Peer { vip, port_a: src_port, port_b: dst_port, data }) => {
                self.stats.peer_down.fetch_add(1, Ordering::Relaxed);
                let host = if self.ephemeral.lock().unwrap().contains(&dst_port) {
                    dst_port
                } else if (1..=MAX_MAPPED).contains(&dst_port) {
                    self.base + dst_port
                } else {
                    self.stats.dropped.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                let framed = sru1::encap(vip, src_port, 0, data);
                let _ = self.udp.send_to(&framed, (Ipv4Addr::LOCALHOST, host)).await;
            }
            None => {
                self.stats.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

async fn control_loop(mut send: quinn::SendStream, mut recv: quinn::RecvStream, conn: quinn::Connection, stats: Arc<Stats>) {
    loop {
        match frames::read_control(&mut recv).await {
            Ok(Some(Control::Ping { n })) => {
                let _ = frames::write_control(&mut send, &Control::Pong { n }).await;
            }
            Ok(Some(Control::Notice { text })) => stats.notices.lock().unwrap().push(text),
            Ok(Some(Control::Invite { xinvite_hex, host })) => {
                // PLAN_LAUNCHER M2: the invite goes to Xenia's invite file; the gateway hears whether it was taken
                let path = stats.invite_path.lock().unwrap().clone();
                let (ok, detail) = match path {
                    None => (false, "no session is running to take the invite".to_string()),
                    Some(p) => match crate::invite::take(&xinvite_hex, &p) {
                        Ok(()) => (true, "written".to_string()),
                        Err(e) => (false, e),
                    },
                };
                stats.invites.fetch_add(1, Ordering::Relaxed);
                *stats.invite_status.lock().unwrap() = Some(if ok {
                    crate::invite::status_line(host.as_deref())
                } else {
                    format!("An invite could not be taken: {detail}")
                });
                let _ = frames::write_control(&mut send, &Control::InviteAck { ok, detail }).await;
            }
            Ok(Some(Control::Bye { reason })) => {
                stats.close(reason);
                conn.close(0u32.into(), b"bye");
                return;
            }
            Ok(Some(Control::Error { message, .. })) => {
                stats.close(message);
                return;
            }
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return,
        }
    }
}

async fn accept_loop(l: TcpListener, target: Target, sh: Arc<Shared>) {
    loop {
        let Ok((tcp, from)) = l.accept().await else { continue };
        if !from.ip().is_loopback() {
            continue;
        }
        let sh = sh.clone();
        tokio::spawn(async move {
            sh.stats.streams.fetch_add(1, Ordering::Relaxed);
            let _ = pipe(tcp, target, &sh).await;
        });
    }
}

async fn pipe(mut tcp: TcpStream, target: Target, sh: &Shared) -> std::io::Result<()> {
    let _ = tcp.set_nodelay(true);
    let t0 = std::time::Instant::now();
    let (mut send, recv) = sh.conn.open_bi().await.map_err(std::io::Error::other)?;
    send.write_all(&[target as u8]).await?;
    let mut q = tokio::io::join(recv, send);
    let r = tokio::io::copy_bidirectional(&mut tcp, &mut q).await;
    // Xenia's notice client reconnects at once when a connection ends; while the hub is not up yet (the server starts it with the
    // account's first BAP link) that is thousands of refused streams a second. A stream that ended at once with nothing from the
    // server keeps the local socket open for a second first.
    let quick_empty = matches!(r, Ok((_, 0)) | Err(_)) && t0.elapsed() < Duration::from_secs(1);
    if target == Target::Notice && quick_empty {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let (up, down) = r?;
    sh.stats.bytes_up.fetch_add(up, Ordering::Relaxed);
    sh.stats.bytes_down.fetch_add(down, Ordering::Relaxed);
    Ok(())
}

/// Xenia -> gateway: every SRU1 datagram from a Xenia host socket.
async fn udp_up(sh: Arc<Shared>) {
    let mut buf = vec![0u8; 65536];
    loop {
        let Ok((n, from)) = sh.udp.recv_from(&mut buf).await else { continue };
        if !from.ip().is_loopback() {
            continue;
        }
        let d = &buf[..n];
        let host_port = from.port();
        match sru1::decap(d) {
            Some(h) if frontier_proto::is_virtual(h.ip) => {
                // a peer: the source guest port is base + X -> X, else this is an ephemeral socket (replies come back to it)
                let src = if host_port > sh.base && host_port - sh.base <= MAX_MAPPED {
                    host_port - sh.base
                } else {
                    sh.ephemeral.lock().unwrap().insert(host_port);
                    host_port
                };
                sh.stats.peer_up.fetch_add(1, Ordering::Relaxed);
                sh.send(Datagram::Peer { vip: h.ip, port_a: h.port, port_b: src, data: h.payload });
            }
            Some(_) => {
                sh.stats.dgrams_up.fetch_add(1, Ordering::Relaxed);
                sh.send(Datagram::Server { host_port, data: d });
            }
            None => {
                sh.stats.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// The oversize writer: the only task that waits on the uni stream's flow control. Ends when the connection is gone.
async fn write_oversize(conn: quinn::Connection, mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>, stats: Arc<Stats>) {
    let mut stream: Option<quinn::SendStream> = None;
    while let Some(enc) = rx.recv().await {
        let t0 = std::time::Instant::now();
        stats.oversize_since_us.store(micros(), Ordering::Relaxed);
        if stream.is_none() {
            let Ok(mut s) = conn.open_uni().await else { return };
            if s.write_all(&[Target::Datagrams as u8]).await.is_ok() {
                stream = Some(s);
            }
        }
        let ok = match stream.as_mut() {
            Some(s) => frames::write_stream_datagram(s, &enc).await.is_ok(),
            None => false,
        };
        if !ok {
            stats.oversize_failed.fetch_add(1, Ordering::Relaxed);
            stats.dropped.fetch_add(1, Ordering::Relaxed);
            stream = None;
        }
        stats.oversize_since_us.store(0, Ordering::Relaxed);
        stats.oversize_write_max_us.fetch_max(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

const EDGE_TSV_HEADER: &str = "unix_s\tpeer_up\tpeer_down\tdgrams_up\tdgrams_down\tdropped\toversize_up\toversize_dropped\toversize_failed\t\
    oversize_write_max_ms\tdgram_err\trtt_ms\tcwnd\tmtu\tlost\tcongestion\ttx_kb\trx_kb";

/// edge.tsv (STALL-1): every EDGE_ROW, what moved through the edge since the last row (counts), the slowest oversize write (one
/// still stuck counts with its age), and the QUIC path (rtt, cwnd, mtu now; losses, congestion events, bytes since the last row).
/// Unix seconds, so a row lines up with the server's and the gateway's logs. Written only once the session names the file.
async fn edge_rows(conn: quinn::Connection, stats: Arc<Stats>) {
    use std::io::Write;
    let mut file: Option<(std::path::PathBuf, std::fs::File)> = None;
    let mut last = [0u64; 13];
    let mut tick = tokio::time::interval(EDGE_ROW);
    while conn.close_reason().is_none() {
        tick.tick().await;
        let Some(path) = stats.edge_log.lock().unwrap().clone() else { continue };
        if file.as_ref().map(|(p, _)| p != &path).unwrap_or(true) {
            let fresh = !path.exists();
            let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { continue };
            if fresh {
                let _ = f.write_all(format!("{EDGE_TSV_HEADER}\n").as_bytes());
            }
            file = Some((path, f));
        }
        let g = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let q = conn.stats();
        // the counters a row reports as "since the last row", in the header's order (bytes last)
        let now = [
            g(&stats.peer_up),
            g(&stats.peer_down),
            g(&stats.dgrams_up),
            g(&stats.dgrams_down),
            g(&stats.dropped),
            g(&stats.oversize_up),
            g(&stats.oversize_dropped),
            g(&stats.oversize_failed),
            g(&stats.dgram_err),
            q.path.lost_packets,
            q.path.congestion_events,
            q.udp_tx.bytes,
            q.udp_rx.bytes,
        ];
        let d: Vec<u64> = now.iter().zip(last.iter()).map(|(a, b)| a.saturating_sub(*b)).collect();
        last = now;
        let since = stats.oversize_since_us.load(Ordering::Relaxed);
        let stuck = if since == 0 { 0 } else { micros().saturating_sub(since) };
        let write_max_ms = stats.oversize_write_max_us.swap(0, Ordering::Relaxed).max(stuck) / 1000;
        let rtt_ms = q.path.rtt.as_millis() as u64;
        stats.rtt_ms.store(rtt_ms, Ordering::Relaxed);
        let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        if let Some((_, f)) = file.as_mut() {
            // one write per row: a reader (a crash report's tail) never sees half a row
            let row = format!(
                "{unix}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{write_max_ms}\t{}\t{rtt_ms}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7], d[8],
                q.path.cwnd, q.path.current_mtu, d[9], d[10], d[11] / 1024, d[12] / 1024
            );
            let _ = f.write_all(row.as_bytes());
        }
    }
}

async fn datagrams_down(sh: Arc<Shared>) {
    while let Ok(b) = sh.conn.read_datagram().await {
        sh.deliver(&b).await;
    }
}

async fn uni_down(sh: Arc<Shared>) {
    while let Ok(mut r) = sh.conn.accept_uni().await {
        let sh = sh.clone();
        tokio::spawn(async move {
            let mut t = [0u8; 1];
            if r.read_exact(&mut t).await.is_err() || Target::from_byte(t[0]) != Some(Target::Datagrams) {
                return;
            }
            while let Ok(Some(b)) = frames::read_stream_datagram(&mut r).await {
                sh.deliver(&b).await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_gateway::{identity, ServeConfig};
    use frontier_proto::ticket::{self, Claims};

    /// The gateway in-process on its own runtime, with a game server stand-in (TCP listeners) so it lets players in.
    struct Gw {
        rt: tokio::runtime::Runtime,
        running: Option<frontier_gateway::Running>,
        key: ed25519_dalek::SigningKey,
        base: std::path::PathBuf,
        _up: (std::net::TcpListener, std::net::TcpListener),
    }

    impl Gw {
        fn new(tag: &str) -> Gw {
            let base = std::env::temp_dir().join(format!("frontier_edge_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let (state, mdir) = (base.join("state"), base.join("manifest"));
            std::fs::create_dir_all(mdir.join("files")).unwrap();
            let m = frontier_proto::manifest::Manifest { schema: frontier_proto::manifest::SCHEMA.into(), ..Default::default() };
            std::fs::write(mdir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
            let key = identity::load_or_create_dev_key(&state).unwrap();
            let funnel = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let notice = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
            let cfg = ServeConfig {
                listen: "127.0.0.1:0".parse().unwrap(),
                state_dir: state,
                manifest_dir: mdir,
                site_key: key.verifying_key().to_bytes(),
                upstream: Ipv4Addr::LOCALHOST,
                funnel_port: funnel.local_addr().unwrap().port(),
                notice_port: notice.local_addr().unwrap().port(),
                broker: None,
                crash: None,
            };
            let running = rt.block_on(frontier_gateway::start(cfg)).unwrap();
            Gw { rt, running: Some(running), key, base, _up: (funnel, notice) }
        }
        fn edge(&self, aid: u64) -> Edge {
            let now = crate::crash::now_unix();
            let n = aid + 1;
            let c = Claims { v: 1, aid, xuid: format!("0009F1{aid:010X}"), tag: format!("T{aid}"), vip: format!("10.99.0.{}", n % 254 + 1),
                             iat: now, exp: now + 600, jti: format!("j{aid}") };
            let r = self.running.as_ref().unwrap();
            Edge::connect(&r.addr().to_string(), r.fingerprint(), &ticket::sign(&c, &self.key)).expect("edge connects")
        }
    }

    impl Drop for Gw {
        fn drop(&mut self) {
            if let Some(r) = self.running.take() {
                self.rt.block_on(r.shutdown());
            }
            let _ = std::fs::remove_dir_all(&self.base);
        }
    }

    /// STALL-1: Xenia's datagrams through the edge's non-blocking send, a large one on the oversize writer and a small QUIC
    /// datagram, reach the other console's game socket through the gateway; edge.tsv counts them.
    #[test]
    fn peer_datagrams_large_and_small_arrive_and_edge_tsv_counts_them() {
        const VIP_B: u32 = 0x0A63_0004; // 10.99.0.4 = aid 2
        let gw = Gw::new("peers");
        // B's game socket for guest port 1000 is bound before A connects, so A's edge picks another port base (one machine here)
        let b = gw.edge(2);
        let b_game = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, b.ports.udp_base + 1000)).unwrap();
        b_game.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let a = gw.edge(1);
        assert_ne!(a.ports.udp_base, b.ports.udp_base);
        let tsv = gw.base.join("edge_a.tsv");
        *a.stats.edge_log.lock().unwrap() = Some(tsv.clone());
        // A's game socket sending from guest port 1000
        let a_game = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, a.ports.udp_base + 1000)).unwrap();
        let big: Vec<u8> = (0..3000u32).map(|i| (i * 11 % 256) as u8).collect();
        let to_edge = (Ipv4Addr::LOCALHOST, a.ports.funnel_udp);
        a_game.send_to(&sru1::encap(VIP_B, 1000, 0, &big), to_edge).unwrap();
        a_game.send_to(&sru1::encap(VIP_B, 1000, 0, b"small"), to_edge).unwrap();
        let mut got = Vec::new();
        let mut buf = vec![0u8; 65536];
        while got.len() < 2 {
            let (n, _) = b_game.recv_from(&mut buf).expect("B's game socket receives both datagrams");
            let h = sru1::decap(&buf[..n]).expect("SRU1 frame");
            assert_eq!(h.ip, 0x0A63_0003, "the sender's virtual IP");
            got.push(h.payload.to_vec());
        }
        got.sort_by_key(|p| p.len());
        assert_eq!(got[0], b"small");
        assert_eq!(got[1], big);
        assert_eq!(a.stats.oversize_up.load(Ordering::Relaxed), 1);
        assert_eq!(a.stats.peer_up.load(Ordering::Relaxed), 2);
        assert_eq!(a.stats.dropped.load(Ordering::Relaxed), 0);
        std::thread::sleep(EDGE_ROW * 3);
        let text = std::fs::read_to_string(&tsv).expect("edge.tsv written");
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some(EDGE_TSV_HEADER));
        let rows: Vec<Vec<u64>> = lines.map(|l| l.split('\t').map(|v| v.parse().unwrap()).collect()).collect();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|r| r.len() == EDGE_TSV_HEADER.split('\t').count()));
        assert_eq!(rows.iter().map(|r| r[1]).sum::<u64>(), 2, "peer_up over the rows");
        assert_eq!(rows.iter().map(|r| r[6]).sum::<u64>(), 1, "oversize_up over the rows");
        a.close("test");
        b.close("test");
    }
}
