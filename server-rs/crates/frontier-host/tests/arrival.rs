//! Y7 (L1b run 20261028T123850Z-pt8t1-l1brb4, board 2026-10-28 16:05Z (a)): the Rust host entered Omnigul's Will by its beacon but
//! never placed the arrival nor said "INSTANCE: OMNIGUL'S WILL". The Python reference (run 20261028T090626Z-pt8t1-l1pb1, t00009):
//! `instance` place=arrival {area crota, bubble 10, entry} -> notice show {id arrive, "INSTANCE: OMNIGUL'S WILL", ttl 5} -> place=wait
//! -> place=landed {dist 8.31, mode once} -> place=write -> place=written -> place=done {mode once}.
//!
//! Assembled like tests/beacon_player.rs (the shell's notice port with a real NoticeHub, a notice client with the prompt cap that
//! answers `where` from a position it keeps and `teleport` by moving there, the HostService with the beacon + fireteam layers and
//! staging's shared instances). The fixture's patrol scenario is copied as the area scenarios (rows 346 Omnigul's Will, 144 the Last
//! Array, 324 Rasputin's Bunker), land bubble 7:
//! * Omnigul's Will: the arrival placed once in the land bubble (landed 9 m away -> one teleport -> verified -> done ok), the notice;
//! * the Last Array: its leave beacon is in another bubble (13): a transfer order first, the placement once the link stands there;
//! * Rasputin: the exit says arrive=spawn: skipped, no `where`; the notice still shows;
//! * the whole loop: patrol entry beacon -> 346 -> arrival -> exit beacon -> the return launch of row 40 -> the back moment (the
//!   exact return's placement at the captured entry point, need_spawn) and "THE COSMODROME".

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use frontier_shell::notice_hub::NoticeHub;
use frontier_shell::{config, Core, Server, Services};
use serde_json::{json, Value as J};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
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

async fn hub(tag: &str) -> (NoticeHub, Server, PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-y7-{tag}-{}", std::process::id()));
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

/// the patrol entry beacon of Omnigul's Will (patrol bubble 7) and its leave beacon in the instance (bubble 7)
const ENTRY: [f64; 3] = [10.0, 20.0, 5.0];
const EXIT_C: [f64; 3] = [40.0, 20.0, 5.0];
const EXIT_A: [f64; 3] = [-30.0, 5.0, 2.0];
const EXIT_R: [f64; 3] = [70.0, 70.0, 1.0];

/// a scenarios root: the fixture's patrol + copies of it as the area scenarios
fn scen_root(dir: &Path) -> PathBuf {
    let root = dir.join("scen");
    let src = crate_dir().join("tests/fixtures/scen/patrol");
    for (sub, name, row) in [
        ("patrol", "cosmo_patrols_1", 40),
        ("crota", "act_cosmo_crota", 346),
        ("array", "act_cosmo_array", 144),
        ("rasputin", "act_cosmo_rasputin", 324),
    ] {
        let d = root.join(sub);
        std::fs::create_dir_all(&d).unwrap();
        for f in ["sensors_b7.json", "sensors_b13.json"] {
            std::fs::copy(src.join(f), d.join(f)).unwrap();
        }
        let mut meta: J =
            serde_json::from_str(&std::fs::read_to_string(src.join("scenario.json")).unwrap())
                .unwrap();
        meta["name"] = json!(name);
        meta["activities"] = json!([row]);
        std::fs::write(d.join("scenario.json"), meta.to_string()).unwrap();
    }
    root
}

fn svc(sink: Arc<Collect>, dir: &Path) -> Arc<HostService> {
    svc_with(sink, dir, false)
}

/// FIX-LA's spawn zone of the Last Array's leave beacon in the fixture (beacons.json exits.array.arrive_zone)
const ZONE_A: &str = "D8D69CF6";

/// `fixla`: the Last Array as staging has it - launched in its own bubble (7), its land bubble another (9), its leave beacon in a
/// third (13) with an `arrive_zone`, and the scenario's `cosmo_arrive` beat (on the launch bubble, a transfer to the land bubble,
/// "self", once per instance: sandbox_roam.json act_cosmo_m4_dome_c@cosmo beats[0], delay 14 s -> 1 s); Rasputin launched in its
/// leave beacon's bubble (7) with another land bubble (13), as staging's (start 18 = exit 18, land 17).
fn svc_with(sink: Arc<Collect>, dir: &Path, fixla: bool) -> Arc<HostService> {
    let beacons = dir.join("beacons.json");
    std::fs::write(
        &beacons,
        json!({"radius_m": 3.0,
               "entries": {"crota": {"label": "OMNIGUL'S WILL", "prompt": "ENTER OMNIGUL'S WILL", "pos": ENTRY, "bubble": 7}},
               "exits": {"crota": {"label": "LEAVE OMNIGUL'S WILL", "prompt": "LEAVE OMNIGUL'S WILL", "pos": EXIT_C, "bubble": 7,
                                   "bubbles": [7], "scenario": "act_cosmo_crota"},
                         "array": {"label": "LEAVE THE LAST ARRAY", "prompt": "LEAVE THE LAST ARRAY", "pos": EXIT_A, "bubble": 13,
                                   "bubbles": [13], "scenario": "act_cosmo_array"},
                         "rasputin": {"label": "LEAVE RASPUTIN'S BUNKER", "prompt": "LEAVE RASPUTIN'S BUNKER", "pos": EXIT_R,
                                      "bubble": 7, "bubbles": [7], "scenario": "act_cosmo_rasputin", "arrive": "spawn",
                                      "at_arrival": true}}})
        .to_string(),
    )
    .unwrap();
    if fixla {
        let mut b: J = serde_json::from_str(&std::fs::read_to_string(&beacons).unwrap()).unwrap();
        b["exits"]["array"]["arrive_zone"] = json!(ZONE_A);
        std::fs::write(&beacons, b.to_string()).unwrap();
    }
    let areas = dir.join("areas.json");
    std::fs::write(
        &areas,
        json!({"crota": {"name": "Omnigul's Will", "scenario": "act_cosmo_crota", "start_bubble": 7, "land_bubble": 7,
                         "gateway_bubble": 7, "min_level": 1},
               "array": {"name": "The Last Array", "scenario": "act_cosmo_array", "start_bubble": 7, "land_bubble": 7,
                         "gateway_bubble": 13, "min_level": 1},
               "rasputin": {"name": "Rasputin's bunker", "scenario": "act_cosmo_rasputin", "start_bubble": 7, "land_bubble": 7,
                            "gateway_bubble": 13, "min_level": 1}})
        .to_string(),
    )
    .unwrap();
    if fixla {
        let mut a: J = serde_json::from_str(&std::fs::read_to_string(&areas).unwrap()).unwrap();
        a["array"]["land_bubble"] = json!(9);
        a["rasputin"]["land_bubble"] = json!(13);
        std::fs::write(&areas, a.to_string()).unwrap();
    }
    let mut settings = fixture_settings(json!({
        "ah_bubble_protocol": "bt2", "ah_spawn_delay": 0.05, "ah_player_sensor": false,
        "ah_shared_instance": true,
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_handlers": ["instance_beacon_x360.py"],
        "xdr_fireteam_instance": {"stagger_s": 0.1},
        "xdr_instance_beacon": {"raid": false, "beacons_file": beacons.display().to_string(), "poll_s": 0.1},
        // staging's instance.txt, shortened timings (settle 3 s -> 0.3 s, the placement's poll / stillness)
        "xdr_instance": {"patrol": "cosmo_patrols_1", "areas": ["array", "crota", "rasputin"],
                         "areas_file": areas.display().to_string(), "settle_s": 0.3,
                         "inside": {"crota": [7], "array": [7, 13], "rasputin": [7]},
                         "place_poll_s": 0.05, "place_once_stable_s": 0.1, "place_once_verify_s": [0.2, 0.4],
                         "return_zones": {"crota": {"bubble": 7, "zone": "D8D69CF0"}}},
    }));
    settings.insert(
        "ah_scenarios_dir".into(),
        json!(scen_root(dir).display().to_string()),
    );
    if fixla {
        settings.insert(
            "ah_script".into(),
            json!([{"name": "sandbox:act_cosmo_array@cosmo:cosmo_arrive", "on": {"event": "bubble", "bubble": 7},
                    "delay": 1.0, "transfer": {"bubble": 9}}]),
        );
        if let Some(x) = settings.get_mut("xdr_instance").and_then(J::as_object_mut) {
            x.insert("arrive_start_s".into(), json!(0.5));
        }
    }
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
        .unwrap(),
    )
}

/// A Xenia notice client: answers `where` from `pos`, `teleport` by moving `pos` there (unless `refuse`), keeps the prompts.
#[derive(Clone)]
struct Client {
    pos: Arc<Mutex<[f64; 3]>>,
    wheres: Arc<Mutex<u32>>,
    teleports: Arc<Mutex<Vec<J>>>,
    prompts: Arc<Mutex<Vec<J>>>,
    wr: Arc<tokio::sync::Mutex<tokio::net::tcp::OwnedWriteHalf>>,
}

impl Client {
    async fn open(hub: &NoticeHub, port: u16, player: &str, at: [f64; 3]) -> Client {
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (rd, mut wr) = s.into_split();
        let hello =
            json!({"hello": {"player": player, "caps": ["ghost_light", "markers", "prompt"]}});
        wr.write_all(format!("SRX1 XUID {player}\n{hello}\n").as_bytes())
            .await
            .unwrap();
        let c = Client {
            pos: Arc::new(Mutex::new(at)),
            wheres: Arc::default(),
            teleports: Arc::default(),
            prompts: Arc::default(),
            wr: Arc::new(tokio::sync::Mutex::new(wr)),
        };
        let me = c.clone();
        tokio::spawn(async move {
            let mut rd = BufReader::new(rd);
            loop {
                let mut l = String::new();
                match rd.read_line(&mut l).await {
                    Ok(n) if n > 0 => {}
                    _ => return,
                }
                let Ok(v) = serde_json::from_str::<J>(&l) else {
                    continue;
                };
                let reply = match v["type"].as_str() {
                    Some("where") => {
                        *me.wheres.lock().unwrap() += 1;
                        let p = *me.pos.lock().unwrap();
                        json!({"reply": "where", "req": v["req"], "ok": true, "x": p[0], "y": p[1], "z": p[2]})
                    }
                    Some("teleport") => {
                        let g = [
                            v["x"].as_f64().unwrap(),
                            v["y"].as_f64().unwrap(),
                            v["z"].as_f64().unwrap(),
                        ];
                        me.teleports.lock().unwrap().push(v.clone());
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
        assert_eq!(hub.caps(player).len(), 3, "the hub has the hello");
        c
    }
    fn at(&self, p: [f64; 3]) {
        *self.pos.lock().unwrap() = p;
    }
    async fn hold(&self, id: &J) {
        let mut w = self.wr.lock().await;
        w.write_all(format!("{}\n", json!({"event": "prompt_done", "id": id})).as_bytes())
            .await
            .unwrap();
    }
    /// the newest prompt whose text starts with `text`, within 5 s
    async fn prompt(&self, text: &str) -> J {
        for _ in 0..500 {
            if let Some(p) = self
                .prompts
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|p| p["text"].as_str().is_some_and(|t| t.starts_with(text)))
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

/// the placement / notice `instance` lines, as "place:<step>" / "notice:<id>" in order
fn moments(sink: &Collect) -> Vec<(String, J)> {
    note(sink, "instance")
        .into_iter()
        .filter_map(|n| {
            if let Some(p) = n["place"].as_str() {
                Some((format!("place:{p}"), n))
            } else if n["notice"] == "show" {
                Some((format!("notice:{}", n["id"].as_str().unwrap_or("")), n))
            } else {
                None
            }
        })
        .collect()
}

async fn wait_for(sink: &Collect, what: &str, secs: u64) {
    for _ in 0..secs * 50 {
        if moments(sink).iter().any(|(k, _)| k == what) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("no {what}: {:?}", moments(sink));
}

/// a launch of `row` and the console standing in `bubble` (the arrival report, the snapshot's refresh)
async fn launch(s: &HostService, c: &mut Console, row: i16, bubble: i32) -> u64 {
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
    host
}

/// a new console link (a launch is a new host link, as the game's)
fn relink(c: &Console, id: u64, me: &str) -> Console {
    let mut n = Console::new(id, c.machine[7], c.account, Some(me));
    n.character = c.character;
    n
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn omnigul_arrival_is_placed_once_and_says_instance() {
    let (hub, server, dir) = hub("crota").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let me = xuid(701);
    // the body lands 9 m from the leave beacon (the Python run: 8.31 m, over place_skip_m 8)
    let landed = [EXIT_C[0] - 9.0, EXIT_C[1], EXIT_C[2]];
    let cl = Client::open(&hub, port, &me, landed).await;
    let mut c = Console::new(701, 71, 701, Some(&me));
    launch(&s, &mut c, 346, 7).await;
    wait_for(&sink, "place:done", 6).await;
    let m = moments(&sink);
    let keys: Vec<&str> = m.iter().map(|(k, _)| k.as_str()).collect();
    // the Python's order (l1pb1 seq 1581-1661): arrival, notice, (wait), landed, write, written, verify..., done
    let pos = |k: &str| {
        keys.iter()
            .position(|x| *x == k)
            .unwrap_or_else(|| panic!("{k}: {keys:?}"))
    };
    assert!(pos("place:arrival") < pos("notice:arrive"), "{keys:?}");
    assert!(pos("notice:arrive") < pos("place:landed"), "{keys:?}");
    assert!(pos("place:landed") < pos("place:write"), "{keys:?}");
    assert!(pos("place:write") < pos("place:written"), "{keys:?}");
    assert!(pos("place:written") < pos("place:done"), "{keys:?}");
    let get = |k: &str| m.iter().find(|(x, _)| x == k).unwrap().1.clone();
    let a = get("place:arrival");
    assert_eq!(a["area"], json!("crota"), "{a}");
    assert_eq!(a["bubble"], json!(7), "{a}");
    assert_eq!(a["entry"], json!(EXIT_C), "{a}");
    let n = get("notice:arrive");
    assert_eq!(n["title"], json!("INSTANCE: OMNIGUL'S WILL"), "{n}");
    assert_eq!(n["ttl_s"], json!(5.0), "{n}");
    assert_eq!(n["spawned"], json!(true), "{n}");
    let l = get("place:landed");
    assert_eq!(l["for"], json!("arrival"), "{l}");
    assert_eq!(l["mode"], json!("once"), "{l}");
    assert_eq!(l["dist"], json!(9.0), "{l}");
    let w = get("place:written");
    assert_eq!(w["ok"], json!(true), "{w}");
    let d = get("place:done");
    assert_eq!(d["ok"], json!(true), "{d}");
    assert_eq!(d["writes"], json!(1), "{d}");
    assert_eq!(d["mode"], json!("once"), "{d}");
    assert_eq!(cl.teleports.lock().unwrap().len(), 1, "one teleport");
    let t = cl.teleports.lock().unwrap()[0].clone();
    assert_eq!(
        [t["x"].clone(), t["y"].clone(), t["z"].clone()],
        [json!(40.0), json!(20.0), json!(5.0)]
    );
    // once per trip: a walk out and back in does not place again, nor say INSTANCE again
    let r = c.refresh(13);
    s.on_message(c.dyn_link(), &r);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let r = c.refresh(7);
    s.on_message(c.dyn_link(), &r);
    tokio::time::sleep(Duration::from_millis(800)).await;
    let m = moments(&sink);
    assert_eq!(
        m.iter().filter(|(k, _)| k == "place:arrival").count(),
        1,
        "{m:?}"
    );
    assert_eq!(
        m.iter().filter(|(k, _)| k == "notice:arrive").count(),
        1,
        "{m:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_array_arrival_orders_the_leave_beacon_bubble_first() {
    let (hub, server, dir) = hub("array").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let me = xuid(702);
    let cl = Client::open(&hub, port, &me, [0.0, 0.0, 0.0]).await;
    let mut c = Console::new(702, 72, 702, Some(&me));
    launch(&s, &mut c, 144, 7).await;
    for _ in 0..200 {
        if moments(&sink)
            .iter()
            .any(|(k, n)| k == "place:arrival" && n.get("transfer_to").is_some())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let m = moments(&sink);
    let a = m
        .iter()
        .find(|(k, _)| k == "place:arrival")
        .unwrap_or_else(|| panic!("{m:?}"))
        .1
        .clone();
    assert_eq!(a["transfer_to"], json!(13), "{a}");
    assert_eq!(a["queued"], json!(true), "{a}");
    assert_eq!(a["entry"], json!(EXIT_A), "{a}");
    assert!(*cl.wheres.lock().unwrap() > 0, "the beacons poll");
    assert!(
        !m.iter().any(|(k, _)| k == "place:landed"),
        "no placement before the transfer: {m:?}"
    );
    // the console takes the order: it reports its arrival in bubble 13 and stands there, 1 m from the leave beacon
    cl.at([EXIT_A[0] + 1.0, EXIT_A[1], EXIT_A[2]]);
    let r = c.refresh(13);
    s.on_message(c.dyn_link(), &r);
    let t = c.transfer(-1, 13 << 3, 2, 0);
    s.on_message(c.dyn_link(), &t);
    wait_for(&sink, "place:done", 6).await;
    let m = moments(&sink);
    let arr: Vec<&J> = m
        .iter()
        .filter(|(k, _)| k == "place:arrival")
        .map(|(_, n)| n)
        .collect();
    assert_eq!(arr.len(), 2, "{m:?}");
    assert_eq!(arr[1]["bubble"], json!(13), "{:?}", arr[1]);
    assert!(arr[1].get("arrived_after_s").is_some(), "{:?}", arr[1]);
    let d = &m.iter().find(|(k, _)| k == "place:done").unwrap().1;
    assert_eq!(
        d["ok"],
        json!(true),
        "within place_skip_m: done, no write: {d}"
    );
    assert_eq!(d["writes"], json!(0), "{d}");
    assert!(cl.teleports.lock().unwrap().is_empty());
    let n = &m
        .iter()
        .find(|(k, _)| k == "notice:arrive")
        .unwrap_or_else(|| panic!("{m:?}"))
        .1;
    assert_eq!(n["title"], json!("INSTANCE: THE LAST ARRAY"), "{n}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rasputin_arrives_at_the_games_spawn() {
    let (hub, server, dir) = hub("rasputin").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let me = xuid(703);
    let cl = Client::open(&hub, port, &me, [0.0, 0.0, 0.0]).await;
    let mut c = Console::new(703, 73, 703, Some(&me));
    launch(&s, &mut c, 324, 7).await;
    wait_for(&sink, "notice:arrive", 6).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let m = moments(&sink);
    let a = &m
        .iter()
        .find(|(k, _)| k == "place:arrival")
        .unwrap_or_else(|| panic!("{m:?}"))
        .1;
    assert_eq!(a["skipped"], json!(true), "{a}");
    assert!(a["why"].as_str().unwrap().contains("arrive=spawn"), "{a}");
    assert!(
        !m.iter()
            .any(|(k, _)| k == "place:landed" || k == "place:done"),
        "{m:?}"
    );
    assert!(cl.teleports.lock().unwrap().is_empty());
    let n = &m.iter().find(|(k, _)| k == "notice:arrive").unwrap().1;
    assert_eq!(n["title"], json!("INSTANCE: RASPUTIN'S BUNKER"), "{n}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// the loop: the patrol's entry beacon -> 346 (arrival) -> its exit beacon -> the return launch of row 40 -> the back moment
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exit_beacon_return_places_at_the_entry_and_says_the_cosmodrome() {
    let (hub, server, dir) = hub("loop").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let me = xuid(704);
    let cl = Client::open(&hub, port, &me, ENTRY).await;
    // 1. the patrol: no area yet, so no back moment
    let mut c = Console::new(704, 74, 704, Some(&me));
    launch(&s, &mut c, 40, 7).await;
    let p = cl.prompt("ENTER OMNIGUL'S WILL").await;
    cl.hold(&p["id"]).await;
    until("the entry", || {
        !note(&sink, "instance_beacon_entry").is_empty()
    })
    .await;
    let e = note(&sink, "instance_beacon_entry").remove(0);
    assert_eq!(e["ok"], json!(true), "{e}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !moments(&sink).iter().any(|(k, _)| k == "notice:back"),
        "{:?}",
        moments(&sink)
    );
    // 2. the instance (a new host link), standing on the leave beacon
    cl.at(EXIT_C);
    let mut c2 = relink(&c, 7041, &me);
    let l = c.leave();
    s.on_message(c.dyn_link(), &l);
    launch(&s, &mut c2, 346, 7).await;
    wait_for(&sink, "place:done", 6).await;
    let p = cl.prompt("LEAVE OMNIGUL'S WILL").await;
    cl.hold(&p["id"]).await;
    for _ in 0..250 {
        if note(&sink, "instance")
            .iter()
            .any(|n| n["return"] == "chain")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let ret = note(&sink, "instance")
        .into_iter()
        .find(|n| n["return"] == "chain");
    assert!(
        ret.is_some(),
        "the exit's return: {:?} {:?}",
        note(&sink, "instance_beacon_exit"),
        note(&sink, "fireteam_instance")
    );
    // 3. the return launch (row 40 again, a new link), spawning 2 m from the entry beacon (the return zone)
    cl.at([ENTRY[0] + 2.0, ENTRY[1], ENTRY[2]]);
    let mut c3 = relink(&c, 7042, &me);
    let l = c2.leave();
    s.on_message(c2.dyn_link(), &l);
    launch(&s, &mut c3, 40, 7).await;
    let launch_line = note(&sink, "instance")
        .into_iter()
        .find(|n| n["return"] == "launch");
    assert!(
        launch_line.is_some(),
        "the return launch: {:?}",
        note(&sink, "instance")
    );
    wait_for(&sink, "notice:back", 6).await;
    // the exact return waits for the body's first spawn (need_spawn)
    let inc = incident(&[214, 1277, 721]);
    let m = c3.notification(18, &inc);
    s.on_message(c3.dyn_link(), &m);
    for _ in 0..300 {
        if moments(&sink)
            .iter()
            .any(|(k, n)| k == "place:done" && n["for"] == "return")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let m = moments(&sink);
    let back = &m.iter().find(|(k, _)| k == "notice:back").unwrap().1;
    assert_eq!(back["title"], json!("THE COSMODROME"), "{back}");
    let rl: Vec<&J> = m
        .iter()
        .filter(|(_, n)| n["for"] == "return")
        .map(|(_, n)| n)
        .collect();
    assert!(!rl.is_empty(), "the return's placement: {m:?}");
    assert!(
        rl.iter()
            .any(|n| n["place"] == "wait" && n["reason"] == "no first spawn yet"),
        "{rl:?}"
    );
    let done = rl
        .iter()
        .find(|n| n["place"] == "done")
        .unwrap_or_else(|| panic!("{rl:?}"));
    assert_eq!(
        done["target"],
        json!(ENTRY),
        "the captured entry point: {done}"
    );
    assert_eq!(
        done["ok"],
        json!(true),
        "2 m from the entry: no write: {done}"
    );
    assert_eq!(done["writes"], json!(0), "{done}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// a kind-18 incident body with these record ints and no payload
fn incident(ints: &[u16]) -> Vec<u8> {
    use frontier_codec::Value;
    let list = |xs: Vec<i128>| Value::List(xs.into_iter().map(|x| Some(Value::Int(x))).collect());
    let v = Value::st([
        (
            0,
            Value::st([
                (0, Value::int(ints.len() as u32)),
                (4, list(ints.iter().map(|x| *x as i128).collect())),
            ]),
        ),
        (
            0x84,
            Value::st([(0, Value::int(0u32)), (4, list(Vec::new()))]),
        ),
    ]);
    frontier_ah::client::encode_client_value(schema(), 18, &v).unwrap()
}

// ---- FIX-LA (server-rs/notes/NOTES_FIXLA.md; the user's report "the Last Array not working properly with a fireteam (members of
// fireteam having different spawn points)", NOTES_QA1A QA1A-1..4) ----

/// the arrival's transfer orders (`instance` place=arrival with transfer_to)
fn arrival_orders(sink: &Collect) -> Vec<J> {
    note(sink, "instance")
        .into_iter()
        .filter(|n| n["place"] == "arrival" && n.get("transfer_to").is_some())
        .collect()
}

/// the scenario's own cosmo_arrive orders (`ah_transfer_order` fired by that beat)
fn beat_orders(sink: &Collect) -> Vec<J> {
    note(sink, "ah_transfer_order")
        .into_iter()
        .filter(|n| n.to_string().contains("cosmo_arrive"))
        .collect()
}

/// the instance's started transfers that carry `zone`, by console link (conn)
fn zone_starts(sink: &Collect, zone: &str) -> Vec<String> {
    sink.notes("ah_transfer")
        .into_iter()
        .filter(|(_, l)| l.get("state") == Some(&json!(1)) && l.get("zone") == Some(&json!(zone)))
        .map(|(c, _)| c)
        .collect()
}

fn arrive_gated(sink: &Collect) -> Vec<J> {
    note(sink, "instance")
        .into_iter()
        .filter(|n| n["arrive"] == "gated")
        .collect()
}

async fn wait_orders(sink: &Collect, n: usize, secs: u64) {
    for _ in 0..secs * 50 {
        if arrival_orders(sink).len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "{n} arrival orders: {:?} / {:?}",
        arrival_orders(sink),
        note(sink, "instance")
    );
}

async fn wait_for_n(sink: &Collect, what: &str, n: usize, secs: u64) {
    for _ in 0..secs * 50 {
        if moments(sink).iter().filter(|(k, _)| k == what).count() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{n} x {what}: {:?}", moments(sink));
}

/// one arrival order per player, to the leave beacon's bubble 13 WITH the zone, from the launch bubble 7
fn assert_one_order_each(sink: &Collect, players: &[&str]) {
    let o = arrival_orders(sink);
    for p in players {
        let mine: Vec<&J> = o.iter().filter(|n| n["player"] == json!(p)).collect();
        assert_eq!(mine.len(), 1, "exactly one arrival order for {p}: {o:?}");
        let a = mine[0];
        assert_eq!(a["area"], json!("array"), "{a}");
        assert_eq!(a["transfer_to"], json!(13), "{a}");
        assert_eq!(a["zone"], json!(ZONE_A), "{a}");
        assert_eq!(a["from"], json!(7), "the launch bubble: {a}");
        assert_eq!(a["queued"], json!(true), "{a}");
        assert_eq!(a["entry"], json!(EXIT_A), "{a}");
    }
    assert_eq!(o.len(), players.len(), "{o:?}");
}

/// the console takes its order: arrives in bubble 13 and stands 1 m from the leave beacon (within place_skip_m: no write)
fn take_order(s: &HostService, c: &mut Console, cl: &Client) {
    cl.at([EXIT_A[0] + 1.0, EXIT_A[1], EXIT_A[2]]);
    let r = c.refresh(13);
    s.on_message(c.dyn_link(), &r);
    let t = c.transfer(-1, 13 << 3, 2, 0);
    s.on_message(c.dyn_link(), &t);
}

/// FIX-LA: two members of one Last Array instance, both launched in the launch bubble: the leader's cosmo_arrive is gated, and
/// every member's own link orders its arrival at the leave beacon's bubble with the spawn zone (the guest too, who used to stay
/// in the launch bubble 610 m away); a member who joins later gets its own arrival; nobody gets a cosmo_arrive order afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fireteam_last_array_every_member_arrives_at_the_leave_beacon_zone() {
    let (hub, server, dir) = hub("fixla_ft").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc_with(sink.clone(), &dir, true);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let (pa, pb, pc) = (xuid(711), xuid(712), xuid(713));
    let ca = Client::open(&hub, port, &pa, [0.0, 0.0, 0.0]).await;
    let cb = Client::open(&hub, port, &pb, [0.0, 0.0, 0.0]).await;
    let mut a = Console::new(711, 81, 711, Some(&pa));
    let mut b = Console::new(712, 82, 712, Some(&pb));
    // the leader enters first (his bubble-7 event matches cosmo_arrive first), the guest 0.2 s later
    let h = launch(&s, &mut a, 144, 7).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(launch(&s, &mut b, 144, 7).await, h, "one instance");
    until("two members", || {
        s.registry.members_of_host(h).map(|m| m.len()) == Some(2)
    })
    .await;
    wait_orders(&sink, 2, 6).await;
    // well past the beat's delay (1 s)
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_one_order_each(&sink, &[&pa, &pb]);
    assert!(
        beat_orders(&sink).is_empty(),
        "no cosmo_arrive order: {:?}",
        beat_orders(&sink)
    );
    let g = arrive_gated(&sink);
    assert!(
        !g.is_empty(),
        "the beat is gated: {:?}",
        note(&sink, "instance")
    );
    assert!(
        g.iter().all(|n| n["scenario"] == "act_cosmo_array"),
        "{g:?}"
    );
    let starts = zone_starts(&sink, ZONE_A);
    assert_eq!(
        starts.len(),
        2,
        "each link's order started with the zone: {starts:?}"
    );
    assert_ne!(starts[0], starts[1], "one per link: {starts:?}");
    // both take their orders: placed (no write within 8 m), INSTANCE for each
    take_order(&s, &mut a, &ca);
    take_order(&s, &mut b, &cb);
    wait_for_n(&sink, "place:done", 2, 6).await;
    let m = moments(&sink);
    let done: Vec<&J> = m
        .iter()
        .filter(|(k, _)| k == "place:done")
        .map(|(_, n)| n)
        .collect();
    assert_eq!(done.len(), 2, "{m:?}");
    assert!(
        done.iter()
            .all(|d| d["ok"] == json!(true) && d["writes"] == json!(0)),
        "{done:?}"
    );
    let arrived: Vec<&J> = m
        .iter()
        .filter(|(k, n)| k == "place:arrival" && n.get("arrived_after_s").is_some())
        .map(|(_, n)| n)
        .collect();
    assert_eq!(arrived.len(), 2, "{m:?}");
    assert_eq!(
        m.iter().filter(|(k, _)| k == "notice:arrive").count(),
        2,
        "INSTANCE for each: {m:?}"
    );
    // a late joiner, launched after the beat's time: its own arrival, with the zone
    let cc = Client::open(&hub, port, &pc, [0.0, 0.0, 0.0]).await;
    let mut c = Console::new(713, 83, 713, Some(&pc));
    assert_eq!(
        launch(&s, &mut c, 144, 7).await,
        h,
        "the late joiner shares the instance"
    );
    wait_orders(&sink, 3, 6).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_one_order_each(&sink, &[&pa, &pb, &pc]);
    assert!(beat_orders(&sink).is_empty(), "{:?}", beat_orders(&sink));
    assert_eq!(zone_starts(&sink, ZONE_A).len(), 3);
    take_order(&s, &mut c, &cc);
    wait_for_n(&sink, "place:done", 3, 6).await;
    assert!(cc.teleports.lock().unwrap().is_empty());
    assert!(ca.teleports.lock().unwrap().is_empty());
    // no second order to anyone after the arrival (a walk back into the launch bubble orders nothing again)
    let r = a.refresh(7);
    s.on_message(a.dyn_link(), &r);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        arrival_orders(&sink).len(),
        3,
        "{:?}",
        arrival_orders(&sink)
    );
    assert!(beat_orders(&sink).is_empty(), "{:?}", beat_orders(&sink));
    let _ = std::fs::remove_dir_all(&dir);
}

/// FIX-LA: a solo console still arrives at the leave beacon (one order with the zone, no cosmo_arrive); the zone's landing 9 m
/// off (QA1A-3 measured 9.0 / 9.7 m) gets TP-1's one short write
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn solo_last_array_arrives_at_the_leave_beacon_zone() {
    let (hub, server, dir) = hub("fixla_solo").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc_with(sink.clone(), &dir, true);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let p = xuid(714);
    let cl = Client::open(&hub, port, &p, [0.0, 0.0, 0.0]).await;
    let mut c = Console::new(714, 84, 714, Some(&p));
    launch(&s, &mut c, 144, 7).await;
    wait_orders(&sink, 1, 6).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_one_order_each(&sink, &[&p]);
    assert!(beat_orders(&sink).is_empty(), "{:?}", beat_orders(&sink));
    assert_eq!(zone_starts(&sink, ZONE_A).len(), 1);
    cl.at([EXIT_A[0] - 9.0, EXIT_A[1], EXIT_A[2]]);
    let r = c.refresh(13);
    s.on_message(c.dyn_link(), &r);
    let t = c.transfer(-1, 13 << 3, 2, 0);
    s.on_message(c.dyn_link(), &t);
    wait_for(&sink, "place:done", 6).await;
    let m = moments(&sink);
    let l = &m.iter().find(|(k, _)| k == "place:landed").unwrap().1;
    assert_eq!(l["dist"], json!(9.0), "{l}");
    let d = &m.iter().find(|(k, _)| k == "place:done").unwrap().1;
    assert_eq!(d["writes"], json!(1), "{d}");
    assert_eq!(cl.teleports.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// FIX-LA control: a console without the prompt cap (no notice client: an old client) keeps the scenario's cosmo_arrive (the
/// fixture's beat is live) and gets no arrival order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_array_without_the_prompt_cap_keeps_cosmo_arrive() {
    let (hub, _server, dir) = hub("fixla_np").await;
    let sink = Arc::new(Collect::default());
    let s = svc_with(sink.clone(), &dir, true);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let p = xuid(715);
    let mut c = Console::new(715, 85, 715, Some(&p));
    launch(&s, &mut c, 144, 7).await;
    for _ in 0..200 {
        if !beat_orders(&sink).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let b = beat_orders(&sink);
    assert_eq!(b.len(), 1, "the beat's order: {b:?}");
    assert_eq!(b[0]["bubble"], json!(9), "{b:?}");
    assert!(
        arrival_orders(&sink).is_empty(),
        "{:?}",
        arrival_orders(&sink)
    );
    assert!(arrive_gated(&sink).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// FIX-LA: Rasputin (launched in its leave beacon's bubble, arrive=spawn, another land bubble) is untouched: no transfer, the
/// game's spawn is the arrival
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rasputin_launch_bubble_is_its_arrival_untouched() {
    let (hub, server, dir) = hub("fixla_ras").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc_with(sink.clone(), &dir, true);
    s.beacons.as_ref().unwrap().set_hub(hub.clone());
    let p = xuid(716);
    let cl = Client::open(&hub, port, &p, [0.0, 0.0, 0.0]).await;
    let mut c = Console::new(716, 86, 716, Some(&p));
    launch(&s, &mut c, 324, 7).await;
    wait_for(&sink, "notice:arrive", 6).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let m = moments(&sink);
    let a: Vec<&J> = m
        .iter()
        .filter(|(k, _)| k == "place:arrival")
        .map(|(_, n)| n)
        .collect();
    assert_eq!(a.len(), 1, "{m:?}");
    assert_eq!(a[0]["skipped"], json!(true), "{:?}", a[0]);
    assert!(
        a[0]["why"].as_str().unwrap().contains("arrive=spawn"),
        "{:?}",
        a[0]
    );
    assert!(
        arrival_orders(&sink).is_empty(),
        "{:?}",
        arrival_orders(&sink)
    );
    assert!(
        note(&sink, "ah_transfer")
            .iter()
            .all(|n| n["state"] != json!(1)),
        "no transfer at all"
    );
    assert!(cl.teleports.lock().unwrap().is_empty());
    let n = &m.iter().find(|(k, _)| k == "notice:arrive").unwrap().1;
    assert_eq!(n["title"], json!("INSTANCE: RASPUTIN'S BUNKER"), "{n}");
    let _ = std::fs::remove_dir_all(&dir);
}
