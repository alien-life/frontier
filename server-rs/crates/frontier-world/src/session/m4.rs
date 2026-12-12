//! X8 (C-X6b-1): m4_earth_x360's mission completion, the WorldServer half (XeniaDestiny/server/handlers/m4_earth_x360.py
//! `record_members` / `record_completion` / `completion_event`, EC9).
//!
//! The instance (frontier-features script.rs `m4_complete_events`) publishes "m4_complete" {character_id, row, activity, mission, beat,
//! scenario} per live member when a beat marked `m4_complete` fires. Here, on the member's own player (the Python wrote the account
//! store directly): the completion is appended to character["completed"] once per row ({index, t, trigger "beat <name>", m4: true,
//! name}), the account saved, the story flags marked for the next push (the Python's STATE["pending"] -> conn.flags_dirty), the
//! `m4_complete` line written, and the FIRST time the event "activity_complete" {character_id, activity: strike | story | other,
//! scenario (base), row, mission} goes on the bus (tower_x360's bounty bridge, econ_income's rows). Only with `xdr_earth_overlay`
//! "progress" (the Python installed its `_beat_tick` wrapper only then).

use serde_json::{json, Map, Value as Json};

use super::*;

pub const M4_COMPLETE: &str = "m4_complete";

/// activityhost `scenario_activity_kind` on the base name (m4_earth `completion_event`'s classifier, "other" when none).
pub fn activity_kind(base: &str) -> &'static str {
    if base.is_empty() {
        "other"
    } else if base.contains("_patrols_") {
        "patrol"
    } else if base.starts_with("act_") {
        "story"
    } else if base.contains("_portal_") {
        "strike"
    } else {
        "other"
    }
}

/// `str(scenario).partition("@")[0].partition("#")[0]`
pub fn base_name(scenario: &str) -> &str {
    let s = scenario.split('@').next().unwrap_or("");
    s.split('#').next().unwrap_or("")
}

fn completed_indexes(c: &Map<String, Json>, mode: Option<&Json>) -> Vec<i64> {
    let mut done: std::collections::BTreeSet<i64> = c
        .get("completed")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    e.get("index")
                        .filter(|i| i.is_i64() || i.is_u64())?
                        .as_i64()
                })
                .collect()
        })
        .unwrap_or_default();
    if let Some(a) = mode.and_then(Json::as_array) {
        done.extend(a.iter().filter_map(crate::config::int_of));
    }
    done.into_iter().collect()
}

impl Session {
    /// m4_earth `record_completion` + `completion_event` for this session's character. -> true when the completion was new
    /// (activity_complete queued on `self.publish`).
    pub fn m4_record(&mut self, cx: &mut Cx, f: &Json) -> bool {
        let Some(mode) = cx.rules.opts.econ.earth_progress.clone() else {
            return false;
        };
        let (Some(cid), Some(row)) = (
            f.get("character_id").and_then(Json::as_u64),
            f.get("row").and_then(Json::as_i64),
        ) else {
            return false;
        };
        let mission = f.get("mission").cloned().unwrap_or(Json::Null);
        let beat = f.get("beat").and_then(Json::as_str).unwrap_or("");
        let now = cx.now;
        let Some(c) = cx.account.as_mut().and_then(|a| a.character_mut(cid)) else {
            cx.log(
                "m4_complete",
                json!({"character_id": cid, "activity_index": row, "mission": mission, "saved": false,
                       "error": format!("no character {cid} in the account store of this process")}),
            );
            return false;
        };
        let done = c.entry("completed").or_insert_with(|| json!([]));
        if !done.is_array() {
            *done = json!([]);
        }
        let Some(list) = done.as_array_mut() else {
            return false;
        };
        if list.iter().any(|e| {
            e.get("index").and_then(Json::as_i64) == Some(row)
                && e.get("m4").is_some_and(crate::config::truthy)
        }) {
            // (a replay: the flags are pushed again, harmlessly)
            self.flags_dirty = true;
            return false;
        }
        list.push(json!({"index": row, "t": now, "trigger": format!("beat {beat}"), "m4": true, "name": mission}));
        let completed = completed_indexes(c, Some(&mode));
        let flags: Map<String, Json> = cx
            .rules
            .opts
            .econ
            .earth_flags(c)
            .into_iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        cx.dirty = true;
        self.flags_dirty = true;
        cx.log(
            "m4_complete",
            json!({"character_id": cid, "activity_index": row, "mission": mission, "saved": true, "completed": completed,
                   "flags": flags,
                   "hint": "XeniaDestiny M4: the mission is recorded; the unlock flags follow with the next 505 (return to orbit)"}),
        );
        let base = base_name(f.get("scenario").and_then(Json::as_str).unwrap_or(""));
        self.publish.push((
            "activity_complete".into(),
            json!({"character_id": cid, "activity": activity_kind(base), "scenario": base, "row": row, "mission": mission}),
        ));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_base() {
        assert_eq!(activity_kind(base_name("cosmo_portal_1@x#2")), "strike");
        assert_eq!(activity_kind("act_cosmo_m2_dome_c"), "story");
        assert_eq!(activity_kind("cosmo_patrols_1"), "patrol");
        assert_eq!(activity_kind("moon_raid"), "other");
        assert_eq!(activity_kind(""), "other");
    }
}
