//! The Demonware lobby's task layer, the same on PS3 (inside AES records) and 360 (plain frames): handlers/lobby.py
//! `parse_typed`, `parse_task`, `build_task_reply`, `find_result`, `_reply_for`.
//!
//! ```text
//! task request:  u8 service | 03 <task id> | typed arguments            (matchmaking = service 0x8A)
//! task reply:    0a <u64 transaction id> | 08 <u32 error> [| 03 <task> | 08 <u32 n> [| 08 <u32 total> | results]]
//! ```
//! Typed values follow Demonware's bdDataType numbering; 3 (u8), 8 (u32), 10 (u64) and the blob (19: `13 08 <u32 len>
//! bytes`) were confirmed by executing the client's readers (research/run_lobby_code.py).

use serde_json::{json, Value};

pub const SERVICE_MATCHMAKING: u64 = 0x8A;
pub const TASK_CREATE_SESSION: u64 = 1;
pub const TASK_UPDATE_SESSION: u64 = 2;
pub const TASK_DELETE_SESSION: u64 = 3;
pub const TASK_FIND_SESSIONS: u64 = 5;
/// lobby.py MSG_NAMES: what the server sends (the client dispatches on it)
pub const MSG_TASK_REPLY: u8 = 1;

pub fn msg_name(t: u8) -> Option<&'static str> {
    Some(match t {
        1 => "lobby_task_reply",
        2 => "push_message",
        3 => "error",
        4 => "connection_id",
        5 => "lsg_task_reply",
        _ => return None,
    })
}

/// One typed argument (lobby.py `parse_typed` items: [type name, value]).
#[derive(Debug, Clone, PartialEq)]
pub enum TypedArg {
    Bool(bool),
    S8(i8),
    U8(u8),
    S16(i16),
    U16(u16),
    S32(i32),
    U32(u32),
    S64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Str(String),
    Blob(Vec<u8>),
}

impl TypedArg {
    pub fn type_name(&self) -> &'static str {
        match self {
            TypedArg::Bool(_) => "bool",
            TypedArg::S8(_) => "s8",
            TypedArg::U8(_) => "u8",
            TypedArg::S16(_) => "s16",
            TypedArg::U16(_) => "u16",
            TypedArg::S32(_) => "s32",
            TypedArg::U32(_) => "u32",
            TypedArg::S64(_) => "s64",
            TypedArg::U64(_) => "u64",
            TypedArg::F32(_) => "f32",
            TypedArg::F64(_) => "f64",
            TypedArg::Str(_) => "string",
            TypedArg::Blob(_) => "blob",
        }
    }

    /// `[type name, value]` as the Python logs it (a blob as hex).
    pub fn to_json(&self) -> Value {
        let v = match self {
            TypedArg::Bool(b) => json!(b),
            TypedArg::S8(x) => json!(x),
            TypedArg::U8(x) => json!(x),
            TypedArg::S16(x) => json!(x),
            TypedArg::U16(x) => json!(x),
            TypedArg::S32(x) => json!(x),
            TypedArg::U32(x) => json!(x),
            TypedArg::S64(x) => json!(x),
            TypedArg::U64(x) => json!(x),
            TypedArg::F32(x) => json!(*x as f64),
            TypedArg::F64(x) => json!(x),
            TypedArg::Str(s) => json!(s),
            TypedArg::Blob(b) => json!(crate::hex(b)),
        };
        json!([self.type_name(), v])
    }
}

fn fixed_size(code: u8) -> Option<usize> {
    Some(match code {
        1..=3 => 1,
        5 | 6 => 2,
        7 | 8 | 13 => 4,
        9 | 10 | 14 => 8,
        _ => return None,
    })
}

/// lobby.py `parse_typed`: -> (items, the rest that did not decode). At most `limit` items (64 in the Python).
pub fn parse_typed(data: &[u8], limit: usize) -> (Vec<TypedArg>, &[u8]) {
    let mut items = Vec::new();
    let mut pos = 0;
    while pos < data.len() && items.len() < limit {
        let code = data[pos];
        if let Some(size) = fixed_size(code) {
            let Some(b) = data.get(pos + 1..pos + 1 + size) else {
                break;
            };
            let arr8 = |b: &[u8]| -> [u8; 8] { b.try_into().unwrap_or([0; 8]) };
            let arr4 = |b: &[u8]| -> [u8; 4] { b.try_into().unwrap_or([0; 4]) };
            let arr2 = |b: &[u8]| -> [u8; 2] { b.try_into().unwrap_or([0; 2]) };
            items.push(match code {
                1 => TypedArg::Bool(b[0] != 0),
                2 => TypedArg::S8(b[0] as i8),
                3 => TypedArg::U8(b[0]),
                5 => TypedArg::S16(i16::from_le_bytes(arr2(b))),
                6 => TypedArg::U16(u16::from_le_bytes(arr2(b))),
                7 => TypedArg::S32(i32::from_le_bytes(arr4(b))),
                8 => TypedArg::U32(u32::from_le_bytes(arr4(b))),
                9 => TypedArg::S64(i64::from_le_bytes(arr8(b))),
                10 => TypedArg::U64(u64::from_le_bytes(arr8(b))),
                13 => TypedArg::F32(f32::from_le_bytes(arr4(b))),
                _ => TypedArg::F64(f64::from_le_bytes(arr8(b))),
            });
            pos += 1 + size;
        } else if matches!(code, 16..=18) {
            // NUL-terminated string
            let Some(end) = data[pos + 1..]
                .iter()
                .position(|&c| c == 0)
                .map(|i| pos + 1 + i)
            else {
                break;
            };
            items.push(TypedArg::Str(
                data[pos + 1..end].iter().map(|&c| c as char).collect(),
            ));
            pos = end + 1;
        } else if code == 19 {
            // blob: typed u32 length, then the bytes
            if pos + 6 > data.len() || data[pos + 1] != 8 {
                break;
            }
            let size =
                u32::from_le_bytes([data[pos + 2], data[pos + 3], data[pos + 4], data[pos + 5]])
                    as usize;
            let Some(end) = (pos + 6).checked_add(size).filter(|&e| e <= data.len()) else {
                break;
            };
            items.push(TypedArg::Blob(data[pos + 6..end].to_vec()));
            pos = end;
        } else {
            break;
        }
    }
    (items, &data[pos..])
}

/// A client task (lobby.py `parse_task`): u8 service | 03 task | typed args.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub service: Option<u64>,
    pub task: Option<u64>,
    pub args: Vec<TypedArg>,
    pub undecoded: Vec<u8>,
}

impl Task {
    pub fn blobs(&self) -> Vec<&[u8]> {
        self.args
            .iter()
            .filter_map(|a| {
                if let TypedArg::Blob(b) = a {
                    Some(b.as_slice())
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn u32s(&self) -> Vec<u32> {
        self.args
            .iter()
            .filter_map(|a| {
                if let TypedArg::U32(v) = a {
                    Some(*v)
                } else {
                    None
                }
            })
            .collect()
    }

    /// The note fields `service`, `task`, `args`, `args_undecoded_hex` (the Python's `**task`).
    pub fn note_fields(&self) -> Vec<(&'static str, Value)> {
        vec![
            (
                "service",
                self.service.map(Value::from).unwrap_or(Value::Null),
            ),
            ("task", self.task.map(Value::from).unwrap_or(Value::Null)),
            (
                "args",
                Value::from(self.args.iter().map(TypedArg::to_json).collect::<Vec<_>>()),
            ),
            (
                "args_undecoded_hex",
                Value::from(crate::hex(&self.undecoded)),
            ),
        ]
    }
}

pub fn parse_task(payload: &[u8]) -> Task {
    let service = payload.first().map(|&b| b as u64);
    let mut rest = payload.get(1..).unwrap_or(&[]);
    let mut task = None;
    if rest.len() >= 2 && rest[0] == 3 {
        task = Some(rest[1] as u64);
        rest = &rest[2..];
    }
    let (args, tail) = parse_typed(rest, 64);
    Task {
        service,
        task,
        args,
        undecoded: tail.to_vec(),
    }
}

/// lobby.py `build_task_reply`. The client stops reading after a nonzero error code.
pub fn build_task_reply(
    transaction_id: u64,
    error: u32,
    task: Option<u64>,
    num_results: u32,
    total: Option<u32>,
    results: &[u8],
) -> Vec<u8> {
    let mut out = vec![0x0A];
    out.extend_from_slice(&transaction_id.to_le_bytes());
    out.push(0x08);
    out.extend_from_slice(&error.to_le_bytes());
    if error != 0 {
        return out;
    }
    out.push(0x03);
    out.push((task.unwrap_or(0) & 0xFF) as u8);
    out.push(0x08);
    out.extend_from_slice(&num_results.to_le_bytes());
    if num_results != 0 {
        out.push(0x08);
        out.extend_from_slice(&total.unwrap_or(num_results).to_le_bytes());
        out.extend_from_slice(results);
    }
    out
}

/// `13 08 <u32 len> | bytes` (lobby.py `_typed_blob`).
pub fn typed_blob(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x13, 0x08];
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// How a find-sessions result is laid out (`find_result_layout`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FindLayout {
    /// the 1.00 client's reader (game-modding F531): host record blob, session id blob, u32 x3, the game part as uploaded
    #[default]
    F531,
    /// only task 1's last blob as uploaded (the first guess)
    InfoBlob,
}

/// lobby.py `find_result`: one task-5 result for a session another console created.
pub fn find_result(
    record: &[u8],
    id: &[u8],
    u32s: &[u32],
    info: &[u8],
    layout: FindLayout,
) -> Vec<u8> {
    if layout == FindLayout::InfoBlob {
        return typed_blob(info);
    }
    let mut out = typed_blob(record);
    out.extend(typed_blob(id));
    let mut two = u32s
        .iter()
        .copied()
        .chain([0, 0])
        .take(2)
        .collect::<Vec<u32>>();
    two.push(0);
    for v in two {
        out.push(0x08);
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(info);
    out
}

/// What to answer a task with (a `replies` entry or `default_reply`: lobby.py `_reply_for` and the modes of `_on_record`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyMode {
    /// "success, no results" (the default; unverified per service)
    EmptySuccess,
    Results {
        num_results: u32,
        total: Option<u32>,
        results: Vec<u8>,
    },
    Error(u32),
    /// these bytes as the message body
    Raw(Vec<u8>),
    Silence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplySpec {
    pub mode: ReplyMode,
    /// the record / frame message type (1 = lobby task reply)
    pub msg_type: u8,
    /// a fixed transaction id instead of the link's counter
    pub transaction_id: Option<u64>,
}

impl ReplySpec {
    pub fn new(mode: ReplyMode) -> Self {
        Self {
            mode,
            msg_type: MSG_TASK_REPLY,
            transaction_id: None,
        }
    }

    pub fn mode_name(&self) -> &'static str {
        match self.mode {
            ReplyMode::EmptySuccess => "empty_success",
            ReplyMode::Results { .. } => "results",
            ReplyMode::Error(_) => "error",
            ReplyMode::Raw(_) => "raw",
            ReplyMode::Silence => "silence",
        }
    }

    /// The message body for a task (`transaction` = the link's counter after this reply).
    pub fn body(&self, transaction: u64, task: Option<u64>) -> Vec<u8> {
        let txn = self.transaction_id.unwrap_or(transaction);
        match &self.mode {
            ReplyMode::Raw(b) => b.clone(),
            ReplyMode::Error(e) => build_task_reply(txn, *e, task, 0, None, &[]),
            ReplyMode::Results {
                num_results,
                total,
                results,
            } => build_task_reply(txn, 0, task, *num_results, *total, results),
            ReplyMode::EmptySuccess | ReplyMode::Silence => {
                build_task_reply(txn, 0, task, 0, None, &[])
            }
        }
    }
}

/// A `replies` entry: matches on service and / or task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyEntry {
    pub service: Option<u64>,
    pub task: Option<u64>,
    pub spec: ReplySpec,
}

/// Where a reply spec came from (the notes' `source`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplySource {
    Entry(usize),
    Default,
}

impl ReplySource {
    pub fn label(&self) -> String {
        match self {
            ReplySource::Entry(i) => format!("replies[{i}]"),
            ReplySource::Default => "default_reply".into(),
        }
    }
}

/// lobby.py `_reply_for`: the first matching entry, else the default.
pub fn reply_for<'a>(
    task: &Task,
    replies: &'a [ReplyEntry],
    default: &'a ReplySpec,
) -> (&'a ReplySpec, ReplySource) {
    for (i, e) in replies.iter().enumerate() {
        if e.service.is_some() && e.service != task.service {
            continue;
        }
        if e.task.is_some() && e.task != task.task {
            continue;
        }
        return (&e.spec, ReplySource::Entry(i));
    }
    (default, ReplySource::Default)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_values() {
        let mut d = vec![3, 7, 8];
        d.extend(5u32.to_le_bytes());
        d.extend([10]);
        d.extend(9u64.to_le_bytes());
        d.extend(b"\x10abc\x00");
        d.extend(typed_blob(b"\x01\x02"));
        d.extend([0xEE, 1]);
        let (items, rest) = parse_typed(&d, 64);
        assert_eq!(
            items,
            vec![
                TypedArg::U8(7),
                TypedArg::U32(5),
                TypedArg::U64(9),
                TypedArg::Str("abc".into()),
                TypedArg::Blob(vec![1, 2])
            ]
        );
        assert_eq!(rest, &[0xEE, 1]);
        assert_eq!(items[4].to_json(), json!(["blob", "0102"]));
        // truncated values stop the parse
        assert_eq!(parse_typed(&[8, 1, 2], 64).0, vec![]);
        assert_eq!(parse_typed(&[19, 8, 9, 0, 0, 0, 1], 64).0, vec![]);
    }

    #[test]
    fn tasks_and_replies() {
        // lobby_vectors client_record_payload: 8a 03 02 08 01 00 fe ca (service 0x8A task 2, u32 0xCAFE0001)
        let t = parse_task(&crate::unhex("8a0302080100feca").unwrap());
        assert_eq!(
            (t.service, t.task, t.args.clone()),
            (Some(0x8A), Some(2), vec![TypedArg::U32(0xCAFE0001)])
        );
        assert_eq!(
            build_task_reply(1, 0, Some(2), 0, None, &[]),
            crate::unhex("0a0100000000000000080000000003020800000000").unwrap()
        );
        assert_eq!(build_task_reply(1, 5, Some(2), 0, None, &[]).len(), 14);
        let r = build_task_reply(
            2,
            0,
            Some(1),
            1,
            None,
            &typed_blob(&[5, 0, 0, 0, 0, 0, 0, 1]),
        );
        assert_eq!(&r[21..26], &[8, 1, 0, 0, 0]);
        assert_eq!(parse_task(&[]).service, None);
        let def = ReplySpec::new(ReplyMode::EmptySuccess);
        let entries = vec![ReplyEntry {
            service: Some(0x8A),
            task: Some(9),
            spec: ReplySpec::new(ReplyMode::Silence),
        }];
        assert_eq!(reply_for(&t, &entries, &def).1, ReplySource::Default);
        assert_eq!(
            find_result(b"R", b"I", &[7], b"G", FindLayout::F531),
            [
                typed_blob(b"R"),
                typed_blob(b"I"),
                vec![8, 7, 0, 0, 0, 8, 0, 0, 0, 0, 8, 0, 0, 0, 0],
                b"G".to_vec()
            ]
            .concat()
        );
    }
}
