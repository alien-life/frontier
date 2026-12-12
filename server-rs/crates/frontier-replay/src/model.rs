//! The extracted form of one recorded connection (NOTES_V3 V3-1): what the client sent, with timing, and the few facts of what the
//! Python answered that a replay needs to rewrite server-assigned values (host ids, membership generations, account ids).

use serde::{Deserialize, Serialize};

/// What a connection carried (decided from the log lines seen on it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnKind {
    /// HTTP: sign-on, Demonware auth, content manifest
    Http,
    /// raw TCP (the Demonware lobby, 3074)
    Raw,
    /// BAP gateway link (hello kind 1)
    Gateway,
    /// BAP activity-host link (hello kind 2)
    ActivityHost,
    /// BAP link whose hello is not in the log
    Bap,
    /// nothing replayable seen (echo probes, refused, ...)
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preamble {
    pub ip: String,
    pub port: u16,
    pub host: String,
    /// Xenia prints its int socket id: negative values occur (-134217216 on prod 2026-10-24)
    pub sock_id: i64,
}

impl Preamble {
    /// wire.py make_tcp_preamble
    pub fn line(&self) -> Vec<u8> {
        format!(
            "SRE1 TCP {} {} {} {}\n",
            self.ip,
            self.port,
            if self.host.is_empty() {
                "-"
            } else {
                &self.host
            },
            self.sock_id
        )
        .into_bytes()
    }
}

/// One client -> server item, `t` = seconds since the connection opened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum C2s {
    Http {
        t: f64,
        method: String,
        target: String,
        headers: Vec<(String, String)>,
        body: String,
    },
    Raw {
        t: f64,
        hex: String,
    },
    /// One decrypted BAP message as `bap_message` logged it (`n` = the link's message counter, from 1).
    Bap {
        t: f64,
        n: u64,
        msg: u16,
        id: u32,
        frame_type: u8,
        /// 0x08's header u64 (the host id)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra: Option<u64>,
        hex: String,
        /// hello (0x19): the link kind (1 gateway, 2 activity host)
        #[serde(default, skip_serializing_if = "Option::is_none")]
        hello_kind: Option<u64>,
    },
}

impl C2s {
    pub fn t(&self) -> f64 {
        match self {
            C2s::Http { t, .. } | C2s::Raw { t, .. } | C2s::Bap { t, .. } => *t,
        }
    }
}

/// One server -> client fact the Python logged (not the whole bytes: ah_send / ws_reply hex is cut at 512 bytes in the logs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct S2c {
    pub t: f64,
    /// `http`, `raw`, `bap:0x13` (bap_reply), `ws:503` (ws_reply), `push` (ws_push), `ah:11` (ah_send kind), `ah_mgr` (0x07)
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// 0x07: the host id; ws 503: the account id
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u64>,
    /// kind 11: the membership generation (bits 1..33 of the body)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation: Option<u32>,
}

/// One recorded connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnRecord {
    /// `<stream>#<segment>` (a stream = one directory's log files in rotation order; a segment = one server process)
    pub source: String,
    pub conn: String,
    /// the gateway's SRX1 identity (`tcp_open` identity), 16 upper-case hex digits; "0000000000000000" without a gateway
    pub xuid: String,
    pub kind: ConnKind,
    /// the emulator's SRE1 funnel preamble the gateway passed on (`tcp_open` preamble: true): the original address the console
    /// dialled; the Python routes by it (3074 = lobby). Sent after the SRX1 line exactly as recorded (sock_id may be negative).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preamble: Option<Preamble>,
    /// wall time of tcp_open (unix seconds)
    pub open_ts: f64,
    pub close_ts: Option<f64>,
    pub c2s: Vec<C2s>,
    pub s2c: Vec<S2c>,
    /// number of leading c2s items that are whole (all of them when the record is complete)
    pub complete_prefix: usize,
    /// why the record is not completely replayable (empty = complete)
    pub problems: Vec<String>,
}

impl ConnRecord {
    pub fn is_complete(&self) -> bool {
        self.problems.is_empty()
    }
    pub fn duration(&self) -> f64 {
        self.close_ts
            .map(|c| c - self.open_ts)
            .unwrap_or_else(|| self.c2s.last().map(C2s::t).unwrap_or(0.0))
    }
}

/// A player's connections within one server process: what a replay drives together (shared sign-on token, rewrite table).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionInfo {
    /// `<source>/<xuid>`
    pub id: String,
    pub source: String,
    pub xuid: String,
    pub start_ts: f64,
    pub end_ts: f64,
    pub conns: Vec<String>,
    /// BAP messages the client sent that are whole (the replayable part)
    pub messages: usize,
    pub has_signon: bool,
    pub gateway_links: usize,
    pub ah_links: usize,
    pub replayable: bool,
    pub problems: Vec<String>,
}
