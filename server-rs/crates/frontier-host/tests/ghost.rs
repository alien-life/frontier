//! ST-8 ghost_rescue on the live host (X1e, NOTES_X1 X1-37; instance_fireteam_x360 `_install_ghost_rescue`, staging composes it):
//! a console the PM-1 split placed into a live instance (its family-7 claim) that the host console then refuses (kind 13 for a
//! machine it never reserved) is relaunched once (chain st8:rescue:, its Lifetime 8 on its own link) and the instance is closed to
//! its account's next 0x06.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use frontier_codec::{Handle, Image, Presence};
use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use frontier_instance::Command;
use frontier_shell::fireteams::{FireteamSource, Published};
use serde_json::{json, Value as J};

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

fn svc(sink: Arc<Collect>, teams: Arc<Teams>) -> Arc<HostService> {
    svc_confirm(sink, teams, None)
}

/// `confirm_s`: xdr_fireteam_instance.ghost_confirm_s (ServerRE CX1 B1; None = the default, 30 s)
fn svc_confirm(sink: Arc<Collect>, teams: Arc<Teams>, confirm_s: Option<f64>) -> Arc<HostService> {
    let mut fi = json!({"stagger_s": 1.0, "stale_family7": true, "stale_family7_grace_s": 20.0, "ghost_rescue": true,
                        "ghost_window_s": 60.0, "ghost_chain_s": 3.0, "ghost_avoid_s": 600.0});
    if let Some(c) = confirm_s {
        fi["ghost_confirm_s"] = json!(c);
    }
    let settings = fixture_settings(json!({
        "ah_shared_instance": true, "ah_bubble_protocol": "bt2", "ah_supersede_rejoin": true,
        "ah_entity_index_scheme": "pool", "ah_member_index_reuse": "above",
        "ah_peer_reservations": true,
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_handlers": ["instance_beacon_x360.py"],
        "xdr_instance_beacon": {"raid": false},
        "xdr_fireteam_instance": fi,
        "ah_stranger_share_rows": ["pvp"],
    }));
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
            instance_mailbox: 1024,
            log_hex: false,
        })
        .unwrap()
        .with_fireteams(teams),
    )
}

fn launch(s: &HostService, c: &mut Console, row: i16) -> u64 {
    let m = c.manager_request(row);
    s.on_message(c.dyn_link(), &m);
    let r = c.take();
    u64::from_be_bytes(r[0].body[1..9].try_into().unwrap())
}

fn release(c: &mut Console, machine: [u8; 8]) -> frontier_shell::wire::BapMessage {
    let s = schema();
    let size = s.get(Handle(0x8080_0A1D)).unwrap().size as usize;
    let mut img = vec![0u8; size];
    img[8..16].copy_from_slice(&machine);
    let body = s
        .encode_image_bytes(
            Handle(0x8080_0A1D),
            &Image {
                bytes: img,
                presence: Presence::all(),
            },
        )
        .unwrap();
    c.notification(13, &body)
}

/// The immediate path (ghost_confirm_s 0: the rescue at the refusal, as before CX1 B1; a "launching" placement takes it with any
/// ghost_confirm_s, crate::ghost's unit test `only_fireteam_relations_are_watched`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_split_placement_is_rescued_once() {
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    teams.leaders.lock().unwrap().insert(202, 201);
    let s = svc_confirm(sink.clone(), teams, Some(0.0));
    let mut a = Console::new(1, 1, 201, Some(&xuid(201)));
    let mut b = Console::new(2, 2, 202, Some(&xuid(202)));
    let h = launch(&s, &mut a, 40);
    let j = a.join(h);
    s.on_message(a.dyn_link(), &j);
    until("the host's join", || a.received() >= 3).await;
    assert_eq!(
        launch(&s, &mut b, 40),
        h,
        "the split shares B into its leader's live patrol (family 7)"
    );
    let j = b.join(h);
    s.on_message(b.dyn_link(), &j);
    until("two members", || {
        s.registry.members_of_host(h).map(|m| m.len()) == Some(2)
    })
    .await;
    // the host console never reserved B: it releases B's machine at once (release_unknown)
    let r = release(&mut a, b.machine);
    s.on_message(a.dyn_link(), &r);
    let rescue = || {
        sink.notes("fireteam_instance")
            .into_iter()
            .filter(|(_, l)| l.get("what") == Some(&json!("ghost_rescue")))
            .map(|(c, l)| {
                (
                    c,
                    J::Object(
                        l.fields
                            .iter()
                            .map(|(k, v)| (k.to_string(), v.clone()))
                            .collect(),
                    ),
                )
            })
            .collect::<Vec<_>>()
    };
    until("the rescue", || !rescue().is_empty()).await;
    let (conn, line) = rescue().remove(0);
    assert_eq!(conn, "t00002", "logged on the placed console's link");
    assert_eq!(line["sent"], json!(true));
    assert_eq!(line["refused_by"], json!(201));
    assert_eq!(line["how"], json!("leader"));
    let serial = s
        .registry
        .take_chain(2021, 40)
        .expect("the rescue chain is noted for its chain_end");
    assert!(serial.starts_with("st8:rescue:40:"), "{serial}");
    // a second release: once per link
    let r = release(&mut a, b.machine);
    s.on_message(a.dyn_link(), &r);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(rescue().len(), 1);
    // the rescue's chain_end: a Lifetime 8 on B's link only (BEACON_FT-9: a rescue's end is its own)
    s.registry.note_chain(2021, 40, &serial);
    s.command(
        h,
        Command::Feature {
            name: "chain_end".into(),
            args: vec!["0.05".into(), "40".into(), "2021".into()],
        },
    );
    until("the private end", || {
        sink.notes("fireteam_instance").iter().any(|(_, l)| {
            l.get("what") == Some(&json!("private_end")) && l.get("sent") == Some(&json!(true))
        })
    })
    .await;
    let got8: Vec<String> = sink
        .notes("ah_send")
        .into_iter()
        .filter(|(_, l)| {
            l.get("lifetime_state") == Some(&json!(8)) || l.get("step") == Some(&json!("beat"))
        })
        .map(|(c, _)| c)
        .collect();
    assert_eq!(got8, vec!["t00002".to_string()]);
    // Y8: the beat's ah_send carries the Python's `_describe_rows` with_body (plan_lair3 / plan_ras2 read bundle / type / index)
    let beat_lines: Vec<frontier_host::adapter::Line> = sink
        .notes("ah_send")
        .into_iter()
        .map(|(_, l)| l)
        .filter(|l| l.get("step") == Some(&json!("beat")))
        .collect();
    let wb = beat_lines[0].get("with_body").expect("with_body");
    assert_eq!(wb[0]["type"], json!(16), "{wb}");
    assert!(wb[0]["payload_bits"].as_u64().unwrap() > 0, "{wb}");
    assert!(wb[0]["bundle"].as_str().is_some_and(|b| b.len() == 8));
    assert_eq!(beat_lines[0].get("reset_only"), Some(&json!([])));
    // B's next launch of the row: the refused instance is closed to it (avoided) -> an instance of its own
    let mut b2 = Console::new(3, 2, 202, Some(&xuid(202)));
    assert_ne!(launch(&s, &mut b2, 40), h);
    assert!(sink
        .notes("fireteam_instance")
        .iter()
        .any(|(_, l)| l.get("what") == Some(&json!("stranger_split"))
            && l.get("seen")
                .is_some_and(|v| v.to_string().contains("\"avoided\":true"))));
}

/// FTS1-1: a beacon entry chains both fireteam mates (pt5d:enter:), each console launches on its own, and the owner's release_unknown
/// right after the placement is no refusal: no rescue chain, no avoid entry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_beacon_entry_of_two_mates_is_not_rescued() {
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    teams.leaders.lock().unwrap().insert(202, 201);
    let s = svc(sink.clone(), teams);
    let mut a = Console::new(1, 1, 201, Some(&xuid(201)));
    let mut b = Console::new(2, 2, 202, Some(&xuid(202)));
    s.registry.note_chain(2011, 40, "pt5d:enter:40:1");
    s.registry.note_chain(2021, 40, "pt5d:enter:40:2");
    let h = launch(&s, &mut a, 40);
    let j = a.join(h);
    s.on_message(a.dyn_link(), &j);
    until("the host's join", || a.received() >= 3).await;
    assert_eq!(launch(&s, &mut b, 40), h);
    let j = b.join(h);
    s.on_message(b.dyn_link(), &j);
    until("two members", || {
        s.registry.members_of_host(h).map(|m| m.len()) == Some(2)
    })
    .await;
    let r = release(&mut a, b.machine);
    s.on_message(a.dyn_link(), &r);
    let lines = || {
        sink.notes("fireteam_instance")
            .into_iter()
            .filter(|(_, l)| l.get("what") == Some(&json!("ghost_rescue")))
            .collect::<Vec<_>>()
    };
    until("the ghost_rescue line", || !lines().is_empty()).await;
    assert_eq!(lines()[0].1.get("sent"), Some(&json!(false)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(sink
        .notes("fireteam_instance")
        .iter()
        .all(|(_, l)| l.get("what") != Some(&json!("private_end"))));
    // the instance stays open to B: its next launch of the row is not avoided
    let mut b2 = Console::new(3, 2, 202, Some(&xuid(202)));
    assert_eq!(launch(&s, &mut b2, 40), h);
}

fn lines(sink: &Collect, what: &str) -> Vec<(String, J)> {
    sink.notes("fireteam_instance")
        .into_iter()
        .filter(|(_, l)| l.get("what") == Some(&json!(what)))
        .map(|(c, l)| {
            (
                c,
                J::Object(
                    l.fields
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.clone()))
                        .collect(),
                ),
            )
        })
        .collect()
}

/// A's live patrol, B placed into it by the split (family 7: how "leader"), both members; then A refuses B (kind 13).
async fn refused_mate(s: &HostService, a: &mut Console, b: &mut Console) -> u64 {
    let h = launch(s, a, 40);
    let j = a.join(h);
    s.on_message(a.dyn_link(), &j);
    until("the host's join", || a.received() >= 3).await;
    assert_eq!(
        launch(s, b, 40),
        h,
        "the split shares B into its leader's live patrol"
    );
    let j = b.join(h);
    s.on_message(b.dyn_link(), &j);
    until("two members", || {
        s.registry.members_of_host(h).map(|m| m.len()) == Some(2)
    })
    .await;
    let r = release(a, b.machine);
    s.on_message(a.dyn_link(), &r);
    h
}

/// ServerRE CX1 B1: a fireteam mate refused by the kind 13 whose console then acknowledges its membership (kind 36) is a member:
/// `ghost_watch` start, then `ghost_watch` ok at ghost_confirm_s; no rescue, no chain, the instance stays open to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_mate_that_acknowledges_its_membership_is_not_rescued() {
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    teams.leaders.lock().unwrap().insert(202, 201);
    let s = svc_confirm(sink.clone(), teams, Some(0.6));
    let mut a = Console::new(1, 1, 201, Some(&xuid(201)));
    let mut b = Console::new(2, 2, 202, Some(&xuid(202)));
    let h = refused_mate(&s, &mut a, &mut b).await;
    until("the watch", || !lines(&sink, "ghost_watch").is_empty()).await;
    let (conn, start) = lines(&sink, "ghost_watch").remove(0);
    assert_eq!(conn, "t00002", "logged on the placed console's link");
    assert_eq!(start["state"], json!("start"));
    assert_eq!(start["how"], json!("leader"));
    assert_eq!(start["refused_by"], json!(201));
    assert_eq!(start["confirm_s"], json!(0.6));
    assert!(
        lines(&sink, "ghost_rescue").is_empty(),
        "no rescue on the kind 13"
    );
    // B's console takes the membership it was sent
    let gen = b
        .take()
        .iter()
        .filter(|g| g.msg == 9 && g.kind == 11)
        .map(|g| generation(&membership(&g.body)))
        .max()
        .expect("B got a membership");
    let ack = b.ack(gen);
    s.on_message(b.dyn_link(), &ack);
    until("the watch's end", || lines(&sink, "ghost_watch").len() >= 2).await;
    let (_, end) = lines(&sink, "ghost_watch").remove(1);
    assert_eq!(end["state"], json!("ok"), "{end}");
    assert_eq!(end["acked_generation"], json!(gen));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(lines(&sink, "ghost_rescue").is_empty());
    assert!(lines(&sink, "private_end").is_empty());
    assert!(s.registry.take_chain(2021, 40).is_none(), "no rescue chain");
    // a second kind 13 naming the confirmed member: no new watch
    let r = release(&mut a, b.machine);
    s.on_message(a.dyn_link(), &r);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(lines(&sink, "ghost_watch").len(), 2);
    // not avoided: B's next launch of the row goes to the same instance
    let mut b2 = Console::new(3, 2, 202, Some(&xuid(202)));
    assert_eq!(launch(&s, &mut b2, 40), h);
}

/// ServerRE CX1 B1: a fireteam mate refused by the kind 13 whose console acknowledges no membership is rescued at ghost_confirm_s, as
/// before (chain st8:rescue:, the instance closed to it), with why "no membership acknowledgement N s after a refused placement".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_mate_without_an_acknowledgement_is_rescued_at_confirm_s() {
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    teams.leaders.lock().unwrap().insert(202, 201);
    let s = svc_confirm(sink.clone(), teams, Some(0.4));
    let mut a = Console::new(1, 1, 201, Some(&xuid(201)));
    let mut b = Console::new(2, 2, 202, Some(&xuid(202)));
    let h = refused_mate(&s, &mut a, &mut b).await;
    until("the watch", || !lines(&sink, "ghost_watch").is_empty()).await;
    let t0 = std::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        lines(&sink, "ghost_rescue").is_empty(),
        "not before confirm_s"
    );
    until("the rescue", || !lines(&sink, "ghost_rescue").is_empty()).await;
    assert!(
        t0.elapsed() >= Duration::from_millis(300),
        "{:?}",
        t0.elapsed()
    );
    let (conn, line) = lines(&sink, "ghost_rescue").remove(0);
    assert_eq!(conn, "t00002");
    assert_eq!(line["sent"], json!(true));
    assert_eq!(line["how"], json!("leader"));
    assert_eq!(line["refused_by"], json!(201));
    assert!(
        line["why"]
            .as_str()
            .unwrap()
            .starts_with("no membership acknowledgement 0 s after a refused placement (kind 13 release_unknown from a member)"),
        "{line}"
    );
    assert_eq!(
        lines(&sink, "ghost_watch").len(),
        1,
        "the rescue is the watch's end"
    );
    let serial = s.registry.take_chain(2021, 40).expect("the rescue chain");
    assert!(serial.starts_with("st8:rescue:40:"), "{serial}");
    let mut b2 = Console::new(3, 2, 202, Some(&xuid(202)));
    assert_ne!(
        launch(&s, &mut b2, 40),
        h,
        "the refused instance is closed to it"
    );
}
