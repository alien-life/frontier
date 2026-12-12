//! V5's content features (frontier-features: scripts / beats, sandbox, encounters, monitors, combat) on every instance:
//! `frontier_features::for_instance(&FeatureCtx)` with the scenario's slots (all of its dumps, in dump order) and the content
//! files its settings name (script, sandbox + content_file, rows file, incidents), read once per path into one shared
//! [`ContentStore`] (a later launch naming the same file reuses it). Runs in the InstanceActor's `started`, off the I/O runtime.
//! With them goes what the sandbox document sets for the launch's section (`frontier_features::sandbox_overrides`, LAIR-4).

use std::sync::{Arc, Mutex};

use frontier_features::{ContentStore, FeatureCtx, SlotInfo, SlotList};
use frontier_instance::SlotKey;

use crate::service::{FeatureFactory, InstanceFeatures};

pub fn content_features() -> FeatureFactory {
    let store: Arc<Mutex<ContentStore>> = Arc::new(Mutex::new(ContentStore::new()));
    Arc::new(move |launch, content, dumps| {
        let snapshot = {
            let mut g = match store.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            g.load_settings(&launch.settings, &|p: &str| content.resolve(p));
            // fr5_crucible (X6-4): the newest ratings of the process, not the file as it stood at the first read
            if let Some(book) = content.ratings() {
                for (key, doc) in book.all() {
                    g.set_json(&key, doc);
                }
            }
            Arc::new(g.clone())
        };
        let mut slots = SlotList::default();
        for d in dumps.single.iter().chain(dumps.by_bubble.values()) {
            for s in &d.slots {
                slots.push(SlotInfo {
                    key: SlotKey {
                        bundle: s.slot.bundle,
                        kind: s.slot.slot_type as u8 as u16,
                        index: s.slot.index as u16,
                    },
                    slot: None,
                    bubble: s.bubble.unwrap_or(-1),
                    auth: s.auth.map(|h| h.0),
                    sense: s.sense.map(|h| h.0),
                    record: s.record,
                });
            }
        }
        let ctx = FeatureCtx {
            scenario: launch.scenario.clone(),
            activity_index: launch.activity_index,
            host_id: launch.host_id,
            seed: launch.seed,
            settings: launch.settings.clone(),
            slots: Arc::new(slots),
            content: snapshot,
        };
        let (time_of_day, arm_triggers) = frontier_features::sandbox_overrides(&ctx);
        InstanceFeatures {
            features: frontier_features::for_instance(&ctx),
            time_of_day,
            arm_triggers,
        }
    })
}
