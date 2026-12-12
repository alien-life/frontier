//! Y12 (AUDIT_A1 G2, PORTED-UNTESTED row "instance_fireteam_x360 leader_present (ENTER-1: a stranded member may leave alone)").
//! tools/y12_g2_leader_ref.py ran the REAL `leader_present` over fleet_ref.py's fakes (tests/data/y12_g2_leader.json). The beacon
//! layer enables a non-leader's exit beacon exactly when leader_present is False (`_stranded`, stranded_exit default true; the same
//! rule in beacon/mod.rs `stranded`). Here the same situations run on a real HostService (beacon + fireteam layers, a family-7
//! fireteam 802 -> 801, staging's shared instances; harness from tests/arrival.rs) and the member's exit prompt is read:
//! enabled "HOLD [X]" = leader not present, disabled "ONLY THE FIRETEAM LEADER CAN LEAVE" = present.
//! Cases: together, left (the leader's kind-14 leave), patrol (the leader in row 40), pending (the leader's launch into the member's
//! instance asked for, not joined).

#![allow(dead_code)]

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use frontier_shell::fireteams::{FireteamSource, Published};
use frontier_shell::notice_hub::NoticeHub;
use frontier_shell::{config, Core, Server, Services};
use serde_json::{json, Value as J};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

#[derive(Default)]
struct Teams {
    leaders: Mutex<HashMap<i64, i64>>,
}
impl FireteamSource for Teams {
    fn family7_leader(&self, a: i64) -> Option<i64> {
        self.leaders.lock().unwrap().get(&a).copied()
    }
    fn published(&self, _a: i64, _c: Option<i64>) -> Option<Published> {
        None
    }
}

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

async fn hub(tag: &str) -> (NoticeHub, Server, PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-y12l-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rules = dir.join("rules.json");
    std::fs::write(&rules, r#"{"rules": [{"name": "bap-gateway", "handler": "handlers/bap.py:handle", "settings": {}}]}"#).unwrap();
    let cfgf = dir.join("config.json");
    std::fs::write(&cfgf, r#"{"tcp_port": 0, "sniff_timeout": 0.3, "rules_reload_s": 0}"#).unwrap();
    let args: Vec<String> = [
        "--run-dir", &dir.display().to_string(), "--rules", &rules.display().to_string(), "--config", &cfgf.display().to_string(),
        "--rule-set", r#"bap-gateway.xdr_notice={"host": "127.0.0.1", "port": 0, "identity_from": ["127.0.0.1"]}"#,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let core = Core::open(config::load(&args, &HashMap::new()).unwrap()).unwrap();
    let hub = NoticeHub::new(core.notice.clone(), core.settings_rx.clone(), core.log.clone());
    let mut s = Services::stubs(&core.log);
    s.notice = Arc::new(hub.clone());
    let server = Server::start(core, s).await.unwrap();
    (hub, server, dir)
}

const ENTRY: [f64; 3] = [10.0, 20.0, 5.0];
const EXIT_C: [f64; 3] = [40.0, 20.0, 5.0];

fn scen_root(dir: &Path) -> PathBuf {
    let root = dir.join("scen");
    let src = crate_dir().join("tests/fixtures/scen/patrol");
    for (sub, name, row) in [("patrol", "cosmo_patrols_1", 40), ("crota", "act_cosmo_crota", 346)] {
        let d = root.join(sub);
        std::fs::create_dir_all(&d).unwrap();
        for f in ["sensors_b7.json", "sensors_b13.json"] {
            std::fs::copy(src.join(f), d.join(f)).unwrap();
        }
        let mut meta: J = serde_json::from_str(&std::fs::read_to_string(src.join("scenario.json")).unwrap()).unwrap();
        meta["name"] = json!(name);
        meta["activities"] = json!([row]);
        std::fs::write(d.join("scenario.json"), meta.to_string()).unwrap();
    }
    root
}

fn svc(sink: Arc<Collect>, dir: &Path, teams: Arc<Teams>) -> Arc<HostService> {
    let beacons = dir.join("beacons.json");
    std::fs::write(
        &beacons,
        json!({"radius_m": 3.0,
               "entries": {"crota": {"label": "OMNIGUL'S WILL", "prompt": "ENTER OMNIGUL'S WILL", "pos": ENTRY, "bubble": 7}},
               "exits": {"crota": {"label": "LEAVE OMNIGUL'S WILL", "prompt": "LEAVE OMNIGUL'S WILL", "pos": EXIT_C, "bubble": 7,
                                   "bubbles": [7], "scenario": "act_cosmo_crota"}}})
        .to_string(),
    )
    .unwrap();
    let areas = dir.join("areas.json");
    std::fs::write(
        &areas,
        json!({"crota": {"name": "Omnigul's Will", "scenario": "act_cosmo_crota", "start_bubble": 7, "land_bubble": 7,
                         "gateway_bubble": 7, "min_level": 1}})
        .to_string(),
    )
    .unwrap();
    let mut settings = fixture_settings(json!({
        "ah_bubble_protocol": "bt2", "ah_spawn_delay": 0.05, "ah_player_sensor": false,
        "ah_shared_instance": true,
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_handlers": ["instance_beacon_x360.py"],
        "xdr_fireteam_instance": {"stagger_s": 0.1},
        "xdr_instance_beacon": {"raid": false, "beacons_file": beacons.display().to_string(), "poll_s": 0.1},
        // staging's instance.txt has no return_zones key: the DEFAULTS stand
        "xdr_instance": {"patrol": "cosmo_patrols_1", "areas": ["crota"],
                         "areas_file": areas.display().to_string(), "settle_s": 0.3,
                         "inside": {"crota": [7]},
                         "place_poll_s": 0.05, "place_once_stable_s": 0.1, "place_once_verify_s": [0.2, 0.4]},
    }));
    settings.insert("ah_scenarios_dir".into(), json!(scen_root(dir).display().to_string()));
    Arc::new(
        HostService::new(HostDeps {
            settings,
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
        .unwrap()
        .with_fireteams(teams),
    )
}

#[derive(Clone)]
struct Client {
    pos: Arc<Mutex<[f64; 3]>>,
    prompts: Arc<Mutex<Vec<J>>>,
    wr: Arc<tokio::sync::Mutex<tokio::net::tcp::OwnedWriteHalf>>,
}

impl Client {
    async fn open(hub: &NoticeHub, port: u16, player: &str, at: [f64; 3]) -> Client {
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (rd, mut wr) = s.into_split();
        let hello = json!({"hello": {"player": player, "caps": ["ghost_light", "markers", "prompt"]}});
        wr.write_all(format!("SRX1 XUID {player}\n{hello}\n").as_bytes()).await.unwrap();
        let c = Client { pos: Arc::new(Mutex::new(at)), prompts: Arc::default(), wr: Arc::new(tokio::sync::Mutex::new(wr)) };
        let me = c.clone();
        tokio::spawn(async move {
            let mut rd = BufReader::new(rd);
            loop {
                let mut l = String::new();
                match rd.read_line(&mut l).await {
                    Ok(n) if n > 0 => {}
                    _ => return,
                }
                let Ok(v) = serde_json::from_str::<J>(&l) else { continue };
                let reply = match v["type"].as_str() {
                    Some("where") => {
                        let p = *me.pos.lock().unwrap();
                        json!({"reply": "where", "req": v["req"], "ok": true, "x": p[0], "y": p[1], "z": p[2]})
                    }
                    Some("teleport") => {
                        let g = [v["x"].as_f64().unwrap(), v["y"].as_f64().unwrap(), v["z"].as_f64().unwrap()];
                        *me.pos.lock().unwrap() = g;
                        json!({"reply": "teleport", "req": v["req"], "ok": true, "after": g, "tries": 1})
                    }
                    Some("prompt") => {
                        me.prompts.lock().unwrap().push(v.clone());
                        continue;
                    }
                    _ => continue,
                };
                let mut w = me.wr.lock().await;
                let _ = w.write_all(format!("{reply}\n").as_bytes()).await;
            }
        });
        for _ in 0..300 {
            if !hub.caps(player).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        c
    }
    fn at(&self, p: [f64; 3]) {
        *self.pos.lock().unwrap() = p;
    }
    async fn hold(&self, id: &J) {
        let mut w = self.wr.lock().await;
        w.write_all(format!("{}\n", json!({"event": "prompt_done", "id": id})).as_bytes()).await.unwrap();
    }
    async fn prompt(&self, text: &str) -> J {
        for _ in 0..500 {
            if let Some(p) =
                self.prompts.lock().unwrap().iter().rev().find(|p| p["text"].as_str().is_some_and(|t| t.starts_with(text)))
            {
                return p.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no prompt {text}: {:?}", self.prompts.lock().unwrap());
    }
}

fn note(sink: &Collect, n: &str) -> Vec<J> {
    sink.notes(n)
        .into_iter()
        .map(|(_, l)| J::Object(l.fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()))
        .collect()
}

async fn launch(s: &HostService, c: &mut Console, row: i16, bubble: i32) {
    let m = c.manager_request_as(row, true);
    s.on_message(c.dyn_link(), &m);
    let r = c.take();
    let host = u64::from_be_bytes(r[0].body[1..9].try_into().unwrap());
    let j = c.join(host);
    s.on_message(c.dyn_link(), &j);
    until("the join", || c.received() >= 3).await;
    let t = c.transfer(56, -1, 1, 4);
    s.on_message(c.dyn_link(), &t);
    let r = c.refresh(bubble);
    s.on_message(c.dyn_link(), &r);
    let t = c.transfer(-1, 56, 1, 0);
    s.on_message(c.dyn_link(), &t);
}

fn relink(c: &Console, id: u64, me: &str) -> Console {
    let mut n = Console::new(id, c.machine[7], c.account, Some(me));
    n.character = c.character;
    n
}


fn want(case: &str) -> bool {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/y12_g2_leader.json");
    let d: J = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    d["cases"].as_array().unwrap().iter().find(|c| c["case"] == case).unwrap()["leader_present"].as_bool().unwrap()
}

/// the member's newest exit prompt, 1.5 s after the situation is set (the beacon re-sends its prompt when it changes): (enabled, sub)
async fn exit_prompt(cl: &Client) -> (bool, String) {
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let p = cl.prompt("LEAVE OMNIGUL'S WILL").await;
    (p["enabled"].as_bool().unwrap_or(false), p["sub"].as_str().unwrap_or("").to_string())
}

struct World {
    s: Arc<HostService>,
    sink: Arc<Collect>,
    _server: Server,
    dir: PathBuf,
    lead: Console,
    lead_cl: Client,
    m: Console,
    m_cl: Client,
}

async fn world(tag: &str) -> World {
    let (hub, server, dir) = hub(tag).await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    teams.leaders.lock().unwrap().insert(802, 801);
    let s = svc(sink.clone(), &dir, teams);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let lead_cl = Client::open(&hub, port, &xuid(801), [0.0, 0.0, 0.0]).await;
    let m_cl = Client::open(&hub, port, &xuid(802), EXIT_C).await;
    World {
        s,
        sink,
        _server: server,
        dir,
        lead: Console::new(8010, 81, 801, Some(&xuid(801))),
        lead_cl,
        m: Console::new(8020, 82, 802, Some(&xuid(802))),
        m_cl,
    }
}

/// -> (python leader_present, rust leader_present read from the prompt: disabled = present)
async fn run(case: &str) -> (bool, bool, String) {
    let mut w = world(case).await;
    match case {
        "together" | "left" | "pending" => {
            if case != "pending" {
                launch(&w.s, &mut w.lead, 346, 7).await;
            }
            launch(&w.s, &mut w.m, 346, 7).await;
            if case == "left" {
                let l = w.lead.leave();
                w.s.on_message(w.lead.dyn_link(), &l);
            }
            if case == "pending" {
                // the leader's launch into the member's instance: asked for (BAP 0x06), not joined
                let m = w.lead.manager_request_as(346, true);
                w.s.on_message(w.lead.dyn_link(), &m);
                let r = w.lead.take();
                assert!(!r.is_empty(), "the leader's manager reply");
                // the launch is under way INTO the member's instance (Python: inst.pending holds the leader)
                let facts = w.s.registry.all_facts();
                assert!(
                    facts.iter().any(|f| f.pending >= 1 && f.members.iter().any(|m| m.account_id == Some(802))),
                    "the leader's pending launch is not on the member's instance: {facts:?}"
                );
            }
        }
        "patrol" => {
            launch(&w.s, &mut w.lead, 40, 7).await;
            launch(&w.s, &mut w.m, 346, 7).await;
        }
        other => panic!("{other}"),
    }
    let _ = &w.lead_cl;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (enabled, sub) = exit_prompt(&w.m_cl).await;
    let _ = std::fs::remove_dir_all(&w.dir);
    (want(case), !enabled, sub)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn together_leader_present() {
    let (py, rs, sub) = run("together").await;
    assert_eq!(rs, py, "rust prompt sub {sub:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn left_leader_not_present() {
    let (py, rs, sub) = run("left").await;
    assert_eq!(rs, py, "rust prompt sub {sub:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn patrol_leader_not_present() {
    let (py, rs, sub) = run("patrol").await;
    assert_eq!(rs, py, "rust prompt sub {sub:?}");
}

/// Y12 found this DIFFERS (view() counted live members only); Y14 fixed it: the instance's pending launches count too
/// (`inst.pending`, the registry's pending_accounts_of_host). See NOTES_Y12.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pending_launch_counts_as_present() {
    let (py, rs, sub) = run("pending").await;
    assert_eq!(rs, py, "rust prompt sub {sub:?}");
}
