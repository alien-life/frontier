//! X5-5: m5_objectives_x360 merged_entry against the Python. fixtures/m5_images_reference.json (fixtures/dump_m5_images_reference.py):
//! every captured image of the Earth scenarios as a script's player_objective entry becomes it (marker kinds diamond / plus1 / same /
//! a map), and the entries the merge leaves alone. resolve_row with the same images document must give the same value, Auth and Sense.

use std::collections::BTreeMap;
use std::path::Path;

use frontier_features::rows::{resolve_row, Facts, RowCtx};
use frontier_features::SlotList;
use frontier_instance::{Record, RowBody};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/m5_images_reference.json");

fn to_json(r: &Record) -> Value {
    match r {
        Record::Int(i) => json!(*i as i64),
        Record::Real(f) => json!(*f as f64),
        Record::Struct(m) => {
            Value::Object(m.iter().map(|(k, v)| (k.to_string(), to_json(v))).collect())
        }
        other => json!(format!("{other:?}")),
    }
}

fn close(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            (x - y).abs() <= 1e-3 * (1.0 + y.abs())
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| close(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn images_equal_the_python() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../server/scenarios_earth");
    let mut files: BTreeMap<String, Value> = BTreeMap::new();
    let slots = SlotList::default();
    let mut facts = Facts::default();
    facts.set("member_index", 0);
    let (mut applied, mut alone) = (0, 0);
    for c in doc["cases"].as_array().unwrap() {
        let name = c["scenario"].as_str().unwrap();
        let images = files.entry(name.to_string()).or_insert_with(|| {
            let b = std::fs::read(root.join(name).join("objective_images.json")).unwrap();
            serde_json::from_slice(&b).unwrap()
        });
        let kind = (!c["kind"].is_null()).then(|| c["kind"].clone());
        let ctx = RowCtx {
            slots: &slots,
            facts: &facts,
            lifetime_flag: 0,
            marker_sub: 0,
            images: Some(images),
            marker_kind: kind.as_ref(),
        };
        let entry = &c["entry"];
        let has_fact = entry["args"]
            .as_object()
            .unwrap()
            .values()
            .any(|v| v.as_str().is_some_and(|s| s.starts_with('$')));
        if has_fact {
            // facts in the args: the merge leaves it to the builder
            let row = resolve_row(entry, &ctx).unwrap();
            let RowBody::Value(v) = &row.body else {
                panic!("{c}")
            };
            assert!(
                v.get(0x40).is_none()
                    && row.auth == 0x8080_2A1B
                    && !c["applied"].as_bool().unwrap()
            );
            alone += 1;
            continue;
        }
        let row = resolve_row(entry, &ctx).unwrap_or_else(|e| panic!("{c}: {e}"));
        let RowBody::Value(v) = &row.body else {
            panic!("{c}")
        };
        if c["applied"].as_bool().unwrap() {
            assert_eq!(row.auth, 0x8080_2A1B, "{c}");
            assert!(!row.sense, "{c}");
            assert!(
                close(&to_json(v), &c["value"]),
                "{name} {}: {}\nvs {}",
                entry,
                to_json(v),
                c["value"]
            );
            applied += 1;
        } else {
            // the plain builder row: no marker struct
            assert!(v.get(0x40).is_none(), "{c}");
            alone += 1;
        }
    }
    assert_eq!((applied, alone), (148, 27));
}
