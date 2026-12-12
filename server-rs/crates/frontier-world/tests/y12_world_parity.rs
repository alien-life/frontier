//! Y12 (AUDIT_A1 PORTED-UNTESTED rows of frontier-world, staging push): the Python WorldServer + XeniaDestiny handler stack under
//! STAGING's composed settings (tests/data/y12_vectors_staging.json.gz: tools/y12_vectors.py inside tools/py_ref_prod.sh, the
//! scenarios run by tools/y12_ref.py = py_ref.run + a recording notice hub + item references resolved at their step) replayed into
//! frontier_world::Session through the shared runner (tests/common: every Out and the state file), plus the notices each scenario
//! queued (Session.notices vs the hub's show() calls) and cosmo_roam's catalog (the P3 items file).
//!
//! Rows: econ_vendor refusal / NEED / component notices; postmaster "first" and "claim"; m4_earth progress ("all" on staging, a
//! list, "story"); cosmo_roam catalog items_roam.json (named, missing -> default path, no key). Results: notes/NOTES_Y12.md.

mod common;

use std::collections::BTreeMap;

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

fn doc() -> (Json, Json) {
    let mut doc = read_gz_doc(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/y12_vectors_staging.json.gz"
    ));
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .expect("repo root");
    map_paths(&mut doc, &format!("{}/", root.display()));
    let settings = doc["settings"].clone();
    (settings, doc)
}

fn with(settings: &Json, overrides: &Json) -> Json {
    let mut cfg = settings.clone();
    if let (Some(c), Some(o)) = (cfg.as_object_mut(), overrides.as_object()) {
        for (k, x) in o {
            c.insert(k.clone(), x.clone());
        }
    }
    cfg
}

/// Runs the scenarios whose name starts with `prefix`: (Out / state differences, notice differences). `nids`: the notice ids compared
/// (a prefix list; empty = all).
fn scenarios(prefix: &str) -> (Vec<String>, Vec<String>) {
    scenarios_nids(prefix, &[])
}

/// The tests of this file share the global NOTICES (keyed by scenario name) and run overlapping scenario sets: one at a time.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn scenarios_nids(prefix: &str, nids: &[&str]) -> (Vec<String>, Vec<String>) {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let keep = |nid: &str| nids.is_empty() || nids.iter().any(|p| nid.starts_with(p));
    let (settings, doc) = doc();
    let mut counts = BTreeMap::new();
    let (mut diffs, mut notice_diffs) = (Vec::new(), Vec::new());
    let mut n = 0;
    for v in doc["vectors"].as_array().cloned().unwrap_or_default() {
        let name = v["name"].as_str().unwrap_or("").to_string();
        if !name.starts_with(prefix) {
            continue;
        }
        n += 1;
        let mut v = v;
        v["scenario"]["cfg"] = with(&settings, &v["scenario"]["cfg"]);
        NOTICES
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|(s, _)| *s != name);
        diffs.extend(run(&v, &mut counts));
        let got: Vec<Json> = NOTICES
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter(|(s, x)| *s == name && keep(&x.nid))
            .map(|(_, x)| serde_json::json!([x.nid, x.title, x.sub]))
            .collect();
        let want: Vec<Json> = v["result"]["notices"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter(|x| keep(x["nid"].as_str().unwrap_or("")))
            .map(|x| serde_json::json!([x["nid"], x["title"], x["sub"]]))
            .collect();
        if got != want {
            notice_diffs.push(format!(
                "{name}: notices\n rust   {}\n python {}",
                serde_json::to_string(&got).unwrap_or_default(),
                serde_json::to_string(&want).unwrap_or_default()
            ));
        }
    }
    assert!(n > 0, "no scenario {prefix}*");
    for (k, (ok, n)) in &counts {
        eprintln!("{prefix} {k:>24}: {ok}/{n}");
    }
    for d in diffs.iter().chain(notice_diffs.iter()).take(12) {
        eprintln!("DIFF {}\n", &d[..d.len().min(3000)]);
    }
    (diffs, notice_diffs)
}

/// econ_vendor (AUDIT_A1 G4 row 635): NEED (Glimmer / Spinmetal subs), NOT AVAILABLE (component, row 24, reserved, claimed, missive),
/// a quest component delivered; the replies, the state and the notices.
#[test]
fn y12_econ_vendor_notices() {
    let (d, n) = scenarios_nids("y12_vendor_notices_", &["econ_"]);
    assert!(d.is_empty(), "{} Out / state differences", d.len());
    assert!(n.is_empty(), "{} notice differences", n.len());
}

/// postmaster "first" + "claim" (AUDIT_A1 G4 rows 648 / 649): the overflow into LOST ITEMS (20) before the vault, the claims (refused
/// while the item's bucket is full, done after a vault move / a sale), the vault refusing bucket 20; and without "first" / "claim".
#[test]
fn y12_postmaster_first_and_claim() {
    let (d, _) = scenarios("y12_postmaster");
    assert!(d.is_empty(), "{} Out / state differences", d.len());
}

/// fr2 gear_notices' "<ITEM>: ATTACK n" on a purchase (fr2_gear_buy): the Python shows it, the Rust does not (AUDIT_A1 lists it
/// MISSING with no visible effect: its class is form "none" on staging). Not one of the 16 rows; kept as an observation.
#[test]
#[ignore = "Y12: differs, see NOTES_Y12 (fr2_gear_buy MISSING, known A1 row, form none on staging)"]
fn y12_fr2_gear_buy_notice() {
    let (_, n) = scenarios_nids("y12_vendor_notices_", &["fr2_"]);
    assert!(n.is_empty(), "{} notice differences", n.len());
}

/// The postmaster's SENT TO THE POSTMASTER notice in the same scenarios (AUDIT_A1 #11, a MISSING row of Y10's, not one of the 16:
/// observed here because the scenario produces it).
#[test]
fn y12_postmaster_notice() {
    let (_, n) = scenarios("y12_postmaster");
    assert!(n.is_empty(), "{} notice differences", n.len());
}

/// m4_earth progress (AUDIT_A1 G3 row 508): unlock flags "all" (staging), a seed list, "story"; m4_complete records (a repeat not
/// recorded), the 105 flags pushes, a second login.
#[test]
fn y12_m4_progress() {
    let (d, n) = scenarios("y12_m4_");
    assert!(d.is_empty(), "{} Out / state differences", d.len());
    assert!(n.is_empty(), "{} notice differences", n.len());
}

/// cosmo_roam catalog (AUDIT_A1 G3 row 483): the P3 items the wrapper adds (p3 true), named file / missing file -> the default
/// scenarios_roam/items_roam.json / no "items" key.
#[test]
fn y12_cosmo_roam_catalog() {
    let (settings, doc) = doc();
    let mut diffs = Vec::new();
    for c in doc["catalogs"].as_array().cloned().unwrap_or_default() {
        let name = c["name"].as_str().unwrap_or("?");
        let cfg = with(&settings, &c["cfg"]);
        let rules = Rules::new(cfg.as_object().unwrap(), &content_root()).expect("rules");
        let got: BTreeMap<String, Json> = rules
            .catalog
            .items
            .iter()
            .filter(|(_, v)| v.get("p3") == Some(&Json::Bool(true)))
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        let want: BTreeMap<String, Json> = c["catalog"]
            .as_object()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        eprintln!("{name}: rust {} python {} p3 items", got.len(), want.len());
        if got.len() != want.len() {
            diffs.push(format!(
                "{name}: rust {} python {} items",
                got.len(),
                want.len()
            ));
        }
        for (k, w) in &want {
            let mut a = got.get(k).cloned().unwrap_or(Json::Null);
            let mut b = w.clone();
            normalise(&mut a);
            normalise(&mut b);
            if a != b {
                diffs.push(format!("{name} item {k}: rust {a} python {b}"));
            }
        }
    }
    for d in diffs.iter().take(10) {
        eprintln!("DIFF {d}");
    }
    assert!(diffs.is_empty(), "{} catalog differences", diffs.len());
}
