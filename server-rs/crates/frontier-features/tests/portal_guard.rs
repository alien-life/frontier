//! X5-3: cosmo_roam_x360 portal_guard against the Python. fixtures/portal_guard_reference.json (fixtures/dump_portal_guard_reference.py):
//! the `_script_match` wrapper over the patrol's real portal beats + synthetic max_level / ladder beats for seven characters and the
//! events that reach them, and the `_beat_tick` wrapper's stay_bubble drops. Then the gate inside the script: a level-1 character
//! standing in patrol bubble 0 is not chained to the Last Array, a level-8 one is; one that walks on before the delay is not.

mod common;

use common::*;
use frontier_features::portal_guard::{gate, stay_drop, Logged, Verdict};
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/portal_guard_reference.json");

fn line_fields(n: &LogNote) -> Value {
    let mut m = serde_json::Map::new();
    for (k, v) in &n.fields {
        let j = match v {
            LogValue::I(i) => json!(i),
            LogValue::S(s) => json!(s),
            LogValue::B(b) => json!(b),
            other => json!(format!("{other:?}")),
        };
        m.insert(k.to_string(), j);
    }
    Value::Object(m)
}

/// the Python line's fields the Rust line carries (the Python's hint / None members are left out)
fn same_line(rust: &LogNote, py: &Value) -> bool {
    let r = line_fields(rust);
    for (k, v) in r.as_object().unwrap() {
        if py.get(k) != Some(v) {
            return false;
        }
    }
    for k in [
        "beat",
        "level",
        "min_level",
        "max_level",
        "target",
        "this",
        "stay_bubble",
        "now_in",
    ] {
        if let Some(v) = py.get(k).filter(|v| !v.is_null()) {
            if r.get(k) != Some(v) {
                return false;
            }
        }
    }
    true
}

#[test]
fn gate_and_stay_equal_the_python() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let beats: Vec<Value> = doc["beats"].as_array().unwrap().clone();
    let beat = |n: &str| beats.iter().find(|b| b["name"] == n).unwrap().clone();
    let mut logged: std::collections::BTreeMap<(i64, String), Logged> = Default::default();
    let mut n = 0;
    for m in doc["match"].as_array().unwrap() {
        let level = m["level"].as_i64().unwrap();
        let name = m["beat"].as_str().unwrap();
        let lg = logged.entry((level, m["bf"].to_string())).or_default();
        let v = gate(
            name,
            &beat(name),
            m["kind"].as_str().unwrap(),
            m["on_bubble"].as_i64(),
            m["bubble"].as_i64(),
            level,
            &m["bf"],
            lg,
        );
        let lines = m["lines"].as_array().unwrap();
        match v {
            Verdict::Pass => {
                assert!(m["passed"].as_bool().unwrap(), "{m}");
                assert!(lines.is_empty(), "{m}");
            }
            Verdict::Refuse(line) => {
                assert!(!m["passed"].as_bool().unwrap(), "{m}");
                match line {
                    Some(l) => assert!(lines.len() == 1 && same_line(&l, &lines[0]), "{m}: {l:?}"),
                    None => assert!(lines.is_empty(), "{m}"),
                }
            }
        }
        n += 1;
    }
    assert_eq!(n, 224);
    for t in doc["tick"].as_array().unwrap() {
        let here = t["here"].as_i64();
        let mut left = Vec::new();
        let mut got_lines = Vec::new();
        for b in &beats {
            let name = b["name"].as_str().unwrap();
            match stay_drop(name, b, here) {
                Some(l) => got_lines.push(l),
                None => left.push(name.to_string()),
            }
        }
        left.push("cosmo_portal_array".into()); // the beat not yet due stays
        let want: Vec<String> = t["left"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect();
        assert_eq!(left, want, "{t}");
        let wl = t["lines"].as_array().unwrap();
        assert_eq!(got_lines.len(), wl.len());
        for (g, w) in got_lines.iter().zip(wl) {
            assert!(same_line(g, w), "{g:?} vs {w}");
        }
        n += 1;
    }
    assert_eq!(n, 224 + 15);
}

fn scene(level: Option<i64>) -> Scene {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let portals: Vec<Value> = doc["beats"]
        .as_array()
        .unwrap()
        .iter()
        .take(3)
        .cloned()
        .collect();
    let mut setup = Setup::new(
        "cosmo_patrols_1",
        json!({"ah_script_file": "portals.json", "ah_player_sensor": false, "xdr_cosmo": {"features": ["portal_guard"]}}),
        dump(
            json!([{"slot": 1, "bundle": "6F9FB620", "type": 28, "index": 4, "bubble": 0, "auth": "808006EB", "sense": "808005C3"}]),
        ),
    );
    let mut store = ContentStore::new();
    store
        .add_script(
            "portals.json",
            serde_json::to_string(&json!({ "beats": portals }))
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
    setup.store = store;
    let mut s = setup.solo().build();
    s.join(1);
    if let Some(l) = level {
        s.command("member_level", &["101", &l.to_string(), "{}"]);
    }
    s
}

fn chains(s: &Scene) -> Vec<i64> {
    s.content()
        .iter()
        .filter_map(|e| match e {
            ContentEvent::Chain { activity, .. } => Some(*activity),
            _ => None,
        })
        .collect()
}

#[test]
fn the_patrol_portal_waits_for_level_8() {
    let mut s = scene(None); // no level known: 1
    s.enter(1, 0);
    s.advance(13_000);
    assert!(
        chains(&s).is_empty(),
        "a level-1 character is not chained to the Last Array"
    );
    let mut s = scene(Some(8));
    s.enter(1, 0);
    s.advance(13_000);
    assert_eq!(chains(&s), vec![145]);
    // level 8, but it walks into bubble 3 before the 12 s are over: stay_bubble drops the portal
    let mut s = scene(Some(8));
    s.enter(1, 0);
    s.advance(5_000);
    s.enter(1, 3);
    s.advance(10_000);
    assert!(chains(&s).is_empty());
}
