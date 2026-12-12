//! The WorldServer's settings: the `ws_*` keys of the bap-gateway rule over worldserver.py DEFAULTS (`Engine._cfg`), with
//! the same names and the Python's meaning of each value (truthiness, "0x.." numbers). Immutable; a reload builds a new one.

use std::sync::OnceLock;

use serde_json::{Map, Value as Json};

static DEFAULTS_JSON: &str = include_str!("../data/ws_defaults.json");

/// worldserver.py DEFAULTS (data/ws_defaults.json, written from the module by `json.dump(ws.DEFAULTS)`).
pub fn defaults() -> &'static Map<String, Json> {
    static CELL: OnceLock<Map<String, Json>> = OnceLock::new();
    CELL.get_or_init(|| serde_json::from_str(DEFAULTS_JSON).unwrap_or_default())
}

/// Python truthiness of a JSON value.
pub fn truthy(v: &Json) -> bool {
    match v {
        Json::Null => false,
        Json::Bool(b) => *b,
        Json::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Json::String(s) => !s.is_empty(),
        Json::Array(a) => !a.is_empty(),
        Json::Object(o) => !o.is_empty(),
    }
}

/// worldserver.py `_number`: an int, or a string read with base prefix ("0x..", "17").
pub fn number(v: &Json) -> Option<i64> {
    match v {
        Json::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().map(|u| u as i64))
            .or_else(|| n.as_f64().map(|f| f as i64)),
        Json::String(s) => parse_int_text(s),
        Json::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// Python `int(text, 0)`.
pub fn parse_int_text(s: &str) -> Option<i64> {
    let t = s.trim().replace('_', "");
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r.to_string()),
        None => (false, t.trim_start_matches('+').to_string()),
    };
    let lower = t.to_ascii_lowercase();
    let v = if let Some(h) = lower.strip_prefix("0x") {
        i64::from_str_radix(h, 16).ok()?
    } else if let Some(o) = lower.strip_prefix("0o") {
        i64::from_str_radix(o, 8).ok()?
    } else if let Some(b) = lower.strip_prefix("0b") {
        i64::from_str_radix(b, 2).ok()?
    } else {
        if lower.len() > 1 && lower.starts_with('0') && lower.chars().any(|c| c != '0') {
            return None; // int("017", 0) raises
        }
        lower.parse::<i64>().ok()?
    };
    Some(if neg { -v } else { v })
}

/// Python `int(v)` of a setting value (int, float, numeric string).
pub fn int_of(v: &Json) -> Option<i64> {
    match v {
        Json::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().map(|u| u as i64))
            .or_else(|| n.as_f64().map(|f| f.trunc() as i64)),
        Json::String(s) => s.trim().parse::<i64>().ok(),
        Json::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

const FLAG_SETTINGS: [&str; 3] = [
    "ws_character_unlocks",
    "ws_account_unlocks",
    "ws_account_unlocks_b",
];
/// A 2-bit unlock flag with bias 1: -1..2 (worldserver.FLAG_STATES).
pub const FLAG_STATES: (i64, i64) = (-1, 2);
/// struct 0x808017F0 members by offset -> (lo, hi) (worldserver.SETTINGS_RECORD_MEMBERS).
pub const SETTINGS_RECORD_MEMBERS: [(u32, i64, i64); 12] = [
    (0, 0, 1),
    (1, 0, 14),
    (2, 0, 6),
    (3, 0, 14),
    (4, 0, 2),
    (5, 0, 2),
    (6, 0, 6),
    (7, 0, 1),
    (8, 0, 1),
    (9, 0, 1),
    (10, 0, 1),
    (11, 0, 1),
];

/// worldserver.settings_seed: {"6": 4} -> [(6, 4)], or the problem text.
pub fn settings_seed(setting: &Json) -> Result<Vec<(u32, i64)>, String> {
    let mut out = Vec::new();
    let Some(m) = setting.as_object() else {
        return Ok(out);
    };
    for (k, v) in m {
        let off = parse_int_text(k)
            .ok_or_else(|| format!("invalid literal for int() with base 0: '{k}'"))?;
        let Some(&(_, lo, hi)) = SETTINGS_RECORD_MEMBERS
            .iter()
            .find(|r| i64::from(r.0) == off)
        else {
            return Err(format!(
                "ws_account_settings_seed: no member at +{off:#x} of the settings record (0-11)"
            ));
        };
        let val = int_of(v)
            .ok_or_else(|| format!("ws_account_settings_seed: +{off:#x} is not a number"))?;
        if !(lo..=hi).contains(&val) {
            return Err(format!(
                "ws_account_settings_seed: +{off:#x} takes {lo}..{hi}, not {val}"
            ));
        }
        out.push((off as u32, val));
    }
    Ok(out)
}

/// The merged settings of one rule (what `Engine._cfg` returns) plus the R276 problems found while reading them.
#[derive(Clone, Debug)]
pub struct WsConfig {
    map: Map<String, Json>,
    pub problems: Vec<String>,
}

impl Default for WsConfig {
    fn default() -> Self {
        WsConfig::from_settings(&Map::new())
    }
}

impl WsConfig {
    /// `Engine._cfg`: DEFAULTS, then every `ws_*` key of the rule's settings; then `_refuse_unfit`.
    pub fn from_settings(settings: &Map<String, Json>) -> WsConfig {
        let mut map = defaults().clone();
        for (k, v) in settings {
            if k.starts_with("ws_") {
                map.insert(k.clone(), v.clone());
            }
        }
        let mut c = WsConfig {
            map,
            problems: Vec::new(),
        };
        c.refuse_unfit();
        c
    }

    /// worldserver.py `_refuse_unfit` (R276): values that do not fit the client's objects are dropped and named.
    fn refuse_unfit(&mut self) {
        if let Err(e) = settings_seed(self.get("ws_account_settings_seed")) {
            self.problems.push(format!(
                "{e} - the whole ws_account_settings_seed is left out"
            ));
            self.map
                .insert("ws_account_settings_seed".into(), Json::Null);
        }
        for key in FLAG_SETTINGS {
            let Some(given) = self.map.get(key).and_then(Json::as_object).cloned() else {
                continue;
            };
            let limit = if key == "ws_account_unlocks_b" {
                256
            } else {
                1024
            };
            let mut kept = Map::new();
            for (pos, state) in &given {
                let ok = match (parse_int_text(pos), int_of(state)) {
                    (Some(p), Some(v)) => {
                        (0..limit).contains(&p) && (FLAG_STATES.0..=FLAG_STATES.1).contains(&v)
                    }
                    _ => false,
                };
                if ok {
                    kept.insert(pos.clone(), state.clone());
                } else {
                    self.problems.push(format!(
                        "{key}['{pos}'] = {state} left out: positions 0..{}, states -1..2 (a 2-bit flag with bias 1)",
                        limit - 1
                    ));
                }
            }
            if kept.len() != given.len() {
                self.map.insert(key.into(), Json::Object(kept));
            }
        }
    }

    pub fn get(&self, key: &str) -> &Json {
        static NULL: Json = Json::Null;
        self.map.get(key).unwrap_or(&NULL)
    }
    pub fn raw(&self) -> &Map<String, Json> {
        &self.map
    }
    /// Python `cfg.get(key)` truthiness.
    pub fn flag(&self, key: &str) -> bool {
        truthy(self.get(key))
    }
    /// `cfg.get(key, default)` for a key that is always in DEFAULTS but may be set to a falsy / missing value.
    pub fn flag_or(&self, key: &str, default: bool) -> bool {
        match self.map.get(key) {
            None => default,
            Some(v) => truthy(v),
        }
    }
    pub fn int(&self, key: &str, default: i64) -> i64 {
        int_of(self.get(key)).unwrap_or(default)
    }
    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).as_str()
    }
    pub fn is_set(&self, key: &str) -> bool {
        !self.get(key).is_null()
    }
    /// For tests and features: a copy with one key changed.
    pub fn with(&self, key: &str, v: Json) -> WsConfig {
        let mut c = self.clone();
        c.map.insert(key.into(), v);
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_load_and_overlay() {
        assert!(defaults().len() > 100);
        let s = json!({"ws_new_account_done": true, "ah_other": 1})
            .as_object()
            .cloned()
            .unwrap();
        let c = WsConfig::from_settings(&s);
        assert!(c.flag("ws_new_account_done"));
        assert!(c.get("ah_other").is_null());
        assert_eq!(c.str("ws_206_body"), Some("code"));
    }

    #[test]
    fn unfit_flags_are_refused() {
        let s = json!({"ws_account_unlocks_b": {"3": 2, "300": 2, "4": 3}, "ws_account_settings_seed": {"6": 9}})
            .as_object()
            .cloned()
            .unwrap();
        let c = WsConfig::from_settings(&s);
        assert_eq!(c.get("ws_account_unlocks_b"), &json!({"3": 2}));
        assert!(c.get("ws_account_settings_seed").is_null());
        assert_eq!(c.problems.len(), 3);
        assert_eq!(parse_int_text("0x10"), Some(16));
        assert_eq!(parse_int_text("017"), None);
    }
}
