//! join_watchdog_x360 (FR23-J) as the host's instance feature: a joiner into others' instance that sends no kind 6 is fired after
//! timeout_s (+ quiet_s since its last kind 21): its searches avoid the instance's players, and leave_after_s later it leaves.
//! The creator alone is never watched. (Times scaled down: 0.2 s / 0.1 s / 0.2 s.)

mod common;

use std::sync::Arc;

use common::*;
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stuck_joiner_is_fired_then_leaves() {
    let sink = Arc::new(Collect::default());
    let settings = fixture_settings(
        json!({"ah_shared_instance": true, "ah_bubble_protocol": "bt2",
        "xdr_handlers": ["join_watchdog_x360.py"],
        "xdr_join_watchdog": {"enabled": true, "timeout_s": 0.2, "quiet_s": 0.1, "leave_after_s": 0.2, "avoid_s": 600}}),
    );
    let avoid = AvoidTable::default();
    let svc = Arc::new(
        HostService::new(HostDeps {
            settings,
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
        .unwrap()
        .with_avoid(avoid.clone()),
    );
    let mut a = Console::new(1, 1, 601, Some(&xuid(601)));
    let mut b = Console::new(2, 2, 602, Some(&xuid(602)));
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
    let what = |w: &str| {
        sink.notes("join_watchdog")
            .iter()
            .filter(|(c, l)| c == "t00002" && l.get("what") == Some(&J::from(w)))
            .count()
    };
    until("fired", || what("fired") == 1).await;
    // the boot: one membership to B alone (its own entry +0x248 = boot_reason 5)
    until("the boot", || {
        sink.notes("ah_send").iter().any(|(c, l)| {
            c == "t00002"
                && l.get("step") == Some(&J::from("join_watchdog_boot"))
                && l.get("boot_reason") == Some(&J::from(5))
        })
    })
    .await;
    assert!(!sink
        .notes("ah_send")
        .iter()
        .any(|(c, l)| c == "t00001" && l.get("step") == Some(&J::from("join_watchdog_boot"))));
    assert!(avoid
        .get(&xuid(602), 0.0)
        .is_some_and(|e| e.owners.contains(&xuid(601))));
    until("left", || what("left") == 1).await;
    // A is never watched (it made the instance alone)
    assert_eq!(
        sink.notes("join_watchdog")
            .iter()
            .filter(|(c, _)| c == "t00001")
            .count(),
        0
    );
}
