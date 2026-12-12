//! DROP1 parity (research/playtest/pt_20261104/NOTES_DROP1.md): worldserver `_drop_fallback_tick`, the drops nobody picked up within
//! ws_loot_drop_fallback seconds go into the inventory. tests/data/drop1_fallback_ref.json (tools/drop1_fallback_ref.py) holds the
//! Python's own tick on the real catalog with a fixed clock: per case and pass the account after and the ws_item lines. Replayed here
//! through Session::drop_fallback_tick (and Session::drop_fallback_due, what the player actor arms its wake with).

use std::path::{Path, PathBuf};

use frontier_world::model::{Account, AccountBook};
use frontier_world::rules::{Rules, World};
use frontier_world::session::{Cx, Session};
use serde_json::{json, Map, Value as Json};

fn reference() -> Json {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/drop1_fallback_ref.json"
    );
    serde_json::from_str(&std::fs::read_to_string(p).expect("reference")).expect("json")
}

fn content_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../destiny_re")
}

fn rules(arsenal: &str, cfg: &Json) -> Option<Rules> {
    if !Path::new(arsenal).exists() {
        eprintln!("skipped: no {arsenal}");
        return None;
    }
    let mut s: Map<String, Json> = json!({ "ws_arsenal_file": arsenal })
        .as_object()
        .cloned()
        .unwrap();
    if let Some(m) = cfg.as_object() {
        for (k, v) in m {
            s.insert(k.clone(), v.clone());
        }
    }
    Some(Rules::new(&s, &content_root()).expect("rules"))
}

/// The fields of a ws_item line both servers write (a None of the Python's is a key the Rust leaves out).
fn line(v: &Json) -> Json {
    let mut out = Map::new();
    for k in [
        "request",
        "done",
        "index",
        "after_s",
        "character_id",
        "slot",
        "instance_id",
        "kept_in_world",
        "reason",
        "entry",
    ] {
        if let Some(x) = v.get(k).filter(|x| !x.is_null()) {
            out.insert(k.into(), x.clone());
        }
    }
    // a full bucket's text differs (the Python names the bucket, "bucket 3 (special weapons, slots 93-102) is full: ..."; the Rust
    // add_item's message leaves the name out, as on a 601): only that it was full is compared
    if let Some(r) = out.get("reason").and_then(Json::as_str) {
        if r.contains("is full") {
            out.insert("reason".into(), json!("<bucket full>"));
        }
    }
    Json::Object(out)
}

/// The paths where two documents differ (Rust, Python).
fn diff(a: &Json, b: &Json, path: &str, out: &mut Vec<String>) {
    match (a, b) {
        (Json::Object(x), Json::Object(y)) => {
            for k in x.keys().chain(y.keys().filter(|k| !x.contains_key(*k))) {
                let p = format!("{path}.{k}");
                match (x.get(k), y.get(k)) {
                    (Some(u), Some(v)) => diff(u, v, &p, out),
                    (u, v) => out.push(format!("{p}: rust {u:?} python {v:?}")),
                }
            }
        }
        (Json::Array(x), Json::Array(y)) if x.len() == y.len() => {
            for (n, (u, v)) in x.iter().zip(y).enumerate() {
                diff(u, v, &format!("{path}[{n}]"), out);
            }
        }
        _ if a != b => out.push(format!("{path}: rust {a} python {b}")),
        _ => {}
    }
}

#[test]
fn drop_fallback_equals_the_python() {
    let r = reference();
    let arsenal = r["arsenal"].as_str().unwrap();
    let mut checked = 0;
    for c in r["cases"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let Some(rules) = rules(arsenal, &c["cfg"]) else {
            return;
        };
        let world = World::new(AccountBook::in_memory());
        let mut account = Some(Account::from_json(&c["account_before"]).expect("account"));
        let mut session = Session::new(Some(c["xuid"].as_str().unwrap().into()), 1);
        session.character = Some(c["cid"].as_u64().unwrap());
        for (i, run) in c["runs"].as_array().unwrap().iter().enumerate() {
            let now = run["now"].as_f64().unwrap();
            let mut cx = Cx {
                rules: &rules,
                world: &world,
                now,
                account: &mut account,
                features: &[],
                notes: Vec::new(),
                dirty: false,
            };
            let outs = session.drop_fallback_tick(&mut cx);
            assert_eq!(
                outs.len() as u64,
                run["outs"].as_u64().unwrap(),
                "{name} pass {i}: outs"
            );
            let got: Vec<Json> = cx
                .notes
                .iter()
                .filter(|n| n.name == "ws_item")
                .map(|n| line(&Json::Object(n.fields.clone())))
                .collect();
            let want: Vec<Json> = run["logs"].as_array().unwrap().iter().map(line).collect();
            assert_eq!(got, want, "{name} pass {i}: ws_item lines");
            let mut d = Vec::new();
            diff(
                &account.as_ref().unwrap().to_json(),
                &run["account_after"],
                "",
                &mut d,
            );
            assert!(
                d.is_empty(),
                "{name} pass {i}: the account after differs: {d:#?}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 7);
}

/// What arm_drop_wake schedules from: the soonest drop the fall-back still has to deliver, in seconds from now.
#[test]
fn drop_fallback_due_follows_the_age_and_the_marks() {
    let r = reference();
    let arsenal = r["arsenal"].as_str().unwrap();
    let case = |n: &str| {
        r["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == n)
            .unwrap()
            .clone()
    };
    let due = |c: &Json, account: &Json, now: f64| {
        let rules = rules(arsenal, &c["cfg"])?;
        let account = Account::from_json(account).expect("account");
        let mut s = Session::new(Some(c["xuid"].as_str().unwrap().into()), 1);
        s.character = Some(c["cid"].as_u64().unwrap());
        s.drop_fallback_due(&rules, Some(&account), now)
    };
    let young = case("young_then_due");
    let t0 = young["runs"][0]["now"].as_f64().unwrap();
    if !Path::new(arsenal).exists() {
        return;
    }
    // added 30 s before the first pass: due in 30 s
    let d = due(&young, &young["account_before"], t0).expect("a drop waits");
    assert!((d - 30.0).abs() < 1e-6, "{d}");
    // past the limit: due now
    assert_eq!(due(&young, &young["account_before"], t0 + 100.0), Some(0.0));
    // delivered: nothing waits
    assert_eq!(
        due(&young, &young["runs"][1]["account_after"], t0 + 31.0),
        None
    );
    // kept in the world with fallback_failed: not armed again
    let full = case("full");
    assert_eq!(
        due(&full, &full["runs"][0]["account_after"], t0 + 5.0),
        None
    );
    // the setting is null: off
    let off = case("off");
    assert_eq!(due(&off, &off["account_before"], t0), None);
}

/// A backlog (the drops the port left behind: up to 45 on one character, 2026-11-03) goes out DROP_FALLBACK_PER_TICK per tick, oldest
/// entry numbers first, until none is left; then nothing waits.
#[test]
fn a_backlog_goes_out_a_few_per_tick() {
    let r = reference();
    let arsenal = r["arsenal"].as_str().unwrap();
    let c = r["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "young_then_due")
        .unwrap()
        .clone();
    let Some(rules) = rules(arsenal, &c["cfg"]) else {
        return;
    };
    let mut doc = c["account_before"].clone();
    let pl = &mut doc["characters"][0]["items"]["pending_loot"];
    let one = pl["0"].clone();
    let n = 2 * frontier_world::session::DROP_FALLBACK_PER_TICK + 3;
    let mut all = Map::new();
    for i in 0..n {
        let mut e = one.clone();
        e["index"] = json!(if i % 2 == 0 { 1983 } else { 1979 });
        e["nonce_serial"] = json!(800_000 + i);
        e["t"] = json!(1_000.0 + i as f64);
        all.insert(i.to_string(), e);
    }
    *pl = Json::Object(all);
    let world = World::new(AccountBook::in_memory());
    let mut account = Some(Account::from_json(&doc).expect("account"));
    let mut session = Session::new(Some(c["xuid"].as_str().unwrap().into()), 1);
    let cid = c["cid"].as_u64().unwrap();
    session.character = Some(cid);
    let left = |a: &Option<Account>| {
        frontier_world::items::pending_loot(a.as_ref().unwrap().character(cid).unwrap()).len()
    };
    let mut delivered = Vec::new();
    for pass in 0..4 {
        let mut cx = Cx {
            rules: &rules,
            world: &world,
            now: 1_793_825_963.25 + pass as f64,
            account: &mut account,
            features: &[],
            notes: Vec::new(),
            dirty: false,
        };
        session.drop_fallback_tick(&mut cx);
        let done = cx
            .notes
            .iter()
            .filter(|n| n.name == "ws_item" && n.fields.get("done") == Some(&json!(true)))
            .count();
        delivered.push(done);
    }
    let per = frontier_world::session::DROP_FALLBACK_PER_TICK;
    // the special bucket holds 10: the 11th exotic engram does not fit (fallback_failed), the primaries all do
    assert_eq!(delivered[0], per, "{delivered:?}");
    assert_eq!(delivered[1], per, "{delivered:?}");
    assert!(delivered[2] <= 3 && delivered[3] == 0, "{delivered:?}");
    assert!(left(&account) <= n - 2 * per, "{}", left(&account));
    assert_eq!(
        session.drop_fallback_due(&rules, account.as_ref(), 1_793_825_970.0),
        None,
        "nothing left to deliver"
    );
}
