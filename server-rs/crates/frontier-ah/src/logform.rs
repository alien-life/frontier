//! A codec [`Value`] in the Python server's log form (`sre_server/worldserver._json`), as `ah_client` lines carry it in `value`:
//! struct keys `"+0x1C"`, a struct of at least 8 u8-ranged integers at offsets 0..n as `{"bytes": hex}`, lists as lists (None =
//! null), reals as floats (NaN / inf as their Python repr strings), polymorphic members as `{"definition", "body"}`, type-38 commands
//! as `{"kind", "condition", "command", "wait"}`. Tools read it (acklag_local.py: kind 36 `value["+0x0"]`; go_delay.py: kind 17
//! `value["+0x4"]`). W3's corpus test proved this form equal to the Python's on every logged client value (NOTES_W3 W3-6).

use frontier_codec::Value;
use serde_json::{json, Map, Value as J};

pub fn log_json(v: &Value) -> J {
    match v {
        Value::Int(i) => match i64::try_from(*i) {
            Ok(x) => J::from(x),
            Err(_) => u64::try_from(*i).map_or_else(|_| J::String(i.to_string()), J::from),
        },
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
            let run = m.len() >= 8
                && m.keys().enumerate().all(|(i, k)| *k == i as u32)
                && m.values()
                    .all(|x| matches!(x, Value::Int(i) if (0..256).contains(i)));
            if run {
                let mut s = String::with_capacity(m.len() * 2);
                for x in m.values() {
                    if let Value::Int(b) = x {
                        s.push_str(&format!("{:02x}", *b as u8));
                    }
                }
                return json!({ "bytes": s });
            }
            let mut o = Map::with_capacity(m.len());
            for (k, x) in m {
                o.insert(format!("+0x{k:X}"), log_json(x));
            }
            J::Object(o)
        }
        Value::Poly { definition, body } => {
            let mut o = Map::new();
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
        } => {
            json!({ "kind": kind, "condition": condition, "command": log_json(command), "wait": log_json(wait) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_bytes_and_reals() {
        let v = Value::st([(0, Value::int(7)), (0x1C, Value::Real(0.5))]);
        assert_eq!(log_json(&v), json!({"+0x0": 7, "+0x1C": 0.5}));
        let b = Value::st((0..8).map(|i| (i, Value::int(i + 1))));
        assert_eq!(log_json(&b), json!({"bytes": "0102030405060708"}));
        assert_eq!(log_json(&Value::Real(f32::NAN)), json!("nan"));
    }
}
