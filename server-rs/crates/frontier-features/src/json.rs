//! Small readers over `serde_json::Value` with the Python's coercions (the content files were written for `int()`,
//! `float()` and `_u32()`).

use serde_json::Value;

/// `int(v)` / `int(text, 0)`: a JSON integer, an integral float, a bool, or a decimal / "0x.." string.
pub fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().map(|u| u as i64))
            .or_else(|| n.as_f64().map(|f| f as i64)),
        Value::Bool(b) => Some(*b as i64),
        Value::String(s) => int_text(s),
        _ => None,
    }
}

/// `int(text, 0)` (Python literal rules: "0x1C", "28", "-3").
pub fn int_text(s: &str) -> Option<i64> {
    let t = s.trim();
    let (neg, body) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let v = if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        i64::from_str_radix(h, 16).ok()?
    } else if body.chars().all(|c| c.is_ascii_digit()) && !body.is_empty() {
        body.parse::<i64>().ok()?
    } else {
        return None;
    };
    Some(if neg { -v } else { v })
}

pub fn float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// `activityhost._u32`: a number, "0x1A2B3C4D", or the bare 8 hex digits the dump tools print.
pub fn u32_of(v: &Value) -> Option<u32> {
    match v {
        Value::String(s) => {
            let t = s.trim();
            let x = if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
                u64::from_str_radix(h, 16).ok()?
            } else {
                u64::from_str_radix(t, 16).ok()?
            };
            Some(x as u32)
        }
        _ => int(v).map(|x| x as u32),
    }
}

/// Python truthiness of a JSON value (`if cfg.get(...)`).
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Seconds (a JSON number) -> milliseconds, rounded; negative -> 0.
pub fn ms(seconds: f64) -> u64 {
    if seconds.is_finite() && seconds > 0.0 {
        (seconds * 1000.0).round() as u64
    } else {
        0
    }
}

/// One value or a list of them -> a list (the Python's `x if isinstance(x, list) else [x]`).
pub fn one_or_many(v: Option<&Value>) -> Vec<&Value> {
    match v {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a.iter().collect(),
        Some(x) => vec![x],
    }
}

/// A string or a list of strings (a beat's "requires" / "unless").
pub fn names(v: Option<&Value>) -> Vec<String> {
    one_or_many(v)
        .into_iter()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn coercions() {
        assert_eq!(int(&json!("0x1C")), Some(28));
        assert_eq!(int(&json!("-3")), Some(-3));
        assert_eq!(int(&json!(2.0)), Some(2));
        assert_eq!(int(&json!("faction")), None);
        assert_eq!(u32_of(&json!("ECF574B5")), Some(0xECF5_74B5));
        assert_eq!(u32_of(&json!("0x10")), Some(16));
        assert_eq!(u32_of(&json!(-1)), Some(0xFFFF_FFFF));
        assert!(truthy(Some(&json!([1]))) && !truthy(Some(&json!(0))));
        assert_eq!(ms(0.5), 500);
    }
}
