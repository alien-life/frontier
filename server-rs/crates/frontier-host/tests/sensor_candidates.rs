//! Y3 (L1b, board 2026-10-28 11:52Z, runs/20261028T114621Z-pt8t1-l1brb2): `ah_sensors_file` may be a LIST of candidate patterns
//! (activityhost._resolve_files: per bubble the first file that exists). cosmo_objects_x360 `patrol_bubbles` makes the patrol's
//! launch (a40 = cosmo_patrols_1, activity 40) name `[a40/sensors_b{bubble}.json, patrol_dir/sensors_b{bubble}.json]`, and the
//! Wall's boss variant names `[wall/overlay/..., act_cosmo_m0_highway/...]`. The Rust host read the setting with `as_str`, so a list
//! was dropped (the Wall boss: no dumps at all) and the patrol had no patrol_bubbles (bubble 10, the Omnigul's Will area: no
//! snapshot, a black screen with no body). Python reference: runs/20261028T090626Z-pt8t1-l1pb1, bubble 10 = 144 rows (2018 B) from
//! patrol_bubbles/sensors_b10.json.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::*;
use frontier_ah::sensor::parse_sensor_auth_update;
use frontier_host::content::{sensor_candidates, Content};
use frontier_host::Collect;
use serde_json::{json, Map, Value as J};

fn repo() -> PathBuf {
    crate_dir().join("../../../..").canonicalize().unwrap()
}
fn handover() -> PathBuf {
    repo().join("destiny_re/play/handover/scenarios")
}
fn patrol_dir() -> PathBuf {
    repo().join("XeniaDestiny/server/scenarios_roam/patrol_bubbles")
}

fn obj(v: J) -> Map<String, J> {
    v.as_object().cloned().unwrap()
}

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("frontier-y3-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn fixture(b: u32) -> PathBuf {
    crate_dir().join(format!("tests/fixtures/scen/patrol/sensors_b{b}.json"))
}

/// The bundles of a dump's slots (b7's fixture = 0x2222_0007, b13's = 0x2222_000D for its bubble slots).
fn bundles(d: &frontier_host::content::Dump) -> Vec<u32> {
    d.slots.iter().map(|s| s.slot.bundle).collect()
}

#[test]
fn candidates_of_a_string_a_list_and_nothing() {
    assert_eq!(
        sensor_candidates(Some(&json!("a/s_b{bubble}.json"))),
        vec!["a/s_b{bubble}.json"]
    );
    assert_eq!(
        sensor_candidates(Some(&json!([
            "a/{bubble}.json",
            "",
            null,
            "b/{bubble}.json"
        ]))),
        vec!["a/{bubble}.json", "b/{bubble}.json"]
    );
    assert!(sensor_candidates(Some(&json!(null))).is_empty());
    assert!(sensor_candidates(Some(&json!(""))).is_empty());
    assert!(sensor_candidates(None).is_empty());
}

/// _resolve_files per bubble: the first candidate's file wins where it exists, the second serves the rest, a bubble in neither
/// has no dump (no snapshot).
#[test]
fn first_existing_candidate_wins_per_bubble() {
    let a = tmp("a");
    let b = tmp("b");
    // A: bubbles 1 (b7's slots) and 2; B: bubbles 1 (b13's slots, shadowed) and 3
    std::fs::copy(fixture(7), a.join("sensors_b1.json")).unwrap();
    std::fs::copy(fixture(7), a.join("sensors_b2.json")).unwrap();
    std::fs::copy(fixture(13), b.join("sensors_b1.json")).unwrap();
    std::fs::copy(fixture(13), b.join("sensors_b3.json")).unwrap();
    let content = Content::load(&crate_dir(), &Map::new());
    let pats = vec![
        a.join("sensors_b{bubble}.json").display().to_string(),
        b.join("sensors_b{bubble}.json").display().to_string(),
    ];
    let d = content.dumps(&pats);
    assert!(d.problems.is_empty(), "{:?}", d.problems);
    assert_eq!(
        d.by_bubble.keys().copied().collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let b1 = bundles(d.for_bubble(1).unwrap());
    assert!(
        b1.contains(&0x2222_0007) && !b1.contains(&0x2222_000D),
        "A's file wins for bubble 1: {b1:x?}"
    );
    assert!(
        bundles(d.for_bubble(3).unwrap()).contains(&0x2222_000D),
        "B serves bubble 3"
    );
    assert!(d.for_bubble(4).is_none(), "no file in either: no dump");
    // the single-pattern form is unchanged
    let one = content.dumps(&pats[1..]);
    assert_eq!(
        one.by_bubble.keys().copied().collect::<Vec<_>>(),
        vec![1, 3]
    );
    // a candidate without {bubble} that exists serves every bubble the earlier candidates lack
    let mixed = content.dumps(&[pats[0].clone(), fixture(13).display().to_string()]);
    assert!(bundles(mixed.for_bubble(1).unwrap()).contains(&0x2222_0007));
    assert!(bundles(mixed.for_bubble(9).unwrap()).contains(&0x2222_000D));
    // /rpcs3/<p> that does not exist here = beside destiny_re (base's parent)
    let base = repo().join("destiny_re");
    let c2 = Content::load(&base, &Map::new());
    assert_eq!(
        c2.resolve_file("/rpcs3/XeniaDestiny/server/scenarios_roam/patrol_bubbles"),
        if Path::new("/rpcs3/XeniaDestiny").exists() {
            PathBuf::from("/rpcs3/XeniaDestiny/server/scenarios_roam/patrol_bubbles")
        } else {
            patrol_dir()
        }
    );
}

fn patrol_settings(features: J) -> Map<String, J> {
    obj(json!({
        "ah_scenarios_dir": handover().display().to_string(),
        "ah_host_name": "frontier_test_host",
        "xdr_cosmo_objects": {"features": features, "patrol_dir": patrol_dir().display().to_string()},
    }))
}

/// cosmo_objects patrol_bubbles wraps choose: activity 40 (a40) gets the two candidates; without the feature, one pattern.
#[test]
fn patrol_bubbles_on_the_patrol_launch_only() {
    let s = patrol_settings(json!(["patrol_bubbles", "sandbox_rows", "instance_fill"]));
    let content = Content::load(&crate_dir(), &s);
    let c = content.choose(&s, Some(40));
    let f = sensor_candidates(c.settings.get("ah_sensors_file"));
    assert_eq!(f.len(), 2, "{:?}", c.settings.get("ah_sensors_file"));
    assert!(f[0].ends_with("a40/sensors_b{bubble}.json"), "{f:?}");
    assert_eq!(
        f[1],
        patrol_dir()
            .join("sensors_b{bubble}.json")
            .display()
            .to_string()
    );
    let d = content.dumps(&f);
    let mut have: Vec<i32> = d.by_bubble.keys().copied().collect();
    have.sort();
    assert_eq!(
        have,
        (0..22).collect::<Vec<_>>(),
        "a40 + patrol_bubbles cover every patrol bubble"
    );
    assert_eq!(
        d.by_bubble[&10].path.file_name().unwrap(),
        "sensors_b10.json",
    );
    assert!(
        d.by_bubble[&10].path.starts_with(patrol_dir()),
        "bubble 10 from patrol_bubbles"
    );
    assert!(
        d.by_bubble[&7].path.starts_with(handover()),
        "bubble 7 stays a40's"
    );
    // the feature off: a40's own pattern only (bubble 10 has none)
    let s = patrol_settings(json!(["sandbox_rows"]));
    let content = Content::load(&crate_dir(), &s);
    let f = sensor_candidates(content.choose(&s, Some(40)).settings.get("ah_sensors_file"));
    assert_eq!(f.len(), 1);
    assert!(content.dumps(&f).for_bubble(10).is_none());
}

/// Assembled: a console walks into bubble 10 of the patrol (row 40) and gets a snapshot (the Python: 144 rows, 2018 B).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bubble_10_of_the_patrol_gets_a_snapshot() {
    for (features, want) in [(json!(["patrol_bubbles"]), true), (json!([]), false)] {
        let sink = Arc::new(Collect::default());
        let svc = service(patrol_settings(features), sink.clone());
        let mut a = Console::new(1, 0xA1, 1001, None);
        let m = a.manager_request(40);
        svc.on_message(a.dyn_link(), &m);
        let host = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
        let j = a.join(host);
        svc.on_message(a.dyn_link(), &j);
        until("the join burst", || a.received() >= 5).await;
        a.take();
        // into bubble 10 (handle 80) and its refresh
        let t = a.transfer(80, 56, 1, 4);
        svc.on_message(a.dyn_link(), &t);
        let r = a.refresh(10);
        svc.on_message(a.dyn_link(), &r);
        let s = schema();
        if want {
            let mut snap = None;
            until("bubble 10's snapshot", || {
                for g in a.take().into_iter().filter(|g| g.kind == 5) {
                    let u = parse_sensor_auth_update(s, &g.body).unwrap();
                    if u.snapshot {
                        snap = Some((u, g.body.len()));
                    }
                }
                snap.is_some()
            })
            .await;
            let (u, size) = snap.unwrap();
            let promote = u.authority.as_ref().unwrap().promote;
            assert!(promote & (1 << 10) != 0, "bubble 10 held: {promote:x}");
            let line = sink
                .notes("ah_send")
                .into_iter()
                .find(|(_, l)| {
                    l.get("step") == Some(&json!("snapshot"))
                        && l.get("sent") != Some(&json!(false))
                })
                .map(|x| x.1)
                .expect("the snapshot's ah_send line");
            eprintln!(
                "bubble 10 snapshot: {} rows, body {size} B, line {:?}",
                u.rows.len(),
                line
            );
            assert_eq!(u.rows.len(), 135, "bubble 10's dump: its 135 global slots (the rest of the Python's 144 are feature rows)");
        } else {
            until("the refusal", || {
                sink.notes("ah_send").iter().any(|(_, l)| {
                    l.get("step") == Some(&json!("snapshot"))
                        && l.get("sent") == Some(&json!(false))
                })
            })
            .await;
            assert!(
                !a.take()
                    .iter()
                    .any(|g| g.kind == 5 && parse_sensor_auth_update(s, &g.body).unwrap().snapshot),
                "no patrol_bubbles: no snapshot of bubble 10"
            );
        }
    }
}

/// With the patrol's sandbox (destiny_re/play/sandbox_patrol.json, as staging composes it) and the lane's path (bubble 7 first,
/// then 10): bubble 10's snapshot = its dump's 135 global slots, and bubble 7's placements are taken back AFTER it (the Python's
/// order in l1pb1: snapshot seq 996, ah_on_leave 7 seq 1022). The Python's other 9 rows (144) are the rows of the sandbox beat
/// "sandbox:cosmo_patrols_1:7", which fired at activity time 67 while the console stood in bubble 7 for a minute; this walk goes on
/// at once, before that beat is due.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bubble_10_with_the_patrol_sandbox() {
    let mut st = patrol_settings(json!(["patrol_bubbles", "sandbox_rows", "instance_fill"]));
    st.insert(
        "ah_sandbox_file".into(),
        json!(repo()
            .join("destiny_re/play/sandbox_patrol.json")
            .display()
            .to_string()),
    );
    st.insert("xdr_cosmo_objects".into(), json!({"features": ["patrol_bubbles", "sandbox_rows", "instance_fill"],
        "patrol_dir": patrol_dir().display().to_string(),
        "data": repo().join("XeniaDestiny/server/scenarios_roam/roam_objects.json").display().to_string()}));
    let sink = Arc::new(Collect::default());
    let svc = service(st, sink.clone());
    let mut a = Console::new(1, 0xA1, 1001, None);
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let host = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(host);
    svc.on_message(a.dyn_link(), &j);
    until("the join burst", || a.received() >= 5).await;
    a.take();
    let s = schema();
    for (seq, handle, from, bubble) in [(1, 56, -1, 7), (2, 80, 56, 10)] {
        let t = a.transfer(handle, from, seq, 4);
        svc.on_message(a.dyn_link(), &t);
        let r = a.refresh(bubble);
        svc.on_message(a.dyn_link(), &r);
        let mut n = None;
        until("the snapshot", || {
            for g in a.take().into_iter().filter(|g| g.kind == 5) {
                let u = parse_sensor_auth_update(s, &g.body).unwrap();
                if u.snapshot
                    && u.authority
                        .as_ref()
                        .is_some_and(|p| p.promote & (1 << bubble) != 0)
                {
                    n = Some(u.rows.len());
                }
            }
            n.is_some()
        })
        .await;
        if bubble == 10 {
            assert_eq!(n, Some(135), "bubble 10: the dump's global slots");
        }
    }
    until("bubble 7 taken back", || {
        sink.notes("ah_on_leave")
            .iter()
            .any(|(_, l)| l.get("bubble") == Some(&json!(7)))
    })
    .await;
    let order: Vec<String> = sink
        .take()
        .into_iter()
        .filter_map(|(_, l)| match (l.note, l.get("step"), l.get("bubble")) {
            ("ah_send", Some(st), Some(b)) if st == &json!("snapshot") => {
                Some(format!("snapshot {b}"))
            }
            ("ah_on_leave", _, Some(b)) if b == &json!(7) => Some("leave 7".into()),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["snapshot 7", "snapshot 10", "leave 7"]);
}

/// The Wall's boss variant (wall_x360 DEFAULTS boss_variant, WB-8): `[wall/overlay/sensors_b{bubble}.json,
/// scenarios_earth/act_cosmo_m0_highway/sensors_b{bubble}.json]` (container paths): the overlay's bubble 3 wins, the highway's
/// dumps serve every other bubble. Before the fix the list was dropped and the boss variant had no dumps at all.
#[test]
fn wall_boss_variant_candidates() {
    let wall = frontier_features::wall::config_of(&obj(json!({"xdr_wall": true}))).unwrap();
    let var = frontier_features::wall::variant_of(&wall, true);
    let f = sensor_candidates(var["settings"].get("ah_sensors_file"));
    assert_eq!(f.len(), 2, "{var:?}");
    let content = Content::load(&repo().join("destiny_re"), &Map::new());
    let d = content.dumps(&f);
    assert!(d.problems.is_empty(), "{:?}", d.problems);
    assert_eq!(d.by_bubble.len(), 22);
    assert!(
        d.by_bubble[&3]
            .path
            .to_string_lossy()
            .contains("wall/overlay"),
        "{:?}",
        d.by_bubble[&3].path
    );
    assert!(d.by_bubble[&4]
        .path
        .to_string_lossy()
        .contains("act_cosmo_m0_highway"));
    // the plain variant: the highway scenario's own single pattern (not a list), unchanged
    let plain = frontier_features::wall::variant_of(&wall, false);
    assert!(plain["settings"].get("ah_sensors_file").is_none());
}
