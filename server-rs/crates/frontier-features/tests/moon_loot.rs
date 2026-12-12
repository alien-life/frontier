//! X5-11: moon_loot_x360's instance half against the Python (fixtures/moon_loot_reference.json): payload_position, find_slot on the real
//! moon_nodes.json, yellow_bar on the real moon_elites.json, weekly_reset, and a pay sequence on one character's record (nodes to the cap,
//! chests locked / capped, golden weekly) across a daily and a weekly reset.

use std::path::Path;

use frontier_features::moon_loot::*;
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/moon_loot_reference.json");

fn read(name: &str) -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../server/moon_loot")
        .join(name);
    serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

#[test]
fn moon_loot_equals_the_python() {
    let d: Value = serde_json::from_str(FIXTURE).unwrap();
    let data = load_data(&read("moon_nodes.json"));
    let elites = read("moon_elites.json");
    let mut n = 0;
    for p in d["positions"].as_array().unwrap() {
        let got = payload_position(&hex(p["hex"].as_str().unwrap()), 396);
        match (&got, p["pos"].as_array()) {
            (Some(g), Some(w)) => {
                for i in 0..3 {
                    assert!((g[i] - w[i].as_f64().unwrap()).abs() < 1e-9, "{p}");
                }
            }
            (None, None) => {}
            other => panic!("{other:?} {p}"),
        }
        let slot = got
            .and_then(|g| find_slot(&data, g, 0.75))
            .map(|(b, k, kind)| json!([b, frontier_features::slots::key_text(&k), kind]));
        assert_eq!(slot.unwrap_or(Value::Null), p["slot"], "{p}");
        n += 1;
    }
    for y in d["yellow"].as_array().unwrap() {
        let (yes, why) = yellow_bar(&elites, y[0].as_str(), y[1].as_str());
        assert_eq!(
            (json!(yes), json!(why)),
            (y[2].clone(), y[3].clone()),
            "{y}"
        );
        n += 1;
    }
    for w in d["weekly"].as_array().unwrap() {
        assert_eq!(
            weekly_reset(w[0].as_f64().unwrap(), 17),
            w[1].as_i64().unwrap(),
            "{w}"
        );
        n += 1;
    }
    let cfg = config(json!({"xdr_moon_loot": {"enabled": true, "nodes": {"per_day": 3}, "chests": {"per_day": 2}}}).as_object().unwrap()).unwrap();
    assert_eq!(Value::Object(cfg.clone()), d["config"]);
    let mut clock = d["clock0"].as_f64().unwrap();
    let mut st: Map<String, Value> = Map::new();
    let golden = golden_key("moon_patrols_1", Some([12.25, -40.5, 3.75]), &[661, 860]);
    assert_eq!(golden, "moon_patrols_1:pos:12,-40,4");
    for s in d["pays"].as_array().unwrap() {
        let kind = s[0].as_str().unwrap();
        match kind {
            "day" => clock += 86400.0,
            "week" => clock += 7.0 * 86400.0,
            _ => {
                char_state(&mut st, clock, &cfg);
                let week = weekly_reset(clock, 17);
                let key = match kind {
                    "golden" => golden.clone(),
                    _ => s[1]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| "E914AED7/4/3".into()),
                };
                let r = pay(&mut st, &cfg, kind, &key, week);
                let paid = r.is_ok();
                assert_eq!(json!(paid), s[2], "{s}");
                assert_eq!(json!(r.unwrap_or_default()), s[3], "{s}");
                assert_eq!(Value::Object(st.clone()), s[4], "{s}");
            }
        }
        n += 1;
    }
    assert_eq!(n, 6 + 20 + 4 + 16);
}

mod common;

/// The feature in a moon_patrols_1 instance: entering bubble 1 switches its coils (and chests) on as one run-time beat; a [661, 509]
/// incident at a coil's variant publishes moon_loot_pay {kind node, tables [moon_spinmetal_node], state} for that member.
#[test]
fn moon_patrol_nodes_and_pay() {
    use common::*;
    use frontier_instance::*;
    let d: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut setup = Setup::new(
        "moon_patrols_1",
        json!({"ah_player_sensor": false, "ah_incidents_file": "w.json", "xdr_moon_loot": {"enabled": true, "data": "nodes.json", "elite": {"data": "elites.json"}}}),
        dump(
            json!([{"slot": 1, "bundle": "75F178C1", "type": 4, "index": 0, "bubble": 1, "auth": "808007D9", "sense": "80800387"}]),
        ),
    );
    let mut st = frontier_features::ContentStore::new();
    st.add_json("nodes.json", read("moon_nodes.json"));
    st.add_json("elites.json", read("moon_elites.json"));
    setup.store = st;
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 1);
    s.advance(100);
    assert!(
        s.fired().contains(&"moon_loot:enter:1".to_string()),
        "{:?}",
        s.fired()
    );
    let data = hex(d["positions"][0]["hex"].as_str().unwrap());
    s.incident(
        1,
        Incident {
            records: vec![vec![661, 509]],
            names: vec![],
            slots: vec![],
            killer: None,
            victim: None,
            data,
        },
    );
    s.advance(100);
    let pays: Vec<Value> = s
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Custom { topic, data }) if topic == "moon_loot_pay" => {
                frontier_features::cosmo::custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect();
    assert_eq!(pays.len(), 1, "{pays:?}");
    assert_eq!(pays[0]["kind"], json!("node"));
    assert_eq!(pays[0]["tables"], json!(["moon_spinmetal_node"]));
    assert_eq!(pays[0]["state"]["nodes"], json!(1));
    assert_eq!(pays[0]["character_id"], json!(101));
}
