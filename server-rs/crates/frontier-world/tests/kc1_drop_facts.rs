//! KC-1 (research/chat/NOTES_KC1.md): the catalog facts the chat's drop lines read from a "loot_grant" event, under prod's settings: every
//! exotic / legendary engram row names its tier as "engram" (engram rows have no "tier"), gear has its "tier", and the items a drop line
//! could name (instanced, tier exotic / legendary) are gear, not stackable materials.

mod common;

use common::*;
use frontier_world::rules::Rules;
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
fn engram_tiers_and_announceable_items_under_prod_settings() {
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
    let cat = &rules.catalog;
    let s = |i: i64, k: &str| {
        cat.item_get(i, k)
            .and_then(Json::as_str)
            .map(str::to_lowercase)
    };
    // the heavy legendary engram of /give (1975) and the exotic heavy engram beside it (1756 + 2 + the second set)
    assert_eq!(s(1975, "engram").as_deref(), Some("legendary"));
    assert_eq!(s(1756 + 2, "engram").as_deref(), Some("exotic"));
    assert_eq!(s(1756 + 2 + 215, "engram").as_deref(), Some("exotic"));
    // gear: Hard Light (exotic), Atheon's Epilogue (legendary)
    assert_eq!(s(2062, "tier").as_deref(), Some("exotic"));
    assert_eq!(s(2202, "tier").as_deref(), Some("legendary"));
    let mut named = Vec::new();
    for (i, it) in &cat.items {
        let tier = it
            .get("tier")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_lowercase();
        if (tier == "exotic" || tier == "legendary")
            && it.get("instanced") != Some(&Json::Bool(false))
        {
            named.push(format!(
                "{i} {} {tier} bucket {:?}",
                it.get("name").and_then(Json::as_str).unwrap_or("?"),
                it.get("bucket")
            ));
        }
    }
    eprintln!(
        "KC-1: {} instanced exotic / legendary items, e.g.:\n{}",
        named.len(),
        named
            .iter()
            .take(400)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(!named.is_empty());
}
