//! (c) Monitors: the client's Sense rows (kind 6) as state the server follows (`sre_server/monitors.py`, R226 / F769). Every
//! row is merged into its slot's state (kind 6 rows are deltas); each change is raised as a [`SenseChange`] for the script's
//! `sense` beats, the encounters and combat's actor-death credit, and a player monitor's change (slot type 28, Sense
//! 0x808005C3: the Spire's plates) is logged as `ah_sense_monitor`.

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_instance::{Feature, InstanceApi, InstanceEvent, LogNote, Record, SlotKey};
use serde_json::Value;

use crate::bus::{Flat, SenseChange, SENSE};
use crate::json;
use crate::rows::MONITOR_SENSE;
use crate::slots::{key_text, slot_list, SlotList};

/// a nested struct's numeric member is kept under (offset of the struct << 12) | its own offset
pub const NESTED: u32 = 0x1000;

fn number(r: &Record) -> Option<f64> {
    match r {
        Record::Int(v) => Some(*v as f64),
        Record::Real(f) => Some(*f as f64),
        _ => None,
    }
}

/// `monitors._value`: a decoded Sense value -> {offset: number}; one level of nested structs; a nested list of numbers
/// counts as its sum (X631: a squad's units lost over all its cells).
pub fn flatten(value: &Record) -> Flat {
    let mut out = BTreeMap::new();
    let Record::Struct(m) = value else {
        return out;
    };
    for (k, v) in m {
        if let Some(n) = number(v) {
            out.insert(*k, n);
        } else if let (Record::Struct(inner), true) = (v, *k < NESTED) {
            for (k2, v2) in inner {
                if *k2 >= NESTED {
                    continue;
                }
                let n = match v2 {
                    Record::List(l) if !l.is_empty() => {
                        let nums: Option<Vec<f64>> =
                            l.iter().map(|x| x.as_ref().and_then(number)).collect();
                        nums.map(|n| n.iter().sum())
                    }
                    other => number(other),
                };
                if let Some(n) = n {
                    out.insert((k << 12) | k2, n);
                }
            }
        }
    }
    out
}

/// "0x4" | 4 | "count" | "any" | "all" | "previous" | "0xC.0" -> the member's key.
pub fn member_key(v: &Value) -> Option<u32> {
    match v {
        Value::String(s) => {
            let t = s.trim().to_lowercase();
            match t.as_str() {
                "any" => Some(0),
                "all" => Some(1),
                "count" => Some(4),
                "previous" | "prev" => Some(8),
                _ => {
                    if let Some((outer, inner)) = t.split_once('.') {
                        let o = json::int_text(outer.trim_start_matches('+'))?;
                        let i = json::int_text(inner)?;
                        Some(((o as u32) << 12) | i as u32)
                    } else {
                        json::int_text(t.trim_start_matches('+')).map(|x| x as u32)
                    }
                }
            }
        }
        other => json::int(other).map(|x| x as u32),
    }
}

fn passes(on: &Value, values: &Flat) -> bool {
    let member = on.get("member").and_then(member_key).unwrap_or(4);
    let value = values.get(&member).copied().unwrap_or(0.0);
    let num = |k: &str| on.get(k).filter(|v| !v.is_null()).and_then(json::float);
    let tests: Vec<(&str, f64)> = ["at_least", "at_most", "equals"]
        .iter()
        .filter_map(|k| num(k).map(|n| (*k, n.trunc())))
        .collect();
    if tests.is_empty() {
        return value >= 1.0;
    }
    tests.iter().all(|(k, n)| match *k {
        "at_least" => value >= *n,
        "at_most" => value <= *n,
        _ => value == *n,
    })
}

/// `monitors.fits`: does a `sense` beat event fire for this change (the test true now and not before)?
pub fn fits(on: &Value, ch: &SenseChange) -> bool {
    if let Some(w) = on.get("slot").filter(|w| !w.is_null()) {
        if !slot_list(w).contains(&ch.key) {
            return false;
        }
    }
    if let (Some(b), Some(here)) = (on.get("bubble").and_then(json::int), ch.bubble) {
        if b != here as i64 {
            return false;
        }
    }
    passes(on, &ch.after) && !passes(on, &ch.before)
}

pub struct Monitors {
    slots: Arc<SlotList>,
    state: BTreeMap<SlotKey, Flat>,
}

impl Monitors {
    pub fn new(slots: Arc<SlotList>) -> Monitors {
        Monitors {
            slots,
            state: BTreeMap::new(),
        }
    }

    /// The merged state of a slot (for tests and status).
    pub fn state(&self, key: &SlotKey) -> Option<&Flat> {
        self.state.get(key)
    }
}

/// `monitors.log_fields`: the compact `ah_sense_monitor` dict {slot, any, count, all, previous, was} (absent values left out) -
/// the "sense" of a sense beat's `fired_by`.
pub fn log_fields(ch: &SenseChange) -> Value {
    let mut o = serde_json::Map::new();
    o.insert("slot".into(), Value::from(key_text(&ch.key)));
    for (name, v) in [
        ("any", ch.after.get(&0)),
        ("count", ch.after.get(&4)),
        ("all", ch.after.get(&1)),
        ("previous", ch.after.get(&8)),
        ("was", ch.before.get(&4)),
    ] {
        if let Some(v) = fmt_num(v) {
            o.insert(name.into(), Value::from(v));
        }
    }
    Value::Object(o)
}

fn fmt_num(v: Option<&f64>) -> Option<i64> {
    v.map(|x| *x as i64)
}

impl Feature for Monitors {
    fn name(&self) -> &'static str {
        "monitors"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let InstanceEvent::Sense { link, update } = ev else {
            return;
        };
        for row in &update.rows {
            if !matches!(row.value, Record::Struct(_)) {
                continue;
            }
            let key = row.slot;
            let before = self.state.get(&key).cloned().unwrap_or_default();
            let mut after = before.clone();
            after.extend(flatten(&row.value));
            self.state.insert(key, after.clone());
            let monitor = match self.slots.sense_of(&key) {
                Some(s) => s == MONITOR_SENSE,
                None => self.slots.get(&key).is_none() && key.kind == 28,
            };
            let bubble = self.slots.bubble_of(&key);
            if monitor {
                let mut n = LogNote::new("ah_sense_monitor").s("slot", key_text(&key));
                if let Some(b) = bubble {
                    n = n.i("bubble", b as i64);
                }
                for (name, off) in [("any", 0u32), ("count", 4), ("all", 1), ("previous", 8)] {
                    if let Some(v) = fmt_num(after.get(&off)) {
                        n = n.i(name, v);
                    }
                }
                if let Some(v) = fmt_num(before.get(&4)) {
                    n = n.i("was", v);
                }
                api.log(n);
            }
            api.raise_any(
                SENSE,
                Arc::new(SenseChange {
                    link: *link,
                    key,
                    bubble,
                    before,
                    after,
                    raw: row.value.clone(),
                    monitor,
                }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_instance::LinkId;
    use serde_json::json;

    fn change(before: &[(u32, f64)], after: &[(u32, f64)]) -> SenseChange {
        SenseChange {
            link: LinkId(1),
            key: SlotKey {
                bundle: 0x43E6_6B43,
                kind: 28,
                index: 75,
            },
            bubble: Some(28),
            before: before.iter().copied().collect(),
            after: after.iter().copied().collect(),
            raw: Record::default(),
            monitor: true,
        }
    }

    #[test]
    fn fits_rises_only() {
        let on =
            json!({"event": "sense", "slot": "43E66B43/28/75", "member": "count", "at_least": 1});
        assert!(fits(&on, &change(&[], &[(4, 1.0)])));
        assert!(
            !fits(&on, &change(&[(4, 1.0)], &[(4, 2.0)])),
            "already true before"
        );
        let off = json!({"event": "sense", "slot": "43E66B43/28/75", "at_most": 0});
        assert!(fits(&off, &change(&[(4, 1.0)], &[(4, 0.0)])));
        let wrong = json!({"event": "sense", "slot": "43E66B43/28/76"});
        assert!(!fits(&wrong, &change(&[], &[(4, 1.0)])));
        assert!(!fits(&json!({"bubble": 3}), &change(&[], &[(4, 1.0)])));
    }

    #[test]
    fn flatten_nested_and_lists() {
        let v = Record::st([
            (0, Record::int(3)),
            (0x10, Record::Real(2.5)),
            (
                0x18,
                Record::st([(
                    4,
                    Record::List(vec![Some(Record::int(1)), Some(Record::int(2))]),
                )]),
            ),
        ]);
        let f = flatten(&v);
        assert_eq!(f[&0], 3.0);
        assert_eq!(f[&0x10], 2.5);
        assert_eq!(f[&((0x18 << 12) | 4)], 3.0);
        assert_eq!(member_key(&json!("0x18.4")), Some((0x18 << 12) | 4));
        assert_eq!(member_key(&json!("count")), Some(4));
    }
}
