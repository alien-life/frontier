//! LAIR-4 (prod 2026-10-29, NOTES_LAIR4.md): activityhost._cfg laid the sandbox file's `sandbox.ah_overrides` over the launch's
//! settings - the section's time of day (`ah_time_of_day`) and trigger arming (`ah_arm_triggers`). The host now takes both from
//! the feature factory (`frontier_features::sandbox_overrides`): the time of day becomes the instance's config before the first
//! member, the arming is the features' own (frontier-features tests/sandbox_overrides.rs: the Lair's Refinery triggers), and an
//! `ah_sandbox_overrides` line names what the section set.

mod common;

use std::sync::Arc;

use common::*;
use frontier_host::Collect;
use serde_json::{json, Value as J};

/// the snapshot lines' time of day per bubble once `a` has entered bubble 7 and then 13
async fn run(sandbox: bool) -> (Arc<Collect>, Vec<(i64, J)>) {
    let sink = Arc::new(Collect::default());
    let mut extra = json!({"ah_player_sensor": false});
    if sandbox {
        extra["ah_sandbox_file"] = json!("tests/fixtures/sandbox_lair4.json");
    }
    let svc = service(fixture_settings(extra), sink.clone());
    let mut a = Console::new(1, 0xA1, 1001, None);
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let host = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(host);
    svc.on_message(a.dyn_link(), &j);
    let t = a.transfer(56, -1, 1, 4);
    svc.on_message(a.dyn_link(), &t);
    let r = a.refresh(7);
    svc.on_message(a.dyn_link(), &r);
    let snaps = |sink: &Collect| -> Vec<(i64, J)> {
        sink.notes("ah_send")
            .into_iter()
            .filter(|(_, l)| {
                l.get("step") == Some(&json!("snapshot")) && l.get("sent") != Some(&json!(false))
            })
            .map(|(_, l)| {
                (
                    l.get("bubble").and_then(J::as_i64).unwrap_or(-1),
                    l.get("time_of_day").cloned().unwrap_or(J::Null),
                )
            })
            .collect()
    };
    until("bubble 7's snapshot", || snaps(&sink).iter().any(|s| s.0 == 7)).await;
    let t = a.transfer(104, 56, 2, 4);
    svc.on_message(a.dyn_link(), &t);
    let r = a.refresh(13);
    svc.on_message(a.dyn_link(), &r);
    until("bubble 13's snapshot", || snaps(&sink).iter().any(|s| s.0 == 13)).await;
    let got = snaps(&sink);
    (sink, got)
}

fn tod_of(snaps: &[(i64, J)], bubble: i64) -> J {
    snaps
        .iter()
        .find(|s| s.0 == bubble)
        .map(|s| s.1.clone())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sandbox_sections_time_of_day_is_the_instances() {
    let (sink, snaps) = run(true).await;
    let lines = sink.notes("ah_sandbox_overrides");
    assert_eq!(lines.len(), 1, "one line per instance: {lines:?}");
    let l = &lines[0].1;
    assert_eq!(l.get("scenario"), Some(&json!("cosmo_patrols_1")));
    assert_eq!(
        l.get("ah_time_of_day"),
        Some(&json!({"7": 0.75, "default": 0.25}))
    );
    assert_eq!(
        l.get("ah_arm_triggers"),
        Some(&json!({"7": true, "default": false}))
    );
    assert_eq!(tod_of(&snaps, 7), json!(0.75), "{snaps:?}");
    assert_eq!(tod_of(&snaps, 13), json!(0.25), "{snaps:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_sandbox_file_the_launch_is_unchanged() {
    let (sink, snaps) = run(false).await;
    assert!(sink.notes("ah_sandbox_overrides").is_empty());
    assert_eq!(tod_of(&snaps, 7), J::Null, "{snaps:?}");
    assert_eq!(tod_of(&snaps, 13), J::Null, "{snaps:?}");
}
