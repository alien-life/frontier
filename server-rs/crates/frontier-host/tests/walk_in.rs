//! Y6 (L1b run 20261028T121554Z-pt8t1-l1brb3, board 2026-10-28 12:21Z): a console with the "prompt" cap stood in Cosmodrome patrol
//! bubble 10 (Omnigul's Will) and after 12 s the Rust host fired `sandbox:cosmo_patrols_1:cosmo_portal_crota` -> `ah_chain 346`: the
//! old WALK-IN portal took the player into the instance without the beacon. The Python never does (instance_x360 PT5-E2
//! `_gate_portal` / `_gate_due_portal` with instance_beacon_x360's `retired`; server/tests/test_instance_beacon.py IT3 / IT4 / EX3).
//!
//! Assembled like tests/beacon_player.rs (the shell's notice port with a real NoticeHub and a notice client's hello caps, the
//! HostService with the beacon layer, the fireteam module and an AccountLookup, staging's ah_shared_instance) plus a portal beat
//! `cosmo_portal_crota` on the gateway bubble (here the fixture's bubble 7, delay 0.3 s instead of 12 s, chain to row 346):
//! * prompt cap, every area behind the gateway with an active beacon -> no chain, `instance` portal=gated;
//! * a console without the prompt cap (an old client) -> the walk-in chain (the Python's walk-in stands for it);
//! * no beacon layer composed -> the walk-in chain (`walk_in_retired` None);
//! * prompt cap but the area's exit unmeasured (`gateway_covered` false, PT5E2-23 / EX3) -> the walk-in chain.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use frontier_shell::notice_hub::NoticeHub;
use frontier_shell::{config, Core, Server, Services};
use serde_json::{json, Value as J};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

fn xuid(acc: i64) -> String {
    format!("0009F100{:08X}", acc)
}

struct Book;
impl AccountLookup for Book {
    fn account_id(&self, p: &[u8]) -> Option<i64> {
        (p.len() == 36 && p[..4] == [0, 9, 0xF1, 0])
            .then(|| i64::from(u32::from_be_bytes(p[4..8].try_into().unwrap())))
    }
    fn owner(&self, a: i64) -> Option<AccountOwner> {
        let x = xuid(a);
        Some(AccountOwner {
            platform_id: frontier_host::service::xuid_platform_id(&x, 36)?,
            xuid: x,
            characters: vec![a * 10 + 1],
        })
    }
}

async fn hub(tag: &str) -> (NoticeHub, Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-y6-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rules = dir.join("rules.json");
    std::fs::write(&rules, r#"{"rules": [{"name": "bap-gateway", "handler": "handlers/bap.py:handle", "settings": {}}]}"#).unwrap();
    let cfgf = dir.join("config.json");
    std::fs::write(
        &cfgf,
        r#"{"tcp_port": 0, "sniff_timeout": 0.3, "rules_reload_s": 0}"#,
    )
    .unwrap();
    let args: Vec<String> = [
        "--run-dir", &dir.display().to_string(), "--rules", &rules.display().to_string(), "--config", &cfgf.display().to_string(),
        "--rule-set", r#"bap-gateway.xdr_notice={"host": "127.0.0.1", "port": 0, "identity_from": ["127.0.0.1"]}"#,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let core = Core::open(config::load(&args, &HashMap::new()).unwrap()).unwrap();
    let hub = NoticeHub::new(
        core.notice.clone(),
        core.settings_rx.clone(),
        core.log.clone(),
    );
    let mut s = Services::stubs(&core.log);
    s.notice = Arc::new(hub.clone());
    let server = Server::start(core, s).await.unwrap();
    (hub, server, dir)
}

const GATEWAY: i64 = 7;
const ENTRY: [f64; 3] = [10.0, 20.0, 5.0];

/// The beacon spots (Omnigul's Will's entry on the gateway bubble; its exit measured or not), the portal beat, and staging's
/// shared instances. `beacons` false: the beacon layer is not composed.
fn svc(
    sink: Arc<Collect>,
    dir: &std::path::Path,
    beacons: bool,
    exit_measured: bool,
    leave: bool,
) -> Arc<HostService> {
    let file = dir.join("beacons.json");
    let exit_pos = if exit_measured { json!(ENTRY) } else { J::Null };
    std::fs::write(
        &file,
        json!({"radius_m": 3.0,
               "entries": {"crota": {"label": "OMNIGUL'S WILL", "prompt": "ENTER OMNIGUL'S WILL", "pos": ENTRY, "bubble": GATEWAY}},
               "exits": {"crota": {"label": "LEAVE OMNIGUL'S WILL", "prompt": "LEAVE OMNIGUL'S WILL", "pos": exit_pos, "bubble": 10,
                                   "bubbles": [10], "scenario": "act_cosmo_crota"}}})
        .to_string(),
    )
    .unwrap();
    let mut extra = json!({
        "ah_bubble_protocol": "bt2", "ah_spawn_delay": 0.05, "ah_player_sensor": false,
        "ah_shared_instance": true,
        // sandbox_roam.json cosmo_patrols_1#cosmo's portal beat, on the fixture's bubble and with a short delay
        "ah_script": [{"name": "cosmo_portal_crota", "on": {"event": "bubble", "bubble": GATEWAY}, "delay": 0.3,
                       "stay_bubble": GATEWAY, "chain": {"activity": 346, "seconds": 3.0}}],
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_fireteam_instance": {"stagger_s": 1.0},
    });
    if leave {
        // PT7: the fixture's scenario stands in for an area scenario (the Last Array's act_cosmo_m4_dome_c@cosmo) with its own way
        // back to the patrol, `cosmo_leave` on bubble 7; the area's exit is measured (or not)
        let areas = dir.join("areas.json");
        std::fs::write(
            &areas,
            json!({"array": {"name": "THE LAST ARRAY", "scenario": "cosmo_patrols_1", "start_bubble": 7, "land_bubble": 7,
                             "gateway_bubble": 0, "min_level": 1}})
            .to_string(),
        )
        .unwrap();
        extra["xdr_instance"] = json!({"areas": ["array"], "areas_file": areas.display().to_string(),
                                       "inside": {"array": [7]}, "patrol": "no_patrol_here"});
        extra["ah_script"] = json!([{"name": "sandbox:cosmo_patrols_1@cosmo:cosmo_leave", "on": {"event": "bubble", "bubble": GATEWAY},
                                     "delay": 0.3, "once": false, "chain": {"activity": 40, "seconds": 3.0}}]);
        std::fs::write(
            &file,
            json!({"radius_m": 3.0,
                   "entries": {"array": {"label": "THE LAST ARRAY", "prompt": "ENTER THE LAST ARRAY", "pos": ENTRY, "bubble": 0}},
                   "exits": {"array": {"label": "LEAVE THE LAST ARRAY", "prompt": "LEAVE THE LAST ARRAY", "pos": exit_pos,
                                       "bubble": 7, "bubbles": [7], "scenario": "cosmo_patrols_1"}}})
            .to_string(),
        )
        .unwrap();
    }
    if beacons {
        extra["xdr_handlers"] = json!(["instance_beacon_x360.py"]);
        extra["xdr_instance_beacon"] =
            json!({"raid": false, "beacons_file": file.display().to_string(), "poll_s": 0.1});
    }
    let h = HostService::new(HostDeps {
        settings: fixture_settings(extra),
        base: crate_dir(),
        sink,
        bus: None,
        accounts: Some(Arc::new(Book)),
        share: None,
        features: Some(frontier_host::features::content_features()),
        placement: frontier_actor::Placement::Current,
        instance_mailbox: 4096,
        log_hex: false,
    })
    .unwrap();
    Arc::new(h)
}

fn note(sink: &Collect, n: &str) -> Vec<J> {
    sink.notes(n)
        .into_iter()
        .map(|(_, l)| {
            J::Object(
                l.fields
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect(),
            )
        })
        .collect()
}

/// One console (account `acc`, notice caps `caps`; None = no notice client) stands in the gateway bubble past the portal's
/// delay. -> (the chains, the portal gate lines)
async fn stand_in_gateway(
    tag: &str,
    acc: i64,
    caps: Option<&[&str]>,
    beacons: bool,
    exit_measured: bool,
    leave: bool,
) -> (Vec<J>, Vec<J>) {
    let (hub, server, dir) = hub(tag).await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir, beacons, exit_measured, leave);
    if let Some(b) = s.beacons.as_ref() {
        b.set_hub(hub.clone());
    }
    assert_eq!(s.beacons.is_some(), beacons, "the beacon layer composed");
    let me = xuid(acc);
    let mut _keep = None;
    if let Some(caps) = caps {
        let st = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (_rd, mut wr) = st.into_split();
        let hello = json!({"hello": {"player": me, "caps": caps}});
        wr.write_all(format!("SRX1 XUID {me}\n{hello}\n").as_bytes())
            .await
            .unwrap();
        for _ in 0..300 {
            if hub.caps(&me).len() == caps.len() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(hub.caps(&me).len(), caps.len(), "the hub has the hello");
        _keep = Some((_rd, wr));
    }
    let mut c = Console::new(acc as u64, (acc % 200) as u8, acc, Some(&me));
    let m = c.manager_request(40);
    s.on_message(c.dyn_link(), &m);
    let r = c.take();
    let host = u64::from_be_bytes(r[0].body[1..9].try_into().unwrap());
    let j = c.join(host);
    s.on_message(c.dyn_link(), &j);
    until("the join", || c.received() >= 3).await;
    let t = c.transfer(56, -1, 1, 4);
    s.on_message(c.dyn_link(), &t);
    let r = c.refresh(GATEWAY as i32);
    s.on_message(c.dyn_link(), &r);
    // the portal's delay is 0.3 s: wait well past it (the chain, or the gate's due line)
    for _ in 0..40 {
        if !note(&sink, "ah_chain").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let gated: Vec<J> = note(&sink, "instance")
        .into_iter()
        .filter(|n| n["portal"] == "gated" || n["leave"] == "gated")
        .collect();
    let out = (note(&sink, "ah_chain"), gated);
    drop(_keep);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_console_in_the_gateway_is_not_chained_by_the_walk_in_portal() {
    let (chains, gated) = stand_in_gateway(
        "prompt",
        301,
        Some(&["ghost_light", "markers", "prompt"]),
        true,
        true,
        false,
    )
    .await;
    assert!(
        chains.is_empty(),
        "no walk-in chain for a beacon console: {chains:?}"
    );
    assert!(!gated.is_empty(), "the portal gate's line");
    assert_eq!(gated[0]["beat"], json!("cosmo_portal_crota"), "{gated:?}");
    assert_eq!(gated[0]["gateway"], json!(GATEWAY), "{gated:?}");
    assert!(
        gated[0]["why"].as_str().unwrap_or("").starts_with("PT5-E2"),
        "{gated:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn console_without_the_prompt_cap_keeps_the_walk_in() {
    let (chains, gated) =
        stand_in_gateway("noprompt", 302, Some(&["markers"]), true, true, false).await;
    assert!(gated.is_empty(), "{gated:?}");
    assert_eq!(chains.len(), 1, "the walk-in chain: {chains:?}");
    assert_eq!(chains[0]["activity"], json!(346));
    assert_eq!(chains[0]["beat"], json!("cosmo_portal_crota"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_beacon_layer_the_walk_in_stands() {
    let (chains, gated) = stand_in_gateway(
        "nolayer",
        303,
        Some(&["ghost_light", "markers", "prompt"]),
        false,
        true,
        false,
    )
    .await;
    assert!(gated.is_empty(), "{gated:?}");
    assert_eq!(chains.len(), 1, "the walk-in chain: {chains:?}");
    assert_eq!(chains[0]["activity"], json!(346));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_console_keeps_the_walk_in_of_a_gateway_without_an_active_beacon() {
    let (chains, gated) = stand_in_gateway(
        "noexit",
        304,
        Some(&["ghost_light", "markers", "prompt"]),
        true,
        false,
        false,
    )
    .await;
    assert!(gated.is_empty(), "{gated:?}");
    assert_eq!(chains.len(), 1, "the walk-in chain (PT5E2-23): {chains:?}");
}

/// PT7 (`_gate_leave`): an area's own way back to the patrol (`cosmo_leave`) does not chain a console that leaves that area by its
/// exit beacon only (the prompt cap, the exit measured): the exit beacon is the only way out. Python: test_instance_beacon.py /
/// instance.txt PT7 (run 20261015T195801Z-play-patrol, the console sent back at 20:31:04 before the gate).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_console_is_not_sent_back_by_the_area_leave_beat() {
    let (chains, gated) = stand_in_gateway(
        "leave",
        305,
        Some(&["ghost_light", "markers", "prompt"]),
        true,
        true,
        true,
    )
    .await;
    assert!(
        chains.is_empty(),
        "no leave chain for an exit-beacon console: {chains:?}"
    );
    assert!(!gated.is_empty(), "the leave gate's line");
    assert_eq!(gated[0]["leave"], json!("gated"), "{gated:?}");
    assert_eq!(gated[0]["scenario"], json!("cosmo_patrols_1"), "{gated:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leave_beat_still_chains_a_console_without_the_prompt_cap() {
    let (chains, gated) =
        stand_in_gateway("leave_np", 306, Some(&["markers"]), true, true, true).await;
    assert!(gated.is_empty(), "{gated:?}");
    assert_eq!(chains.len(), 1, "the PT3 leave chain: {chains:?}");
    assert_eq!(chains[0]["activity"], json!(40));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn leave_beat_chains_when_the_area_exit_is_unmeasured() {
    let (chains, gated) = stand_in_gateway(
        "leave_nx",
        307,
        Some(&["ghost_light", "markers", "prompt"]),
        true,
        false,
        true,
    )
    .await;
    assert!(gated.is_empty(), "{gated:?}");
    assert_eq!(
        chains.len(),
        1,
        "exit_beacon_only needs the exit spot: {chains:?}"
    );
}
