//! X3-21 pvp_rotation_x360 against the Python (fixtures/pvp_rotation_reference.json): pool_of over synthetic entries and prod's
//! rotation table, and 120 seeded draws (CPython's random.Random shuffle) from three rows' bags, one pool changing under its bag.

use frontier_features::pvp_rotation::*;
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/pvp_rotation_reference.json");

#[test]
fn rotation_equals_the_python() {
    let d: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut n = 0;
    for p in d["pools"].as_array().unwrap() {
        let got = pool_of(&p["var"]).map(|(m, w)| json!([m, w]));
        assert_eq!(got.unwrap_or(Value::Null), p["pool"], "{p}");
        n += 1;
    }
    let vars = [
        json!({"pool": ["a", "b"]}),
        json!({"pool": ["a", "b", "c"], "weights": {"b": 0.5, "c": 0}}),
        json!({"pool": ["x", "y", "z"], "weights": {"x": 2, "y": 0.25}}),
    ];
    for s in d["seqs"].as_array().unwrap() {
        let mut r = Rotation::new(s["seed"].as_u64().unwrap());
        for (i, want) in s["picks"].as_array().unwrap().iter().enumerate() {
            let (row, var) = [(44, &vars[0]), (45, &vars[1]), (46, &vars[2])][i % 3];
            let (mut maps, mut w) = pool_of(var).unwrap();
            if i >= 20 && row == 46 {
                maps = vec!["x".into(), "z".into()];
                w = [("x".to_string(), 2.0), ("z".to_string(), 1.0)]
                    .into_iter()
                    .collect();
            }
            assert_eq!(
                json!([row, r.next_map(row, &maps, &w)]),
                *want,
                "seed {} draw {i}",
                s["seed"]
            );
            n += 1;
        }
    }
    eprintln!("pvp rotation: {n} cases equal");
    assert!(n >= 120 + 8);
}
