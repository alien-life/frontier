//! PT5-B2 the Ghost flashlight's boxes (XeniaDestiny/server/handlers/ghost_light_x360.py, setting `xdr_ghost_light`): which set a
//! member's console gets - the activity (the section, else its scenario's base name) and day / night by the time of day of the
//! member's last Lifetime row (`wanted`, `in_night`). Ported here: the decision, made once per `throttle_s` per member and sent
//! when the key or the boxes change, as the world event "ghost_light" {account_id, key: [activity, period], boxes, names}.
//! The push itself (the hub request with the console's `ghost_light` cap, the ack / retries / heartbeat, one owning link per
//! player) is the notice hub's (X1).

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_instance::{Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Millis};
use serde_json::{json, Map, Value};

use crate::cosmo::custom_event;
use crate::json as js;

const TICK: u64 = 1;
const DEFAULT_DATA: &str = "../XeniaDestiny/server/ghost_light_sets.json";
const DEFAULT_WINDOW: [f64; 2] = [0.88, 0.08];

/// The sets file the settings name (None when the feature is off).
pub fn data_path(settings: &Map<String, Value>) -> Option<String> {
    let c = settings.get("xdr_ghost_light")?.as_object()?;
    if c.get("on") == Some(&Value::Bool(false)) {
        return None;
    }
    Some(
        c.get("data")
            .and_then(Value::as_str)
            .unwrap_or(DEFAULT_DATA)
            .to_string(),
    )
}

/// `in_night`: the time of day inside the night window [from, to) that wraps midnight; none = day.
pub fn in_night(tod: Option<f64>, window: [f64; 2]) -> bool {
    let Some(t) = tod else { return false };
    let t = t.rem_euclid(1.0);
    let (lo, hi) = (window[0], window[1]);
    if lo > hi {
        t >= lo || t < hi
    } else {
        lo <= t && t < hi
    }
}

/// `wanted` -> ((activity, period), boxes, names)
pub fn wanted(
    doc: &Value,
    section: &str,
    tod: Option<f64>,
) -> ((String, &'static str), Vec<Value>, Vec<Value>) {
    let window = doc
        .get("night_window")
        .and_then(Value::as_array)
        .filter(|w| w.len() == 2)
        .and_then(|w| Some([js::float(&w[0])?, js::float(&w[1])?]))
        .unwrap_or(DEFAULT_WINDOW);
    let period = if in_night(tod, window) {
        "night"
    } else {
        "day"
    };
    let sets = doc.get("sets").and_then(Value::as_object);
    let mut base = section.split('@').next().unwrap_or(section).to_string();
    if !section.is_empty() && sets.is_some_and(|s| s.contains_key(section)) {
        base = section.to_string();
    }
    let Some(s) = sets.and_then(|s| s.get(&base)).and_then(Value::as_object) else {
        return ((base, period), Vec::new(), Vec::new());
    };
    let boxes: Vec<Value> = s
        .get(period)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|b| {
            json!(b
                .as_array()
                .into_iter()
                .flatten()
                .map(|x| (js::float(x).unwrap_or(0.0) * 1000.0).round() / 1000.0)
                .collect::<Vec<_>>())
        })
        .collect();
    let names = s
        .get("names")
        .and_then(|n| n.get(period))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    ((base, period), boxes, names)
}

pub struct GhostLight {
    doc: Arc<Value>,
    section: String,
    throttle_ms: Millis,
    sent: BTreeMap<LinkId, (String, &'static str, usize)>,
}

impl GhostLight {
    pub fn new(doc: Arc<Value>, section: String, settings: &Map<String, Value>) -> GhostLight {
        let throttle = settings
            .get("xdr_ghost_light")
            .and_then(|c| c.get("throttle_s"))
            .and_then(js::float)
            .unwrap_or(1.0);
        GhostLight {
            doc,
            section,
            throttle_ms: js::ms(throttle).max(100),
            sent: BTreeMap::new(),
        }
    }

    fn tick(&mut self, api: &mut InstanceApi<'_>) {
        for m in api.view().members() {
            let ((key, period), boxes, names) =
                wanted(&self.doc, &self.section, m.tod_sent.map(f64::from));
            let sig = boxes.len() * 1_000_003 + names.len();
            if self.sent.get(&m.link) == Some(&(key.clone(), period, sig)) {
                continue;
            }
            self.sent.insert(m.link, (key.clone(), period, sig));
            api.log(
                LogNote::new("ghost_light")
                    .at(m.link)
                    .s("what", "activity")
                    .s("key", format!("{key}/{period}"))
                    .i("boxes", boxes.len() as i64),
            );
            api.publish(custom_event(
                "ghost_light",
                json!({"account_id": m.identity.account_id, "key": [key, period], "boxes": boxes, "names": names}),
            ));
        }
    }
}

impl Feature for GhostLight {
    fn name(&self) -> &'static str {
        "ghost_light"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { .. } => {
                self.tick(api);
                if !api.is_scheduled(TICK) {
                    api.schedule_in(TICK, self.throttle_ms);
                }
            }
            InstanceEvent::MemberLeft { link, .. } => {
                self.sent.remove(link);
            }
            InstanceEvent::Timer { key } if *key == TICK => {
                self.tick(api);
                if !api.view().members().is_empty() {
                    api.schedule_in(TICK, self.throttle_ms);
                }
            }
            _ => {}
        }
    }
}
