//! X5-10: nightfall_loot_x360's instance half: a fresh lr_end_post on a Nightfall row's instance publishes nightfall_complete once with
//! every member's character; a repeat firing, another row or the setting off publish nothing. `config` defaults = the Python DEFAULTS
//! (rows NIGHTFALL_ROWS, beats ["lr_end_post"]).

use std::sync::Arc;

use frontier_features::bus::{BeatFired, BEAT};
use frontier_features::nightfall;
use frontier_instance::*;
use serde_json::json;

struct Fire;
impl Feature for Fire {
    fn name(&self) -> &'static str {
        "fire"
    }
    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        if let InstanceEvent::Command { name, args } = ev {
            if name == "fire" {
                api.raise_any(
                    BEAT,
                    Arc::new(BeatFired {
                        name: args[0].clone(),
                        source: None,
                        bubble: None,
                        rows: Arc::new(Vec::new()),
                    }),
                );
            }
        }
    }
}

fn run(settings: serde_json::Value, row: i32, beats: &[&str]) -> Vec<serde_json::Value> {
    let s = settings.as_object().cloned().unwrap();
    let Some(f) = nightfall::feature(&s, row, "cosmo_portal_1") else {
        return Vec::new();
    };
    let mut cfg = InstanceConfig {
        idle_interval_ms: 0,
        snapshot_wait_ms: 0,
        ..InstanceConfig::default()
    };
    cfg.mode = Mode::Shared;
    let info = InstanceInfo {
        host_id: 7,
        scenario: ScenarioInfo::named("cosmo_portal_1", 64, 8),
        wall_offset_ms: 0,
    };
    let mut inst = Instance::new(cfg, info, 1000);
    inst.add_feature(Box::new(Fire));
    inst.add_feature(Box::new(f));
    let mut out = Vec::new();
    let mut now = 1000;
    for n in 1..=2u64 {
        now += 1;
        let id = JoinIdentity::new(
            [1, 0, 0, 0, 0, 0, 0, n as u8],
            20 + n as i64,
            100 + n as i64,
        );
        out.extend(inst.handle(
            now,
            Input::Join(JoinRequest {
                link: LinkId(n),
                identity: id,
                session: 7,
            }),
        ));
    }
    for b in beats {
        now += 1;
        out.extend(inst.handle(
            now,
            Input::Command(Command::Feature {
                name: "fire".into(),
                args: vec![b.to_string()],
            }),
        ));
    }
    out.into_iter()
        .filter_map(|o| match o {
            Output::Event(WorldEvent::Custom { topic, data }) if topic == "nightfall_complete" => {
                frontier_features::cosmo::custom_fields(&data).cloned()
            }
            _ => None,
        })
        .collect()
}

#[test]
fn completion_once_per_fresh_beat() {
    let on = json!({"xdr_nightfall_loot": {"enabled": true}});
    let got = run(on.clone(), 11, &["lr_boss", "lr_end_post", "lr_end_post"]);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["character_ids"], json!([101, 102]));
    assert_eq!(got[0]["row"], json!(11));
    assert_eq!(got[0]["beat"], json!("lr_end_post"));
    assert!(
        run(on.clone(), 234, &["lr_end_post"]).is_empty(),
        "the plain Lair's row"
    );
    assert!(run(
        json!({"xdr_nightfall_loot": {"enabled": false}}),
        11,
        &["lr_end_post"]
    )
    .is_empty());
    let custom =
        json!({"xdr_nightfall_loot": {"enabled": true, "rows": [234], "beats": ["a", "b"]}});
    assert_eq!(
        run(custom, 234, &["a", "b", "a"]).len(),
        2,
        "each configured beat's first firing"
    );
    let (rows, beats) = nightfall::config(on.as_object().unwrap()).unwrap();
    assert_eq!(
        rows,
        vec![10, 11, 12, 356, 359, 362, 365, 368, 371, 374, 377, 380, 383]
    );
    assert_eq!(beats, vec!["lr_end_post"]);
}
