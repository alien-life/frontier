//! Struct values between the state file's JSON and the codec's [`Value`], as gamestate.py `_to_json` / `_from_json` do: a
//! struct value is a dict keyed by member OFFSET (decimal strings in the file), a counted member a list (`null` = an absent
//! optional item), reals are floats, everything else integers.
//!
//! Also the log's view of a value (worldserver.py `_json`: `"+0x8"` keys, runs of >= 8 bytes as hex).

use std::collections::BTreeMap;

use frontier_codec::Value;
use serde_json::{json, Map, Number, Value as Json};

/// The file's JSON -> a codec value. Keys that are not offsets and `null` members are dropped (the Python's from_value
/// would skip a None member too); booleans become 0 / 1.
pub fn to_value(j: &Json) -> Value {
    match j {
        Json::Object(m) => {
            let mut out = BTreeMap::new();
            for (k, v) in m {
                if v.is_null() {
                    continue;
                }
                if let Some(off) = parse_offset(k) {
                    out.insert(off, to_value(v));
                }
            }
            Value::Struct(out)
        }
        Json::Array(items) => Value::List(
            items
                .iter()
                .map(|v| if v.is_null() { None } else { Some(to_value(v)) })
                .collect(),
        ),
        Json::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Int(i as i128)
            } else if let Some(u) = n.as_u64() {
                Value::Int(u as i128)
            } else {
                Value::Real(n.as_f64().unwrap_or(0.0) as f32)
            }
        }
        Json::Bool(b) => Value::Int(*b as i128),
        Json::String(s) => Value::Int(s.trim().parse::<i128>().unwrap_or(0)),
        Json::Null => Value::Struct(BTreeMap::new()),
    }
}

fn parse_offset(k: &str) -> Option<u32> {
    k.parse::<u32>().ok()
}

/// A codec value -> the file's JSON (`_to_json` of the decoded value).
pub fn to_json(v: &Value) -> Json {
    match v {
        Value::Int(i) => int_json(*i),
        Value::Real(x) => real_json(*x),
        Value::Struct(m) => Json::Object(
            m.iter()
                .map(|(k, v)| (k.to_string(), to_json(v)))
                .collect::<Map<String, Json>>(),
        ),
        Value::List(items) => Json::Array(
            items
                .iter()
                .map(|i| i.as_ref().map_or(Json::Null, to_json))
                .collect(),
        ),
        Value::Poly { definition, body } => json!({
            "definition": definition.map(|h| h.0),
            "body": body.as_deref().map_or(Json::Null, to_json),
        }),
        Value::Command {
            kind,
            condition,
            command,
            wait,
        } => {
            json!({"kind": kind, "condition": condition, "command": to_json(command), "wait": to_json(wait)})
        }
    }
}

pub fn int_json(i: i128) -> Json {
    if let Ok(v) = i64::try_from(i) {
        Json::from(v)
    } else if let Ok(v) = u64::try_from(i) {
        Json::from(v)
    } else {
        Json::String(i.to_string())
    }
}

/// A real as the Python keeps it: the f32 widened to a double (JSON cannot hold NaN / inf: they become null, where the
/// Python's json module would write the non-standard NaN / Infinity).
pub fn real_json(x: f32) -> Json {
    Number::from_f64(f64::from(x)).map_or(Json::Null, Json::Number)
}

/// worldserver.py `_json`: a value as the log shows it.
pub fn log_json(v: &Value) -> Json {
    match v {
        Value::Struct(m) => {
            let n = m.len();
            let byte_run = n >= 8
                && m.keys().enumerate().all(|(i, k)| *k as usize == i)
                && m.values()
                    .all(|v| matches!(v, Value::Int(i) if (0..256).contains(i)));
            if byte_run {
                let mut s = String::with_capacity(n * 2);
                for v in m.values() {
                    if let Value::Int(i) = v {
                        s.push_str(&format!("{:02x}", *i as u8));
                    }
                }
                return json!({ "bytes": s });
            }
            Json::Object(
                m.iter()
                    .map(|(k, v)| (format!("+0x{k:X}"), log_json(v)))
                    .collect(),
            )
        }
        Value::List(items) => Json::Array(
            items
                .iter()
                .map(|i| i.as_ref().map_or(Json::Null, log_json))
                .collect(),
        ),
        Value::Real(x) if !x.is_finite() => Json::String(format!("{x}")),
        other => to_json(other),
    }
}

/// `json.dumps(_json(value), sort_keys=True)`-like canonical text (the 501 request's key: a repeated request is not a
/// second character). Only equality matters, not the exact Python text.
pub fn canonical(v: &Value) -> String {
    log_json(v).to_string()
}

/// Python's `json.dumps(v, sort_keys=True)`: separators ", " / ": ", ASCII only (\uXXXX escapes), keys sorted.
pub fn dumps_sorted(v: &Json) -> String {
    let mut out = String::new();
    write_py(v, &mut out);
    out
}

fn write_py_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7E => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_py(v: &Json, out: &mut String) {
    match v {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(n) => out.push_str(&n.to_string()),
        Json::String(s) => write_py_str(s, out),
        Json::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_py(x, out);
            }
            out.push(']');
        }
        Json::Object(m) => {
            out.push('{');
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_py_str(k, out);
                out.push_str(": ");
                write_py(&m[k], out);
            }
            out.push('}');
        }
    }
}

/// Python's `==` between two JSON-loaded values: numbers by value (1 == 1.0, True == 1), lists / dicts member-wise, else equal.
pub fn py_eq(a: &Json, b: &Json) -> bool {
    let num = |v: &Json| -> Option<f64> {
        match v {
            Json::Number(n) => n.as_f64(),
            Json::Bool(x) => Some(f64::from(u8::from(*x))),
            _ => None,
        }
    };
    match (a, b) {
        (Json::Array(x), Json::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| py_eq(p, q))
        }
        (Json::Object(x), Json::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| py_eq(v, w)))
        }
        _ => match (num(a), num(b)) {
            (Some(p), Some(q)) => p == q,
            _ => a == b,
        },
    }
}

/// Python's str() of a JSON-loaded value (True / False / None, numbers as JSON prints them).
pub fn py_str(v: &Json) -> String {
    match v {
        Json::String(s) => s.clone(),
        Json::Bool(true) => "True".into(),
        Json::Bool(false) => "False".into(),
        Json::Null => "None".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_struct_list_real() {
        let j = json!({"0": 5, "8": {"0": 0, "8": [1, null, 3]}, "12": 0.25});
        let v = to_value(&j);
        assert_eq!(v.get(12), Some(&Value::Real(0.25)));
        assert_eq!(to_json(&v), j);
    }

    #[test]
    fn log_view_bytes_and_offsets() {
        let v = Value::st((0..8u32).map(|i| (i, Value::int(i))));
        assert_eq!(log_json(&v), json!({"bytes": "0001020304050607"}));
        let w = Value::st([(0x28, Value::int(1))]);
        assert_eq!(log_json(&w), json!({"+0x28": 1}));
    }
}
