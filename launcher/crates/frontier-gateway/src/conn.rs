//! One QUIC connection: the control stream (hello, welcome, ping, bye), data streams to the game server's loopback
//! services, uni streams that carry large datagrams, and the datagram relay.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use frontier_proto::frames::{read_control, read_stream_datagram, write_control, Control, Target};
use frontier_proto::{ticket, PEER_CIDR, PROTO};
use crate::invite;
use quinn::{Connection, RecvStream, SendStream, VarInt};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch, Semaphore};
use tokio::time::timeout;

use crate::registry::Session;
use crate::relay::{self, Link, Me};
use crate::Shared;

const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSE_WAIT: Duration = Duration::from_secs(1);
/// Concurrent data streams per connection.
const MAX_DATA_STREAMS: usize = 64;
/// Datagrams queued from the uni stream to the relay.
const INBOX: usize = 256;

pub const WORLD_ASLEEP: &str = "The world is asleep. Ask the host to start it.";

/// Per-connection counters, logged at close.
#[derive(Default)]
pub struct Counters {
    pub streams: AtomicU64,
    pub refused_streams: AtomicU64,
    pub bytes_from_launcher: AtomicU64,
    pub bytes_to_launcher: AtomicU64,
    pub dg_in: AtomicU64,
    pub dg_out: AtomicU64,
    pub peer_out: AtomicU64,
    /// every drop below, summed (the field the `closed` line always had)
    pub dg_dropped: AtomicU64,
    /// large datagrams that came in on the launcher's uni stream (STALL-1)
    pub big_in: AtomicU64,
    /// drops by reason: undecodable / over the sender's peer limit / no console at that virtual IP / the receiving console's
    /// link refused it (its large queue full, or a refused QUIC datagram) / toward the game server / a game-server reply
    pub drop_bad: AtomicU64,
    pub drop_rate: AtomicU64,
    pub drop_no_peer: AtomicU64,
    pub drop_peer_full: AtomicU64,
    pub drop_server: AtomicU64,
    pub drop_reply: AtomicU64,
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Handles one incoming connection from accept to close.
pub async fn handle(incoming: quinn::Incoming, shared: Arc<Shared>, shutdown: watch::Receiver<bool>) {
    let remote = incoming.remote_address();
    tracing::info!(%remote, "accept");
    let connecting = match incoming.accept() {
        Ok(c) => c,
        Err(e) => {
            tracing::info!(%remote, error = %e, "accept failed");
            return;
        }
    };
    let conn = match connecting.await {
        Ok(c) => c,
        Err(e) => {
            tracing::info!(%remote, error = %e, "handshake failed");
            return;
        }
    };
    let started = Instant::now();
    let deadline = tokio::time::Instant::now() + HELLO_TIMEOUT;

    // the first bi-stream is control; the hello must arrive within HELLO_TIMEOUT
    let (mut send, mut recv) = match tokio::time::timeout_at(deadline, conn.accept_bi()).await {
        Ok(Ok(s)) => s,
        _ => {
            tracing::info!(%remote, code = "no_control", "refused");
            conn.close(VarInt::from_u32(1), b"no control stream");
            return;
        }
    };
    let hello = match tokio::time::timeout_at(deadline, read_control(&mut recv)).await {
        Ok(Ok(Some(c))) => c,
        _ => {
            refuse(send, &conn, &remote, "proto", "expected a hello frame").await;
            return;
        }
    };
    // CR: a crash-report connection (its own first frame; crash.rs)
    if matches!(hello, Control::ReportHello { .. }) {
        return crate::crash::serve(hello, send, recv, conn, shared, remote).await;
    }
    // VG: a launcher's start-up version check (no ticket) is answered and closed here
    if let Control::VersionCheck { launcher_version } = &hello {
        return crate::version_gate::answer(send, &conn, &remote, &shared.gate, launcher_version).await;
    }
    let Control::Hello { proto, launcher_version, ticket: tkt } = hello else {
        refuse(send, &conn, &remote, "proto", "expected a hello frame").await;
        return;
    };
    if proto != PROTO {
        refuse(send, &conn, &remote, "proto", &format!("protocol {proto} is not supported; this gateway speaks {PROTO}")).await;
        return;
    }
    // VG: an out-of-date launcher is refused before its ticket is looked at, with a message every launcher shows as text
    if let Some(msg) = shared.gate.refusal(&remote, &launcher_version) {
        refuse(send, &conn, &remote, frontier_proto::frames::LAUNCHER_OUTDATED, &msg).await;
        return;
    }
    let claims = match ticket::verify(&tkt, &shared.site_key, now_unix()) {
        Ok(c) => c,
        Err(e) => {
            refuse(send, &conn, &remote, "bad_ticket", &e.to_string()).await;
            return;
        }
    };
    // the allow list (a closed world): only the listed accounts, by the ticket's XUID
    if let Some(msg) = shared.allow.refusal(&remote, &claims.xuid, &claims.tag) {
        refuse(send, &conn, &remote, crate::allow_list::CODE, &msg).await;
        return;
    }
    // the game server must be up before the player is let in
    let upstream = SocketAddr::new(IpAddr::V4(shared.upstream), shared.funnel_port);
    if !matches!(timeout(CONNECT_TIMEOUT, TcpStream::connect(upstream)).await, Ok(Ok(_))) {
        refuse(send, &conn, &remote, "world_asleep", WORLD_ASLEEP).await;
        return;
    }
    let manifest = match shared.manifests.load() {
        Ok(m) => m,
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "no usable manifest");
            refuse(send, &conn, &remote, "server_error", "The gateway has no usable session manifest.").await;
            return;
        }
    };
    tracing::info!(
        %remote,
        aid = claims.aid,
        tag = %claims.tag,
        vip = %claims.vip,
        launcher = %launcher_version,
        "hello ok"
    );

    // one live connection per account: the new one replaces the old
    let conn_id = shared.next_conn.fetch_add(1, Ordering::Relaxed);
    let link = Arc::new(Link::new(conn.clone()));
    let (kick_tx, kick_rx) = mpsc::channel::<String>(1);
    let vip = frontier_proto::parse_ipv4(&claims.vip).unwrap_or(0);
    let replaced = shared.registry.register(
        claims.aid,
        Session { conn_id, vip, xuid: claims.xuid.to_ascii_uppercase(), tag: claims.tag.clone(), conn: link.clone(), kick: kick_tx },
    );
    if let Some(old) = replaced {
        tracing::info!(aid = claims.aid, "replacing an earlier connection");
        let _ = old.kick.try_send("signed in elsewhere".to_string());
    }

    let counters = Arc::new(Counters::default());
    let welcome = Control::Welcome(Box::new(frontier_proto::frames::Welcome {
        xuid: claims.xuid.clone(),
        gamertag: claims.tag.clone(),
        vip: claims.vip.clone(),
        peer_cidr: PEER_CIDR.into(),
        manifest: (*manifest).clone(),
    }));
    let reason = if write_control(&mut send, &welcome).await.is_err() {
        "welcome not delivered".to_string()
    } else {
        let me = Me { aid: claims.aid, vip };
        let identity: Arc<[u8]> = identity_line(&claims.xuid).into();
        let data_task = tokio::spawn(accept_data(conn.clone(), shared.clone(), counters.clone(), identity));
        let (inbox_tx, inbox_rx) = mpsc::channel::<Vec<u8>>(INBOX);
        let uni_task = tokio::spawn(accept_uni(conn.clone(), inbox_tx, counters.clone()));
        let dg_task = tokio::spawn(relay::run(link.clone(), shared.clone(), me, claims.tag.as_str().into(), counters.clone(), inbox_rx));
        // invites (option B): the broker's offers go out on this control stream, the launcher's acks come back
        let (out_tx, out_rx) = mpsc::channel::<Control>(8);
        let (ack_tx, ack_rx) = mpsc::channel::<(bool, String)>(8);
        let invite_task = shared.broker.is_some().then(|| tokio::spawn(invite::run(claims.xuid.to_ascii_uppercase(), shared.clone(), out_tx, ack_rx)));
        let reason = control_loop(send, recv, kick_rx, shutdown, out_rx, ack_tx).await;
        if let Some(t) = invite_task {
            t.abort();
        }
        data_task.abort();
        uni_task.abort();
        dg_task.abort();
        reason
    };

    shared.registry.remove_if(claims.aid, conn_id);
    conn.close(VarInt::from_u32(0), reason.as_bytes());
    let c = &counters;
    let l = &link.stats;
    tracing::info!(
        aid = claims.aid,
        tag = %claims.tag,
        duration_ms = started.elapsed().as_millis() as u64,
        reason = %reason,
        streams = c.streams.load(Ordering::Relaxed),
        refused_streams = c.refused_streams.load(Ordering::Relaxed),
        bytes_from_launcher = c.bytes_from_launcher.load(Ordering::Relaxed),
        bytes_to_launcher = c.bytes_to_launcher.load(Ordering::Relaxed),
        dg_in = c.dg_in.load(Ordering::Relaxed),
        dg_out = c.dg_out.load(Ordering::Relaxed),
        peer_out = c.peer_out.load(Ordering::Relaxed),
        dg_dropped = c.dg_dropped.load(Ordering::Relaxed),
        big_in = c.big_in.load(Ordering::Relaxed),
        drop_bad = c.drop_bad.load(Ordering::Relaxed),
        drop_rate = c.drop_rate.load(Ordering::Relaxed),
        drop_no_peer = c.drop_no_peer.load(Ordering::Relaxed),
        drop_peer_full = c.drop_peer_full.load(Ordering::Relaxed),
        drop_server = c.drop_server.load(Ordering::Relaxed),
        drop_reply = c.drop_reply.load(Ordering::Relaxed),
        to_dgram = l.to_dgram.load(Ordering::Relaxed),
        to_dgram_err = l.to_dgram_err.load(Ordering::Relaxed),
        to_big = l.to_big_written.load(Ordering::Relaxed),
        to_big_dropped = l.to_big_dropped.load(Ordering::Relaxed),
        to_big_failed = l.to_big_failed.load(Ordering::Relaxed),
        "closed"
    );
}

/// Writes an Error frame, lets it reach the launcher, and closes.
async fn refuse(mut send: SendStream, conn: &Connection, remote: &SocketAddr, code: &str, message: &str) {
    tracing::info!(%remote, code, "refused");
    let _ = write_control(&mut send, &Control::Error { code: code.into(), message: message.into() }).await;
    let _ = send.finish();
    let _ = timeout(CLOSE_WAIT, send.stopped()).await;
    conn.close(VarInt::from_u32(0), code.as_bytes());
}

/// Serves the control stream until the peer says bye, the stream ends, the session is replaced (kick) or the gateway shuts
/// down. Returns the close reason.
async fn control_loop(
    mut send: SendStream,
    mut recv: RecvStream,
    mut kick: mpsc::Receiver<String>,
    mut shutdown: watch::Receiver<bool>,
    mut out: mpsc::Receiver<Control>,
    ack: mpsc::Sender<(bool, String)>,
) -> String {
    let mut kick_open = true;
    let mut out_open = true;
    loop {
        tokio::select! {
            f = read_control(&mut recv) => match f {
                Ok(Some(Control::Ping { n })) => {
                    if write_control(&mut send, &Control::Pong { n }).await.is_err() {
                        return "control write failed".into();
                    }
                }
                Ok(Some(Control::InviteAck { ok, detail })) => {
                    let _ = ack.try_send((ok, detail));
                }
                Ok(Some(Control::Bye { reason })) => return format!("client bye: {reason}"),
                Ok(Some(_)) => {}
                Ok(None) => return "control closed".into(),
                Err(_) => return "control error".into(),
            },
            r = kick.recv(), if kick_open => match r {
                Some(reason) => {
                    send_bye(&mut send, &reason).await;
                    return reason;
                }
                None => kick_open = false,
            },
            c = out.recv(), if out_open => match c {
                Some(c) => {
                    if write_control(&mut send, &c).await.is_err() {
                        return "control write failed".into();
                    }
                }
                None => out_open = false,
            },
            _ = shutdown.changed() => {
                send_bye(&mut send, "gateway restarting").await;
                return "gateway restarting".into();
            }
        }
    }
}

async fn send_bye(send: &mut SendStream, reason: &str) {
    let _ = write_control(send, &Control::Bye { reason: reason.into() }).await;
    let _ = send.finish();
    let _ = timeout(CLOSE_WAIT, send.stopped()).await;
}

/// The line the game server reads before the emulator's bytes on every data stream (destiny_re/server/sre_server/wire.py
/// SRX1; SECURITY_AUDIT B1): the player the ticket signed in, so the server binds the stream to that account instead of
/// believing the platform id the client sends. The ticket's xuid is checked as 16 hex digits (ticket.rs).
pub fn identity_line(xuid: &str) -> Vec<u8> {
    format!("SRX1 XUID {}\n", xuid.to_ascii_uppercase()).into_bytes()
}

/// Accepts the bi-streams after control: each is a data stream to one of the game server's services.
async fn accept_data(conn: Connection, shared: Arc<Shared>, counters: Arc<Counters>, identity: Arc<[u8]>) {
    let slots = Arc::new(Semaphore::new(MAX_DATA_STREAMS));
    loop {
        let (send, recv) = match conn.accept_bi().await {
            Ok(s) => s,
            Err(_) => break,
        };
        match slots.clone().try_acquire_owned() {
            Ok(permit) => {
                let shared = shared.clone();
                let counters = counters.clone();
                let identity = identity.clone();
                tokio::spawn(async move {
                    data_stream(send, recv, &shared, &counters, &identity).await;
                    drop(permit);
                });
            }
            Err(_) => {
                counters.refused_streams.fetch_add(1, Ordering::Relaxed);
                let (mut send, mut recv) = (send, recv);
                let _ = send.reset(VarInt::from_u32(1));
                let _ = recv.stop(VarInt::from_u32(1));
            }
        }
    }
}

/// One data stream: the first byte names the target, then the identity line goes upstream and bytes flow both ways until
/// both directions end.
async fn data_stream(mut send: SendStream, mut recv: RecvStream, shared: &Shared, counters: &Counters, identity: &[u8]) {
    counters.streams.fetch_add(1, Ordering::Relaxed);
    let mut first = [0u8; 1];
    let target = match timeout(HELLO_TIMEOUT, recv.read_exact(&mut first)).await {
        Ok(Ok(())) => Target::from_byte(first[0]),
        _ => None,
    };
    let port = match target {
        Some(Target::Funnel) => shared.funnel_port,
        Some(Target::Notice) => shared.notice_port,
        _ => {
            let _ = send.reset(VarInt::from_u32(2));
            let _ = recv.stop(VarInt::from_u32(2));
            return;
        }
    };
    let upstream = SocketAddr::new(IpAddr::V4(shared.upstream), port);
    let mut tcp = match timeout(CONNECT_TIMEOUT, TcpStream::connect(upstream)).await {
        Ok(Ok(s)) => s,
        _ => {
            tracing::info!(?target, port, "data stream: upstream refused");
            let _ = send.reset(VarInt::from_u32(3));
            let _ = recv.stop(VarInt::from_u32(3));
            return;
        }
    };
    let _ = tcp.set_nodelay(true);
    if tcp.write_all(identity).await.is_err() {
        let _ = send.reset(VarInt::from_u32(3));
        let _ = recv.stop(VarInt::from_u32(3));
        return;
    }
    let mut quic = tokio::io::join(recv, send);
    if let Ok((from_tcp, from_quic)) = tokio::io::copy_bidirectional(&mut tcp, &mut quic).await {
        counters.bytes_to_launcher.fetch_add(from_tcp, Ordering::Relaxed);
        counters.bytes_from_launcher.fetch_add(from_quic, Ordering::Relaxed);
    }
}

/// Accepts uni streams. Target::Datagrams carries large datagrams: each frame goes to the relay as if it were a datagram.
async fn accept_uni(conn: Connection, inbox: mpsc::Sender<Vec<u8>>, counters: Arc<Counters>) {
    loop {
        let mut recv = match conn.accept_uni().await {
            Ok(r) => r,
            Err(_) => break,
        };
        let mut first = [0u8; 1];
        if !matches!(timeout(HELLO_TIMEOUT, recv.read_exact(&mut first)).await, Ok(Ok(()))) || Target::from_byte(first[0]) != Some(Target::Datagrams) {
            let _ = recv.stop(VarInt::from_u32(4));
            continue;
        }
        let inbox = inbox.clone();
        let counters = counters.clone();
        tokio::spawn(async move {
            while let Ok(Some(v)) = read_stream_datagram(&mut recv).await {
                counters.bytes_from_launcher.fetch_add(v.len() as u64, Ordering::Relaxed);
                counters.big_in.fetch_add(1, Ordering::Relaxed);
                if inbox.send(v).await.is_err() {
                    break;
                }
            }
        });
    }
}
