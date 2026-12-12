//! X8 (C-X6b-2): econ_vendor's VB2 "NO ROOM FOR <item>" notice reaches the player (Session.notices -> WorldEvent::notice by the
//! actor): a stack clamp under prod's settings gives the clamp line every time and the notice once per (character, index).

mod common;

use common::*;
use frontier_world::model::AccountBook;
use frontier_world::rules::{Rules, World};
use frontier_world::session::Session;
use serde_json::Value as Json;

fn map_paths(v: &mut Json, root: &str) {
    match v {
        Json::String(s) if s.contains("/rpcs3/") => *s = s.replace("/rpcs3/", root),
        Json::Array(a) => a.iter_mut().for_each(|x| map_paths(x, root)),
        Json::Object(o) => o.values_mut().for_each(|x| map_paths(x, root)),
        _ => {}
    }
}

#[test]
fn stack_clamp_notice_once_per_character_and_item() {
    let doc = read_gz_doc(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/py_vectors_prod.json.gz"
    ));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let mut settings = doc["settings"].clone();
    map_paths(&mut settings, &format!("{}/", root.display()));
    let rules = Rules::new(settings.as_object().unwrap(), &content_root()).expect("rules");
    let v = doc["vectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "prod_x8_m4")
        .unwrap();
    let state = &v["result"]["state"];
    let book = AccountBook::from_document(state).expect("state");
    let world = World::new(book);
    let aid = state["accounts"][0]["account_id"].as_u64().unwrap();
    let cid = state["accounts"][0]["characters"][0]["id"]
        .as_u64()
        .unwrap();
    let mut acc = (*world
        .book
        .accounts()
        .into_iter()
        .find(|a| a.account_id == aid)
        .expect("account"))
    .clone();
    let mut session = Session::new(None, 1);
    let cat = &rules.catalog;
    let b = cat.item_get(899, "bucket").and_then(|v| v.as_i64());
    let mut clamps = 0;
    for _ in 0..12 {
        let mut inv = acc.inventory.clone();
        let c = acc.character_mut(cid).unwrap();
        let (_, note) =
            frontier_world::econ::add_stack(c, &mut inv, cat, 899, 25_000, b, None, &rules.opts)
                .unwrap();
        acc.inventory = inv;
        if note.contains_key("clamped") {
            clamps += 1;
        }
        let notes = session.cap_notices(&world);
        assert_eq!(notes.len(), usize::from(note.contains_key("clamped")));
    }
    assert!(clamps >= 2, "no clamp in 12 x 25,000 Glimmer ({clamps})");
    assert_eq!(session.notices.len(), 1, "once per (character, index)");
    let n = &session.notices[0];
    assert_eq!(n.account_id as u64, aid);
    assert_eq!(n.nid, "econ_cap_899");
    assert_eq!(n.title, "NO ROOM FOR GLIMMER");
    assert!(
        n.sub
            .starts_with("Stacks hold 25,000 each and there is no free slot. "),
        "{}",
        n.sub
    );
    assert_eq!(n.ttl_s, 8.0);
}

/// missive_drop's notice (C-X6b-2): the prod_missive scenario (chance 100) - one "missive_drop" notice per missive the Python gave
/// (its `given` lines), with the Python's DEFAULTS title / sub, class "reward", 7 s.
#[test]
fn missive_drop_notice_per_given_missive() {
    let doc = read_gz_doc(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/py_vectors_prod.json.gz"
    ));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let mut settings = doc["settings"].clone();
    map_paths(&mut settings, &format!("{}/", root.display()));
    let mut v = doc["vectors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "prod_missive")
        .unwrap()
        .clone();
    let mut cfg = settings.clone();
    for (k, x) in v["scenario"]["cfg"].as_object().unwrap().clone() {
        cfg[k] = x;
    }
    v["scenario"]["cfg"] = cfg;
    let mut counts = std::collections::BTreeMap::new();
    assert!(run(&v, &mut counts).is_empty(), "prod_missive differs");
    let given = v["result"]["steps"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["notes"].as_array().cloned().unwrap_or_default())
        .filter(|n| n[0] == "missive_drop" && n[1]["given"].as_i64().is_some())
        .count();
    let got: Vec<frontier_instance::Notice> = NOTICES
        .lock()
        .unwrap()
        .iter()
        .filter(|(s, n)| s == "prod_missive" && n.nid == "missive_drop")
        .map(|(_, n)| n.clone())
        .collect();
    assert!(given >= 1, "the Python gave no missive");
    assert_eq!(got.len(), given);
    for n in got {
        assert_eq!(n.title, "VANGUARD MENTOR MISSIVE");
        assert_eq!(
            n.sub,
            "A rare find. Bring it to Xander 99-40 in the Tower to choose an exotic quest."
        );
        assert_eq!((n.cls.as_deref(), n.ttl_s), (Some("reward"), 7.0));
    }
}

/// C-X6b-4 (X6-6): fr2 engram_kinds under prod's settings - an exotic engram of kind "any" is never legs (fr2 kinds_with_pool: 1.00
/// has no exotic leg armour); the other tiers keep every kind. (parity_prod prod_x8_nightfall3: the third Nightfall's exotic engrams.)
#[test]
fn prod_engram_kinds_exotic_without_legs() {
    let doc = read_gz_doc(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/py_vectors_prod.json.gz"
    ));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    let mut settings = doc["settings"].clone();
    map_paths(&mut settings, &format!("{}/", root.display()));
    let rules = Rules::new(settings.as_object().unwrap(), &content_root()).expect("rules");
    let k = &rules.loot.engram_kinds;
    assert_eq!(k.keys().collect::<Vec<_>>(), vec!["exotic"], "{k:?}");
    assert_eq!(
        k["exotic"],
        [
            "chest",
            "class",
            "gauntlets",
            "heavy",
            "helmet",
            "primary",
            "special"
        ]
    );
}
