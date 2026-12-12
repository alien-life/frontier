//! X6-2: raid_first_x360 against the Python (tests/x6/raid_first_reference.json, written by tests/x6/dump_raid_first_reference.py
//! from the handler itself: config, record_path, the award / mark / reload sequence with the record file after each step, and the
//! delivery's grant on the real catalog with the account before / after).

use std::path::{Path, PathBuf};

use frontier_world::model::Account;
use frontier_world::raid_first::{self, RaidFirst, RaidFirstCfg};
use frontier_world::rules::Rules;
use serde_json::{json, Map, Value as Json};

fn reference() -> Json {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/x6/raid_first_reference.json"
    ))
    .expect("reference file");
    serde_json::from_str(&text).expect("json")
}

fn content_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../destiny_re")
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("x6rf_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The Python's temp directory in its texts -> ours.
fn retarget(v: &Json, from: &str, to: &str) -> Json {
    serde_json::from_str(&v.to_string().replace(from, to)).unwrap()
}

fn obj(v: Json) -> Map<String, Json> {
    v.as_object().cloned().unwrap()
}

#[test]
fn config_and_record_path_equal_the_python() {
    let r = reference();
    for c in r["configs"].as_array().unwrap() {
        let mut s = Map::new();
        if !c["raw"].is_null() {
            s.insert("xdr_raid_first".into(), c["raw"].clone());
        }
        let got = RaidFirstCfg::from_settings(&s);
        assert_eq!(
            got.as_ref()
                .map(|g| Json::Object(g.raw.clone()))
                .unwrap_or(Json::Null),
            c["cfg"],
            "{c}"
        );
    }
    let base =
        RaidFirstCfg::from_settings(&obj(json!({"xdr_raid_first": {"enabled": true}}))).unwrap();
    let default = PathBuf::from(r["default_file"].as_str().unwrap());
    for p in r["paths"].as_array().unwrap() {
        let mut c = base.clone();
        c.state_file = p["state_file"].as_str().map(str::to_string);
        let got = raid_first::record_path(&c, p["settings"].as_object().unwrap(), Some(&default));
        assert_eq!(
            json!(got.map(|g| g.display().to_string())),
            p["path"],
            "{p}"
        );
    }
}

#[test]
fn award_mark_reload_equal_the_python() {
    let r = reference();
    let steps = r["steps"].as_array().unwrap();
    // the Python's temp directory, from its first written record path
    let py_rec = steps
        .iter()
        .flat_map(|s| s["logs"].as_array().cloned().unwrap_or_default())
        .find_map(|l| l["record"].as_str().map(str::to_string))
        .expect("a record path");
    let py_dir = Path::new(&py_rec).parent().unwrap().display().to_string();
    let dir = tmpdir("seq");
    let ours = dir.display().to_string();
    let acc = dir.join("accounts_test.json");
    let settings = obj(
        json!({"xdr_raid_first": {"enabled": true, "item": 1626, "raids": ["CHAMBER OF FLIES"]},
                              "ws_state_file": acc.display().to_string()}),
    );
    let rf = RaidFirst::new();
    let lines = rf.configure(&settings, None);
    assert_eq!(lines.len(), 1, "the installed line");
    let path = dir.join("raid_first_test.json");
    let read = |p: &Path| -> Json {
        std::fs::read(p).map_or(Json::Null, |b| serde_json::from_slice(&b).unwrap())
    };
    let mut compared = 0;
    for s in steps {
        let s = retarget(s, &py_dir, &ours);
        match s["op"].as_str().unwrap() {
            "award" => {
                let (ids, lines) = rf.award(&s["event"], s["now"].as_f64().unwrap());
                assert_eq!(json!(ids), s["ids"], "{s}");
                assert_eq!(json!(rf.owed()), s["owed"], "{s}");
                assert_eq!(read(&path), s["record"], "{s}");
                let lines: Vec<Json> = lines.into_iter().map(Json::Object).collect();
                assert_eq!(Json::Array(lines), s["logs"], "{s}");
            }
            "mark" => {
                let cid = s["cid"].as_i64().unwrap();
                let (w, err) = rf.mark_delivered(
                    cid,
                    "CHAMBER OF FLIES",
                    s["into"].as_str().unwrap(),
                    s["now"].as_f64().unwrap(),
                );
                assert!(err.is_none());
                assert_eq!(json!(w), s["written"], "{s}");
                assert_eq!(json!(rf.owed()), s["owed"], "{s}");
                assert_eq!(read(&path), s["record"], "{s}");
            }
            "reload" => {
                let fresh = RaidFirst::new();
                fresh.configure(&settings, None);
                let owed: Map<String, Json> = fresh
                    .owed()
                    .into_iter()
                    .map(|c| (c.to_string(), json!("CHAMBER OF FLIES")))
                    .collect();
                assert_eq!(Json::Object(owed), s["owed"], "{s}");
                for raid in s["memory"].as_array().unwrap() {
                    assert!(fresh.memory(raid.as_str().unwrap()).is_some());
                }
            }
            op @ ("award_bad" | "award_bad2") => {
                let bad = dir.join("raid_first_bad.json");
                std::fs::write(
                    &bad,
                    if op == "award_bad" {
                        "{not json"
                    } else {
                        r#"{"raids": []}"#
                    },
                )
                .unwrap();
                let one = RaidFirst::new();
                one.configure(
                    &obj(json!({"xdr_raid_first": {"enabled": true, "state_file": bad.display().to_string()}})),
                    None,
                );
                let (ids, lines) = one.award(&json!({"raid": "X", "character_ids": [5]}), 0.0);
                assert_eq!(json!(ids), s["ids"]);
                let (got, want) = (
                    lines[0]["error"].as_str().unwrap(),
                    s["logs"][0]["error"].as_str().unwrap(),
                );
                // (the decoder's own message differs: serde_json vs json.JSONDecodeError; the frame is the Python's)
                let head = |t: &str| t.split(" (").next().unwrap().to_string();
                assert_eq!(head(got), head(want));
                assert!(got.ends_with("): nothing given"));
                assert_eq!(
                    want.contains("ValueError"),
                    got.contains("ValueError"),
                    "{got} / {want}"
                );
            }
            other => panic!("op {other}"),
        }
        compared += 1;
    }
    assert_eq!(compared, steps.len());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn delivery_grant_equals_the_python() {
    let r = reference();
    let settings = obj(json!({"ws_arsenal_file": r["settings"]["ws_arsenal_file"]}));
    let rules = Rules::new(&settings, &content_root()).expect("rules");
    for d in r["delivers"].as_array().unwrap() {
        let cid = d["cid"].as_u64().unwrap();
        let acc = Account::from_json(&d["account_before"]).expect("account");
        let mut c = acc.character(cid).cloned().expect("character");
        let mut inv = acc.inventory.clone();
        let got = raid_first::grant(&mut c, &mut inv, &rules.catalog, &rules.opts, 1626, 20);
        let log = &d["logs"][0];
        match got {
            Ok((_ch, into, _note)) => {
                assert_eq!(log["delivered"], json!(true), "{d}");
                assert_eq!(json!(into), log["into"]);
                let mut after = acc.clone();
                after.inventory = inv;
                *after.character_mut(cid).unwrap() = c;
                let a = after.to_json();
                assert_eq!(
                    a["characters"], d["account_after"]["characters"],
                    "characters of {cid}"
                );
                assert_eq!(
                    a["inventory"], d["account_after"]["inventory"],
                    "inventory of {cid}"
                );
            }
            Err((why, retry)) => {
                assert!(retry);
                assert_eq!(log["delivered"], json!(false));
                // (the bucket's name in the BucketFull text is the Python's only: gear::add_item_core leaves it out, log text only)
                let plain = |t: &str| {
                    let mut out = String::new();
                    for part in t.split(" (") {
                        if out.is_empty() {
                            out.push_str(part);
                        } else {
                            out.push_str(" (");
                            out.push_str(part.find(", slots").map_or(part, |i| &part[i + 2..]));
                        }
                    }
                    out
                };
                assert_eq!(plain(&why), plain(log["why"].as_str().unwrap()));
                let rf = RaidFirst::new();
                rf.configure(&obj(json!({"xdr_raid_first": {"enabled": true}})), None);
                let l = rf.retry_later(cid as i64, "CHAMBER OF FLIES", &why, 1000.0);
                assert_eq!(l["retry_s"], log["retry_s"]);
            }
        }
    }
}

#[test]
fn utc_text_is_strftime() {
    assert_eq!(raid_first::utc_text(0.0), "1970-01-01T00:00:00Z");
    assert_eq!(raid_first::utc_text(1791135523.75), "2026-10-04T17:38:43Z");
    assert_eq!(raid_first::utc_text(951782400.0), "2000-02-29T00:00:00Z");
}
