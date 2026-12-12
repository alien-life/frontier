//! Y12 (AUDIT_A1 G2, PORTED-UNTESTED row "fireteam_x360 PF2-10 colocated_reserve (wait 3 s)", staging l.919).
//! tools/y12_g2_colocated_ref.py ran the REAL fireteam_x360.py guard / note_colocated_claim / co_located / _colocated_leave /
//! reserve_joiner over fakes (tests/data/y12_g2_colocated.json). Here every case runs on a real HostService (frontier-host's fake
//! consoles, staging's shared instances) whose registry feeds a [`FireteamLayer`] (ServerSource with the registry, its leave
//! listener installed as lib.rs does) and an in-memory account book: the guard's answer for (joiner, leader), the joiner's kind-14
//! leave (or a closed link), the server's reservation after the wait. Compared: the guard's result and the sequence of
//! colocated_reserve / join_* lines (what, step, why); for "reserved" also the reservation in the leader's instance.
//! The wait is shortened (0.3 s; 1.0 s for the rejoin case) and the leave_seen line's wait_s must be that setting; the default
//! (3.0, colocated_reserve off) is compared separately. The "invite_invited" case (a broker invite) is left to tests/broker_ref.rs.

#[path = "../../frontier-host/tests/common/mod.rs"]
mod host_common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use frontier_host::{Collect, HostDeps, HostService};
use frontier_server::broker::Broker;
use frontier_server::broker_facts::{FireteamCfg, FireteamLayer, ServerSource};
use frontier_world::{Account, AccountBook, World};
use host_common::Console;
use serde_json::{json, Value as J};

const LEADER: &str = "0009000000A00001";
const JOINER: &str = "0009000000A00002";

fn doc() -> J {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/y12_g2_colocated.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn host_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../frontier-host")
}

fn account(id: u64, xuid: &str) -> Account {
    let pid = frontier_world::model::xuid_platform_id(xuid, 36).unwrap();
    let mut a = Account::new(id, &pid, 0.0);
    a.characters = vec![json!({"id": id * 10 + 1}).as_object().unwrap().clone()];
    a
}

fn host(shared: bool) -> Arc<HostService> {
    let settings = json!({
        "ah_scenarios_dir": host_dir().join("tests/fixtures/scen").display().to_string(),
        "ah_host_name": "frontier_test_host",
        "ah_shared_instance": shared, "ah_bubble_protocol": "bt2",
        // staging (settings_aws.txt l.855): the instance takes reservations
        "ah_reservations": true,
    })
    .as_object()
    .cloned()
    .unwrap();
    Arc::new(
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
    )
}

async fn launch(svc: &HostService, c: &mut Console) -> u64 {
    let m = c.manager_request(40);
    svc.on_message(c.dyn_link(), &m);
    let host = u64::from_be_bytes(c.take()[0].body[1..9].try_into().unwrap());
    let j = c.join(host);
    svc.on_message(c.dyn_link(), &j);
    host_common::until("the join", || c.received() >= 2).await;
    host
}

fn logger(tag: &str) -> (frontier_shell::log::Logger, PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-y12-coloc-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("server.jsonl");
    let l = frontier_shell::log::Logger::open(
        &p,
        256,
        frontier_shell::log::BlobPolicy {
            hex: false,
            limit: 0,
        },
    )
    .unwrap();
    (l, p)
}

/// the fireteam lines of the log: (what, step, why) of colocated_reserve / join_*
fn lines(path: &PathBuf) -> Vec<J> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<J>(l).ok())
        .filter(|v| v["note"] == "fireteam")
        .filter(|v| {
            v["what"]
                .as_str()
                .is_some_and(|w| w.starts_with("colocated_reserve") || w.starts_with("join_"))
        })
        .map(|v| json!({"what": v["what"], "step": v["step"], "why": v["why"]}))
        .collect()
}

/// -> (guard, lines, the leave_seen line's wait_s, the reservation of the joiner in the leader's instance)
async fn run(c: &J) -> (bool, Vec<J>, Option<f64>, bool) {
    let name = c["case"].as_str().unwrap();
    let wait = if name == "rejoined" { 1.0 } else { 0.3 };
    let mut ft = c["cfg"].clone();
    ft["colocated_reserve_wait_s"] = json!(wait);
    ft["broker"] = json!({"bind": "127.0.0.1", "port": 0, "auto_invite": false});
    let settings = json!({"xdr_handlers": ["fireteam_x360.py"], "xdr_fireteam": ft});
    let cfg = FireteamCfg::from_settings(settings.as_object().unwrap()).unwrap();
    let book = AccountBook::in_memory();
    book.commit(&account(11, LEADER));
    book.commit(&account(12, JOINER));
    let world = Arc::new(World::new(book));
    for (m, l) in c["leaders"].as_object().unwrap() {
        world
            .fireteams()
            .leaders
            .insert(m.parse().unwrap(), l.as_u64().unwrap());
    }
    let svc = host(!c["joiner_elsewhere"].as_bool().unwrap());
    let src = Arc::new(ServerSource {
        world: Arc::downgrade(&world),
        registry: Some(svc.registry.clone()),
        fixed_host: None,
        started: frontier_server::broker_facts::now_s() - 10.0,
        left_at: Default::default(),
        orbit_on: std::sync::atomic::AtomicBool::new(false),
        orbit_max_age_s: 600.0,
        online_fn: Default::default(),
        member_fn: cfg.colocated_reserve,
    });
    let broker = Arc::new(Broker::new(
        src.clone(),
        vec![7u8; 32],
        cfg.broker.clone().unwrap().cfg,
        None,
    ));
    let (log, path) = logger(name);
    let layer = Arc::new(FireteamLayer::new(cfg, Some(broker), src, log.clone()));
    let l2 = layer.clone();
    svc.registry
        .add_leave_listener(Arc::new(move |left| l2.on_leave(left)));
    let mut lead = Console::new(1, 0x0B, 11, Some(LEADER));
    let mut joiner = Console::new(2, 0x0C, 12, Some(JOINER));
    let h = launch(&svc, &mut lead).await;
    let hj = launch(&svc, &mut joiner).await;
    // a third console in the leader's instance (keeps it alive when the leader leaves, as in the Python fake)
    let mut other = Console::new(4, 0x0D, 13, Some("0009000000A00003"));
    let m = other.manager_request(40);
    svc.on_message(other.dyn_link(), &m);
    let _ = other.take();
    let j = other.join(h);
    svc.on_message(other.dyn_link(), &j);
    host_common::until("the third console", || other.received() >= 1).await;
    assert_eq!(
        h == hj,
        !c["joiner_elsewhere"].as_bool().unwrap(),
        "{name}: the instances"
    );
    host_common::until("both in the registry", || {
        svc.registry
            .all_facts()
            .iter()
            .map(|f| f.members.len())
            .sum::<usize>()
            == 3
    })
    .await;
    let ok = layer.guard(JOINER, LEADER);
    if c["why"].as_str().unwrap().starts_with("peer_leave_request") {
        let l = joiner.leave();
        svc.on_message(joiner.dyn_link(), &l);
    } else {
        svc.on_closed(joiner.link.id);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    if c["leader_leaves"].as_bool().unwrap() {
        let l = lead.leave();
        svc.on_message(lead.dyn_link(), &l);
    }
    if c["rejoin"].as_bool().unwrap() {
        let mut j2 = Console::new(3, 0x0C, 12, Some(JOINER));
        let m = j2.manager_request(40);
        svc.on_message(j2.dyn_link(), &m);
        let _ = j2.take();
        let j = j2.join(h);
        svc.on_message(j2.dyn_link(), &j);
        host_common::until("the rejoin", || j2.received() >= 1).await;
    }
    tokio::time::sleep(Duration::from_secs_f64(wait + 0.5)).await;
    let reserved = svc
        .registry
        .all_facts()
        .iter()
        .any(|f| f.host_id == h && f.reservations.iter().any(|r| r.2 == 121));
    log.flush().await;
    let got = lines(&path);
    let wait_seen = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<J>(l).ok())
        .find(|v| v["step"] == "leave_seen")
        .and_then(|v| v["wait_s"].as_f64());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
    (ok, got, wait_seen, reserved)
}

async fn case(name: &str) {
    let d = doc();
    let c = d["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["case"] == name)
        .unwrap()
        .clone();
    let (ok, got, wait_seen, reserved) = run(&c).await;
    assert_eq!(ok, c["guard"].as_bool().unwrap(), "{name}: the guard");
    assert_eq!(
        J::Array(got.clone()),
        c["lines"],
        "{name}: rust lines {got:#?} python {:#}",
        c["lines"]
    );
    assert_eq!(
        wait_seen.is_some(),
        !c["timer_s"].is_null(),
        "{name}: the timer"
    );
    if let Some(w) = wait_seen {
        assert_eq!(
            w,
            if name == "rejoined" { 1.0 } else { 0.3 },
            "{name}: wait_s"
        );
    }
    if c["result"] == "reserved" {
        assert!(
            reserved,
            "{name}: the joiner's reservation in the leader's instance"
        );
    }
}

#[test]
fn defaults_equal_the_python() {
    // fireteam_x360 DEFAULTS: colocated_reserve false, colocated_reserve_wait_s 3.0; CLAIM_WINDOW_S 900
    let cfg = FireteamCfg::from_settings(
        json!({"xdr_handlers": ["fireteam_x360.py"], "xdr_fireteam": {}})
            .as_object()
            .unwrap(),
    );
    if let Some(cfg) = cfg {
        assert!(!cfg.colocated_reserve);
        assert_eq!(cfg.colocated_reserve_wait_s, 3.0);
    }
    let cfg = FireteamCfg::from_settings(
        json!({"xdr_handlers": ["fireteam_x360.py"], "xdr_fireteam": {"colocated_reserve": true}})
            .as_object()
            .unwrap(),
    )
    .unwrap();
    assert!(cfg.colocated_reserve);
    assert_eq!(cfg.colocated_reserve_wait_s, 3.0);
    assert_eq!(doc()["claim_window_s"], json!(900.0));
}

macro_rules! cases {
    ($($f:ident => $n:literal),* $(,)?) => {$(
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn $f() {
            case($n).await;
        }
    )*};
}

cases! {
    reserved => "reserved",
    not_kind14 => "not_kind14",
    already_in_fireteam => "already_in_fireteam",
    leader_gone => "leader_gone",
    rejoined => "rejoined",
    colocated_off => "colocated_off",
    invite_no_invite => "invite_no_invite",
    open_full => "open_full",
    not_colocated => "not_colocated",
}
