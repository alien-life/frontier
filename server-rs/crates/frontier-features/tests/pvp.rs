//! X3-17 pvp_match_x360 piece 1 against the Python (fixtures/pvp_match_reference.json): team_faction for every team value, prod's
//! PvP row set (pvp_rows over server/scenarios_pvp) and the faction the `_resolve_row` wrapper gives a player_sensor entry for 96
//! (settings, row, args) cases; then a PvP instance's player sensor row carries faction 16.

mod common;
use common::*;
use frontier_features::pvp::*;
use frontier_instance::*;
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/pvp_match_reference.json");

#[test]
fn piece1_equals_the_python() {
    let d: Value = serde_json::from_str(FIXTURE).unwrap();
    for p in d["team_faction"].as_array().unwrap() {
        assert_eq!(
            team_faction(p[0].as_i64().unwrap(), DEFAULT_BASE),
            p[1].as_i64().unwrap()
        );
    }
    let root =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../server/scenarios_pvp");
    let rows = pvp_rows(&root);
    if root.exists() {
        let want: Vec<i64> = d["pvp_rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_i64().unwrap())
            .collect();
        assert_eq!(
            rows.iter().copied().collect::<Vec<_>>(),
            want,
            "prod's PvP rows"
        );
    }
    let want_rows: std::collections::BTreeSet<i64> = d["pvp_rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    let mut n = 0;
    for c in d["cases"].as_array().unwrap() {
        let mut args = c["args"].clone();
        if let Some((base, sel)) = config(c["settings"].as_object().unwrap()) {
            if applies(&sel, Some(&want_rows), c["row"].as_i64().unwrap()) {
                remap_faction(&mut args, base);
            }
        }
        let got = args.get("faction").cloned().unwrap_or(json!("absent"));
        assert_eq!(got, c["faction"], "{c}");
        n += 1;
    }
    assert_eq!(n, 96);
}

#[test]
fn pvp_instance_player_sensor_faction() {
    let slots = dump(
        json!([{"slot": 1, "bundle": "4786C0E0", "type": 12, "index": 1, "bubble": -1, "auth": "808022A5", "sense": "80802C30"}]),
    );
    let setup = Setup::new(
        "pvp_rooftops",
        json!({"xdr_pvp_match": {"rows": "all"}}),
        slots,
    );
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 7);
    let snap = s.snapshots(1, 0);
    let row = snap
        .iter()
        .flat_map(|x| x.rows.iter())
        .find(|r| r.slot.kind == 12)
        .expect("the player sensor row");
    let RowBody::Value(v) = &row.body else {
        panic!()
    };
    assert_eq!(
        v.int_at(&[0x18, 9]),
        Some(16),
        "team 0 = faction 16 (Auth +0x21)"
    );
}
