//! The PS3 1.00 lobby, bdLobbyConnection protocol 210: handshake + record layer (destiny_re/server/handlers/lobby.py;
//! research/demonware_lobby.md; checked by running the client's own code, research/run_lobby_code.py). Little endian.
//!
//! ```text
//! C->S  hello             28 B   u32 200 | u32 200 | u32 210 | u32 210 | u32 0xffff | nonce[8]
//! S->C  server_header_ack 26 B   u32 22 | ab 81 | u32 protocol | u64 connection id | nonce[8]
//! C->S  client_auth              u32 len | ab 82 | bit buffer | client response[8]
//! S->C  server_auth_done  14 B   u32 10 | ab 83 | server response[8]
//! then records, both ways:       u32 len | ab 85 | u32 counter | iv[16] | AES-128-CBC(...) | mac[8]
//! ```
//! Keys: `h = SHA1(hello[8:28] | header_ack | client_auth[:-8])`, `prk = HMAC-SHA1(h, session key)`, RFC 5869 expand with
//! labels "CLIENTCHAL" (16 B: client / server response) and "BDDATA" (72 B: HMAC C->S, HMAC S->C, AES C->S, AES S->C). The
//! session key is bytes 97..120 of the server_ticket the client echoes (written there by the auth reply).

use serde_json::Value;

use super::directory::MatchDirectory;
use super::tasks::{
    parse_task, reply_for, typed_blob, FindLayout, ReplyEntry, ReplyMode, ReplySpec,
    MSG_TASK_REPLY, SERVICE_MATCHMAKING, TASK_CREATE_SESSION, TASK_DELETE_SESSION,
    TASK_FIND_SESSIONS,
};
use super::{HELLO_MAGIC, MAX_FRAME};
use crate::bap::crypto::{cbc_decrypt, cbc_encrypt, ct_eq, hmac_sha1};
use crate::note::{blob, opt, Note};
use crate::{hex, Entropy};

pub const FLAG: u8 = 0xAB;
pub const T_HEADER_ACK: u8 = 0x81;
pub const T_CLIENT_AUTH: u8 = 0x82;
pub const T_AUTH_DONE: u8 = 0x83;
pub const T_SERVER_ERROR: u8 = 0x84;
pub const T_RECORD: u8 = 0x85;
pub const INNER_CLIENT_TASK: u8 = 0x86;
pub const HELLO_SIZE: usize = 28;
pub const TICKET_SIZE: usize = 128;
pub const SESSION_KEY_OFFSET: usize = 97;
pub const SESSION_KEY_SIZE: usize = 24;

/// The derived keys (lobby.py `derive_keys`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LobbyKeys {
    pub client_response: [u8; 8],
    pub server_response: [u8; 8],
    pub mac_c2s: [u8; 20],
    pub mac_s2c: [u8; 20],
    pub aes_c2s: [u8; 16],
    pub aes_s2c: [u8; 16],
}

fn expand(prk: &[u8], label: &[u8], size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut block: Vec<u8> = Vec::new();
    let mut counter = 1u8;
    while out.len() < size {
        block = hmac_sha1(prk, &[&block, label, &[counter]]).to_vec();
        out.extend_from_slice(&block);
        counter = counter.wrapping_add(1);
    }
    out.truncate(size);
    out
}

/// lobby.py `derive_keys`. `hello` = the 28 bytes; `header_ack` / `client_auth` = whole frames including the length.
pub fn derive_keys(
    hello: &[u8],
    header_ack: &[u8],
    client_auth: &[u8],
    session_key: &[u8],
) -> LobbyKeys {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(hello.get(8..).unwrap_or(&[]));
    h.update(header_ack);
    h.update(&client_auth[..client_auth.len().saturating_sub(8)]);
    let h = h.finalize();
    let prk = hmac_sha1(&h, &[session_key]);
    let ch = expand(&prk, b"CLIENTCHAL", 16);
    let d = expand(&prk, b"BDDATA", 72);
    let a = |s: &[u8]| -> [u8; 8] { s.try_into().unwrap_or([0; 8]) };
    let b = |s: &[u8]| -> [u8; 20] { s.try_into().unwrap_or([0; 20]) };
    let c = |s: &[u8]| -> [u8; 16] { s.try_into().unwrap_or([0; 16]) };
    LobbyKeys {
        client_response: a(&ch[0..8]),
        server_response: a(&ch[8..16]),
        mac_c2s: b(&d[0..20]),
        mac_s2c: b(&d[20..40]),
        aes_c2s: c(&d[40..56]),
        aes_s2c: c(&d[56..72]),
    }
}

/// lobby.py `build_header_ack`.
pub fn build_header_ack(protocol: u32, connection_id: u64, nonce8: &[u8; 8]) -> Vec<u8> {
    let mut body = vec![FLAG, T_HEADER_ACK];
    body.extend_from_slice(&protocol.to_le_bytes());
    body.extend_from_slice(&connection_id.to_le_bytes());
    body.extend_from_slice(nonce8);
    [(body.len() as u32).to_le_bytes().to_vec(), body].concat()
}

/// lobby.py `build_auth_done`.
pub fn build_auth_done(response8: &[u8; 8]) -> Vec<u8> {
    let body = [&[FLAG, T_AUTH_DONE][..], response8].concat();
    [(body.len() as u32).to_le_bytes().to_vec(), body].concat()
}

/// lobby.py `build_server_error`.
pub fn build_server_error(code: u32) -> Vec<u8> {
    let body = [&[FLAG, T_SERVER_ERROR][..], &code.to_le_bytes()].concat();
    [(body.len() as u32).to_le_bytes().to_vec(), body].concat()
}

/// The decoded client_auth (lobby.py `parse_client_auth`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientAuth {
    pub first_byte: u64,
    pub typed: bool,
    pub title_id_type: Option<u64>,
    pub title_id: u64,
    pub iv_seed_type: Option<u64>,
    pub iv_seed: u64,
    pub server_ticket: Vec<u8>,
    pub response: [u8; 8],
    pub unused_bits: i64,
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Bits<'_> {
    fn read(&mut self, count: usize) -> Result<u64, String> {
        if self.pos + count > self.data.len() * 8 {
            return Err("bit buffer too short".into());
        }
        let mut v = 0u64;
        for i in 0..count {
            let bit = (self.data[(self.pos + i) >> 3] >> ((self.pos + i) & 7)) & 1;
            v |= (bit as u64) << i;
        }
        self.pos += count;
        Ok(v)
    }
}

pub fn parse_client_auth(frame: &[u8]) -> Result<ClientAuth, String> {
    if frame.len() < 4 + 2 + 8 || frame[4] != FLAG || frame[5] != T_CLIENT_AUTH {
        return Err("not a client_auth frame".into());
    }
    let data = &frame[6..frame.len() - 8];
    let mut bits = Bits { data, pos: 0 };
    let first_byte = bits.read(8)?;
    let typed = bits.read(1)? != 0;
    let mut types = [None, None];
    let mut vals = [0u64; 2];
    for i in 0..2 {
        if typed {
            types[i] = Some(bits.read(5)?);
        }
        vals[i] = bits.read(32)?;
    }
    let mut ticket = Vec::with_capacity(TICKET_SIZE);
    for _ in 0..TICKET_SIZE {
        ticket.push(bits.read(8)? as u8);
    }
    Ok(ClientAuth {
        first_byte,
        typed,
        title_id_type: types[0],
        title_id: vals[0],
        iv_seed_type: types[1],
        iv_seed: vals[1],
        server_ticket: ticket,
        response: frame[frame.len() - 8..]
            .try_into()
            .map_err(|_| "short".to_string())?,
        unused_bits: (data.len() * 8) as i64 - bits.pos as i64,
    })
}

/// lobby.py `seal`: one ab 85 record (also the layout of the client's records, inner type 0x86).
pub fn seal(
    aes_key: &[u8; 16],
    mac_key: &[u8; 20],
    counter: u32,
    msg_type: u8,
    payload: &[u8],
    iv: &[u8; 16],
) -> Vec<u8> {
    let mut plain = (payload.len() as u32).to_le_bytes().to_vec();
    plain.push(msg_type);
    plain.extend_from_slice(payload);
    plain.resize(plain.len().div_ceil(16) * 16, 0);
    let cipher = cbc_encrypt(aes_key, iv, &plain).unwrap_or_default();
    let mut body = vec![FLAG, T_RECORD];
    body.extend_from_slice(&counter.to_le_bytes());
    body.extend_from_slice(iv);
    body.extend_from_slice(&cipher);
    let mut frame = ((body.len() + 8) as u32).to_le_bytes().to_vec();
    frame.extend_from_slice(&body);
    let mac = hmac_sha1(mac_key, &[&frame]);
    frame.extend_from_slice(&mac[..8]);
    frame
}

/// A decoded record (lobby.py `unseal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub counter: u32,
    pub mac_ok: bool,
    pub msg_type: u8,
    pub payload: Vec<u8>,
    pub size_ok: bool,
    pub declared_size: u32,
}

/// lobby.py `unseal`: `frame` = the whole record including the length field.
pub fn unseal(aes_key: &[u8; 16], mac_key: &[u8; 20], frame: &[u8]) -> Result<Record, String> {
    if frame.len() < 4 + 2 + 4 + 16 + 16 + 8 || (frame.len() - 34) % 16 != 0 {
        return Err(format!("bad record size {}", frame.len()));
    }
    let counter = u32::from_le_bytes([frame[6], frame[7], frame[8], frame[9]]);
    let iv: [u8; 16] = frame[10..26].try_into().map_err(|_| "iv".to_string())?;
    let (cipher, mac) = (&frame[26..frame.len() - 8], &frame[frame.len() - 8..]);
    let mac_ok = ct_eq(&hmac_sha1(mac_key, &[&frame[..frame.len() - 8]])[..8], mac);
    let plain = cbc_decrypt(aes_key, &iv, cipher).ok_or("cipher")?;
    let size = u32::from_le_bytes([plain[0], plain[1], plain[2], plain[3]]);
    let end = (5 + size as usize).min(plain.len());
    Ok(Record {
        counter,
        mac_ok,
        msg_type: plain[4],
        payload: plain[5.min(end)..end].to_vec(),
        size_ok: 5 + size as usize <= plain.len(),
        declared_size: size,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopAfter {
    HeaderAck,
    AuthDone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuthResult {
    #[default]
    Done,
    Error,
    Silence,
}

/// The `demonware-lobby` rule settings of the PS3 path (lobby.py DEFAULTS).
#[derive(Debug, Clone, PartialEq)]
pub struct Ps3Config {
    /// the client requires exactly 210
    pub protocol: u32,
    pub connection_id: u64,
    /// 8 nonce bytes (or 16 = connection id + nonce); `None` = random
    pub server_nonce: Option<Vec<u8>>,
    /// replace the whole server_header_ack frame
    pub header_ack: Option<Vec<u8>>,
    /// `None` = from the echoed server_ticket (bytes 97..120)
    pub session_key: Option<Vec<u8>>,
    pub stop_after: Option<StopAfter>,
    pub auth_result: AuthResult,
    pub auth_error_code: u32,
    pub require_client_response: bool,
    pub auth_done: Option<Vec<u8>>,
    /// fixed IV of the server's records; `None` = random per record
    pub iv: Option<[u8; 16]>,
    pub keepalive_reply: bool,
    pub check_client_mac: bool,
    pub default_reply: ReplySpec,
    pub replies: Vec<ReplyEntry>,
    pub session_id_reply: bool,
    pub session_id: Option<Vec<u8>>,
    /// `session_ids = "global"`: one counter for every connection
    pub session_ids_global: bool,
    /// `find_sessions = "others"`
    pub find_others: bool,
    pub find_result_layout: FindLayout,
    pub find_sessions_max_age: f64,
    pub log_keys: bool,
    pub max_log_bytes: usize,
}

impl Default for Ps3Config {
    fn default() -> Self {
        Self {
            protocol: 210,
            connection_id: 1,
            server_nonce: None,
            header_ack: None,
            session_key: None,
            stop_after: None,
            auth_result: AuthResult::Done,
            auth_error_code: 1,
            require_client_response: false,
            auth_done: None,
            iv: None,
            keepalive_reply: true,
            check_client_mac: true,
            default_reply: ReplySpec::new(ReplyMode::EmptySuccess),
            replies: Vec::new(),
            session_id_reply: true,
            session_id: None,
            session_ids_global: false,
            find_others: false,
            find_result_layout: FindLayout::F531,
            find_sessions_max_age: 3600.0,
            log_keys: false,
            max_log_bytes: 4096,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Hello,
    Auth,
    Ready,
    Observe,
    Dead,
}

/// Output of the PS3 lobby: bytes to send and notes.
#[derive(Debug, Clone, PartialEq)]
pub enum Ps3Output {
    Send(Vec<u8>),
    Note(Note),
}

/// A PS3 lobby link (lobby.py `Session`).
#[derive(Debug)]
pub struct LobbyPs3Link {
    buf: Vec<u8>,
    phase: Phase,
    hello: Vec<u8>,
    header_ack: Vec<u8>,
    keys: Option<LobbyKeys>,
    rx_counter: u64,
    tx_counter: u32,
    transaction: u64,
    sessions: u64,
    records: u64,
    pub conn: String,
    pub peer: Option<String>,
}

impl LobbyPs3Link {
    pub fn new(conn: impl Into<String>, peer: Option<String>) -> Self {
        Self {
            buf: Vec::new(),
            phase: Phase::Hello,
            hello: Vec::new(),
            header_ack: Vec::new(),
            keys: None,
            rx_counter: 1,
            tx_counter: 1,
            transaction: 0,
            sessions: 0,
            records: 0,
            conn: conn.into(),
            peer,
        }
    }

    pub fn keys(&self) -> Option<&LobbyKeys> {
        self.keys.as_ref()
    }

    /// lobby.py `Session.feed`.
    pub fn feed(
        &mut self,
        data: &[u8],
        cfg: &Ps3Config,
        dir: &mut MatchDirectory,
        entropy: &mut dyn Entropy,
        now: f64,
    ) -> Vec<Ps3Output> {
        let mut out = Vec::new();
        if self.phase == Phase::Dead {
            return out;
        }
        self.buf.extend_from_slice(data);
        loop {
            if self.phase == Phase::Hello {
                if self.buf.len() < HELLO_SIZE {
                    break;
                }
                let hello: Vec<u8> = self.buf.drain(..HELLO_SIZE).collect();
                self.on_hello(hello, cfg, entropy, &mut out);
                continue;
            }
            if self.buf.len() < 4 {
                break;
            }
            let size =
                u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
            if size == 0 {
                self.buf.drain(..4);
                let answer = self.phase == Phase::Ready && cfg.keepalive_reply;
                out.push(Ps3Output::Note(
                    Note::new("dw_lobby_keepalive").with("answered", answer),
                ));
                if answer {
                    out.push(Ps3Output::Send(vec![0, 0, 0, 0]));
                }
                continue;
            }
            if size > MAX_FRAME {
                out.push(Ps3Output::Note(
                    Note::new("dw_lobby_desync")
                        .with(
                            "hint",
                            "frame length out of range; no longer decoding this connection",
                        )
                        .with("length", size)
                        .with("head", hex(&self.buf[..self.buf.len().min(32)])),
                ));
                self.buf.clear();
                self.phase = Phase::Dead;
                break;
            }
            if self.buf.len() < 4 + size {
                break;
            }
            let frame: Vec<u8> = self.buf.drain(..4 + size).collect();
            if let Err(e) = self.on_frame(&frame, cfg, dir, entropy, now, &mut out) {
                out.push(Ps3Output::Note(
                    Note::new("dw_lobby_frame_error")
                        .with("error", e)
                        .with("frame", blob(&frame, cfg.max_log_bytes)),
                ));
            }
        }
        out
    }

    fn on_hello(
        &mut self,
        hello: Vec<u8>,
        cfg: &Ps3Config,
        entropy: &mut dyn Entropy,
        out: &mut Vec<Ps3Output>,
    ) {
        let w = |i: usize| u32::from_le_bytes([hello[i], hello[i + 1], hello[i + 2], hello[i + 3]]);
        let mut note = Note::new("dw_lobby_hello");
        if w(0) == HELLO_MAGIC {
            note = note
                .with("magic", w(0))
                .with("magic2", w(4))
                .with("protocol", w(8))
                .with("protocol2", w(12))
                .with("max_frame", w(16))
                .with("client_nonce", hex(&hello[20..28]));
        }
        out.push(Ps3Output::Note(note.with("raw", hex(&hello))));
        let (ack, conn_id, nonce) = if let Some(a) = &cfg.header_ack {
            (a.clone(), None, None)
        } else {
            let mut nonce = match &cfg.server_nonce {
                Some(n) => n.clone(),
                None => {
                    let mut b = vec![0u8; 8];
                    entropy.fill(&mut b);
                    b
                }
            };
            let conn_id = if nonce.len() == 16 {
                let id = u64::from_le_bytes(nonce[..8].try_into().unwrap_or([0; 8]));
                nonce = nonce[8..].to_vec();
                id
            } else {
                cfg.connection_id
            };
            nonce.resize(8, 0);
            let n8: [u8; 8] = nonce[..8].try_into().unwrap_or([0; 8]);
            (
                build_header_ack(cfg.protocol, conn_id, &n8),
                Some(conn_id),
                Some(n8),
            )
        };
        self.hello = hello;
        self.header_ack = ack.clone();
        self.phase = Phase::Auth;
        out.push(Ps3Output::Note(
            Note::new("dw_lobby_header_ack")
                .with("protocol", cfg.protocol)
                .with("connection_id", opt(conn_id))
                .with("server_nonce", opt(nonce.map(|n| hex(&n))))
                .with("raw", hex(&ack))
                .with("client_requires", 210)
                .with(
                    "stop_after",
                    opt(cfg.stop_after.map(|s| match s {
                        StopAfter::HeaderAck => "header_ack",
                        StopAfter::AuthDone => "auth_done",
                    })),
                ),
        ));
        out.push(Ps3Output::Send(ack));
    }

    fn observe(&mut self, reason: &'static str, out: &mut Vec<Ps3Output>) {
        self.phase = Phase::Observe;
        out.push(Ps3Output::Note(
            Note::new("dw_lobby_observe_only")
                .with("reason", reason)
                .with(
                    "hint",
                    "nothing more is sent on this connection; later frames are decoded and logged",
                ),
        ));
    }

    fn on_frame(
        &mut self,
        frame: &[u8],
        cfg: &Ps3Config,
        dir: &mut MatchDirectory,
        entropy: &mut dyn Entropy,
        now: f64,
        out: &mut Vec<Ps3Output>,
    ) -> Result<(), String> {
        let (flag, kind) = (frame[4], frame.get(5).copied());
        if flag != FLAG {
            out.push(Ps3Output::Note(
                Note::new("dw_lobby_unknown_frame")
                    .with("hint", "first byte is not ab")
                    .with("frame", blob(frame, cfg.max_log_bytes)),
            ));
            return Ok(());
        }
        if kind == Some(T_CLIENT_AUTH) && self.phase == Phase::Auth {
            return self.on_client_auth(frame, cfg, out);
        }
        if kind == Some(T_RECORD) && self.keys.is_some() {
            return self.on_record(frame, cfg, dir, entropy, now, out);
        }
        let phase = match self.phase {
            Phase::Hello => "hello",
            Phase::Auth => "auth",
            Phase::Ready => "ready",
            Phase::Observe => "observe",
            Phase::Dead => "dead",
        };
        out.push(Ps3Output::Note(
            Note::new("dw_lobby_unexpected_frame")
                .with("kind", opt(kind.map(|k| format!("0x{k:02x}"))))
                .with("phase", phase)
                .with("frame", blob(frame, cfg.max_log_bytes)),
        ));
        Ok(())
    }

    fn on_client_auth(
        &mut self,
        frame: &[u8],
        cfg: &Ps3Config,
        out: &mut Vec<Ps3Output>,
    ) -> Result<(), String> {
        let auth = parse_client_auth(frame)?;
        let ticket = &auth.server_ticket;
        let (session_key, key_source) = match &cfg.session_key {
            Some(k) => (k.clone(), "setting session_key_hex"),
            None => (
                ticket[SESSION_KEY_OFFSET..SESSION_KEY_OFFSET + SESSION_KEY_SIZE].to_vec(),
                "server_ticket bytes 97..120 (written by handlers/auth.py)",
            ),
        };
        let keys = derive_keys(&self.hello, &self.header_ack, frame, &session_key);
        let response_ok = ct_eq(&auth.response, &keys.client_response);
        out.push(Ps3Output::Note(
            Note::new("dw_lobby_client_auth")
                .with("size", frame.len())
                .with("first_byte", auth.first_byte)
                .with("typed", auth.typed)
                .with("title_id", auth.title_id)
                .with("iv_seed", auth.iv_seed)
                .with("server_ticket", hex(ticket))
                .with("unused_bits", auth.unused_bits)
                .with("client_response", hex(&auth.response))
                .with("client_response_expected", hex(&keys.client_response))
                .with("client_response_ok", response_ok)
                .with("session_key_source", key_source)
                .with("session_key", if cfg.log_keys { Value::from(hex(&session_key)) } else { Value::Null })
                .with(
                    "hint",
                    if response_ok {
                        Value::Null
                    } else {
                        Value::from(
                            "the client derived other keys than this server: wrong session key, or the handshake bytes hashed \
                             differ (see research/demonware_lobby.md)",
                        )
                    },
                ),
        ));
        if cfg.log_keys {
            out.push(Ps3Output::Note(
                Note::new("dw_lobby_keys")
                    .with("client_response", hex(&keys.client_response))
                    .with("server_response", hex(&keys.server_response))
                    .with("mac_c2s", hex(&keys.mac_c2s))
                    .with("mac_s2c", hex(&keys.mac_s2c))
                    .with("aes_c2s", hex(&keys.aes_c2s))
                    .with("aes_s2c", hex(&keys.aes_s2c)),
            ));
        }
        let server_response = keys.server_response;
        self.keys = Some(keys);
        if cfg.stop_after == Some(StopAfter::HeaderAck) {
            self.observe("stop_after=header_ack", out);
            return Ok(());
        }
        if cfg.auth_result == AuthResult::Silence {
            self.observe("auth_result=silence", out);
            return Ok(());
        }
        if cfg.auth_result == AuthResult::Error || (!response_ok && cfg.require_client_response) {
            self.observe("server error sent", out);
            out.push(Ps3Output::Note(
                Note::new("dw_lobby_server_error").with("code", cfg.auth_error_code),
            ));
            out.push(Ps3Output::Send(build_server_error(cfg.auth_error_code)));
            return Ok(());
        }
        let response = cfg
            .auth_done
            .clone()
            .unwrap_or_else(|| server_response.to_vec());
        let mut r8 = response.clone();
        r8.resize(8, 0);
        let r8: [u8; 8] = r8[..8].try_into().unwrap_or([0; 8]);
        let done = build_auth_done(&r8);
        self.phase = Phase::Ready;
        out.push(Ps3Output::Note(
            Note::new("dw_lobby_auth_done")
                .with("response", hex(&response))
                .with("raw", hex(&done))
                .with("overridden", cfg.auth_done.is_some()),
        ));
        out.push(Ps3Output::Send(done));
        if cfg.stop_after == Some(StopAfter::AuthDone) {
            self.observe("stop_after=auth_done", out);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn on_record(
        &mut self,
        frame: &[u8],
        cfg: &Ps3Config,
        dir: &mut MatchDirectory,
        entropy: &mut dyn Entropy,
        now: f64,
        out: &mut Vec<Ps3Output>,
    ) -> Result<(), String> {
        let limit = cfg.max_log_bytes;
        let Some(keys) = self.keys.clone() else {
            return Ok(());
        };
        let rec = unseal(&keys.aes_c2s, &keys.mac_c2s, frame)?;
        let counter_ok = rec.counter as u64 == self.rx_counter;
        self.records += 1;
        if !rec.mac_ok && cfg.check_client_mac {
            out.push(Ps3Output::Note(
                Note::new("dw_lobby_record")
                    .with("dir", "c2s")
                    .with("n", self.records)
                    .with("counter", rec.counter)
                    .with("mac_ok", false)
                    .with(
                        "hint",
                        "MAC does not verify: record not decoded (keys differ from the client's)",
                    )
                    .with("frame", blob(frame, limit)),
            ));
            return Ok(());
        }
        self.rx_counter = rec.counter as u64 + 1;
        let task = (rec.msg_type == INNER_CLIENT_TASK).then(|| parse_task(&rec.payload));
        let mut note = Note::new("dw_lobby_record")
            .with("dir", "c2s")
            .with("n", self.records)
            .with("counter", rec.counter)
            .with("counter_ok", counter_ok)
            .with("mac_ok", rec.mac_ok)
            .with("inner_type", format!("0x{:02x}", rec.msg_type))
            .with("size_ok", rec.size_ok)
            .with("payload", blob(&rec.payload, limit));
        if let Some(t) = &task {
            for (k, v) in t.note_fields() {
                note = note.with(k, v);
            }
        }
        out.push(Ps3Output::Note(note));
        if self.phase != Phase::Ready {
            return Ok(());
        }
        let task = task.unwrap_or_else(|| parse_task(&[]));
        let (task_service, task_id) = if rec.msg_type == INNER_CLIENT_TASK {
            (task.service, task.task)
        } else {
            (None, None)
        };
        let empty = super::tasks::Task {
            service: task_service,
            task: task_id,
            args: task.args.clone(),
            undecoded: Vec::new(),
        };
        let (spec, source) = reply_for(&empty, &cfg.replies, &cfg.default_reply);
        let is_default = matches!(source, super::tasks::ReplySource::Default);
        let mut spec = spec.clone();
        let mut source = source.label();
        let mut session_id: Option<Vec<u8>> = None;
        let mut found: Option<Vec<super::directory::MatchSession>> = None;
        let kind = (task_service, task_id);
        let mm = |t| (Some(SERVICE_MATCHMAKING), Some(t));
        if is_default && kind == mm(TASK_CREATE_SESSION) && cfg.session_id_reply {
            self.sessions += 1;
            let sid = if let Some(s) = &cfg.session_id {
                s.clone()
            } else if cfg.session_ids_global {
                (0x0500_0000_0000_0000u64 | dir.next_global_id())
                    .to_be_bytes()
                    .to_vec()
            } else {
                (0x0500_0000_0000_0000u64 | self.sessions)
                    .to_be_bytes()
                    .to_vec()
            };
            dir.remember_ps3(&self.conn, &sid, &task, self.peer.as_deref(), now);
            spec = ReplySpec::new(ReplyMode::Results {
                num_results: 1,
                total: None,
                results: typed_blob(&sid),
            });
            source = "builtin: create session".into();
            session_id = Some(sid);
        } else if kind == mm(TASK_DELETE_SESSION) {
            dir.forget_ps3(&task);
        } else if is_default && kind == mm(TASK_FIND_SESSIONS) && cfg.find_others {
            let mut f: Vec<super::directory::MatchSession> = dir
                .sessions()
                .filter(|e| {
                    e.conn != self.conn
                        && now - e.t <= cfg.find_sessions_max_age
                        && !e.info.is_empty()
                })
                .cloned()
                .collect();
            f.sort_by(|a, b| a.t.total_cmp(&b.t));
            let results: Vec<u8> = f
                .iter()
                .flat_map(|e| e.result(cfg.find_result_layout))
                .collect();
            spec = ReplySpec::new(ReplyMode::Results {
                num_results: f.len() as u32,
                total: None,
                results,
            });
            source = format!(
                "builtin: find sessions (others; layout {})",
                if cfg.find_result_layout == FindLayout::F531 {
                    "f531"
                } else {
                    "info_blob"
                }
            );
            found = Some(f);
        }
        if spec.mode == ReplyMode::Silence {
            out.push(Ps3Output::Note(
                Note::new("dw_lobby_reply")
                    .with("service", opt(task_service))
                    .with("task", opt(task_id))
                    .with("mode", "silence")
                    .with("source", source),
            ));
            return Ok(());
        }
        self.transaction += 1;
        let msg_type = if spec.msg_type == 0 {
            MSG_TASK_REPLY
        } else {
            spec.msg_type
        };
        let payload = spec.body(self.transaction, task_id);
        let iv = cfg.iv.unwrap_or_else(|| {
            let mut b = [0u8; 16];
            entropy.fill(&mut b);
            b
        });
        let rec_out = seal(
            &keys.aes_s2c,
            &keys.mac_s2c,
            self.tx_counter,
            msg_type,
            &payload,
            &iv,
        );
        let unverified = source == "default_reply" || found.is_some();
        out.push(Ps3Output::Note(
            Note::new("dw_lobby_reply")
                .with("service", opt(task_service))
                .with("task", opt(task_id))
                .with("mode", spec.mode_name())
                .with("source", source.clone())
                .with("counter", self.tx_counter)
                .with("msg_type", msg_type)
                .with("msg_name", opt(super::tasks::msg_name(msg_type)))
                .with("payload", blob(&payload, limit))
                .with("session_id", opt(session_id.as_deref().map(hex)))
                .with("sessions_found", found.as_deref().map(MatchDirectory::describe).unwrap_or(Value::Null))
                .with("unverified", unverified)
                .with(
                    "hint",
                    if source == "default_reply" { Value::from("reply format for this service call is NOT established; default applied") } else { Value::Null },
                ),
        ));
        self.tx_counter = self.tx_counter.wrapping_add(1);
        out.push(Ps3Output::Send(rec_out));
        Ok(())
    }
}
