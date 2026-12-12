//! One BAP link: ReaderTask -> LinkActor -> WriterTask (ARCHITECTURE.md section 3).
//!
//! - **Reader** (the connection's task): socket -> W1's `BapDecoder` -> whole frames -> the actor's mailbox with
//!   `try_send`. It never waits on anything but the socket: a full mailbox closes the link (logged), it does not stall
//!   the read.
//! - **LinkActor**: W1's `SignInServer` (decrypt, the sign-in answers, the client's reply-order rule, seal: one GCM
//!   session, so one owner; wire.rs), then every client message to the [`Router`] in arrival order. Services answer
//!   through the [`LinkHandle`] (`respond` for a request, `push` for a server message); the actor seals and queues for
//!   the writer. Per-link stats (`bap_link_stats`).
//! - **Writer**: the only writer of the socket; drains its bounded queue in batches. A full queue closes the link.
//!
//! The Python ran a handler tick before every client frame on the link's thread (`_bap_loop_inner`, NOTES_STALL.md
//! STALL2-11/12). Here nothing runs on the link's path but its own messages; services keep their own timers.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use frontier_actor::{Actor, Addr, Ctx, Exit, SendError};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::directory::Directory;
use crate::fields;
use crate::log::{Fields, Logger};
use crate::services::Router;
use crate::wire::{
    message_name, BapDecoder, BapMessage, Decoded, Frame, LinkOutput, OsEntropy, OutMessage,
    ReplySource, Role, SharedCredentials, SignInServer, SignonRef,
};

pub type LinkId = u64;

/// Monotonic seconds for W1's notes (`now` of on_frame / respond).
fn mono_s() -> f64 {
    static BASE: OnceLock<std::time::Instant> = OnceLock::new();
    BASE.get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64()
}

/// State a link's three parts share.
pub struct LinkShared {
    pub id: LinkId,
    pub conn: Arc<str>,
    pub peer: String,
    /// The gateway's SRX1 identity of the stream (XUID, upper hex), if any.
    pub identity: Option<Arc<str>>,
    pub cancel: CancellationToken,
    reason: Mutex<Option<String>>,
    xuid: Mutex<Option<Arc<str>>>,
    /// set when the actor starts: `set_xuid` re-files the link
    directory: OnceLock<Directory>,
    role: Mutex<Option<Role>>,
    pub rx_bytes: AtomicU64,
    pub tx_bytes: AtomicU64,
}

impl LinkShared {
    pub fn new(
        id: LinkId,
        conn: Arc<str>,
        peer: String,
        identity: Option<Arc<str>>,
        cancel: CancellationToken,
    ) -> Self {
        LinkShared {
            id,
            conn,
            peer,
            identity,
            cancel,
            reason: Mutex::new(None),
            xuid: Mutex::new(None),
            directory: OnceLock::new(),
            role: Mutex::new(None),
            rx_bytes: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
        }
    }
    /// Records the first close reason and cancels the reader and writer. -> true for the call that closed it.
    pub fn close(&self, why: &str) -> bool {
        let first = match self.reason.lock() {
            Ok(mut r) if r.is_none() => {
                *r = Some(why.to_string());
                true
            }
            _ => false,
        };
        self.cancel.cancel();
        first
    }
    pub fn reason(&self) -> Option<String> {
        self.reason.lock().ok().and_then(|r| r.clone())
    }
}

/// What a service keeps to talk to a link. Cheap to clone; calls after the link closed fail with `LinkGone`.
#[derive(Clone)]
pub struct LinkHandle {
    shared: Arc<LinkShared>,
    addr: Addr<LinkActor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("link gone")]
pub struct LinkGone;

impl LinkHandle {
    pub(crate) fn new(shared: Arc<LinkShared>, addr: Addr<LinkActor>) -> Self {
        LinkHandle { shared, addr }
    }
    pub fn id(&self) -> LinkId {
        self.shared.id
    }
    pub fn conn(&self) -> &str {
        &self.shared.conn
    }
    pub fn identity(&self) -> Option<&str> {
        self.shared.identity.as_deref()
    }
    /// The player of the link: set by a service (the WorldServer's account login), else the stream's SRX1 identity.
    pub fn xuid(&self) -> Option<Arc<str>> {
        self.shared
            .xuid
            .lock()
            .ok()
            .and_then(|x| x.clone())
            .or_else(|| self.shared.identity.clone())
    }
    /// Binds the link to a player (the WorldServer's account login: the account's XUID, upper hex); the link is re-filed
    /// under it in the Directory. -> the previous value (None = it went by the SRX1 identity).
    pub fn set_xuid(&self, xuid: Arc<str>) -> Option<Arc<str>> {
        let before = self.xuid();
        let old = self
            .shared
            .xuid
            .lock()
            .ok()
            .and_then(|mut x| x.replace(xuid.clone()));
        if before.as_deref() != Some(&*xuid) {
            if let Some(d) = self.shared.directory.get() {
                d.link_rebound(self, before);
            }
        }
        old
    }
    /// The link's role after the hello (gateway or activity host).
    pub fn role(&self) -> Option<Role> {
        self.shared.role.lock().ok().and_then(|r| *r)
    }
    pub fn is_closed(&self) -> bool {
        self.shared.cancel.is_cancelled()
    }

    fn tell(&self, msg: LinkMsg) -> Result<(), LinkGone> {
        match self.addr.try_send(msg) {
            Ok(()) => Ok(()),
            Err(SendError::Full(_)) => {
                // ARCHITECTURE.md section 3: a full link queue drops that member's link (a slow client fills only its own)
                self.close("link mailbox full (server sends)");
                Err(LinkGone)
            }
            Err(SendError::Closed(_)) => Err(LinkGone),
        }
    }
    /// The answer to a client request (handlers/bap.py `_answer`): `outs` empty = nobody answers it. Call in REQUEST
    /// order: the client takes a response only for its oldest open request (W1 `ReplyOrder`).
    pub fn respond(
        &self,
        req: &BapMessage,
        outs: Vec<OutMessage>,
        source: ReplySource,
    ) -> Result<(), LinkGone> {
        self.tell(LinkMsg::Respond {
            req: req.inbound.clone(),
            outs,
            source,
        })
    }
    /// A server-initiated message (a push, a notification): sealed, no ordering.
    pub fn push(&self, out: OutMessage) -> Result<(), LinkGone> {
        self.tell(LinkMsg::Push(out))
    }
    /// Closes the link (first reason wins: it is the tcp_close reason).
    pub fn close(&self, why: &str) {
        self.shared.close(why);
        self.addr.kill(why.to_string());
    }
    pub fn metrics(&self) -> frontier_actor::MetricsSnapshot {
        self.addr.metrics()
    }
}

pub enum LinkMsg {
    Frame(Frame, Instant),
    Respond {
        req: crate::wire::Inbound,
        outs: Vec<OutMessage>,
        source: ReplySource,
    },
    Push(OutMessage),
    StatsDue,
    /// CENT-1: a parked reply has waited `reply_order_wait_s` (W1 `SignInServer::release_overdue`)
    OrderDue,
}

/// Link settings from the server config.
#[derive(Debug, Clone)]
pub struct LinkConfig {
    pub stats_interval: Duration,
    pub frame_log: bool,
    pub mailbox: usize,
    pub out_queue: usize,
}

#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    frames: u64,
    frame_s: f64,
    frame_max_s: f64,
    wait_max_s: f64,
    buffered_max: usize,
    out_frames: u64,
    out_queue_max: usize,
}

pub struct LinkActor {
    shared: Arc<LinkShared>,
    handle: Option<LinkHandle>,
    sign_in: SignInServer,
    signon: SignonRef,
    opened: bool,
    writer: mpsc::Sender<Bytes>,
    router: Arc<dyn Router>,
    directory: Directory,
    log: Logger,
    cfg: LinkConfig,
    stats: Stats,
    stats_timer: bool,
    /// CENT-1: an `OrderDue` is scheduled
    order_timer: bool,
}

impl LinkActor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        shared: Arc<LinkShared>,
        sign_in: SignInServer,
        signon: SignonRef,
        writer: mpsc::Sender<Bytes>,
        router: Arc<dyn Router>,
        directory: Directory,
        log: Logger,
        cfg: LinkConfig,
    ) -> Self {
        LinkActor {
            shared,
            handle: None,
            sign_in,
            signon,
            opened: false,
            writer,
            router,
            directory,
            log,
            cfg,
            stats: Stats::default(),
            stats_timer: false,
            order_timer: false,
        }
    }

    fn conn(&self) -> &str {
        &self.shared.conn
    }

    fn write_frame(&mut self, frame: Vec<u8>) {
        if self.cfg.frame_log {
            let mut f: Fields = fields![
                ("conn", self.conn()),
                ("dir", "s2c"),
                ("rule", "bap-gateway")
            ];
            let ft = frame.get(1).copied().unwrap_or(0);
            if ft != 1 && frame.len() >= 12 {
                let m = u16::from_be_bytes([frame[6], frame[7]]);
                f.push(("msg".into(), Value::from(m)));
                f.push((
                    "id".into(),
                    Value::from(u32::from_be_bytes([
                        frame[8], frame[9], frame[10], frame[11],
                    ])),
                ));
                f.push((
                    "msg_name".into(),
                    message_name(m).map_or(Value::Null, Value::from),
                ));
            }
            f.push(("frame_type".into(), Value::from(ft)));
            f.push(("length".into(), Value::from(frame.len().saturating_sub(6))));
            f.push(("raw".into(), self.log.blob(&frame)));
            self.log.write("bap_frame", f);
        }
        match self.writer.try_send(Bytes::from(frame)) {
            Ok(()) => {
                self.stats.out_frames += 1;
                let depth = self.cfg.out_queue - self.writer.capacity();
                self.stats.out_queue_max = self.stats.out_queue_max.max(depth);
            }
            Err(mpsc::error::TrySendError::Full(_)) => self.close("link out queue full"),
            Err(mpsc::error::TrySendError::Closed(_)) => self.close("writer gone"),
        }
    }

    fn close(&mut self, why: &str) {
        if let Some(h) = &self.handle {
            h.close(why);
        } else {
            self.shared.close(why);
        }
    }

    fn open_once(&mut self) {
        if self.opened {
            return;
        }
        self.opened = true;
        if let Some(h) = self.handle.clone() {
            self.directory.link_signed_in(&h);
            self.router.link_opened(&h);
        }
    }

    /// W1's outputs, in order. Messages go to the router.
    fn outputs(&mut self, outs: Vec<LinkOutput>, arrived: Instant) {
        for o in outs {
            match o {
                LinkOutput::Send(frame) => self.write_frame(frame),
                LinkOutput::Note(n) => self.log.note_w1(&self.shared.conn, n),
                LinkOutput::SignedIn { role, .. } => {
                    if let Ok(mut r) = self.shared.role.lock() {
                        *r = Some(role);
                    }
                    self.open_once();
                }
                LinkOutput::Established => {}
                LinkOutput::Message(inbound) => {
                    self.open_once();
                    if let Some(h) = &self.handle {
                        self.router.route(h, BapMessage { inbound, arrived });
                    }
                }
            }
        }
    }

    fn stats_line(&mut self, now: Instant) {
        let st = std::mem::take(&mut self.stats);
        let Some(since) = st.since else { return };
        if st.frames == 0 && st.out_frames == 0 {
            return;
        }
        let r = |v: f64| (v * 1000.0).round() / 1000.0;
        // server.py _bap_stats_due's fields; ticks / deferred / *_cpu_s have no Rust counterpart (no per-link tick; CPU
        // time per thread is not measured) and are written as 0 / null so readers of the line keep working
        self.log.write(
            "bap_link_stats",
            fields![
                ("conn", self.conn()),
                ("span_s", r(now.duration_since(since).as_secs_f64())),
                ("frames", st.frames),
                ("wait_max_s", r(st.wait_max_s)),
                ("buffered_max", st.buffered_max),
                ("frame_s", r(st.frame_s)),
                ("frame_cpu_s", Value::Null),
                ("frame_max_s", r(st.frame_max_s)),
                ("ticks", 0),
                ("tick_s", 0.0),
                ("tick_cpu_s", Value::Null),
                ("tick_max_s", 0.0),
                ("deferred", 0),
                ("out_frames", st.out_frames),
                ("out_queue_max", st.out_queue_max),
            ],
        );
    }

    /// CENT-1: while a reply is parked behind an earlier request (W1 `SignInServer::respond`), a timer bounds its wait.
    fn arm_order(&mut self, ctx: &mut Ctx<Self>) {
        if self.order_timer {
            return;
        }
        let Some(since) = self.sign_in.parked_since() else {
            return;
        };
        let wait = self.sign_in.config().reply_order_wait_s - (mono_s() - since);
        self.order_timer = true;
        ctx.schedule_after(
            Duration::from_secs_f64(wait.clamp(0.001, 3600.0)),
            LinkMsg::OrderDue,
        );
    }

    fn arm_stats(&mut self, ctx: &mut Ctx<Self>) {
        if self.stats.since.is_none() {
            self.stats.since = Some(ctx.now());
        }
        if !self.stats_timer && !self.cfg.stats_interval.is_zero() {
            self.stats_timer = true;
            ctx.schedule_after(self.cfg.stats_interval, LinkMsg::StatsDue);
        }
    }
}

impl Actor for LinkActor {
    type Msg = LinkMsg;

    fn started(&mut self, ctx: &mut Ctx<Self>) {
        let Some(addr) = ctx.addr() else {
            ctx.stop();
            return;
        };
        let handle = LinkHandle {
            shared: self.shared.clone(),
            addr,
        };
        self.directory.link_opened(&handle);
        let _ = self.shared.directory.set(self.directory.clone());
        self.handle = Some(handle);
    }

    fn handle(&mut self, msg: LinkMsg, ctx: &mut Ctx<Self>) {
        match msg {
            LinkMsg::Frame(frame, arrived) => {
                let start = ctx.now();
                let wait = start.saturating_duration_since(arrived).as_secs_f64();
                let depth = self.handle.as_ref().map_or(0, |h| h.addr.depth());
                let t0 = std::time::Instant::now();
                let outs = {
                    let creds = SharedCredentials(&self.signon);
                    self.sign_in
                        .on_frame(&frame, &creds, &mut OsEntropy, mono_s())
                };
                self.outputs(outs, arrived);
                let took = t0.elapsed().as_secs_f64();
                self.arm_stats(ctx);
                let st = &mut self.stats;
                st.frames += 1;
                st.frame_s += took;
                st.frame_max_s = st.frame_max_s.max(took);
                st.wait_max_s = st.wait_max_s.max(wait);
                st.buffered_max = st.buffered_max.max(depth + 1);
            }
            LinkMsg::Respond { req, outs, source } => {
                let outs = self.sign_in.respond(&req, &outs, source, mono_s());
                self.outputs(outs, ctx.now());
                self.arm_order(ctx);
                self.arm_stats(ctx);
            }
            LinkMsg::Push(out) => {
                let frame = self.sign_in.seal(&out);
                self.write_frame(frame);
                self.arm_stats(ctx);
            }
            LinkMsg::StatsDue => {
                self.stats_timer = false;
                self.stats_line(ctx.now());
            }
            LinkMsg::OrderDue => {
                self.order_timer = false;
                let outs = self.sign_in.release_overdue(mono_s());
                self.outputs(outs, ctx.now());
                self.arm_order(ctx);
                self.arm_stats(ctx);
            }
        }
    }

    fn stopped(&mut self, why: &Exit) {
        let reason = match why {
            Exit::Killed(r) => r.clone(),
            other => other.to_string(),
        };
        self.shared.close(&reason);
        self.stats_line(Instant::now());
        if let Some(h) = self.handle.take() {
            if self.opened {
                self.router.link_closed(&h, &reason);
            }
            self.directory.link_closed(h.id());
        }
    }
}

/// The reader loop of one BAP link (runs on the connection's task). `initial`: bytes already read while sniffing.
/// -> the reason it stopped.
pub async fn read_loop<R: AsyncRead + Unpin>(
    mut rd: R,
    initial: Vec<u8>,
    handle: LinkHandle,
    idle_timeout: Duration,
    log: Logger,
    frame_log: bool,
) -> String {
    let shared = handle.shared.clone();
    let mut dec = BapDecoder::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut pending = initial;
    loop {
        if !pending.is_empty() {
            dec.push(&pending);
            pending.clear();
            let arrived = Instant::now();
            while let Some(d) = dec.next_frame() {
                let frame = match d {
                    Decoded::Frame(f) => f,
                    Decoded::Desync { error, head } => {
                        log.write(
                            "bap_desync",
                            fields![
                                ("conn", &*shared.conn),
                                ("error", error.to_string()),
                                ("head", crate::log::hex(&head))
                            ],
                        );
                        return format!("bap desync: {error}");
                    }
                };
                if frame_log {
                    let mut f: Fields = fields![
                        ("conn", &*shared.conn),
                        ("dir", "c2s"),
                        ("frame_type", frame.frame_type),
                        ("length", frame.payload.len()),
                        ("encrypted", frame.frame_type == 1)
                    ];
                    if frame.frame_type != 1 && frame.payload.len() >= 6 {
                        let m = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
                        let id = u32::from_be_bytes([
                            frame.payload[2],
                            frame.payload[3],
                            frame.payload[4],
                            frame.payload[5],
                        ]);
                        f.push(("msg".into(), Value::from(m)));
                        f.push(("id".into(), Value::from(id)));
                        f.push((
                            "msg_name".into(),
                            message_name(m).map_or(Value::Null, Value::from),
                        ));
                    }
                    f.push(("body".into(), log.blob(&frame.payload)));
                    log.write("bap_frame", f);
                }
                match handle.addr.try_send(LinkMsg::Frame(frame, arrived)) {
                    Ok(()) => {}
                    Err(SendError::Full(_)) => {
                        log.write(
                            "bap_link_full",
                            fields![
                                ("conn", &*shared.conn),
                                ("capacity", handle.addr.capacity()),
                                ("policy", "close: the link actor fell behind its client")
                            ],
                        );
                        return "link mailbox full".into();
                    }
                    Err(SendError::Closed(_)) => {
                        return shared.reason().unwrap_or_else(|| "link actor ended".into())
                    }
                }
            }
        }
        let n = tokio::select! {
            biased;
            _ = shared.cancel.cancelled() => return shared.reason().unwrap_or_else(|| "closed".into()),
            r = tokio::time::timeout(idle_timeout, rd.read(&mut buf)) => match r {
                Err(_) => return "idle timeout".into(),
                Ok(Err(e)) => return format!("socket error: {e}"),
                Ok(Ok(0)) => return "peer closed".into(),
                Ok(Ok(n)) => n,
            },
        };
        shared.rx_bytes.fetch_add(n as u64, Relaxed);
        pending.extend_from_slice(&buf[..n]);
    }
}

/// The writer task of one link: the only writer of the socket. Batches whatever is queued into one write.
pub async fn write_loop<W: AsyncWrite + Unpin>(
    mut wr: W,
    mut rx: mpsc::Receiver<Bytes>,
    shared: Arc<LinkShared>,
) {
    let mut batch: Vec<u8> = Vec::with_capacity(64 * 1024);
    loop {
        let first = tokio::select! {
            biased;
            _ = shared.cancel.cancelled() => break,
            f = rx.recv() => match f { Some(f) => f, None => break },
        };
        batch.clear();
        batch.extend_from_slice(&first);
        while batch.len() < 256 * 1024 {
            match rx.try_recv() {
                Ok(more) => batch.extend_from_slice(&more),
                Err(_) => break,
            }
        }
        let res = tokio::select! {
            biased;
            _ = shared.cancel.cancelled() => break,
            r = wr.write_all(&batch) => r,
        };
        match res {
            Ok(()) => {
                shared.tx_bytes.fetch_add(batch.len() as u64, Relaxed);
            }
            Err(e) => {
                shared.close(&format!("send failed: {e}"));
                break;
            }
        }
    }
    let _ = wr.shutdown().await;
}
