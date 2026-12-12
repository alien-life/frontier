//! Raw streams: the rule table's raw rules (server.py `_raw_event`) with the Demonware lobby (handlers/lobby_x360.py) over
//! W1's `LobbyX360Link`, and ONE lobby-directory actor that owns the matchmaking [`MatchDirectory`] and every lobby link's
//! state (NOTES_W1 W1-7: "links send it their bytes").
//!
//! Per raw stream ([`LobbyService::open`]), each chunk walks the enabled rules (as the Python decides per chunk):
//! - `demonware-lobby`'s handler lobby_x360.py takes the stream when its first bytes are (a prefix of) `c8 00 00 00`
//!   (lobby_x360.py `handle` returns None otherwise and the walk goes on); the chunk goes to the directory actor, which
//!   answers through the stream's [`RawSink`].
//! - a find that has to wait for an older session's advert (ST-6 `find_wait`, `LobbyOutput::FindWait`) is retried after
//!   `FIND_POLL` (0.25 s) by the actor's own timer; the link holds its later frames meanwhile (the Python's thread slept;
//!   here nothing else waits).
//! - a find answered with sessions (`LobbyOutput::Found`) goes to [`LobbyHooks::on_found`] (ST-8 drop_rejoin_x360's
//!   `on_find`; wave 3 implements it). DC1's `find_live_owner` and FR23-J's avoid list come from the same hooks.
//! - other handler rules are not ported (`handler_error`, the walk goes on); action rules close / stay silent; respond
//!   rules send their bytes. No rule: `unmatched` (server.py `_raw_loop`).
//!
//! The lobby idle rule (never closed for idleness while a BAP link is open) is the connection's (conn.rs `raw_loop`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use frontier_actor::{spawn, Actor, Addr, Ctx, MailboxOpts};
use frontier_connect::lobby::accepts;
use frontier_connect::lobby::directory::{
    Avoid, FindFilters, MatchDirectory, MatchSession, FIND_POLL,
};
use frontier_connect::lobby::x360::{LobbyOutput, LobbyX360Link, X360Config};
use frontier_connect::settings::lobby_x360_config;
use serde_json::Value;
use tokio::sync::watch;

use super::http::payload_bytes;
use super::paths::Paths;
use crate::config::{truthy, Settings};
use crate::fields;
use crate::log::Logger;
use crate::rules::{CompiledRules, MatchRequest};
use crate::services::{ConnInfo, RawAction, RawService, RawSession, RawSink};

/// What the rest of the server tells the lobby (all optional; the defaults are the Python's with no hook module loaded).
/// Called on the lobby-directory actor: must not block.
pub trait LobbyHooks: Send + Sync + 'static {
    /// ST-8 C/D (drop_rejoin_x360 `on_find`): `owner`'s find was answered with these sessions.
    fn on_found(&self, _owner: &str, _sessions: &[MatchSession]) {}
    /// DC1 `find_live_owner`: the gateway identities (upper case) of the live activity-host members; None = no filter.
    fn live_owners(&self) -> Option<HashSet<String>> {
        None
    }
    /// FR23-J: the searcher's join-watchdog avoid entry.
    fn avoid(&self, _owner: &str) -> Option<Avoid> {
        None
    }
}

pub struct NoLobbyHooks;
impl LobbyHooks for NoLobbyHooks {}

/// R1-2: the directory actor's mailbox in messages (was 65,536 raw chunks of up to 64 KiB = 4 GiB worst case).
pub const LOBBY_MAILBOX: usize = 16_384;
/// R1-2: raw bytes queued for the directory actor from all lobby links together; a link whose chunk would pass it is closed.
pub const LOBBY_INFLIGHT_MAX: usize = 32 << 20;
/// R1-2: raw bytes queued from one lobby link (a console's lobby frames are < 500 bytes; one frame may be up to MAX_FRAME
/// 1 MiB); a link whose chunk would pass it is closed.
pub const LOBBY_INFLIGHT_PER_CONN: usize = 2 << 20;

/// R1-2: the bytes queued for the directory actor, globally and per link. A chunk is counted when sent and released when
/// the actor has handled it.
#[derive(Clone)]
pub struct Inflight {
    global: Arc<AtomicUsize>,
    mine: Arc<AtomicUsize>,
    global_max: usize,
    mine_max: usize,
}

impl Inflight {
    pub fn new(global: Arc<AtomicUsize>, global_max: usize, mine_max: usize) -> Inflight {
        Inflight {
            global,
            mine: Arc::new(AtomicUsize::new(0)),
            global_max,
            mine_max,
        }
    }

    /// Counts `n` bytes in, or refuses (nothing counted) when either budget would be passed.
    pub fn try_take(&self, n: usize) -> bool {
        if self.mine.fetch_add(n, Ordering::AcqRel) + n > self.mine_max {
            self.mine.fetch_sub(n, Ordering::AcqRel);
            return false;
        }
        if self.global.fetch_add(n, Ordering::AcqRel) + n > self.global_max {
            self.global.fetch_sub(n, Ordering::AcqRel);
            self.mine.fetch_sub(n, Ordering::AcqRel);
            return false;
        }
        true
    }

    pub fn release(&self, n: usize) {
        self.mine.fetch_sub(n, Ordering::AcqRel);
        self.global.fetch_sub(n, Ordering::AcqRel);
    }

    /// Bytes queued from this link / from all links.
    pub fn queued(&self) -> (usize, usize) {
        (
            self.mine.load(Ordering::Acquire),
            self.global.load(Ordering::Acquire),
        )
    }
}

/// The lobby-directory actor's messages.
pub enum LobbyMsg {
    Open {
        conn: String,
        owner: Option<String>,
        peer: Option<String>,
        sink: RawSink,
    },
    Data {
        conn: String,
        data: Vec<u8>,
        cfg: Arc<X360Config>,
        rule: String,
        /// released when handled (R1-2)
        inflight: Inflight,
    },
    Retry {
        conn: String,
    },
    Close {
        conn: String,
    },
}

struct LinkEntry {
    link: LobbyX360Link,
    sink: RawSink,
    cfg: Arc<X360Config>,
    rule: String,
    retry_armed: bool,
}

/// ONE per process: the matchmaking sessions across the consoles' lobby links and the links' state.
pub struct LobbyDirectory {
    dir: MatchDirectory,
    links: HashMap<String, LinkEntry>,
    hooks: Arc<dyn LobbyHooks>,
    log: Logger,
    wall0: f64,
    mono0: tokio::time::Instant,
}

impl LobbyDirectory {
    pub fn new(hooks: Arc<dyn LobbyHooks>, log: Logger) -> LobbyDirectory {
        LobbyDirectory {
            dir: MatchDirectory::new(),
            links: HashMap::new(),
            hooks,
            log,
            wall0: SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64()),
            mono0: tokio::time::Instant::now(),
        }
    }

    /// Unix seconds on the runtime's clock (session create times and find waits are compared in it; a paused test clock
    /// moves it).
    fn now(&self) -> f64 {
        self.wall0 + self.mono0.elapsed().as_secs_f64()
    }

    fn outputs(&mut self, conn: &str, outs: Vec<LobbyOutput>, ctx: &mut Ctx<Self>) {
        let Some(e) = self.links.get_mut(conn) else {
            return;
        };
        for o in outs {
            match o {
                LobbyOutput::Send(b) => {
                    e.sink.send(RawAction::SendRule(b, e.rule.clone()));
                }
                LobbyOutput::Note(n) => {
                    e.sink.send(RawAction::NoteW1(n));
                }
                LobbyOutput::FindWait => {
                    if !e.retry_armed {
                        e.retry_armed = true;
                        ctx.schedule_after(
                            Duration::from_secs_f64(FIND_POLL),
                            LobbyMsg::Retry {
                                conn: conn.to_string(),
                            },
                        );
                    }
                }
                LobbyOutput::Found { owner, sessions } => self.hooks.on_found(&owner, &sessions),
            }
        }
    }

    fn filters_for(
        &self,
        cfg: &X360Config,
        owner: Option<&str>,
    ) -> (Option<HashSet<String>>, Option<Avoid>) {
        let live = if cfg.find.live_owner {
            self.hooks.live_owners()
        } else {
            None
        };
        (live, owner.and_then(|o| self.hooks.avoid(o)))
    }

    /// Matchmaking sessions known now (tests, admin).
    pub fn directory(&self) -> &MatchDirectory {
        &self.dir
    }
}

impl Actor for LobbyDirectory {
    type Msg = LobbyMsg;

    fn handle(&mut self, msg: LobbyMsg, ctx: &mut Ctx<Self>) {
        match msg {
            LobbyMsg::Open {
                conn,
                owner,
                peer,
                sink,
            } => {
                self.links.insert(
                    conn.clone(),
                    LinkEntry {
                        link: LobbyX360Link::new(conn, peer, owner),
                        sink,
                        cfg: Arc::new(X360Config::default()),
                        rule: String::new(),
                        retry_armed: false,
                    },
                );
            }
            LobbyMsg::Data {
                conn,
                data,
                cfg,
                rule,
                inflight,
            } => {
                inflight.release(data.len());
                let now = self.now();
                let Some(e) = self.links.get_mut(&conn) else {
                    return;
                };
                e.cfg = cfg.clone();
                e.rule = rule;
                let owner = e.link.owner.clone();
                let (live, avoid) = self.filters_for(&cfg, owner.as_deref());
                let f = FindFilters {
                    live_owners: live.as_ref(),
                    avoid: avoid.as_ref(),
                };
                let Some(e) = self.links.get_mut(&conn) else {
                    return;
                };
                let outs = e.link.feed(&data, &cfg, &mut self.dir, &f, now);
                self.outputs(&conn, outs, ctx);
            }
            LobbyMsg::Retry { conn } => {
                let now = self.now();
                let Some(e) = self.links.get_mut(&conn) else {
                    return;
                };
                e.retry_armed = false;
                let cfg = e.cfg.clone();
                let owner = e.link.owner.clone();
                let (live, avoid) = self.filters_for(&cfg, owner.as_deref());
                let f = FindFilters {
                    live_owners: live.as_ref(),
                    avoid: avoid.as_ref(),
                };
                let Some(e) = self.links.get_mut(&conn) else {
                    return;
                };
                let outs = e.link.retry_find(&cfg, &mut self.dir, &f, now);
                self.outputs(&conn, outs, ctx);
            }
            LobbyMsg::Close { conn } => {
                // the connection has ended: its sink is gone, so the close notes go to the log directly
                if let Some(mut e) = self.links.remove(&conn) {
                    for o in e.link.close(&e.cfg, &mut self.dir) {
                        if let LobbyOutput::Note(n) = o {
                            self.log.note_w1(&conn, n);
                        }
                    }
                }
            }
        }
    }
}

/// The RawService of the connect layer.
pub struct LobbyService {
    settings: watch::Receiver<Arc<Settings>>,
    rules: Arc<CompiledRules>,
    dir: Addr<LobbyDirectory>,
    log: Logger,
    inflight: Arc<AtomicUsize>,
}

impl LobbyService {
    /// Spawns the lobby-directory actor.
    pub fn new(
        settings: watch::Receiver<Arc<Settings>>,
        hooks: Arc<dyn LobbyHooks>,
        log: Logger,
    ) -> LobbyService {
        let (dir, _exit) = spawn(
            LobbyDirectory::new(hooks, log.clone()),
            MailboxOpts::new("lobby-directory", LOBBY_MAILBOX),
        );
        LobbyService {
            settings,
            rules: Arc::new(CompiledRules::default()),
            dir,
            log,
            inflight: Arc::new(AtomicUsize::new(0)),
        }
    }
    pub fn directory(&self) -> &Addr<LobbyDirectory> {
        &self.dir
    }
}

struct Session {
    info: ConnInfo,
    settings: watch::Receiver<Arc<Settings>>,
    rules: Arc<CompiledRules>,
    dir: Addr<LobbyDirectory>,
    log: Logger,
    sink: Option<RawSink>,
    lobby: bool,
    inflight: Inflight,
}

impl Session {
    fn handler_error(&self, rule: &str, handler: &str, error: &str) {
        self.log.write(
            "handler_error",
            fields![
                ("rule", rule),
                ("handler", handler),
                ("error", error),
                ("conn", &*self.info.conn)
            ],
        );
    }
}

impl RawSession for Session {
    fn on_data(&mut self, data: &[u8]) -> Vec<RawAction> {
        let s = self.settings.borrow().clone();
        let table = self.rules.get(&s);
        let mr = MatchRequest {
            event: "data",
            transport: "tcp",
            proto: "raw",
            tls: false,
            host: &self.info.host,
            ip: &self.info.orig_ip,
            port: self.info.orig_port,
            payload: data,
            ..Default::default()
        };
        for rule in table.matching(&mr) {
            if let Some(file) = rule.handler_file() {
                if file == "lobby_x360.py" && (self.lobby || accepts(data)) {
                    if !self.lobby {
                        self.lobby = true;
                        let Some(sink) = self.sink.take() else {
                            return Vec::new();
                        };
                        let opened = self.dir.try_send(LobbyMsg::Open {
                            conn: self.info.conn.to_string(),
                            owner: self.info.identity.as_deref().map(str::to_string),
                            peer: (!self.info.peer.is_empty()).then(|| self.info.peer.clone()),
                            sink,
                        });
                        if opened.is_err() {
                            return vec![RawAction::Close("lobby directory full".into())];
                        }
                    }
                    if !self.inflight.try_take(data.len()) {
                        let (mine, all) = self.inflight.queued();
                        self.log.write(
                            "lobby_backpressure",
                            fields![
                                ("conn", &*self.info.conn),
                                ("size", data.len()),
                                ("queued_conn", mine),
                                ("queued_all", all)
                            ],
                        );
                        return vec![RawAction::Close("lobby directory busy".into())];
                    }
                    let cfg = Arc::new(lobby_x360_config(&rule.rule.settings));
                    let n = data.len();
                    let sent = self.dir.try_send(LobbyMsg::Data {
                        conn: self.info.conn.to_string(),
                        data: data.to_vec(),
                        cfg,
                        rule: rule.rule.name.clone(),
                        inflight: self.inflight.clone(),
                    });
                    if sent.is_err() {
                        self.inflight.release(n);
                        return vec![RawAction::Close("lobby directory full".into())];
                    }
                    return Vec::new();
                }
                if file != "lobby_x360.py" {
                    self.handler_error(
                        &rule.rule.name,
                        rule.rule.handler.as_deref().unwrap_or(""),
                        &format!("handler {file} is not ported to frontier-server (rules.py would run it)"),
                    );
                }
                continue; // the handler declined (not a lobby link)
            }
            match rule.action() {
                Some("close") => return vec![RawAction::Close("closed by rule".into())],
                Some("silence") => return Vec::new(),
                _ => {}
            }
            let Some(spec) = rule.respond() else {
                return Vec::new();
            };
            return respond(spec, data, &rule.rule.name, &Paths::new(&s));
        }
        match table.default_for("tcp") {
            Value::String(a) if a == "close" => vec![RawAction::Close("closed by rule".into())],
            Value::String(_) => vec![RawAction::Log(
                "unmatched".into(),
                fields![("transport", "tcp"), ("size", data.len())],
            )],
            spec => respond(&spec, data, "", &Paths::new(&s)),
        }
    }

    fn on_close(&mut self, _why: &str) {
        if self.lobby {
            let _ = self.dir.try_send(LobbyMsg::Close {
                conn: self.info.conn.to_string(),
            });
        }
    }
}

/// server.py `_raw_event` for a response spec (or a list of them): payload (or the chunk itself with `echo`), then
/// `close`.
fn respond(spec: &Value, data: &[u8], rule: &str, paths: &Paths) -> Vec<RawAction> {
    let specs: Vec<&Value> = match spec {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    let mut out = Vec::new();
    for sp in specs {
        let Value::Object(o) = sp else { continue };
        let payload = if o.get("echo").is_some_and(truthy) {
            data.to_vec()
        } else {
            payload_bytes(o, paths)
        };
        if !payload.is_empty() {
            out.push(RawAction::SendRule(payload, rule.to_string()));
        }
        if o.get("close").is_some_and(truthy) {
            out.push(RawAction::Close("closed by rule".into()));
            break;
        }
    }
    out
}

impl RawService for LobbyService {
    fn open(&self, conn: &ConnInfo, sink: RawSink) -> Box<dyn RawSession> {
        Box::new(Session {
            info: conn.clone(),
            settings: self.settings.clone(),
            rules: self.rules.clone(),
            dir: self.dir.clone(),
            log: self.log.clone(),
            sink: Some(sink),
            lobby: false,
            inflight: Inflight::new(
                self.inflight.clone(),
                LOBBY_INFLIGHT_MAX,
                LOBBY_INFLIGHT_PER_CONN,
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R1-2: the bytes queued for the directory actor are bounded per link and in all; a refused chunk counts nothing,
    /// a handled one is released.
    #[test]
    fn inflight_budget() {
        let all = Arc::new(AtomicUsize::new(0));
        let a = Inflight::new(all.clone(), 100, 60);
        let b = Inflight::new(all.clone(), 100, 60);
        assert!(a.try_take(50));
        assert!(!a.try_take(20), "per link");
        assert_eq!(a.queued(), (50, 50));
        assert!(b.try_take(40));
        assert!(!b.try_take(20), "global");
        assert_eq!(b.queued(), (40, 90));
        a.release(50);
        assert!(b.try_take(20));
        assert_eq!(b.queued(), (60, 60));
    }
}
