//! End-to-end tests: the gateway in-process on 127.0.0.1, a fake game server (TCP echo for the funnel and notice ports, UDP echo
//! on the funnel port number), and quinn clients that pin the gateway certificate.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use ed25519_dalek::SigningKey;
use frontier_gateway::broker::{self, BrokerCfg};
use frontier_gateway::{identity, start, Running, ServeConfig};
use std::sync::Mutex;
use frontier_proto::frames::{self, read_control, write_control, Control, Datagram, Welcome};
use frontier_proto::manifest::{hex_sha256, Fov, FovChoice, Manifest, PatchFile, SCHEMA};
use frontier_proto::pin::{self, PinnedCert};
use frontier_proto::ticket::{self, Claims};
use frontier_proto::PROTO;
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ClientConfig, Connection, Endpoint, RecvStream, SendStream, TransportConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::timeout;

const STEP: Duration = Duration::from_secs(10);
const VIP1: u32 = 0x0A63_0003; // 10.99.0.3 = aid 1
const VIP2: u32 = 0x0A63_0004; // 10.99.0.4 = aid 2

fn temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let p = std::env::temp_dir().join(format!("fg-e2e-{}-{tag}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// TCP echo (read to end, write back, close) on `port`.
fn spawn_tcp_echo(l: TcpListener) {
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { break };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let _ = s.read_to_end(&mut buf).await;
                let _ = s.write_all(&buf).await;
                let _ = s.shutdown().await;
            });
        }
    });
}

/// The fake game server: a TCP echo for the funnel and the notice port, and a UDP echo on the funnel port number.
/// Returns (funnel port, notice port).
async fn spawn_upstream() -> (u16, u16) {
    loop {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = tcp.local_addr().unwrap().port();
        let Ok(udp) = UdpSocket::bind(("127.0.0.1", port)).await else { continue };
        spawn_tcp_echo(tcp);
        tokio::spawn(async move {
            let mut buf = vec![0u8; 65536];
            loop {
                let Ok((n, from)) = udp.recv_from(&mut buf).await else { break };
                let _ = udp.send_to(&buf[..n], from).await;
            }
        });
        let notice = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let nport = notice.local_addr().unwrap().port();
        spawn_tcp_echo(notice);
        return (port, nport);
    }
}

fn claims_for(aid: u64, tag: &str, iat: i64, exp: i64) -> Claims {
    let n = aid + 1;
    Claims {
        v: 1,
        aid,
        xuid: format!("0009F1{aid:010X}"),
        tag: tag.into(),
        vip: format!("10.99.{}.{}", (n / 254) % 256, n % 254 + 1),
        iat,
        exp,
        jti: format!("t{aid}"),
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64
}

const HINTS: &[u8] = b"XEPSVKRT-test-hints";

struct Fixture {
    key: SigningKey,
    gw: Running,
    up_funnel: u16,
    _base: PathBuf,
}

impl Fixture {
    async fn new(tag: &str, upstream_up: bool) -> Fixture {
        Fixture::new_inner(tag, upstream_up, None).await
    }

    async fn new_inner(tag: &str, upstream_up: bool, broker: Option<BrokerCfg>) -> Fixture {
        let base = temp_dir(tag);
        let state = base.join("state");
        let mdir = base.join("manifest");
        std::fs::create_dir_all(mdir.join("files")).unwrap();
        let patch = b"{\"patch\":\"test\"}\n";
        let fov = b"[105]\n";
        std::fs::write(mdir.join("files/patch.json"), patch).unwrap();
        std::fs::write(mdir.join("files/fov_105.json"), fov).unwrap();
        std::fs::write(mdir.join("files/pipeline_hints.xpso"), HINTS).unwrap();
        let m = Manifest {
            schema: SCHEMA.into(),
            server_name: "test".into(),
            patch_files: vec![PatchFile { name: "patch.json".into(), sha256: hex_sha256(patch), role: String::new() }],
            aux_files: vec![PatchFile { name: "pipeline_hints.xpso".into(), sha256: hex_sha256(HINTS), role: "pipeline_hints".into() }],
            pipeline_hints: Some("pipeline_hints.xpso".into()),
            shader_hook: Some("test-spec".into()),
            fov: Fov { default: 105, choices: vec![FovChoice { deg: 72, file: None }, FovChoice { deg: 105, file: Some("fov_105.json".into()) }] },
            ..Default::default()
        };
        std::fs::write(mdir.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();

        let key = identity::load_or_create_dev_key(&state).unwrap();
        let (up_funnel, up_notice) = if upstream_up {
            spawn_upstream().await
        } else {
            // a port with nothing listening
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let p = l.local_addr().unwrap().port();
            drop(l);
            (p, 1)
        };
        let gw = start(ServeConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            state_dir: state,
            manifest_dir: mdir,
            site_key: key.verifying_key().to_bytes(),
            upstream: std::net::Ipv4Addr::LOCALHOST,
            funnel_port: up_funnel,
            notice_port: up_notice,
            broker,
            crash: None,
        })
        .await
        .unwrap();
        Fixture { key, gw, up_funnel, _base: base }
    }

    fn addr(&self) -> SocketAddr {
        self.gw.addr()
    }

    fn fingerprint(&self) -> String {
        self.gw.fingerprint().to_string()
    }

    fn ticket(&self, aid: u64, tag: &str) -> String {
        ticket::sign(&claims_for(aid, tag, now(), now() + 600), &self.key)
    }

    fn ticket_with(&self, c: &Claims) -> String {
        ticket::sign(c, &self.key)
    }
}

fn client_config(fp: &str) -> ClientConfig {
    let pin = PinnedCert::from_hex(fp).expect("64 hex digits");
    let tls = pin::client_config(pin);
    let mut cc = ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls).unwrap()));
    let mut tc = TransportConfig::default();
    tc.datagram_receive_buffer_size(Some(1 << 20));
    tc.datagram_send_buffer_size(1 << 20);
    cc.transport_config(Arc::new(tc));
    cc
}

/// A launcher-side connection. Datagrams and frames from uni streams (Target::Datagrams) both land in `rx`, encoded.
struct Client {
    _endpoint: Endpoint,
    conn: Connection,
    rx: mpsc::UnboundedReceiver<Vec<u8>>,
    ctl: Option<(SendStream, RecvStream)>,
    big: Option<SendStream>,
}

impl Client {
    /// QUIC handshake pinned to `fp`, then the background readers. Fails when the pin does not match.
    async fn dial(addr: SocketAddr, fp: &str) -> anyhow::Result<Client> {
        let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap())?;
        endpoint.set_default_client_config(client_config(fp));
        let conn = timeout(STEP, endpoint.connect(addr, "frontier-gateway")?).await??;
        let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let c1 = conn.clone();
        let tx1 = tx.clone();
        tokio::spawn(async move {
            while let Ok(b) = c1.read_datagram().await {
                let _ = tx1.send(b.to_vec());
            }
        });
        let c2 = conn.clone();
        tokio::spawn(async move {
            while let Ok(mut r) = c2.accept_uni().await {
                let tx = tx.clone();
                tokio::spawn(async move {
                    let mut t = [0u8; 1];
                    if r.read_exact(&mut t).await.is_err() || t[0] != frames::Target::Datagrams as u8 {
                        return;
                    }
                    while let Ok(Some(v)) = frames::read_stream_datagram(&mut r).await {
                        let _ = tx.send(v);
                    }
                });
            }
        });
        Ok(Client { _endpoint: endpoint, conn, rx, ctl: None, big: None })
    }

    /// Opens the control stream, sends the hello and returns the first frame the gateway answers with.
    async fn hello(&mut self, ticket: &str) -> Control {
        let (mut s, r) = self.conn.open_bi().await.unwrap();
        write_control(&mut s, &Control::Hello { proto: PROTO, launcher_version: "test".into(), ticket: ticket.into() })
            .await
            .unwrap();
        self.ctl = Some((s, r));
        self.next_control().await
    }

    async fn next_control(&mut self) -> Control {
        let (_, r) = self.ctl.as_mut().expect("control stream");
        timeout(STEP, read_control(r)).await.expect("control frame in time").unwrap().expect("control frame")
    }

    async fn welcome(&mut self, ticket: &str) -> Box<Welcome> {
        match self.hello(ticket).await {
            Control::Welcome(w) => w,
            other => panic!("expected welcome, got {other:?}"),
        }
    }

    /// Sends a datagram: QUIC datagram when it fits, else on this client's uni stream (Target::Datagrams).
    async fn send(&mut self, d: &Datagram<'_>) {
        let enc = d.encode();
        if enc.len() <= self.conn.max_datagram_size().unwrap_or(0) {
            self.conn.send_datagram(Bytes::from(enc)).unwrap();
            return;
        }
        if self.big.is_none() {
            let mut s = self.conn.open_uni().await.unwrap();
            s.write_all(&[frames::Target::Datagrams as u8]).await.unwrap();
            self.big = Some(s);
        }
        frames::write_stream_datagram(self.big.as_mut().unwrap(), &enc).await.unwrap();
    }

    /// The next datagram (or stream frame) from the gateway, decoded by the caller; None after a short wait.
    async fn next_dg(&mut self) -> Option<Vec<u8>> {
        timeout(Duration::from_secs(5), self.rx.recv()).await.ok().flatten()
    }
}

#[tokio::test]
async fn good_ticket_welcome_streams_and_server_datagrams() {
    let fx = Fixture::new("good", true).await;
    let mut c = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    let w = c.welcome(&fx.ticket(1, "Guardian")).await;

    // (1) welcome: identity from the ticket, manifest inlined and valid
    assert_eq!(w.xuid, "0009F10000000001");
    assert_eq!(w.gamertag, "Guardian");
    assert_eq!(w.vip, "10.99.0.3");
    assert_eq!(w.peer_cidr, "10.99.0.0/16");
    w.manifest.validate().expect("manifest validates");
    assert_eq!(w.manifest.file("patch.json").unwrap(), b"{\"patch\":\"test\"}\n");
    assert_eq!(w.manifest.fov_file(105), Some("fov_105.json"));
    assert_eq!(w.manifest.file("fov_105.json").unwrap(), b"[105]\n");
    // aux file inlined and hash-checked, not a patch file
    assert_eq!(w.manifest.pipeline_hints.as_deref(), Some("pipeline_hints.xpso"));
    assert_eq!(w.manifest.shader_hook.as_deref(), Some("test-spec"));
    assert_eq!(w.manifest.file("pipeline_hints.xpso").unwrap(), HINTS);
    assert_eq!(w.manifest.aux_files.len(), 1);
    assert_eq!(w.manifest.patch_files.len(), 1);

    // (2) funnel and notice streams echo, behind the identity line the gateway writes first (SECURITY_AUDIT B1: the ticket's
    //     xuid, never anything the client sent)
    for (target, msg) in [(1u8, &b"hello funnel"[..]), (2u8, &b"hello notice"[..])] {
        let (mut s, mut r) = c.conn.open_bi().await.unwrap();
        s.write_all(&[target]).await.unwrap();
        s.write_all(msg).await.unwrap();
        s.finish().unwrap();
        let out = timeout(STEP, r.read_to_end(1 << 20)).await.unwrap().unwrap();
        let mut want = b"SRX1 XUID 0009F10000000001\n".to_vec();
        want.extend_from_slice(msg);
        assert_eq!(out, want, "target {target} echoes behind the identity line");
    }

    // (3) a server datagram comes back with the same host port and bytes; a 3000-byte one comes back on the uni stream
    let small = Datagram::Server { host_port: 41000, data: b"SRU1 probe" };
    c.send(&small).await;
    let back = c.next_dg().await.expect("server reply");
    assert_eq!(Datagram::decode(&back), Some(Datagram::Server { host_port: 41000, data: b"SRU1 probe" }));
    let big: Vec<u8> = (0..3000u32).map(|i| (i % 251) as u8).collect();
    assert!(c.conn.max_datagram_size().unwrap_or(0) < 3000 + 3, "the large frame must not fit a QUIC datagram");
    c.send(&Datagram::Server { host_port: 41000, data: &big }).await;
    let back = c.next_dg().await.expect("large server reply");
    match Datagram::decode(&back).unwrap() {
        Datagram::Server { host_port, data } => {
            assert_eq!(host_port, 41000);
            assert_eq!(data, &big[..]);
        }
        other => panic!("expected server datagram, got {other:?}"),
    }

    // shutdown says bye to the open session
    let shutdown = tokio::spawn(fx.gw.shutdown());
    match c.next_control().await {
        Control::Bye { reason } => assert_eq!(reason, "gateway restarting"),
        other => panic!("expected bye, got {other:?}"),
    }
    timeout(STEP, shutdown).await.unwrap().unwrap();
}

#[tokio::test]
async fn peer_relay_datagrams_and_large_frames() {
    let fx = Fixture::new("peers", true).await;
    let mut a = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    let mut b = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    a.welcome(&fx.ticket(1, "Alpha")).await;
    b.welcome(&fx.ticket(2, "Bravo")).await;

    // (4) peer datagram from 1 to 2: 2 sees vip = 1, ports swapped
    a.send(&Datagram::Peer { vip: VIP2, port_a: 1000, port_b: 1001, data: b"ping" }).await;
    let got = b.next_dg().await.expect("peer datagram");
    assert_eq!(
        Datagram::decode(&got),
        Some(Datagram::Peer { vip: VIP1, port_a: 1001, port_b: 1000, data: b"ping" })
    );

    // an unknown vip: nothing arrives; the next datagram to 2 is the first thing 2 receives
    a.send(&Datagram::Peer { vip: 0x0A63_0909, port_a: 1, port_b: 2, data: b"lost" }).await;
    a.send(&Datagram::Peer { vip: VIP2, port_a: 1000, port_b: 1001, data: b"after" }).await;
    let got = b.next_dg().await.expect("datagram after the unknown one");
    assert_eq!(
        Datagram::decode(&got),
        Some(Datagram::Peer { vip: VIP1, port_a: 1001, port_b: 1000, data: b"after" })
    );

    // a 3000-byte peer payload travels on the uni stream and is relayed the same way
    let big: Vec<u8> = (0..3000u32).map(|i| (i * 7 % 256) as u8).collect();
    assert!(a.conn.max_datagram_size().unwrap_or(0) < 3000 + 9, "the large frame must not fit a QUIC datagram");
    a.send(&Datagram::Peer { vip: VIP2, port_a: 2000, port_b: 2001, data: &big }).await;
    let got = b.next_dg().await.expect("large peer frame");
    match Datagram::decode(&got).unwrap() {
        Datagram::Peer { vip, port_a, port_b, data } => {
            assert_eq!((vip, port_a, port_b), (VIP1, 2001, 2000));
            assert_eq!(data, &big[..]);
        }
        other => panic!("expected peer datagram, got {other:?}"),
    }
}

/// A launcher-side connection whose console has stopped draining the gateway's uni streams (STALL-1: a congested receiver).
/// Its stream receive window is tiny and it accepts the gateway's uni streams without ever reading them, so a gateway write of
/// more than `window` bytes on that stream waits for flow control forever. Datagrams still reach `rx`.
async fn dial_congested(addr: SocketAddr, fp: &str, window: u32) -> Client {
    let mut endpoint = Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let pin = PinnedCert::from_hex(fp).expect("64 hex digits");
    let mut cc = ClientConfig::new(Arc::new(QuicClientConfig::try_from(pin::client_config(pin)).unwrap()));
    let mut tc = TransportConfig::default();
    tc.datagram_receive_buffer_size(Some(1 << 20));
    tc.stream_receive_window(quinn::VarInt::from_u32(window));
    cc.transport_config(Arc::new(tc));
    endpoint.set_default_client_config(cc);
    let conn = timeout(STEP, endpoint.connect(addr, "frontier-gateway").unwrap()).await.unwrap().unwrap();
    let (tx, rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let c1 = conn.clone();
    tokio::spawn(async move {
        while let Ok(b) = c1.read_datagram().await {
            let _ = tx.send(b.to_vec());
        }
    });
    let c2 = conn.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok(r) = c2.accept_uni().await {
            held.push(r); // never read
        }
    });
    Client { _endpoint: endpoint, conn, rx, ctl: None, big: None }
}

/// STALL-1 (research/playtest/pt_20261026/NOTES_STALL.md): large peer frames to a console that does not drain its stream must
/// not hold up the sender's other traffic. Before the per-link writer, the sender's relay loop waited inside the congested
/// console's stream write, so its next datagram to anyone else never left.
#[tokio::test]
async fn a_congested_receiver_does_not_stall_the_sender() {
    const VIP3: u32 = 0x0A63_0005; // 10.99.0.5 = aid 3
    let fx = Fixture::new("congested", true).await;
    let mut a = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    let mut b = dial_congested(fx.addr(), &fx.fingerprint(), 4096).await;
    let mut c = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    a.welcome(&fx.ticket(1, "Alpha")).await;
    b.welcome(&fx.ticket(2, "Bravo")).await;
    c.welcome(&fx.ticket(3, "Charlie")).await;

    // 40 frames of 3000 bytes to the congested console: far more than its 4 KB window
    let big: Vec<u8> = (0..3000u32).map(|i| (i * 13 % 256) as u8).collect();
    for _ in 0..40 {
        a.send(&Datagram::Peer { vip: VIP2, port_a: 1000, port_b: 1000, data: &big }).await;
    }
    // let the gateway take them in (a QUIC datagram sent right away can overtake the stream frames)
    tokio::time::sleep(Duration::from_millis(500)).await;
    // then a small datagram to the third console: it must arrive at once
    a.send(&Datagram::Peer { vip: VIP3, port_a: 1000, port_b: 1000, data: b"still moving" }).await;
    let got = timeout(Duration::from_secs(3), c.rx.recv()).await.ok().flatten().expect("the third console's datagram while the second is congested");
    assert_eq!(
        Datagram::decode(&got),
        Some(Datagram::Peer { vip: VIP1, port_a: 1000, port_b: 1000, data: b"still moving" })
    );
    // and the congested console's own small datagrams still flow
    a.send(&Datagram::Peer { vip: VIP2, port_a: 1000, port_b: 1000, data: b"small" }).await;
    let mut saw_small = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while let Ok(Some(d)) = tokio::time::timeout_at(deadline, b.rx.recv()).await {
        if Datagram::decode(&d) == Some(Datagram::Peer { vip: VIP1, port_a: 1000, port_b: 1000, data: b"small" }) {
            saw_small = true;
            break;
        }
    }
    assert!(saw_small, "a small datagram to the congested console goes as a QUIC datagram, past its stuck stream");
}

/// The gateway's log lines, captured for one test (a current-thread runtime: the gateway's tasks log on this thread).
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Captured {
        self.clone()
    }
}

/// The value of `key=` in a log line, as a number.
fn field(line: &str, key: &str) -> Option<u64> {
    let i = line.find(&format!(" {key}="))? + key.len() + 2;
    line[i..].split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// STALL-1's diagnostics: the congested console's `relay trouble` line counts the large frames dropped toward it, and the
/// sender's line counts its peer datagrams the congested console's link refused.
#[tokio::test]
async fn relay_stats_name_the_congested_console() {
    std::env::set_var("FRONTIER_GW_STATS_MS", "300");
    let cap = Captured::default();
    let _guard = tracing::subscriber::set_default(tracing_subscriber::fmt().with_writer(cap.clone()).with_ansi(false).finish());
    let fx = Fixture::new("stats", true).await;
    let mut a = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    let mut b = dial_congested(fx.addr(), &fx.fingerprint(), 4096).await;
    a.welcome(&fx.ticket(1, "Alpha")).await;
    b.welcome(&fx.ticket(2, "Bravo")).await;
    let big: Vec<u8> = (0..3000u32).map(|i| (i * 13 % 256) as u8).collect();
    for _ in 0..100 {
        a.send(&Datagram::Peer { vip: VIP2, port_a: 1000, port_b: 1000, data: &big }).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let text = String::from_utf8(cap.0.lock().unwrap().clone()).unwrap();
    let bravo: u64 = text.lines().filter(|l| l.contains("relay trouble") && l.contains("tag=Bravo")).filter_map(|l| field(l, "to_big_dropped")).sum();
    let alpha: u64 = text.lines().filter(|l| l.contains("tag=Alpha") && l.contains("relay ")).filter_map(|l| field(l, "drop_peer_full")).sum();
    let alpha_in: u64 = text.lines().filter(|l| l.contains("tag=Alpha") && l.contains("relay ")).filter_map(|l| field(l, "big_in")).sum();
    if let Some(l) = text.lines().find(|l| l.contains("relay trouble") && l.contains("tag=Bravo")) {
        println!("{l}");
    }
    assert!(bravo > 0, "Bravo's relay trouble line counts dropped large frames:\n{text}");
    assert_eq!(alpha, bravo, "Alpha's refused peer datagrams are Bravo's dropped large frames:\n{text}");
    assert_eq!(alpha_in, 100, "Alpha's large frames in:\n{text}");
    let stuck = text.lines().filter(|l| l.contains("tag=Bravo")).filter_map(|l| field(l, "big_write_max_ms")).max().unwrap_or(0);
    assert!(stuck >= 250, "the write stuck on Bravo's flow control shows its age:\n{text}");
}

#[tokio::test]
async fn bad_tickets_are_refused() {
    let fx = Fixture::new("badticket", true).await;

    // tampered signature
    let mut t = fx.ticket(1, "Guardian");
    let last = t.pop().unwrap();
    t.push(if last == 'A' { 'B' } else { 'A' });
    let mut c = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    match c.hello(&t).await {
        Control::Error { code, .. } => assert_eq!(code, "bad_ticket"),
        other => panic!("tampered: expected error, got {other:?}"),
    }

    // expired (exp well in the past)
    let old = ticket::sign(&claims_for(1, "Guardian", now() - 1200, now() - 600), &fx.key);
    let mut c = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    match c.hello(&old).await {
        Control::Error { code, .. } => assert_eq!(code, "bad_ticket"),
        other => panic!("expired: expected error, got {other:?}"),
    }

    // signed by another key
    let other_key = SigningKey::from_bytes(&[9u8; 32]);
    let foreign = ticket::sign(&claims_for(1, "Guardian", now(), now() + 600), &other_key);
    let mut c = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    match c.hello(&foreign).await {
        Control::Error { code, .. } => assert_eq!(code, "bad_ticket"),
        other => panic!("foreign key: expected error, got {other:?}"),
    }

    // a ticket with the wrong identity shape is refused too (not a 10.99 address)
    let mut bad = claims_for(1, "Guardian", now(), now() + 600);
    bad.vip = "192.168.1.2".into();
    let mut c = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    match c.hello(&fx.ticket_with(&bad)).await {
        Control::Error { code, .. } => assert_eq!(code, "bad_ticket"),
        other => panic!("identity: expected error, got {other:?}"),
    }
}

#[tokio::test]
async fn second_connection_replaces_the_first() {
    let fx = Fixture::new("replace", true).await;
    let mut first = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    first.welcome(&fx.ticket(1, "Guardian")).await;
    let mut second = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    second.welcome(&fx.ticket(1, "Guardian")).await;
    match first.next_control().await {
        Control::Bye { reason } => assert_eq!(reason, "signed in elsewhere"),
        other => panic!("expected bye on the first connection, got {other:?}"),
    }
}

#[tokio::test]
async fn wrong_pin_fails_the_handshake() {
    let fx = Fixture::new("pin", true).await;
    let wrong = "00".repeat(32);
    assert!(Client::dial(fx.addr(), &wrong).await.is_err(), "a handshake against the wrong pin must fail");
}

#[tokio::test]
async fn world_asleep_when_the_game_server_is_down() {
    let fx = Fixture::new("asleep", false).await;
    let _ = fx.up_funnel;
    let mut c = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    match c.hello(&fx.ticket(1, "Guardian")).await {
        Control::Error { code, message } => {
            assert_eq!(code, "world_asleep");
            assert_eq!(message, "The world is asleep. Ask the host to start it.");
        }
        other => panic!("expected world_asleep, got {other:?}"),
    }
}

/// One request the fake invite broker saw.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    auth_ok: bool,
    body: String,
}

/// The XINVITE_INFO the fake broker offers: invitee 0009F10000000001 (aid 1), inviter 0009F10000000002 (aid 2).
fn fake_invite() -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(0x0009_F100_0000_0001u64.to_be_bytes());
    b.extend(0x0009_F100_0000_0002u64.to_be_bytes());
    b.extend(0x4156_08F8u32.to_be_bytes());
    b.extend([0x11u8; 60]);
    b.extend(1u32.to_be_bytes());
    assert_eq!(b.len(), 0x54);
    b
}

/// A fake broker on 127.0.0.1: /healthz; /v1/invite serves the invite once (then 204 after a short wait); /v1/ack records the
/// launcher's answer. Every request is recorded with whether its bearer token is the one this secret mints for aid 1's XUID.
async fn spawn_fake_broker(secret: Vec<u8>) -> (SocketAddr, Arc<Mutex<Vec<Seen>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        let served = Arc::new(std::sync::atomic::AtomicBool::new(false));
        loop {
            let Ok((mut s, _)) = l.accept().await else { break };
            let (secret, log, served) = (secret.clone(), log.clone(), served.clone());
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 1024];
                let head_end = loop {
                    if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break p;
                    }
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
                let mut len = 0usize;
                let mut auth = String::new();
                for line in head.split("\r\n").skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        match k.trim().to_ascii_lowercase().as_str() {
                            "content-length" => len = v.trim().parse().unwrap_or(0),
                            "authorization" => auth = v.trim().to_string(),
                            _ => {}
                        }
                    }
                }
                while raw.len() < head_end + 4 + len {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let body = String::from_utf8_lossy(&raw[head_end + 4..]).to_string();
                let mut parts = head.lines().next().unwrap_or("").split(' ');
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let want = format!("Bearer {}", broker::token_for(&secret, "0009F10000000001"));
                let auth_ok = auth == want;
                log.lock().unwrap().push(Seen { method: method.clone(), path: path.clone(), auth_ok, body: body.clone() });
                let (status, reply): (&str, String) = if path == "/healthz" {
                    ("200 OK", "ok\n".into())
                } else if !auth_ok {
                    ("401 Unauthorized", "{\"ok\":false,\"reason\":\"bad_token\"}".into())
                } else if method == "POST" && path == "/v1/ack" {
                    ("200 OK", "{\"ok\":true}".into())
                } else if method == "GET" && path.starts_with("/v1/invite") {
                    let fresh = !path.contains("etag=") && !served.swap(true, std::sync::atomic::Ordering::SeqCst);
                    if fresh {
                        let inv = fake_invite();
                        let j = serde_json::json!({"ok": true, "etag": "abc123def456", "invite_b64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &inv), "members": 1, "capacity": 8, "open": 7, "host": "Host"});
                        ("200 OK", j.to_string())
                    } else {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                        ("204 No Content", String::new())
                    }
                } else {
                    ("404 Not Found", "{\"ok\":false,\"reason\":\"no_such_path\"}".into())
                };
                let resp = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });
    (addr, seen)
}

#[tokio::test]
async fn invite_is_pushed_to_the_launcher_and_acked_to_the_broker() {
    let secret = vec![0x5au8; 32];
    let (broker_addr, seen) = spawn_fake_broker(secret.clone()).await;
    let fx = Fixture::new_inner("invite", true, Some(BrokerCfg { addr: broker_addr, secret: secret.clone() })).await;

    // the host (aid 2, the inviter in the invite bytes) signs in first, so the invite can name it
    let mut host = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    let _ = host.welcome(&fx.ticket(2, "HostTag")).await;

    // the guest (aid 1, the invitee) is offered the invite on its control stream
    let mut guest = Client::dial(fx.addr(), &fx.fingerprint()).await.unwrap();
    let _ = guest.welcome(&fx.ticket(1, "Guardian")).await;
    let frame = guest.next_control().await;
    let Control::Invite { xinvite_hex, host: named } = frame else { panic!("expected an invite frame, got {frame:?}") };
    assert_eq!(xinvite_hex.len(), 0x54 * 2);
    // invitee (the guest) then inviter (the host), big-endian, as the title reads them
    assert_eq!(&xinvite_hex[..16], "0009f10000000001");
    assert_eq!(&xinvite_hex[16..32], "0009f10000000002");
    assert_eq!(named.as_deref(), Some("HostTag"), "the frame names the inviter's gamertag");

    // the launcher took it: InviteAck goes back, and the broker gets POST /v1/ack with the etag and state "taken"
    let (send, _) = guest.ctl.as_mut().expect("control stream");
    write_control(send, &Control::InviteAck { ok: true, detail: "written".into() }).await.unwrap();
    let deadline = std::time::Instant::now() + STEP;
    let ack = loop {
        let hit = seen.lock().unwrap().iter().find(|r| r.method == "POST" && r.path == "/v1/ack").cloned();
        if let Some(h) = hit {
            break h;
        }
        assert!(std::time::Instant::now() < deadline, "no ack reached the broker: {:?}", seen.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(ack.auth_ok, "the ack carries the guest's own token");
    let body: serde_json::Value = serde_json::from_str(&ack.body).unwrap();
    assert_eq!(body["etag"], "abc123def456");
    assert_eq!(body["state"], "taken");
    // the offer itself: a token-checked long poll, then one after the answer that carries the etag
    let rs = seen.lock().unwrap().clone();
    let first = rs.iter().find(|r| r.path.starts_with("/v1/invite") && r.auth_ok).expect("a guest poll");
    assert!(first.auth_ok && first.path.contains("wait=50") && !first.path.contains("etag="), "{first:?}");
    assert!(rs.iter().any(|r| r.path.contains("etag=abc123def456") && r.auth_ok), "polls again with the etag");
    drop(host);
}
