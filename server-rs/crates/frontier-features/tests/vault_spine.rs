//! X5-9: vault_spine_x360 against the Python (fixtures/vault_spine_reference.json: combined / match / record / target over the real
//! layers' checkpoint lists), then the raid instance: a checkpoint beat publishes the record for the party, a member's first spawn is
//! restored to the leader's checkpoint, and the script drops an `only_in_bubble` beat whose member walked on.

mod common;

use common::*;
use frontier_features::cosmo::custom_fields;
use frontier_features::vault_spine::{combined, matching, record, target};
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/vault_spine_reference.json");

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

#[test]
fn ledger_equals_the_python() {
    let d: Value = serde_json::from_str(FIXTURE).unwrap();
    let settings = d["settings"].as_object().unwrap();
    let cps = combined(settings);
    assert!(same(&json!(cps), &d["combined"]));
    for m in d["matches"].as_array().unwrap() {
        let got: Vec<String> = match m[0].as_str().unwrap() {
            "beat" => matching(&cps, m[1].as_str(), None),
            _ => matching(&cps, None, m[1].as_i64()),
        }
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect();
        assert_eq!(json!(got), m[2], "{m}");
    }
    let mut ch = Map::new();
    ch.insert("id".into(), json!(1));
    for (i, r) in d["records"].as_array().unwrap().iter().enumerate() {
        let cp = cps.iter().find(|c| c["id"] == r[0]).unwrap();
        let res = record(&mut ch, cp, &cps, 1000.0 + i as f64 * 10.25);
        assert_eq!(res, r[1].as_str().unwrap(), "{r}");
        assert!(
            same(ch.get("vault").unwrap_or(&Value::Null), &r[2]),
            "{r}: {:?}",
            ch.get("vault")
        );
        let t = target(
            ch.get("vault")
                .and_then(|v| v.get("checkpoint"))
                .and_then(Value::as_str),
            &cps,
        );
        assert_eq!(
            t.map(|c| c["id"].clone()).unwrap_or(Value::Null),
            r[3],
            "{r}"
        );
    }
    assert_eq!(
        d["matches"].as_array().unwrap().len() + d["records"].as_array().unwrap().len(),
        18
    );
}

#[test]
fn raid_records_restores_and_guards() {
    let doc = json!({"scenarios": {"venus_raid_1": {"bubbles": {"28": {"devices": ["726E51DE/4/1"]}, "16": {"devices": ["13DFFFBF/4/1"]}},
        "beats": [{"name": "late_drop", "on": {"event": "bubble", "bubble": 28}, "delay": 5.0, "only_in_bubble": 28,
                   "rows": [{"slot": {"bundle": "726E51DE", "type": 4, "index": 1}, "builder": "object", "args": {"exists": true}}]}]}}});
    let mut setup = Setup::new(
        "venus_raid_1",
        json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false, "xdr_vault": {"players": 6, "restore_delay": 2},
               "xdr_vault_checkpoints": [{"id": "vault", "after_beat": "sandbox:venus_raid_1:28", "bubble": 2, "zone": "575C33A4"},
                                         {"id": "well", "after_bubble": 16, "bubble": 16, "zone": "8419B1D2"}]}),
        dump(
            json!([{"slot": 1, "bundle": "726E51DE", "type": 4, "index": 1, "bubble": 28, "auth": "808007D9", "sense": "80800387"}]),
        ),
    );
    setup.cfg.spawn_delay_ms = Some(10);
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc.to_string().as_bytes(), None)
        .unwrap();
    setup.store = st;
    let mut s = setup.build();
    // the leader's character holds "well" (the WorldServer's command), so each member's first spawn is ordered to bubble 16
    s.join(1);
    s.command("vault_checkpoint", &["101", "well"]);
    s.join(2);
    s.enter(1, 28);
    s.enter(2, 28);
    s.advance(1100);
    let records: Vec<Value> = s
        .out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Custom { topic, data })
                if topic == "vault_checkpoint_record" =>
            {
                custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect();
    assert_eq!(records.len(), 1, "the bubble-28 beat: {records:?}");
    assert_eq!(records[0]["checkpoint"], json!("vault"));
    assert_eq!(records[0]["character_ids"], json!([101, 102]));
    s.advance(2100); // restore_delay 2 s
    for n in [1u64, 2] {
        let o = s.inst.view().member(LinkId(n)).unwrap().order;
        assert!(
            o.is_some(),
            "member {n} restored to the leader's checkpoint"
        );
    }
    // only_in_bubble: member 1 walks on to bubble 3 before the 5 s delay -> the beat is dropped
    s.enter(1, 3);
    s.enter(2, 3);
    s.advance(6000);
    assert!(
        !s.fired().contains(&"late_drop".to_string()),
        "{:?}",
        s.fired()
    );
    assert!(s
        .logs("vault_checkpoint")
        .iter()
        .any(|n| n.get("what") == Some(&LogValue::S("dropped".into()))));
}
