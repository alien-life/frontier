//! Y10 (AUDIT_A1 #8, #11 and the LOW rows NEW SUBCLASS / faction RANK): the handler notices frontier-world now queues, with the
//! Python's texts. SENT TO THE POSTMASTER is compared against the Python's recorded hub in tests/y12_world_parity.rs
//! (y12_postmaster_notice, Y12's staging vectors); NEED <cost> by econ::progression::need_notice's unit test (the Python's branches).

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

fn prod() -> Json {
    let mut doc = read_gz_doc(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/py_vectors_prod.json.gz"
    ));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .unwrap();
    map_paths(&mut doc, &format!("{}/", root.display()));
    doc
}

/// progression_x360 grant_second (:347): the second subclass at level 15+ -> "NEW SUBCLASS: <NAME>", 10 s, after NOTICE_DELAY_S. The
/// Python logged the grant in prod_bounty (Bladedancer, the give of 3,000,000 XP) and prod_missive (Sunsinger); the Rust replay of
/// those scenarios (outs + state equal, parity_prod) now queues the notice once per grant.
#[test]
fn new_subclass_notice_at_the_grant() {
    let doc = prod();
    let settings = doc["settings"].clone();
    let mut counts = std::collections::BTreeMap::new();
    for (name, nid, title) in [
        (
            "prod_bounty",
            "prog_subclass_774",
            "NEW SUBCLASS: BLADEDANCER",
        ),
        (
            "prod_missive",
            "prog_subclass_778",
            "NEW SUBCLASS: SUNSINGER",
        ),
    ] {
        let mut v = doc["vectors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .unwrap()
            .clone();
        let mut cfg = settings.clone();
        for (k, x) in v["scenario"]["cfg"].as_object().unwrap().clone() {
            cfg[k] = x;
        }
        v["scenario"]["cfg"] = cfg;
        assert!(run(&v, &mut counts).is_empty(), "{name} differs");
        let granted = v["result"]["steps"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|s| s["notes"].as_array().cloned().unwrap_or_default())
            .filter(|n| n[0] == "progression" && n[1]["granted"].is_string())
            .count();
        let got: Vec<frontier_instance::Notice> = NOTICES
            .lock()
            .unwrap()
            .iter()
            .filter(|(s, n)| s == name && n.nid.starts_with("prog_subclass_"))
            .map(|(_, n)| n.clone())
            .collect();
        assert_eq!(granted, 1, "{name}: the Python's grants");
        assert_eq!(got.len(), granted, "{name}: {got:?}");
        assert_eq!(got[0].nid, nid);
        assert_eq!(got[0].title, title);
        assert_eq!(
            got[0].sub,
            "Wear it from the Character screen's Subclass slot. It starts fresh."
        );
        assert_eq!(got[0].ttl_s, 10.0);
    }
}

/// econ_income _ranks (:308-311): rank.notice of design/economy/income.json, title "{display} RANK {rank}" with the progression's
/// display name.
#[test]
fn faction_rank_notice_text() {
    let doc = prod();
    let rules = Rules::new(doc["settings"].as_object().unwrap(), &content_root()).expect("rules");
    let inc = rules
        .opts
        .econ
        .income
        .as_ref()
        .expect("econ_income on prod");
    let (nid, title, sub, ttl) = frontier_world::econ::income::rank_notice(inc, 121, 3);
    assert_eq!(nid, "econ_rank");
    assert_eq!(title, "DEAD ORBIT RANK 3");
    assert_eq!(sub, "A Legendary engram (second set) for the rank");
    assert_eq!(ttl, 10.0);
    let (_, title, _, _) = frontier_world::econ::income::rank_notice(inc, 118, 1);
    assert_eq!(title, "QUEEN'S EMISSARY RANK 1");
}
