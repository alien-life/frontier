//! CG-1 (the user 2026-10-30: "run /give 'admin cloak' to 'testplayer1' on staging"): /give and the admin `give` take a custom item of
//! ws_custom_items_file (destiny_re play/stable/server/custom_items.json, as staging composes it) by `custom:<name>` or its name ("admin
//! cloak"); the gift is delivered as the base row of the receiving character's class (Hunter 938, Titan 1100, Warlock 1262) with the
//! instance tagged `custom`, so the cloak's effects apply; a class without a row keeps the gift owed.

use std::path::{Path, PathBuf};

use frontier_world::gifts::{find_custom, give_item};
use frontier_world::model::{Account, AccountBook};
use frontier_world::rules::{Rules, World};
use frontier_world::session::{Cx, Session};
use serde_json::{json, Map, Value as Json};

fn content_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../destiny_re")
}

fn reference() -> Json {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/y12_g5_give_ref.json"
    );
    serde_json::from_str(&std::fs::read_to_string(p).expect("reference")).expect("json")
}

fn setup(tag: &str) -> Option<(Rules, PathBuf, Json)> {
    let r = reference();
    let arsenal = r["arsenal"].as_str().unwrap();
    let custom = content_root().join("play/stable/server/custom_items.json");
    if !Path::new(arsenal).exists() || !custom.exists() {
        eprintln!("skipped: no {arsenal} or {}", custom.display());
        return None;
    }
    let d = std::env::temp_dir().join(format!("cg1_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let gifts = d.join("chat_gifts_test.json");
    let s: Map<String, Json> = json!({"ws_arsenal_file": arsenal, "ws_custom_items_file": "play/stable/server/custom_items.json",
                                      "xdr_chat_cmd": {"gifts_file": gifts.display().to_string()}})
    .as_object()
    .cloned()
    .unwrap();
    let rules = Rules::new(&s, &content_root()).expect("rules");
    Some((rules, gifts, r["delivers"][0].clone()))
}

/// The receiving account with its character set to `class`.
fn account(case: &Json, class: i64) -> (Account, String, u64) {
    let mut a = case["account_before"].clone();
    let cid = case["cid"].as_u64().unwrap();
    for c in a["characters"].as_array_mut().unwrap() {
        if c["id"].as_u64() == Some(cid) {
            c["class"] = json!(class);
        }
    }
    (
        Account::from_json(&a).expect("account"),
        case["xuid"].as_str().unwrap().to_string(),
        cid,
    )
}

/// (index, item_info) of the character's instances tagged `custom`
fn customs(acc: &Account, cid: u64) -> Vec<(i64, Json)> {
    let c = acc.character(cid).expect("character");
    let s = frontier_world::items::state(c).expect("items");
    let info = s
        .get("item_info")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    frontier_world::items::slots(s)
        .values()
        .filter_map(|e| {
            let i = info.get(&e.iid.to_string())?;
            i.get("custom").map(|_| (e.index, i.clone()))
        })
        .collect()
}

fn deliver(
    rules: &Rules,
    world: &World,
    acc: Account,
    x: &str,
    cid: u64,
    now: f64,
) -> (Account, Vec<Json>, Vec<Json>) {
    let mut account = Some(acc);
    let mut session = Session::new(Some(x.into()), 1);
    session.character = Some(cid);
    let mut cx = Cx {
        rules,
        world,
        now,
        account: &mut account,
        features: &[],
        notes: Vec::new(),
        dirty: false,
    };
    session.gift_tick(&mut cx);
    let logs: Vec<Json> = cx
        .notes
        .iter()
        .filter(|n| n.name == "chat_gift")
        .map(|n| Json::Object(n.fields.clone()))
        .collect();
    let replies: Vec<Json> = std::mem::take(&mut session.publish)
        .into_iter()
        .filter(|(t, _)| t == "chat_reply")
        .map(|(_, v)| v["text"].clone())
        .collect();
    (account.unwrap(), logs, replies)
}

#[test]
fn custom_items_resolve_by_name_and_custom_prefix() {
    let Some((rules, _, _)) = setup("find") else {
        return;
    };
    let c = &rules.opts.econ.custom;
    let want = Some(("admin_cloak".to_string(), "Admin Cloak".to_string()));
    assert_eq!(find_custom(c, "admin cloak"), want);
    assert_eq!(find_custom(c, "Admin Cloak"), want);
    assert_eq!(find_custom(c, "custom:admin_cloak"), want);
    assert_eq!(find_custom(c, " CUSTOM:Admin_Cloak "), want);
    assert_eq!(
        find_custom(c, "admin"),
        None,
        "no prefix match for custom items"
    );
    assert_eq!(find_custom(c, "Alchemist Cast"), None);
}

#[test]
fn the_admin_cloak_is_given_as_the_class_row_with_its_tag() {
    let Some((rules, gifts, case)) = setup("give") else {
        return;
    };
    let world = World::new(AccountBook::in_memory());
    for (class, row) in [(1, 938), (0, 1100), (2, 1262)] {
        let (acc, x, cid) = account(&case, class);
        assert!(customs(&acc, cid).is_empty());
        let (gid, index, name) = give_item(
            &world,
            &rules,
            &x,
            "admin cloak",
            1,
            "0009F10000000009",
            100.0,
        )
        .expect("given");
        assert_eq!((index, name.as_str()), (-1, "Admin Cloak"));
        let ledger: Json = serde_json::from_slice(&std::fs::read(&gifts).unwrap()).unwrap();
        let owed = &ledger["owed"][&x][0];
        assert_eq!(
            (owed["id"].as_str(), owed["custom"].as_str()),
            (Some(gid.as_str()), Some("admin_cloak"))
        );
        let (after, logs, replies) = deliver(&rules, &world, acc, &x, cid, 101.0);
        let got = customs(&after, cid);
        assert_eq!(got.len(), 1, "class {class}: one tagged instance");
        assert_eq!(
            (got[0].0, got[0].1["custom"].as_str()),
            (row, Some("admin_cloak")),
            "class {class}"
        );
        assert_eq!(logs.len(), 1);
        assert_eq!(
            (
                logs[0]["op"].as_str(),
                logs[0]["index"].as_i64(),
                logs[0]["custom"].as_str()
            ),
            (Some("delivered"), Some(row), Some("admin_cloak"))
        );
        assert_eq!(replies[0], json!("You received Admin Cloak (inventory)."));
        assert!(
            replies.iter().any(|r| r
                .as_str()
                .is_some_and(|t| t.ends_with("received Admin Cloak x1."))),
            "the giver is told: {replies:?}"
        );
        // worn, it is the admin cloak: custom_items.worn names it, its level floor 30 applies
        let mut after = after;
        let iid = {
            let c = after.character(cid).unwrap();
            let st = frontier_world::items::state(c).unwrap();
            frontier_world::items::slots(st)
                .values()
                .find(|e| e.index == row)
                .map(|e| e.iid)
                .unwrap()
        };
        let c = after.character_mut(cid).unwrap();
        frontier_world::items::equip_item(c, &rules.catalog, iid, &rules.opts).expect("equip");
        let st = frontier_world::items::state(c).unwrap();
        let worn = frontier_world::econ::custom::worn(st, &rules.opts);
        assert_eq!(
            worn.iter().map(|w| w.2.as_str()).collect::<Vec<_>>(),
            ["admin_cloak"],
            "class {class}"
        );
        assert_eq!(
            frontier_world::econ::custom::merge_level(st, Some(20), &rules.opts),
            Some(30),
            "class {class}"
        );
        let ledger: Json = serde_json::from_slice(&std::fs::read(&gifts).unwrap()).unwrap();
        assert!(
            ledger["owed"].get(&x).is_none(),
            "class {class}: nothing owed after"
        );
        assert_eq!(
            ledger["done"].as_array().unwrap().last().unwrap()["index"],
            json!(row)
        );
    }
}

#[test]
fn a_class_without_a_row_keeps_the_gift_owed_and_bad_names_are_refused() {
    let Some((rules, gifts, case)) = setup("nobase") else {
        return;
    };
    let world = World::new(AccountBook::in_memory());
    let (acc, x, cid) = account(&case, 7);
    give_item(
        &world,
        &rules,
        &x,
        "custom:admin_cloak",
        1,
        "0009F10000000009",
        100.0,
    )
    .expect("given");
    let (after, logs, replies) = deliver(&rules, &world, acc, &x, cid, 101.0);
    assert!(customs(&after, cid).is_empty());
    assert_eq!(logs[0]["op"], "no_base");
    assert_eq!(
        replies,
        [json!(
            "Admin Cloak is waiting: it has no version for this character's class."
        )]
    );
    let ledger: Json = serde_json::from_slice(&std::fs::read(&gifts).unwrap()).unwrap();
    assert_eq!(ledger["owed"][&x][0]["left"], 1);
    assert_eq!(
        give_item(
            &world,
            &rules,
            &x,
            "custom:nope",
            1,
            "0009F10000000009",
            100.0
        )
        .unwrap_err(),
        "No custom item called nope (ws_custom_items_file)."
    );
    // an ordinary item still goes through the catalog
    let (_, index, name) = give_item(
        &world,
        &rules,
        &x,
        "Alchemist Cast",
        1,
        "0009F10000000009",
        100.0,
    )
    .expect("catalog item");
    assert_eq!((index, name.as_str()), (1626, "Alchemist Cast"));
}
