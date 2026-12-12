//! Incidents (C2H kind 18) as the content reads them: the game's incident names by the integers in the record
//! (`loot.INCIDENT_WORDS` / `INCIDENT_RULES`, FINDINGS F361), the "match" test of a beat or a loot trigger
//! (`loot.incident_matches`), the kill's loot nonce (`ah_ref.incident_loot_nonce`) and the slot references in the event data
//! (`activityhost._trigger_slot` / `_incident_slots`).

use std::collections::{BTreeMap, BTreeSet};

use frontier_instance::{LootNonce, SlotKey};
use serde_json::Value;

use crate::json;
use crate::slots::SlotList;

/// definition name -> index in the incident table of disc 1.00 (`loot.INCIDENT_WORDS`).
pub const INCIDENT_WORDS: &[(&str, u16)] = &[
    ("player_left", 0),
    ("progression_terminal", 18),
    ("patrol_complete", 76),
    ("player_respawned", 77),
    ("combatants_melee", 78),
    ("sequence", 91),
    ("inspection", 108),
    ("ability_resurrection", 141),
    ("rescue", 151),
    ("bounty_complete", 166),
    ("player_spawned", 214),
    ("loot", 218),
    ("none", 238),
    ("suicide", 239),
    ("any_kill", 270),
    ("cinematic_finished", 318),
    ("debug", 326),
    ("activity_complete", 342),
    ("phase_end", 411),
    ("capture", 476),
    ("betrayal", 511),
    ("item_action", 516),
    ("ambush_kill", 543),
    ("cinematic_skip", 602),
    ("progression", 616),
    ("recover", 620),
    ("achievement", 647),
    ("kill", 649),
    ("player_joined", 651),
    ("activity_generic", 654),
    ("item_equipped", 680),
    ("player_spawned_initial", 721),
    ("resurrection_ally", 726),
    ("player_died", 750),
    ("achievement_resurrection", 811),
    ("cinematic_started", 947),
    ("assist_damage", 951),
    ("resurrection", 972),
    ("emote", 986),
    ("enter_orbit", 993),
    ("hard_wipe", 1061),
    ("player_trigger", 1191),
    ("interaction", 1259),
    ("pvp_suicide", 1273),
    ("player_resurrected", 1277),
    ("activity_failed", 1284),
    ("worldserver_kill", 1296),
    ("in_ghost", 1313),
    ("self_resurrection", 1325),
    ("ambient_kill", 1336),
    ("flanked_kill", 1346),
];

/// The word table in effect (`loot.incident_words`: the built-in one, or one followed by name hash through a dump).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Words(pub BTreeMap<String, u16>);

impl Default for Words {
    fn default() -> Words {
        Words(
            INCIDENT_WORDS
                .iter()
                .map(|(n, i)| (n.to_string(), *i))
                .collect(),
        )
    }
}

fn fnv1(text: &str) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for b in text.bytes() {
        h = h.wrapping_mul(0x0100_0193) ^ b as u32;
    }
    h
}

impl Words {
    pub fn get(&self, name: &str) -> Option<u16> {
        self.0.get(name).copied()
    }

    /// `loot.incident_words(path)`: a `tools/item_table.py --incidents all` dump; the names are looked up by their FNV-1
    /// hash, so another build's indices are followed. A dump that names none of them keeps the built-in table.
    pub fn from_dump(doc: &Value) -> Words {
        let entries = doc
            .get("entries")
            .and_then(Value::as_array)
            .or_else(|| doc.as_array());
        let mut by_hash = BTreeMap::new();
        for e in entries.into_iter().flatten() {
            if let (Some(h), Some(i)) = (
                e.get("name_hash").and_then(json::u32_of),
                e.get("index").and_then(json::int),
            ) {
                by_hash.insert(h, i as u16);
            }
        }
        let found: BTreeMap<String, u16> = INCIDENT_WORDS
            .iter()
            .filter_map(|(n, _)| by_hash.get(&fnv1(n)).map(|i| (n.to_string(), *i)))
            .collect();
        if found.is_empty() {
            Words::default()
        } else {
            Words(found)
        }
    }

    fn index(&self, names: &[&str]) -> Vec<i32> {
        names
            .iter()
            .map(|n| self.get(n).map(i32::from).unwrap_or(-1))
            .collect()
    }

    /// `loot.incident_names`: every rule name that fits the record, most specific first.
    pub fn names(&self, record: &[u16]) -> Vec<String> {
        let members: BTreeSet<i32> = record.iter().map(|v| *v as i32).collect();
        let mut out = Vec::new();
        for (name, rule) in RULES {
            if let Some(exact) = rule.exact {
                let want = self.index(exact);
                if record.iter().map(|v| *v as i32).collect::<Vec<_>>() != want {
                    continue;
                }
            }
            if self.index(rule.all).iter().any(|v| !members.contains(v))
                || self.index(rule.none).iter().any(|v| members.contains(v))
            {
                continue;
            }
            out.push(name.to_string());
        }
        out
    }
}

struct Rule {
    all: &'static [&'static str],
    none: &'static [&'static str],
    exact: Option<&'static [&'static str]>,
}

/// `loot.INCIDENT_RULES`, most specific first.
const RULES: &[(&str, Rule)] = &[
    (
        "player_first_spawn",
        Rule {
            all: &["player_spawned_initial"],
            none: &[],
            exact: None,
        },
    ),
    (
        "player_respawn",
        Rule {
            all: &["player_respawned"],
            none: &[],
            exact: None,
        },
    ),
    (
        "player_death",
        Rule {
            all: &["player_died"],
            none: &[],
            exact: None,
        },
    ),
    (
        "unit_death",
        Rule {
            all: &["kill"],
            none: &["player_died"],
            exact: None,
        },
    ),
    (
        "trigger",
        Rule {
            all: &[],
            none: &[],
            exact: Some(&["player_trigger"]),
        },
    ),
    (
        "player_spawn",
        Rule {
            all: &["player_spawned"],
            none: &[],
            exact: None,
        },
    ),
    (
        "death",
        Rule {
            all: &["any_kill"],
            none: &[],
            exact: None,
        },
    ),
];

fn is_rule(name: &str) -> bool {
    RULES.iter().any(|(n, _)| *n == name)
}

/// `loot.incident_matches`: does one incident record fit a "match" (None / {} / "any"; a rule name; a definition's own name;
/// a list = how the record begins; {"position": value(s)})?
pub fn matches(m: Option<&Value>, record: &[u16], names: &[String], words: &Words) -> bool {
    let Some(m) = m else { return true };
    match m {
        Value::Null => true,
        Value::String(s) if s == "any" => true,
        Value::String(s) if is_rule(s) => names.iter().any(|n| n == s),
        Value::String(s) => words.get(s).is_some_and(|i| record.contains(&i)),
        Value::Array(a) => {
            a.len() <= record.len()
                && a.iter()
                    .zip(record)
                    .all(|(w, r)| json::int(w) == Some(*r as i64))
        }
        Value::Object(o) => {
            for (k, want) in o {
                let Some(pos) = json::int_text(k).and_then(|p| usize::try_from(p).ok()) else {
                    return false;
                };
                let Some(v) = record.get(pos) else {
                    return false;
                };
                let ok = json::one_or_many(Some(want))
                    .iter()
                    .any(|w| json::int(w) == Some(*v as i64));
                if !ok {
                    return false;
                }
            }
            true
        }
        _ => true,
    }
}

/// `ah_ref.incident_loot_nonce`: u32 = payload bits 0-31, s8 = bits 32-34 (value + 1), s64 = bits 35-98.
pub fn loot_nonce(data: &[u8]) -> Option<LootNonce> {
    if data.len() < 13 {
        return None;
    }
    let mut n: u128 = 0;
    for b in &data[..13] {
        n = (n << 8) | *b as u128;
    }
    let serial = (n >> (104 - 32)) as u32;
    let kind = (((n >> (104 - 35)) & 7) as i8) - 1;
    let id = ((n >> (104 - 99)) & u64::MAX as u128) as u64 as i64;
    Some(LootNonce { serial, kind, id })
}

/// Bit `pos` (MSB first) .. `pos + bits` of `data` as an integer (bits <= 64).
fn bits_at(data: &[u8], pos: usize, bits: usize) -> Option<u64> {
    if pos + bits > data.len() * 8 || bits > 64 {
        return None;
    }
    let mut v: u64 = 0;
    for i in pos..pos + bits {
        let bit = (data[i / 8] >> (7 - (i % 8))) & 1;
        v = (v << 1) | bit as u64;
    }
    Some(v)
}

/// A slot reference at bit `pos`: u32 bundle | 6 bits type + 1 | 16 bits index + 0x8000.
fn reference_at(data: &[u8], pos: usize) -> Option<(u32, i32, i32)> {
    let bundle = bits_at(data, pos, 32)? as u32;
    let kind = bits_at(data, pos + 32, 6)? as i32 - 1;
    let index = bits_at(data, pos + 38, 16)? as i32 - 0x8000;
    Some((bundle, kind, index))
}

/// `_trigger_slot`: the trigger inside a player_trigger incident's event data, at bit 239 (run H29c, F361).
pub fn trigger_slot(data: &[u8]) -> Option<SlotKey> {
    let (bundle, kind, index) = reference_at(data, 239)?;
    if kind < 0 || index < 0 {
        return None;
    }
    Some(SlotKey {
        bundle,
        kind: kind as u16,
        index: index as u16,
    })
}

/// `_incident_slots`: slot references inside the event data whose bundle, type and index the dump lists.
pub fn incident_slots(data: &[u8], slots: &SlotList) -> Vec<SlotKey> {
    if data.is_empty() || slots.is_empty() {
        return Vec::new();
    }
    let bundles: BTreeSet<u32> = slots.all().iter().map(|s| s.key.bundle).collect();
    let total = data.len() * 8;
    let mut out = Vec::new();
    if total < 54 {
        return out;
    }
    for pos in 0..=total - 54 {
        let Some(b) = bits_at(data, pos, 32) else {
            break;
        };
        if !bundles.contains(&(b as u32)) {
            continue;
        }
        let Some((bundle, kind, index)) = reference_at(data, pos) else {
            continue;
        };
        if kind < 0 || index < 0 {
            continue;
        }
        let key = SlotKey {
            bundle,
            kind: kind as u16,
            index: index as u16,
        };
        if slots.get(&key).is_some() && !out.contains(&key) {
            out.push(key);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_follow_the_rules() {
        let w = Words::default();
        assert_eq!(
            w.names(&[270, 649, 855, 899, 1142, 1364]),
            vec!["unit_death", "death"]
        );
        assert_eq!(
            w.names(&[270, 649, 750, 977]),
            vec!["player_death", "death"]
        );
        assert_eq!(w.names(&[1191]), vec!["trigger"]);
        assert_eq!(
            w.names(&[214, 1277, 721]),
            vec!["player_first_spawn", "player_spawn"]
        );
    }

    #[test]
    fn match_forms() {
        let w = Words::default();
        let rec = [270u16, 649, 855];
        let names = w.names(&rec);
        assert!(matches(Some(&json!("unit_death")), &rec, &names, &w));
        assert!(!matches(Some(&json!("player_death")), &rec, &names, &w));
        assert!(matches(Some(&json!("kill")), &rec, &names, &w));
        assert!(matches(Some(&json!([270, 649])), &rec, &names, &w));
        assert!(!matches(Some(&json!([649])), &rec, &names, &w));
        assert!(matches(Some(&json!({"1": [648, 649]})), &rec, &names, &w));
        assert!(!matches(Some(&json!({"5": 1})), &rec, &names, &w));
        assert!(matches(None, &rec, &names, &w));
    }

    #[test]
    fn nonce_bits() {
        // serial 0x01020304, s8 field 2 (kind 1), id 5: bits 0-31, 32-34, 35-98
        let mut n: u128 = 0x0102_0304u128 << (104 - 32);
        n |= 2u128 << (104 - 35);
        n |= 5u128 << (104 - 99);
        let bytes: Vec<u8> = (0..13).map(|i| (n >> (8 * (12 - i))) as u8).collect();
        assert_eq!(
            loot_nonce(&bytes),
            Some(LootNonce {
                serial: 0x0102_0304,
                kind: 1,
                id: 5
            })
        );
        assert_eq!(loot_nonce(&bytes[..12]), None);
    }
}
