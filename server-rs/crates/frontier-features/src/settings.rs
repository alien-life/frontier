//! The activity host's content settings, typed, with `activityhost.DEFAULTS` (the Python's key names; the composed settings
//! of a world set them).

use frontier_instance::{Millis, ShareScope};
use serde_json::{Map, Value};

use crate::json;

/// SP4 `loot_share_policy`: who else rolls a kill's loot.
#[derive(Clone, Debug, PartialEq)]
pub struct SharePolicy {
    pub kill: ShareScope,
    pub boss: ShareScope,
    pub beat: ShareScope,
    pub kill_xp_all: bool,
}

fn scope(v: Option<&Value>, default: ShareScope) -> ShareScope {
    match v.and_then(Value::as_str) {
        Some("killer") | Some("self") => ShareScope::Killer,
        Some("bubble") => ShareScope::Bubble,
        Some("instance") => ShareScope::Instance,
        _ => default,
    }
}

/// `loot_share_policy(cfg)`: true / "ship" = LOOT_SHARE_SHIP; a dict over it (unless "enabled": false); else off.
pub fn share_policy(v: Option<&Value>) -> Option<SharePolicy> {
    let ship = SharePolicy {
        kill: ShareScope::Bubble,
        boss: ShareScope::Instance,
        beat: ShareScope::Instance,
        kill_xp_all: false,
    };
    match v {
        Some(Value::Bool(true)) => Some(ship),
        Some(Value::String(s)) if s == "ship" => Some(ship),
        Some(Value::Object(o)) if o.get("enabled") != Some(&Value::Bool(false)) => {
            Some(SharePolicy {
                kill: scope(o.get("kill"), ship.kill),
                boss: scope(o.get("boss"), ship.boss),
                beat: scope(o.get("beat"), ship.beat),
                kill_xp_all: o.get("kill_xp").and_then(Value::as_str) == Some("all"),
            })
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub struct ContentSettings {
    /// `ah_beat_delay` (0.5 s): between an event and its beat's rows (a beat's own "delay" wins)
    pub beat_delay_ms: Millis,
    /// `ah_death_window` (1.0 s): a unit-death incident is tied to the squad that loses a unit within this
    pub death_window_ms: Millis,
    /// `ah_late_claim_window` (10 s)
    pub late_claim_window_ms: Millis,
    /// `ah_host_change_window` (10 s)
    pub host_change_window_ms: Millis,
    /// `ah_loot_needs_incident` (true)
    pub loot_needs_incident: bool,
    /// `ah_kill_credit` "killer" (default) or anything else = the sender
    pub kill_credit_killer: bool,
    pub loot_share: Option<SharePolicy>,
    /// `loot.enabled(cfg)`: ws_loot_file or ws_loot_tables
    pub loot_enabled: bool,
    /// B4b: ws_bounties_file set (bounty events published)
    pub bounties: bool,
    /// bounties `kill_detail_mode` (ws_bounty_kill_detail: off | melee | all)
    pub bounty_kill_detail: String,
    /// `ah_on_leave` ("keep")
    pub on_leave: String,
    pub on_leave_held_only: bool,
    pub placement_cap: usize,
    /// BT2-R1 / R2 (on with ah_bubble_protocol "bt2" unless set)
    pub shared_replace: bool,
    pub replace_new_generation: bool,
    pub beat_rows_as_sent: bool,
    pub unit_budget: i64,
    /// `ah_player_sensor` (true): None = off
    pub player_sensor: Option<Value>,
    /// `ah_rows`
    pub rows: Vec<Value>,
    pub rows_file: Option<String>,
    /// `ah_arm_triggers` (false | true | [bubbles] | {"<bubble>": bool, "default": bool})
    pub arm_triggers: Value,
    /// `ah_spire_actor_death` (W8-21)
    pub spire_actor_death: bool,
    /// R191 `ah_lifetime_joinable`
    pub lifetime_flag: i64,
    /// `xdr_m5_marker_sub`
    pub marker_sub: i64,
    pub script_file: Option<String>,
    pub sandbox_file: Option<String>,
    pub incidents_file: Option<String>,
    /// `ah_script`: beats written into the settings themselves
    pub script: Vec<Value>,
}

impl Default for ContentSettings {
    fn default() -> Self {
        ContentSettings::from_map(&Map::new())
    }
}

fn secs(m: &Map<String, Value>, k: &str, default: f64) -> Millis {
    json::ms(m.get(k).and_then(json::float).unwrap_or(default))
}

fn flag(m: &Map<String, Value>, k: &str, default: bool) -> bool {
    match m.get(k) {
        None | Some(Value::Null) => default,
        v => json::truthy(v),
    }
}

impl ContentSettings {
    pub fn from_map(m: &Map<String, Value>) -> ContentSettings {
        let bt2 = m.get("ah_bubble_protocol").and_then(Value::as_str) == Some("bt2");
        let s = |k: &str| m.get(k).and_then(Value::as_str).map(str::to_string);
        ContentSettings {
            beat_delay_ms: secs(m, "ah_beat_delay", 0.5),
            death_window_ms: secs(m, "ah_death_window", 1.0),
            late_claim_window_ms: match m.get("ah_late_claim_window").and_then(json::float) {
                Some(v) if v > 0.0 => json::ms(v),
                _ => 10_000,
            },
            host_change_window_ms: match m.get("ah_host_change_window").and_then(json::float) {
                Some(v) if v > 0.0 => json::ms(v),
                _ => 10_000,
            },
            loot_needs_incident: flag(m, "ah_loot_needs_incident", true),
            kill_credit_killer: m
                .get("ah_kill_credit")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .is_none_or(|v| v == "killer"),
            loot_share: share_policy(m.get("ah_loot_share")),
            loot_enabled: json::truthy(m.get("ws_loot_file"))
                || json::truthy(m.get("ws_loot_tables")),
            bounties: json::truthy(m.get("ws_bounties_file")),
            bounty_kill_detail: crate::bounty_post::kill_detail_mode(m),
            on_leave: s("ah_on_leave")
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "keep".into()),
            on_leave_held_only: flag(m, "ah_on_leave_held_only", false),
            placement_cap: m
                .get("ah_placement_cap")
                .and_then(json::int)
                .unwrap_or(0)
                .max(0) as usize,
            shared_replace: flag(m, "ah_shared_replace", bt2),
            replace_new_generation: flag(m, "ah_replace_new_generation", bt2),
            beat_rows_as_sent: flag(m, "ah_beat_rows_as_sent", false),
            unit_budget: m
                .get("ah_unit_budget")
                .and_then(json::int)
                .unwrap_or(0)
                .max(0),
            player_sensor: match m.get("ah_player_sensor") {
                None => Some(Value::Bool(true)),
                Some(v) if json::truthy(Some(v)) => Some(v.clone()),
                Some(_) => None,
            },
            rows: json::one_or_many(m.get("ah_rows"))
                .into_iter()
                .cloned()
                .collect(),
            rows_file: s("ah_rows_file"),
            arm_triggers: m
                .get("ah_arm_triggers")
                .cloned()
                .unwrap_or(Value::Bool(false)),
            spire_actor_death: flag(m, "ah_spire_actor_death", false),
            lifetime_flag: flag(m, "ah_lifetime_joinable", false) as i64,
            marker_sub: m.get("xdr_m5_marker_sub").and_then(json::int).unwrap_or(0),
            script_file: s("ah_script_file"),
            sandbox_file: crate::content::sandbox_key(m),
            incidents_file: s("ah_incidents_file"),
            script: m
                .get("ah_script")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter(|b| b.is_object()).cloned().collect())
                .unwrap_or_default(),
        }
    }

    /// `ah_arm_triggers` for one bubble (`_snapshot`).
    pub fn arm_triggers_for(&self, bubble: Option<u8>) -> bool {
        match &self.arm_triggers {
            Value::Object(o) => {
                let v = bubble
                    .and_then(|b| o.get(&b.to_string()))
                    .or_else(|| o.get("default"));
                json::truthy(v)
            }
            Value::Array(a) => {
                bubble.is_some_and(|b| a.iter().any(|x| json::int(x) == Some(b as i64)))
            }
            v => json::truthy(Some(v)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn defaults_and_bt2() {
        let d = ContentSettings::default();
        assert_eq!(d.beat_delay_ms, 500);
        assert_eq!(d.death_window_ms, 1000);
        assert!(d.kill_credit_killer && d.loot_needs_incident && d.player_sensor.is_some());
        assert!(!d.shared_replace);
        let m = json!({"ah_bubble_protocol": "bt2", "ah_kill_credit": "sender", "ah_loot_share": true,
                       "ah_arm_triggers": {"7": true, "default": false}});
        let s = ContentSettings::from_map(m.as_object().unwrap());
        assert!(s.shared_replace && s.replace_new_generation && !s.kill_credit_killer);
        assert_eq!(s.loot_share.as_ref().unwrap().kill, ShareScope::Bubble);
        assert!(s.arm_triggers_for(Some(7)) && !s.arm_triggers_for(Some(8)));
    }
}
