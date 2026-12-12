//! The launch refusals through the service (strike_level_x360 HIDE-1, venus_launch_x360 REL1-E: `_skipped("manager_reply")`): a 0x06
//! of a refused row gets no 0x07 and makes no instance; another row is served; and the strike level settings source fills the
//! instance's activity settings (`activity_settings` line count 2).

mod common;

use std::sync::Arc;

use common::*;
use frontier_host::Collect;
use serde_json::{json, Value as J};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_rows_get_no_manager_reply() {
    let sink = Arc::new(Collect::default());
    let svc = service(
        fixture_settings(json!({"ah_shared_instance": true,
            "xdr_handlers": ["strike_level_x360.py"], "xdr_handlers_early": ["venus_launch_x360.py"],
            "xdr_strike_levels": {"refuse": [228], "rows": {"40": {"level": 18, "offset": 10, "floor": 18}}},
            "xdr_venus": {"off": true, "off_rows": [42]}})),
        sink.clone(),
    );
    let mut a = Console::new(1, 1, 601, None);
    for (row, note) in [(228, "strike_levels"), (42, "venus_off")] {
        let m = a.manager_request(row);
        svc.on_message(a.dyn_link(), &m);
        let got = a.take();
        assert!(
            got.iter().all(|g| g.body.is_empty()),
            "no 0x07 for row {row}: {got:?}"
        );
        assert_eq!(
            sink.notes(note)
                .iter()
                .filter(|(_, l)| l.get("activity_index") == Some(&J::from(row)))
                .count(),
            1
        );
    }
    assert!(sink.notes("ah_instance").is_empty(), "no instance made");
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    assert_eq!(a.take().len(), 1, "row 40 is served");
    until("the settings line", || {
        !sink.notes("activity_settings").is_empty()
    })
    .await;
    let n = sink.notes("activity_settings");
    assert_eq!(
        n[0].1.get("count"),
        Some(&J::from(2)),
        "the two strike level entries"
    );
    assert_eq!(
        sink.notes("strike_levels").last().unwrap().1.get("offset"),
        Some(&J::from(10.0))
    );
}

/// strike_level_x360 `parse_rows` / `parse_refuse` / `entries_for` on prod's layer (server/layers/strike_levels.txt as composed),
/// run by the Python (tests/data/strike_ref.json) and here: the same rows, refusals and entries.
#[test]
fn prod_strike_levels_equal_the_pythons() {
    use frontier_ah::host::SettingValue;
    use frontier_host::launch_gate::LaunchGate;
    let d: J = serde_json::from_str(
        &std::fs::read_to_string(crate_dir().join("tests/data/strike_ref.json")).unwrap(),
    )
    .unwrap();
    let s = json!({"xdr_handlers": ["strike_level_x360.py"], "xdr_strike_levels": d["cfg"]});
    let g = LaunchGate::from_settings(s.as_object().unwrap());
    assert_eq!(g.strike_rows.len(), 20);
    assert_eq!(g.strike_refuse.len(), 27);
    let want = d["entries"].as_object().unwrap();
    assert_eq!(want.len(), 20);
    for (row, entries) in want {
        let (got, _) = g.strike_entries(row.parse().unwrap(), "cosmo_portal_1");
        let got: Vec<J> = got
            .iter()
            .map(|e| {
                let SettingValue::Real32(v) = e.value else {
                    panic!()
                };
                json!([format!("{:08X}", e.hash), v as f64])
            })
            .collect();
        let want: Vec<J> = entries
            .as_array()
            .unwrap()
            .iter()
            .map(|e| json!([e["hash"], e["value"]]))
            .collect();
        assert_eq!(got, want, "row {row}");
    }
}
