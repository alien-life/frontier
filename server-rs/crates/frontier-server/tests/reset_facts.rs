//! ORCH (X1d a80935f, X7 request 1): frontier-server's SocialFacts reads the host registry's raid / boss ends, so chat_cmd's
//! /reset-instance refuses once the boss of the instance (or of its raid phase) is dead. A live instance on a real
//! HostService (frontier-host's fake consoles), the ends noted by host id, read back by instance id through ServerFacts.

#[path = "../../frontier-host/tests/common/mod.rs"]
mod host_common;

use std::path::PathBuf;
use std::sync::Arc;

use frontier_host::{Collect, HostDeps, HostService};
use frontier_server::social_facts::ServerFacts;
use frontier_social::facts::SocialFacts;
use host_common::Console;
use serde_json::json;

fn host_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../frontier-host")
}

#[tokio::test]
async fn raid_done_and_boss_ended_from_the_registry() {
    let settings = json!({
        "ah_scenarios_dir": host_dir().join("tests/fixtures/scen").display().to_string(),
        "ah_host_name": "frontier_test_host",
        "ah_shared_instance": true, "ah_bubble_protocol": "bt2",
    })
    .as_object()
    .cloned()
    .unwrap();
    let svc = Arc::new(
        HostService::new(HostDeps {
            settings,
            base: host_dir(),
            sink: Arc::new(Collect::default()),
            bus: None,
            accounts: None,
            share: None,
            features: None,
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 4096,
            log_hex: false,
        })
        .unwrap(),
    );
    let mut a = Console::new(1, 0xA1, 1001, None);
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let host = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(host);
    svc.on_message(a.dyn_link(), &j);
    host_common::until("the instance in the registry", || {
        svc.registry.all_facts().iter().any(|f| f.host_id == host)
    })
    .await;
    let inst = svc
        .registry
        .all_facts()
        .into_iter()
        .find(|f| f.host_id == host)
        .unwrap()
        .id;
    let facts = ServerFacts {
        world: Arc::new(frontier_world::rules::World::new(
            frontier_world::model::AccountBook::in_memory(),
        )),
        host: Some(svc.clone()),
        broker: None,
        roster: None,
        bus: Default::default(),
        pvp_rows: Vec::new(),
        rules: None,
        beacon: true,
    };
    assert!(!facts.raid_done(inst, "templar"));
    assert_eq!(facts.boss_ended(inst), None);
    svc.registry.note_raid_done(host, "templar");
    svc.registry.note_boss_ended(host, "crota");
    svc.registry.note_boss_ended(host, "later");
    assert!(facts.raid_done(inst, "templar"));
    assert!(!facts.raid_done(inst, "gorgons"));
    assert_eq!(
        facts.boss_ended(inst).as_deref(),
        Some("crota"),
        "the first ended boss"
    );
    assert!(!facts.raid_done(inst + 1, "templar"), "another instance");
}

/// Y2 (L1 11:09Z): the assembled reset path over a live patrol instance (row 40): ServerFacts::can_reset with instance_beacon_x360
/// composed, and reset_instance chains every live member back into the row (chat_cmd_x360 fire_reset -> _launch_targets) on the bus.
#[tokio::test]
async fn reset_instance_chains_the_members_of_a_live_patrol() {
    let settings = json!({
        "ah_scenarios_dir": host_dir().join("tests/fixtures/scen").display().to_string(),
        "ah_host_name": "frontier_test_host",
        "ah_shared_instance": true, "ah_bubble_protocol": "bt2",
    })
    .as_object()
    .cloned()
    .unwrap();
    let svc = Arc::new(
        HostService::new(HostDeps {
            settings,
            base: host_dir(),
            sink: Arc::new(Collect::default()),
            bus: None,
            accounts: None,
            share: None,
            features: None,
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 4096,
            log_hex: false,
        })
        .unwrap(),
    );
    let mut a = Console::new(1, 0xA1, 1001, None);
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let host = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(host);
    svc.on_message(a.dyn_link(), &j);
    host_common::until("the member in the registry", || {
        svc.registry
            .all_facts()
            .iter()
            .any(|f| f.host_id == host && !f.members.is_empty())
    })
    .await;
    let f = svc
        .registry
        .all_facts()
        .into_iter()
        .find(|f| f.host_id == host)
        .unwrap();
    let character = f.members[0].character_id.expect("the member's character");
    let bus: frontier_actor::EventBus<frontier_instance::WorldEvent> = Default::default();
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let g2 = got.clone();
    bus.subscribe(frontier_actor::Recipient::from_sink("y2", move |ev| {
        g2.lock().unwrap().push(ev)
    }));
    let facts = |beacon| ServerFacts {
        world: Arc::new(frontier_world::rules::World::new(
            frontier_world::model::AccountBook::in_memory(),
        )),
        host: Some(svc.clone()),
        broker: None,
        roster: None,
        bus: bus.clone(),
        pvp_rows: Vec::new(),
        rules: None,
        beacon,
    };
    assert!(
        !facts(false).can_reset(),
        "no instance_beacon_x360: unavailable"
    );
    let on = facts(true);
    assert!(on.can_reset());
    let r = on
        .reset_instance(f.id, "0009F10000000011", "reset:0009F10000000011", 2.0)
        .expect("a reset where resets run");
    assert!(r.ok, "{r:?}");
    assert_eq!(r.how, "launch_targets");
    assert_eq!(r.extra["row"], json!(40));
    assert_eq!(r.extra["chains"], json!(1));
    host_common::until("the chain on the bus", || !got.lock().unwrap().is_empty()).await;
    let chains: Vec<(i64, i64, String)> = got
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            frontier_instance::WorldEvent::Content(frontier_instance::ContentEvent::Chain {
                character_id,
                activity,
                beat,
                ..
            }) => Some((*character_id, *activity, beat.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        chains,
        vec![(character, 40, "reset:0009F10000000011:40".to_string())]
    );
}

/// Y2 (L1 10:53Z): SocialFacts::pvp_rows are pvp_match_x360's rows, not ah_stranger_share_rows (staging's composition shares the
/// patrols 40 / 41 with strangers; those rows got the CRUCIBLE input line).
#[test]
fn pvp_rows_are_the_pvp_match_rows() {
    let root = "/home/cats/Documents/Development/Destiny";
    let scen = format!("{root}/XeniaDestiny/server/scenarios_pvp");
    if !std::path::Path::new(&scen).exists() {
        eprintln!("skipped: no checkout at {root}");
        return;
    }
    let bap = json!({
        "ws_content_root": format!("{root}/destiny_re"),
        "ah_stranger_share_rows": ["pvp", 40, 41],
    })
    .as_object()
    .cloned()
    .unwrap();
    let stranger =
        frontier_host::share::stranger_rows(&bap, &frontier_host::content_root(&bap)).unwrap();
    assert!(
        stranger.contains(&40),
        "the staging stranger rows hold the patrol"
    );
    let pvp = frontier_server::social_facts::pvp_rows_of(&bap);
    assert!(pvp.contains(&44), "Rumble (Grand Arena row 44): {pvp:?}");
    assert!(!pvp.contains(&40) && !pvp.contains(&41), "{pvp:?}");
    let want: Vec<i64> = frontier_host::share::pvp_rows(std::path::Path::new(&scen))
        .into_iter()
        .map(i64::from)
        .collect();
    assert_eq!(pvp, want);
}
