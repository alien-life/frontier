//! The loot cave (XeniaDestiny/server/handlers/fr7_cave_x360.py, wired by cosmo_roam_x360's "cave" feature): PF8's CONSTANT STREAM
//! (`xdr_cosmo_cave_stream`, `stream_cfg` / `stream_due` / `_stream_tick` / `place_stream` / `stream_policy`) - while a member
//! stands settled in the cave bubble, each stream squad is placed with its own per-cell counts (and its AI objective and task when
//! it has one) and comes back `respawn.seconds` after each wipe; while THE LOOT CAVE (the cave-mode defend event, defend.rs) is up
//! and `stream_resume_s` after it, the stream holds (no placement, no respawn). The event itself runs in defend_feature.rs.
//! The loot side (the stream table under a per-character cap, then `cold`; the event's kill table) is the WorldServer's: the
//! stream's squads and tables go out once as the world event "squad_table". Not ported: the timed window mode (prod runs the
//! stream), its HUD warning.

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_instance::{InstanceApi, LinkId, LogNote, Millis, SlotKey};
use serde_json::{json, Map, Value};

use crate::bus::{ReleaseSquads, PLACE_SQUADS, RELEASE_SQUADS};
use crate::cosmo::{custom_event, CosmoCfg};
use crate::defend_feature::place_message;
use crate::json as js;
use crate::sandbox::{base_name, OwnRespawn, Respawn};
use crate::slots::{key_text, slot_key};
use crate::Shared;

const SPAWN_SETTLE_MS: Millis = 10_000;
pub const SOURCE: &str = "cave stream";

/// `stream_cfg`: the stream's squads (counts, tasks), respawn, tables, cap.
#[derive(Clone, Debug)]
pub struct Stream {
    pub scenario: String,
    pub bubble: u8,
    pub specs: Vec<Value>,
    pub respawn: Respawn,
    pub settle_ms: Millis,
    pub table: Value,
    pub cold: Value,
    pub cap: i64,
    pub period_s: f64,
    mark: BTreeMap<LinkId, (Option<u8>, Millis)>,
    held: bool,
    announced: bool,
}

impl Stream {
    /// The stream this instance runs (cosmo_roam "cave" with `xdr_cosmo_cave`, `xdr_cosmo_cave_stream` enabled, its scenario).
    pub fn from_settings(settings: &Map<String, Value>, scenario: &str) -> Option<Stream> {
        let cosmo = CosmoCfg::from_settings(settings)?;
        let cfg = settings.get("xdr_cosmo_cave")?.as_object()?;
        if !cosmo.has("cave") {
            return None;
        }
        let st = settings.get("xdr_cosmo_cave_stream")?.as_object()?;
        if !js::truthy(st.get("enabled")) {
            return None;
        }
        let mut specs = Vec::new();
        for (text, spec) in st
            .get("squads")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let Some(key) = slot_key(&json!(text)) else {
                continue;
            };
            let cells = match spec {
                Value::Object(o) => o.get("cells").cloned().unwrap_or(Value::Null),
                other => other.clone(),
            };
            let cells: Vec<i64> = js::one_or_many(Some(&cells))
                .iter()
                .filter_map(|c| js::int(c))
                .map(|c| c.max(0))
                .take(8)
                .collect();
            if !cells.iter().any(|c| *c > 0) {
                continue;
            }
            let mut sp = json!({"squad": key_text(&key), "cells": cells});
            if let Some(o) = spec.as_object() {
                if let (Some(ob), Some(task)) = (
                    o.get("objective").and_then(slot_key),
                    o.get("task").filter(|t| !t.is_null()),
                ) {
                    let n = o.get("n").or(o.get("i54")).and_then(js::int).unwrap_or(1);
                    sp["objective"] = json!(key_text(&ob));
                    sp["task"] = json!(js::int(task).unwrap_or(0));
                    sp["i54"] = json!(o.get("i54").and_then(js::int).unwrap_or(n));
                    sp["n"] = json!(n);
                    sp["tasks"] = o
                        .get("tasks")
                        .filter(|t| t.is_array())
                        .cloned()
                        .unwrap_or(json!([n, n]));
                }
            }
            specs.push(sp);
        }
        specs.sort_by(|a, b| a["squad"].as_str().cmp(&b["squad"].as_str()));
        let sc = st
            .get("scenario")
            .or(cfg.get("scenario"))
            .and_then(Value::as_str)
            .unwrap_or("cosmo_patrols_1")
            .to_string();
        if sc != base_name(scenario) {
            return None;
        }
        let r = st
            .get("respawn")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        Some(Stream {
            scenario: sc,
            bubble: st
                .get("bubble")
                .or(cfg.get("bubble"))
                .and_then(js::int)
                .unwrap_or(0) as u8,
            specs,
            respawn: Respawn {
                after_wipe: r.get("after").and_then(Value::as_str) != Some("kill"),
                seconds: r.get("seconds").and_then(js::float).unwrap_or(5.0),
            },
            settle_ms: js::ms(st.get("settle_s").and_then(js::float).unwrap_or(12.0)),
            table: st
                .get("table")
                .or(cfg.get("table"))
                .cloned()
                .unwrap_or(Value::Null),
            cold: st
                .get("cold")
                .or(cfg.get("cold"))
                .cloned()
                .unwrap_or(Value::Null),
            cap: st
                .get("cap")
                .or(cfg.get("cap"))
                .and_then(js::int)
                .unwrap_or(0),
            period_s: st
                .get("period_s")
                .and_then(js::float)
                .unwrap_or(1800.0)
                .max(60.0),
            mark: BTreeMap::new(),
            held: false,
            announced: false,
        })
    }

    fn keys(&self) -> Vec<SlotKey> {
        self.specs
            .iter()
            .filter_map(|s| s.get("squad").and_then(slot_key))
            .collect()
    }

    /// `_stream_tick` for the instance: settled in the cave bubble -> place the due squads, unless the event holds the stream.
    pub fn tick(
        &mut self,
        held: bool,
        sh: &Shared,
        ordered: &BTreeMap<SlotKey, (Option<i64>, i64, Vec<i64>)>,
        spawned_at: &BTreeMap<LinkId, Millis>,
        api: &mut InstanceApi<'_>,
    ) {
        let now = api.now();
        if !self.announced {
            self.announced = true;
            let squads: Vec<String> = self.keys().iter().map(key_text).collect();
            api.publish(custom_event(
                "squad_table",
                json!({"squads": squads, "table": self.table, "cold": self.cold, "cap": self.cap, "period_s": self.period_s,
                       "ttl_s": null, "source": SOURCE}),
            ));
        }
        let mut settled = false;
        for m in api.view().members() {
            if !m.spawned
                || spawned_at
                    .get(&m.link)
                    .is_none_or(|t| now.saturating_sub(*t) < SPAWN_SETTLE_MS)
            {
                continue;
            }
            let here = m.entered_bubble.or(m.in_bubble);
            let e = self.mark.entry(m.link).or_insert((here, now));
            if e.0 != here {
                *e = (here, now);
            }
            if here == Some(self.bubble)
                && m.order.is_none()
                && now.saturating_sub(e.1) >= self.settle_ms
            {
                settled = true;
            }
        }
        if !settled {
            return;
        }
        if held != self.held {
            self.held = held;
            if held {
                api.raise_any(
                    RELEASE_SQUADS,
                    Arc::new(ReleaseSquads {
                        keys: self.keys(),
                        respawn: Some(OwnRespawn::Never),
                    }),
                );
            }
            api.log(LogNote::new("cosmo_cave").b("stream_held", held));
        }
        if held {
            return;
        }
        let due: Vec<Value> = self
            .specs
            .iter()
            .filter(|s| {
                let Some(k) = s.get("squad").and_then(slot_key) else { return false };
                let cells: Vec<i64> = js::one_or_many(s.get("cells")).iter().filter_map(|x| js::int(x)).collect();
                ordered.get(&k).is_none_or(|o| o.2 != cells)
            })
            .map(|s| {
                let mut s = s.clone();
                s["respawn"] = json!({"after": if self.respawn.after_wipe { "wipe" } else { "kill" }, "seconds": self.respawn.seconds});
                s
            })
            .collect();
        if due.is_empty() {
            return;
        }
        let (msg, out) = place_message(sh, self.bubble, &due, SOURCE.into());
        api.raise_any(PLACE_SQUADS, Arc::new(msg));
        api.log(
            LogNote::new("cosmo_cave")
                .s("stream_placed", Value::Array(out).to_string())
                .i("bubble", self.bubble as i64)
                .s("scenario", self.scenario.clone()),
        );
    }
}
