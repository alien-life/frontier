//! The seams wave-2 services implement. The shell owns sockets, framing, sessions, queues and logs; a service gets decoded
//! messages and a handle to answer through, and must never block the caller (hand work to its own actor with `try_send`).
//!
//! | trait | called by | for |
//! |---|---|---|
//! | [`Router`] | each BAP link's actor, in arrival order | signed-in client messages (WorldServer, activity host, BAP control) |
//! | [`HttpService`] | the HTTP connection task | sign-on, Demonware auth, content manifest |
//! | [`RawService`] | the raw connection task | the Demonware lobby (port 3074) and anything else not HTTP / BAP |
//! | [`NoticeRouter`] | each notice connection's reader | Xenia's notice-client lines (hello handled by the shell) |

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;

use crate::fields;
use crate::link::LinkHandle;
use crate::log::{Fields, Logger};
use crate::notice::NoticeConn;
use crate::wire::{BapMessage, Note, ReplySource, SignonRef};
pub use frontier_connect::http::{HttpRequest, HttpResponse};

/// Routes a signed-in link's client messages. One call per message, in arrival order, on that link's actor: a slow
/// `route` delays only that link.
pub trait Router: Send + Sync + 'static {
    /// The link's session is established (after sign-in); `link` can be kept to send to it later.
    fn link_opened(&self, _link: &LinkHandle) {}
    /// One client message.
    fn route(&self, link: &LinkHandle, msg: BapMessage);
    /// The link is gone (its handle's sends fail from now on).
    fn link_closed(&self, _link: &LinkHandle, _why: &str) {}
}

/// One service behind [`TypeRouter`]: the same calls, for the message types it was registered for.
pub trait Service: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn link_opened(&self, _link: &LinkHandle) {}
    fn handle(&self, link: &LinkHandle, msg: BapMessage);
    fn link_closed(&self, _link: &LinkHandle, _why: &str) {}
}

/// Routing by BAP message type (bap.py MESSAGE_NAMES): 10 `c->ws req` -> the WorldServer (PlayerActor), 6 / 8 `c->ah` ->
/// the activity instance, 3 / 12 / 14 / 18 / 250 -> BAP control, ... Types nobody registered go to [`StubService`], which
/// logs them as the Python logs an unanswered frame (`unmatched`) and drops them.
pub struct TypeRouter {
    by_type: HashMap<u16, Arc<dyn Service>>,
    services: Vec<Arc<dyn Service>>,
    fallback: Arc<dyn Service>,
}

impl TypeRouter {
    pub fn new(fallback: Arc<dyn Service>) -> Self {
        TypeRouter {
            by_type: HashMap::new(),
            services: Vec::new(),
            fallback,
        }
    }
    /// `service` gets every message of the listed types (a later registration of a type replaces the earlier one).
    pub fn register(mut self, types: &[u16], service: Arc<dyn Service>) -> Self {
        for t in types {
            self.by_type.insert(*t, service.clone());
        }
        if !self.services.iter().any(|s| Arc::ptr_eq(s, &service)) {
            self.services.push(service);
        }
        self
    }
}

impl Router for TypeRouter {
    fn link_opened(&self, link: &LinkHandle) {
        for s in &self.services {
            s.link_opened(link);
        }
    }
    fn route(&self, link: &LinkHandle, msg: BapMessage) {
        match self.by_type.get(&msg.msg()) {
            Some(s) => s.handle(link, msg),
            None => self.fallback.handle(link, msg),
        }
    }
    fn link_closed(&self, link: &LinkHandle, why: &str) {
        for s in &self.services {
            s.link_closed(link, why);
        }
    }
}

/// The destination of services that do not exist yet: the Python's `default_reply` silence (handlers/bap.py `_answer`):
/// the request is answered with nothing through the link's reply-order rule (a `bap_reply` note, mode "silence"; a request
/// left unanswered holds later replies, as the client requires), plus the core's `unmatched` line.
pub struct StubService {
    log: Logger,
}

impl StubService {
    pub fn new(log: Logger) -> Self {
        StubService { log }
    }
}

impl Service for StubService {
    fn name(&self) -> &str {
        "stub"
    }
    fn handle(&self, link: &LinkHandle, msg: BapMessage) {
        self.log.write(
            "unmatched",
            fields![
                ("conn", link.conn()),
                ("transport", "tcp"),
                ("proto", "bap"),
                ("msg", msg.msg()),
                ("size", msg.payload().len() + 6)
            ],
        );
        let _ = link.respond(&msg, Vec::new(), ReplySource::Unanswered);
    }
}

/// Who sent an HTTP request (the request itself is W1's parsed [`HttpRequest`]).
#[derive(Debug, Clone)]
pub struct HttpCtx {
    pub conn: Arc<str>,
    pub tls: bool,
    /// the request's host: the Host header without its port, else the preamble's host (server.py `req.host`)
    pub host: String,
    /// the preamble's host (the conn's host, the `http_request` line's `conn_host`)
    pub conn_host: String,
    pub orig_ip: String,
    pub orig_port: u16,
    pub identity: Option<Arc<str>>,
}

/// What the connection does with a reply (rules.py decisions: a response spec, "silence", "close"; server.py `raw_hex`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HttpAction {
    #[default]
    Respond,
    /// send nothing, keep reading (an `http_response` line with action "silence")
    Silence,
    /// close the connection ("closed by rule")
    Close,
    /// these bytes as they are (a spec's `raw_hex`)
    Raw(Vec<u8>),
}

/// A service's answer: W1's [`HttpResponse`], the rule name for the `http_response` line, and its log notes.
#[derive(Debug, Clone)]
pub struct HttpReply {
    pub resp: HttpResponse,
    pub rule: Option<String>,
    pub notes: Vec<Note>,
    pub action: HttpAction,
    /// a spec's `delay_ms` (rules.py `apply_delay`, at most 60 s); the service waits it out before answering
    pub delay: Option<std::time::Duration>,
}

impl HttpReply {
    pub fn new(resp: HttpResponse) -> Self {
        HttpReply {
            resp,
            rule: None,
            notes: Vec::new(),
            action: HttpAction::Respond,
            delay: None,
        }
    }
    /// A silence / close decision of rule `rule` ("" = the table's default).
    pub fn action(action: HttpAction, rule: &str) -> Self {
        let mut r = HttpReply::new(HttpResponse::not_found());
        r.action = action;
        r.rule = (!rule.is_empty()).then(|| rule.to_string());
        r
    }
    pub fn without_rule(mut self) -> Self {
        self.rule = None;
        self
    }
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// HTTP requests (W1's `http::route` + sign-on / Demonware auth / manifest functions, wrapped by a wave-2 service; the
/// sign-on path writes each token's keys into the shared [`crate::wire::SignonRef`] the BAP links read).
pub trait HttpService: Send + Sync + 'static {
    fn handle(&self, ctx: HttpCtx, req: HttpRequest) -> BoxFuture<HttpReply>;
}

/// rules.json `defaults.http`: 404, text/plain, empty.
pub struct NotFoundHttp;
impl HttpService for NotFoundHttp {
    fn handle(&self, _ctx: HttpCtx, _req: HttpRequest) -> BoxFuture<HttpReply> {
        Box::pin(async { HttpReply::new(HttpResponse::not_found()) })
    }
}

/// What a raw session tells its connection.
#[derive(Debug, Clone)]
pub enum RawAction {
    Send(Vec<u8>),
    /// bytes sent on behalf of a rule (the `tcp_send` line's `rule`)
    SendRule(Vec<u8>, String),
    /// a `handler` line (the Python's `req.log(note, ...)`)
    Note(String, Fields),
    /// a W1 note as a `handler` line
    NoteW1(frontier_connect::Note),
    /// a server line of its own (`unmatched`, ...): event name + fields (the connection adds `conn` first)
    Log(String, Fields),
    Close(String),
}

/// Actions a raw session produces later (timers, other links): the connection writes them in order with the immediate
/// ones. Never waits: a full queue (`RAW_SINK_CAPACITY`) closes the connection.
#[derive(Clone)]
pub struct RawSink {
    tx: tokio::sync::mpsc::Sender<RawAction>,
    overflow: Arc<std::sync::atomic::AtomicBool>,
}

pub const RAW_SINK_CAPACITY: usize = 1024;

/// The connection's end of a [`RawSink`].
pub struct RawSinkRx {
    pub rx: tokio::sync::mpsc::Receiver<RawAction>,
    overflow: Arc<std::sync::atomic::AtomicBool>,
}

impl RawSinkRx {
    /// A send found the queue full: the connection must close.
    pub fn overflowed(&self) -> bool {
        self.overflow.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl RawSink {
    pub fn channel() -> (RawSink, RawSinkRx) {
        let (tx, rx) = tokio::sync::mpsc::channel(RAW_SINK_CAPACITY);
        let overflow = Arc::new(std::sync::atomic::AtomicBool::new(false));
        (
            RawSink {
                tx,
                overflow: overflow.clone(),
            },
            RawSinkRx { rx, overflow },
        )
    }
    /// false: the connection is gone or not keeping up (it is then closed)
    pub fn send(&self, a: RawAction) -> bool {
        match self.tx.try_send(a) {
            Ok(()) => true,
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                self.overflow
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                false
            }
            Err(_) => false,
        }
    }
}

/// Who a raw stream is (for the session's own bookkeeping).
#[derive(Debug, Clone)]
pub struct ConnInfo {
    pub conn: Arc<str>,
    pub peer: String,
    pub orig_ip: String,
    pub orig_port: u16,
    pub host: String,
    pub identity: Option<Arc<str>>,
}

/// One raw stream's protocol state (the Demonware lobby: W1's lobby session). Synchronous: bytes in, actions out.
pub trait RawSession: Send + 'static {
    fn on_data(&mut self, data: &[u8]) -> Vec<RawAction>;
    fn on_close(&mut self, _why: &str) {}
}

pub trait RawService: Send + Sync + 'static {
    /// A new raw stream; `sink` carries the session's later actions.
    fn open(&self, conn: &ConnInfo, sink: RawSink) -> Box<dyn RawSession>;
}

/// rules.py DEFAULTS["tcp"] = "silence": read and drop.
pub struct SilentRaw;
struct SilentSession;
impl RawSession for SilentSession {
    fn on_data(&mut self, _data: &[u8]) -> Vec<RawAction> {
        Vec::new()
    }
}
impl RawService for SilentRaw {
    fn open(&self, _conn: &ConnInfo, _sink: RawSink) -> Box<dyn RawSession> {
        Box::new(SilentSession)
    }
}

/// Xenia notice-client lines after the shell handled the identity line and the hello (handlers/notice_x360.py `_line`:
/// `reply`, `event`, `admin` lines). Called on the connection's reader: must not block.
pub trait NoticeRouter: Send + Sync + 'static {
    fn on_line(&self, conn: &NoticeConn, msg: Value);
    fn on_hello(&self, _conn: &NoticeConn) {}
    fn on_close(&self, _conn: &NoticeConn) {}
}

pub struct IgnoreNotice;
impl NoticeRouter for IgnoreNotice {
    fn on_line(&self, _conn: &NoticeConn, _msg: Value) {}
}

/// Everything the shell plugs in. `Services::stubs(log)` = the Python's defaults (404, silence, unmatched).
#[derive(Clone)]
pub struct Services {
    pub router: Arc<dyn Router>,
    pub http: Arc<dyn HttpService>,
    pub raw: Arc<dyn RawService>,
    pub notice: Arc<dyn NoticeRouter>,
    /// Sign-on token -> envelope keys: written by the HTTP sign-on, read by every link's hello.
    pub signon: SignonRef,
}

impl Services {
    pub fn stubs(log: &Logger) -> Services {
        Services {
            router: Arc::new(TypeRouter::new(Arc::new(StubService::new(log.clone())))),
            http: Arc::new(NotFoundHttp),
            raw: Arc::new(SilentRaw),
            notice: Arc::new(IgnoreNotice),
            signon: crate::wire::new_signon_ref(),
        }
    }
}
