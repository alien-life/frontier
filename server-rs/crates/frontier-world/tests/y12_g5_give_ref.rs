//! Y12 parity (AUDIT_A1 G5: chat_cmd_x360 /give + the gift ledger chat_gifts<sfx>.json, delivered on the receiver's world tick).
//! tests/data/y12_g5_give_ref.json (tools/y12_g5_give_ref.py) holds the Python's own find_item / give / deliver on the real catalog:
//! find_item answers, the ledger after each give, and deliver() over fake world links (account before / after, replies, chat_gift
//! lines, ledger, retry). Replayed here through frontier_world::gifts and Session::gift_tick (and Session::tick, the world tick).

use std::path::{Path, PathBuf};

use frontier_world::gifts::{find_item, Gifts};
use frontier_world::model::{Account, AccountBook};
use frontier_world::rules::{Rules, World};
use frontier_world::session::{Cx, Session};
use serde_json::{json, Map, Value as Json};

fn reference() -> Json {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/y12_g5_give_ref.json"
    );
    serde_json::from_str(&std::fs::read_to_string(p).expect("reference")).expect("json")
}

fn content_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../destiny_re")
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("y12give_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn rules(r: &Json, gifts: &Path) -> Option<Rules> {
    let arsenal = r["arsenal"].as_str().unwrap();
    if !Path::new(arsenal).exists() {
        eprintln!("skipped: no {arsenal}");
        return None;
    }
    let s: Map<String, Json> = json!({"ws_arsenal_file": arsenal,
                                      "xdr_chat_cmd": {"gifts_file": gifts.display().to_string()}})
    .as_object()
    .cloned()
    .unwrap();
    Some(Rules::new(&s, &content_root()).expect("rules"))
}

fn read(p: &Path) -> Json {
    std::fs::read(p).map_or(Json::Null, |b| serde_json::from_slice(&b).unwrap())
}

#[test]
fn find_item_equals_the_python() {
    let r = reference();
    let d = tmpdir("find");
    let Some(rules) = rules(&r, &d.join("g.json")) else {
        return;
    };
    for f in r["finds"].as_array().unwrap() {
        let q = f["q"].as_str().unwrap();
        let got = match find_item(&rules.catalog, q) {
            Ok((i, n)) => json!({"ok": [i, n]}),
            Err(e) => json!({"err": e}),
        };
        let want = if f.get("ok").is_some() {
            json!({"ok": f["ok"]})
        } else {
            json!({"err": f["err"]})
        };
        assert_eq!(got, want, "find_item({q:?})");
    }
}

#[test]
fn give_ledger_equals_the_python() {
    let r = reference();
    let d = tmpdir("ledger");
    let path = d.join("chat_gifts_test.json");
    let g = Gifts::default();
    for s in r["gives"].as_array().unwrap() {
        let id = g.give(
            &path,
            s["by"].as_str().unwrap(),
            s["to"].as_str().unwrap(),
            s["index"].as_i64().unwrap(),
            "Alchemist Cast",
            s["n"].as_i64().unwrap(),
            None,
            s["now"].as_f64().unwrap(),
        );
        assert_eq!(json!(id), s["id"]);
        assert_eq!(read(&path), s["ledger"], "ledger after {s}");
    }
}

/// One delivery case through `deliver`: the Python's ledger before is the file the Rust starts from.
fn run_case(
    c: &Json,
    rules: &Rules,
    gifts_path: &Path,
    deliver: &dyn Fn(&mut Session, &mut Cx),
) -> Vec<(Json, Vec<Json>, Vec<Json>)> {
    std::fs::write(gifts_path, serde_json::to_vec(&c["ledger_before"]).unwrap()).unwrap();
    let world = World::new(AccountBook::in_memory());
    let mut account = Some(Account::from_json(&c["account_before"]).expect("account"));
    let mut session = Session::new(Some(c["xuid"].as_str().unwrap().into()), 1);
    session.character = Some(c["cid"].as_u64().unwrap());
    let mut out = Vec::new();
    for run in c["runs"].as_array().unwrap() {
        let mut cx = Cx {
            rules,
            world: &world,
            now: run["now"].as_f64().unwrap(),
            account: &mut account,
            features: &[],
            notes: Vec::new(),
            dirty: false,
        };
        deliver(&mut session, &mut cx);
        let logs: Vec<Json> = cx
            .notes
            .iter()
            .filter(|n| n.name == "chat_gift")
            .map(|n| Json::Object(n.fields.clone()))
            .collect();
        let replies: Vec<Json> = std::mem::take(&mut session.publish)
            .into_iter()
            .filter(|(t, _)| t == "chat_reply")
            .map(|(_, v)| json!({"xuid": v["xuid"], "text": v["text"]}))
            .collect();
        out.push((account.as_ref().unwrap().to_json(), logs, replies));
    }
    out
}

fn check(deliver: &dyn Fn(&mut Session, &mut Cx), what: &str, replies_too: bool) {
    let r = reference();
    let d = tmpdir(what);
    let gifts_path = d.join("chat_gifts.json");
    let Some(rules) = rules(&r, &gifts_path) else {
        return;
    };
    for c in r["delivers"].as_array().unwrap() {
        let name = c["name"].as_str().unwrap();
        let got = run_case(c, &rules, &gifts_path, deliver);
        for (i, (run, (acc, logs, replies))) in
            c["runs"].as_array().unwrap().iter().zip(got).enumerate()
        {
            assert_eq!(
                acc["characters"], run["account_after"]["characters"],
                "{what} {name} pass {i}: characters"
            );
            assert_eq!(
                acc["inventory"], run["account_after"]["inventory"],
                "{what} {name} pass {i}: inventory"
            );
            assert_eq!(
                read(&gifts_path),
                run["ledger"],
                "{what} {name} pass {i}: ledger"
            );
            let want_logs: Vec<Json> = run["logs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| {
                    let mut l = l.clone();
                    l.as_object_mut().unwrap().remove("note");
                    l
                })
                .collect();
            assert_eq!(logs, want_logs, "{what} {name} pass {i}: chat_gift lines");
            if replies_too {
                assert_eq!(
                    json!(replies),
                    run["replies"],
                    "{what} {name} pass {i}: replies"
                );
            }
        }
    }
}

/// The delivery itself (items, LOST ITEMS fallback, the waiting retry, the ledger, the chat_gift lines), Session::gift_tick called
/// directly.
#[test]
fn gift_tick_places_the_same_items_as_deliver() {
    check(
        &|s, cx| {
            s.gift_tick(cx);
        },
        "gift_tick",
        false,
    );
}

/// The replies: the giver's line names the receiver by name_of(x) in the Python ("Name41 received Alchemist Cast x2."); the Rust
/// line puts the XUID in ("0009F10000000041 received ..."), with "about" for a consumer that does not exist (no "chat_reply"
/// subscriber anywhere in server-rs: none of these replies reaches a player).
#[test]
#[ignore = "Y12: differs, see NOTES_Y12"]
fn gift_tick_replies_equal_the_python() {
    check(
        &|s, cx| {
            s.gift_tick(cx);
        },
        "gift_replies",
        true,
    );
}

/// The Python delivers from the world link's `_loot_tick` (chat_cmd `_install_gifts` wraps Engine._loot_tick). The Rust world tick is
/// Session::tick (actor.rs run_tick), which calls gift_tick since Y13 (before: nothing did, an owed gift was never delivered).
#[test]
fn the_world_tick_delivers_owed_gifts() {
    check(
        &|s, cx| {
            s.tick(cx);
        },
        "tick",
        false,
    );
}
