//! The value view of an image (ws_codec.Codec.to_value / from_value): nested data keyed by struct OFFSET.

use std::collections::BTreeMap;

use crate::schema::Handle;

/// One member's value.
///
/// * integers, bools (stored as integers, as in the Python), 32-bit handles and 8-byte ids: [`Value::Int`]
///   (signed types come out signed, unsigned ones unsigned; on the way in any integer is taken modulo the member's size,
///   as `int(v) & mask` in the Python)
/// * real32 (raw or quantised): [`Value::Real`] (the f32 as the image holds it, bit-exact)
/// * nested struct: [`Value::Struct`] {offset: value}; absent optional members are simply missing
/// * counted struct (an array): [`Value::List`], one item per field present; `None` = an optional item that is absent
/// * polymorphic member (type 34): [`Value::Poly`] (`{"definition": h or None, "body": {...}}` in the Python)
/// * actor command entry (type 38, tools/actor_commands.py): [`Value::Command`]
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i128),
    Real(f32),
    Struct(BTreeMap<u32, Value>),
    List(Vec<Option<Value>>),
    Poly {
        definition: Option<Handle>,
        body: Option<Box<Value>>,
    },
    Command {
        kind: i8,
        condition: i8,
        command: Box<Value>,
        wait: Box<Value>,
    },
}

impl Value {
    /// An empty struct value (every member zero / absent).
    pub fn empty() -> Value {
        Value::Struct(BTreeMap::new())
    }

    /// A struct value from (offset, value) pairs.
    pub fn st<I: IntoIterator<Item = (u32, Value)>>(members: I) -> Value {
        Value::Struct(members.into_iter().collect())
    }

    pub fn int<T: Into<i128>>(v: T) -> Value {
        Value::Int(v.into())
    }

    /// The member at `offset` of a struct value.
    pub fn get(&self, offset: u32) -> Option<&Value> {
        match self {
            Value::Struct(m) => m.get(&offset),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, offset: u32) -> Option<&mut Value> {
        match self {
            Value::Struct(m) => m.get_mut(&offset),
            _ => None,
        }
    }

    /// Set the member at `offset` (a no-op on a non-struct value); returns self for chaining.
    pub fn set(&mut self, offset: u32, v: Value) -> &mut Value {
        if let Value::Struct(m) = self {
            m.insert(offset, v);
        }
        self
    }

    pub fn as_int(&self) -> Option<i128> {
        match self {
            Value::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        self.as_int().and_then(|v| i64::try_from(v).ok())
    }

    pub fn as_u64(&self) -> Option<u64> {
        self.as_int().and_then(|v| u64::try_from(v).ok())
    }

    pub fn as_real(&self) -> Option<f32> {
        match self {
            Value::Real(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_struct(&self) -> Option<&BTreeMap<u32, Value>> {
        match self {
            Value::Struct(m) => Some(m),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[Option<Value>]> {
        match self {
            Value::List(v) => Some(v),
            _ => None,
        }
    }

    /// The canonical JSON form used by the parity tests (and readable in logs): struct keys `"+0x1C"` as the Python
    /// server's `_json` writes them, reals as `{"f32": "0x3F800000"}` (bit-exact), polymorphic members as
    /// `{"definition": "0x80802F50" | null, "body": ...}`, commands as `{"kind", "condition", "command", "wait"}`.
    pub fn to_canonical_json(&self) -> serde_json::Value {
        use serde_json::{json, Map, Value as J};
        match self {
            Value::Int(v) => {
                if let Ok(x) = i64::try_from(*v) {
                    J::from(x)
                } else if let Ok(x) = u64::try_from(*v) {
                    J::from(x)
                } else {
                    J::String(v.to_string())
                }
            }
            Value::Real(f) => json!({ "f32": format!("0x{:08X}", f.to_bits()) }),
            Value::Struct(m) => {
                let mut o = Map::new();
                for (k, v) in m {
                    o.insert(format!("+0x{k:X}"), v.to_canonical_json());
                }
                J::Object(o)
            }
            Value::List(items) => J::Array(
                items
                    .iter()
                    .map(|i| i.as_ref().map_or(J::Null, Value::to_canonical_json))
                    .collect(),
            ),
            Value::Poly { definition, body } => {
                let mut o = Map::new();
                o.insert(
                    "definition".into(),
                    definition.map_or(J::Null, |h| J::String(h.to_string())),
                );
                if let Some(b) = body {
                    o.insert("body".into(), b.to_canonical_json());
                }
                J::Object(o)
            }
            Value::Command {
                kind,
                condition,
                command,
                wait,
            } => json!({
                "kind": kind, "condition": condition, "command": command.to_canonical_json(), "wait": wait.to_canonical_json()
            }),
        }
    }
}

impl From<i64> for Value {
    fn from(v: i64) -> Value {
        Value::Int(v.into())
    }
}

impl From<u64> for Value {
    fn from(v: u64) -> Value {
        Value::Int(v.into())
    }
}

impl From<i32> for Value {
    fn from(v: i32) -> Value {
        Value::Int(v.into())
    }
}

impl From<u32> for Value {
    fn from(v: u32) -> Value {
        Value::Int(v.into())
    }
}

impl From<f32> for Value {
    fn from(v: f32) -> Value {
        Value::Real(v)
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Value {
        Value::Int(v as i128)
    }
}
