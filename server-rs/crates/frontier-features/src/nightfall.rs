//! NF-LOOT the Nightfall's completion (XeniaDestiny/server/handlers/nightfall_loot_x360.py, setting `xdr_nightfall_loot`), the instance's
//! half: a FRESH firing of one of `beats` (lr_end_post: Lifetime 7, the post-game screen of THE DEVILS' LAIR's script) in an instance
//! launched for one of `rows` (the Nightfall rows) -> once: world event "nightfall_complete" {character_ids (every live member), row,
//! scenario, beat, host_id} + log `nightfall_loot` complete. The rolls, the weekly record and the delivery are the WorldServer's (X6).
//! A beat that fires again (a repeat) is not fresh (the Python compared beats_fired before / after the tick).

use std::collections::BTreeSet;

use frontier_instance::{Feature, InstanceApi, InstanceEvent, LogNote};
use serde_json::{json, Map, Value};

use crate::bus::{BeatFired, BEAT};
use crate::cosmo::custom_event;
use crate::json as js;

pub const NIGHTFALL_ROWS: [i64; 13] =
    [10, 11, 12, 356, 359, 362, 365, 368, 371, 374, 377, 380, 383];

/// `config(raw)`: (rows, beats) while `enabled`, else None.
pub fn config(settings: &Map<String, Value>) -> Option<(Vec<i64>, Vec<String>)> {
    let raw = settings.get("xdr_nightfall_loot")?.as_object()?;
    if !js::truthy(raw.get("enabled")) {
        return None;
    }
    let rows = match raw.get("rows").filter(|v| !v.is_null()) {
        Some(v) => v
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(js::int)
            .collect(),
        None => NIGHTFALL_ROWS.to_vec(),
    };
    let beats = match raw.get("beats").filter(|v| !v.is_null()) {
        Some(v) => v
            .as_array()
            .into_iter()
            .flatten()
            .map(|b| {
                b.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| b.to_string())
            })
            .collect(),
        None => vec!["lr_end_post".to_string()],
    };
    Some((rows, beats))
}

pub struct Nightfall {
    beats: Vec<String>,
    row: i64,
    scenario: String,
    fired: BTreeSet<String>,
}

/// The feature when the setting is on and this instance was launched for a Nightfall row.
pub fn feature(
    settings: &Map<String, Value>,
    activity_index: i32,
    scenario: &str,
) -> Option<Nightfall> {
    let (rows, beats) = config(settings)?;
    rows.contains(&(activity_index as i64)).then(|| Nightfall {
        beats,
        row: activity_index as i64,
        scenario: scenario.to_string(),
        fired: BTreeSet::new(),
    })
}

impl Feature for Nightfall {
    fn name(&self) -> &'static str {
        "nightfall_loot"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let Some((BEAT, b)) = ev.payload::<BeatFired>() else {
            return;
        };
        let fresh = self.fired.insert(b.name.clone());
        if !fresh || !self.beats.contains(&b.name) {
            return;
        }
        let ids: Vec<i64> = api
            .view()
            .members()
            .iter()
            .map(|m| m.identity.character_id)
            .collect();
        let host_id = api.view().host_id();
        api.publish(custom_event(
            "nightfall_complete",
            json!({"character_ids": ids, "row": self.row, "scenario": self.scenario, "beat": b.name, "host_id": host_id}),
        ));
        api.log(
            LogNote::new("nightfall_loot")
                .b("complete", true)
                .i("row", self.row)
                .s("beat", b.name.clone())
                .l("character_ids", ids),
        );
    }
}
