//! Log notes: what the Python handlers write with `req.log(name, **fields)` (a `handler` line of server.jsonl with
//! `note = name`). The protocols here return them instead of writing them; frontier-server adds the envelope (`ts`, `conn`,
//! `seq`, ...) and writes the line. Field names and order follow the Python so xbugtrace.py, opsagent and the other tools keep
//! working (ARCHITECTURE.md principle 8). As in the Python, a field whose value is `None` is left out.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub name: &'static str,
    pub fields: Vec<(&'static str, Value)>,
}

impl Note {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            fields: Vec::new(),
        }
    }

    /// Adds a field; `Value::Null` (the Python's `None`) is dropped, as the handlers' `log()` drops it.
    pub fn with(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        let v = value.into();
        if !v.is_null() {
            self.fields.push((key, v));
        }
        self
    }

    /// The value of a field (tests and callers that act on a note).
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
    }

    /// The fields as a JSON object, in order.
    pub fn to_json(&self) -> serde_json::Map<String, Value> {
        self.fields
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }
}

/// `{"size": n, "hex": ..., "truncated": true?}`: how the Python logs a byte string (`_blob(data, limit)`).
pub fn blob(data: &[u8], limit: usize) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("size".into(), Value::from(data.len()));
    m.insert(
        "hex".into(),
        Value::from(crate::hex(&data[..data.len().min(limit)])),
    );
    if data.len() > limit {
        m.insert("truncated".into(), Value::Bool(true));
    }
    Value::Object(m)
}

/// `Option<T>` into a note value (`None` -> null, then dropped by [`Note::with`]).
pub fn opt<T: Into<Value>>(v: Option<T>) -> Value {
    v.map(Into::into).unwrap_or(Value::Null)
}
