//! The scenario's sensor slots (the `tools/sensor_dump.py` slot list that `ah_sensors_file` names, `activityhost.sensors_for` /
//! `_bubble_slots`) and slot references as the content files write them ("B/T/I", [B, T, I], {"bundle", "type", "index"}).

use std::collections::BTreeMap;

use frontier_instance::SlotKey;
use serde_json::Value;

use crate::json;

/// One slot of the dump: {"slot": n, "bundle": "hex", "type": t, "index": i, "bubble": b (-1 = global), "auth": "hex",
/// "sense": "hex" | null, "record": false (optional)}.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotInfo {
    pub key: SlotKey,
    /// the dump's running slot number (what the logs name)
    pub slot: Option<i64>,
    pub bubble: i32,
    pub auth: Option<u32>,
    pub sense: Option<u32>,
    /// `"record": false`: the dump says the slot has no record (the sandbox skips it for "all")
    pub record: bool,
}

/// Every slot of a scenario (the base dump and the per-bubble files), in dump order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotList {
    slots: Vec<SlotInfo>,
    by_key: BTreeMap<SlotKey, usize>,
    /// the dump's slot names ("heavy_ammo[0]", ...), when it gives them (fr5_crucible's objects)
    names: BTreeMap<SlotKey, String>,
}

impl SlotList {
    pub fn new(slots: Vec<SlotInfo>) -> SlotList {
        let mut out = SlotList::default();
        for s in slots {
            out.push(s);
        }
        out
    }

    /// A slot (a later one of the same key replaces the earlier in place).
    pub fn push(&mut self, s: SlotInfo) {
        if let Some(i) = self.by_key.get(&s.key) {
            self.slots[*i] = s;
        } else {
            self.by_key.insert(s.key, self.slots.len());
            self.slots.push(s);
        }
    }

    /// `sensors_for`: the "slots" of a sensor_dump.py output. Every slot needs bundle, type, index and bubble.
    pub fn from_dump_json(bytes: &[u8]) -> Result<SlotList, String> {
        let doc: Value = serde_json::from_slice(bytes).map_err(|e| format!("not JSON: {e}"))?;
        SlotList::from_dump(&doc)
    }

    pub fn from_dump(doc: &Value) -> Result<SlotList, String> {
        let slots = doc
            .get("slots")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| {
                let why = doc
                    .get("error")
                    .and_then(Value::as_str)
                    .map(|e| format!(" ({e})"))
                    .unwrap_or_default();
                format!("no slots in the dump{why}")
            })?;
        let mut out = SlotList::default();
        for s in slots {
            for k in ["bundle", "type", "index", "bubble"] {
                if s.get(k).is_none() {
                    return Err(format!("a slot without '{k}'"));
                }
            }
            let key = slot_key(s).ok_or("a slot with a bad bundle / type / index")?;
            if let Some(n) = s.get("name").and_then(Value::as_str) {
                out.names.insert(key, n.to_string());
            }
            out.push(SlotInfo {
                key,
                slot: s.get("slot").and_then(json::int),
                bubble: s.get("bubble").and_then(json::int).unwrap_or(-1) as i32,
                auth: s.get("auth").and_then(json::u32_of),
                sense: s.get("sense").and_then(json::u32_of),
                record: s.get("record") != Some(&Value::Bool(false)),
            });
        }
        Ok(out)
    }

    /// A slot's name in the dump (the activity host may set it for the slots it builds from its own dump type).
    pub fn set_name(&mut self, key: SlotKey, name: impl Into<String>) {
        self.names.insert(key, name.into());
    }

    pub fn name(&self, key: &SlotKey) -> Option<&str> {
        self.names.get(key).map(String::as_str)
    }

    /// Another dump's slots laid over these (a per-bubble file over the base).
    pub fn merge(&mut self, other: &SlotList) {
        for (k, n) in &other.names {
            self.names.insert(*k, n.clone());
        }
        for s in &other.slots {
            self.push(s.clone());
        }
    }

    pub fn all(&self) -> &[SlotInfo] {
        &self.slots
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn get(&self, key: &SlotKey) -> Option<&SlotInfo> {
        self.by_key.get(key).map(|i| &self.slots[*i])
    }

    /// `_bubble_slots(b)`: the slots of that bubble plus the global ones (bubble < 0).
    pub fn bubble(&self, bubble: i32) -> Vec<&SlotInfo> {
        self.slots
            .iter()
            .filter(|s| s.bubble == bubble || s.bubble < 0)
            .collect()
    }

    /// The bubble a slot belongs to (None = global or unknown).
    pub fn bubble_of(&self, key: &SlotKey) -> Option<u8> {
        self.get(key)
            .and_then(|s| u8::try_from(s.bubble).ok())
            .filter(|b| *b < 64)
    }

    /// `mod.sense_lookup(slots)`: the Sense definition of a slot.
    pub fn sense_of(&self, key: &SlotKey) -> Option<u32> {
        self.get(key).and_then(|s| s.sense)
    }

    /// The bubbles that have slots of their own.
    pub fn bubbles(&self) -> Vec<u8> {
        let mut out: Vec<u8> = self
            .slots
            .iter()
            .filter_map(|s| u8::try_from(s.bubble).ok())
            .filter(|b| *b < 64)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// `sandbox.slot_key` / `loot._slot_key`: "FC0E45A3/1/21" | ["FC0E45A3", 1, 21] | {"bundle", "type", "index"} -> SlotKey.
pub fn slot_key(v: &Value) -> Option<SlotKey> {
    let (b, t, i) = match v {
        Value::String(s) => {
            let s = s.strip_prefix("$slot:").unwrap_or(s);
            let mut parts = s.split('/');
            let b = parts.next()?;
            let t = parts.next()?;
            let i = parts.next()?;
            if parts.next().is_some() {
                return None;
            }
            (
                Value::String(b.to_string()),
                Value::String(t.to_string()),
                Value::String(i.to_string()),
            )
        }
        Value::Array(a) if a.len() >= 3 => (a[0].clone(), a[1].clone(), a[2].clone()),
        Value::Object(o) => (
            o.get("bundle")?.clone(),
            o.get("type")?.clone(),
            o.get("index")?.clone(),
        ),
        _ => return None,
    };
    let bundle = match &b {
        Value::String(s) => u32::from_str_radix(s.trim(), 16).ok()?,
        other => json::int(other)? as u32,
    };
    let kind = json::int(&t)?;
    let index = json::int(&i)?;
    Some(SlotKey {
        bundle,
        kind: u16::try_from(kind).ok()?,
        index: u16::try_from(index).ok()?,
    })
}

/// `sandbox.key_text`: "%08X/%d/%d".
pub fn key_text(k: &SlotKey) -> String {
    format!("{:08X}/{}/{}", k.bundle, k.kind, k.index)
}

/// A slot or a list of slots (`_slot_list`, `loot._slot_fits`'s "wanted"): "B/T/I", [B, T, I] or a list of either.
pub fn slot_list(v: &Value) -> Vec<SlotKey> {
    match v {
        Value::Array(a) if a.len() == 3 && a[1].is_number() => slot_key(v).into_iter().collect(),
        Value::Array(a) => a.iter().filter_map(slot_key).collect(),
        Value::Null => Vec::new(),
        other => slot_key(other).into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn slot_forms() {
        let k = SlotKey {
            bundle: 0xFC0E45A3,
            kind: 1,
            index: 21,
        };
        assert_eq!(slot_key(&json!("FC0E45A3/1/21")), Some(k));
        assert_eq!(slot_key(&json!(["FC0E45A3", 1, 21])), Some(k));
        assert_eq!(
            slot_key(&json!({"bundle": "FC0E45A3", "type": 1, "index": 21})),
            Some(k)
        );
        assert_eq!(slot_key(&json!("$slot:FC0E45A3/1/21")), Some(k));
        assert_eq!(key_text(&k), "FC0E45A3/1/21");
        assert_eq!(slot_list(&json!(["FC0E45A3", 1, 21])), vec![k]);
        assert_eq!(
            slot_list(&json!(["FC0E45A3/1/21", "FC0E45A3/1/22"])).len(),
            2
        );
    }

    #[test]
    fn dump_parse_and_bubbles() {
        let l = SlotList::from_dump(&json!({"slots": [
            {"slot": 1, "bundle": "0BADF00D", "type": 16, "index": 3, "bubble": -1, "auth": "808008A3", "sense": null},
            {"slot": 2, "bundle": "0BADF00D", "type": 1, "index": 5, "bubble": 14, "auth": "8080071E", "sense": "80800357"},
            {"slot": 3, "bundle": "0BADF00D", "type": 1, "index": 7, "bubble": 3, "auth": "8080071E", "sense": null}]}))
        .unwrap();
        assert_eq!(l.bubble(14).len(), 2);
        assert_eq!(l.bubbles(), vec![3, 14]);
        let k = slot_key(&json!("0BADF00D/1/5")).unwrap();
        assert_eq!(l.sense_of(&k), Some(0x80800357));
        assert_eq!(l.bubble_of(&k), Some(14));
        assert!(SlotList::from_dump(&json!({"slots": []})).is_err());
    }
}
