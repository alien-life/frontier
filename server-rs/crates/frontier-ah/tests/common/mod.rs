//! Helpers shared by the golden and corpus tests: gzip JSON reading, hex, and the two JSON forms of a codec value.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use frontier_codec::{Handle, Value};
use serde_json::Value as J;

pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// server-rs/corpus/ah (git-ignored; made by tools/extract_corpus.py)
pub fn corpus_dir() -> PathBuf {
    crate_dir().join("../../corpus/ah")
}

pub fn read_gz(path: &Path) -> String {
    let f = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut s = String::new();
    flate2::read::GzDecoder::new(f)
        .read_to_string(&mut s)
        .unwrap();
    s
}

/// Each line of a .jsonl.gz as JSON.
pub fn gz_lines(path: &Path) -> impl Iterator<Item = J> {
    let f = std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    BufReader::new(flate2::read::GzDecoder::new(f))
        .lines()
        .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
}

pub fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

pub fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn ju(j: &J) -> i128 {
    if let Some(v) = j.as_i64() {
        v as i128
    } else if let Some(v) = j.as_u64() {
        v as i128
    } else if let Some(b) = j.as_bool() {
        b as i128
    } else {
        panic!("not an integer: {j}")
    }
}

/// golden.py's `jv` form -> Value: struct keys decimal strings, reals {"f32": bits}, lists, {"definition", "body"} for a
/// polymorphic member, {"kind", "condition", "command", "wait"} for a type-38 entry.
pub fn golden_value(j: &J) -> Value {
    match j {
        J::Number(_) | J::Bool(_) => Value::Int(ju(j)),
        J::Array(a) => Value::List(
            a.iter()
                .map(|x| {
                    if x.is_null() {
                        None
                    } else {
                        Some(golden_value(x))
                    }
                })
                .collect(),
        ),
        J::Object(o) => {
            if let Some(b) = o.get("f32") {
                return Value::Real(f32::from_bits(
                    u32::from_str_radix(b.as_str().unwrap(), 16).unwrap(),
                ));
            }
            if o.contains_key("definition") {
                let d = &o["definition"];
                return Value::Poly {
                    definition: if d.is_null() {
                        None
                    } else {
                        Some(Handle(ju(d) as u32))
                    },
                    body: o.get("body").map(|b| Box::new(golden_value(b))),
                };
            }
            if o.contains_key("condition") && o.contains_key("kind") {
                return Value::Command {
                    kind: ju(&o["kind"]) as i8,
                    condition: ju(&o["condition"]) as i8,
                    command: Box::new(
                        o.get("command")
                            .map(golden_value)
                            .unwrap_or_else(Value::empty),
                    ),
                    wait: Box::new(o.get("wait").map(golden_value).unwrap_or_else(Value::empty)),
                };
            }
            Value::st(
                o.iter()
                    .map(|(k, v)| (k.parse::<u32>().unwrap(), golden_value(v))),
            )
        }
        _ => panic!("unexpected golden value {j}"),
    }
}

/// A Value in the Python server's log form (`worldserver._json`): struct keys "+0x1C", a struct of >= 8 u8-ranged ints at
/// offsets 0..n as {"bytes": hex}, lists as lists (None = null), reals as floats (NaN / inf as their repr strings),
/// polymorphic members as {"definition", "body"}, commands as {"kind", "condition", "command", "wait"}.
pub fn log_json(v: &Value) -> J {
    match v {
        Value::Int(i) => {
            if let Ok(x) = i64::try_from(*i) {
                J::from(x)
            } else {
                J::from(u64::try_from(*i).unwrap())
            }
        }
        Value::Real(f) => {
            let d = *f as f64;
            if d.is_nan() {
                J::String("nan".into())
            } else if d.is_infinite() {
                J::String(if d > 0.0 { "inf".into() } else { "-inf".into() })
            } else {
                J::from(d)
            }
        }
        Value::List(l) => J::Array(
            l.iter()
                .map(|x| x.as_ref().map_or(J::Null, log_json))
                .collect(),
        ),
        Value::Struct(m) => {
            let n = m.len();
            let run = n >= 8
                && m.keys().enumerate().all(|(i, k)| *k == i as u32)
                && m.values()
                    .all(|x| matches!(x, Value::Int(i) if (0..256).contains(i)));
            if run {
                let b: Vec<u8> = m.values().map(|x| x.as_int().unwrap() as u8).collect();
                return serde_json::json!({ "bytes": to_hex(&b) });
            }
            J::Object(
                m.iter()
                    .map(|(k, x)| (format!("+0x{k:X}"), log_json(x)))
                    .collect(),
            )
        }
        Value::Poly { definition, body } => {
            let mut o = serde_json::Map::new();
            o.insert(
                "definition".into(),
                definition.map_or(J::Null, |h| J::from(h.0)),
            );
            if let Some(b) = body {
                o.insert("body".into(), log_json(b));
            }
            J::Object(o)
        }
        Value::Command {
            kind,
            condition,
            command,
            wait,
        } => serde_json::json!({
            "kind": kind, "condition": condition, "command": log_json(command), "wait": log_json(wait)
        }),
    }
}

/// Equality of two log-form JSON values with reals compared as f32 (the log holds the f32 widened to a Python float; JSON
/// parsing can be one f64 ulp off, which never changes the f32).
pub fn log_eq(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Number(x), J::Number(y)) => {
            if x.is_f64() || y.is_f64() {
                x.as_f64().map(|v| v as f32) == y.as_f64().map(|v| v as f32)
            } else {
                x == y
            }
        }
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| log_eq(p, q))
        }
        (J::Object(x), J::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| log_eq(v, w)))
        }
        _ => a == b,
    }
}
