//! Y8 (A1 #3, SP4): loot_share_x360 "beats" - with `ah_loot_share` on, a beat table WITHOUT loot_to goes to every member of the
//! instance (the ship policy's beat = "instance"); a beat's own loot_to wins; without ah_loot_share only the firing console's
//! character is paid (the Python's `_loot_targets` unwrapped).

mod common;
use common::*;
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::{json, Value};

fn scene(share: Option<Value>, beats: Value) -> Scene {
    let mut settings = json!({"ah_script_file": "chain.json", "ah_player_sensor": false});
    if let Some(v) = share {
        settings["ah_loot_share"] = v;
    }
    let mut setup = Setup::new(
        "act_x",
        settings,
        dump(json!([
            {"slot": 1, "bundle": "6F9FB620", "type": 1, "index": 9, "bubble": 19, "auth": "8080071E", "sense": "80800357"}
        ])),
    );
    let mut st = ContentStore::new();
    st.add_script(
        "chain.json",
        serde_json::to_vec(&json!({ "beats": beats }))
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    setup.store = st;
    setup.build()
}

fn paid(s: &Scene, table: &str) -> Vec<i64> {
    s.content()
        .iter()
        .filter_map(|e| match e {
            ContentEvent::Loot(l) => match &l.source {
                LootSource::Table { table: t, .. } if t == table => Some(l.character_id),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn beats() -> Value {
    json!([
        {"name": "pw_done", "on": {"event": "bubble", "bubble": 19}, "delay": 0.1, "loot": "walker_table", "rows": []},
        {"name": "chest", "on": {"event": "beat", "name": "pw_done"}, "delay": 0.1, "loot": "chest_table", "loot_to": "self",
         "rows": []}
    ])
}

#[test]
fn beat_table_without_loot_to_pays_every_member() {
    let mut s = scene(Some(json!(true)), beats());
    s.join(1);
    s.join(2);
    s.enter(1, 19);
    s.advance(500);
    assert_eq!(
        paid(&s, "walker_table"),
        vec![101, 102],
        "ship policy beat = instance"
    );
    assert_eq!(
        paid(&s, "chest_table"),
        vec![101],
        "an explicit loot_to self stays the opener's"
    );
    let share = s.logs("loot_share");
    assert_eq!(share.len(), 1);
    assert_eq!(
        share[0].get("loot_to"),
        Some(&LogValue::S("instance".into()))
    );
    assert_eq!(
        share[0].get("characters"),
        Some(&LogValue::L(vec![101, 102]))
    );
}

#[test]
fn policy_beat_bubble_and_off() {
    // "beat": "bubble": only the members in the beat's bubble (and the firing console)
    let mut s = scene(Some(json!({"beat": "bubble"})), beats());
    s.join(1);
    s.join(2);
    s.enter(2, 3);
    s.enter(1, 19);
    s.advance(500);
    assert_eq!(paid(&s, "walker_table"), vec![101]);
    // ah_loot_share off: the firing console's character only
    let mut s = scene(None, beats());
    s.join(1);
    s.join(2);
    s.enter(1, 19);
    s.advance(500);
    assert_eq!(paid(&s, "walker_table"), vec![101]);
    assert!(s.logs("loot_share").is_empty());
}
