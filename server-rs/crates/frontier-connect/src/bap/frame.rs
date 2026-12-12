//! BAP ("Bungie Access Protocol") framing (destiny_re/server/sre_server/bap.py).
//!
//! ```text
//! outer:  u8 magic = 1 | u8 frame_type (0 or 2 = plaintext, 1 = AES-128-GCM) | u32be length | payload
//! inner:  u16be message type | u32be id | body                  (requests, notifications)
//!         u16be message type | u32be id | u16be status | body   (responses; 200 = ok)
//!         u16be message type | u32be id | u64be | body          (0x08, the client's activity messages: header codec 3)
//! frame type 1: payload = 16-byte GCM tag | ciphertext of the inner part (no AAD)
//! ```
//! The type tables are what the client's class getters name (header codec 1 / 2 / 3), executed in
//! research/run_bap_code.py; the names are the client's own (game/bap_message_ids.txt).

use thiserror::Error;

pub const MAGIC: u8 = 1;
pub const HEADER_LEN: usize = 6;
pub const FRAME_PLAIN: u8 = 0;
pub const FRAME_GCM: u8 = 1;
pub const FRAME_HELLO: u8 = 2;
/// bap.py MAX_LENGTH
pub const MAX_LENGTH: u32 = 4 * 1024 * 1024;
pub const STATUS_OK: u16 = 200;

/// bap.py REQUEST_TYPES: header codec 1 (6-byte inner header), each answered by type + 1.
pub const REQUEST_TYPES: [u16; 14] = [
    0x06, 0x0A, 0x0C, 0x0E, 0x10, 0x12, 0x15, 0x17, 0x19, 0x79, 0xAB, 0xFA, 0x12C, 0x12E,
];
/// bap.py RESPONSE_TYPES: header codec 2 (8-byte inner header with status).
pub const RESPONSE_TYPES: [u16; 12] = [
    0x07, 0x0B, 0x0D, 0x0F, 0x11, 0x13, 0x16, 0x18, 0x1A, 0x7A, 0xFB, 0x12F,
];
/// bap.py LONG_HEADER_TYPES: header codec 3 (14 bytes: u16 type | u32 id | u64).
pub const LONG_HEADER_TYPES: [u16; 1] = [0x08];
/// bap.py SIGNIN_TYPES: the client keeps the sign-in requests in their own response queue (read in 0x7C3458, run H16).
pub const SIGNIN_TYPES: [u16; 4] = [0x19, 0x79, 0xFA, 0x12E];

pub fn is_request(msg: u16) -> bool {
    REQUEST_TYPES.contains(&msg)
}

pub fn is_response(msg: u16) -> bool {
    RESPONSE_TYPES.contains(&msg)
}

/// bap.py `header_length`: length of the inner header of a message of this type.
pub fn header_length(msg: u16) -> usize {
    if is_response(msg) {
        8
    } else if LONG_HEADER_TYPES.contains(&msg) {
        14
    } else {
        6
    }
}

/// bap.py `response_type_for`: the response type the client expects for a request type (request + 1), or `None`.
pub fn response_type_for(msg: u16) -> Option<u16> {
    (is_request(msg) && is_response(msg.wrapping_add(1))).then(|| msg + 1)
}

/// bap.py MESSAGE_NAMES (c = client, b = BAP, ah = activity host, ws = world server, qz = queuez, x = xetrov).
pub fn message_name(msg: u16) -> Option<&'static str> {
    Some(match msg {
        0 => "none",
        3 => "c->b goodbye not",
        6 => "c->ah mgr req",
        7 => "c->ah mgr rsp",
        8 => "c->ah not",
        9 => "b->c not",
        10 => "c->ws req",
        11 => "c->ws rsp",
        12 => "c->b sub req",
        13 => "c->b sub rsp",
        14 => "c->b unsubscribe req",
        15 => "c->b unsubscribe rsp",
        16 => "c->b ahp req",
        17 => "c->b ahp rsp",
        18 => "c->b client_config req",
        19 => "c->b client_config rsp",
        20 => "b->c shutdown not",
        21 => "c->b upo req",
        22 => "c->b upo rsp",
        23 => "c->b acct_id_trans req",
        24 => "c->b acct_id_trans rsp",
        25 => "b->c shello req",
        26 => "b->c shello rsp",
        27..=29 => "b->c log not",
        100 => "ah->c not",
        102 => "ah->c log not",
        110 => "s->ws req",
        112 => "s->ws rsp",
        121 => "c->b qz_reg req",
        122 => "c->b qz_reg rsp",
        123 => "qz->c update not",
        124 => "qz->c sub lost not",
        150 => "b->ah mgr req",
        151 => "b->ah mgr rsp",
        153 => "b->ah mgr hoff",
        160 => "b->ah not",
        161 => "b->ah req",
        162 => "b->ah rsp",
        170 => "s->x not",
        171 => "c->x not",
        250 => "echo req",
        251 => "echo rsp",
        300 => "c->b irc not",
        301 => "b->c rrc not",
        302 => "c->b rrc req",
        303 => "b->c rrc rsp",
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FrameError {
    #[error("bad BAP magic 0x{0:02x}")]
    BadMagic(u8),
    #[error("BAP length {0} too large")]
    TooLong(u32),
    #[error("header shorter than 6 bytes")]
    Short,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub frame_type: u8,
    pub length: u32,
}

/// bap.py `parse_header`. Any frame type passes (the handler treats every type but 1 as plaintext), as in the Python.
pub fn parse_header(header: &[u8]) -> Result<FrameHeader, FrameError> {
    if header.len() < HEADER_LEN {
        return Err(FrameError::Short);
    }
    if header[0] != MAGIC {
        return Err(FrameError::BadMagic(header[0]));
    }
    let length = u32::from_be_bytes([header[2], header[3], header[4], header[5]]);
    if length > MAX_LENGTH {
        return Err(FrameError::TooLong(length));
    }
    Ok(FrameHeader {
        frame_type: header[1],
        length,
    })
}

/// bap.py `looks_like_bap`: a cheap test on the first 6 bytes of a stream.
pub fn looks_like_bap(buf: &[u8]) -> bool {
    if buf.len() < HEADER_LEN || buf[0] != MAGIC || buf[1] > 2 {
        return false;
    }
    let length = u32::from_be_bytes([buf[2], buf[3], buf[4], buf[5]]);
    (6..=MAX_LENGTH).contains(&length)
}

/// One outer frame as read from the stream: its type and the bytes after the 6-byte header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub frame_type: u8,
    pub payload: Vec<u8>,
}

impl Frame {
    /// The frame as it was on the wire (header + payload), what the Python logs as `raw`.
    pub fn to_bytes(&self) -> Vec<u8> {
        encode_frame(self.frame_type, &self.payload)
    }
}

/// The outer frame around `payload` (handlers/bap.py `build_frame`).
pub fn encode_frame(frame_type: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.push(MAGIC);
    out.push(frame_type);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// The inner header (handlers/bap.py `inner_header`).
pub fn inner_header(msg: u16, id: u32, status: Option<u16>) -> Vec<u8> {
    let mut out = Vec::with_capacity(8);
    out.extend_from_slice(&msg.to_be_bytes());
    out.extend_from_slice(&id.to_be_bytes());
    if let Some(s) = status {
        out.extend_from_slice(&s.to_be_bytes());
    }
    out
}

/// A whole plaintext message frame (bap.py `build_frame`: inner header + body inside an outer frame of `frame_type`).
pub fn build_message(
    msg: u16,
    id: u32,
    body: &[u8],
    status: Option<u16>,
    frame_type: u8,
) -> Vec<u8> {
    let mut inner = inner_header(msg, id, status);
    inner.extend_from_slice(body);
    encode_frame(frame_type, &inner)
}

/// A decoded inner header (handlers/bap.py `Session.open`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InnerHeader {
    pub msg: u16,
    pub id: u32,
    /// responses only
    pub status: Option<u16>,
    /// 0x08 only (the u64 of header codec 3; zero from the client's senders)
    pub extra: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum InnerError {
    #[error("inner header shorter than 6 bytes")]
    Short,
    #[error("inner header shorter than its message type needs")]
    ShortForType,
}

/// Splits an inner message (plaintext, or decrypted) into its header and payload, with the length the type needs.
pub fn parse_inner(body: &[u8]) -> Result<(InnerHeader, &[u8]), InnerError> {
    if body.len() < 6 {
        return Err(InnerError::Short);
    }
    let msg = u16::from_be_bytes([body[0], body[1]]);
    let id = u32::from_be_bytes([body[2], body[3], body[4], body[5]]);
    let offset = header_length(msg);
    if body.len() < offset {
        return Err(InnerError::ShortForType);
    }
    let (status, extra) = match offset {
        8 => (Some(u16::from_be_bytes([body[6], body[7]])), None),
        14 => (
            None,
            Some(u64::from_be_bytes(body[6..14].try_into().unwrap_or([0; 8]))),
        ),
        _ => (None, None),
    };
    Ok((
        InnerHeader {
            msg,
            id,
            status,
            extra,
        },
        &body[offset..],
    ))
}

/// What the decoder hands out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    Frame(Frame),
    /// The next 6 bytes are not a BAP header (server.py `bap_desync`): the decoder stops; [`BapDecoder::take_buffer`] holds
    /// every byte from there (the Python goes on as a raw stream with them).
    Desync {
        error: FrameError,
        head: Vec<u8>,
    },
}

/// Incremental frame decoder: push bytes as they arrive, take whole frames out. Never panics, never allocates more than one
/// frame's length beyond what was pushed.
#[derive(Debug, Default)]
pub struct BapDecoder {
    buf: Vec<u8>,
    pos: usize,
    desynced: bool,
}

impl BapDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, data: &[u8]) {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        }
        self.buf.extend_from_slice(data);
    }

    /// The next whole frame, a desync, or `None` (need more bytes).
    pub fn next_frame(&mut self) -> Option<Decoded> {
        if self.desynced {
            return None;
        }
        let avail = &self.buf[self.pos..];
        if avail.len() < HEADER_LEN {
            return None;
        }
        let header = match parse_header(&avail[..HEADER_LEN]) {
            Ok(h) => h,
            Err(error) => {
                self.desynced = true;
                return Some(Decoded::Desync {
                    error,
                    head: avail[..avail.len().min(16)].to_vec(),
                });
            }
        };
        let total = HEADER_LEN + header.length as usize;
        if avail.len() < total {
            return None;
        }
        let frame = Frame {
            frame_type: header.frame_type,
            payload: avail[HEADER_LEN..total].to_vec(),
        };
        self.pos += total;
        if self.pos > 64 * 1024 && self.pos * 2 > self.buf.len() {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        Some(Decoded::Frame(frame))
    }

    /// Pushes `data` and returns every frame it completes (and a final desync, if any).
    pub fn push_frames(&mut self, data: &[u8]) -> Vec<Decoded> {
        self.push(data);
        std::iter::from_fn(|| self.next_frame()).collect()
    }

    /// True when a whole frame (or a desync) is waiting (server.py `_bap_frame_waiting`).
    pub fn frame_waiting(&self) -> bool {
        let avail = &self.buf[self.pos..];
        if avail.len() < HEADER_LEN {
            return false;
        }
        match parse_header(&avail[..HEADER_LEN]) {
            Ok(h) => avail.len() >= HEADER_LEN + h.length as usize,
            Err(_) => true,
        }
    }

    /// Bytes buffered and not yet handed out.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Takes every buffered byte (after a desync: the stream continues as raw bytes).
    pub fn take_buffer(&mut self) -> Vec<u8> {
        let out = self.buf[self.pos..].to_vec();
        self.buf.clear();
        self.pos = 0;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables() {
        assert_eq!(header_length(0x0B), 8);
        assert_eq!(header_length(0x08), 14);
        assert_eq!(header_length(0x0A), 6);
        assert_eq!(response_type_for(0x19), Some(0x1A));
        assert_eq!(response_type_for(0xAB), None); // 0xAC is no response type
        assert_eq!(response_type_for(0x12C), None);
        assert_eq!(response_type_for(0x08), None);
        assert_eq!(message_name(25), Some("b->c shello req"));
        assert_eq!(message_name(28), Some("b->c log not"));
        assert_eq!(message_name(999), None);
    }

    #[test]
    fn header_and_inner() {
        let f = build_message(0x1A, 7, b"xy", Some(200), 2);
        assert_eq!(f[..6], [1, 2, 0, 0, 0, 10]);
        let h = parse_header(&f[..6]).unwrap();
        assert_eq!((h.frame_type, h.length), (2, 10));
        let (inner, body) = parse_inner(&f[6..]).unwrap();
        assert_eq!(
            (inner.msg, inner.id, inner.status, body),
            (0x1A, 7, Some(200), b"xy".as_slice())
        );
        let long = [&inner_header(8, 3, None)[..], &[0u8; 8], b"ab"].concat();
        let (inner, body) = parse_inner(&long).unwrap();
        assert_eq!((inner.extra, body), (Some(0), b"ab".as_slice()));
        assert_eq!(
            parse_inner(&inner_header(0x0B, 1, None)),
            Err(InnerError::ShortForType)
        );
        assert_eq!(
            parse_header(&[2, 0, 0, 0, 0, 0]),
            Err(FrameError::BadMagic(2))
        );
        assert_eq!(
            parse_header(&[1, 0, 0, 0x40, 0, 1]),
            Err(FrameError::TooLong(0x400001))
        );
        assert!(looks_like_bap(&[1, 1, 0, 0, 0, 6]));
        assert!(!looks_like_bap(&[1, 3, 0, 0, 0, 6]));
        assert!(!looks_like_bap(&[1, 1, 0, 0, 0, 5]));
    }

    #[test]
    fn decoder_split_and_coalesced() {
        let a = build_message(30, 1, &(0..128).collect::<Vec<u8>>(), None, 2);
        let b = build_message(25, 2, b"token", None, 2);
        let mut d = BapDecoder::new();
        assert!(d.push_frames(&a[..5]).is_empty());
        assert!(!d.frame_waiting());
        let got = d.push_frames(&[&a[5..], &b[..]].concat());
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0],
            Decoded::Frame(Frame {
                frame_type: 2,
                payload: a[6..].to_vec()
            })
        );
        assert_eq!(d.buffered(), 0);
        // desync keeps the bytes
        let got = d.push_frames(b"\x09junk");
        assert!(got.is_empty());
        let got = d.push_frames(b"more");
        assert!(matches!(got[..], [Decoded::Desync { .. }]));
        assert_eq!(d.take_buffer(), b"\x09junkmore");
    }
}
