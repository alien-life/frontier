//! Y9 (A1 interim #1, board 2026-10-28 16:25Z): RAID-DZ revive-only reaches the beacon layer. darkness_x360 marked a raid link's
//! engine `xdr_revive_only` (`_rule`, every snapshot / incident in a raid rule's (scenario, row)); instance_beacon_x360's
//! `stranded_tick` then left a downed raider for a revive, ignored the no-body reads of a body that was there, and `_death_seen`
//! cleared the death time on a teammate's revive (1277). The Rust host built every beacon LinkView with `revive_only: false`: on
//! staging (stranded_in_place) a downed raider was respawned to the zone "RESPAWNING" after stranded_dead_s and a revived one was
//! moved too (prod 2026-10-26 RAID-WF).
//!
//! Assembled like tests/beacon_player.rs (the shell's notice port with a real NoticeHub, a notice client answering `where`, the
//! HostService with the beacon layer and the content features) plus the darkness layer (a zones file with one rule on the fixture's
//! patrol row 40) and a world exit beacon with a respawn on bubble 7. The stranded timings are shortened (stranded_s 0.6 s,
//! stranded_dead_s 1.2 s); the logic is the Python's, compared step by step in tests/beacon_ref.rs (scenarios raid_revive_*).
//! * raid rule + raid layer: darkness raises REVIVE_ONLY; a death then no body for 3 s -> no stranded order; the revive (1277),
//!   then no body -> still none;
//! * the same rule as a non-raid group (or the raid layer off): the death -> `instance_beacon_stranded` in_place after
//!   stranded_dead_s (the Python's respawn), and a body that vanished -> ordered after stranded_s.

mod common;

use std::collections::HashMap;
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

/// What the console answers to `where`: a body at a position, or none ("the player has no object").
type Body = Arc<Mutex<Option<[f64; 3]>>>;

/// A Xenia notice client (SRX1 + hello with caps) whose task answers every `where` from `body`.
async fn console_notice(port: u16, player: &str, body: Body) -> Arc<Mutex<u32>> {
    let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (rd, mut wr) = s.into_split();
    let hello = json!({"hello": {"player": player, "caps": ["markers", "prompt"]}});
    wr.write_all(format!("SRX1 XUID {player}\n{hello}\n").as_bytes())
        .await
        .unwrap();
    let asked = Arc::new(Mutex::new(0u32));
    let n = asked.clone();
    tokio::spawn(async move {
        let mut rd = BufReader::new(rd);
        loop {
            let mut l = String::new();
            match rd.read_line(&mut l).await {
                Ok(k) if k > 0 => {}
                _ => return,
            }
            let Ok(v) = serde_json::from_str::<J>(&l) else {
                continue;
            };
            if v["type"] != "where" {
                continue;
            }
            *n.lock().unwrap() += 1;
            let pos = *body.lock().unwrap();
            let reply = match pos {
                Some(p) => {
                    json!({"reply": "where", "req": v["req"], "ok": true, "x": p[0], "y": p[1], "z": p[2]})
                }
                None => {
                    json!({"reply": "where", "req": v["req"], "ok": false, "why": "the player has no object"})
                }
            };
            if wr.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                return;
            }
        }
    });
    asked
}

async fn hub(tag: &str) -> (NoticeHub, Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-y9-{tag}-{}", std::process::id()));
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

/// where the body stands (inside the bubble, above stranded_below_z)
const HERE: [f64; 3] = [40.0, 40.0, 5.0];

/// `group`: the darkness rule's group ("raid" = the raid's phases); `raid`: xdr_instance_beacon.raid (the raid layer)
fn svc(
    sink: Arc<Collect>,
    dir: &std::path::Path,
    group: Option<&str>,
    raid: bool,
) -> Arc<HostService> {
    // the raid's lens exit (moon_beacons.json raid_m6_exit) on the fixture patrol's bubble 7: a stranded body respawns in place
    let world = dir.join("world_beacons.json");
    std::fs::write(
        &world,
        json!({"beacons": [{"id": "raid_t_exit", "kind": "exit", "scenario": "cosmo_patrols_1", "bubble": 7,
            "pos": [-695.31, 784.58, -1124.57], "quiet_s": 8, "stranded_below_z": -1200,
            "respawn": {"bubble": 7, "zone": "DC84314B", "quiet": ["raid_t_exit"]},
            "label": "LEAVE THE RAID", "prompt": "LEAVE THE CHAMBER OF FLIES", "notice": "RETURNING TO THE HELLMOUTH",
            "to": {"bubble": 2, "zone": "767553F6"}}]})
        .to_string(),
    )
    .unwrap();
    let mut rule = json!({"id": "raid_t", "scenario": "cosmo_patrols_1", "rows": [40], "bubbles": "all", "wipe": "raid",
                          "respawn_delay_s": 6.0, "notice": "", "wipe_block": true, "respawn_kill": true});
    if let Some(g) = group {
        rule["group"] = json!(g);
    }
    let zones = dir.join("zones.json");
    std::fs::write(&zones, json!({"rules": [rule]}).to_string()).unwrap();
    let ib = json!({"raid": raid, "world_beacons_file": world.display().to_string(), "world_consoles": ["*"],
                    "stranded_in_place": true, "poll_s": 0.1, "stranded_s": 0.6, "stranded_dead_s": 1.2,
                    "stranded_again_s": 30.0, "stranded_first_body_s": 60.0});
    let extra = json!({
        "ah_bubble_protocol": "bt2", "ah_spawn_delay": 0.05, "ah_shared_instance": true,
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_handlers": ["instance_beacon_x360.py", "darkness_x360.py"],
        "xdr_fireteam_instance": {"stagger_s": 1.0},
        "xdr_instance": {"patrol": "no_patrol_here"},
        "xdr_instance_beacon": ib,
        "xdr_darkness": {"file": zones.display().to_string()},
    });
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

/// the console in the fixture's patrol (row 40), in bubble 7
async fn enter(s: &HostService, c: &mut Console) {
    let m = c.manager_request(40);
    s.on_message(c.dyn_link(), &m);
    let r = c.take();
    let host = u64::from_be_bytes(r[0].body[1..9].try_into().unwrap());
    let j = c.join(host);
    s.on_message(c.dyn_link(), &j);
    until("the join", || c.received() >= 3).await;
    let t = c.transfer(56, -1, 1, 4);
    s.on_message(c.dyn_link(), &t);
    let r = c.refresh(7);
    s.on_message(c.dyn_link(), &r);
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

struct Run {
    s: Arc<HostService>,
    sink: Arc<Collect>,
    c: Console,
    body: Body,
    asked: Arc<Mutex<u32>>,
    dir: std::path::PathBuf,
    _server: Server,
}

impl Run {
    async fn start(tag: &str, acc: i64, group: Option<&str>, raid: bool) -> Run {
        let (hub, server, dir) = hub(tag).await;
        let port = server.notice.as_ref().unwrap().port();
        let sink = Arc::new(Collect::default());
        let s = svc(sink.clone(), &dir, group, raid);
        s.beacons
            .as_ref()
            .expect("the beacon layer")
            .set_hub(hub.clone());
        let me = xuid(acc);
        let body: Body = Arc::new(Mutex::new(Some(HERE)));
        let asked = console_notice(port, &me, body.clone()).await;
        for _ in 0..300 {
            if !hub.caps(&me).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut c = Console::new(acc as u64, acc as u8, acc, None);
        enter(&s, &mut c).await;
        let r = Run {
            s,
            sink,
            c,
            body,
            asked,
            dir,
            _server: server,
        };
        // the poll reads the body a few times (body_seen)
        r.wait_reads(4).await;
        r
    }
    async fn wait_reads(&self, n: u32) {
        let from = *self.asked.lock().unwrap();
        for _ in 0..400 {
            if *self.asked.lock().unwrap() >= from + n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "the poll stopped asking `where` (scope {:?}, poll {:?})",
            note(&self.sink, "instance_beacon_scope"),
            note(&self.sink, "instance_beacon_poll")
        );
    }
    fn incident(&mut self, ints: &[u16]) {
        let inc = incident(ints);
        let m = self.c.notification(18, &inc);
        self.s.on_message(self.c.dyn_link(), &m);
    }
    fn stranded(&self) -> Vec<J> {
        note(&self.sink, "instance_beacon_stranded")
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_downed_raider_waits_for_the_revive_and_the_revive_clears_the_death() {
    let mut r = Run::start("ro", 301, Some("raid"), true).await;
    let ro = note(&r.sink, "darkness_revive_only");
    assert_eq!(ro.len(), 1, "darkness marks the raider once: {ro:?}");
    assert_eq!(ro[0]["rule"], json!("raid_t"));
    // the death; the body is gone (the death screen / the ghost): 3 s > stranded_dead_s and stranded_s
    r.incident(&[750]);
    *r.body.lock().unwrap() = None;
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    r.wait_reads(3).await;
    assert!(
        r.stranded().is_empty(),
        "revive only: no stranded order for a downed raider (RAID-DZ / RAID-WF): {:?}",
        r.stranded()
    );
    // a teammate's revive (1277 player_resurrected), the body back, then gone again (a transfer, a passing read)
    r.incident(&[1277]);
    *r.body.lock().unwrap() = Some(HERE);
    r.wait_reads(3).await;
    *r.body.lock().unwrap() = None;
    tokio::time::sleep(Duration::from_millis(2_000)).await;
    r.wait_reads(3).await;
    assert!(
        r.stranded().is_empty(),
        "a revived raider is not moved (prod 2026-10-26: 'respawn in place' 0.05-0.3 s after the revive): {:?}",
        r.stranded()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_revive_only_a_death_respawns_in_place_after_stranded_dead_s() {
    // the same rule without the raid group: darkness keeps its gate but the link is not revive-only
    let mut r = Run::start("nr", 302, None, true).await;
    assert!(note(&r.sink, "darkness_revive_only").is_empty());
    // the death with the body still read (the death's own clock, not the no-body reads)
    r.incident(&[750]);
    until("the stranded order", || !r.stranded().is_empty()).await;
    let st = r.stranded().remove(0);
    assert_eq!(
        st["mode"],
        json!("in_place"),
        "the Python's respawn in place: {st}"
    );
    assert_eq!(st["to_bubble"], json!(7), "{st}");
    let why = st["why"].as_str().unwrap_or("");
    assert!(
        why.contains("player_died incident"),
        "by the death time: {st}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_vanished_body_is_ordered_out_after_stranded_s() {
    // the raid rule but no raid layer (xdr_instance_beacon.raid false): darkness_x360's `_raid_active` is false, no revive-only
    let r = Run::start("vb", 303, Some("raid"), false).await;
    assert!(note(&r.sink, "darkness_revive_only").is_empty());
    *r.body.lock().unwrap() = None;
    until("the stranded order", || !r.stranded().is_empty()).await;
    let st = r.stranded().remove(0);
    assert_eq!(st["ok"], json!(true), "{st}");
    let why = st["why"].as_str().unwrap_or("");
    assert!(why.contains("no object"), "the no-body reads: {st}");
    assert!(!why.contains("player_died"), "{st}");
}

/// COF1-2 (prod 2026-10-29 18:51Z, CHAMBER OF FLIES): three raiders in one revive-only instance; two die, the third's body falls
/// below stranded_below_z. The beacon layer used to respawn the faller alone in place and the dead stayed down for a revive nobody
/// could give (the softlock). Now the fall goes to darkness over the instance's bus (FELL_OUT) as the faller's death: every member
/// is down, darkness's fireteam wipe follows (the raid restart, one per wipe), and no respawn in place is ordered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_fireteam_down_and_a_body_below_the_map_is_darknesss_wipe() {
    let (hub, server, dir) = hub("cof1").await;
    let port = server.notice.as_ref().unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir, Some("raid"), true);
    s.beacons
        .as_ref()
        .expect("the beacon layer")
        .set_hub(hub.clone());
    let mut team = Vec::new();
    for acc in [311i64, 312, 313] {
        let me = xuid(acc);
        let body: Body = Arc::new(Mutex::new(Some(HERE)));
        let asked = console_notice(port, &me, body.clone()).await;
        for _ in 0..300 {
            if !hub.caps(&me).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let mut c = Console::new(acc as u64, acc as u8, acc, None);
        enter(&s, &mut c).await;
        team.push((c, body, asked));
    }
    assert_eq!(s.registry.instances().len(), 1, "one shared instance");
    until("every member read a few times", || {
        team.iter().all(|(_, _, a)| *a.lock().unwrap() >= 4)
    })
    .await;
    until("darkness marks the three", || {
        note(&sink, "darkness_revive_only").len() == 3
    })
    .await;
    for (c, body, _) in team.iter_mut().skip(1) {
        let m = c.notification(18, &incident(&[750]));
        s.on_message(c.dyn_link(), &m);
        *body.lock().unwrap() = None;
    }
    *team[0].1.lock().unwrap() = Some([40.0, 40.0, -1300.0]);
    let stranded = || note(&sink, "instance_beacon_stranded");
    until("the stranded rescue", || !stranded().is_empty()).await;
    let st = stranded().remove(0);
    assert_eq!(st["mode"], json!("wipe"), "{st}");
    assert_eq!(st["fell"], json!([3111]), "{st}");
    until("darkness's fireteam wipe", || {
        note(&sink, "darkness")
            .iter()
            .any(|l| l["team_wipe"] == json!(true))
    })
    .await;
    let dk = note(&sink, "darkness");
    assert!(
        dk.iter()
            .any(|l| l["fell_out"] == json!(true) && l["counted"] == json!(true)),
        "{dk:?}"
    );
    let first: Vec<&J> = dk
        .iter()
        .filter(|l| l["wipe"] == json!("raid") && l["first"] == json!(true))
        .collect();
    assert_eq!(first.len(), 1, "one raid restart: {dk:?}");
    assert!(
        note(&sink, "instance_beacon_warp_fallback").is_empty(),
        "no respawn in place: {:?}",
        note(&sink, "instance_beacon_warp_fallback")
    );
    let tr = note(&sink, "instance_beacon_stranded_trace");
    assert_eq!(tr.len(), 1, "{tr:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
