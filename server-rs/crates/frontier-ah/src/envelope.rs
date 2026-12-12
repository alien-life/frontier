//! The BAP payloads around activity messages: 0x08 / 0x09 (one activity message), 0x06 / 0x07 (manager request / reply),
//! 0x10 / 0x11 (the gateway's "where is the host").
//!
//! Mirrors `destiny_re/tools/ah_ref.py` (`notification`, `parse_client_notification`, `manager_reply`,
//! `parse_manager_request`, `ahp_reply`, `parse_ahp_request`) and `sre_server/activityhost.py` `_notify`.

use crate::error::AhError;
use crate::kinds::MAX_BODY;

/// BAP message types of the activity host (`ah_ref.AHP_REQ` ...).
pub mod bap {
    /// client -> gateway: u64 host id (0 on a fresh launch)
    pub const AHP_REQUEST: u8 = 0x10;
    /// gateway -> client: 16 bytes
    pub const AHP_REPLY: u8 = 0x11;
    /// client -> host: request_activity_host, 0xC1F bytes
    pub const MANAGER_REQUEST: u8 = 0x06;
    /// host -> client: start_activity_host_response, 0x89 bytes
    pub const MANAGER_REPLY: u8 = 0x07;
    /// client -> host: one activity message
    pub const CLIENT_NOTIFICATION: u8 = 0x08;
    /// host -> client: one activity message
    pub const HOST_NOTIFICATION: u8 = 0x09;
}

pub const MANAGER_REQUEST_SIZE: usize = 0xC1F;
pub const MANAGER_REPLY_SIZE: usize = 0x89;
/// `u8 1 | u64 session | u32 kind | u32 length`
pub const HOST_HEADER: usize = 17;

/// One host -> client activity message as it travels in BAP 0x09.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostNotification<'a> {
    /// The session id the client files the message under (join_result +8; before a join the host id).
    pub session: u64,
    pub kind: u32,
    pub body: &'a [u8],
}

/// BAP 0x09 payload: `u8 1 | u64 session | u32 kind | u32 length | body` (ah_ref.notification; at most 0x1DFF0 body bytes).
pub fn build_host_notification(session: u64, kind: u32, body: &[u8]) -> Result<Vec<u8>, AhError> {
    let mut out = Vec::with_capacity(HOST_HEADER + body.len());
    write_host_notification(&mut out, session, kind, body)?;
    Ok(out)
}

/// As [`build_host_notification`], appending to `out` (no allocation when it has room).
pub fn write_host_notification(
    out: &mut Vec<u8>,
    session: u64,
    kind: u32,
    body: &[u8],
) -> Result<(), AhError> {
    if body.len() > MAX_BODY {
        return Err(AhError::BodyTooLong(body.len()));
    }
    out.push(1);
    out.extend_from_slice(&session.to_be_bytes());
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(body);
    Ok(())
}

/// The reverse of [`build_host_notification`] (for replay and tests; the server never receives one).
pub fn parse_host_notification(payload: &[u8]) -> Result<HostNotification<'_>, AhError> {
    if payload.len() < HOST_HEADER {
        return Err(AhError::Truncated {
            what: "0x09 header",
            need: HOST_HEADER,
            have: payload.len(),
        });
    }
    if payload[0] != 1 {
        return Err(AhError::BadTag {
            what: "0x09",
            tag: payload[0],
        });
    }
    let session = be_u64(&payload[1..9]);
    let kind = be_u32(&payload[9..13]);
    let n = be_u32(&payload[13..17]) as usize;
    let body = payload
        .get(HOST_HEADER..HOST_HEADER + n)
        .ok_or(AhError::Truncated {
            what: "0x09 body",
            need: HOST_HEADER + n,
            have: payload.len(),
        })?;
    Ok(HostNotification {
        session,
        kind,
        body,
    })
}

/// One client -> host activity message (BAP 0x08 payload).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientNotification<'a> {
    pub kind: u32,
    /// tag 1 only: the activity connection's field +0x692C (the Python logs it as `word`).
    pub word: Option<u32>,
    pub body: &'a [u8],
}

/// BAP 0x08 payload -> (kind, word, body) (ah_ref.parse_client_notification): tag 1 `u32 kind | u32 length | u32 word | body`,
/// tag 2 `u32 kind | u32 length | body`.
///
/// Deviation: the Python slices `payload[13:13 + n]` and accepts a body shorter than its length field; this returns
/// [`AhError::Truncated`] instead (the client always sends whole bodies: every 0x08 of the corpus has length == rest).
pub fn parse_client_notification(payload: &[u8]) -> Result<ClientNotification<'_>, AhError> {
    let tag = *payload.first().ok_or(AhError::Truncated {
        what: "0x08 tag",
        need: 1,
        have: 0,
    })?;
    let (header, word) = match tag {
        1 => {
            if payload.len() < 13 {
                return Err(AhError::Truncated {
                    what: "0x08 header",
                    need: 13,
                    have: payload.len(),
                });
            }
            (13, Some(be_u32(&payload[9..13])))
        }
        2 => {
            if payload.len() < 9 {
                return Err(AhError::Truncated {
                    what: "0x08 header",
                    need: 9,
                    have: payload.len(),
                });
            }
            (9, None)
        }
        _ => return Err(AhError::BadTag { what: "0x08", tag }),
    };
    let kind = be_u32(&payload[1..5]);
    let n = be_u32(&payload[5..9]) as usize;
    let body = payload.get(header..header + n).ok_or(AhError::Truncated {
        what: "0x08 body",
        need: header + n,
        have: payload.len(),
    })?;
    Ok(ClientNotification { kind, word, body })
}

/// The client's 0x08 payload (for replay, load tests and tests): tag 1 when `word` is given, else tag 2.
pub fn build_client_notification(kind: u32, word: Option<u32>, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(13 + body.len());
    out.push(if word.is_some() { 1 } else { 2 });
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    if let Some(w) = word {
        out.extend_from_slice(&w.to_be_bytes());
    }
    out.extend_from_slice(body);
    out
}

/// BAP 0x07 payload, exactly 137 bytes: `u8 2 | u64 host id | 128 bytes NUL-terminated name` (ah_ref.manager_reply). Host id 0
/// is refused: the client ignores it and fails with 'timed_out_waiting_for_host_startup_response'.
pub fn manager_reply(host_id: u64, name: &[u8]) -> Result<[u8; MANAGER_REPLY_SIZE], AhError> {
    if host_id == 0 {
        return Err(AhError::Invalid("host id 0 is not accepted by the client"));
    }
    if name.len() > 127 {
        return Err(AhError::Invalid("name longer than 127 bytes"));
    }
    let mut out = [0u8; MANAGER_REPLY_SIZE];
    out[0] = 2;
    out[1..9].copy_from_slice(&host_id.to_be_bytes());
    out[9..9 + name.len()].copy_from_slice(name);
    Ok(out)
}

/// BAP 0x10 payload -> host id (ah_ref.parse_ahp_request). 0 = the client has no host yet and will ask the host link (0x06).
pub fn parse_ahp_request(payload: &[u8]) -> Result<u64, AhError> {
    if payload.len() != 8 {
        return Err(AhError::Truncated {
            what: "0x10 payload (8 bytes)",
            need: 8,
            have: payload.len(),
        });
    }
    Ok(be_u64(payload))
}

/// BAP 0x11 payload, exactly 16 bytes (ah_ref.ahp_reply): u64 id (MUST equal the request's, else the client times out), the
/// IPv4 address in network order, 2 bytes the client does not read, u16 port.
pub fn ahp_reply(host_id: u64, ip: [u8; 4], port: u16) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&host_id.to_be_bytes());
    out[8..12].copy_from_slice(&ip);
    out[14..16].copy_from_slice(&port.to_be_bytes());
    out
}

/// The outer layout of a BAP 0x06 payload (ah_ref.parse_manager_request, before its two inner decodes):
/// ```text
///     tag 1: u8 1 | u16 n | 0x200 bytes command line | block
///     tag 3: u8 3 | block | zero padding
///     block (0xA1C bytes): u16 options length | 0x200 bytes options | u16 stream length | 0x810 bytes stream | u64
/// ```
/// `options` is a WorldServer-style request (message 1303, definition 0x8080186E); `stream` is the bit-packed 0x750-byte struct
/// 0x808009C5 without presence flags. [`crate::client::decode_manager_request`] decodes both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerRequestRaw<'a> {
    pub tag: u8,
    /// tag 1: the command line without its terminator (`n - 1` bytes)
    pub command_line: Option<&'a [u8]>,
    pub options: &'a [u8],
    pub stream: &'a [u8],
    pub trailer: u64,
}

pub fn parse_manager_request_raw(payload: &[u8]) -> Result<ManagerRequestRaw<'_>, AhError> {
    if payload.len() != MANAGER_REQUEST_SIZE {
        return Err(AhError::Truncated {
            what: "0x06 payload (0xC1F bytes)",
            need: MANAGER_REQUEST_SIZE,
            have: payload.len(),
        });
    }
    let tag = payload[0];
    let (command_line, block) = match tag {
        1 => {
            let n = u16::from_be_bytes([payload[1], payload[2]]) as usize;
            let line = &payload[3..3 + 0x200];
            (
                Some(&line[..n.saturating_sub(1).min(0x200)]),
                &payload[0x203..],
            )
        }
        3 => (None, &payload[1..1 + 0xA1C]),
        _ => {
            return Err(AhError::BadTag {
                what: "0x06 (the client writes 1 or 3)",
                tag,
            })
        }
    };
    let olen = u16::from_be_bytes([block[0], block[1]]) as usize;
    let slen = u16::from_be_bytes([block[0x202], block[0x203]]) as usize;
    // the Python slices; a length past the field is cut at the field (as Python's slice would at the block's end)
    let options = &block[2..(2 + olen).min(block.len())];
    let stream = &block[0x204..(0x204 + slen).min(block.len())];
    let trailer = be_u64(&block[0xA14..0xA1C]);
    Ok(ManagerRequestRaw {
        tag,
        command_line,
        options,
        stream,
        trailer,
    })
}

pub(crate) fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

pub(crate) fn be_u64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[..8]);
    u64::from_be_bytes(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    // the checks of ah_ref._selftest that need no codec
    #[test]
    fn ahp_reply_is_16_bytes() {
        let r = ahp_reply(7, [127, 0, 0, 1], 7501);
        assert_eq!(r.to_vec(), hex("00000000000000077f00000100001d4d"));
        assert_eq!(parse_ahp_request(&7u64.to_be_bytes()).unwrap(), 7);
        assert!(parse_ahp_request(&[0; 7]).is_err());
    }

    #[test]
    fn manager_reply_layout() {
        let r = manager_reply(0x1122_3344_5566_7788, b"host").unwrap();
        assert_eq!(r.len(), MANAGER_REPLY_SIZE);
        assert_eq!(r[0], 2);
        assert_eq!(&r[9..13], b"host");
        assert!(manager_reply(0, b"").is_err());
        assert!(manager_reply(1, &[b'a'; 128]).is_err());
    }

    #[test]
    fn host_notification_round_trip() {
        let n = build_host_notification(5, 4, b"abc").unwrap();
        let mut want = vec![1u8];
        want.extend_from_slice(&5u64.to_be_bytes());
        want.extend_from_slice(&4u32.to_be_bytes());
        want.extend_from_slice(&3u32.to_be_bytes());
        want.extend_from_slice(b"abc");
        assert_eq!(n, want);
        let p = parse_host_notification(&n).unwrap();
        assert_eq!((p.session, p.kind, p.body), (5, 4, &b"abc"[..]));
        assert!(build_host_notification(1, 1, &vec![0; MAX_BODY + 1]).is_err());
    }

    #[test]
    fn client_notification_tags() {
        let mut a = vec![1u8];
        a.extend_from_slice(&17u32.to_be_bytes());
        a.extend_from_slice(&2u32.to_be_bytes());
        a.extend_from_slice(&9u32.to_be_bytes());
        a.extend_from_slice(b"xy");
        let p = parse_client_notification(&a).unwrap();
        assert_eq!((p.kind, p.word, p.body), (17, Some(9), &b"xy"[..]));
        assert_eq!(build_client_notification(17, Some(9), b"xy"), a);
        let b = build_client_notification(3, None, b"z");
        let p = parse_client_notification(&b).unwrap();
        assert_eq!((p.kind, p.word, p.body), (3, None, &b"z"[..]));
        assert!(parse_client_notification(&[]).is_err());
        assert!(parse_client_notification(&[3, 0, 0]).is_err());
        assert!(parse_client_notification(&a[..a.len() - 1]).is_err());
    }

    #[test]
    fn random_input_never_panics() {
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        for len in 0..200usize {
            let buf: Vec<u8> = (0..len)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x & 0xFF) as u8
                })
                .collect();
            let _ = parse_client_notification(&buf);
            let _ = parse_host_notification(&buf);
            let _ = parse_ahp_request(&buf);
        }
        let mut m = vec![1u8; MANAGER_REQUEST_SIZE];
        m[1] = 0xFF;
        m[2] = 0xFF;
        assert!(parse_manager_request_raw(&m).is_ok());
        m[0] = 9;
        assert!(parse_manager_request_raw(&m).is_err());
    }

    pub(crate) fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
}
