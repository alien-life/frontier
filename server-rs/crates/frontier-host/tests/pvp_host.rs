//! X6b: a Crucible launch through the activity host with staging's Crucible settings (ah_shared_instance true, ah_stranger_share_rows
//! ["pvp"], instance_fireteam_x360 (unique host ids), xdr_pvp_overlay ["scenarios", "match", "rotation"], ah_activity_variants = server/crucible/rotation_play.json, the
//! scenarios_pvp root): the instance serves a map of the row's pool from the pvp root (no pvp map was found before the scan line), a
//! stranger launching the row joins the same instance and map (the Python's shared instance: every link took its current draw), a
//! relaunch from inside draws the next map of the bag and the other member's relaunch follows it, and the maps drawn are the bag's
//! sequence for the seed (frontier_features::pvp_rotation, equal to the Python's bags: tests/pvp_launch.rs 89/89).

mod common;

use std::sync::Arc;

use common::*;
use frontier_host::pvp::PvpRotation;
use frontier_host::{Collect, HostDeps, HostService};
use serde_json::{json, Map, Value as J};

fn repo() -> std::path::PathBuf {
    crate_dir().join("../../..")
}

fn settings(seed: u64) -> Map<String, J> {
    let server = repo().join("server");
    json!({
        "ah_scenarios_dir": server.join("scenarios_roam").display().to_string(),
        "ah_host_name": "frontier_test_host",
        "ah_shared_instance": true,
        "ah_stranger_share_rows": ["pvp"],
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_fireteam_instance": {"stagger_s": 1.0},
        "xdr_pvp_overlay": ["scenarios", "match", "rotation"],
        "xdr_pvp_scenarios_dir": server.join("scenarios_pvp").display().to_string(),
        "xdr_pvp_rotation": {"seed": seed},
        "ah_activity_variants": server.join("crucible/rotation_play.json").display().to_string(),
    })
    .as_object()
    .cloned()
    .unwrap()
}

fn svc(sink: Arc<Collect>, seed: u64) -> Arc<HostService> {
    Arc::new(
        HostService::new(HostDeps {
            settings: settings(seed),
            base: crate_dir(),
            sink,
            bus: None,
            accounts: None,
            share: None,
            features: None,
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 1024,
            log_hex: false,
        })
        .unwrap(),
    )
}

fn launch(svc: &HostService, c: &mut Console, row: i16) -> u64 {
    let m = c.manager_request(row);
    svc.on_message(c.dyn_link(), &m);
    let r = c.take();
    assert_eq!(r[0].msg, 7);
    u64::from_be_bytes(r[0].body[1..9].try_into().unwrap())
}

/// The map directories the instances were made with, in order (ah_scenario "directory").
fn made(sink: &Collect) -> Vec<String> {
    sink.notes("ah_scenario")
        .into_iter()
        .filter_map(|(_, l)| {
            let d = l.get("directory")?.as_str()?.to_string();
            std::path::Path::new(&d)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
        })
        .collect()
}

fn picked(sink: &Collect) -> Vec<String> {
    sink.notes("xdr_pvp_rotation")
        .into_iter()
        .filter_map(|(_, l)| l.get("picked").and_then(J::as_str).map(str::to_string))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crucible_launch_serves_one_map_of_the_pool() {
    let row: i16 = 7; // Dead Sectors: pvp_factory / pvp_moonbase
    let probe = svc(Arc::new(Collect::default()), 0);
    let variants = probe.content().variants.clone();
    let pool: Vec<String> = variants["7"]["pool"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap().to_string())
        .collect();
    assert!(probe
        .content()
        .scenarios
        .iter()
        .any(|sc| sc.dir_name == pool[0]));
    // the bag's own sequence for a seed whose relaunch draws the other map (the map-in-the-key path)
    let (seed, want1, want2) = (0..64u64)
        .find_map(|seed| {
            let bag = PvpRotation::new();
            let sets = settings(seed);
            let w1 = bag.launch_map(&sets, &variants, 1, bag.token(), 7, None, || None)?;
            bag.adopt(1, 7, &w1, 1);
            let w2 = bag.launch_map(&sets, &variants, 1, bag.token(), 7, Some(1), || None)?;
            (w1 != w2).then_some((seed, w1, w2))
        })
        .expect("a seed whose two draws differ");
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), seed);

    let mut a = Console::new(1, 1, 101, None);
    let mut b = Console::new(2, 2, 102, None);
    let ha = launch(&s, &mut a, row);
    let j = a.join(ha);
    s.on_message(a.dyn_link(), &j);
    until("A's instance", || s.registry.instances().len() == 1).await;
    // a stranger: pvp rows are shared, it takes the instance and its map
    let hb = launch(&s, &mut b, row);
    assert_eq!(hb, ha, "the stranger joins the live Crucible instance");
    let j = b.join(hb);
    s.on_message(b.dyn_link(), &j);
    assert_eq!(made(&sink), vec![want1.clone()]);
    assert_eq!(picked(&sink), vec![want1.clone(), want1.clone()]);
    // relaunches from inside (the post-game's next match): A draws the next map; B follows A's draw
    let ha2 = launch(&s, &mut a, row);
    let hb2 = launch(&s, &mut b, row);
    assert_eq!(hb2, ha2, "the fireteam's relaunches land on one instance");
    assert_eq!(
        picked(&sink),
        vec![want1.clone(), want1.clone(), want2.clone(), want2.clone()]
    );
    assert_ne!(
        ha2, ha,
        "another map is another instance (the map is in the key)"
    );
    assert_eq!(made(&sink), vec![want1, want2]);
    // a row outside the rotation carries no map
    let mut c = Console::new(3, 3, 103, None);
    launch(&s, &mut c, 40);
    assert_eq!(picked(&sink).len(), 4);
}
