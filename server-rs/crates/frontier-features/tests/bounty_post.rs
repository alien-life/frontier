//! X5-11: the B4b / PF7 bounty events. bounties.kill_detail's values below are the Python's (python3: sre_server.bounties.kill_detail
//! over these lists and modes, 2026-10-28); scenario_activity_kind and the event shapes follow activityhost.

use frontier_features::bounty_post::*;
use serde_json::{json, Value};

#[test]
fn kill_detail_equals_the_python() {
    let cases: [(&[i64], [Value; 3]); 5] = [
        (
            &[855, 470],
            [
                json!({}),
                json!({"ability": "melee"}),
                json!({"ability": "melee", "precision": false}),
            ],
        ),
        (
            &[855, 360, 1126, 899],
            [
                json!({}),
                json!({}),
                json!({"ability": "super", "precision": true, "weapon_slot": "primary"}),
            ],
        ),
        (
            &[855, 1260, 251, 753],
            [
                json!({}),
                json!({}),
                json!({"ability": "grenade", "precision": false, "weapon_slot": "special", "weapon_type": "shotgun"}),
            ],
        ),
        (&[270, 649], [json!({}), json!({}), json!({})]),
        (
            &[855, 1126, 1070],
            [
                json!({}),
                json!({}),
                json!({"precision": true, "weapon_slot": "heavy"}),
            ],
        ),
    ];
    for (ints, want) in cases {
        for (mode, w) in ["off", "melee", "all"].iter().zip(want) {
            assert_eq!(Value::Object(kill_detail(ints, mode)), w, "{ints:?} {mode}");
        }
    }
    let mode =
        |v: Value| kill_detail_mode(json!({"ws_bounty_kill_detail": v}).as_object().unwrap());
    assert_eq!(mode(json!("ALL")), "all");
    assert_eq!(mode(json!("bogus")), "melee");
    assert_eq!(mode(json!(null)), "melee");
    assert_eq!(scenario_activity_kind("cosmo_patrols_1"), Some("patrol"));
    assert_eq!(
        scenario_activity_kind("act_cosmo_m2_dome_c@cosmo"),
        Some("story")
    );
    assert_eq!(scenario_activity_kind("cosmo_portal_1"), Some("strike"));
    assert_eq!(scenario_activity_kind("pvp_shores"), None);
    let ev = pve_kill(None, &[855, 470], Some(40), "cosmo_patrols_1", "melee");
    assert_eq!(
        ev,
        json!({"kind": "pve_kill", "race": null, "unit": null, "major": null, "precision": null, "weapon_type": null,
               "ability": "melee", "activity": 40, "activity_type": "patrol"})
    );
}
