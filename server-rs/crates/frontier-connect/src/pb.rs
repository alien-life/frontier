//! The protobuf wire format, as far as the pre-world protocols need it (destiny_re/server/sre_server/pb.py and
//! `content_manifest._top_level`): varints, a field iterator, field encoders and the schema-less JSON dump the Python logs
//! (`try_decode`).

use serde_json::{json, Value};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PbError {
    #[error("bad varint")]
    BadVarint,
    #[error("field number 0")]
    FieldZero,
    #[error("truncated fixed64")]
    TruncatedFixed64,
    #[error("truncated fixed32")]
    TruncatedFixed32,
    #[error("truncated length-delimited field")]
    TruncatedBytes,
    #[error("unsupported wire type {0}")]
    WireType(u8),
}

/// pb.py `encode_varint` (64-bit).
pub fn encode_varint(mut n: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    loop {
        let b = (n & 0x7F) as u8;
        n >>= 7;
        if n != 0 {
            out.push(b | 0x80);
        } else {
            out.push(b);
            return out;
        }
    }
}

/// pb.py `decode_varint` -> (value, next position). Bits beyond 64 are dropped (the Python kept up to 70).
pub fn decode_varint(data: &[u8], mut pos: usize) -> Result<(u64, usize), PbError> {
    let mut shift = 0u32;
    let mut result = 0u64;
    loop {
        if pos >= data.len() || shift > 63 {
            return Err(PbError::BadVarint);
        }
        let b = data[pos];
        pos += 1;
        result |= ((b & 0x7F) as u64).checked_shl(shift).unwrap_or(0);
        if b & 0x80 == 0 {
            return Ok((result, pos));
        }
        shift += 7;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldValue {
    Varint(u64),
    Fixed64(u64),
    Fixed32(u32),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub number: u64,
    pub wire: u8,
    pub value: FieldValue,
    /// the whole field's bytes (key and value), for re-serialising a message unchanged
    pub raw: Vec<u8>,
}

/// The fields of one message, strict (pb.py `decode_message` raises on the same conditions).
pub fn fields(data: &[u8]) -> Result<Vec<Field>, PbError> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let start = pos;
        let (key, p) = decode_varint(data, pos)?;
        pos = p;
        let (number, wire) = (key >> 3, (key & 7) as u8);
        if number == 0 {
            return Err(PbError::FieldZero);
        }
        let value = match wire {
            0 => {
                let (v, p) = decode_varint(data, pos)?;
                pos = p;
                FieldValue::Varint(v)
            }
            1 => {
                let b = data.get(pos..pos + 8).ok_or(PbError::TruncatedFixed64)?;
                pos += 8;
                FieldValue::Fixed64(u64::from_le_bytes(
                    b.try_into().map_err(|_| PbError::TruncatedFixed64)?,
                ))
            }
            5 => {
                let b = data.get(pos..pos + 4).ok_or(PbError::TruncatedFixed32)?;
                pos += 4;
                FieldValue::Fixed32(u32::from_le_bytes(
                    b.try_into().map_err(|_| PbError::TruncatedFixed32)?,
                ))
            }
            2 => {
                let (n, p) = decode_varint(data, pos)?;
                let end = p
                    .checked_add(n as usize)
                    .filter(|&e| e <= data.len())
                    .ok_or(PbError::TruncatedBytes)?;
                pos = end;
                FieldValue::Bytes(data[p..end].to_vec())
            }
            w => return Err(PbError::WireType(w)),
        };
        out.push(Field {
            number,
            wire,
            value,
            raw: data[start..pos].to_vec(),
        });
    }
    Ok(out)
}

/// A varint field.
pub fn varint_field(number: u64, value: u64) -> Vec<u8> {
    let mut out = encode_varint(number << 3);
    out.extend(encode_varint(value));
    out
}

/// A length-delimited field.
pub fn bytes_field(number: u64, data: &[u8]) -> Vec<u8> {
    let mut out = encode_varint(number << 3 | 2);
    out.extend(encode_varint(data.len() as u64));
    out.extend_from_slice(data);
    out
}

/// pb.py `decode_message`: the log dump of a message (list of {"field", "wire", ...}).
pub fn decode_message(data: &[u8], depth: u32) -> Result<Value, PbError> {
    let mut out = Vec::new();
    for f in fields(data)? {
        let mut item = serde_json::Map::new();
        item.insert("field".into(), json!(f.number));
        item.insert("wire".into(), json!(f.wire));
        match &f.value {
            FieldValue::Varint(v) => {
                item.insert("varint".into(), json!(v));
            }
            FieldValue::Fixed64(v) => {
                item.insert("fixed64".into(), json!(v));
            }
            FieldValue::Fixed32(v) => {
                item.insert("fixed32".into(), json!(v));
            }
            FieldValue::Bytes(chunk) => {
                item.insert("len".into(), json!(chunk.len()));
                item.insert(
                    "hex".into(),
                    json!(crate::hex(&chunk[..chunk.len().min(512)])),
                );
                if !chunk.is_empty() && chunk.iter().all(|&b| (32..127).contains(&b)) {
                    item.insert("text".into(), json!(String::from_utf8_lossy(chunk)));
                } else if depth < 6 && chunk.len() >= 2 {
                    if let Ok(m) = decode_message(chunk, depth + 1) {
                        item.insert("message".into(), m);
                    }
                }
            }
        }
        out.push(Value::Object(item));
    }
    Ok(Value::Array(out))
}

/// pb.py `try_decode`: the dump, or `{"error": "not decodable as protobuf: ..."}`.
pub fn try_decode(data: &[u8]) -> Value {
    decode_message(data, 0)
        .unwrap_or_else(|e| json!({"error": format!("not decodable as protobuf: {e}")}))
}

/// content_manifest.py `_top_level`: like [`fields`] but, as the Python, a truncated fixed field is an error only through
/// the final position check ("truncated field").
pub fn top_level(data: &[u8]) -> Result<Vec<Field>, String> {
    fields(data).map_err(|e| match e {
        PbError::TruncatedFixed32 | PbError::TruncatedFixed64 => "truncated field".to_string(),
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints() {
        assert_eq!(encode_varint(0), vec![0]);
        assert_eq!(encode_varint(300), vec![0xAC, 0x02]);
        assert_eq!(decode_varint(&[0xAC, 0x02], 0), Ok((300, 2)));
        assert_eq!(decode_varint(&[0x80], 0), Err(PbError::BadVarint));
        assert_eq!(decode_varint(&[0xFF; 11], 0), Err(PbError::BadVarint));
        assert_eq!(
            decode_varint(&encode_varint(u64::MAX), 0),
            Ok((u64::MAX, 10))
        );
    }

    #[test]
    fn dump_like_python() {
        // {1: 16, 2: bytes 00ff7f80, 5: "1.00"} (selftest signon_http body)
        let body = [
            varint_field(1, 16),
            bytes_field(2, &[0, 0xFF, 0x7F, 0x80]),
            bytes_field(5, b"1.00"),
        ]
        .concat();
        let v = try_decode(&body);
        assert_eq!(v[0], json!({"field": 1, "wire": 0, "varint": 16}));
        assert_eq!(v[2]["text"], json!("1.00"));
        assert_eq!(
            try_decode(&[0x08]),
            json!({"error": "not decodable as protobuf: bad varint"})
        );
        assert_eq!(
            try_decode(&[0x00]),
            json!({"error": "not decodable as protobuf: field number 0"})
        );
        assert_eq!(
            try_decode(&[0x0B]),
            json!({"error": "not decodable as protobuf: unsupported wire type 3"})
        );
    }
}
