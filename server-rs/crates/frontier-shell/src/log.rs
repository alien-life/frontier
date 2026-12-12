//! server.jsonl: the Python's envelope and event names (`sre_server/logs.py` JsonlLog), written by one writer thread.
//!
//! A line is `{"ts": <unix s, 6 decimals>, "wall_us": <unix us>, "seq": <n>, "event": <name>, <fields in order>}`; a field named
//! like an envelope key is written as `field_<name>` (JsonlLog.write). Callers never wait: `Logger::write` puts the line in
//! a bounded queue (`log_queue`); a full queue drops the line and counts it, and the writer reports the count in a
//! `log_dropped` line. `seq` is the file order (assigned by the writer); `ts` is the caller's clock at the call. The writer
//! batches: it writes every queued line, then flushes once.

use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

pub type Fields = Vec<(Cow<'static, str>, Value)>;

const ENVELOPE: [&str; 4] = ["ts", "wall_us", "seq", "event"];

pub struct Line {
    wall_us: u64,
    event: Cow<'static, str>,
    fields: Fields,
}

enum Cmd {
    Line(Line),
    Flush(oneshot::Sender<()>),
}

/// How payload bytes are rendered in lines (`blob`): `max_log_bytes` and whether hex is written at all.
#[derive(Debug, Clone, Copy)]
pub struct BlobPolicy {
    pub hex: bool,
    pub limit: i64,
}

/// The writing side, cheap to clone.
#[derive(Clone)]
pub struct Logger {
    tx: mpsc::Sender<Cmd>,
    dropped: Arc<AtomicU64>,
    pub blob_policy: BlobPolicy,
    path: Arc<PathBuf>,
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

impl Logger {
    /// Opens (appends to) `path` and starts the writer thread.
    pub fn open(path: &Path, queue: usize, blob_policy: BlobPolicy) -> std::io::Result<Logger> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let (tx, rx) = mpsc::channel(queue.max(16));
        let dropped = Arc::new(AtomicU64::new(0));
        let d2 = dropped.clone();
        std::thread::Builder::new()
            .name("jsonl-log".into())
            .spawn(move || writer(file, rx, d2))?;
        Ok(Logger {
            tx,
            dropped,
            blob_policy,
            path: Arc::new(path.to_path_buf()),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// One line. Never waits; a full queue drops it (counted).
    pub fn write(&self, event: impl Into<Cow<'static, str>>, fields: Fields) {
        let line = Line {
            wall_us: now_us(),
            event: event.into(),
            fields,
        };
        if self.tx.try_send(Cmd::Line(line)).is_err() {
            self.dropped.fetch_add(1, Relaxed);
        }
    }

    /// A `handler` line with `note`: what the Python's `req.log(note, **fields)` writes.
    pub fn note(&self, conn: &str, note: impl Into<Cow<'static, str>>, fields: Fields) {
        let fields = flatten_feature_fields(fields);
        let mut all: Fields = Vec::with_capacity(fields.len() + 2);
        all.push(("conn".into(), Value::String(conn.to_string())));
        all.push(("note".into(), Value::String(note.into().into_owned())));
        all.extend(fields);
        self.write("handler", all);
    }

    /// A W1 `Note` (frontier-connect's log notes: the Python's note names and fields in order) as a `handler` line. With
    /// `log_hex` off, the hex of every payload blob in it is dropped (its size stays).
    pub fn note_w1(&self, conn: &str, note: frontier_connect::Note) {
        let hex = self.blob_policy.hex;
        let fields = note
            .fields
            .into_iter()
            .map(|(k, mut v)| {
                if !hex {
                    scrub_hex(&mut v);
                }
                (Cow::Borrowed(k), v)
            })
            .collect();
        self.note(conn, note.name, fields);
    }

    /// R1-8: a process panic hook that also writes a `panic` line {thread, message, location} here (then runs the previous
    /// hook: stderr as before). Every panic, including one an actor's catch_unwind contains, reaches server.jsonl (xbugtrace /
    /// opsagent read it). Never blocks (a full queue drops the line, counted).
    pub fn install_panic_hook(&self) {
        let log = self.clone();
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let msg = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "(non-string panic payload)".into());
            let msg: String = msg.chars().take(2000).collect();
            let location = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_default();
            let thread = std::thread::current()
                .name()
                .unwrap_or("(unnamed)")
                .to_string();
            log.write(
                "panic",
                vec![
                    ("thread".into(), Value::String(thread)),
                    ("message".into(), Value::String(msg)),
                    ("location".into(), Value::String(location)),
                ],
            );
            prev(info);
        }));
    }

    /// Lines refused so far because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }

    /// Waits until every line queued before this call is written and flushed.
    pub async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Cmd::Flush(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// logs.py `blob(data, limit)`: {"size", "hex" (bounded), "truncated"?, "text"}; with hex off, {"size"} only.
    pub fn blob(&self, data: &[u8]) -> Value {
        blob(data, self.blob_policy)
    }
}

pub fn blob(data: &[u8], p: BlobPolicy) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("size".into(), Value::from(data.len()));
    if !p.hex {
        return Value::Object(m);
    }
    let shown = if p.limit >= 0 {
        &data[..data.len().min(p.limit as usize)]
    } else {
        data
    };
    m.insert("hex".into(), Value::String(hex(shown)));
    if shown.len() < data.len() {
        m.insert("truncated".into(), Value::Bool(true));
    }
    let text: String = shown
        .iter()
        .take(256)
        .map(|&b| {
            if (32..127).contains(&b) {
                b as char
            } else {
                '.'
            }
        })
        .collect();
    m.insert("text".into(), Value::String(text));
    Value::Object(m)
}

/// A blob object (`{"size", "hex", ...}`) keeps only its size; nested values are visited.
pub fn scrub_hex(v: &mut Value) {
    match v {
        Value::Object(m) => {
            if m.contains_key("size") && m.contains_key("hex") {
                m.remove("hex");
                m.remove("text");
                m.remove("truncated");
            }
            for x in m.values_mut() {
                scrub_hex(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(scrub_hex),
        _ => {}
    }
}

pub fn hex(data: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(data.len() * 2);
    for &b in data {
        s.push(D[(b >> 4) as usize] as char);
        s.push(D[(b & 15) as usize] as char);
    }
    s
}

/// Field-list shorthand: `fields![("conn", conn), ("frames", n)]`.
#[macro_export]
macro_rules! fields {
    ($(($k:expr, $v:expr)),* $(,)?) => {
        vec![$((::std::borrow::Cow::from($k), $crate::__serde_json::Value::from($v))),*]
    };
}

/// Y2 (log shape parity, L1 09:51Z): the activity host's features log the Python's `log(NOTE, _event=event, **fields)` as a LogNote
/// with `("event", event)` and `("fields", <the fields as a JSON string>)` (LogValue has no object form). The ops tools (cq2_lanes.py,
/// coop_x360.py, xbugtrace.py) read those fields at the top level and the event as `_event`, so a handler line's "fields" string that
/// holds a JSON object is spread into the line (a key the line already has stays as it is) and its "event" becomes `_event`, last.
/// Any other line is unchanged.
pub fn flatten_feature_fields(fields: Fields) -> Fields {
    let Some(i) = fields
        .iter()
        .position(|(k, v)| k == "fields" && v.as_str().is_some_and(|s| s.starts_with('{')))
    else {
        return fields;
    };
    let Ok(Value::Object(inner)) = serde_json::from_str::<Value>(fields[i].1.as_str().unwrap_or(""))
    else {
        return fields;
    };
    let mut out: Fields = Vec::with_capacity(fields.len() + inner.len());
    let mut event = None;
    for (j, (k, v)) in fields.into_iter().enumerate() {
        if j == i {
            continue;
        }
        if k == "event" && event.is_none() {
            event = Some(v);
            continue;
        }
        out.push((k, v));
    }
    for (k, v) in inner {
        if !out.iter().any(|(o, _)| *o == k) {
            out.push((Cow::Owned(k), v));
        }
    }
    if let Some(e) = event {
        out.push(("_event".into(), e));
    }
    out
}

fn render(out: &mut Vec<u8>, seq: u64, line: &Line) {
    let ts = (line.wall_us as f64) / 1e6;
    out.extend_from_slice(b"{\"ts\":");
    out.extend_from_slice(
        serde_json::to_string(&ts)
            .unwrap_or_else(|_| "0".into())
            .as_bytes(),
    );
    out.extend_from_slice(
        format!(",\"wall_us\":{},\"seq\":{seq},\"event\":", line.wall_us).as_bytes(),
    );
    let _ = serde_json::to_writer(&mut *out, &*line.event);
    for (k, v) in &line.fields {
        out.push(b',');
        if ENVELOPE.contains(&k.as_ref()) {
            let _ = serde_json::to_writer(&mut *out, &format!("field_{k}"));
        } else {
            let _ = serde_json::to_writer(&mut *out, k.as_ref());
        }
        out.push(b':');
        let _ = serde_json::to_writer(&mut *out, v);
    }
    out.extend_from_slice(b"}\n");
}

fn writer(file: File, mut rx: mpsc::Receiver<Cmd>, dropped: Arc<AtomicU64>) {
    let mut f = BufWriter::with_capacity(1 << 16, file);
    let mut seq = 0u64;
    let mut reported = 0u64;
    let mut buf = Vec::with_capacity(512);
    let mut write_errors = 0u64;
    let mut emit = |f: &mut BufWriter<File>, seq: &mut u64, line: &Line| {
        buf.clear();
        render(&mut buf, *seq, line);
        *seq += 1;
        if f.write_all(&buf).is_err() {
            write_errors += 1; // disk full: the line is lost, as in JsonlLog (dropped += 1)
        }
    };
    while let Some(first) = rx.blocking_recv() {
        let mut next = Some(first);
        let mut waiters = Vec::new();
        while let Some(cmd) = next.take() {
            match cmd {
                Cmd::Line(line) => emit(&mut f, &mut seq, &line),
                Cmd::Flush(w) => waiters.push(w),
            }
            next = rx.try_recv().ok();
        }
        let d = dropped.load(Relaxed);
        if d > reported {
            let line = Line {
                wall_us: now_us(),
                event: "log_dropped".into(),
                fields: vec![
                    ("dropped".into(), Value::from(d - reported)),
                    ("total".into(), Value::from(d)),
                ],
            };
            emit(&mut f, &mut seq, &line);
            reported = d;
        }
        let _ = f.flush();
        for w in waiters {
            let _ = w.send(());
        }
    }
    let _ = f.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the Python's xdr_pvp_match lines (runs/20261028T094229Z-l1pcq1-srv): fields at the top level, the event as `_event`
    #[tokio::test]
    async fn feature_fields_flattened_like_the_python() {
        let dir = std::env::temp_dir().join(format!("frontier-log-flat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.jsonl");
        let _ = std::fs::remove_file(&path);
        let log = Logger::open(&path, 64, BlobPolicy { hex: true, limit: 64 }).unwrap();
        let inner = serde_json::json!({"change": "start", "players": 2, "min_players": 2, "countdown_s": 10.0});
        log.note(
            "t00015",
            "xdr_pvp_match",
            fields![("event", "lobby"), ("fields", inner.to_string())],
        );
        // defend / infiltrate: a key both outside and inside keeps the outer value once; no event -> no _event
        log.note(
            "t00002",
            "moon_infiltrate",
            fields![("phase", "a"), ("fields", r#"{"phase":"a","n":3}"#)],
        );
        // not an object: unchanged
        log.note("t00003", "x", fields![("event", "e"), ("fields", "[1]")]);
        log.flush().await;
        let text = std::fs::read_to_string(&path).unwrap();
        let v: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(v[0]["_event"], "lobby");
        assert_eq!(v[0]["change"], "start");
        assert_eq!(v[0]["players"], 2);
        assert_eq!(v[0]["event"], "handler");
        assert!(v[0].get("fields").is_none() && v[0].get("field_event").is_none(), "{}", v[0]);
        assert_eq!(v[1]["phase"], "a");
        assert_eq!(v[1]["n"], 3);
        assert!(v[1].get("_event").is_none());
        assert_eq!(text.lines().nth(1).unwrap().matches("\"phase\"").count(), 1);
        assert_eq!(v[2]["fields"], "[1]");
        assert_eq!(v[2]["field_event"], "e");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn envelope_order_collisions_and_blob() {
        let dir = std::env::temp_dir().join(format!("frontier-log-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.jsonl");
        let _ = std::fs::remove_file(&path);
        let log = Logger::open(
            &path,
            64,
            BlobPolicy {
                hex: true,
                limit: 2,
            },
        )
        .unwrap();
        log.write(
            "tcp_open",
            fields![("conn", "t00001"), ("seq", 5), ("peer", "1.2.3.4:5")],
        );
        log.note("t00001", "ws_login", fields![("xuid", "0009F10000000002")]);
        log.write("x", fields![("body", log.blob(b"\x01AB"))]);
        log.flush().await;
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(
            lines[0].contains(r#""seq":0,"event":"tcp_open","conn":"t00001","field_seq":5,"peer""#),
            "{}",
            lines[0]
        );
        let v: Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(v["event"], "handler");
        assert_eq!(v["note"], "ws_login");
        assert_eq!(v["seq"], 1);
        assert!(v["ts"].as_f64().unwrap() > 1.7e9);
        assert_eq!(
            v["wall_us"].as_u64().unwrap() / 1_000_000,
            v["ts"].as_f64().unwrap() as u64
        );
        let b: Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(
            b["body"],
            serde_json::json!({"size": 3, "hex": "0141", "truncated": true, "text": ".A"})
        );
        assert_eq!(
            blob(
                b"abc",
                BlobPolicy {
                    hex: false,
                    limit: 10
                }
            ),
            serde_json::json!({"size": 3})
        );
    }

    #[tokio::test]
    async fn a_full_queue_drops_and_counts_without_waiting() {
        let dir = std::env::temp_dir().join(format!("frontier-log-drop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("server.jsonl");
        let _ = std::fs::remove_file(&path);
        let log = Logger::open(
            &path,
            16,
            BlobPolicy {
                hex: false,
                limit: 0,
            },
        )
        .unwrap();
        let t0 = std::time::Instant::now();
        for i in 0..100_000u32 {
            log.write("spam", fields![("i", i)]);
        }
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
        log.flush().await;
        let text = std::fs::read_to_string(&path).unwrap();
        let written = text.lines().filter(|l| l.contains("\"spam\"")).count() as u64;
        let dropped: u64 = text
            .lines()
            .filter(|l| l.contains("log_dropped"))
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["dropped"]
                    .as_u64()
                    .unwrap()
            })
            .sum();
        assert_eq!(written + log.dropped(), 100_000);
        assert_eq!(dropped, log.dropped());
        // seq is the file order, without gaps
        for (i, l) in text.lines().enumerate() {
            assert_eq!(serde_json::from_str::<Value>(l).unwrap()["seq"], i);
        }
    }
}
