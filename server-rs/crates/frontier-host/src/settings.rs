//! The `bap-gateway` rule settings -> one launch's composed settings (activityhost.Engine._cfg: the rule's keys, the "bt2" bubble
//! protocol where the rule left a key at its default, then the scenario choice's overlay) -> frontier-instance's typed
//! [`InstanceConfig`]. Key names and defaults are activityhost.DEFAULTS'.

use frontier_instance::{
    IndexScheme, InstanceConfig, LeaverPurgeMode, LevelKind, MemberIndexReuse, Mode,
    ReservationMasks, ScenarioScoped, SharedClaims, SharedPromote, TimeOfDay, TransferScope,
};
use serde_json::{Map, Value as J};

use crate::content::{int_of, Choice};

/// activityhost.BUBBLE_PROTOCOL_BT2 with the DEFAULTS each key has (a rule value equal to the default counts as "not set").
type Preset = (&'static str, fn() -> J, fn() -> J);
const BT2: [Preset; 10] = [
    (
        "ah_shared_claims",
        || J::from("handoff"),
        || J::from("solo_bubble"),
    ),
    ("ah_heir_guard", || J::Bool(true), || J::Bool(false)),
    ("ah_epoch_lockstep", || J::Bool(true), || J::Bool(false)),
    ("ah_abdicate_unpromote", || J::Bool(true), || J::Bool(false)),
    (
        "ah_transfer_per_member",
        || J::Bool(true),
        || J::Bool(false),
    ),
    ("ah_leaver_purge", || J::Bool(true), || J::Bool(false)),
    ("ah_abandon_purge_all", || J::Bool(true), || J::Bool(false)),
    ("ah_shared_replace", || J::Bool(true), || J::Bool(false)),
    (
        "ah_replace_new_generation",
        || J::Bool(true),
        || J::Bool(false),
    ),
    (
        "ah_regrant_after_entry",
        || J::Bool(true),
        || J::Bool(false),
    ),
];

/// Python truthiness of a setting.
pub fn truthy(v: Option<&J>) -> bool {
    match v {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(J::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(J::String(s)) => !s.is_empty(),
        Some(J::Array(a)) => !a.is_empty(),
        Some(J::Object(o)) => !o.is_empty(),
    }
}

fn f64_of(v: Option<&J>) -> Option<f64> {
    match v? {
        J::Number(n) => n.as_f64(),
        J::String(s) => s.trim().parse().ok(),
        J::Bool(b) => Some(*b as u8 as f64),
        _ => None,
    }
}

fn secs_ms(v: Option<&J>, default_s: f64) -> u64 {
    (f64_of(v).unwrap_or(default_s).max(0.0) * 1000.0).round() as u64
}

/// Engine._cfg's composition for one launch: rule settings + bt2 + the scenario overlay.
pub fn compose(rule: &Map<String, J>, choice: Option<&Choice>) -> Map<String, J> {
    let mut out = rule.clone();
    if rule.get("ah_bubble_protocol").and_then(J::as_str) == Some("bt2") {
        let keep: Vec<String> = rule
            .get("ah_bubble_protocol_keep")
            .and_then(J::as_array)
            .map(|a| a.iter().filter_map(J::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        for (k, v, d) in BT2 {
            if keep.iter().any(|x| x == k) {
                continue;
            }
            if rule.get(k).is_none_or(|x| *x == d()) {
                out.insert(k.into(), v());
            }
        }
    }
    if let Some(c) = choice {
        for (k, v) in &c.settings {
            if k == "ah_script_file" && v.is_null() && c.how == crate::content::How::Directory {
                continue;
            }
            out.insert(k.clone(), v.clone());
        }
        if c.how == crate::content::How::Directory && !c.settings.contains_key("ah_script_file") {
            out.insert("ah_script_file".into(), J::Null);
        }
    }
    if let Some(z) = tower_start_zone(&out) {
        out.insert("ah_start_zone".into(), J::from(z));
    }
    out
}

/// XeniaDestiny handlers/tower_x360.py `tower_start_zone` / `_install_start_zone` (TS): the Tower's start bubble names the courtyard
/// spawn zone in its Lifetime rows. `xdr_tower_start_zone` = "<8 hex>" (for city_tower_default1) or {"<scenario>": "<hex>"}; only
/// with tower_x360 composed and only when the scenario names no ah_start_zone itself. The Python wrapped Engine._start_zone; the
/// same rows follow from setting ah_start_zone (the core's R231 path).
pub fn tower_start_zone(cfg: &Map<String, J>) -> Option<u32> {
    if !crate::share::handler_listed(cfg, "tower_x360.py") {
        return None;
    }
    if cfg.get("ah_start_zone").is_some_and(|v| !v.is_null()) {
        return None;
    }
    let scenario = cfg.get("ah_scenario").and_then(J::as_str)?;
    let zone = match cfg.get("xdr_tower_start_zone")? {
        J::Object(t) => t.get(scenario)?.clone(),
        v if scenario == "city_tower_default1" => v.clone(),
        _ => return None,
    };
    match zone {
        J::String(h) if !h.is_empty() && h != "off" => u32::from_str_radix(h.trim(), 16).ok(),
        J::Number(n) => n.as_u64().map(|x| (x & 0xFFFF_FFFF) as u32),
        _ => None,
    }
}

/// `ah_shared_instance` (Engine._shared): None = solo (one instance per link), else "activity" / "scenario" / "fireteam".
pub fn shared_mode(cfg: &Map<String, J>) -> Option<&'static str> {
    match cfg.get("ah_shared_instance") {
        None | Some(J::Null) | Some(J::Bool(false)) => None,
        Some(J::String(s)) if s == "off" || s == "solo" => None,
        Some(J::String(s)) if s == "scenario" => Some("scenario"),
        Some(J::String(s)) if s == "fireteam" => Some("fireteam"),
        _ => Some("activity"),
    }
}

fn scoped(v: Option<&J>) -> ScenarioScoped {
    match v {
        Some(J::Object(o)) => {
            let names = |k: &str| -> Option<Vec<String>> {
                o.get(k)?
                    .as_array()
                    .map(|a| a.iter().filter_map(J::as_str).map(str::to_string).collect())
            };
            if let Some(n) = names("only") {
                ScenarioScoped::Only(n)
            } else if let Some(n) = names("except") {
                ScenarioScoped::Except(n)
            } else {
                ScenarioScoped::Off
            }
        }
        other if truthy(other) => ScenarioScoped::On,
        _ => ScenarioScoped::Off,
    }
}

/// `ah_shared_sim_mask`: "all" | "bubble" | {"bubble": [scenario names]} (Engine._sim_mask_mode).
fn sim_mask(v: Option<&J>) -> ScenarioScoped {
    match v {
        Some(J::String(s)) if s == "bubble" => ScenarioScoped::On,
        Some(J::Object(o)) => ScenarioScoped::Only(
            o.get("bubble")
                .and_then(J::as_array)
                .map(|a| a.iter().filter_map(J::as_str).map(str::to_string).collect())
                .unwrap_or_default(),
        ),
        _ => ScenarioScoped::Off,
    }
}

fn time_of_day(v: Option<&J>) -> TimeOfDay {
    match v {
        Some(J::Number(n)) => n
            .as_f64()
            .map_or(TimeOfDay::None, |f| TimeOfDay::All(f as f32)),
        Some(J::Object(o)) => TimeOfDay::PerBubble {
            bubbles: o
                .iter()
                .filter_map(|(k, x)| Some((k.parse::<u8>().ok()?, f64_of(Some(x))? as f32)))
                .collect(),
            default: f64_of(o.get("default")).map(|f| f as f32),
        },
        _ => TimeOfDay::None,
    }
}

/// [`time_of_day`]'s inverse: the `ah_time_of_day` value form (a number, or {"<bubble>": v, "default": v}; None = null).
pub fn time_of_day_json(t: &TimeOfDay) -> J {
    match t {
        TimeOfDay::None => J::Null,
        TimeOfDay::All(v) => J::from(*v as f64),
        TimeOfDay::PerBubble { bubbles, default } => {
            let mut o: Map<String, J> = bubbles
                .iter()
                .map(|(b, v)| (b.to_string(), J::from(*v as f64)))
                .collect();
            if let Some(d) = default {
                o.insert("default".into(), J::from(*d as f64));
            }
            J::Object(o)
        }
    }
}

/// The composed settings -> the instance's config. `snapshots` = the scenario has a sensor dump.
pub fn instance_config(
    cfg: &Map<String, J>,
    snapshots: bool,
    closed_bubbles: Vec<u8>,
) -> InstanceConfig {
    let d = InstanceConfig::default();
    let b = |k: &str, def: bool| cfg.get(k).map_or(def, |v| truthy(Some(v)));
    let i = |k: &str, def: i64| cfg.get(k).and_then(int_of).unwrap_or(def);
    let s = |k: &str| cfg.get(k).and_then(J::as_str);
    let opt_ms = |k: &str, def: Option<f64>| -> Option<u64> {
        match cfg.get(k) {
            None => def.map(|x| (x * 1000.0) as u64),
            Some(J::Null) => None,
            v => f64_of(v).map(|x| (x.max(0.0) * 1000.0).round() as u64),
        }
    };
    InstanceConfig {
        mode: if shared_mode(cfg).is_some() {
            Mode::Shared
        } else {
            Mode::Solo
        },
        epoch: (i("ah_epoch", 1) & 0xFF) as u8,
        authority_sequence: i("ah_authority_sequence", 1) as u16,
        keepalive_ms: i("ah_keepalive_ms", 2000) as u32,
        world_tick_ms: f64_of(cfg.get("ah_world_tick_ms")).unwrap_or(100.0) as f32,
        join_result: i("ah_join_result", 0) as u32,
        time_per_second: i("ah_time_per_second", 10) as u32,
        idle_interval_ms: secs_ms(cfg.get("ah_tick_interval"), 3.0),
        bubble_ack: b("ah_bubble_ack", true),
        relay_always: s("ah_relay_client_data") == Some("always"),
        snapshots: snapshots && s("ah_authority").unwrap_or("auto") == "auto",
        snapshot_without_bubble: b("ah_snapshot_without_bubble", false),
        snapshot_wait_ms: opt_ms("ah_snapshot_wait", Some(3.0)).unwrap_or(0),
        spawn_delay_ms: opt_ms("ah_spawn_delay", None),
        lifetime_state: i("ah_lifetime_state", 4) as u8,
        spawn_state: i("ah_spawn_state", 3) as u8,
        lifetime_joinable: b("ah_lifetime_joinable", false),
        time_of_day: time_of_day(cfg.get("ah_time_of_day")),
        abdicate_regrant: b("ah_abdicate_regrant", true),
        shared_promote: if s("ah_shared_promote") == Some("all") {
            SharedPromote::All
        } else {
            SharedPromote::Holder
        },
        shared_claims: match s("ah_shared_claims") {
            Some("always") => SharedClaims::Always,
            Some("handoff") => SharedClaims::Handoff,
            _ => SharedClaims::SoloBubble,
        },
        claim_abandoned: b("ah_claim_abandoned", false),
        claim_abdicated: b("ah_claim_abdicated", false),
        heir_guard: b("ah_heir_guard", false),
        epoch_lockstep: scoped(cfg.get("ah_epoch_lockstep")),
        epoch_level_kind: if s("ah_epoch_level_kind") == Some("advance") {
            LevelKind::Advance
        } else {
            LevelKind::Purge
        },
        abdicate_unpromote: b("ah_abdicate_unpromote", false),
        transfer_per_member: b("ah_transfer_per_member", false),
        transfer_scope: if s("ah_transfer_scope") == Some("member") {
            TransferScope::Member
        } else {
            TransferScope::Instance
        },
        transfer_arrival_limit_ms: opt_ms("ah_transfer_arrival_limit", Some(100.0)),
        leaver_purge: b("ah_leaver_purge", false),
        leaver_purge_mode: if s("ah_leaver_purge_mode") == Some("direct") {
            LeaverPurgeMode::Direct
        } else {
            LeaverPurgeMode::Handshake
        },
        leaver_claim_delay_ms: secs_ms(cfg.get("ah_leaver_claim_delay"), 1.0),
        leaver_claim_timeout_ms: secs_ms(cfg.get("ah_leaver_claim_timeout"), 5.0),
        leaver_purge_hold: b("ah_leaver_purge_hold", true),
        leaver_claim_give_up_ms: secs_ms(cfg.get("ah_leaver_claim_give_up"), 120.0),
        abandon_purge_all: b("ah_abandon_purge_all", false),
        gone_owner: b("ah_gone_owner", false),
        regrant_after_entry: b("ah_regrant_after_entry", false),
        sim_mask: sim_mask(cfg.get("ah_shared_sim_mask")),
        index_scheme: if s("ah_entity_index_scheme") == Some("pool") {
            IndexScheme::Pool {
                join_grant: i("ah_entity_join_grant", 500).max(0) as u32,
                quarantine_ms: secs_ms(cfg.get("ah_entity_index_quarantine"), 300.0),
            }
        } else {
            IndexScheme::Slices {
                per_member: i("ah_entity_slots_per_member", 4096).clamp(1, 12288) as u16,
            }
        },
        index_grants: b("ah_entity_index_grants", true),
        index_reuse_delay_ms: opt_ms("ah_index_reuse_delay", Some(60.0)),
        member_index_reuse: match cfg.get("ah_member_index_reuse") {
            Some(J::String(x)) if x == "lowest" => MemberIndexReuse::Lowest,
            Some(J::String(x)) if x == "above" => MemberIndexReuse::Above,
            Some(J::Bool(true)) => MemberIndexReuse::Above,
            _ => MemberIndexReuse::Never,
        },
        member_timeout_ms: secs_ms(
            cfg.get("ah_member_timeout").filter(|v| truthy(Some(v))),
            75.0,
        ),
        member_timeout_self: b("ah_member_timeout_self", false),
        supersede_rejoin: b("ah_supersede_rejoin", false),
        reservations: b("ah_reservations", false),
        reservation_ttl_ms: secs_ms(
            cfg.get("ah_reservation_ttl").filter(|v| truthy(Some(v))),
            90.0,
        ),
        release_requester_only: b("ah_release_requester_only", false),
        reservation_masks: if s("ah_reservation_masks") == Some("all") {
            ReservationMasks::All
        } else {
            ReservationMasks::Present
        },
        mm_host: b("ah_mm_host", false),
        claim_batch_ms: d.claim_batch_ms,
        transfer_settle_ms: d.transfer_settle_ms,
        closed_bubbles,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_towers_start_zone() {
        let m = |v: J| v.as_object().unwrap().clone();
        let on = m(
            serde_json::json!({"xdr_handlers": ["tower_x360.py"], "xdr_tower_start_zone": "2EA8FB98",
                                      "ah_scenario": "city_tower_default1"}),
        );
        assert_eq!(tower_start_zone(&on), Some(0x2EA8_FB98));
        assert_eq!(
            compose(&on, None).get("ah_start_zone"),
            Some(&J::from(0x2EA8_FB98u32))
        );
        let mut other = on.clone();
        other.insert("ah_scenario".into(), J::from("cosmo_patrols_1"));
        assert_eq!(tower_start_zone(&other), None);
        let mut own = on.clone();
        own.insert("ah_start_zone".into(), J::from(5));
        assert_eq!(tower_start_zone(&own), None);
        let mut off = on.clone();
        off.insert("xdr_handlers".into(), serde_json::json!([]));
        assert_eq!(tower_start_zone(&off), None);
    }
    use serde_json::json;

    #[test]
    fn bt2_fills_only_unset_keys() {
        let rule = json!({"ah_bubble_protocol": "bt2", "ah_heir_guard": false, "ah_leaver_purge": "x", "ah_shared_instance": "fireteam"});
        let c = compose(rule.as_object().unwrap(), None);
        assert_eq!(
            c["ah_heir_guard"],
            json!(true),
            "a default value counts as not set"
        );
        assert_eq!(c["ah_leaver_purge"], json!("x"), "a rule value wins");
        let ic = instance_config(&c, true, vec![]);
        assert!(ic.heir_guard && ic.transfer_per_member && ic.regrant_after_entry);
        assert_eq!(ic.mode, Mode::Shared);
        assert_eq!(ic.shared_claims, SharedClaims::Handoff);
    }

    #[test]
    fn defaults_are_the_instance_defaults() {
        let ic = instance_config(&Map::new(), true, vec![]);
        let d = InstanceConfig::default();
        assert_eq!(ic.mode, Mode::Solo);
        assert_eq!(ic.member_timeout_ms, d.member_timeout_ms);
        assert_eq!(ic.snapshot_wait_ms, d.snapshot_wait_ms);
        assert_eq!(ic.index_scheme, d.index_scheme);
        assert_eq!(ic.transfer_arrival_limit_ms, d.transfer_arrival_limit_ms);
        assert_eq!(ic.idle_interval_ms, d.idle_interval_ms);
    }
}
