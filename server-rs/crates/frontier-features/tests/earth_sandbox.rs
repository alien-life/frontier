//! m4_earth_x360's "sandbox" overlay (X3-2): `ah_sandbox_file` with the Earth sandbox and `xdr_earth_sandbox_extra` laid over
//! it, through ContentStore::load_settings exactly as the host calls it, against the Python's merge_sandbox
//! (fixtures/earth_sandbox_reference.json, made by fixtures/dump_earth_sandbox_reference.py): every scenario section and
//! merged table equal (FNV-1a 64 of the compact sorted JSON).

use std::path::PathBuf;

use frontier_features::content::{earth_sandbox_paths, sandbox_key, EARTH_SANDBOX_DEFAULT};
use frontier_features::ContentStore;
use serde_json::{json, Map, Value};

fn fnv(v: &Value) -> String {
    let text = serde_json::to_string(v).unwrap();
    let mut x: u64 = 0xCBF2_9CE4_8422_2325;
    for b in text.as_bytes() {
        x = (x ^ *b as u64).wrapping_mul(0x0100_0000_01B3);
    }
    format!("{x:016x}")
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn settings(extra: &[&str]) -> Map<String, Value> {
    let extra: Vec<String> = extra
        .iter()
        .map(|p| format!("/rpcs3/XeniaDestiny/server/{p}"))
        .collect();
    json!({"ah_sandbox_file": "play/sandbox_patrol.json", "xdr_earth_overlay": ["scenarios", "sandbox", "progress"],
           "xdr_earth_sandbox_extra": extra})
    .as_object()
    .unwrap()
    .clone()
}

/// the server's rule (frontier-host Content::resolve with the destiny_re root) plus the bubblewrap's /rpcs3 = the repo root
fn resolve(p: &str) -> PathBuf {
    match p.strip_prefix("/rpcs3/") {
        Some(rest) => root().join(rest),
        None if p.starts_with('/') => PathBuf::from(p),
        None => root().join("destiny_re").join(p),
    }
}

#[test]
fn overlay_equals_the_python_merge() {
    if !root().join("destiny_re/play/sandbox_patrol.json").exists() {
        eprintln!("skipped: destiny_re not here");
        return;
    }
    let refs: Value = serde_json::from_slice(
        &std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/earth_sandbox_reference.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let extra: Vec<&str> = refs["extra"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    let s = settings(&extra);
    let mut st = ContentStore::new();
    st.load_settings(&s, &resolve);
    assert!(st.problems.is_empty(), "{:?}", st.problems);
    let key = sandbox_key(&s).unwrap();
    assert!(key.starts_with("play/sandbox_patrol.json+"));
    let sd = st.sandbox(&key).expect("merged document");
    let scen = sd.doc["scenarios"].as_object().unwrap();
    let want = refs["scenarios"].as_object().unwrap();
    assert_eq!(
        scen.keys().collect::<Vec<_>>(),
        want.keys().collect::<Vec<_>>()
    );
    let mut differ = Vec::new();
    for (k, h) in want {
        if fnv(&scen[k]) != h.as_str().unwrap() {
            differ.push(k.clone());
        }
    }
    for (k, h) in refs["tables"].as_object().unwrap() {
        if fnv(sd.doc.get(k).unwrap_or(&Value::Null)) != h.as_str().unwrap() {
            differ.push(format!("table {k}"));
        }
    }
    assert!(differ.is_empty(), "differ: {differ:?}");
    // the base document stays as it was, under its own key
    let base = st.sandbox("play/sandbox_patrol.json").unwrap();
    assert!(base.doc["scenarios"].as_object().unwrap().len() < scen.len());
}

#[test]
fn overlay_paths_and_keys() {
    let mut s = settings(&["a.json", "b.json"]);
    assert_eq!(
        earth_sandbox_paths(&s),
        vec![
            EARTH_SANDBOX_DEFAULT.to_string(),
            "/rpcs3/XeniaDestiny/server/a.json".into(),
            "/rpcs3/XeniaDestiny/server/b.json".into()
        ]
    );
    s.insert("xdr_earth_overlay".into(), json!(["scenarios"]));
    assert!(earth_sandbox_paths(&s).is_empty());
    assert_eq!(sandbox_key(&s).as_deref(), Some("play/sandbox_patrol.json"));
    s.remove("ah_sandbox_file");
    assert_eq!(sandbox_key(&s), None);
}

#[test]
fn a_missing_overlay_file_keeps_the_base_document() {
    if !root().join("destiny_re/play/sandbox_patrol.json").exists() {
        return;
    }
    let s = settings(&["no_such_file.json"]);
    let mut st = ContentStore::new();
    st.load_settings(&s, &resolve);
    let key = sandbox_key(&s).unwrap();
    assert!(st
        .problems
        .get(&key)
        .is_some_and(|p| p.contains("no_such_file")));
    let base = st.sandbox("play/sandbox_patrol.json").unwrap();
    assert_eq!(st.sandbox(&key).unwrap().doc, base.doc);
}

/// X3-4: the section hooks (cosmo_roam extras / squad_respawn / area_tasks, cosmo_objects sandbox_rows / instance_fill,
/// cosmo_light breach_lights) over the Earth-merged document with prod's settings: every section equal to the Python's
/// sandbox.scenario_section with the handlers installed in prod's order (fixtures/dump_section_hooks_reference.py).
#[test]
fn section_hooks_equal_the_python() {
    if !root().join("destiny_re/play/sandbox_patrol.json").exists() {
        eprintln!("skipped: destiny_re not here");
        return;
    }
    let refs: Value = serde_json::from_slice(
        &std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/section_hooks_reference.json"
        ))
        .unwrap(),
    )
    .unwrap();
    let s = refs["settings"].as_object().unwrap().clone();
    let mut st = ContentStore::new();
    st.load_settings(&s, &resolve);
    assert!(st.problems.is_empty(), "{:?}", st.problems);
    let key = sandbox_key(&s).unwrap();
    assert!(key.contains('#'), "{key}");
    let sd = st.sandbox(&key).expect("document with hooks");
    let mut differ = Vec::new();
    let sections = refs["sections"].as_object().unwrap();
    for (name, h) in sections {
        let sec = frontier_features::sandbox::scenario_section(&sd.doc, name);
        if fnv(&Value::Object(sec)) != h.as_str().unwrap() {
            differ.push(name.clone());
        }
    }
    assert!(
        differ.is_empty(),
        "{} of {} differ: {differ:?}",
        differ.len(),
        sections.len()
    );
    // the hooks do change sections (the same document without them differs)
    let mut plain = sd.doc.clone();
    plain
        .as_object_mut()
        .unwrap()
        .remove(frontier_features::sandbox::COSMO_MARK);
    let changed: Vec<&String> = sections
        .keys()
        .filter(|n| {
            frontier_features::sandbox::scenario_section(&plain, n)
                != frontier_features::sandbox::scenario_section(&sd.doc, n)
        })
        .collect();
    eprintln!("sections the hooks change: {changed:?}");
    assert!(changed.len() >= 5, "{changed:?}");
}
