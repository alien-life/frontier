//! The whole WorldServer service behind the real shell over TCP: W1's SignInClient plays the console (SRX1 identity, hello,
//! sign-in), then the login-to-orbit flow of the Python reference scenario "tcp_flow" (tests/data/py_vectors.json.gz).
//! Every answer (BAP type, status, payload; push ids) must equal the Python's, the requests are answered in order by the
//! PlayerActor, and the accounts file appears in the run dir through the Store.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use frontier_actor::EventBus;
use frontier_connect::bap::signin::ClientEvent;
use frontier_instance::{ContentEvent, LootEvent, LootNonce, LootSource, SlotKey, WorldEvent};
use frontier_shell::services::{StubService, TypeRouter};
use frontier_shell::wire::{EnvelopeKeys, Frame, SignInClient};
use frontier_shell::{config, Core, Server, ServiceCtx, Services};
use serde_json::{json, Value as Json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn scenario(name: &str) -> Json {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/py_vectors.json.gz");
    let mut s = String::new();
    flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_string(&mut s)
        .unwrap();
    let all: Json = serde_json::from_str(&s).unwrap();
    all.as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == name)
        .cloned()
        .unwrap()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

async fn read_raw(s: &mut TcpStream) -> Frame {
    let mut h = [0u8; 6];
    s.read_exact(&mut h).await.unwrap();
    let len = u32::from_be_bytes([h[2], h[3], h[4], h[5]]) as usize;
    let mut payload = vec![0u8; len];
    s.read_exact(&mut payload).await.unwrap();
    Frame {
        frame_type: h[1],
        payload,
    }
}

async fn message(s: &mut TcpStream, c: &mut SignInClient) -> (u16, u32, Option<u16>, Vec<u8>) {
    let f = tokio::time::timeout(Duration::from_secs(10), read_raw(s))
        .await
        .expect("an answer within 10 s");
    match c.on_frame(&f).unwrap() {
        ClientEvent::Message {
            header, payload, ..
        } => (header.msg, header.id, header.status, payload),
        other => panic!("expected a message, got {other:?}"),
    }
}

struct Harness {
    server: Server,
    bus: EventBus<WorldEvent>,
    s: TcpStream,
    client: SignInClient,
    state_file: std::path::PathBuf,
    dir: std::path::PathBuf,
    world: Arc<frontier_world::rules::World>,
}

/// The shell with the WorldServer service, a console signed in over TCP as the scenario's identity.
async fn start(name: &str, v: &Json) -> Harness {
    start_with(name, v, true).await
}

/// `srx1` false: a link without an SRX1 identity (the gateway-less lane: the player is keyed by its link).
async fn start_with(name: &str, v: &Json, srx1: bool) -> Harness {
    start_features(name, v, srx1, Vec::new()).await
}

async fn start_features(
    name: &str,
    v: &Json,
    srx1: bool,
    features: Vec<Arc<dyn frontier_world::WorldFeature>>,
) -> Harness {
    let dir =
        std::env::temp_dir().join(format!("frontier-world-tcp-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let state_file = dir.join("accounts.json");
    let mut ws = v["scenario"]["cfg"].as_object().cloned().unwrap();
    ws.insert("ws_persist".into(), json!(true));
    ws.insert(
        "ws_state_file".into(),
        json!(state_file.display().to_string()),
    );
    ws.insert(
        "ws_content_root".into(),
        json!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../../destiny_re"
        )),
    );
    let rules = dir.join("rules.json");
    std::fs::write(
        &rules,
        serde_json::to_vec(&json!({"rules": [{"name": "bap-gateway", "handler": "handlers/bap.py:handle", "settings": ws}]}))
            .unwrap(),
    )
    .unwrap();
    let cfgf = dir.join("config.json");
    std::fs::write(
        &cfgf,
        serde_json::to_vec(&if srx1 {
            json!({"tcp_port": 0, "sniff_timeout": 0.3, "rules_reload_s": 0,
                       "identity_from": ["127.0.0.1"], "identity_required": true})
        } else {
            json!({"tcp_port": 0, "sniff_timeout": 0.3, "rules_reload_s": 0})
        })
        .unwrap(),
    )
    .unwrap();
    let args: Vec<String> = [
        "--run-dir",
        &dir.display().to_string(),
        "--rules",
        &rules.display().to_string(),
        "--config",
        &cfgf.display().to_string(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let settings = config::load(&args, &HashMap::new()).unwrap();
    let core = Core::open(settings).unwrap();
    let bus = EventBus::new();
    let world = frontier_world::accounts(&core.settings, &core.log);
    let ctx = ServiceCtx::new(&core).with_accounts(world.clone());
    let mounted = frontier_world::service_with(&ctx, bus.clone(), world.clone(), features);
    let mut services = Services::stubs(&core.log);
    services.router = Arc::new(
        TypeRouter::new(Arc::new(StubService::new(core.log.clone())))
            .register(&mounted.types, mounted.service.clone()),
    );
    let keys = EnvelopeKeys {
        aes_key: [0x11; 16],
        hmac_key: [0x22; 16],
    };
    services
        .signon
        .write()
        .unwrap()
        .put(b"token-1".to_vec(), keys);
    let server = Server::start(core, services).await.unwrap();

    let xuid = v["scenario"]["steps"][0]["identity"].as_str().unwrap();
    let mut s = TcpStream::connect(server.funnel).await.unwrap();
    if srx1 {
        s.write_all(format!("SRX1 XUID {xuid}\n").as_bytes())
            .await
            .unwrap();
    }
    let mut client = SignInClient::new(keys, b"token-1".to_vec(), 1);
    s.write_all(&client.hello()).await.unwrap();
    assert!(matches!(
        client.on_frame(&read_raw(&mut s).await).unwrap(),
        ClientEvent::SignedIn { .. }
    ));
    let (_, f79) = client.send(0x79, &[]).unwrap();
    let (_, f12e) = client.send(0x12E, &[0u8; 40]).unwrap();
    s.write_all(&[f79, f12e].concat()).await.unwrap();
    message(&mut s, &mut client).await;
    message(&mut s, &mut client).await;

    Harness {
        server,
        bus,
        s,
        client,
        state_file,
        dir,
        world,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn login_to_orbit_over_tcp_equals_the_python() {
    let v = scenario("tcp_flow");
    let Harness {
        server,
        s,
        client,
        state_file,
        dir,
        ..
    } = start("flow", &v).await;
    let (mut s, mut client) = (s, client);
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    let mut compared = 0;
    for (step, want) in steps.iter().zip(&results) {
        let msg = match step["op"].as_str().unwrap() {
            "req" => 0x0A,
            "sub" => 0x0C,
            _ => 0x0E,
        };
        let (id, frame) = client
            .send(msg, &unhex(step["hex"].as_str().unwrap()))
            .unwrap();
        s.write_all(&frame).await.unwrap();
        for o in want["outs"].as_array().unwrap() {
            let (m, got_id, status, payload) = message(&mut s, &mut client).await;
            assert_eq!(u64::from(m), o[0].as_u64().unwrap(), "step {step}");
            assert_eq!(status.map(u64::from), o[2].as_u64(), "step {step}");
            assert_eq!(payload, unhex(o[3].as_str().unwrap()), "step {step}");
            if m == 0x7B {
                assert_eq!(u64::from(got_id), o[1].as_u64().unwrap(), "push id");
            } else {
                assert_eq!(got_id, id);
            }
            compared += 1;
        }
    }
    assert!(compared >= 12, "{compared}");
    drop(s);
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.shutdown().await;
    // the account reached the state file (the Store writes behind; the shutdown flushes it)
    let doc: Json = serde_json::from_slice(&std::fs::read(&state_file).unwrap()).unwrap();
    let want = &v["result"]["state"]["accounts"][0];
    let got = &doc["accounts"][0];
    assert_eq!(got["account_id"], want["account_id"]);
    assert_eq!(got["characters"][0]["id"], want["characters"][0]["id"]);
    assert_eq!(
        got["characters"][0]["story"],
        want["characters"][0]["story"]
    );
    assert_eq!(
        got["characters"][0]["items"]["progressions"],
        want["characters"][0]["items"]["progressions"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn slot(v: &Json) -> SlotKey {
    SlotKey {
        bundle: u32::from_str_radix(v[0].as_str().unwrap(), 16).unwrap(),
        kind: v[1].as_u64().unwrap() as u16,
        index: v[2].as_u64().unwrap() as u16,
    }
}

/// The scenario's Python loot dict -> V5's LootEvent (what the activity host publishes).
fn loot_event(character_id: i64, e: &Json) -> WorldEvent {
    let source = match e["source"].as_str().unwrap() {
        "squad_kill" => LootSource::SquadKill {
            slot: Some(slot(&e["slot"])),
            count: e["count"].as_i64().unwrap_or(1),
            alive: e["alive"].as_i64(),
            was: e["was"].as_i64(),
            unclaimed: false,
            victim_label: None,
            bubble: None,
            scenario: None,
        },
        "table" => LootSource::Table {
            table: e["table"].as_str().unwrap().into(),
            beat: e["beat"].as_str().unwrap_or("").into(),
        },
        "incident" => LootSource::Incident {
            records: e["records"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| {
                    r.as_array()
                        .unwrap()
                        .iter()
                        .map(|x| x.as_u64().unwrap() as u16)
                        .collect()
                })
                .collect(),
            slots: Vec::new(),
            names: e["names"]
                .as_array()
                .map(|a| a.iter().map(|n| n.as_str().unwrap().to_string()).collect())
                .unwrap_or_default(),
        },
        other => panic!("{other}"),
    };
    let nonce = e.get("nonce").filter(|n| n.is_object()).map(|n| LootNonce {
        serial: n["serial"].as_u64().unwrap() as u32,
        kind: n["kind"].as_i64().unwrap() as i8,
        id: n["id"].as_i64().unwrap(),
    });
    WorldEvent::Content(ContentEvent::Loot(LootEvent {
        character_id,
        source,
        nonce,
        share: None,
    }))
}

/// The activity host's loot events published on the bus reach the player's actor, which rolls them on its gateway link
/// and pushes the result: the Python reference scenario "loot_rolls" replayed over TCP (requests sent, events published).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loot_events_from_the_bus_equal_the_python() {
    let v = scenario("loot_rolls");
    let Harness {
        server,
        bus,
        s,
        client,
        dir,
        ..
    } = start("loot", &v).await;
    let (mut s, mut client) = (s, client);
    let cid = v["result"]["state"]["accounts"][0]["characters"][0]["id"]
        .as_i64()
        .unwrap();
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    let mut pushes = 0;
    for (step, want) in steps.iter().zip(&results) {
        let op = step["op"].as_str().unwrap();
        if op == "loot" {
            for e in step["events"].as_array().unwrap() {
                bus.publish(loot_event(cid, e));
            }
        } else {
            let msg = if op == "req" { 0x0A } else { 0x0C };
            let (_, frame) = client
                .send(msg, &unhex(step["hex"].as_str().unwrap()))
                .unwrap();
            s.write_all(&frame).await.unwrap();
        }
        for o in want["outs"].as_array().unwrap() {
            let (m, got_id, status, payload) = message(&mut s, &mut client).await;
            assert_eq!(u64::from(m), o[0].as_u64().unwrap(), "{op}");
            assert_eq!(status.map(u64::from), o[2].as_u64(), "{op}");
            assert_eq!(payload, unhex(o[3].as_str().unwrap()), "{op}");
            if m == 0x7B {
                assert_eq!(u64::from(got_id), o[1].as_u64().unwrap(), "push id");
                if op == "loot" {
                    pushes += 1;
                }
            }
        }
    }
    assert!(pushes >= 6, "{pushes}");
    drop(s);
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// X6: L1 07:12Z NO LOOT on the gateway-less lane: the player of a link without an SRX1 identity is keyed by its link; its account's
/// events must still reach it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loot_events_reach_a_link_without_identity() {
    let v = scenario("loot_rolls");
    let Harness {
        server,
        bus,
        s,
        client,
        dir,
        ..
    } = start_with("loot_noid", &v, false).await;
    let (mut s, mut client) = (s, client);
    let cid = v["result"]["state"]["accounts"][0]["characters"][0]["id"]
        .as_i64()
        .unwrap();
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    let mut pushes = 0;
    for (step, want) in steps.iter().zip(&results) {
        let op = step["op"].as_str().unwrap();
        if op == "loot" {
            for e in step["events"].as_array().unwrap() {
                bus.publish(loot_event(cid, e));
            }
        } else {
            let msg = if op == "req" { 0x0A } else { 0x0C };
            let (_, frame) = client
                .send(msg, &unhex(step["hex"].as_str().unwrap()))
                .unwrap();
            s.write_all(&frame).await.unwrap();
        }
        for o in want["outs"].as_array().unwrap() {
            let (m, got_id, status, payload) = message(&mut s, &mut client).await;
            assert_eq!(u64::from(m), o[0].as_u64().unwrap(), "{op}");
            assert_eq!(status.map(u64::from), o[2].as_u64(), "{op}");
            assert_eq!(payload, unhex(o[3].as_str().unwrap()), "{op}");
            if m == 0x7B {
                assert_eq!(u64::from(got_id), o[1].as_u64().unwrap(), "push id");
                if op == "loot" {
                    pushes += 1;
                }
            }
        }
    }
    assert!(pushes >= 6, "{pushes}");
    drop(s);
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// R1-8 (X7b's REQUEST; X8): a panic inside the PlayerActor (here a WorldFeature hook that panics on one bus event) closes the
/// player's links (the console reconnects into a fresh actor) and writes `ws_actor_ended` to server.jsonl.
struct Boom;
impl frontier_world::WorldFeature for Boom {
    fn name(&self) -> &'static str {
        "x8_boom"
    }
    fn on_world_event(&self, event: &WorldEvent, _account: &mut frontier_world::Account) {
        if matches!(event, WorldEvent::Custom { topic, .. } if topic.as_str() == "x8_boom") {
            panic!("x8 test panic");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn player_actor_panic_closes_its_links() {
    let v = scenario("loot_rolls");
    let Harness {
        server,
        bus,
        s,
        client,
        dir,
        ..
    } = start_features("r1_8", &v, true, vec![Arc::new(Boom)]).await;
    let (mut s, mut client) = (s, client);
    let cid = v["result"]["state"]["accounts"][0]["characters"][0]["id"]
        .as_i64()
        .unwrap();
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    for (step, want) in steps.iter().zip(&results) {
        let op = step["op"].as_str().unwrap();
        if op == "loot" {
            break;
        }
        let msg = if op == "req" { 0x0A } else { 0x0C };
        let (_, frame) = client
            .send(msg, &unhex(step["hex"].as_str().unwrap()))
            .unwrap();
        s.write_all(&frame).await.unwrap();
        for _ in want["outs"].as_array().unwrap() {
            message(&mut s, &mut client).await;
        }
    }
    bus.publish(WorldEvent::Custom {
        topic: "x8_boom".into(),
        data: frontier_instance::Record::Other(frontier_instance::OpaqueValue(Arc::new(
            json!({"character_id": cid}),
        ))),
    });
    // the link closes: the read ends (EOF or reset) within a few seconds
    let mut buf = [0u8; 64];
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match s.read(&mut buf).await {
                Ok(0) | Err(_) => return true,
                Ok(_) => continue,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(closed, "the player's link was not closed");
    server.shutdown().await;
    let log = std::fs::read_to_string(dir.join("server").join("server.jsonl")).unwrap_or_default();
    let line = log
        .lines()
        .find(|l| l.contains("ws_actor_ended"))
        .unwrap_or_else(|| {
            panic!(
                "no ws_actor_ended line in {}: {}",
                dir.display(),
                &log[log.len().saturating_sub(3000)..]
            )
        });
    assert!(line.contains("x8 test panic"), "{line}");
    assert!(line.contains("\"links\":1"), "{line}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// One more console on the harness's server, signed in as `xuid` (SRX1 identity).
async fn connect(server: &Server, xuid: &str) -> (TcpStream, SignInClient) {
    let keys = EnvelopeKeys {
        aes_key: [0x11; 16],
        hmac_key: [0x22; 16],
    };
    let mut s = TcpStream::connect(server.funnel).await.unwrap();
    s.write_all(format!("SRX1 XUID {xuid}\n").as_bytes())
        .await
        .unwrap();
    let mut client = SignInClient::new(keys, b"token-1".to_vec(), 1);
    s.write_all(&client.hello()).await.unwrap();
    assert!(matches!(
        client.on_frame(&read_raw(&mut s).await).unwrap(),
        ClientEvent::SignedIn { .. }
    ));
    let (_, f79) = client.send(0x79, &[]).unwrap();
    let (_, f12e) = client.send(0x12E, &[0u8; 40]).unwrap();
    s.write_all(&[f79, f12e].concat()).await.unwrap();
    message(&mut s, &mut client).await;
    message(&mut s, &mut client).await;
    (s, client)
}

/// The 0x7B pushes that arrive on a link within `ms` (none expected after them).
async fn pushes_within(s: &mut TcpStream, c: &mut SignInClient, ms: u64) -> Vec<(u32, Vec<u8>)> {
    let mut got = Vec::new();
    while let Ok(f) = tokio::time::timeout(Duration::from_millis(ms), read_raw(s)).await {
        if let ClientEvent::Message {
            header, payload, ..
        } = c.on_frame(&f).unwrap()
        {
            if header.msg == 0x7B {
                got.push((header.id, payload));
            }
        }
    }
    got
}

/// Y13 (G1 13:09Z, g1g_k0s s005 t00105, regression of 318b299): a MemberJoined of a character whose family-2 object a peer
/// follows changes two things - the instance's member count (xdr_fireteam open slots) and the character's activity record. The
/// Python's next `_player_tick` pushes ONE version with both; Rust pushed the stale record (the service's membership follow) and
/// a second version right after (the actor's commit).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn member_joined_pushes_the_followed_object_once_with_the_new_record() {
    let mut v = scenario("two_players");
    v["scenario"]["cfg"]["xdr_fireteam"] = json!({"size": 8, "open_slots": true});
    v["scenario"]["cfg"]["xdr_handlers"] = json!(["fireteam_x360.py"]);
    let Harness {
        server,
        bus,
        s,
        client,
        dir,
        ..
    } = start("y13_follow", &v).await;
    let (mut s1, mut c1) = (s, client);
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    let (mut s2, mut c2) = connect(&server, "0009F1000000AA02").await;
    // AA01's login to orbit, AA02's, AA01's 702, AA02's family-0 and family-2 subscriptions to AA01 (steps 0-18)
    for (step, want) in steps.iter().zip(&results).take(19) {
        let (s, c) = if step["identity"] == "0009F1000000AA01" {
            (&mut s1, &mut c1)
        } else {
            (&mut s2, &mut c2)
        };
        let msg = if step["op"] == "req" { 0x0A } else { 0x0C };
        let (_, frame) = c.send(msg, &unhex(step["hex"].as_str().unwrap())).unwrap();
        s.write_all(&frame).await.unwrap();
        for _ in want["outs"].as_array().unwrap() {
            message(s, c).await;
        }
    }
    let acc = &v["result"]["state"]["accounts"][0];
    let (account_id, cid) = (
        acc["account_id"].as_i64().unwrap(),
        acc["characters"][0]["id"].as_i64().unwrap(),
    );
    assert!(pushes_within(&mut s2, &mut c2, 300).await.is_empty());
    bus.publish(WorldEvent::MemberJoined {
        host_id: 0x16DB,
        account_id,
        character_id: cid,
        member_index: 0,
        activity_index: 5,
    });
    let got = pushes_within(&mut s2, &mut c2, 1000).await;
    assert_eq!(got.len(), 1, "one family-2 push to the peer, got {got:?}");
    assert_eq!(&got[0].1[0..8], &[0, 0, 0, 1, 0, 0, 0, 2], "family 2");
    // Y2's case (G1 10:49Z k8) stays: another member joining that instance changes only AA01's open slots - still one push
    let acc2 = &v["result"]["state"]["accounts"][1];
    bus.publish(WorldEvent::MemberJoined {
        host_id: 0x16DB,
        account_id: acc2["account_id"].as_i64().unwrap(),
        character_id: acc2["characters"][0]["id"].as_i64().unwrap(),
        member_index: 1,
        activity_index: 5,
    });
    let got2 = pushes_within(&mut s2, &mut c2, 1000).await;
    assert_eq!(
        got2.len(),
        1,
        "the open-slots delta of AA01's object, got {got2:?}"
    );
    assert_ne!(
        got2[0].1[20..],
        got[0].1[20..],
        "open slots 7 -> 6 (bytes after the version)"
    );
    drop(s1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Y13 (G1 12:48Z, g1g_a2a s005 t00015): a console subscribes family 2 to a roster entry whose player logs in a moment later (the
/// account is not in the book yet). Rust answered with an empty snapshot that nothing re-sent; the Python, slower, answered after
/// the login with the character. Now the snapshot waits for the account: ONE push, v1, with the character, after the login.
/// When another family-2 subscription comes first (the Python's order: it answers in turn), or after FAMILY2_DEFER_S, the empty
/// snapshot of before goes out - and the account's first commit then sends the content as a delta.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn family2_snapshot_waits_for_the_peer_login() {
    let v = scenario("two_players");
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    async fn run(s: &mut TcpStream, c: &mut SignInClient, step: &Json, want: &Json) {
        let msg = if step["op"] == "req" { 0x0A } else { 0x0C };
        let (_, frame) = c.send(msg, &unhex(step["hex"].as_str().unwrap())).unwrap();
        s.write_all(&frame).await.unwrap();
        for _ in want["outs"].as_array().unwrap() {
            message(s, c).await;
        }
    }
    async fn sub(s: &mut TcpStream, c: &mut SignInClient, hex: &str) -> Vec<(u32, Vec<u8>)> {
        let (_, frame) = c.send(0x0C, &unhex(hex)).unwrap();
        s.write_all(&frame).await.unwrap();
        let (m, _, status, _) = message(s, c).await;
        assert_eq!((m, status), (0x0D, Some(200)));
        pushes_within(s, c, 300).await
    }
    const AA01: &str = "00000001000000020100f092a407b1f8";
    for (case, empty_first) in [("y13_defer", false), ("y13_defer_e", true)] {
        // the harness's console is AA02 here: its own login first (steps 8-15)
        let mut v2 = v.clone();
        v2["scenario"]["steps"] = json!(steps[8..].to_vec());
        let Harness {
            server,
            s,
            client,
            dir,
            ..
        } = start(case, &v2).await;
        let (mut s2, mut c2) = (s, client);
        for i in 8..16 {
            run(&mut s2, &mut c2, &steps[i], &results[i]).await;
        }
        // AA02 subscribes family 2 to AA01's root: no snapshot yet
        assert!(
            sub(&mut s2, &mut c2, "020100f092a407b1f8").await.is_empty(),
            "{case}: no empty snapshot"
        );
        // a 2nd family-2 subscription (a root that never logs in) before AA01's login: AA01's empty snapshot goes out first
        if empty_first {
            let got = sub(&mut s2, &mut c2, "020100000000000bad").await;
            assert_eq!(got.len(), 1, "{case}: {got:?}");
            assert_eq!(
                got[0].1,
                unhex(&format!("{AA01}000000010100000000")),
                "{case}: AA01 v1 empty"
            );
        }
        // AA01 logs in (steps 0-7)
        let (mut s1, mut c1) = connect(&server, "0009F1000000AA01").await;
        for i in 0..8 {
            run(&mut s1, &mut c1, &steps[i], &results[i]).await;
        }
        // AA01's account, then its character (a new account: two commits, each followed)
        let got = pushes_within(&mut s2, &mut c2, 1000).await;
        assert!(!got.is_empty(), "{case}: AA01's object");
        for (_, p) in &got {
            assert_eq!(&p[0..16], &unhex(AA01)[..], "{case}: family 2, AA01's root");
        }
        let first = &got[0].1;
        if empty_first {
            assert_eq!(
                &first[16..21],
                &unhex("0000000200"),
                "{case}: v2, a delta after the empty v1"
            );
        } else {
            assert_eq!(
                &first[16..21],
                &unhex("0000000101"),
                "{case}: v1, the snapshot"
            );
        }
        let last = &got[got.len() - 1].1;
        assert!(
            last.len() > 50,
            "{case}: AA01's character in the object: {got:?}"
        );
        if !empty_first {
            // a root that never logs in, alone: the empty snapshot after FAMILY2_DEFER_S
            assert!(sub(&mut s2, &mut c2, "020100000000000bad").await.is_empty());
        }
        let late = pushes_within(&mut s2, &mut c2, 3000).await;
        assert_eq!(late.len(), 1, "{case}: {late:?}");
        assert_eq!(
            late[0].1,
            unhex("00000001000000020100000000000bad000000010100000000")
        );
        drop((s1, s2));
        tokio::time::sleep(Duration::from_millis(100)).await;
        server.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Y13 (Y12's HIGH: /give never delivered): a gift owed to a logged-in player goes out at once - the waker ticks the receiver's
/// world link (Session::tick -> gift_tick): one items push, the ledger emptied.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_gift_is_delivered_without_waiting_for_a_client_message() {
    let v = scenario("loot_rolls");
    let Harness {
        server,
        s,
        client,
        dir,
        state_file,
        world,
        ..
    } = start("y13_gift", &v).await;
    let (mut s, mut client) = (s, client);
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    for (step, want) in steps.iter().zip(&results) {
        if step["op"] != "req" && step["op"] != "sub" {
            break;
        }
        let msg = if step["op"] == "req" { 0x0A } else { 0x0C };
        let (_, frame) = client
            .send(msg, &unhex(step["hex"].as_str().unwrap()))
            .unwrap();
        s.write_all(&frame).await.unwrap();
        for _ in want["outs"].as_array().unwrap() {
            message(&mut s, &mut client).await;
        }
    }
    assert!(pushes_within(&mut s, &mut client, 300).await.is_empty());
    let xuid = v["scenario"]["steps"][0]["identity"].as_str().unwrap();
    let path = frontier_world::gifts::sfx_path(&state_file, "chat_gifts");
    world.gifts.give(
        &path,
        "0009F10000000002",
        xuid,
        1626,
        "Alchemist Cast",
        1,
        None,
        1.0,
    );
    (world.gifts.waker.get().expect("the service sets the waker"))(xuid);
    let got = pushes_within(&mut s, &mut client, 1000).await;
    assert!(!got.is_empty(), "the gift's items push");
    let ledger: Json = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(ledger["owed"], json!({}), "{ledger}");
    assert_eq!(ledger["done"][0]["index"], 1626, "{ledger}");
    drop(s);
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// ET-1 (XeniaDestiny research/playtest/pt_20261029/NOTES_ET1.md; prod 2026-10-29 21:10:22Z, a player in an empty Tower): ST-8's
/// stale_family7 reads the time of a console's family-7 claim (instance_fireteam_x360 CLAIMS, `_install_claim_clock`); the port
/// never wrote it, so the guard was off on the Rust server. A real family-7 subscribe over TCP writes (leader, time) next to
/// FIRETEAM_LEADERS, a repeat refreshes the time, an unsubscribe leaves it, the link's close removes it with the entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn family7_claim_records_its_time_until_the_link_closes() {
    let v = scenario("two_players");
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    let Harness {
        server,
        s,
        client,
        dir,
        world,
        ..
    } = start("et1_claim", &v).await;
    let (mut s1, mut c1) = (s, client);
    let (mut s2, mut c2) = connect(&server, "0009F1000000AA02").await;
    // both logins to orbit (steps 0-15: AA01's, then AA02's)
    for (step, want) in steps.iter().zip(&results).take(16) {
        let (s, c) = if step["identity"] == "0009F1000000AA01" {
            (&mut s1, &mut c1)
        } else {
            (&mut s2, &mut c2)
        };
        let msg = if step["op"] == "req" { 0x0A } else { 0x0C };
        let (_, frame) = c.send(msg, &unhex(step["hex"].as_str().unwrap())).unwrap();
        s.write_all(&frame).await.unwrap();
        for _ in want["outs"].as_array().unwrap() {
            message(s, c).await;
        }
    }
    let accs = v["result"]["state"]["accounts"].as_array().unwrap();
    let (aa01, aa02) = (
        accs[0]["account_id"].as_u64().unwrap(),
        accs[1]["account_id"].as_u64().unwrap(),
    );
    assert_eq!(aa01, 0x0100_f092_a407_b1f8, "the scenario's AA01 root");
    let unix = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64()
    };
    async fn sub7(s: &mut TcpStream, c: &mut SignInClient, msg: u16) {
        let (_, frame) = c.send(msg, &unhex("070100f092a407b1f8")).unwrap();
        s.write_all(&frame).await.unwrap();
        let (m, _, status, _) = message(s, c).await;
        assert_eq!((m, status), (msg + 1, Some(200)), "the subscribe's answer");
        let _ = pushes_within(s, c, 200).await;
    }
    let claim = |w: &frontier_world::rules::World| w.fireteams().claims.get(&aa02).copied();
    assert_eq!(claim(&world), None, "no claim before the subscribe");
    // Join Fireteam on AA01: FIRETEAM_LEADERS[AA02] = AA01 and the claim's clock
    let t0 = unix();
    sub7(&mut s2, &mut c2, 0x0C).await;
    assert_eq!(world.fireteams().leaders.get(&aa02), Some(&aa01));
    let (lead, t1) = claim(&world).expect("the claim is recorded");
    assert_eq!(lead, aa01);
    assert!(
        t1 >= t0 - 0.01 && t1 <= unix() + 0.01,
        "the claim's time is the subscribe's: {t1} vs {t0}"
    );
    // a repeat claim on the same leader refreshes the time (the Python's clock writes on every accepted family-7 subscribe)
    tokio::time::sleep(Duration::from_millis(50)).await;
    sub7(&mut s2, &mut c2, 0x0C).await;
    let (_, t2) = claim(&world).unwrap();
    assert!(t2 > t1, "refreshed: {t2} > {t1}");
    // the client's unsubscribe right after a join (ST8-4) keeps both the entry and the claim
    sub7(&mut s2, &mut c2, 0x0E).await;
    assert_eq!(world.fireteams().leaders.get(&aa02), Some(&aa01));
    assert_eq!(claim(&world), Some((aa01, t2)));
    // the gateway link's close takes the entry, the claim and a lost_fireteam mark with it
    world.fireteams().lost.insert(aa02, unix());
    drop(s2);
    let mut gone = false;
    for _ in 0..100 {
        let ft = world.fireteams();
        if !ft.leaders.contains_key(&aa02)
            && !ft.claims.contains_key(&aa02)
            && !ft.lost.contains_key(&aa02)
        {
            gone = true;
            break;
        }
        drop(ft);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(gone, "the close removes the entry, the claim and the mark");
    drop(s1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// DROP1 (XeniaDestiny research/playtest/pt_20261104/NOTES_DROP1.md; prod 2026-11-04 20:59:23Z, a player's exotic engram from the Ultra
/// Ogre): a drop nobody picks up goes into the inventory ws_loot_drop_fallback seconds after it fell, through the player actor's
/// own wake (DropWake): the console sends nothing after the kill. The scenario "loot_rolls" up to its first loot step (a squad kill
/// with a nonce: a pending-loot entry, i.e. a drop in the world); its later pickups (601) are not sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drop_nobody_picks_up_reaches_the_inventory_without_a_client_message() {
    let mut v = scenario("loot_rolls");
    v["scenario"]["cfg"]["ws_loot_drop_fallback"] = json!(2.0);
    // the kill's drop lies in the world (prod: the boss tables' "drop": "world"), not straight in the inventory
    v["scenario"]["cfg"]["ws_loot_drop"] = json!("world");
    let Harness {
        server,
        bus,
        s,
        client,
        dir,
        world,
        ..
    } = start("drop1_fallback", &v).await;
    let (mut s, mut client) = (s, client);
    let cid = v["result"]["state"]["accounts"][0]["characters"][0]["id"]
        .as_i64()
        .unwrap();
    let steps = v["scenario"]["steps"].as_array().unwrap().clone();
    let results = v["result"]["steps"].as_array().unwrap().clone();
    for (step, want) in steps.iter().zip(&results) {
        let op = step["op"].as_str().unwrap();
        if op == "loot" {
            for e in step["events"].as_array().unwrap() {
                bus.publish(loot_event(cid, e));
            }
        } else {
            let msg = if op == "req" { 0x0A } else { 0x0C };
            let (_, frame) = client
                .send(msg, &unhex(step["hex"].as_str().unwrap()))
                .unwrap();
            s.write_all(&frame).await.unwrap();
        }
        for _ in want["outs"].as_array().unwrap() {
            message(&mut s, &mut client).await;
        }
        if op == "loot" {
            break;
        }
    }
    let pending = |world: &frontier_world::rules::World| {
        let acc = world
            .book
            .accounts()
            .into_iter()
            .find(|a| a.character(cid as u64).is_some())
            .expect("the account");
        frontier_world::items::pending_loot(acc.character(cid as u64).unwrap())
    };
    let before = pending(&world);
    assert_eq!(
        before.len(),
        1,
        "the kill left one drop in the world: {before:?}"
    );
    // nothing is sent from here on: the fall-back's pushes (the item's delta, the entry cleared) come from the actor's own wake
    let got = pushes_within(&mut s, &mut client, 4000).await;
    assert!(
        got.len() >= 2,
        "the drop's item delta and its cleared entry: {} pushes",
        got.len()
    );
    assert!(pending(&world).is_empty(), "the drop left the world");
    let log = std::fs::read_to_string(dir.join("server").join("server.jsonl")).unwrap_or_default();
    let lines: Vec<&str> = log
        .lines()
        .filter(|l| l.contains("\"loot_drop_fallback\""))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains("\"done\":true"), "{}", lines[0]);
    assert!(
        lines[0].contains(&format!("\"index\":{}", before[0].index)),
        "{}",
        lines[0]
    );
    drop(s);
    tokio::time::sleep(Duration::from_millis(100)).await;
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&dir);
}
