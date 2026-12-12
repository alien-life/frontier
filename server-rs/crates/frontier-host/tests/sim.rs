//! (a) In-process simulation: fake consoles (frontier-ah encoders) go through the ActivityHostService: launch (0x06 -> 0x07), join
//! (the burst), bubble transfers with their acks, snapshots per bubble from the scenario's dumps, supersede, leave, close, the
//! instance's end.

mod common;

use std::sync::Arc;

use common::*;
use frontier_ah::envelope::parse_host_notification;
use frontier_ah::sensor::parse_sensor_auth_update;
use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use serde_json::json;

fn shared() -> serde_json::Value {
    json!({"ah_shared_instance": true, "ah_bubble_protocol": "bt2", "ah_supersede_rejoin": true,
           "ah_entity_index_scheme": "pool", "ah_member_index_reuse": "above"})
}

fn kinds(g: &[Got]) -> Vec<u32> {
    g.iter().map(|x| x.kind).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_consoles_launch_join_cross_bubbles_supersede_and_leave() {
    let sink = Arc::new(Collect::default());
    let svc = service(fixture_settings(shared()), sink.clone());
    let mut a = Console::new(1, 0xA1, 1001, None);
    let mut b = Console::new(2, 0xB2, 1002, None);

    // launch: both get the same host id in 0x07
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let m = b.manager_request(40);
    svc.on_message(b.dyn_link(), &m);
    let ra = a.take();
    let rb = b.take();
    assert_eq!((ra.len(), rb.len()), (1, 1));
    assert_eq!(ra[0].msg, 7);
    assert_eq!(ra[0].body.len(), 137);
    let host = u64::from_be_bytes(ra[0].body[1..9].try_into().unwrap());
    assert_eq!(
        &rb[0].body[1..9],
        &host.to_be_bytes(),
        "the second console gets the instance's host id"
    );
    let inst = sink.notes("ah_instance");
    assert_eq!(inst[0].1.get("change"), Some(&json!("created")));
    assert_eq!(inst[1].1.get("change"), Some(&json!("joining")));
    assert_eq!(
        sink.notes("ah_scenario")[0].1.get("how"),
        Some(&json!("directory"))
    );

    // A joins: the burst join_result, entity_slots, membership, activity_state, world_globals
    let j = a.join(host);
    svc.on_message(a.dyn_link(), &j);
    until("A's join burst", || a.received() >= 5).await;
    let burst = a.take();
    assert_eq!(kinds(&burst)[..5], [4, 0, 11, 1, 2]);
    // join_result echoes the request: the nonce at the start of the body
    let s = schema();
    let jr = frontier_ah::host::decode_h2c(s, 4, &burst[0].body)
        .unwrap()
        .unwrap();
    assert_eq!(&jr.bytes[0..4], &0x1234_5678u32.to_be_bytes());
    assert_eq!(jr.bytes[0xF8], 0, "accepted");
    let gas = frontier_ah::host::decode_h2c(s, 1, &burst[3].body)
        .unwrap()
        .unwrap();
    assert!(
        gas.bytes.windows(15).any(|w| w == b"cosmo_patrols_1"),
        "the scenario named by the directory"
    );

    // B joins: its burst; A learns of B with a membership
    let j = b.join(host);
    svc.on_message(b.dyn_link(), &j);
    until("B's burst and A's membership", || {
        b.received() >= 5 && a.received() >= 1
    })
    .await;
    assert_eq!(kinds(&b.take())[..5], [4, 0, 11, 1, 2]);
    let ga = a.take();
    assert!(
        ga.iter().any(|g| g.kind == 11),
        "A gets a membership naming B: {:?}",
        kinds(&ga)
    );

    // A heads for bubble 7 (handle 56): the record naming the destination is acked to EVERY member, with ONE generation
    let t = a.transfer(56, -1, 1, 4);
    svc.on_message(a.dyn_link(), &t);
    until("the ack on both links", || {
        a.received() >= 1 && b.received() >= 1
    })
    .await;
    let (ga, gb) = (a.take(), b.take());
    if !ga.iter().any(|g| g.kind == 11) {
        for (c, l) in sink.take() {
            eprintln!("{c} {} {:?}", l.note, l.fields);
        }
        panic!("A got {:?}, B got {:?}", kinds(&ga), kinds(&gb));
    }
    let ma = ga.iter().find(|g| g.kind == 11).expect("A's ack");
    let mb = gb.iter().find(|g| g.kind == 11).expect("B's copy");
    let (va, vb) = (membership(&ma.body), membership(&mb.body));
    assert_eq!(
        generation(&va),
        generation(&vb),
        "one generation: both acks came out of one handle call"
    );
    let rows = ack_rows(&va);
    assert!(
        rows.iter()
            .any(|(h, acks)| *h == 56 && acks.contains(&(0, 1))),
        "row 56 acks member 0's sequence 1: {rows:?}"
    );

    // the entry refresh: a snapshot for bubble 7 with every global + bubble-7 slot of the dump (5 recorded ones + B's player)
    let r = a.refresh(7);
    svc.on_message(a.dyn_link(), &r);
    until("A's snapshot", || a.received() >= 1).await;
    let ga = a.take();
    let snap = ga.iter().find(|g| g.kind == 5).expect("a snapshot");
    let u = parse_sensor_auth_update(s, &snap.body).unwrap();
    assert!(u.snapshot && u.authority.is_some());
    let bundles: Vec<u32> = u.rows.iter().map(|r| r.slot.bundle).collect();
    assert_eq!(
        bundles.iter().filter(|b| **b == 0x2222_0007).count(),
        3,
        "bubble 7's slots"
    );
    assert_eq!(
        bundles.iter().filter(|b| **b == 0x2222_000D).count(),
        0,
        "not bubble 13's"
    );
    assert_eq!(
        bundles.iter().filter(|b| **b == 0x1111_0000).count(),
        3,
        "the global slots with a bubble (not the null one)"
    );
    let promote = u.authority.as_ref().unwrap().promote;
    assert!(promote & (1 << 7) != 0, "A holds bubble 7");
    let log = sink.notes("ah_send");
    assert!(log.iter().any(|(c, l)| c == "t00001"
        && l.get("step") == Some(&json!("snapshot"))
        && l.get("promote").is_some()));

    // cross to bubble 13 (handle 104), then its snapshot comes from sensors_b13.json
    let t = a.transfer(104, 56, 2, 4);
    svc.on_message(a.dyn_link(), &t);
    let r = a.refresh(13);
    svc.on_message(a.dyn_link(), &r);
    until("A's snapshot of 13", || {
        a.take().iter().any(|g| {
            g.kind == 5 && {
                let u = parse_sensor_auth_update(s, &g.body).unwrap();
                u.snapshot && u.rows.iter().any(|r| r.slot.bundle == 0x2222_000D)
            }
        })
    })
    .await;

    // the client's acks of generations reach the instance (kind 36): logged with value +0x0 as acklag_local.py reads it
    let ack = a.ack(generation(&va));
    svc.on_message(a.dyn_link(), &ack);
    until("ah_client kind 36", || {
        sink.notes("ah_client")
            .iter()
            .any(|(_, l)| l.get("kind") == Some(&json!(36)))
    })
    .await;
    let k36 = sink
        .notes("ah_client")
        .into_iter()
        .find(|(_, l)| l.get("kind") == Some(&json!(36)))
        .unwrap();
    assert_eq!(
        k36.1.get("value").and_then(|v| v.get("+0x0")),
        Some(&json!(generation(&va)))
    );
    let k21 = sink
        .notes("ah_client")
        .into_iter()
        .find(|(_, l)| l.get("kind") == Some(&json!(21)))
        .unwrap();
    assert_eq!(
        k21.1.get("transfer").and_then(|t| t.get("destination")),
        Some(&json!(56))
    );

    // supersede: A's account joins again on a new link (no 0x06: by host id); A's old member leaves first
    b.take();
    let mut a2 = Console::new(3, 0xA1, 1001, None);
    let j = a2.join(host);
    svc.on_message(a2.dyn_link(), &j);
    until("A2's burst", || a2.received() >= 5).await;
    assert_eq!(sink.notes("ah_supersede").len(), 1);
    let before = a.received();
    let t = a.transfer(56, 104, 3, 4);
    svc.on_message(a.dyn_link(), &t);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        a.received(),
        before,
        "the superseded link is not served any more"
    );
    assert!(sink
        .notes("ah_client")
        .iter()
        .any(|(c, l)| c == "t00001" && l.get("ignored").is_some()));

    // B leaves (kind 14): A2 gets a membership without B
    a2.take();
    let lv = b.leave();
    svc.on_message(b.dyn_link(), &lv);
    until("A2's membership after B left", || {
        a2.take().iter().any(|g| g.kind == 11)
    })
    .await;
    assert!(sink
        .notes("ah_instance")
        .iter()
        .any(|(_, l)| l.get("change") == Some(&json!("left"))));

    // every link closes: the instance ends
    svc.on_closed(b.link.id);
    svc.on_closed(a.link.id);
    svc.on_closed(a2.link.id);
    until("the instance's end", || svc.registry.instances().is_empty()).await;
    until("ah_instance ended", || {
        sink.notes("ah_instance")
            .iter()
            .any(|(_, l)| l.get("change") == Some(&json!("ended")))
    })
    .await;
    // per-link order: every 0x09 push id of a link rises by one
    for c in [&a, &b, &a2] {
        let g = c.link.got.lock().unwrap();
        let ids: Vec<u32> = g.iter().filter(|o| o.msg == 9).map(|o| o.id).collect();
        assert!(ids.windows(2).all(|w| w[1] == w[0] + 1), "{ids:?}");
        for o in g.iter().filter(|o| o.msg == 9) {
            assert_eq!(parse_host_notification(&o.payload).unwrap().session, host);
        }
    }
}

struct Book;
impl AccountLookup for Book {
    fn account_id(&self, _p: &[u8]) -> Option<i64> {
        None
    }
    fn owner(&self, account_id: i64) -> Option<AccountOwner> {
        (account_id == 1001).then(|| AccountOwner {
            platform_id: vec![0, 9, 0xF1, 0, 0, 0, 0, 2, 0, 0, 0, 0],
            xuid: "0009F10000000002".into(),
            characters: vec![10011],
        })
    }
}

/// SECURITY_AUDIT B2: a join naming another player's account is refused and the link stopped; the owner's own join passes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_join_must_name_the_links_own_account() {
    let sink = Arc::new(Collect::default());
    let svc = Arc::new(
        HostService::new(HostDeps {
            settings: fixture_settings(shared()),
            base: crate_dir(),
            sink: sink.clone(),
            bus: None,
            accounts: Some(Arc::new(Book)),
            share: None,
            features: None,
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 1024,
            log_hex: false,
        })
        .unwrap(),
    );
    let mut thief = Console::new(1, 0xEE, 1001, Some("0009F100000000FF"));
    let m = thief.manager_request(40);
    svc.on_message(thief.dyn_link(), &m);
    let j = thief.join(0);
    svc.on_message(thief.dyn_link(), &j);
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert_eq!(
        thief.take().iter().filter(|g| g.msg == 9).count(),
        0,
        "no answer to a refused join"
    );
    assert_eq!(sink.notes("ah_join_refused").len(), 1);
    let mut owner = Console::new(2, 0xA1, 1001, Some("0009F10000000002"));
    let m = owner.manager_request(40);
    svc.on_message(owner.dyn_link(), &m);
    let j = owner.join(0);
    svc.on_message(owner.dyn_link(), &j);
    until("the owner's burst", || owner.received() >= 6).await;
}

/// Solo (ah_shared_instance off): every link its own instance, the host id derived from its machine, as activityhost._host_id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn solo_links_get_their_own_instances() {
    let sink = Arc::new(Collect::default());
    let svc = service(fixture_settings(json!({})), sink.clone());
    let mut a = Console::new(1, 1, 1, None);
    let mut b = Console::new(2, 2, 2, None);
    for c in [&mut a, &mut b] {
        let m = c.manager_request(40);
        svc.on_message(c.dyn_link(), &m);
        let j = c.join(0);
        svc.on_message(c.dyn_link(), &j);
    }
    until("both bursts", || a.received() >= 6 && b.received() >= 6).await;
    let ha = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let hb = u64::from_be_bytes(b.take()[0].body[1..9].try_into().unwrap());
    assert_ne!(ha, hb);
    assert_eq!(
        ha,
        frontier_host::service::host_id_for(&Default::default(), &a.machine)
    );
    assert_eq!(svc.registry.instances().len(), 2);
}

/// An instance holds at most 19 consoles (the client's membership scan, MAX_ENTRIES): the 20th launch gets the next instance.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_twentieth_console_gets_the_next_instance() {
    let sink = Arc::new(Collect::default());
    let svc = service(fixture_settings(shared()), sink.clone());
    let mut hosts = Vec::new();
    let mut cs: Vec<Console> = (0..20)
        .map(|i| Console::new(i + 1, i as u8, 2000 + i as i64, None))
        .collect();
    for c in cs.iter_mut() {
        let m = c.manager_request(40);
        svc.on_message(c.dyn_link(), &m);
        let r = c.take();
        hosts.push(u64::from_be_bytes(r[0].body[1..9].try_into().unwrap()));
        let j = c.join(hosts[hosts.len() - 1]);
        svc.on_message(c.dyn_link(), &j);
    }
    assert!(hosts[..19].iter().all(|h| *h == hosts[0]));
    assert_ne!(hosts[19], hosts[0]);
    until("two instances", || svc.registry.instances().len() == 2).await;
}

/// Instance::set_dumped_bubbles from the scenario's dumps (b7, b13): a refresh naming bubble 5 (no dump) gets no snapshot, and
/// the authority over 5 is not taken (the Python refused before changing it).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_snapshot_for_a_bubble_without_a_dump() {
    let sink = Arc::new(Collect::default());
    let svc = service(fixture_settings(shared()), sink.clone());
    let mut a = Console::new(1, 0xA1, 1001, None);
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let host = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(host);
    svc.on_message(a.dyn_link(), &j);
    let t = a.transfer(40, -1, 1, 4);
    svc.on_message(a.dyn_link(), &t);
    let r = a.refresh(5);
    svc.on_message(a.dyn_link(), &r);
    let t = a.transfer(56, 40, 2, 4);
    svc.on_message(a.dyn_link(), &t);
    let r = a.refresh(7);
    svc.on_message(a.dyn_link(), &r);
    let s = schema();
    let mut snaps = Vec::new();
    until("bubble 7's snapshot", || {
        for g in a.take().into_iter().filter(|g| g.kind == 5) {
            let u = frontier_ah::sensor::parse_sensor_auth_update(s, &g.body).unwrap();
            if u.snapshot {
                snaps.push(u.authority.map(|p| p.promote).unwrap_or(0));
            }
        }
        snaps.iter().any(|p| p & (1 << 7) != 0)
    })
    .await;
    assert!(
        snaps.iter().all(|p| p & (1 << 5) == 0),
        "never a grant of bubble 5: {snaps:x?}"
    );
}
