//! Y1 (L1-7 / L1-11, board 2026-10-28 09:36Z / 10:54Z): the beacons find the console's player on an activity host link that carries
//! no SRX1 identity (lanes: no gateway; the identity is the WorldServer's account login, set only on the WORLD link). The Python keys
//! a host link by its account's platform id (notice_x360.player_for_engine). Assembled: the shell's notice port and a real NoticeHub
//! (a notice client with its hello caps), the HostService with the beacon layer, the fireteam module and an AccountLookup, a console
//! whose host link has no XUID. Checked: the `instance_beacon_link` caps (a list, the hub's hello caps), the poll's `where`, the
//! hold-X prompt at an entry beacon (Omnigul's Will), and the death trigger (the Hellmouth pit: a fall's reads, then a death by
//! the map) -> `instance_beacon_trigger` ok, a launch. The same with an SRX1 identity on the link (staging) passes too.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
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

/// A Xenia notice client: SRX1 + hello with caps, then JSON lines both ways.
struct Notice {
    rd: BufReader<tokio::net::tcp::OwnedReadHalf>,
    wr: tokio::net::tcp::OwnedWriteHalf,
}

impl Notice {
    async fn open(port: u16, player: &str, caps: &[&str]) -> Notice {
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (rd, mut wr) = s.into_split();
        let hello = json!({"hello": {"player": player, "caps": caps}});
        wr.write_all(format!("SRX1 XUID {player}\n{hello}\n").as_bytes())
            .await
            .unwrap();
        Notice {
            rd: BufReader::new(rd),
            wr,
        }
    }
    /// the next line of `type` (others skipped), within 5 s
    async fn next(&mut self, ty: &str) -> Option<J> {
        let end = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            let mut l = String::new();
            let left = end.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, self.rd.read_line(&mut l)).await {
                Ok(Ok(n)) if n > 0 => {
                    let v: J = serde_json::from_str(&l).ok()?;
                    if v["type"] == ty {
                        return Some(v);
                    }
                }
                _ => return None,
            }
        }
    }
    async fn send(&mut self, v: J) {
        self.wr
            .write_all(format!("{v}\n").as_bytes())
            .await
            .unwrap();
    }
    /// answers the next `where` with a position
    async fn where_at(&mut self, p: [f64; 3]) -> bool {
        let Some(w) = self.next("where").await else {
            return false;
        };
        self.send(
            json!({"reply": "where", "req": w["req"], "ok": true, "x": p[0], "y": p[1], "z": p[2]}),
        )
        .await;
        true
    }
}

async fn hub(tag: &str) -> (NoticeHub, Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-y1-{tag}-{}", std::process::id()));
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

/// Omnigul's Will's beacons, moved into the fixture's patrol: the entry at ENTRY in bubble 7, its exit in an instance.
const ENTRY: [f64; 3] = [10.0, 20.0, 5.0];

fn svc(sink: Arc<Collect>, dir: &std::path::Path, death: bool, shared: bool) -> Arc<HostService> {
    let beacons = dir.join("beacons.json");
    std::fs::write(
        &beacons,
        json!({"radius_m": 3.0,
               "entries": {"crota": {"label": "OMNIGUL'S WILL", "prompt": "ENTER OMNIGUL'S WILL", "pos": ENTRY, "bubble": 7}},
               "exits": {"crota": {"label": "LEAVE OMNIGUL'S WILL", "prompt": "LEAVE OMNIGUL'S WILL", "pos": ENTRY, "bubble": 10,
                                   "bubbles": [10], "scenario": "act_cosmo_crota"}}})
        .to_string(),
    )
    .unwrap();
    // the Hellmouth jump (moon_beacons.json hellmouth_jump, HELL-2) on the fixture scenario's bubble 7, launching row 40
    let world = dir.join("world_beacons.json");
    std::fs::write(
        &world,
        json!({"beacons": [{"id": "hellmouth_jump", "kind": "entry", "scenario": "cosmo_patrols_1", "bubble": 7,
            "pos": [-0.27, -36.25, -7.76], "label": "THE HELLMOUTH", "prompt": "THE HELLMOUTH", "notice": "", "marker": false,
            "trigger": {"shape": "cylinder", "center": [-0.27, -36.25], "radius": 15.0, "z": [-10.26, -5.26], "leader_only": false,
                        "fire_on": ["death"],
                        "death": {"center": [0.0, -20.0], "radius": 70.0, "z": [-20.0, -5.26], "window_s": 3.0, "fall_min_m": 2.0,
                                  "ints_any": [510, 1187], "ints_none": [649, 239, 1273, 1336]},
                        "near_m": 10.0, "near_up_m": 10.0, "near_down_m": 40.0, "near_poll_s": 0.1, "crossing": true,
                        "crossing_max_s": 1.0, "chain_s": 0.0, "trace": 12},
            "to": {"launch": 40}}]})
        .to_string(),
    )
    .unwrap();
    let mut ib =
        json!({"raid": false, "beacons_file": beacons.display().to_string(), "poll_s": 0.1});
    let mut extra = json!({
        "ah_bubble_protocol": "bt2", "ah_spawn_delay": 0.05,
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_handlers": ["instance_beacon_x360.py"],
        "xdr_fireteam_instance": {"stagger_s": 1.0},
    });
    if shared {
        extra["ah_shared_instance"] = json!(true);
    } else {
        // instance_x360's area (the lane composes instance.txt): Omnigul's Will's gateway / land bubbles, so the hold can enter
        let areas = dir.join("areas.json");
        std::fs::write(
            &areas,
            json!({"crota": {"name": "OMNIGUL'S WILL", "scenario": "act_cosmo_crota", "start_bubble": 10, "land_bubble": 10,
                             "gateway_bubble": 7, "min_level": 1}})
            .to_string(),
        )
        .unwrap();
        extra["xdr_handlers_early"] = json!(["instance_x360.py", "instance_fireteam_x360.py"]);
        extra["xdr_instance"] = json!({"areas": ["crota"], "areas_file": areas.display().to_string(), "inside": {"crota": [10]}});
    }
    if death {
        // the fixture's cosmo_patrols_1 stands in for moon_patrols_1: not the patrol, so its world beacons scope it
        ib["world_beacons_file"] = json!(world.display().to_string());
        extra["xdr_instance"] = json!({"patrol": "no_patrol_here"});
    }
    extra["xdr_instance_beacon"] = ib;
    let settings = fixture_settings(extra);
    let h = HostService::new(HostDeps {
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

async fn prompt_case(tag: &str, link_xuid: Option<&str>) {
    let (hub, server, dir) = hub(tag).await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir, false, true);
    s.beacons
        .as_ref()
        .expect("the beacon layer")
        .set_hub(hub.clone());
    let me = xuid(201);
    let mut n = Notice::open(port, &me, &["ghost_light", "markers", "prompt"]).await;
    for _ in 0..300 {
        if !hub.caps(&me).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(hub.caps(&me).len(), 3, "the hub has the hello");
    let mut c = Console::new(1, 1, 201, link_xuid);
    enter(&s, &mut c).await;
    until("the link line", || {
        !note(&sink, "instance_beacon_link").is_empty()
    })
    .await;
    let link = note(&sink, "instance_beacon_link").remove(0);
    assert_eq!(
        link["caps"],
        json!(["ghost_light", "markers", "prompt"]),
        "the console's caps, as a list (L1-7: \"[]\"): {link}"
    );
    assert_eq!(link["account_id"], json!(201));
    assert!(
        n.where_at(ENTRY).await,
        "the poll asks the console where it is: {:?}",
        note(&sink, "instance_beacon_poll")
    );
    let p = n
        .next("prompt")
        .await
        .expect("the hold-X prompt at the entry");
    assert_eq!(p["text"], "ENTER OMNIGUL'S WILL");
    let scope = note(&sink, "instance_beacon_scope").remove(0);
    assert_eq!(scope["player"], json!(me));
    assert_eq!(scope["scope"], json!(["patrol", null]), "{scope}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lane_link_without_identity_gets_the_entry_prompt() {
    prompt_case("lane", None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staging_link_with_srx1_identity_gets_the_entry_prompt() {
    prompt_case("stg", Some(&xuid(201))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lane_death_in_the_pit_launches() {
    let (hub, server, dir) = hub("death").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir, true, true);
    s.beacons
        .as_ref()
        .expect("the beacon layer")
        .set_hub(hub.clone());
    let me = xuid(202);
    let mut n = Notice::open(port, &me, &["markers", "prompt"]).await;
    for _ in 0..300 {
        if !hub.caps(&me).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut c = Console::new(2, 2, 202, None);
    enter(&s, &mut c).await;
    // a fall into the pit: on the rim, then 5 m down inside the pit volume
    assert!(
        n.where_at([0.0, -36.0, -3.0]).await,
        "the poll asks (scope {:?})",
        note(&sink, "instance_beacon_scope")
    );
    assert!(n.where_at([0.0, -36.0, -8.0]).await);
    assert!(n.where_at([0.0, -36.0, -8.5]).await);
    // the death by the map (HELL-2's ints)
    let inc = incident(&[270, 510, 750, 1187, 976]);
    let m = c.notification(18, &inc);
    s.on_message(c.dyn_link(), &m);
    until("the trigger", || {
        !note(&sink, "instance_beacon_trigger").is_empty()
    })
    .await;
    let t = note(&sink, "instance_beacon_trigger").remove(0);
    assert_eq!(t["ok"], json!(true), "{t}");
    assert_eq!(t["how"], json!("death"));
    assert_eq!(t["row"], json!(40));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Y4 (L1b's Wall run 20261028T115219Z-wallb-l1brw1, board 2026-10-28): the lane composes no `ah_shared_instance` (solo instances,
/// as the Python reference run 20261028T090626Z-pt8t1-l1pb1). The live order: the join, a refresh at -1 (the console still loading),
/// the kind-21 entry report, a refresh in bubble 7 (the real snapshot), the arrival, the spawn after `ah_spawn_delay`. Before the fix
/// the beacon's readiness read the shared instance's entered bubble (set only by a shared instance's bubble entry), so a solo link
/// logged `instance_beacon_link` with join false and never started its scope / poll. Checked: the scope, the poll's `where`, the hold-X prompt, then the hold
/// (`prompt_done`) -> `instance_beacon_entry` ok.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lane_solo_instance_live_order_gets_the_entry_prompt() {
    let (hub, server, dir) = hub("solo").await;
    let port = server.notice.unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir, false, false);
    s.beacons
        .as_ref()
        .expect("the beacon layer")
        .set_hub(hub.clone());
    let me = xuid(203);
    let mut n = Notice::open(port, &me, &["ghost_light", "markers", "prompt"]).await;
    for _ in 0..300 {
        if !hub.caps(&me).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let mut c = Console::new(3, 3, 203, None);
    let m = c.manager_request(40);
    s.on_message(c.dyn_link(), &m);
    let r = c.take();
    let host = u64::from_be_bytes(r[0].body[1..9].try_into().unwrap());
    let j = c.join(host);
    s.on_message(c.dyn_link(), &j);
    until("the join", || c.received() >= 3).await;
    // the live t00008 order (seq 657 / 689 / 707 / 718): refresh -1, kind 21 naming handle 56 (bubble 7, sub-stage 4), refresh 7,
    // kind 21 arrival (source 56, destination -1)
    let r = c.refresh(-1);
    s.on_message(c.dyn_link(), &r);
    let t = c.transfer(56, -1, 1, 4);
    s.on_message(c.dyn_link(), &t);
    let r = c.refresh(7);
    s.on_message(c.dyn_link(), &r);
    let t = c.transfer(-1, 56, 1, 0);
    s.on_message(c.dyn_link(), &t);
    assert!(
        n.where_at(ENTRY).await,
        "the poll asks the console where it is (link {:?}, scope {:?}, poll {:?})",
        note(&sink, "instance_beacon_link"),
        note(&sink, "instance_beacon_scope"),
        note(&sink, "instance_beacon_poll")
    );
    let scope = note(&sink, "instance_beacon_scope").remove(0);
    assert_eq!(scope["scope"], json!(["patrol", null]), "{scope}");
    assert_eq!(scope["here"], json!(7), "{scope}");
    let p = n
        .next("prompt")
        .await
        .expect("the hold-X prompt at the entry");
    assert_eq!(p["text"], "ENTER OMNIGUL'S WILL");
    n.send(json!({"event": "prompt_done", "id": p["id"]})).await;
    let mut answered = 0;
    for _ in 0..40 {
        if !note(&sink, "instance_beacon_entry").is_empty() {
            break;
        }
        // a fresh `where` for the hold's check
        if tokio::time::timeout(Duration::from_millis(100), n.where_at(ENTRY))
            .await
            .unwrap_or(false)
        {
            answered += 1;
        }
    }
    let e = note(&sink, "instance_beacon_entry");
    assert!(
        !e.is_empty(),
        "the hold enters ({answered} wheres answered; prompt_done {:?})",
        note(&sink, "instance_beacon_prompt_done")
    );
    assert_eq!(e[0]["ok"], json!(true), "{:?}", e[0]);
    assert_eq!(e[0]["area"], json!("crota"), "{:?}", e[0]);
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
