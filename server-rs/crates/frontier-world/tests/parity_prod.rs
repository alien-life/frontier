//! X2: state-transition parity with the Python WorldServer under PROD's settings and handler stack
//! (tests/data/py_vectors_prod.json.gz: tools/gen_vectors_prod.py inside tools/py_ref_prod.sh). The file holds the bap-gateway
//! rule's settings of the prod composition once (paths under /rpcs3 = the repo) and scenarios with what worldserver.Engine plus the
//! XeniaDestiny handlers answered. The same inputs drive frontier_world::Session with the ported features; every Out and the state
//! file must be equal.

mod common;

use std::collections::BTreeMap;

use common::*;
use serde_json::Value as Json;

/// /rpcs3/... (the container view the composition names) -> this checkout.
fn map_paths(v: &mut Json, root: &str) {
    match v {
        Json::String(s) if s.contains("/rpcs3/") => *s = s.replace("/rpcs3/", root),
        Json::Array(a) => a.iter_mut().for_each(|x| map_paths(x, root)),
        Json::Object(o) => o.values_mut().for_each(|x| map_paths(x, root)),
        _ => {}
    }
}

pub fn prod_vectors() -> (Json, Vec<Json>) {
    let doc = read_gz_doc(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/py_vectors_prod.json.gz"
    ));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .expect("repo root");
    let mut settings = doc["settings"].clone();
    map_paths(&mut settings, &format!("{}/", root.display()));
    let vectors = doc["vectors"].as_array().cloned().unwrap_or_default();
    (settings, vectors)
}

#[test]
fn python_prod_scenarios() {
    let (settings, vectors) = prod_vectors();
    let mut counts = BTreeMap::new();
    let mut all = Vec::new();
    let only = std::env::var("PARITY_ONLY").ok();
    for mut v in vectors {
        if only
            .as_deref()
            .is_some_and(|o| v["name"].as_str() != Some(o))
        {
            continue;
        }
        let mut cfg = settings.clone();
        if let (Some(c), Some(o)) = (cfg.as_object_mut(), v["scenario"]["cfg"].as_object()) {
            for (k, x) in o {
                c.insert(k.clone(), x.clone());
            }
        }
        v["scenario"]["cfg"] = cfg;
        all.extend(run(&v, &mut counts));
    }
    for (k, (ok, n)) in &counts {
        eprintln!("{k:>24}: {ok}/{n}");
    }
    for d in all.iter().take(12) {
        eprintln!("DIFF {}\n", &d[..d.len().min(3000)]);
    }
    assert!(all.is_empty(), "{} differences", all.len());
}
