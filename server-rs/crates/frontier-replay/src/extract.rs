//! Session extraction from the Python server's server.jsonl (NOTES_V3 V3-1). Sans-IO: feed parsed log lines in order with
//! [`Extractor::push`], take finished connections as they close. Streams of any size: only open connections are held.
//!
//! What the logs carry (NOTES_W1 / W2 / W3, checked again here):
//! - `tcp_open` (conn, identity = the gateway's SRX1 XUID), `tcp_close`; conn ids restart with every server process.
//! - HTTP: `http_request` (method, target, headers, body hex) / `http_response`.
//! - lobby: `tcp_data` (the client's raw bytes) / `tcp_send`.
//! - BAP: the handler's `bap_message` (dir c2s, the DECRYPTED inner message: msg, id, n = the link's message counter, payload hex,
//!   0x08's header_extra, the hello's kind), `bap_reply`, `ws_reply`, `ws_push`, `ah_send` (step, kind, body_hex cut at 512 bytes).
//! - A server restart shows as a `start` line or a seq drop (seq restarts at 0; W3-6 used > 10000 for rotated logs without `start`).

use crate::model::{C2s, ConnKind, ConnRecord, Preamble, S2c};
use serde_json::Value;
use std::collections::HashMap;

/// A seq drop larger than this without a `start` line = a new server process (NOTES_W3 W3-6).
pub const SEQ_DROP: i64 = 10_000;

#[derive(Debug)]
struct Open {
    rec: ConnRecord,
    next_n: u64,
    hello_kind: Option<u64>,
    saw_bap: bool,
    saw_http: bool,
    saw_raw: bool,
}

/// One stream (one directory's log files in rotation order).
#[derive(Debug)]
pub struct Extractor {
    stream: String,
    segment: u32,
    last_seq: Option<i64>,
    open: HashMap<String, Open>,
    pub lines: u64,
    pub restarts: u32,
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_string)
}
fn f(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64)
}
fn u(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64)
}
/// (hex, whole?) of a `{size, hex}` object
fn blob(v: Option<&Value>) -> (String, bool) {
    let Some(v) = v else {
        return (String::new(), false);
    };
    let hex = v.get("hex").and_then(Value::as_str).unwrap_or("");
    let size = v.get("size").and_then(Value::as_u64);
    let whole = v.get("hex").is_some()
        && size == Some(hex.len() as u64 / 2)
        && hex.bytes().all(|b| b.is_ascii_hexdigit());
    (hex.to_string(), whole)
}

/// The membership generation of a kind-11 body: a presence bit, then the u32 at +0x0 of 0x808009ED (activityhost._membership_body).
pub fn membership_generation(body_hex: &str) -> Option<u32> {
    let head = body_hex.get(..10)?;
    let v = u64::from_str_radix(head, 16).ok()?;
    if v >> 39 == 0 {
        return None;
    }
    Some(((v >> 7) & 0xFFFF_FFFF) as u32)
}

impl Extractor {
    pub fn new(stream: &str) -> Self {
        Self {
            stream: stream.to_string(),
            segment: 0,
            last_seq: None,
            open: HashMap::new(),
            lines: 0,
            restarts: 0,
        }
    }

    fn source(&self) -> String {
        format!("{}#{}", self.stream, self.segment)
    }

    /// Closes every open connection (a restart or the end of the stream): they are marked as cut.
    fn flush_all(&mut self, why: &str) -> Vec<ConnRecord> {
        let mut out: Vec<ConnRecord> = self
            .open
            .drain()
            .map(|(_, o)| finish(o, Some(why)))
            .collect();
        out.sort_by(|a, b| a.open_ts.total_cmp(&b.open_ts));
        out
    }

    /// The end of the stream.
    pub fn finish(&mut self) -> Vec<ConnRecord> {
        self.flush_all("open at the end of the log")
    }

    /// One parsed log line -> the connections it finished.
    pub fn push(&mut self, line: &Value) -> Vec<ConnRecord> {
        self.lines += 1;
        let mut done = Vec::new();
        let event = line.get("event").and_then(Value::as_str).unwrap_or("");
        let seq = line.get("seq").and_then(Value::as_i64);
        let restart = event == "start"
            || matches!((self.last_seq, seq), (Some(a), Some(b)) if b < a - SEQ_DROP);
        if restart && (self.last_seq.is_some() || !self.open.is_empty()) {
            done.extend(self.flush_all("server restarted"));
            self.segment += 1;
            self.restarts += 1;
        }
        if let Some(q) = seq {
            self.last_seq = Some(q);
        }
        let Some(conn) = s(line, "conn") else {
            return done;
        };
        let ts = f(line, "ts").unwrap_or(0.0);
        if event == "tcp_open" {
            if let Some(old) = self.open.remove(&conn) {
                done.push(finish(old, Some("conn id reused without close")));
            }
            let xuid = s(line, "identity")
                .unwrap_or_else(|| "0000000000000000".into())
                .to_ascii_uppercase();
            let preamble =
                (line.get("preamble").and_then(Value::as_bool) == Some(true)).then(|| Preamble {
                    ip: s(line, "orig_ip").unwrap_or_default(),
                    port: u(line, "orig_port").unwrap_or(0) as u16,
                    host: s(line, "host").unwrap_or_default(),
                    sock_id: line.get("sock_id").and_then(Value::as_i64).unwrap_or(0),
                });
            self.open.insert(
                conn.clone(),
                Open {
                    rec: ConnRecord {
                        source: self.source(),
                        conn,
                        xuid,
                        kind: ConnKind::Other,
                        preamble,
                        open_ts: ts,
                        close_ts: None,
                        c2s: Vec::new(),
                        s2c: Vec::new(),
                        complete_prefix: 0,
                        problems: Vec::new(),
                    },
                    next_n: 1,
                    hello_kind: None,
                    saw_bap: false,
                    saw_http: false,
                    saw_raw: false,
                },
            );
            return done;
        }
        let Some(o) = self.open.get_mut(&conn) else {
            return done; // a line of a connection opened before the log (or before the restart): not replayable
        };
        let t = ts - o.rec.open_ts;
        let note = line.get("note").and_then(Value::as_str).unwrap_or("");
        match (event, note) {
            ("tcp_close", _) => {
                o.rec.close_ts = Some(ts);
                if let Some(o) = self.open.remove(&conn) {
                    done.push(finish(o, None));
                }
            }
            ("http_request", _) => {
                o.saw_http = true;
                let (body, whole) = blob(line.get("body"));
                let whole = whole || u(line.get("body").unwrap_or(&Value::Null), "size") == Some(0);
                let headers = line
                    .get("headers")
                    .and_then(Value::as_array)
                    .map(|hs| {
                        hs.iter()
                            .filter_map(|h| {
                                let a = h.as_array()?;
                                Some((
                                    a.first()?.as_str()?.to_string(),
                                    a.get(1)?.as_str()?.to_string(),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                push_c2s(
                    o,
                    C2s::Http {
                        t,
                        method: s(line, "method").unwrap_or_default(),
                        target: s(line, "target").unwrap_or_default(),
                        headers,
                        body,
                    },
                    whole,
                    "http body cut in the log",
                );
            }
            ("http_response", _) => o.rec.s2c.push(S2c {
                t,
                key: "http".into(),
                id: None,
                size: line.get("body").and_then(|b| u(b, "size")),
                value: u(line, "status"),
                generation: None,
            }),
            ("tcp_data", _) => {
                o.saw_raw = true;
                let (hex, whole) = blob(line.get("data"));
                push_c2s(o, C2s::Raw { t, hex }, whole, "raw data cut in the log");
            }
            ("tcp_send", _) => o.rec.s2c.push(S2c {
                t,
                key: "raw".into(),
                id: None,
                size: line.get("data").and_then(|b| u(b, "size")),
                value: None,
                generation: None,
            }),
            ("handler", "bap_message")
                if line.get("dir").and_then(Value::as_str) == Some("c2s") =>
            {
                o.saw_bap = true;
                let n = u(line, "n").unwrap_or(0);
                let msg = u(line, "msg").unwrap_or(0) as u16;
                let hello_kind = if msg == 0x19 { u(line, "kind") } else { None };
                if hello_kind.is_some() {
                    o.hello_kind = hello_kind;
                }
                let (hex, whole) = blob(line.get("payload"));
                let whole = whole || line.get("payload").and_then(|p| u(p, "size")) == Some(0);
                if n != o.next_n {
                    let why = if o.next_n == 1 {
                        "link started before the log"
                    } else {
                        "bap_message counter gap"
                    };
                    mark_cut(o, &format!("{why} (n {} expected {})", n, o.next_n));
                }
                o.next_n = n + 1;
                push_c2s(
                    o,
                    C2s::Bap {
                        t,
                        n,
                        msg,
                        id: u(line, "id").unwrap_or(0) as u32,
                        frame_type: u(line, "frame_type").unwrap_or(1) as u8,
                        extra: u(line, "header_extra"),
                        hex,
                        hello_kind,
                    },
                    whole,
                    "bap payload cut in the log",
                );
            }
            ("handler", "bap_reply") => {
                let key = format!("bap:0x{:02X}", u(line, "msg").unwrap_or(0));
                o.rec.s2c.push(S2c {
                    t,
                    key,
                    id: u(line, "id"),
                    size: line.get("payload").and_then(|p| u(p, "size")),
                    value: u(line, "status"),
                    generation: None,
                });
            }
            ("handler", "ws_reply") => o.rec.s2c.push(S2c {
                t,
                key: format!("ws:{}", u(line, "number").unwrap_or(0)),
                id: u(line, "id"),
                size: u(line, "size"),
                value: u(line, "account_id"),
                generation: None,
            }),
            ("handler", "ws_push") => o.rec.s2c.push(S2c {
                t,
                key: "push".into(),
                id: u(line, "push_id"),
                size: u(line, "size"),
                value: None,
                generation: None,
            }),
            ("handler", "ah_send") => {
                let step = s(line, "step").unwrap_or_default();
                if step == "manager_reply" {
                    o.rec.s2c.push(S2c {
                        t,
                        key: "ah_mgr".into(),
                        id: u(line, "id"),
                        size: u(line, "size"),
                        value: u(line, "host_id"),
                        generation: None,
                    });
                } else if let Some(kind) = u(line, "kind") {
                    let generation = if kind == 11 {
                        u(line, "generation").map(|g| g as u32).or_else(|| {
                            line.get("body_hex")
                                .and_then(Value::as_str)
                                .and_then(membership_generation)
                        })
                    } else {
                        None
                    };
                    o.rec.s2c.push(S2c {
                        t,
                        key: format!("ah:{kind}"),
                        id: u(line, "push_id"),
                        size: u(line, "body_size").or_else(|| u(line, "size")),
                        value: None,
                        generation,
                    });
                }
            }
            _ => {}
        }
        done
    }
}

fn mark_cut(o: &mut Open, why: &str) {
    if o.rec.problems.is_empty() {
        o.rec.complete_prefix = o.rec.c2s.len();
    }
    if !o.rec.problems.iter().any(|p| p == why) && o.rec.problems.len() < 8 {
        o.rec.problems.push(why.to_string());
    }
}

fn push_c2s(o: &mut Open, item: C2s, whole: bool, why: &str) {
    if !whole {
        mark_cut(o, why);
    }
    o.rec.c2s.push(item);
}

fn finish(mut o: Open, cut: Option<&str>) -> ConnRecord {
    if let Some(why) = cut {
        // the connection's end is not in the log: what was sent is still whole, it is the close that is missing
        if o.rec.close_ts.is_none() && !o.rec.problems.iter().any(|p| p == why) {
            o.rec.problems.push(why.to_string());
            if o.rec.problems.len() == 1 {
                o.rec.complete_prefix = o.rec.c2s.len();
            }
        }
    }
    if o.rec.problems.is_empty() {
        o.rec.complete_prefix = o.rec.c2s.len();
    }
    o.rec.kind = if o.saw_bap {
        match o.hello_kind {
            Some(1) => ConnKind::Gateway,
            Some(2) => ConnKind::ActivityHost,
            _ => ConnKind::Bap,
        }
    } else if o.saw_http {
        ConnKind::Http
    } else if o.saw_raw {
        ConnKind::Raw
    } else {
        ConnKind::Other
    };
    o.rec
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn feed(x: &mut Extractor, lines: &[Value]) -> Vec<ConnRecord> {
        lines.iter().flat_map(|l| x.push(l)).collect()
    }

    fn bap(conn: &str, seq: i64, ts: f64, n: u64, msg: u16, hex: &str, size: usize) -> Value {
        json!({"ts": ts, "seq": seq, "event": "handler", "conn": conn, "note": "bap_message", "dir": "c2s", "n": n,
               "frame_type": 1, "msg": msg, "id": n, "payload": {"size": size, "hex": hex}})
    }

    #[test]
    fn generation_from_membership_body() {
        assert_eq!(membership_generation("8000000080000000c08002"), Some(1));
        assert_eq!(membership_generation("8000000100"), Some(2));
        assert_eq!(membership_generation("8000000180"), Some(3));
        assert_eq!(membership_generation("0000000180"), None);
        assert_eq!(membership_generation("80"), None);
    }

    #[test]
    fn a_whole_gateway_link() {
        let mut x = Extractor::new("s");
        let out = feed(
            &mut x,
            &[
                json!({"ts": 10.0, "seq": 1, "event": "tcp_open", "conn": "t00001", "identity": "0009f10000000007", "preamble": true,
                       "orig_ip": "198.19.0.1", "orig_port": 7500, "host": "", "sock_id": -134217140}),
                json!({"ts": 10.1, "seq": 2, "event": "handler", "conn": "t00001", "note": "bap_message", "dir": "c2s", "n": 1,
                       "frame_type": 2, "msg": 25, "id": 0, "kind": 1, "payload": {"size": 2, "hex": "0a20"}}),
                bap("t00001", 3, 10.5, 2, 10, "01f7", 2),
                json!({"ts": 10.6, "seq": 4, "event": "handler", "conn": "t00001", "note": "ws_reply", "number": 503, "id": 2,
                       "size": 92, "account_id": 77}),
                json!({"ts": 11.0, "seq": 5, "event": "tcp_close", "conn": "t00001"}),
            ],
        );
        assert_eq!(out.len(), 1);
        let r = &out[0];
        assert_eq!(r.kind, ConnKind::Gateway);
        assert_eq!(r.xuid, "0009F10000000007");
        assert_eq!(
            r.preamble.as_ref().unwrap().line(),
            b"SRE1 TCP 198.19.0.1 7500 - -134217140\n"
        );
        assert!(r.is_complete(), "{:?}", r.problems);
        assert_eq!(r.complete_prefix, 2);
        assert!((r.c2s[1].t() - 0.5).abs() < 1e-9);
        assert_eq!(r.s2c[0].key, "ws:503");
        assert_eq!(r.s2c[0].value, Some(77));
    }

    #[test]
    fn cut_payloads_gaps_and_restarts() {
        let mut x = Extractor::new("s");
        let mut out = feed(
            &mut x,
            &[
                json!({"ts": 1.0, "seq": 50000, "event": "tcp_open", "conn": "t00002", "identity": "0009F10000000001"}),
                bap("t00002", 50001, 1.1, 1, 10, "0102", 2),
                bap("t00002", 50002, 1.2, 2, 8, "01", 2), // cut: size 2, one byte of hex
                bap("t00002", 50003, 1.3, 4, 8, "0102", 2), // gap
                // a line of a connection opened before the log: ignored
                bap("t09999", 50004, 1.3, 7, 8, "0102", 2),
                // the server restarts (seq drop without a start line): t00002 is cut, t00002 again is a new connection
                json!({"ts": 5.0, "seq": 3, "event": "tcp_open", "conn": "t00002", "identity": "0009F10000000002"}),
                bap("t00002", 4, 5.1, 1, 10, "0a", 1),
            ],
        );
        out.extend(x.finish());
        assert_eq!(out.len(), 2);
        assert_eq!(x.restarts, 1);
        let a = &out[0];
        assert_eq!(a.source, "s#0");
        assert_eq!(a.complete_prefix, 1);
        assert!(
            a.problems.iter().any(|p| p.contains("cut")),
            "{:?}",
            a.problems
        );
        assert!(
            a.problems.iter().any(|p| p.contains("gap")),
            "{:?}",
            a.problems
        );
        let b = &out[1];
        assert_eq!(b.source, "s#1");
        assert_eq!(b.xuid, "0009F10000000002");
        assert_eq!(b.complete_prefix, 1);
        assert_eq!(b.problems, ["open at the end of the log"]);
    }

    #[test]
    fn a_link_that_started_before_the_log_is_not_replayable() {
        let mut x = Extractor::new("s");
        let out = feed(
            &mut x,
            &[
                json!({"ts": 1.0, "seq": 1, "event": "tcp_open", "conn": "t1", "identity": "0009F10000000001"}),
                bap("t1", 2, 1.1, 5, 10, "0102", 2),
                json!({"ts": 2.0, "seq": 3, "event": "tcp_close", "conn": "t1"}),
            ],
        );
        assert_eq!(out[0].complete_prefix, 0);
    }
}
