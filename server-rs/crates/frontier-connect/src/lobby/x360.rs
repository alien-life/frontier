//! The 360's lobby link: plaintext LSG framing (XeniaDestiny/server/handlers/lobby_x360.py; FINDINGS X73).
//!
//! ```text
//! C->S  client header   8 B   u32le 200 | u32le max receive size        (0x8307C978)
//! then  frames                u32le length | u8 encrypt flag | u8 message type | body     (length 0 = keep-alive)
//! C->S  type 7          LSG hello (bit buffer with the auth ticket)
//! S->C  type 4          LSG connection id: 0a <u64le>                  (sent right after the client header)
//! S->C  type 1          lobby task reply (tasks.rs)
//! ```
//! The client accepts encrypt flag 0 only (on the 360 the transport security is XNet's). A client task frame's type byte is
//! the task's service byte (or 0x86, the PS3 inner "client task" type, followed by the task).
//!
//! Matchmaking (service 0x8A) goes through the [`MatchDirectory`] the caller owns: create (1) remembers, update (2)
//! advertises, delete (3) forgets, find (5) answers with other consoles' sessions (`find_sessions = "others"`). A find may
//! have to wait for an older session's advert (ST-6 `find_wait`): the link then returns [`LobbyOutput::FindWait`] and holds
//! every later frame until [`LobbyX360Link::retry_find`] answers it.

use serde_json::Value;

use super::directory::{
    FindConfig, FindFilters, FindStep, MatchDirectory, MatchSession, Remembered,
};
use super::tasks::{
    parse_task, reply_for, typed_blob, ReplyEntry, ReplyMode, ReplySpec, Task, MSG_TASK_REPLY,
    SERVICE_MATCHMAKING, TASK_CREATE_SESSION, TASK_DELETE_SESSION, TASK_FIND_SESSIONS,
    TASK_UPDATE_SESSION,
};
use super::{HELLO_MAGIC, MAX_FRAME};
use crate::note::{blob, opt, Note};

pub const T_TASK_REPLY: u8 = 1;
pub const T_CONNECTION_ID: u8 = 4;
pub const T_LSG_HELLO: u8 = 7;
pub const T_PS3_CLIENT_TASK: u8 = 0x86;

/// When the type-4 connection-id frame goes out (`send_connection_id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SendConnectionId {
    /// right after the 8-byte client header (the default)
    #[default]
    Header,
    /// after the type-7 LSG hello
    Hello,
    Never,
}

/// The `demonware-lobby` rule settings the 360 link reads (lobby.py DEFAULTS overlaid with lobby_x360.py DEFAULTS_X360).
#[derive(Debug, Clone, PartialEq)]
pub struct X360Config {
    pub connection_id: u64,
    pub send_connection_id: SendConnectionId,
    pub keepalive_reply: bool,
    pub default_reply: ReplySpec,
    pub replies: Vec<ReplyEntry>,
    /// task 1 is answered with one result, an 8-byte session id
    pub session_id_reply: bool,
    /// a fixed session id instead of 05 00 .. <n per link>. (`session_ids = "global"` is not read on this path: the
    /// Python's 360 handler numbers per link whatever the setting says, NOTES_W1.)
    pub session_id: Option<Vec<u8>>,
    pub find: FindConfig,
    pub max_log_bytes: usize,
}

impl Default for X360Config {
    fn default() -> Self {
        Self {
            connection_id: 1,
            send_connection_id: SendConnectionId::Header,
            keepalive_reply: true,
            default_reply: ReplySpec::new(ReplyMode::EmptySuccess),
            replies: Vec::new(),
            session_id_reply: true,
            session_id: None,
            find: FindConfig::default(),
            max_log_bytes: 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum LobbyOutput {
    Send(Vec<u8>),
    Note(Note),
    /// a find waits for an advert: call [`LobbyX360Link::retry_find`] after [`super::FIND_POLL`] seconds
    FindWait,
    /// ST-8 C/D (drop_rejoin_x360 `on_find`): a find of `owner` was answered with these sessions
    Found {
        owner: String,
        sessions: Vec<MatchSession>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Header,
    Ready,
    Dead,
}

#[derive(Debug, Clone)]
struct PendingFind {
    n: u64,
    task: Task,
    started: f64,
}

/// A 360 lobby link (lobby_x360.py `Session`).
#[derive(Debug)]
pub struct LobbyX360Link {
    buf: Vec<u8>,
    phase: Phase,
    sent_conn_id: bool,
    transaction: u64,
    sessions: u64,
    frames: u64,
    /// the server's connection id of this link (the directory's `conn`)
    pub conn: String,
    pub peer: Option<String>,
    /// the player (gateway identity, upper-case XUID) of this link
    pub owner: Option<String>,
    pending: Option<PendingFind>,
    opened: bool,
}

fn frame(msg_type: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + body.len());
    out.extend_from_slice(&((body.len() + 2) as u32).to_le_bytes());
    out.push(0);
    out.push(msg_type);
    out.extend_from_slice(body);
    out
}

/// lobby_x360.py `connection_id_frame`.
pub fn connection_id_frame(conn_id: u64) -> Vec<u8> {
    let mut b = vec![0x0A];
    b.extend_from_slice(&conn_id.to_le_bytes());
    frame(T_CONNECTION_ID, &b)
}

impl LobbyX360Link {
    pub fn new(conn: impl Into<String>, peer: Option<String>, owner: Option<String>) -> Self {
        Self {
            buf: Vec::new(),
            phase: Phase::Header,
            sent_conn_id: false,
            transaction: 0,
            sessions: 0,
            frames: 0,
            conn: conn.into(),
            peer,
            owner: owner.map(|o| o.to_uppercase()),
            pending: None,
            opened: false,
        }
    }

    pub fn is_dead(&self) -> bool {
        self.phase == Phase::Dead
    }

    /// A find is waiting for [`Self::retry_find`].
    pub fn find_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Received bytes. The first call is the link's first data (the Python's `new_link`: DC1 forgets the player's older
    /// links' sessions).
    pub fn feed(
        &mut self,
        data: &[u8],
        cfg: &X360Config,
        dir: &mut MatchDirectory,
        filters: &FindFilters<'_>,
        now: f64,
    ) -> Vec<LobbyOutput> {
        let mut out = Vec::new();
        if !self.opened {
            self.opened = true;
            if let Some(owner) = self
                .owner
                .clone()
                .filter(|_| cfg.find.forget_dead && cfg.find.others)
            {
                let gone = dir.forget_owner(&owner, &self.conn);
                if !gone.is_empty() {
                    let sessions: Vec<Value> = gone
                        .iter()
                        .map(|(c, s)| serde_json::json!({"conn": c, "session_id": s}))
                        .collect();
                    out.push(LobbyOutput::Note(
                        Note::new("dw_lobby_x360_forgotten")
                            .with("why", "the player opened a new lobby link: the older links' sessions are a dead console's")
                            .with("player", owner)
                            .with("sessions", Value::from(sessions)),
                    ));
                }
            }
        }
        if self.phase == Phase::Dead {
            return out;
        }
        self.buf.extend_from_slice(data);
        if self.pending.is_none() {
            self.process(cfg, dir, filters, now, &mut out);
        }
        out
    }

    /// Answers a waiting find (after [`LobbyOutput::FindWait`]) and goes on with the frames that came meanwhile.
    pub fn retry_find(
        &mut self,
        cfg: &X360Config,
        dir: &mut MatchDirectory,
        filters: &FindFilters<'_>,
        now: f64,
    ) -> Vec<LobbyOutput> {
        let mut out = Vec::new();
        let Some(p) = self.pending.take() else {
            return out;
        };
        if self.answer_find(p, cfg, dir, filters, now, &mut out) {
            self.process(cfg, dir, filters, now, &mut out);
        }
        out
    }

    /// DC1: the link closed: its sessions go (lobby_x360.py `_on_close`).
    pub fn close(&mut self, cfg: &X360Config, dir: &mut MatchDirectory) -> Vec<LobbyOutput> {
        self.pending = None;
        if !cfg.find.forget_dead {
            return Vec::new();
        }
        let gone = dir.forget_conn(&self.conn);
        self.phase = Phase::Dead;
        vec![LobbyOutput::Note(
            Note::new("dw_lobby_x360_closed")
                .with(
                    "sessions",
                    if gone.is_empty() {
                        Value::Null
                    } else {
                        Value::from(gone)
                    },
                )
                .with("player", opt(self.owner.clone()))
                .with(
                    "hint",
                    "DC1: a closed lobby link's sessions are not offered to searches any more",
                ),
        )]
    }

    fn process(
        &mut self,
        cfg: &X360Config,
        dir: &mut MatchDirectory,
        filters: &FindFilters<'_>,
        now: f64,
        out: &mut Vec<LobbyOutput>,
    ) {
        loop {
            if self.pending.is_some() {
                return;
            }
            if self.phase == Phase::Header {
                if self.buf.len() < 8 {
                    return;
                }
                let magic =
                    u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]);
                let max_recv =
                    u32::from_le_bytes([self.buf[4], self.buf[5], self.buf[6], self.buf[7]]);
                self.buf.drain(..8);
                self.phase = Phase::Ready;
                out.push(LobbyOutput::Note(
                    Note::new("dw_lobby_x360_header")
                        .with("magic", magic)
                        .with("max_receive", max_recv)
                        .with("ok", magic == HELLO_MAGIC),
                ));
                if cfg.send_connection_id == SendConnectionId::Header {
                    self.send_conn_id(cfg, out);
                }
                continue;
            }
            if self.phase == Phase::Dead || self.buf.len() < 4 {
                return;
            }
            let size =
                u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
            if size == 0 {
                self.buf.drain(..4);
                out.push(LobbyOutput::Note(
                    Note::new("dw_lobby_x360_keepalive").with("answered", cfg.keepalive_reply),
                ));
                if cfg.keepalive_reply {
                    out.push(LobbyOutput::Send(vec![0, 0, 0, 0]));
                }
                continue;
            }
            if size > MAX_FRAME {
                out.push(LobbyOutput::Note(
                    Note::new("dw_lobby_x360_desync")
                        .with("length", size)
                        .with("head", crate::hex(&self.buf[..self.buf.len().min(32)])),
                ));
                self.buf.clear();
                self.phase = Phase::Dead;
                return;
            }
            if self.buf.len() < 4 + size {
                return;
            }
            let body: Vec<u8> = self.buf[4..4 + size].to_vec();
            self.buf.drain(..4 + size);
            self.on_frame(&body, cfg, dir, filters, now, out);
        }
    }

    fn send_conn_id(&mut self, cfg: &X360Config, out: &mut Vec<LobbyOutput>) {
        if self.sent_conn_id {
            return;
        }
        self.sent_conn_id = true;
        let f = connection_id_frame(cfg.connection_id);
        out.push(LobbyOutput::Note(
            Note::new("dw_lobby_x360_connection_id")
                .with("connection_id", cfg.connection_id)
                .with("raw", crate::hex(&f)),
        ));
        out.push(LobbyOutput::Send(f));
    }

    fn on_frame(
        &mut self,
        body: &[u8],
        cfg: &X360Config,
        dir: &mut MatchDirectory,
        filters: &FindFilters<'_>,
        now: f64,
        out: &mut Vec<LobbyOutput>,
    ) {
        self.frames += 1;
        let limit = cfg.max_log_bytes;
        let enc = body[0];
        let kind = body.get(1).copied();
        let rest = body.get(2..).unwrap_or(&[]);
        if enc != 0 {
            out.push(LobbyOutput::Note(
                Note::new("dw_lobby_x360_frame")
                    .with("n", self.frames)
                    .with("enc", enc)
                    .with("hint", "encrypted frame: not expected from the 360 client")
                    .with("frame", blob(body, limit)),
            ));
            return;
        }
        if kind == Some(T_LSG_HELLO) {
            out.push(LobbyOutput::Note(
                Note::new("dw_lobby_x360_lsg_hello")
                    .with("n", self.frames)
                    .with("data", blob(rest, limit)),
            ));
            if cfg.send_connection_id == SendConnectionId::Hello {
                self.send_conn_id(cfg, out);
            }
            return;
        }
        let payload = if kind == Some(T_PS3_CLIENT_TASK) {
            rest
        } else {
            &body[1..]
        };
        let task = parse_task(payload);
        let mut note = Note::new("dw_lobby_x360_task")
            .with("n", self.frames)
            .with("type", opt(kind.map(|k| format!("0x{k:02x}"))))
            .with("payload", blob(payload, limit));
        for (k, v) in task.note_fields() {
            note = note.with(k, v);
        }
        out.push(LobbyOutput::Note(note));
        let (spec, source) = reply_for(&task, &cfg.replies, &cfg.default_reply);
        let is_default = matches!(source, super::tasks::ReplySource::Default);
        let kindst = (task.service, task.task);
        let mm = |t| (Some(SERVICE_MATCHMAKING), Some(t));
        if is_default && kindst == mm(TASK_FIND_SESSIONS) && cfg.find.others {
            let p = PendingFind {
                n: self.frames,
                task,
                started: now,
            };
            self.answer_find(p, cfg, dir, filters, now, out);
            return;
        }
        let mut spec = spec.clone();
        let mut source = source.label();
        let mut session_id = None;
        if is_default && kindst == mm(TASK_CREATE_SESSION) && cfg.session_id_reply {
            self.sessions += 1;
            let sid = cfg.session_id.clone().unwrap_or_else(|| {
                (0x0500_0000_0000_0000u64 | self.sessions)
                    .to_be_bytes()
                    .to_vec()
            });
            spec = ReplySpec::new(ReplyMode::Results {
                num_results: 1,
                total: None,
                results: typed_blob(&sid),
            });
            source = "builtin: create session".into();
            if cfg.find.others {
                match dir.remember(
                    &self.conn,
                    &sid,
                    &task,
                    self.peer.as_deref(),
                    self.owner.as_deref(),
                    now,
                ) {
                    // R1-2: the directory's bounds (never hit by a console: see directory::MAX_*)
                    Remembered::Stored { evicted } if !evicted.is_empty() => {
                        out.push(LobbyOutput::Note(
                            Note::new("dw_lobby_x360_session_evicted")
                                .with("session_id", crate::hex(&sid))
                                .with(
                                    "evicted",
                                    evicted
                                        .iter()
                                        .map(|(c, id)| format!("{c}/{id}"))
                                        .collect::<Vec<_>>(),
                                ),
                        ));
                    }
                    Remembered::Stored { .. } => {}
                    Remembered::Refused { record, info } => {
                        out.push(LobbyOutput::Note(
                            Note::new("dw_lobby_x360_session_refused")
                                .with("session_id", crate::hex(&sid))
                                .with("record_size", record)
                                .with("info_size", info),
                        ));
                    }
                }
            }
            session_id = Some(sid);
        } else if is_default && kindst == mm(TASK_DELETE_SESSION) && cfg.find.others {
            dir.forget_session(&self.conn, &task);
        } else if is_default && kindst == mm(TASK_UPDATE_SESSION) && cfg.find.others {
            if let Some(e) = dir.update(&self.conn, &task, now) {
                out.push(LobbyOutput::Note(
                    Note::new("dw_lobby_x360_session_advertised")
                        .with("session_id", crate::hex(&e.id))
                        .with("activity", opt(e.act)),
                ));
            }
        }
        let unverified = source == "default_reply";
        self.reply(
            &task,
            &spec,
            &source,
            session_id.as_deref(),
            unverified,
            cfg,
            out,
        );
    }

    /// One step of a find; -> true when it was answered (false: [`LobbyOutput::FindWait`] was pushed and the find is pending).
    fn answer_find(
        &mut self,
        p: PendingFind,
        cfg: &X360Config,
        dir: &mut MatchDirectory,
        filters: &FindFilters<'_>,
        now: f64,
        out: &mut Vec<LobbyOutput>,
    ) -> bool {
        let owner = if cfg.find.forget_dead {
            self.owner.clone()
        } else {
            None
        };
        let (found, waited) = match dir.find_step(
            &self.conn,
            &cfg.find,
            owner.as_deref(),
            filters,
            now,
            p.started,
        ) {
            FindStep::Wait => {
                self.pending = Some(p);
                out.push(LobbyOutput::FindWait);
                return false;
            }
            FindStep::Done { found, waited } => (found, waited),
        };
        let _ = p.n;
        let younger = dir.tiebreak_younger(&self.conn, &cfg.find);
        if !younger.is_empty() {
            let own = dir
                .own_latest(&self.conn)
                .map(|e| crate::hex(&e.id))
                .filter(|s| !s.is_empty());
            out.push(LobbyOutput::Note(
                Note::new("dw_lobby_x360_tiebreak")
                    .with("own", opt(own))
                    .with("younger", Value::from(younger))
                    .with("hint", "FR23-Q find_tiebreak: a searcher gets only sessions older than its own; the oldest hosts"),
            ));
        }
        if let (false, Some(o)) = (found.is_empty(), self.owner.clone()) {
            out.push(LobbyOutput::Found {
                owner: o,
                sessions: found.clone(),
            });
        }
        let (spec, source) = if !found.is_empty() {
            let results: Vec<u8> = found
                .iter()
                .flat_map(|e| e.result(cfg.find.layout))
                .collect();
            let layout = match cfg.find.layout {
                super::tasks::FindLayout::F531 => "f531",
                super::tasks::FindLayout::InfoBlob => "info_blob",
            };
            (
                ReplySpec::new(ReplyMode::Results { num_results: found.len() as u32, total: None, results }),
                format!(
                    "builtin: find sessions (others; layout {layout}; {} found, {} advertised; waited {:.1} s)",
                    found.len(),
                    found.iter().filter(|e| e.adv.is_some()).count(),
                    waited
                ),
            )
        } else if waited >= 0.25 {
            (
                cfg.default_reply.clone(),
                format!("default_reply (waited {waited:.1} s)"),
            )
        } else {
            (cfg.default_reply.clone(), "default_reply".to_string())
        };
        let unverified = source == "default_reply";
        self.reply(&p.task, &spec, &source, None, unverified, cfg, out);
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn reply(
        &mut self,
        task: &Task,
        spec: &ReplySpec,
        source: &str,
        session_id: Option<&[u8]>,
        unverified: bool,
        cfg: &X360Config,
        out: &mut Vec<LobbyOutput>,
    ) {
        if spec.mode == ReplyMode::Silence {
            out.push(LobbyOutput::Note(
                Note::new("dw_lobby_x360_reply")
                    .with("service", opt(task.service))
                    .with("task", opt(task.task))
                    .with("mode", "silence")
                    .with("source", source.to_string()),
            ));
            return;
        }
        self.transaction += 1;
        let msg_type = if spec.msg_type == 0 {
            MSG_TASK_REPLY
        } else {
            spec.msg_type
        };
        let body = spec.body(self.transaction, task.task);
        let f = frame(msg_type, &body);
        out.push(LobbyOutput::Note(
            Note::new("dw_lobby_x360_reply")
                .with("service", opt(task.service))
                .with("task", opt(task.task))
                .with("mode", spec.mode_name())
                .with("source", source.to_string())
                .with("msg_type", msg_type)
                .with("payload", blob(&body, cfg.max_log_bytes))
                .with("session_id", opt(session_id.map(crate::hex)))
                .with("unverified", unverified),
        ));
        out.push(LobbyOutput::Send(f));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sends(out: &[LobbyOutput]) -> Vec<Vec<u8>> {
        out.iter()
            .filter_map(|o| {
                if let LobbyOutput::Send(b) = o {
                    Some(b.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    #[test]
    fn header_keepalive_and_task() {
        let mut dir = MatchDirectory::new();
        let cfg = X360Config::default();
        let f = FindFilters::default();
        let mut l = LobbyX360Link::new("t1", None, Some("0009f10000000002".into()));
        let out = l.feed(b"\xc8\x00\x00\x00\x00\x00\x01\x00", &cfg, &mut dir, &f, 1.0);
        assert_eq!(
            sends(&out),
            vec![crate::unhex("0b00000000040a0100000000000000").unwrap()]
        );
        let out = l.feed(&[0, 0, 0, 0], &cfg, &mut dir, &f, 2.0);
        assert_eq!(sends(&out), vec![vec![0, 0, 0, 0]]);
        // a matchmaking create: 8a 03 01 ... -> one result, session id 05..01
        let body = [
            &[0u8, 0x8A, 0x03, 0x01][..],
            &typed_blob(&[0xA0; 36]),
            &typed_blob(&[1; 4]),
        ]
        .concat();
        let mut fr = ((body.len()) as u32).to_le_bytes().to_vec();
        fr.extend(&body);
        let out = l.feed(&fr, &cfg, &mut dir, &f, 3.0);
        let s = sends(&out);
        assert_eq!(s.len(), 1);
        assert!(crate::hex(&s[0]).ends_with("1308080000000500000000000001"));
    }

    #[test]
    fn desync_kills_the_link() {
        let mut dir = MatchDirectory::new();
        let cfg = X360Config::default();
        let mut l = LobbyX360Link::new("t1", None, None);
        let _ = l.feed(
            &[0xc8, 0, 0, 0, 0, 0, 1, 0, 0xff, 0xff, 0xff, 0x7f],
            &cfg,
            &mut dir,
            &FindFilters::default(),
            1.0,
        );
        assert!(l.is_dead());
        assert!(l
            .feed(b"more", &cfg, &mut dir, &FindFilters::default(), 2.0)
            .is_empty());
    }
}
