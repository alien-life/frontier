//! B4b / PF7 the activity host's bounty events (destiny_re activityhost `_bounty_pve_kill`, `_bounty_incident`, `_bounty_beat`, which
//! called bounties.post(owner, event)): published as the world event "bounty_post" {character_id, event: {kind, ...the Python's fields},
//! scenario} (X2's request; frontier-world's crate::bounties::post consumes it), next to the typed ContentEvents V5 already publishes.
//! Only with `ws_bounties_file` (the Python's `_bounty_on`).

use frontier_instance::WorldEvent;
use serde_json::{json, Map, Value};

use crate::cosmo::custom_event;

pub const INCIDENT_PLAYER_KILL: i64 = 855;
pub const INCIDENT_MELEE: i64 = 470;
pub const INCIDENT_GRENADE: i64 = 1260;
pub const INCIDENT_SUPER: i64 = 360;
pub const INCIDENT_PRECISION: i64 = 1126;
pub const INCIDENT_SLOTS: [(i64, &str); 3] = [(899, "primary"), (251, "special"), (1070, "heavy")];
pub const INCIDENT_WEAPON_TYPES: [(i64, &str); 1] = [(753, "shotgun")];
pub const INCIDENT_SUPER_MULTIKILL: i64 = 1091;
pub const INCIDENT_PVP_KILL: i64 = 1087;

/// bounties `kill_detail_mode(cfg)`: ws_bounty_kill_detail -> off | melee (default; unknown = melee) | all
pub fn kill_detail_mode(settings: &Map<String, Value>) -> String {
    let m = settings
        .get("ws_bounty_kill_detail")
        .filter(|v| crate::json::truthy(Some(v)))
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| v.to_string())
        })
        .unwrap_or_else(|| "melee".into())
        .to_lowercase();
    if ["off", "melee", "all"].contains(&m.as_str()) {
        m
    } else {
        "melee".into()
    }
}

/// bounties `kill_detail(ints, mode)`
pub fn kill_detail(ints: &[i64], mode: &str) -> Map<String, Value> {
    let mut out = Map::new();
    if mode == "off" || !ints.contains(&INCIDENT_PLAYER_KILL) {
        return out;
    }
    if ints.contains(&INCIDENT_MELEE) {
        out.insert("ability".into(), json!("melee"));
    }
    if mode != "all" {
        return out;
    }
    if !out.contains_key("ability") {
        if ints.contains(&INCIDENT_SUPER) {
            out.insert("ability".into(), json!("super"));
        } else if ints.contains(&INCIDENT_GRENADE) {
            out.insert("ability".into(), json!("grenade"));
        }
    }
    out.insert(
        "precision".into(),
        json!(ints.contains(&INCIDENT_PRECISION)),
    );
    if let Some((_, s)) = INCIDENT_SLOTS.iter().find(|(k, _)| ints.contains(k)) {
        out.insert("weapon_slot".into(), json!(s));
    }
    for (k, w) in INCIDENT_WEAPON_TYPES {
        if ints.contains(&k) {
            out.insert("weapon_type".into(), json!(w));
        }
    }
    out
}

/// activityhost `scenario_activity_kind(name)`
pub fn scenario_activity_kind(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        None
    } else if name.contains("_patrols_") {
        Some("patrol")
    } else if name.starts_with("act_") {
        Some("story")
    } else if name.contains("_portal_") {
        Some("strike")
    } else {
        None
    }
}

/// `_bounty_pve_kill`'s event
pub fn pve_kill(
    victim: Option<u32>,
    ints: &[i64],
    activity: Option<i64>,
    scenario: &str,
    mode: &str,
) -> Value {
    let (label, race, major) = victim
        .and_then(crate::combat::unit_label)
        .map_or((None, None, None), |(l, r, m)| (Some(l), r, m));
    let mut ev = json!({"kind": "pve_kill", "race": race, "unit": label, "major": major, "precision": null,
                        "weapon_type": null, "ability": null, "activity": activity,
                        "activity_type": scenario_activity_kind(scenario)});
    if let Some(o) = ev.as_object_mut() {
        o.extend(kill_detail(ints, mode));
    }
    ev
}

pub fn player_death(pvp: bool, killer_ai: bool, scenario: &str) -> Value {
    json!({"kind": "player_death", "pvp": pvp, "killer_ai": killer_ai, "activity_type": scenario_activity_kind(scenario)})
}

pub fn pve_multikill() -> Value {
    json!({"kind": "pve_multikill", "ability": "super", "kills": 3})
}

pub fn activity_complete(kind: &str, activity: Option<i64>) -> Value {
    json!({"kind": "activity_complete", "activity_type": kind, "activity": activity})
}

/// the world event
pub fn post(character_id: i64, event: Value, scenario: &str) -> WorldEvent {
    custom_event(
        "bounty_post",
        json!({"character_id": character_id, "event": event, "scenario": scenario}),
    )
}
