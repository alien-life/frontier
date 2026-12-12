//! PT5-B2 ghost_light (X3-11): the set a member's console gets by activity and day / night (the time of day of its Lifetime), sent
//! once per change as the world event "ghost_light"; prod's sets file (XeniaDestiny/server/ghost_light_sets.json) parsed.

mod common;
use common::*;
use frontier_features::cosmo::custom_fields;
use frontier_features::ghost::{in_night, wanted};
use frontier_features::SlotList;
use frontier_instance::*;
use serde_json::{json, Value};

#[test]
fn night_window_and_sets() {
    assert!(in_night(Some(0.9), [0.88, 0.08]) && in_night(Some(0.05), [0.88, 0.08]));
    assert!(!in_night(Some(0.5), [0.88, 0.08]) && !in_night(None, [0.88, 0.08]));
    let doc = json!({"night_window": [0.88, 0.08], "sets": {
        "cosmo_patrols_1": {"day": [[0, 0, 0, 1, 1, 1]], "night": [[0, 0, 0, 2, 2, 2], [1, 1, 1, 3, 3, 3]]},
        "act_cosmo_m0_highway@wall": {"day": [[5, 5, 5, 6, 6, 6]]}}});
    let ((k, p), b, _) = wanted(&doc, "cosmo_patrols_1@cosmo", Some(0.95));
    assert_eq!((k.as_str(), p, b.len()), ("cosmo_patrols_1", "night", 2));
    let ((k, _), b, _) = wanted(&doc, "act_cosmo_m0_highway@wall", Some(0.5));
    assert_eq!(
        (k.as_str(), b.len()),
        ("act_cosmo_m0_highway@wall", 1),
        "the exact section wins (WALL-B)"
    );
    let ((_, _), b, _) = wanted(&doc, "venus_patrols_1", Some(0.5));
    assert!(b.is_empty(), "any other activity: an empty set");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../server/ghost_light_sets.json");
    if let Ok(bytes) = std::fs::read(root) {
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        let ((_, _), b, _) = wanted(&doc, "cosmo_patrols_1", Some(0.95));
        assert!(!b.is_empty(), "prod's patrol has a night set");
    }
}

#[test]
fn one_event_per_member_and_change() {
    let mut setup = Setup::new(
        "cosmo_patrols_1",
        json!({"ah_player_sensor": false, "xdr_ghost_light": {"data": "g.json"}}),
        SlotList::default(),
    );
    let dir = std::env::temp_dir().join(format!("x3ghost{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("g.json");
    std::fs::write(
        &f,
        json!({"sets": {"cosmo_patrols_1": {"day": [[0, 0, 0, 1, 1, 1]], "night": []}}})
            .to_string(),
    )
    .unwrap();
    let mut store = frontier_features::ContentStore::new();
    store.load_settings(
        json!({"xdr_ghost_light": {"data": "g.json"}})
            .as_object()
            .unwrap(),
        &|p| dir.join(p),
    );
    setup.store = store;
    let mut s = setup.build();
    s.join(1);
    s.join(2);
    s.advance(5_000);
    let ev: Vec<Value> = s
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Custom { topic, data }) if topic == "ghost_light" => {
                custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect();
    assert_eq!(ev.len(), 2, "{ev:?}");
    assert_eq!(ev[0]["key"], json!(["cosmo_patrols_1", "day"]));
    assert_eq!(ev[0]["boxes"].as_array().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}
