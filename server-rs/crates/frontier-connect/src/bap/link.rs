//! Gateway-link helpers around the WorldServer: the log decoding of client messages and the small built-in answers
//! (handlers/bap.py `describe`, `parse_acct_ids`, `_acct_reply`, `_config_reply`, `client_error_report`; the 360's id
//! widening of handlers/bap_x360.py, FINDINGS X82).

use std::collections::HashMap;

use serde_json::{json, Value};

use super::signin::{parse_hello, Hello, Role};
use crate::note::{opt, Note};
use crate::{hex, pb};

pub const M_WS_REQ: u16 = 0x0A;
pub const M_CONFIG_REQ: u16 = 0x12;
pub const M_ACCT_REQ: u16 = 0x17;
/// activityhost.py BAP_AHP_REQ: "where is the activity host" (u64 host id)
pub const M_AHP_REQ: u16 = 0x10;
pub const M_CLIENT_ERROR: u16 = 0xAB;
pub const PLATFORM_ID_SIZE: usize = 36;
pub const XUID_SIZE: usize = 8;

/// handlers/bap.py `describe`: the decoded fields the `bap_message` note carries for this message, and the hello when it is
/// one.
pub fn describe(msg: u16, payload: &[u8]) -> (Vec<(&'static str, Value)>, Option<Hello>) {
    let mut out: Vec<(&'static str, Value)> = Vec::new();
    match msg {
        0x19 => match parse_hello(payload) {
            Ok(h) => {
                out.push(("token", opt(h.token.as_deref().map(hex))));
                out.push(("kind", opt(h.kind)));
                out.push(("field3", h.field3.clone().unwrap_or(Value::Null)));
                out.push(("field4", h.field4.clone().unwrap_or(Value::Null)));
                let other: Vec<Value> = h
                    .other
                    .iter()
                    .map(|(f, w)| json!({"field": f, "wire": w}))
                    .collect();
                out.push((
                    "other_fields",
                    if other.is_empty() {
                        Value::Null
                    } else {
                        Value::from(other)
                    },
                ));
                return (out, Some(h));
            }
            Err(e) => out.push(("undecodable", Value::from(e.to_string()))),
        },
        0x12E if payload.len() == 40 => {
            out.push((
                "record_length",
                json!(u16::from_be_bytes([payload[0], payload[1]])),
            ));
            out.push(("address_record", json!(hex(&payload[2..38]))));
            out.push((
                "trailer",
                json!(u16::from_be_bytes([payload[38], payload[39]])),
            ));
        }
        M_WS_REQ if payload.len() >= 2 => {
            // a bit stream, most significant bit first, that starts with the 16-bit message number
            out.push((
                "ws_message",
                json!(u16::from_be_bytes([payload[0], payload[1]])),
            ));
            out.push(("ws_body", json!(hex(&payload[2..]))));
            out.push(("ws_body_bits", json!(8 * (payload.len() - 2))));
        }
        M_CONFIG_REQ if payload.len() == 8 => {
            out.push((
                "client_config_id",
                json!(u64::from_be_bytes(payload.try_into().unwrap_or([0; 8]))),
            ));
        }
        M_ACCT_REQ => match parse_acct_ids(payload) {
            None => out.push((
                "undecodable",
                json!("expected u16 count | u8 id type | u8 0xFF | count x 36-byte platform id"),
            )),
            Some(ids) => {
                out.push(("id_type", json!(payload[2])));
                out.push((
                    "ids",
                    Value::from(ids.iter().map(|i| hex(i)).collect::<Vec<_>>()),
                ));
                out.push((
                    "ids_text",
                    Value::from(ids.iter().map(|i| platform_text(i)).collect::<Vec<_>>()),
                ));
            }
        },
        M_AHP_REQ if payload.len() == 8 => {
            out.push((
                "host_id",
                json!(u64::from_be_bytes(payload.try_into().unwrap_or([0; 8]))),
            ));
        }
        M_CLIENT_ERROR => out.push(("protobuf", pb::try_decode(payload))),
        _ => {}
    }
    (out, None)
}

/// The text of a platform id up to its first zero byte, latin-1 (the Python's `split(b"\0")[0].decode("latin-1")`).
pub fn platform_text(id: &[u8]) -> String {
    id.iter()
        .take_while(|&&b| b != 0)
        .map(|&b| b as char)
        .collect()
}

/// BAP 0x17 payload -> its platform ids, 36 bytes each (handlers/bap.py `parse_acct_ids`), or the 360's 8-byte XUIDs widened
/// with zeros to 36 (handlers/bap_x360.py: `0001 01 ff 0009000000d35771`, FINDINGS X82). `None` = undecodable.
pub fn parse_acct_ids(payload: &[u8]) -> Option<Vec<[u8; PLATFORM_ID_SIZE]>> {
    if payload.len() < 4 || payload[3] != 0xFF {
        return None;
    }
    let count = u16::from_be_bytes([payload[0], payload[1]]) as usize;
    let body = &payload[4..];
    if body.len() == count * PLATFORM_ID_SIZE {
        return Some(
            body.chunks(PLATFORM_ID_SIZE)
                .map(|c| c.try_into().unwrap_or([0; PLATFORM_ID_SIZE]))
                .collect(),
        );
    }
    if count == 0 || body.len() != count * XUID_SIZE {
        return None;
    }
    Some(
        body.chunks(XUID_SIZE)
            .map(|c| {
                let mut id = [0u8; PLATFORM_ID_SIZE];
                id[..XUID_SIZE].copy_from_slice(c);
                id
            })
            .collect(),
    )
}

/// One account id of a 0x18 reply and where it came from (for the note).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcctLookup {
    pub account_id: u64,
    /// "account of this server process" | "rule setting ws_account_id" | "derived (no login of this platform id yet)" |
    /// "rule setting acct_id_unknown"
    pub source: &'static str,
}

/// handlers/bap.py `_acct_reply`: BAP 0x17 -> the 0x18 payload (the request's header and ids as sent, then one u64 account id
/// per id) and its `bap_acct_ids` note. `lookup` answers per 36-byte platform id (the account store is frontier-server's).
pub fn acct_reply(
    payload: &[u8],
    mut lookup: impl FnMut(&[u8; PLATFORM_ID_SIZE]) -> AcctLookup,
) -> Option<(Vec<u8>, Note)> {
    let ids = parse_acct_ids(payload)?;
    let mut out = payload.to_vec();
    let mut rows = Vec::new();
    for pid in &ids {
        let a = lookup(pid);
        out.extend_from_slice(&a.account_id.to_be_bytes());
        rows.push(
            json!({"platform_text": platform_text(pid), "account_id": a.account_id,
                         "account_hex": format!("0x{:016X}", a.account_id), "source": a.source}),
        );
    }
    let note = Note::new("bap_acct_ids")
        .with("count", ids.len())
        .with("id_type", payload[2])
        .with("accounts", Value::from(rows))
        .with("size", out.len())
        .with(
            "basis",
            "layout executed on the client's 0x18 decoder; that the u64 is the account id is read in other builds' servers",
        );
    Some((out, note))
}

/// sre_server/gamestate.py `auto_account_id`: a stable, positive, non-zero 64-bit id derived from the platform id.
pub fn auto_account_id(platform_id: &[u8]) -> u64 {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(b"destiny_re account:");
    h.update(platform_id);
    let d = h.finalize();
    let mut six = [0u8; 8];
    six[2..].copy_from_slice(&d[..6]);
    0x0100_0000_0000_0000 | u64::from_be_bytes(six)
}

/// handlers/bap.py `_config_reply`: BAP 0x12 (one u64) -> the 0x13 payload, nanopb {1: u64, 2: version [, 3: Engine
/// Configuration]}, and its note. `None` when the request is not 8 bytes.
pub fn config_reply(
    payload: &[u8],
    version: u64,
    engine_configuration: Option<&[u8]>,
) -> Option<(Vec<u8>, Note)> {
    let ident = u64::from_be_bytes(payload.try_into().ok()?);
    let mut out = pb::varint_field(1, ident);
    out.extend(pb::varint_field(2, version));
    let blob = engine_configuration.filter(|b| !b.is_empty());
    if let Some(b) = blob {
        out.extend(pb::bytes_field(3, b));
    }
    let note = Note::new("bap_client_config")
        .with("config_id", ident)
        .with("version", version)
        .with("engine_configuration_size", opt(blob.map(<[u8]>::len)))
        .with("size", out.len())
        .with(
            "basis",
            "decoder and handler read (0x415EC0, 0x4B5320): field 1 and 2 are stored, field 3 would replace the \
             Engine Configuration; decoder executed",
        );
    Some((out, note))
}

/// The client's error report inside a BAP 0xAB (R216 H): its "datamine" record {26: connect state, 27: reason, 14: Unix
/// time, 20: activity}.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientErrorReport {
    pub state: Option<u64>,
    pub reason: Option<u64>,
    pub time: Option<u64>,
    pub activity: Option<u64>,
}

impl ClientErrorReport {
    /// The `client_error` note (`reason_name` from `client_error_reasons.json` when given).
    pub fn note(&self, role: Option<Role>, reason_names: Option<&HashMap<u64, String>>) -> Note {
        let name = self
            .reason
            .and_then(|r| reason_names.and_then(|t| t.get(&r)).cloned());
        Note::new("client_error")
            .with("role", opt(role.map(Role::as_str)))
            .with("state", opt(self.state))
            .with("reason", opt(self.reason))
            .with("time", opt(self.time))
            .with("activity", opt(self.activity))
            .with("reason_name", opt(name))
            .with(
                "hint",
                "the client raised this error reason (its BAP 0xAB datamine record, R216 H): state = connect \
                 state, reason = error code (client_error_reasons.json)",
            )
    }
}

/// Parses `client_error_reasons.json` ({"reasons": {"<code>": "<name>"}}) into the table [`ClientErrorReport::note`] takes.
pub fn load_reason_names(json_text: &str) -> HashMap<u64, String> {
    let Ok(v) = serde_json::from_str::<Value>(json_text) else {
        return HashMap::new();
    };
    v.get("reasons")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, v.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

enum Lenient {
    Int(u64),
    Bytes(Vec<u8>),
}

/// handlers/bap.py `_pb_fields`: lenient (a short fixed field at the end is taken as it is), `None` if not protobuf.
fn lenient_fields(data: &[u8]) -> Option<Vec<(u64, u8, Lenient)>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let (key, p) = pb::decode_varint(data, pos).ok()?;
        pos = p;
        let (num, wire) = (key >> 3, (key & 7) as u8);
        if num == 0 {
            return None;
        }
        let v = match wire {
            0 => {
                let (v, p) = pb::decode_varint(data, pos).ok()?;
                pos = p;
                Lenient::Int(v)
            }
            2 => {
                let (n, p) = pb::decode_varint(data, pos).ok()?;
                let end = p.checked_add(n as usize).filter(|&e| e <= data.len())?;
                pos = end;
                Lenient::Bytes(data[p..end].to_vec())
            }
            1 | 5 => {
                let w = if wire == 1 { 8 } else { 4 };
                let v = data[pos.min(data.len())..(pos + w).min(data.len())].to_vec();
                pos += w;
                Lenient::Bytes(v)
            }
            _ => return None,
        };
        out.push((num, wire, v));
    }
    Some(out)
}

/// handlers/bap.py `client_error_report`: the datamine record of a BAP 0xAB payload (searched in nested messages, depth 3).
pub fn client_error_report(payload: &[u8]) -> Option<ClientErrorReport> {
    report_at(payload, 0)
}

fn report_at(payload: &[u8], depth: u32) -> Option<ClientErrorReport> {
    let fields = lenient_fields(payload)?;
    if fields.is_empty() || depth > 3 {
        return None;
    }
    if fields
        .iter()
        .any(|(f, w, v)| *f == 1 && *w == 0 && matches!(v, Lenient::Int(6)))
    {
        let record = fields.iter().find_map(|(f, w, v)| match v {
            Lenient::Bytes(b) if *f == 2 && *w == 2 => Some(b.as_slice()),
            _ => None,
        });
        if let Some(rec) = record.and_then(lenient_fields).filter(|r| !r.is_empty()) {
            let int = |num: u64| {
                rec.iter().find_map(|(f, w, v)| match v {
                    Lenient::Int(i) if *f == num && *w == 0 => Some(*i),
                    _ => None,
                })
            };
            let r = ClientErrorReport {
                state: int(26),
                reason: int(27),
                time: int(14),
                activity: int(20),
            };
            if r.reason.is_some() || r.state.is_some() {
                return Some(r);
            }
        }
    }
    fields.iter().find_map(|(_, w, v)| match v {
        Lenient::Bytes(b) if *w == 2 && b.len() > 2 => report_at(b, depth + 1),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acct_ids_ps3_and_360() {
        let ps3 = [
            &[0u8, 1, 7, 0xFF][..],
            &b"Order_Guardian"
                .iter()
                .copied()
                .chain(std::iter::repeat(0))
                .take(36)
                .collect::<Vec<_>>(),
        ]
        .concat();
        let ids = parse_acct_ids(&ps3).unwrap();
        assert_eq!(platform_text(&ids[0]), "Order_Guardian");
        let x360 = crate::unhex("000101ff0009000000d35771").unwrap();
        let ids = parse_acct_ids(&x360).unwrap();
        assert_eq!(&ids[0][..8], &[0, 9, 0, 0, 0, 0xD3, 0x57, 0x71]);
        assert!(parse_acct_ids(&[0, 0, 1, 0xFF]).unwrap().is_empty()); // count 0: an empty list, as in the Python
        assert!(parse_acct_ids(&[0, 1, 1, 0xFF, 1, 2]).is_none());
        let (body, note) = acct_reply(&x360, |pid| AcctLookup {
            account_id: auto_account_id(pid),
            source: "derived (no login of this platform id yet)",
        })
        .unwrap();
        assert_eq!(body.len(), x360.len() + 8);
        assert_eq!(note.get("count"), Some(&json!(1)));
    }

    #[test]
    fn config_reply_fields() {
        let (body, _) = config_reply(&1u64.to_be_bytes(), 1, None).unwrap();
        assert_eq!(body, vec![0x08, 0x01, 0x10, 0x01]);
        assert!(config_reply(&[1, 2], 1, None).is_none());
    }

    #[test]
    fn error_report_nested() {
        let record = [
            pb::varint_field(26, 0x1B),
            pb::varint_field(27, 33),
            pb::varint_field(14, 1_800_000_000),
        ]
        .concat();
        let inner = [pb::varint_field(1, 6), pb::bytes_field(2, &record)].concat();
        let outer = [pb::varint_field(1, 2), pb::bytes_field(4, &inner)].concat();
        let r = client_error_report(&outer).unwrap();
        assert_eq!(
            (r.state, r.reason, r.time, r.activity),
            (Some(0x1B), Some(33), Some(1_800_000_000), None)
        );
        assert!(client_error_report(&[]).is_none());
        assert!(client_error_report(&[0xFF]).is_none());
    }
}
