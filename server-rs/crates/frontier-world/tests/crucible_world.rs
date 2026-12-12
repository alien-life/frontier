//! X6-1: the Crucible's WorldServer side against the Python (tests/x6/crucible_world_reference.json, written by
//! tests/x6/dump_crucible_world_reference.py from fr5_fairplay_x360 / fr5_crucible_x360 / pvp_match_x360 themselves).

use std::collections::BTreeMap;

use frontier_world::crucible::{self, Policy, StatsCfg};
use serde_json::{json, Map, Value as Json};

fn reference() -> Json {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/x6/crucible_world_reference.json"
    ))
    .expect("reference file");
    serde_json::from_str(&text).expect("json")
}

fn int_map(v: &Json) -> BTreeMap<i64, i64> {
    v.as_object()
        .map(|o| {
            o.iter()
                .map(|(k, v)| (k.parse().unwrap(), v.as_i64().unwrap()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn reward_posts_equal_the_python() {
    let r = reference();
    let cases = r["rewards"].as_array().unwrap();
    let mut equal = 0;
    for c in cases {
        let known: Option<Vec<String>> = c["known"]
            .as_array()
            .map(|a| a.iter().map(|x| x.as_str().unwrap().to_string()).collect());
        let k = |t: &str| known.as_ref().is_none_or(|k| k.iter().any(|x| x == t));
        let got = crucible::reward_posts(&c["event"], &k).expect("a character");
        let posts: Vec<Json> = got
            .posts
            .iter()
            .map(|(t, b)| json!([got.character_id, t, b]))
            .collect();
        assert_eq!(Json::Array(posts), c["posts"], "case {c}");
        for key in ["table", "tried", "bonus", "gear"] {
            assert_eq!(got.line[key], c["line"][key], "line {key} of {c}");
        }
        equal += 1;
    }
    assert_eq!(equal, cases.len());
    assert!(equal >= 700, "{equal} cases");
}

#[test]
fn mode_of_row_equals_the_python() {
    let r = reference();
    for m in r["modes"].as_array().unwrap() {
        let row = m["row"].as_i64().unwrap();
        assert_eq!(json!(crucible::mode_of_row(row)), m["mode"], "row {row}");
    }
}

#[test]
fn ironbanner_equals_the_python() {
    let r = reference();
    for c in r["ironbanner"].as_array().unwrap() {
        let now = c["now"].as_f64().unwrap();
        let epoch = c["cfg"]
            .get("epoch")
            .and_then(Json::as_str)
            .unwrap_or("2026-10-06T17:00:00Z");
        assert_eq!(json!(crucible::week_number(now, epoch)), c["week"], "{c}");
        let on = crucible::ironbanner_active(c["cfg"].as_object(), now, c["row"].as_i64());
        assert_eq!(json!(on), c["on"], "{c}");
    }
}

fn settings_of(p8: &Json) -> Map<String, Json> {
    json!({"xdr_handlers": ["fr5_crucible_x360.py"], "xdr_pvp_overlay": ["scenarios", "match"], "xdr_p8": p8})
        .as_object()
        .cloned()
        .unwrap()
}

#[test]
fn stats_equal_the_python() {
    let r = reference();
    let base_cs = int_map(&r["base_cs"]);
    let base_ws: Vec<BTreeMap<i64, BTreeMap<i64, i64>>> = r["base_ws"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            w.as_object()
                .unwrap()
                .iter()
                .map(|(s, d)| (s.parse().unwrap(), int_map(d)))
                .collect()
        })
        .collect();
    let cases = r["stats"].as_array().unwrap();
    for c in cases {
        let cfg = StatsCfg::from_settings(&settings_of(&c["settings"])).expect("stats on");
        let mut ch = Map::new();
        ch.insert("id".into(), json!(1));
        if !c["record"].is_null() {
            ch.insert("activity".into(), c["record"].clone());
        }
        let now = c["now"].as_f64().unwrap();
        let row = crucible::live_row(&ch);
        assert_eq!(json!(row), c["row"], "{c}");
        assert_eq!(
            crucible::policy_json(cfg.policy(row, now)),
            c["policy"],
            "{c}"
        );
        let mut cs = base_cs.clone();
        cfg.character_stats(&ch, now, &mut cs);
        let cs_json: Map<String, Json> =
            cs.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
        assert_eq!(Json::Object(cs_json), c["character_stats"], "{c}");
        let mut ws = base_ws[c["ws"].as_u64().unwrap() as usize].clone();
        cfg.weapon_stats(&ch, now, &mut ws);
        let ws_json: Map<String, Json> = ws
            .iter()
            .map(|(s, d)| {
                (
                    s.to_string(),
                    Json::Object(d.iter().map(|(k, v)| (k.to_string(), json!(v))).collect()),
                )
            })
            .collect();
        assert_eq!(Json::Object(ws_json), c["weapon_stats"], "{c}");
    }
    assert!(cases.len() >= 400);
}

#[test]
fn stats_need_the_handler_the_overlay_and_a_stats_key() {
    let p8 = json!({"stats": true});
    assert!(StatsCfg::from_settings(&settings_of(&p8)).is_some());
    let mut s = settings_of(&p8);
    s.remove("xdr_handlers");
    assert!(StatsCfg::from_settings(&s).is_none());
    let mut s = settings_of(&p8);
    s.insert("xdr_pvp_overlay".into(), json!([]));
    assert!(StatsCfg::from_settings(&s).is_none());
    assert!(
        StatsCfg::from_settings(&settings_of(&json!({"stats": false, "events": true}))).is_none()
    );
}

#[test]
fn a_policy_change_is_reported_once() {
    let cfg = StatsCfg::from_settings(&settings_of(&json!({"stats": true}))).unwrap();
    let mut last = None;
    let mut ch = Map::new();
    assert_eq!(cfg.tick(&ch, 0.0, &mut last), None);
    ch.insert("activity".into(), json!({"index": 46}));
    assert_eq!(
        cfg.tick(&ch, 0.0, &mut last),
        Some((None, Some(Policy::Normalised)))
    );
    assert_eq!(cfg.tick(&ch, 0.0, &mut last), None);
    ch.insert("activity".into(), json!({"index": 46, "closed": true}));
    assert_eq!(
        cfg.tick(&ch, 0.0, &mut last),
        Some((Some(Policy::Normalised), None))
    );
    let n = crucible::stats_note(Some(Policy::Normalised), None, 1, true);
    assert_eq!(n.name, "p8");
    assert_eq!(n.fields["before"], json!("normalised"));
    assert!(!n.fields.contains_key("policy"));
    assert_eq!(
        crucible::stats_purpose(None, Some(Policy::GearOn)),
        "p8: the gear block for the Crucible activity (None -> gear_on)"
    );
}
