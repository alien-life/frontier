//! LAIR-4 (prod 2026-10-29 19:02-19:13Z, NOTES_LAIR4.md): activityhost._cfg laid `sandbox.ah_overrides` - the sandbox section's
//! time of day and trigger arming - over every launch's settings; the Rust server never applied it. With prod's sandbox the
//! Devils' Lair (cosmo_portal_1, rows 229 / 230 / Nightfall 10-12) arms its player triggers in bubbles 2 / 19 / 20 / 21 only
//! through it: on Rust the Refinery's 3C3EC728/29/42-47 stayed "reset, no body", the consoles reported none of them, and
//! lr_o1_done / lr_xx45 / lr_hack_start waited for their 400 / 400 / 640 s fall-backs (the players saw a shut gate and no enemies).
//! Omnigul's Will (cosmo_portal_2) and the Vault (venus_raid_1) arm through it too.
//!
//! fixtures/sandbox_overrides_reference.json is made by fixtures/dump_sandbox_overrides_reference.py: the Python's ah_overrides of
//! every section of prod's composed sandbox document.

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::*;
use frontier_features::content::sandbox_key;
use frontier_features::{sandbox_overrides, ContentStore, FeatureCtx, SlotList};
use frontier_instance::*;
use serde_json::{json, Map, Value};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

/// the server's rule (frontier-host Content::resolve with the destiny_re root) plus the bubblewrap's /rpcs3 = the repo root
fn resolve(p: &str) -> PathBuf {
    match p.strip_prefix("/rpcs3/") {
        Some(rest) => root().join(rest),
        None if p.starts_with('/') => PathBuf::from(p),
        None => root().join("destiny_re").join(p),
    }
}

fn reference() -> Option<Value> {
    if !root().join("destiny_re/play/sandbox_patrol.json").exists() {
        eprintln!("skipped: destiny_re not here");
        return None;
    }
    Some(
        serde_json::from_slice(
            &std::fs::read(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/sandbox_overrides_reference.json"
            ))
            .unwrap(),
        )
        .unwrap(),
    )
}

/// prod's sandbox settings (the reference's) with `extra` laid over them, and the content store they load
fn prod_content(refs: &Value, extra: Value) -> (Map<String, Value>, ContentStore) {
    let mut s = refs["settings"].as_object().unwrap().clone();
    if let Value::Object(e) = extra {
        s.extend(e);
    }
    let mut st = ContentStore::new();
    st.load_settings(&s, &resolve);
    assert!(st.problems.is_empty(), "{:?}", st.problems);
    (s, st)
}

fn ctx(scenario: &str, settings: &Map<String, Value>, st: &ContentStore) -> FeatureCtx {
    FeatureCtx {
        scenario: scenario.into(),
        activity_index: 229,
        host_id: HOST,
        seed: 7,
        settings: Arc::new(settings.clone()),
        slots: Arc::new(SlotList::default()),
        content: Arc::new(st.clone()),
    }
}

/// the Python's value forms (ah_time_of_day: a number or {"<bubble>": v, "default": v}; ah_arm_triggers as given)
fn python_form(tod: Option<TimeOfDay>, arm: Option<Value>) -> Value {
    let mut out = Map::new();
    match tod {
        Some(TimeOfDay::All(v)) => {
            out.insert("ah_time_of_day".into(), json!(v));
        }
        Some(TimeOfDay::PerBubble { bubbles, default }) => {
            let mut o: Map<String, Value> = bubbles
                .iter()
                .map(|(b, v)| (b.to_string(), json!(v)))
                .collect();
            if let Some(d) = default {
                o.insert("default".into(), json!(d));
            }
            out.insert("ah_time_of_day".into(), Value::Object(o));
        }
        Some(TimeOfDay::None) | None => {}
    }
    if let Some(a) = arm {
        out.insert("ah_arm_triggers".into(), a);
    }
    Value::Object(out)
}

#[test]
fn every_prod_section_equals_the_python() {
    let Some(refs) = reference() else { return };
    let (s, st) = prod_content(&refs, json!({}));
    assert!(sandbox_key(&s).unwrap().contains('#'), "the hooks' key");
    let want = refs["overrides"].as_object().unwrap();
    let mut differ = Vec::new();
    for (name, w) in want {
        let (tod, arm) = sandbox_overrides(&ctx(name, &s, &st));
        let got = python_form(tod, arm);
        if &got != w {
            differ.push(format!("{name}: rust {got} python {w}"));
        }
    }
    assert!(differ.is_empty(), "{differ:#?}");
    // the sections that set something (the reference must not have gone empty)
    let set: Vec<&String> = want
        .iter()
        .filter(|(_, w)| w.as_object().is_some_and(|o| !o.is_empty()))
        .map(|(n, _)| n)
        .collect();
    for n in [
        "cosmo_portal_1@229",
        "cosmo_portal_1@10",
        "cosmo_portal_2@346",
        "venus_raid_1",
    ] {
        assert!(set.iter().any(|s| s.as_str() == n), "{n} in {set:?}");
    }
}

#[test]
fn without_a_sandbox_file_nothing_is_overridden() {
    let mut st = ContentStore::new();
    st.add_sandbox(
        "s.json",
        br#"{"scenarios": {"x": {"arm_triggers": true, "time_of_day": 0.3}}}"#,
        None,
    )
    .unwrap();
    let none = Map::new();
    assert_eq!(sandbox_overrides(&ctx("x", &none, &st)), (None, None));
    let named = json!({"ah_sandbox_file": "s.json"})
        .as_object()
        .unwrap()
        .clone();
    assert_eq!(
        sandbox_overrides(&ctx("x", &named, &st)),
        (Some(TimeOfDay::All(0.3)), Some(json!(true)))
    );
    // a variant key inherits its base section; a section the document lacks sets nothing
    assert_eq!(
        sandbox_overrides(&ctx("x@12", &named, &st)),
        (Some(TimeOfDay::All(0.3)), Some(json!(true)))
    );
    assert_eq!(sandbox_overrides(&ctx("y", &named, &st)), (None, None));
}

#[test]
fn per_bubble_time_of_day_and_arming() {
    let mut st = ContentStore::new();
    st.add_sandbox(
        "s.json",
        br#"{"scenarios": {"x": {"time_of_day": 0.4, "bubbles": {
              "7": {"time_of_day": 0.25, "arm_triggers": true}, "9": {"arm_triggers": false}, "*": {"arm_triggers": true}}}}}"#,
        None,
    )
    .unwrap();
    let named = json!({"ah_sandbox_file": "s.json"})
        .as_object()
        .unwrap()
        .clone();
    let (tod, arm) = sandbox_overrides(&ctx("x", &named, &st));
    assert_eq!(
        tod,
        Some(TimeOfDay::PerBubble {
            bubbles: vec![(7, 0.25)],
            default: Some(0.4)
        })
    );
    assert_eq!(arm, Some(json!({"7": true, "9": false, "default": false})));
}

// ---- the Devils' Lair on prod's content ---------------------------------------------------------------------------------------

const LAIR_TRIGGERS_19: [u16; 6] = [42, 43, 44, 45, 46, 47];

fn lair_slots() -> SlotList {
    let dir = root().join("XeniaDestiny/server/scenarios_earth/cosmo_portal_1");
    let mut all = Vec::new();
    for b in [20, 19] {
        let bytes = std::fs::read(dir.join(format!("sensors_b{b}.json"))).unwrap();
        all.extend(
            SlotList::from_dump_json(&bytes)
                .unwrap()
                .all()
                .iter()
                .cloned(),
        );
    }
    SlotList::new(all)
}

/// a console's first snapshot of `bubble` in the Lair launched as `scenario` (row 229's key on prod: cosmo_portal_1@229)
fn lair_snapshot(scenario: &str, settings: Map<String, Value>, st: ContentStore, bubble: u8) -> Snapshot {
    let mut setup = Setup::new(scenario, Value::Object(settings), lair_slots());
    setup.store = st;
    setup.start_bubble = 160;
    let mut s = setup.solo().build();
    s.join(1);
    let m = s.mark();
    s.enter(1, bubble);
    s.advance(100);
    s.snapshots(1, m)
        .into_iter()
        .find(|x| x.bubble == Some(bubble))
        .expect("the bubble's snapshot")
}

/// (bundle, index) -> armed? for the type-29 rows of a snapshot (None = the row is "reset, no body")
fn triggers(snap: &Snapshot) -> std::collections::BTreeMap<(u32, u16), Option<i64>> {
    snap.rows
        .iter()
        .filter(|r| r.slot.kind == 29)
        .map(|r| {
            let armed = match &r.body {
                RowBody::Value(v) => v.int_at(&[0]),
                RowBody::Reset => None,
            };
            ((r.slot.bundle, r.slot.index), armed)
        })
        .collect()
}

#[test]
fn the_lairs_refinery_snapshot_arms_its_triggers() {
    let Some(refs) = reference() else { return };
    if !root().join("XeniaDestiny/server/scenarios_earth/cosmo_portal_1").exists() {
        return;
    }
    // the scenario's own setting says no: the sandbox section replaces it (activityhost._cfg's order)
    let (s, st) = prod_content(
        &refs,
        json!({"ah_player_sensor": false, "ah_arm_triggers": false}),
    );
    let t19 = triggers(&lair_snapshot("cosmo_portal_1@229", s.clone(), st.clone(), 19));
    for i in LAIR_TRIGGERS_19 {
        assert_eq!(t19.get(&(0x3C3E_C728, i)), Some(&Some(1)), "3C3EC728/29/{i}: {t19:?}");
    }
    // the global xx45 / m04 volumes (bubble -1) come with every armed bubble
    assert_eq!(t19.get(&(0xC65A_DEEF, 37)), Some(&Some(1)), "{t19:?}");
    let t20 = triggers(&lair_snapshot("cosmo_portal_1@229", s, st, 20));
    for i in [40, 41] {
        assert_eq!(t20.get(&(0x3C3E_C728, i)), Some(&Some(1)), "3C3EC728/29/{i}: {t20:?}");
    }
}

#[test]
fn before_lair4_the_refinery_triggers_stayed_unarmed() {
    let Some(refs) = reference() else { return };
    if !root().join("XeniaDestiny/server/scenarios_earth/cosmo_portal_1").exists() {
        return;
    }
    // no sandbox file (what the Rust launch amounted to before LAIR-4): the features arm nothing, so the snapshot keeps the
    // dump's "reset, no body" row of each trigger (the adapter lays those; the features add no row of their own)
    let (mut s, st) = prod_content(&refs, json!({"ah_player_sensor": false}));
    s.remove("ah_sandbox_file");
    let t19 = triggers(&lair_snapshot("cosmo_portal_1@229", s.clone(), st.clone(), 19));
    for i in LAIR_TRIGGERS_19 {
        assert!(
            !matches!(t19.get(&(0x3C3E_C728, i)), Some(Some(1))),
            "3C3EC728/29/{i}: {t19:?}"
        );
    }
    // the scenario directory's own setting still arms without a sandbox section (META_SETTINGS arm_triggers)
    s.insert("ah_arm_triggers".into(), json!({"19": true}));
    let t19 = triggers(&lair_snapshot("cosmo_portal_1@229", s, st, 19));
    for i in LAIR_TRIGGERS_19 {
        assert_eq!(t19.get(&(0x3C3E_C728, i)), Some(&Some(1)), "3C3EC728/29/{i}: {t19:?}");
    }
}
