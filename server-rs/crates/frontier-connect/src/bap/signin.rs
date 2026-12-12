//! The BAP link's sign-in and message layer, server and client side (handlers/bap.py `Session`, `_on_frame`, `_on_hello`,
//! `_answer`, `_in_order`; game/BAP_SIGNIN.md; server/research/bap_signin.md).
//!
//! ```text
//! C->S  0x19  type 2   nanopb {1: token (sign-on reply field 2.4), 2: kind (1 gateway, 2 activity-host link)}
//! S->C  0x1A  type 2   status 200, payload = envelope(GCM base nonce[12] | GCM key[16])     (crypto.rs)
//! C->S  0x79  type 1   no payload                       S->C 0x7A  status 200
//! C->S  0x12E type 1   40 bytes (local address record)  S->C 0x12F status 200     == connection established ==
//! C->S  0xFA  type 1   after 5 s without sending        S->C 0xFB  status 200     (keep-alive)
//! ```
//! [`SignInServer`] answers those itself and hands every other decrypted message up as [`LinkOutput::Message`]; the link actor
//! routes it (WorldServer, activity host, the helpers in [`super::link`]) and answers through [`SignInServer::respond`], which
//! applies the client's reply-order rule ([`ReplyOrder`]) and seals with the link's [`GcmSession`].
//!
//! Python features left out (test switches, off on every world): the rule's `replies` list, `stop_after`, `default_reply`
//! modes other than silence. `encrypt_replies = false` is kept.

use std::collections::{HashMap, VecDeque};

use serde_json::Value;

use super::crypto::{
    envelope_open, envelope_seal, EnvelopeKeys, GcmSession, Key16, Nonce12, OpenError, Side,
};
use super::frame::{
    build_message, encode_frame, inner_header, message_name, parse_inner, response_type_for, Frame,
    InnerHeader, FRAME_GCM, FRAME_HELLO, FRAME_PLAIN, SIGNIN_TYPES, STATUS_OK,
};
use super::link::describe;
use crate::note::{blob, opt, Note};
use crate::{hex, pb, Entropy};

pub const M_HELLO: u16 = 0x19;
pub const M_HELLO_RSP: u16 = 0x1A;
pub const M_ESTABLISH: u16 = 0x12E;
/// handlers/bap.py AUTO_OK: answered with a header-only status-200 response of type request + 1.
pub const AUTO_OK: [u16; 3] = [0x79, 0x12E, 0xFA];

/// The two roles of a BAP link, fixed by the hello's kind (handlers/bap.py `_role`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Gateway,
    ActivityHost,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Gateway => "gateway",
            Role::ActivityHost => "activity_host",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoleSetting {
    /// kind 2 = activity host, anything else = gateway
    #[default]
    Auto,
    Gateway,
    ActivityHost,
}

/// What to do with a hello whose token this process did not issue (`unknown_token`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UnknownToken {
    /// the keys of the newest sign-on reply (the default)
    #[default]
    Latest,
    /// do not answer the hello
    Silence,
}

/// The `bap-gateway` rule settings this layer reads (handlers/bap.py DEFAULTS, same names and defaults).
#[derive(Debug, Clone)]
pub struct SignInConfig {
    /// `envelope_aes_key_hex` + `envelope_hmac_key_hex`: pinned keys instead of the token lookup
    pub envelope_keys: Option<EnvelopeKeys>,
    pub unknown_token: UnknownToken,
    /// `gcm_key_hex` / `gcm_nonce_hex` / `envelope_iv_hex`: fixed values instead of random ones (tests, vectors)
    pub gcm_key: Option<Key16>,
    pub gcm_nonce: Option<Nonce12>,
    pub envelope_iv: Option<[u8; 16]>,
    /// status of 0x1A (the client closes on anything but 200)
    pub hello_status: u16,
    /// frame type of 0x1A: 2 (as the client's own hello) or 0
    pub hello_frame_type: u8,
    /// false: answer in plaintext frames (type 0) after the hello
    pub encrypt_replies: bool,
    /// the client takes a response only for its OLDEST open request (per queue): hold replies behind an unanswered one
    pub ordered_replies: bool,
    /// how long a reply that came ahead of an earlier request's reply waits for that one (seconds; [`SignInServer::respond`]).
    /// After it the earlier request is given up and the reply goes out as it did before CENT-1.
    pub reply_order_wait_s: f64,
    pub role: RoleSetting,
    /// write the envelope keys, GCM key and nonce into the hello note
    pub log_keys: bool,
    pub max_log_bytes: usize,
}

impl Default for SignInConfig {
    fn default() -> Self {
        Self {
            envelope_keys: None,
            unknown_token: UnknownToken::Latest,
            gcm_key: None,
            gcm_nonce: None,
            envelope_iv: None,
            hello_status: 200,
            hello_frame_type: FRAME_HELLO,
            encrypt_replies: true,
            ordered_replies: true,
            reply_order_wait_s: 2.0,
            role: RoleSetting::Auto,
            log_keys: false,
            max_log_bytes: 8192,
        }
    }
}

/// Where the hello's envelope keys come from: the sign-on replies this process sent (sre_server/registry.py space
/// "bap_signon", filled by handlers/signon.py). frontier-server shares one [`SignonRegistry`] between the HTTP and BAP paths.
pub trait Credentials {
    fn by_token(&self, token: &[u8]) -> Option<EnvelopeKeys>;
    /// the keys of the newest sign-on reply
    fn latest(&self) -> Option<EnvelopeKeys>;
}

/// The token -> keys map of the sign-on replies (sre_server/registry.py, space "bap_signon"). Grows by one entry per sign-on
/// (the Python's never shrinks either); `max_entries` bounds it, dropping the oldest.
#[derive(Debug, Clone, Default)]
pub struct SignonRegistry {
    map: HashMap<Vec<u8>, (u64, EnvelopeKeys)>,
    latest: Option<EnvelopeKeys>,
    seq: u64,
    pub max_entries: Option<usize>,
}

impl SignonRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put(&mut self, token: Vec<u8>, keys: EnvelopeKeys) {
        self.seq += 1;
        self.map.insert(token, (self.seq, keys));
        self.latest = Some(keys);
        if let Some(max) = self.max_entries {
            while self.map.len() > max.max(1) {
                let Some(oldest) = self
                    .map
                    .iter()
                    .min_by_key(|(_, (s, _))| *s)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                self.map.remove(&oldest);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

impl Credentials for SignonRegistry {
    fn by_token(&self, token: &[u8]) -> Option<EnvelopeKeys> {
        self.map.get(token).map(|(_, k)| *k)
    }
    fn latest(&self) -> Option<EnvelopeKeys> {
        self.latest
    }
}

/// The decoded 0x19 payload (handlers/bap.py `parse_hello`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Hello {
    pub token: Option<Vec<u8>>,
    pub kind: Option<u64>,
    pub field3: Option<Value>,
    pub field4: Option<Value>,
    /// fields beyond 1-4: (number, wire type)
    pub other: Vec<(u64, u8)>,
}

/// handlers/bap.py `parse_hello`. `Err` = not protobuf (the Python then answers with token `None`, i.e. the newest keys).
pub fn parse_hello(payload: &[u8]) -> Result<Hello, pb::PbError> {
    let mut out = Hello::default();
    for f in pb::fields(payload)? {
        // a length-delimited field as bytes (the Python went through its log dump, which keeps the first 512 bytes)
        let value = match &f.value {
            pb::FieldValue::Bytes(b) => Value::from(hex(&b[..b.len().min(512)])),
            pb::FieldValue::Varint(v) | pb::FieldValue::Fixed64(v) => Value::from(*v),
            pb::FieldValue::Fixed32(v) => Value::from(*v),
        };
        match f.number {
            1 => {
                // a numeric field 1 is no token (the Python kept the number, logged no token and fell back to the
                // newest keys)
                out.token = match &f.value {
                    pb::FieldValue::Bytes(b) => Some(b[..b.len().min(512)].to_vec()),
                    _ => None,
                }
            }
            2 => {
                out.kind = match f.value {
                    pb::FieldValue::Varint(v) | pb::FieldValue::Fixed64(v) => Some(v),
                    pb::FieldValue::Fixed32(v) => Some(v as u64),
                    pb::FieldValue::Bytes(_) => None,
                }
            }
            3 => out.field3 = Some(value),
            4 => out.field4 = Some(value),
            n => out.other.push((n, f.wire)),
        }
    }
    Ok(out)
}

/// The 0x19 payload a client sends (the selftest's BapClientModel and the vectors: `0a <len> token 10 <kind>`).
pub fn encode_hello(token: &[u8], kind: u64) -> Vec<u8> {
    let mut out = vec![0x0A];
    out.extend(pb::encode_varint(token.len() as u64));
    out.extend_from_slice(token);
    out.push(0x10);
    out.extend(pb::encode_varint(kind));
    out
}

/// A decrypted client message the link actor routes (everything but the sign-in requests the layer answers itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inbound {
    pub header: InnerHeader,
    pub payload: Vec<u8>,
    pub frame_type: u8,
    /// the client frame's number on this link (1-based, the `n` of the bap_message note)
    pub n: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LinkOutput {
    /// a whole frame to write to the client
    Send(Vec<u8>),
    /// a log note (server.jsonl `handler` line)
    Note(Note),
    /// the hello was answered: the link's role is fixed (an activity-host link starts its host engine with the hello)
    SignedIn { role: Role, hello: Hello },
    /// the client's last sign-in request (0x12E) was answered with status 200
    Established,
    /// a client message for the link actor
    Message(Inbound),
}

/// One message the server sends on a link (worldserver.py `Out`): sealed by [`SignInServer::respond`] / [`SignInServer::seal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutMessage {
    pub msg: u16,
    pub id: u32,
    pub status: Option<u16>,
    pub payload: Vec<u8>,
}

impl OutMessage {
    /// a status-200 response to `req` (type + 1)
    pub fn ok(req: &InnerHeader, payload: Vec<u8>) -> Self {
        Self {
            msg: req.msg.wrapping_add(1),
            id: req.id,
            status: Some(STATUS_OK),
            payload,
        }
    }
}

/// How a reply to a client request was produced, for the `bap_reply` notes (handlers/bap.py `_answer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplySource {
    /// a built-in answer of the gateway (0x17, 0x12, 0x10): one `bap_reply` note per message, mode "builtin"
    Builtin,
    /// an engine's answer (WorldServer, activity host): the engine logs its own notes
    Engine,
    /// nobody answers this request (default_reply silence): a `bap_reply` note with mode "silence"
    Unanswered,
}

/// The client's reply-order rule (handlers/bap.py `_in_order`; game/BAP_SIGNIN.md 7.1; run H16): it matches a response
/// against the OLDEST open request of its queue only (type and id) and closes with error 0x12 on anything else. The sign-in
/// requests are one queue, every other request the other. Requests are answered when they arrive or never, so: once a request
/// of the application queue has gone unanswered, no reply to a later request may be sent on this link.
///
/// Call it in REQUEST order (the order the client sent them): an engine that answers later must still be asked in that order.
#[derive(Debug, Clone, Default)]
pub struct ReplyOrder {
    unanswered: Option<(u16, u32, f64)>,
    held: u64,
}

impl ReplyOrder {
    /// -> true when the replies may be sent now. `answered` = one of the replies is the response the request expects
    /// (type + 1 and the request's id); `now` = a monotonic clock in seconds (for the note only).
    pub fn admit(
        &mut self,
        req: &InnerHeader,
        answered: bool,
        has_outs: bool,
        ordered: bool,
        now: f64,
        notes: &mut Vec<Note>,
    ) -> bool {
        let Some(expects) = response_type_for(req.msg) else {
            return true; // a notification of the client: nothing to order
        };
        let ordered = ordered && !SIGNIN_TYPES.contains(&req.msg);
        let blocker = if ordered { self.unanswered } else { None };
        if !answered {
            notes.push(
                Note::new("bap_request_unanswered")
                    .with("msg_hex", format!("0x{:X}", req.msg))
                    .with("msg_name", opt(message_name(req.msg)))
                    .with("id", req.id)
                    .with("client_expects", format!("0x{expects:X}"))
                    .with("first_on_connection", if ordered { Value::Bool(blocker.is_none()) } else { Value::Null })
                    .with(
                        "hint",
                        "no response is sent for this request. The client takes responses only for its oldest open request: \
                         replies to later requests on this connection are held back (ordered_replies) and the client gives \
                         up after its request time-out (60 s). A `replies` entry for this message type can answer it",
                    ),
            );
        }
        if !ordered {
            return true;
        }
        let Some((bmsg, bid, bt)) = blocker else {
            if !answered {
                self.unanswered = Some((req.msg, req.id, now));
            }
            return true;
        };
        self.held += 1;
        if has_outs {
            notes.push(
                Note::new("bap_reply_held")
                    .with("to_msg", format!("0x{:X}", req.msg))
                    .with("id", req.id)
                    .with("messages", 1)
                    .with("held_so_far", self.held)
                    .with("behind_msg", format!("0x{bmsg:X}"))
                    .with("behind_id", bid)
                    .with("behind_open_s", round3(now - bt))
                    .with(
                        "hint",
                        "an earlier request of this connection has no response; the client would close with error 0x12 \
                         if this reply were sent (ordered_replies=false sends it anyway)",
                    ),
            );
        }
        false
    }

    /// the request that blocks this link's replies: (type, id)
    pub fn blocker(&self) -> Option<(u16, u32)> {
        self.unanswered.map(|(m, i, _)| (m, i))
    }

    pub fn held(&self) -> u64 {
        self.held
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// A reply that reached the link before the reply to an earlier request (CENT-1): kept until that one is sent.
#[derive(Debug)]
struct Parked {
    req: Inbound,
    outs: Vec<OutMessage>,
    source: ReplySource,
    since: f64,
}

/// The open requests one link keeps track of for the reply order (a client has a handful open at most).
const OPEN_MAX: usize = 1024;

/// A request of the client's application queue: it expects a response, and it is not one of the sign-in requests (those
/// have their own queue and are answered inside [`SignInServer::on_frame`]).
fn in_application_queue(msg: u16) -> bool {
    response_type_for(msg).is_some() && !SIGNIN_TYPES.contains(&msg)
}

/// The server side of one BAP link: sign-in, decryption, the sign-in answers, sealing and ordering of every reply.
#[derive(Debug)]
pub struct SignInServer {
    cfg: SignInConfig,
    gcm: Option<GcmSession>,
    role: Option<Role>,
    frames: u64,
    established: bool,
    /// set when nothing more is answered (no envelope keys for the hello)
    observe: Option<&'static str>,
    order: ReplyOrder,
    /// CENT-1: the application-queue requests handed up and not answered yet, (type, id) in the order the client sent them
    open: VecDeque<(u16, u32)>,
    /// CENT-1: replies that came ahead of the reply to an earlier open request
    parked: Vec<Parked>,
    /// the gateway's SRX1 identity of the link (for the caller's bookkeeping; the protocol does not use it)
    pub identity: Option<crate::srx1::Xuid>,
    /// `client_error_reasons.json` (the client's error reason names), for the `client_error` note
    pub reason_names: Option<std::sync::Arc<HashMap<u64, String>>>,
}

impl SignInServer {
    pub fn new(cfg: SignInConfig) -> Self {
        Self {
            cfg,
            gcm: None,
            role: None,
            frames: 0,
            established: false,
            observe: None,
            order: ReplyOrder::default(),
            open: VecDeque::new(),
            parked: Vec::new(),
            identity: None,
            reason_names: None,
        }
    }

    pub fn config(&self) -> &SignInConfig {
        &self.cfg
    }
    pub fn role(&self) -> Option<Role> {
        self.role
    }
    pub fn established(&self) -> bool {
        self.established
    }
    pub fn signed_in(&self) -> bool {
        self.gcm.is_some()
    }
    /// client frames handled so far (the `n` of the notes)
    pub fn frames(&self) -> u64 {
        self.frames
    }
    pub fn order(&self) -> &ReplyOrder {
        &self.order
    }

    /// One client frame. `now` = monotonic seconds (only for the reply-order note); `entropy` draws the GCM key, base nonce and
    /// envelope IV of a hello (16 + 12 + 16 bytes, in that order, each only when not fixed by the config).
    pub fn on_frame(
        &mut self,
        frame: &Frame,
        creds: &dyn Credentials,
        entropy: &mut dyn Entropy,
        now: f64,
    ) -> Vec<LinkOutput> {
        let limit = self.cfg.max_log_bytes;
        let mut out = Vec::new();
        self.frames += 1;
        let mut body = frame.payload.clone();
        if frame.frame_type == FRAME_GCM {
            let Some(gcm) = self.gcm.as_mut() else {
                out.push(LinkOutput::Note(
                    Note::new("bap_undecodable")
                        .with(
                            "reason",
                            "encrypted frame before the hello exchange gave this connection keys",
                        )
                        .with("frame", blob(&body, limit)),
                ));
                return out;
            };
            match gcm.open(&body) {
                Ok(plain) => body = plain,
                Err(OpenError::Short) => {
                    out.push(LinkOutput::Note(
                        Note::new("bap_undecodable")
                            .with("reason", "encrypted frame shorter than tag + inner header")
                            .with("frame", blob(&body, limit)),
                    ));
                    return out;
                }
                Err(OpenError::Tag) => {
                    out.push(LinkOutput::Note(
                        Note::new("bap_decrypt_failed")
                            .with(
                                "reason",
                                "GCM tag does not verify with this connection's key and the expected client->server nonce \
                                 (frame lost, or the client holds other keys)",
                            )
                            .with("encrypted_frames_decoded_before", gcm.opened())
                            .with("frame", blob(&body, limit)),
                    ));
                    return out;
                }
            }
        }
        let (header, payload) = match parse_inner(&body) {
            Ok((h, p)) => (h, p.to_vec()),
            Err(e) => {
                out.push(LinkOutput::Note(
                    Note::new("bap_undecodable")
                        .with("reason", e.to_string())
                        .with("frame", blob(&body, limit)),
                ));
                return out;
            }
        };
        let (info, hello) = describe(header.msg, &payload);
        let mut note = Note::new("bap_message")
            .with("dir", "c2s")
            .with("n", self.frames)
            .with("frame_type", frame.frame_type)
            .with("encrypted", frame.frame_type == FRAME_GCM)
            .with("msg", header.msg)
            .with("msg_hex", format!("0x{:X}", header.msg))
            .with("msg_name", opt(message_name(header.msg)))
            .with("id", header.id)
            .with("status", opt(header.status))
            .with("header_extra", opt(header.extra))
            .with("role", opt(self.role.map(Role::as_str)))
            .with("payload", blob(&payload, limit));
        for (k, v) in info {
            note = note.with(k, v);
        }
        out.push(LinkOutput::Note(note));

        if header.msg == 0xAB {
            if let Some(report) = super::link::client_error_report(&payload) {
                out.push(LinkOutput::Note(
                    report.note(self.role, self.reason_names.as_deref()),
                ));
            }
        }
        if header.msg == M_HELLO {
            let hello = hello.unwrap_or_default();
            let role = self.role_for(hello.kind);
            self.role = Some(role);
            self.on_hello(&header, hello, role, creds, entropy, &mut out);
            return out;
        }
        if self.observe.is_some() {
            return out;
        }
        if self.role.is_none() {
            self.role = Some(self.role_for(None));
        }
        let inbound = Inbound {
            header,
            payload,
            frame_type: frame.frame_type,
            n: self.frames,
        };
        if AUTO_OK.contains(&header.msg) {
            let reply = OutMessage::ok(&header, Vec::new());
            if header.msg == M_ESTABLISH {
                self.established = true;
            }
            let encrypted = self.cfg.encrypt_replies && self.gcm.is_some();
            out.push(LinkOutput::Note(
                Note::new("bap_reply")
                    .with("to_msg", format!("0x{:X}", header.msg))
                    .with("id", header.id)
                    .with("mode", "ok")
                    .with("source", "sign-in")
                    .with("msg", reply.msg)
                    .with("msg_hex", format!("0x{:X}", reply.msg))
                    .with("msg_name", opt(message_name(reply.msg)))
                    .with("status", STATUS_OK)
                    .with("encrypted", encrypted)
                    .with("payload", blob(&[], limit))
                    .with(
                        "established",
                        if self.established {
                            Value::Bool(true)
                        } else {
                            Value::Null
                        },
                    ),
            ));
            let mut notes = Vec::new();
            let send = self.order.admit(
                &header,
                true,
                true,
                self.cfg.ordered_replies,
                now,
                &mut notes,
            );
            out.extend(notes.into_iter().map(LinkOutput::Note));
            if send {
                out.push(LinkOutput::Send(self.seal(&reply)));
            }
            if header.msg == M_ESTABLISH {
                out.push(LinkOutput::Established);
            }
            return out;
        }
        if self.cfg.ordered_replies
            && in_application_queue(header.msg)
            && self.open.len() < OPEN_MAX
        {
            self.open.push_back((header.msg, header.id));
        }
        out.push(LinkOutput::Message(inbound));
        out
    }

    fn role_for(&self, kind: Option<u64>) -> Role {
        match self.cfg.role {
            RoleSetting::Gateway => Role::Gateway,
            RoleSetting::ActivityHost => Role::ActivityHost,
            RoleSetting::Auto if kind == Some(2) => Role::ActivityHost,
            RoleSetting::Auto => Role::Gateway,
        }
    }

    fn on_hello(
        &mut self,
        header: &InnerHeader,
        hello: Hello,
        role: Role,
        creds: &dyn Credentials,
        entropy: &mut dyn Entropy,
        out: &mut Vec<LinkOutput>,
    ) {
        let token = hello.token.clone();
        let found = if let Some(k) = self.cfg.envelope_keys {
            Ok((k, "rule settings"))
        } else {
            match token.as_deref().and_then(|t| creds.by_token(t)) {
                Some(k) => Ok((k, "sign-on reply that issued this token")),
                None if self.cfg.unknown_token != UnknownToken::Latest => {
                    Err("token not issued by this server process (unknown_token != latest)")
                }
                None => match creds.latest() {
                    Some(k) => Ok((k, "NEWEST sign-on reply (the hello's token was not issued by this server process)")),
                    None => Err("token unknown and no sign-on reply has been sent by this server process"),
                },
            }
        };
        let (keys, source) = match found {
            Ok(v) => v,
            Err(reason) => {
                self.observe = Some("no envelope keys");
                out.push(LinkOutput::Note(
                    Note::new("bap_hello_unanswered")
                        .with("reason", reason)
                        .with("token", opt(token.as_deref().map(hex)))
                        .with(
                            "hint",
                            "set envelope_aes_key_hex / envelope_hmac_key_hex on the rule, or let handlers/signon.py issue the sign-on reply",
                        ),
                ));
                return;
            }
        };
        let gcm_key = self.cfg.gcm_key.unwrap_or_else(|| draw(entropy));
        let base_nonce: Nonce12 = self.cfg.gcm_nonce.unwrap_or_else(|| draw(entropy));
        let iv: [u8; 16] = self.cfg.envelope_iv.unwrap_or_else(|| draw(entropy));
        let mut plain = base_nonce.to_vec();
        plain.extend_from_slice(&gcm_key);
        let envelope = envelope_seal(&keys, &iv, &plain);
        let status = self.cfg.hello_status;
        let mut inner = inner_header(M_HELLO_RSP, header.id, Some(status));
        inner.extend_from_slice(&envelope);
        let frame = encode_frame(self.cfg.hello_frame_type, &inner);
        self.gcm = Some(GcmSession::new(Side::Server, gcm_key, base_nonce));
        let mut note = Note::new("bap_hello_reply")
            .with("id", header.id)
            .with("status", status)
            .with("envelope_size", envelope.len())
            .with("keys_source", source)
            .with(
                "token_known",
                source.starts_with("sign-on reply") || source == "rule settings",
            )
            .with("frame_size", frame.len());
        if self.cfg.log_keys {
            note = note
                .with("envelope_aes_key", hex(&keys.aes_key))
                .with("envelope_hmac_key", hex(&keys.hmac_key))
                .with("gcm_key", hex(&gcm_key))
                .with("gcm_base_nonce", hex(&base_nonce))
                .with("envelope_iv", hex(&iv));
        }
        out.push(LinkOutput::Note(note));
        out.push(LinkOutput::Send(frame));
        out.push(LinkOutput::SignedIn { role, hello });
    }

    /// Seals one server message (handlers/bap.py `Session.seal`): AES-GCM when the link has keys and `encrypt_replies` is on,
    /// else a plaintext type-0 frame. No ordering: for server-initiated messages (pushes, notifications, the host's idle
    /// updates).
    pub fn seal(&mut self, m: &OutMessage) -> Vec<u8> {
        let mut inner = inner_header(m.msg, m.id, m.status);
        inner.extend_from_slice(&m.payload);
        match self.gcm.as_mut() {
            Some(g) if self.cfg.encrypt_replies => g.seal(&inner),
            _ => encode_frame(FRAME_PLAIN, &inner),
        }
    }

    /// The answer to a client request [`Inbound`] (handlers/bap.py `_answer` + `_in_order`): notes for the reply, the order
    /// rule, then the sealed frames (or none, when the reply is held). An empty `outs` means nobody answers it.
    ///
    /// CENT-1 (prod 2026-12-03, research/release/NOTES_CENT1.md): answers reach the link in the order the SERVICES produce
    /// them, which is not the order the client asked. BAP control answers 0x17 inside the link actor's `route`; the
    /// WorldServer answers 0x0A from its player actor a few milliseconds later. A client that sends 0x0A (fetch_family) and
    /// 0x17 (acct_id_trans, for a player already online) in one packet got 0x18 before 0x0B, closed the link with error 0x12
    /// and showed "centipede" (42 of 42 failed sign-in links of that day; the 9 good ones had the two in order). The Python
    /// answered on the link's thread, so the order was the request order by construction. Here the link restores it: a reply
    /// whose request is not the oldest open one of the application queue is parked and sent right after the earlier replies.
    pub fn respond(
        &mut self,
        req: &Inbound,
        outs: &[OutMessage],
        source: ReplySource,
        now: f64,
    ) -> Vec<LinkOutput> {
        let key = (req.header.msg, req.header.id);
        match self.open.iter().position(|k| *k == key) {
            // not a tracked request (a notification, a second answer to one request, ordered_replies off): as before
            None => return self.respond_now(req, outs, source, now),
            Some(0) => {}
            Some(_) => {
                let (bmsg, bid) = self.open.front().copied().unwrap_or(key);
                self.parked.push(Parked {
                    req: req.clone(),
                    outs: outs.to_vec(),
                    source,
                    since: now,
                });
                return vec![LinkOutput::Note(
                    Note::new("bap_reply_parked")
                        .with("to_msg", format!("0x{:X}", key.0))
                        .with("id", key.1)
                        .with("behind_msg", format!("0x{bmsg:X}"))
                        .with("behind_id", bid)
                        .with("parked", self.parked.len())
                        .with(
                            "hint",
                            "this reply reached the link before the reply to an earlier request. The client takes a response \
                             only for its oldest open request (error 0x12 otherwise, shown as centipede): it is sent right \
                             after the earlier one",
                        ),
                )];
            }
        }
        self.open.pop_front();
        let mut out = self.respond_now(req, outs, source, now);
        self.send_parked(now, &mut out);
        out
    }

    /// Sends the parked replies whose request is now the oldest open one, in request order.
    fn send_parked(&mut self, now: f64, out: &mut Vec<LinkOutput>) {
        while let Some(front) = self.open.front().copied() {
            let Some(i) = self
                .parked
                .iter()
                .position(|p| (p.req.header.msg, p.req.header.id) == front)
            else {
                break;
            };
            let p = self.parked.remove(i);
            self.open.pop_front();
            out.push(LinkOutput::Note(
                Note::new("bap_reply_unparked")
                    .with("to_msg", format!("0x{:X}", front.0))
                    .with("id", front.1)
                    .with("waited_s", round3(now - p.since)),
            ));
            out.extend(self.respond_now(&p.req, &p.outs, p.source, now));
        }
    }

    /// When the oldest parked reply went in (the `now` of that `respond`), for the caller's timer.
    pub fn parked_since(&self) -> Option<f64> {
        self.parked.iter().map(|p| p.since).reduce(f64::min)
    }

    /// The parked replies that have waited `reply_order_wait_s`: the open requests before them are given up (nobody answered
    /// them, or will only later) and the replies go out. Without this a request that no service answers, not even with
    /// silence, would hold every later reply of the link for good.
    pub fn release_overdue(&mut self, now: f64) -> Vec<LinkOutput> {
        let mut out = Vec::new();
        while self
            .parked_since()
            .is_some_and(|t| now - t >= self.cfg.reply_order_wait_s)
        {
            let Some((bmsg, bid)) = self.open.pop_front() else {
                // not reachable: a parked reply's request is in `open`. Send them rather than keep them.
                for p in std::mem::take(&mut self.parked) {
                    out.extend(self.respond_now(&p.req, &p.outs, p.source, now));
                }
                break;
            };
            out.push(LinkOutput::Note(
                Note::new("bap_reply_order_timeout")
                    .with("behind_msg", format!("0x{bmsg:X}"))
                    .with("behind_id", bid)
                    .with("wait_s", self.cfg.reply_order_wait_s)
                    .with("parked", self.parked.len())
                    .with(
                        "hint",
                        "no answer call came for this request while later replies waited: they are sent now, out of order \
                         (the client may close with error 0x12). Every service must call respond for each request, with \
                         no messages when it does not answer",
                    ),
            ));
            self.send_parked(now, &mut out);
        }
        out
    }

    /// `respond` for a request whose turn it is: the reply notes, the unanswered-request rule ([`ReplyOrder`]), the frames.
    fn respond_now(
        &mut self,
        req: &Inbound,
        outs: &[OutMessage],
        source: ReplySource,
        now: f64,
    ) -> Vec<LinkOutput> {
        let limit = self.cfg.max_log_bytes;
        let h = &req.header;
        let mut out = Vec::new();
        match source {
            ReplySource::Builtin => {
                for o in outs {
                    out.push(LinkOutput::Note(
                        Note::new("bap_reply")
                            .with("to_msg", format!("0x{:X}", h.msg))
                            .with("id", h.id)
                            .with("mode", "builtin")
                            .with("source", "builtin")
                            .with("msg", o.msg)
                            .with("msg_hex", format!("0x{:X}", o.msg))
                            .with("msg_name", opt(message_name(o.msg)))
                            .with("status", opt(o.status))
                            .with("payload", blob(&o.payload, limit)),
                    ));
                }
            }
            ReplySource::Unanswered => {
                let expects = response_type_for(h.msg);
                let ws_message = (h.msg == 0x0A && req.payload.len() >= 2)
                    .then(|| u16::from_be_bytes([req.payload[0], req.payload[1]]));
                out.push(LinkOutput::Note(
                    Note::new("bap_reply")
                        .with("to_msg", format!("0x{:X}", h.msg))
                        .with("id", h.id)
                        .with("mode", "silence")
                        .with("source", "default_reply")
                        .with(
                            "client_expects",
                            match expects {
                                Some(e) => format!("0x{e:X}"),
                                None => "no response (notification)".into(),
                            },
                        )
                        .with("unanswered", expects.is_some())
                        .with(
                            "hint",
                            if expects.is_some() {
                                Value::from("request decoded and logged, not answered: its response format is not established")
                            } else {
                                Value::Null
                            },
                        )
                        .with("ws_message", opt(ws_message)),
                ));
            }
            ReplySource::Engine => {}
        }
        let expects = response_type_for(h.msg);
        let answered = expects.is_some_and(|e| outs.iter().any(|o| o.msg == e && o.id == h.id));
        let mut notes = Vec::new();
        let send = self.order.admit(
            h,
            answered,
            !outs.is_empty(),
            self.cfg.ordered_replies,
            now,
            &mut notes,
        );
        out.extend(notes.into_iter().map(LinkOutput::Note));
        if send && self.observe.is_none() {
            for o in outs {
                let f = self.seal(o);
                out.push(LinkOutput::Send(f));
            }
        }
        out
    }
}

fn draw<const N: usize>(entropy: &mut dyn Entropy) -> [u8; N] {
    let mut b = [0u8; N];
    entropy.fill(&mut b);
    b
}

/// What the client side sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    /// 0x1A opened: the link is keyed
    SignedIn { gcm_key: Key16, base_nonce: Nonce12 },
    /// a server message (after decryption)
    Message {
        frame_type: u8,
        header: InnerHeader,
        payload: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    #[error("hello reply: {0}")]
    HelloReply(String),
    #[error("server frame does not verify with the server->client nonce")]
    Decrypt,
    #[error("encrypted frame before the hello reply")]
    NotKeyed,
    #[error("inner header: {0}")]
    Inner(#[from] super::frame::InnerError),
}

/// The client side of the sign-in (selftest.py `BapClientModel`; the console's own code in run_bap_client_code.py): for the
/// wave-2 replay harness, to drive the server like a console. Ids count up from 0 over every message the client sends.
#[derive(Debug)]
pub struct SignInClient {
    keys: EnvelopeKeys,
    token: Vec<u8>,
    kind: u64,
    next_id: u32,
    hello_id: Option<u32>,
    gcm: Option<GcmSession>,
}

impl SignInClient {
    /// `keys` and `token` = the sign-on reply's fields 2.2, 2.3 and 2.4; `kind` 1 = gateway link, 2 = activity-host link.
    pub fn new(keys: EnvelopeKeys, token: Vec<u8>, kind: u64) -> Self {
        Self {
            keys,
            token,
            kind,
            next_id: 0,
            hello_id: None,
            gcm: None,
        }
    }

    /// The 0x19 frame (type 2).
    pub fn hello(&mut self) -> Vec<u8> {
        let id = self.next_id;
        self.hello_id = Some(id);
        build_message(
            M_HELLO,
            id,
            &encode_hello(&self.token, self.kind),
            None,
            FRAME_HELLO,
        )
    }

    pub fn signed_in(&self) -> bool {
        self.gcm.is_some()
    }

    /// The id the next message will carry.
    pub fn next_id(&self) -> u32 {
        self.next_id
    }

    /// Seals a client message (type 1) and returns (its id, the frame).
    pub fn send(&mut self, msg: u16, payload: &[u8]) -> Result<(u32, Vec<u8>), ClientError> {
        let gcm = self.gcm.as_mut().ok_or(ClientError::NotKeyed)?;
        let id = self.next_id;
        let mut inner = inner_header(msg, id, None);
        inner.extend_from_slice(payload);
        self.next_id = self.next_id.wrapping_add(1);
        Ok((id, gcm.seal(&inner)))
    }

    /// One server frame.
    pub fn on_frame(&mut self, frame: &Frame) -> Result<ClientEvent, ClientError> {
        let body = if frame.frame_type == FRAME_GCM {
            self.gcm
                .as_mut()
                .ok_or(ClientError::NotKeyed)?
                .open(&frame.payload)
                .map_err(|_| ClientError::Decrypt)?
        } else {
            frame.payload.clone()
        };
        let (header, payload) = parse_inner(&body)?;
        if header.msg == M_HELLO_RSP && self.gcm.is_none() {
            if Some(header.id) != self.hello_id || header.status != Some(STATUS_OK) {
                return Err(ClientError::HelloReply(format!(
                    "id {} status {:?}",
                    header.id, header.status
                )));
            }
            let plain = envelope_open(&self.keys, payload)
                .map_err(|e| ClientError::HelloReply(e.to_string()))?;
            if plain.len() != 28 {
                return Err(ClientError::HelloReply(format!(
                    "envelope plaintext {} bytes",
                    plain.len()
                )));
            }
            let base_nonce: Nonce12 = plain[..12]
                .try_into()
                .map_err(|_| ClientError::HelloReply("nonce".into()))?;
            let gcm_key: Key16 = plain[12..]
                .try_into()
                .map_err(|_| ClientError::HelloReply("key".into()))?;
            self.gcm = Some(GcmSession::new(Side::Client, gcm_key, base_nonce));
            self.next_id = self.next_id.wrapping_add(1);
            return Ok(ClientEvent::SignedIn {
                gcm_key,
                base_nonce,
            });
        }
        Ok(ClientEvent::Message {
            frame_type: frame.frame_type,
            header,
            payload: payload.to_vec(),
        })
    }
}
