//! The invite broker inside the server (X1, NOTES_X1 X1-14): the HTTP routes over a socket (fireteam_broker.py make_handler, the
//! cases of XeniaDestiny/server/tests/test_p9_fireteam.py's HTTP section), the facts over a real account book (StoreSource.host /
//! friend), the family-7 guard (fireteam_x360 make_guard, join "open"), and the roster's invite flow (roster_x360 on_invite_send /
//! on_prompt_done) with a fake notice hub.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use frontier_server::broker::{
    make_token, Broker, BrokerCfg, BrokerSource, FriendFacts, HostFacts,
};
use frontier_server::broker_facts::{now_s, FireteamCfg, FireteamLayer, ServerSource};
use frontier_server::roster::{Roster, RosterCfg, RosterView};
use frontier_world::{Account, AccountBook, AccountsRead, World};
use serde_json::{json, Value as J};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HOST: &str = "0009000000A00001";
const ALICE: &str = "0009000000A00002";
const BOB: &str = "0009000000A00003";

fn session() -> [u8; 60] {
    let mut s = [0u8; 60];
    s[..12].copy_from_slice(&[0, 0x58, 0x44, 0x52, 0, 0, 0, 1, 10, 77, 110, 11]);
    s
}

/// Host online with one member, every friend 60 s in orbit (test_p9_fireteam's FakeSource), per-friend overrides.
struct Fake {
    friend_age: Mutex<Option<f64>>,
}

impl BrokerSource for Fake {
    fn default_host(&self) -> Option<String> {
        Some(HOST.into())
    }
    fn host(&self, x: &str, _now: f64) -> HostFacts {
        HostFacts {
            xuid: Some(x.into()),
            online: true,
            session: Some(session()),
            members: 1,
            since: Some(1.0),
            name: Some("Host".into()),
            ..HostFacts::default()
        }
    }
    fn friend(&self, _h: &str, _x: &str, _now: f64) -> FriendFacts {
        FriendFacts {
            known: true,
            selected_age: *self.friend_age.lock().unwrap(),
            ..FriendFacts::default()
        }
    }
    fn instance_alive(&self, _id: u64) -> bool {
        true
    }
}

fn secret() -> Vec<u8> {
    (0..32).collect()
}

async fn http(port: u16, req: String) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut out)).await;
    let t = String::from_utf8_lossy(&out).to_string();
    let code = t[9..12].parse().unwrap();
    let body = t
        .split_once("\r\n\r\n")
        .map(|x| x.1.to_string())
        .unwrap_or_default();
    (code, body)
}

fn get(path: &str, tok: Option<&str>) -> String {
    let auth = tok
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    format!("GET {path} HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n")
}

fn post(path: &str, tok: &str, body: &J) -> String {
    let b = body.to_string();
    format!(
        "POST {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {tok}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
        b.len()
    )
}

#[tokio::test]
async fn http_routes() {
    let src = Arc::new(Fake {
        friend_age: Mutex::new(Some(60.0)),
    });
    let b = Arc::new(Broker::new(
        src.clone(),
        secret(),
        BrokerCfg::default(),
        None,
    ));
    let addrs = frontier_server::broker_http::serve(b.clone(), &json!("127.0.0.1"), 0, false)
        .await
        .unwrap();
    let port = addrs[0].port();
    let tok = make_token(&secret(), ALICE).unwrap();
    assert_eq!(
        http(port, get("/healthz", None)).await,
        (200, "ok\n".into())
    );
    assert_eq!(http(port, get("/v1/status", None)).await.0, 401);
    let bad = format!("{}00", &tok[..tok.len() - 2]);
    assert_eq!(http(port, get("/v1/status", Some(&bad))).await.0, 401);
    let (c, body) = http(port, get("/v1/status", Some(&tok))).await;
    let s: J = serde_json::from_str(&body).unwrap();
    assert_eq!(c, 200);
    assert_eq!(s["you"], ALICE);
    assert_eq!(s["host"]["open"], 7);
    assert_eq!(s["invite_ready"], true);
    let (c, body) = http(port, get("/v1/invite", Some(&tok))).await;
    let inv: J = serde_json::from_str(&body).unwrap();
    assert_eq!(c, 200);
    assert_eq!(inv["inviter"], HOST);
    assert_eq!(inv["host_ina"], "10.77.110.11");
    assert!(inv["line"].as_str().unwrap().starts_with("DRE1X-"));
    let etag = inv["etag"].as_str().unwrap().to_string();
    // the same invite again with its etag: 204 after the (short) wait
    let (c, _) = http(
        port,
        get(&format!("/v1/invite?wait=0.2&etag={etag}"), Some(&tok)),
    )
    .await;
    assert_eq!(c, 204);
    let (c, body) = http(
        port,
        post("/v1/ack", &tok, &json!({"etag": etag, "state": "joined"})),
    )
    .await;
    assert_eq!(c, 200);
    assert_eq!(
        serde_json::from_str::<J>(&body).unwrap()["ack"]["state"],
        "joined"
    );
    assert!(b.invited_by(ALICE, HOST, now_s()));
    // a friend still settling: 425 with retry_after
    *src.friend_age.lock().unwrap() = Some(5.0);
    let (c, body) = http(port, get("/v1/invite", Some(&tok))).await;
    assert_eq!(c, 425);
    assert_eq!(
        serde_json::from_str::<J>(&body).unwrap()["reason"],
        "friend_not_in_orbit_yet"
    );
    // roster invite over the launcher route: BOB invites ALICE, ALICE accepts, GET /v1/invite.bin serves the 84 bytes
    *src.friend_age.lock().unwrap() = Some(60.0);
    let tb = make_token(&secret(), BOB).unwrap();
    let (c, body) = http(port, post("/v1/invite_for", &tb, &json!({"target": ALICE}))).await;
    assert_eq!(c, 200);
    let id = serde_json::from_str::<J>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (c, body) = http(port, post("/v1/accept", &tok, &json!({"id": id}))).await;
    assert_eq!(c, 200);
    assert!(serde_json::from_str::<J>(&body)
        .unwrap()
        .get("invite_b64")
        .is_none());
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(get("/v1/invite.bin", Some(&tok)).as_bytes())
        .await
        .unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), s.read_to_end(&mut out)).await;
    let body = &out[out.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4..];
    assert_eq!(body.len(), 84);
    assert_eq!(
        &body[8..16],
        &0x0009000000A00003u64.to_be_bytes(),
        "the inviter is BOB"
    );
    assert_eq!(http(port, post("/v1/ack", &tok, &json!(1))).await.0, 200);
    assert_eq!(http(port, get("/v1/nothing", Some(&tok))).await.0, 404);
    // a public address is refused unless allow_any
    assert!(
        frontier_server::broker_http::serve(b, &json!("8.8.8.8"), 0, false)
            .await
            .is_err()
    );
}

fn account(id: u64, xuid: &str, chars: Vec<J>) -> Account {
    let pid = frontier_world::model::xuid_platform_id(xuid, 36).unwrap();
    let mut a = Account::new(id, &pid, 0.0);
    a.characters = chars
        .into_iter()
        .map(|c| c.as_object().unwrap().clone())
        .collect();
    a
}

fn profile(sess: &[u8; 60], t: f64) -> J {
    json!({"id": 1, "name": "Hosty", "profile_t": t, "profile": {"32": {"1008": {"0": {"4": sess.to_vec()}}}}})
}

fn source(world: &Arc<World>, started: f64) -> ServerSource {
    ServerSource {
        world: Arc::downgrade(world),
        registry: None,
        fixed_host: None,
        started,
        left_at: Default::default(),
        orbit_on: AtomicBool::new(false),
        orbit_max_age_s: 600.0,
        online_fn: Default::default(),
        member_fn: true,
    }
}

#[test]
fn facts_from_the_account_book() {
    let now = now_s();
    let book = AccountBook::in_memory();
    book.commit(&account(11, HOST, vec![profile(&session(), now - 5.0)]));
    book.commit(&account(
        12,
        ALICE,
        vec![json!({"id": 2, "name": "a", "selected_t": now - 30.0})],
    ));
    let world = Arc::new(World::new(book));
    let s = source(&world, now - 100.0);
    // in orbit, no instance: offline unless ORBIT is on (then online by its fresh published session, members = its fireteam)
    let h = s.host(HOST, now);
    assert_eq!(h.name.as_deref(), Some("Hosty"));
    assert_eq!(h.session, Some(session()));
    assert!(!h.online);
    s.orbit_on.store(true, std::sync::atomic::Ordering::Relaxed);
    world.fireteams().leaders.insert(13, 11);
    let h = s.host(HOST, now);
    assert!(h.online && h.orbit);
    assert_eq!(h.members, 2);
    // a session from before the server started is not published
    let s_late = source(&world, now);
    assert!(s_late.host(HOST, now).session.is_none());
    // the friend: 30 s past character select; a later leave restarts the settle time
    let f = s.friend(HOST, ALICE, now);
    assert!(f.known);
    assert_eq!(f.selected_age, Some(30.0));
    s.note_left(12, now - 2.0);
    assert_eq!(s.friend(HOST, ALICE, now).selected_age, Some(2.0));
    assert!(!s.friend(HOST, BOB, now).known);
    // already in the leader's fireteam: the family-7 entry, or the same published session
    let a = world
        .book
        .peek(&frontier_world::model::xuid_platform_id(ALICE, 36).unwrap())
        .unwrap();
    let h = world
        .book
        .peek(&frontier_world::model::xuid_platform_id(HOST, 36).unwrap())
        .unwrap();
    assert!(!s.already_in_fireteam(&a, &h));
    world.fireteams().leaders.insert(12, 11);
    assert!(s.already_in_fireteam(&a, &h));
}

#[tokio::test]
async fn the_family7_guard_open_policy() {
    let now = now_s();
    let book = AccountBook::in_memory();
    book.commit(&account(11, HOST, vec![profile(&session(), now)]));
    book.commit(&account(12, ALICE, vec![json!({"id": 2})]));
    book.commit(&account(13, BOB, vec![json!({"id": 3})]));
    let world = Arc::new(World::new(book));
    let settings = json!({"xdr_handlers": ["fireteam_x360.py"],
        "xdr_fireteam": {"size": 2, "join": "open", "colocated_reserve": true,
                         "broker": {"bind": "127.0.0.1", "port": 0, "auto_invite": false}}});
    let cfg = FireteamCfg::from_settings(settings.as_object().unwrap()).unwrap();
    assert_eq!(cfg.join, "open");
    let src = Arc::new(source(&world, now - 10.0));
    let broker = Arc::new(Broker::new(
        src.clone(),
        secret(),
        cfg.broker.clone().unwrap().cfg,
        None,
    ));
    let layer = FireteamLayer::new(cfg, Some(broker), src, test_log());
    // the leader alone: room for one
    assert!(layer.guard(ALICE, HOST));
    world.fireteams().leaders.insert(12, 11);
    // ALICE is in (size 2): BOB is refused, ALICE herself still counts as allowed (excluded from the count)
    assert!(!layer.guard(BOB, HOST));
    assert!(layer.guard(ALICE, HOST));
    // an unknown claimant / leader is refused
    assert!(!layer.guard("0009000000A0000F", HOST));
    // not composed: no layer
    assert!(
        FireteamCfg::from_settings(json!({"xdr_fireteam": {"size": 8}}).as_object().unwrap())
            .is_none()
    );
}

fn test_log() -> frontier_shell::log::Logger {
    let dir = std::env::temp_dir().join(format!("frontier-broker-guard-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    frontier_shell::log::Logger::open(
        &dir.join("server.jsonl"),
        64,
        frontier_shell::log::BlobPolicy {
            hex: false,
            limit: 0,
        },
    )
    .unwrap()
}

#[derive(Default)]
struct Hub {
    sent: Mutex<Vec<(String, J)>>,
    shows: Mutex<Vec<(String, String, String)>>,
}

impl RosterView for Hub {
    fn players(&self) -> Vec<String> {
        vec![HOST.into(), ALICE.into()]
    }
    fn caps(&self, p: &str) -> Vec<String> {
        if p == ALICE {
            vec!["roster".into(), "prompt".into(), "invite".into()]
        } else {
            vec!["roster".into()]
        }
    }
    fn send(&self, p: &str, m: &J) -> usize {
        self.sent.lock().unwrap().push((p.into(), m.clone()));
        1
    }
    fn show(&self, p: &str, _nid: &str, title: &str, sub: &str, _ttl: f64) -> usize {
        self.shows
            .lock()
            .unwrap()
            .push((p.into(), title.into(), sub.into()));
        1
    }
    fn character_name(&self, x: &str) -> Option<String> {
        (x == HOST).then(|| "Hosty".into())
    }
    fn instance(&self, _x: &str) -> Option<(Option<i32>, usize)> {
        None
    }
    fn session(&self, _x: &str) -> Option<([u8; 60], f64)> {
        None
    }
}

#[test]
fn roster_invites_prompt_accept_deliver() {
    let src = Arc::new(Fake {
        friend_age: Mutex::new(Some(5.0)),
    });
    let b = Arc::new(Broker::new(
        src.clone(),
        Vec::new(),
        BrokerCfg {
            auto_invite: false,
            ..BrokerCfg::default()
        },
        None,
    ));
    let s = json!({"xdr_handlers": ["roster_x360.py"], "xdr_roster": {"invite": {"retry_s": 2}}});
    let cfg = RosterCfg::from_settings(
        s.as_object().unwrap(),
        std::path::Path::new("/nonexistent/destiny_re"),
    )
    .unwrap();
    let hub = Arc::new(Hub::default());
    let mut r = Roster::new(cfg, hub.clone(), None, 0.0);
    r.broker = Some(b);
    let now = 1000.0;
    // HOST invites ALICE (and itself: refused "THAT IS YOU")
    r.on_invite_send(
        HOST,
        &json!({"event": "invite_send", "to": [ALICE.to_lowercase(), HOST]}),
        now,
    );
    let sent = hub.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, ALICE);
    assert_eq!(sent[0].1["type"], "prompt");
    assert_eq!(sent[0].1["text"], "Hosty invited you to their fireteam");
    let id = sent[0].1["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("invite:"));
    let shows = hub.shows.lock().unwrap().clone();
    assert_eq!(
        shows[0],
        (HOST.into(), "INVITE SENT".into(), "Guardian 0002".into())
    );
    assert_eq!(
        shows[1],
        (HOST.into(), "INVITE NOT SENT".into(), "THAT IS YOU".into())
    );
    // ALICE holds X while still settling: retry after retry_s
    let done = json!({"event": "prompt_done", "id": id});
    assert_eq!(r.on_prompt_done(ALICE, &done, now + 1.0), Some(2.0));
    // a beacon's prompt is not the roster's
    assert_eq!(
        r.on_prompt_done(ALICE, &json!({"id": "beacon:x"}), now),
        None
    );
    *src.friend_age.lock().unwrap() = Some(30.0);
    assert_eq!(r.on_prompt_done(ALICE, &done, now + 3.0), None);
    let sent = hub.sent.lock().unwrap().clone();
    assert_eq!(sent[1].1, json!({"type": "prompt_clear"}));
    assert_eq!(sent[2].1["type"], "invite");
    assert_eq!(sent[2].1["xinvite_hex"].as_str().unwrap().len(), 168);
    assert_eq!(hub.shows.lock().unwrap()[2].1, "INVITE ACCEPTED");
    // the same prompt again: the invite is gone (404: nothing shown)
    assert_eq!(r.on_prompt_done(ALICE, &done, now + 4.0), None);
    assert_eq!(hub.sent.lock().unwrap().len(), 3);
}
