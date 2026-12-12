//! drop_rejoin_x360 (ST-8 C / D, CB1) on the real service: a console drops (its activity-host link and its gateway link close) out of
//! an instance whose matchmaking host stays; "avoid" marks the host in the avoid table, "reserve" makes the host's spent kind 12 when
//! the dropped console's find is answered with the host's older session (the host gets a membership listing the reservation), r33.

mod common;

use std::sync::Arc;

use common::*;
use frontier_connect::lobby::directory::MatchSession;
use frontier_host::drop_rejoin::DropRejoin;
use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use frontier_shell::avoid::AvoidTable;
use serde_json::{json, Value as J};

fn xuid(acc: i64) -> String {
    format!("0009F100{:08X}", acc)
}
struct Book;
impl AccountLookup for Book {
    fn account_id(&self, p: &[u8]) -> Option<i64> {
        (p.len() == 36).then(|| i64::from(u32::from_be_bytes(p[4..8].try_into().unwrap())))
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

fn setup(mode: &str) -> (Arc<HostService>, Arc<DropRejoin>, AvoidTable, Arc<Collect>) {
    let sink = Arc::new(Collect::default());
    let settings = fixture_settings(
        json!({"ah_shared_instance": true, "ah_bubble_protocol": "bt2",
        "ah_entity_index_scheme": "pool", "ah_member_index_reuse": "above", "ah_reservations": true,
        "xdr_handlers": ["drop_rejoin_x360.py"],
        "xdr_drop_rejoin": {"enabled": true, "mode": mode, "window_s": 20, "r33_avoid": true}}),
    );
    let svc = Arc::new(
        HostService::new(HostDeps {
            settings: settings.clone(),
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
    let avoid = AvoidTable::default();
    let dr =
        DropRejoin::install(&settings, svc.registry.clone(), avoid.clone(), sink.clone()).unwrap();
    (svc, dr, avoid, sink)
}

async fn two_members(svc: &HostService) -> (Console, Console, u64) {
    let mut a = Console::new(1, 1, 501, Some(&xuid(501)));
    let mut b = Console::new(2, 2, 502, Some(&xuid(502)));
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let h = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(h);
    svc.on_message(a.dyn_link(), &j);
    until("A joined", || a.received() >= 5).await;
    let m = b.manager_request(40);
    svc.on_message(b.dyn_link(), &m);
    b.take();
    let j = b.join(h);
    svc.on_message(b.dyn_link(), &j);
    until("B joined", || b.received() >= 5).await;
    (a, b, h)
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

fn whats(sink: &Collect) -> Vec<J> {
    sink.notes("drop_rejoin")
        .into_iter()
        .filter_map(|(_, l)| l.get("what").cloned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_console_avoids_its_old_host() {
    let (svc, dr, avoid, sink) = setup("avoid");
    let (_a, b, _h) = two_members(&svc).await;
    dr.gateway_closed(&xuid(502), now());
    svc.on_closed(b.link.id);
    until("the drop", || whats(&sink).contains(&json!("avoid"))).await;
    let e = avoid.get(&xuid(502), now()).expect("an avoid entry");
    assert!(e.owners.contains(&xuid(501)));
    // r33: a find that handed B A's session, then reason 33 -> avoid up to that session
    let s = MatchSession {
        conn: "t9".into(),
        peer: None,
        id: vec![1; 8],
        t: now(),
        owner: Some(xuid(501)),
        record: vec![],
        info: vec![],
        u32s: vec![],
        act: None,
        adv: None,
    };
    dr.on_find(&xuid(503), &[s], now());
    dr.on_client_error(&xuid(503), Some(33), now());
    assert!(avoid
        .get(&xuid(503), now())
        .is_some_and(|e| e.owners.contains(&xuid(501))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_console_heading_back_is_reserved() {
    let (svc, dr, _avoid, sink) = setup("reserve");
    let (mut a, b, _h) = two_members(&svc).await;
    let t_before = now() - 5.0;
    a.take();
    svc.on_closed(b.link.id);
    until("the leave membership", || {
        a.take().iter().any(|g| g.kind == 11)
    })
    .await;
    // the gateway closes 1 s later: decided then
    dr.gateway_closed(&xuid(502), now());
    assert!(whats(&sink).contains(&json!("drop_recorded")));
    // B's find is answered with A's session made before the drop -> the reservation from A's link
    let s = MatchSession {
        conn: "t1".into(),
        peer: None,
        id: vec![1; 8],
        t: t_before,
        owner: Some(xuid(501)),
        record: vec![],
        info: vec![],
        u32s: vec![],
        act: None,
        adv: None,
    };
    dr.on_find(&xuid(502), &[s], now());
    assert!(whats(&sink).contains(&json!("reserved")));
    until("A's membership with the reservation", || {
        a.take().iter().any(|g| g.kind == 11)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leave_by_kind_14_or_one_link_records_nothing() {
    let (svc, dr, avoid, sink) = setup("avoid");
    let (mut a, b, _h) = two_members(&svc).await;
    // the activity-host link alone (no gateway close): kept, nothing marked
    a.take();
    svc.on_closed(b.link.id);
    until("the leave membership", || {
        a.take().iter().any(|g| g.kind == 11)
    })
    .await;
    dr.gateway_closed(&xuid(502), now() + 60.0);
    assert!(whats(&sink).contains(&json!("kept")));
    assert!(avoid.get(&xuid(502), now()).is_none());
}

/// `_on_claim` (X2's "family7_claim"): the dropped console's Join Fireteam on a member of its old instance reserves its entry; a
/// claim on an account that is not a member there does nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_fireteam_claim_on_the_old_instance_reserves() {
    let (svc, dr, _avoid, sink) = setup("reserve");
    let (mut a, b, _h) = two_members(&svc).await;
    a.take();
    svc.on_closed(b.link.id);
    until("the leave membership", || {
        a.take().iter().any(|g| g.kind == 11)
    })
    .await;
    dr.gateway_closed(&xuid(502), now());
    assert_eq!(
        dr.on_claim(&xuid(502), 999, now()),
        None,
        "not a member there"
    );
    assert_eq!(dr.on_claim(&xuid(502), 501, now()), Some("reserved"));
    assert!(whats(&sink).contains(&json!("reserved")));
    // the registry learns the reservation with its character (the broker's friend.joining reads it)
    until("the reservation in the registry", || {
        svc.registry
            .facts_of_xuid(&xuid(501))
            .is_some_and(|f| f.reservations.iter().any(|r| r.2 == 5021))
    })
    .await;
}
