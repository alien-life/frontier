//! X6-3: pvp_rotation_x360's launch side against the Python (tests/x6/pvp_launch_reference.json, written by
//! tests/x6/dump_pvp_launch_reference.py: the handler's own `_cfg` wrapper over prod's rotation table, seeded, with fake links /
//! instances), and pvp_x360's scenario root rule.

use frontier_host::pvp::{self, PvpRotation};
use serde_json::{json, Map, Value as J};

fn reference() -> J {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/x6/pvp_launch_reference.json"
    ))
    .expect("reference file");
    serde_json::from_str(&text).expect("json")
}

fn table() -> Map<String, J> {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../server/crucible/rotation_play.json"
    ))
    .expect("rotation_play.json");
    let doc: J = serde_json::from_str(&text).unwrap();
    doc["activities"].as_object().cloned().unwrap()
}

#[test]
fn launch_draws_equal_the_python() {
    let r = reference();
    let scripts = r["scripts"].as_array().unwrap();
    let mut compared = 0;
    for c in r["cases"].as_array().unwrap() {
        let mut variants = table();
        for (k, v) in r["table"].as_object().unwrap() {
            variants.insert(k.clone(), v.clone());
        }
        let overlay =
            c.get("overlay")
                .cloned()
                .unwrap_or(json!(["scenarios", "match", "rotation"]));
        let settings = json!({"xdr_pvp_overlay": overlay, "xdr_pvp_rotation": {"seed": c["seed"]}})
            .as_object()
            .cloned()
            .unwrap();
        let rot = PvpRotation::new();
        // per link: (launch token, row, instance)
        let mut launch: std::collections::HashMap<u64, (u64, i32, Option<u64>)> =
            Default::default();
        let mut token = 0u64;
        let out = c["out"].as_array().unwrap();
        let mut oi = 0;
        for step in scripts[c["script"].as_u64().unwrap() as usize]
            .as_array()
            .unwrap()
        {
            let s = step.as_array().unwrap();
            let link = match s[0].as_str().unwrap() {
                "launch" => {
                    token += 1;
                    let l = s[1].as_u64().unwrap();
                    let inst = s[3].as_u64().or(s[4].as_u64());
                    launch.insert(l, (token, s[2].as_i64().unwrap() as i32, inst));
                    l
                }
                "cfg" => s[1].as_u64().unwrap(),
                "pool" => {
                    let k = s[1].as_i64().unwrap().to_string();
                    let mut e = variants[&k].as_object().cloned().unwrap();
                    e.insert("pool".into(), s[2].clone());
                    variants.insert(k, J::Object(e));
                    continue;
                }
                other => panic!("op {other}"),
            };
            let (tok, row, inst) = launch[&link];
            let want = &out[oi];
            oi += 1;
            let got = rot.decide(&settings, &variants, link, tok, inst, row);
            let base = variants
                .get(&row.to_string())
                .and_then(J::as_object)
                .cloned();
            let (scenario, rotation) = match (&got, base) {
                (Some(d), Some(var)) => {
                    let v = PvpRotation::rotated(&var, d);
                    (v["scenario"].clone(), v["rotation"].clone())
                }
                (None, Some(var)) => (var.get("scenario").cloned().unwrap_or(J::Null), J::Null),
                (_, None) => (J::Null, J::Null),
            };
            assert_eq!(
                scenario, want["scenario"],
                "seed {} script {} step {step}",
                c["seed"], c["script"]
            );
            assert_eq!(
                rotation, want["rotation"],
                "seed {} script {} step {step}",
                c["seed"], c["script"]
            );
            compared += 1;
        }
        assert_eq!(oi, out.len());
    }
    assert!(compared >= 70, "{compared}");
}

#[test]
fn the_scenario_root_follows_the_overlay() {
    let base = std::path::Path::new("/srv/x/destiny_re");
    let s = |v: J| v.as_object().cloned().unwrap();
    assert!(pvp::scenario_roots(&s(json!({})), base).is_empty());
    assert!(pvp::scenario_roots(&s(json!({"xdr_pvp_overlay": ["match"]})), base).is_empty());
    assert_eq!(
        pvp::scenario_roots(&s(json!({"xdr_pvp_overlay": ["scenarios"]})), base),
        vec![std::path::PathBuf::from(
            "/srv/x/XeniaDestiny/server/scenarios_pvp"
        )]
    );
    assert_eq!(
        pvp::scenario_roots(
            &s(json!({"xdr_pvp_overlay": ["scenarios"], "xdr_pvp_scenarios_dir": "/p/q"})),
            base
        ),
        vec![std::path::PathBuf::from("/p/q")]
    );
    let names: Vec<String> = ["a1", "pvp_x", "shared"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(
        pvp::appended(&["shared", "b"], &names, false),
        vec!["a1", "pvp_x"]
    );
    assert!(pvp::appended(&[], &names, true).is_empty());
}

/// X6b: the host's launch side with the map in the instance key (`launch_map` + `adopt`): a fireteam from orbit serves one map, a
/// relaunch from inside draws a new one that the followers' relaunches take, a stranger joining the row takes the current draw, and a
/// row without a pool carries no map.
#[test]
fn launch_map_keeps_a_fireteam_on_one_map() {
    let variants = table();
    let settings = json!({"xdr_pvp_overlay": ["scenarios", "match", "rotation"], "xdr_pvp_rotation": {"seed": 7}})
        .as_object()
        .cloned()
        .unwrap();
    let rot = PvpRotation::new();
    let pool: Vec<String> = variants["7"]["pool"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap().to_string())
        .collect();
    let (leader, follower, stranger) = (1u64, 2u64, 3u64);
    // from orbit: the leader draws, its new instance 10 adopts the draw, the follower (probe = 10) takes it
    let t = rot.token();
    let m1 = rot
        .launch_map(&settings, &variants, leader, t, 7, None, || None)
        .unwrap();
    assert!(pool.contains(&m1));
    rot.adopt(10, 7, &m1, leader);
    let t = rot.token();
    let f1 = rot
        .launch_map(&settings, &variants, follower, t, 7, None, || Some(10))
        .unwrap();
    assert_eq!(f1, m1);
    // relaunches from inside instance 10: the leader draws anew (a bag of two copies each: the next map may repeat; draw until
    // it differs to cover both cases), the follower takes the leader's draw
    let t = rot.token();
    let m2 = rot
        .launch_map(&settings, &variants, leader, t, 7, Some(10), || None)
        .unwrap();
    rot.adopt(11, 7, &m2, leader);
    let t = rot.token();
    let f2 = rot
        .launch_map(&settings, &variants, follower, t, 7, Some(10), || None)
        .unwrap();
    assert_eq!(f2, m2);
    // a stranger from orbit whose placement finds instance 11 takes its map
    let t = rot.token();
    let s2 = rot
        .launch_map(&settings, &variants, stranger, t, 7, None, || Some(11))
        .unwrap();
    assert_eq!(s2, m2);
    // the same launch asked again (same token) keeps its map
    let again = rot
        .launch_map(&settings, &variants, stranger, t, 7, None, || Some(11))
        .unwrap();
    assert_eq!(again, s2);
    // a row without a pool, and the feature off: no map in the key
    assert!(rot
        .launch_map(&settings, &variants, leader, rot.token(), 40, None, || None)
        .is_none());
    let mut off = settings.clone();
    off.insert("xdr_pvp_overlay".into(), json!(["scenarios", "match"]));
    assert!(rot
        .launch_map(&off, &variants, leader, rot.token(), 7, None, || None)
        .is_none());
}
