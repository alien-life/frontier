//! X6-3: pvp_x360 "scenarios": the scan of the rule root + the Earth roots + the Crucible root equals sre_server.scenarios.scan under
//! m4_earth_x360's and pvp_x360's wrappers (tests/x6/pvp_scan_reference.json, tests/x6/dump_pvp_scan_reference.py).

use frontier_host::content::Content;
use serde_json::{json, Value as J};

#[test]
fn the_scan_equals_the_python() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/x6/pvp_scan_reference.json"
    ))
    .unwrap();
    let r: J = serde_json::from_str(&text).unwrap();
    let settings = json!({"ah_scenarios_dir": r["rule"], "xdr_earth_scenarios_extra": r["extra"],
                          "xdr_pvp_overlay": ["scenarios", "match", "rotation"], "xdr_pvp_scenarios_dir": r["pvp"]})
    .as_object()
    .cloned()
    .unwrap();
    let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../destiny_re");
    let c = Content::load(&base, &settings);
    let got: Vec<J> = c
        .scenarios
        .iter()
        .map(|s| json!({"dir_name": s.dir_name, "name": s.name, "activities": s.activities}))
        .collect();
    assert_eq!(J::Array(got), r["scan"]);
    // without the overlay feature no Crucible map is found
    let mut off = settings.clone();
    off.insert("xdr_pvp_overlay".into(), json!(["match"]));
    let c = Content::load(&base, &off);
    assert!(c.scenarios.iter().all(|s| !s.dir_name.starts_with("pvp_")));
}
