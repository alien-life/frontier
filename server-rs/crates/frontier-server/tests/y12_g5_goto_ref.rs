//! Y12 parity (AUDIT_A1 G5: admin_x360 goto into the same instance = a forced transfer through the host control queue).
//! admin_x360 cmd_goto (same instance, another bubble, `force`) queues the host command {"cmd": "transfer", "args": [<target's
//! bubble>], "player": <admin's character>}. tests/data/y12_g5_goto_ref.json (tools/y12_g5_goto_ref.py) is that command run by the
//! Python activityhost on its two-member shared instance (test_bubble_protocol.py's scene): with staging's ah_bubble_protocol "bt2"
//! (ah_transfer_per_member, scope "instance") the admin's link takes it and EVERY member holds the order (`_order_to_members`, BA-6:
//! "moves every member of the instance"); without per-member orders only the admin's link holds it (its shared membership still
//! carries it to every console). Compared: per console, the last membership after the command that carried an order.
//! Here the same command goes through frontier-server's SocialFacts::queue_command(Host, "transfer") on a live HostService with two
//! fake consoles, and the members' memberships are read for the transfer order (+0x5010: state 1, handle bubble << 3).

#[path = "../../frontier-host/tests/common/mod.rs"]
mod host_common;

use std::sync::Arc;

use frontier_host::Collect;
use frontier_server::social_facts::ServerFacts;
use frontier_social::facts::{QueueKind, QueuedCommand, SocialFacts};
use host_common::*;
use serde_json::{json, Value as J};

fn reference() -> J {
    let p = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/y12_g5_goto_ref.json"
    );
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

/// (state, handle) of the transfer order a membership body carries, if any
fn order_of(body: &[u8]) -> Option<(i64, i64)> {
    let v = membership(body);
    let o = v.get(0x2E48)?.get(0x21C8)?;
    let state = o.get(0)?.as_int()? as i64;
    let handle = o.get(4)?.get(4)?.as_int()? as i64;
    (state != 0).then_some((state, handle))
}

/// Runs one case: two members of one shared instance, the admin's transfer command through queue_command -> per member (A, F) the
/// order its memberships carried (the last one seen), as the Python's `orders`.
async fn run(admin: &str, bt2: bool) -> J {
    let mut extra = json!({"ah_shared_instance": true});
    if bt2 {
        extra["ah_bubble_protocol"] = json!("bt2");
    }
    let svc = service(fixture_settings(extra), Arc::new(Collect::default()));
    let mut a = Console::new(1, 0xA1, 21, None);
    let mut f = Console::new(2, 0xF2, 23, None);
    let m = a.manager_request(40);
    svc.on_message(a.dyn_link(), &m);
    let h = u64::from_be_bytes(a.take()[0].body[1..9].try_into().unwrap());
    let j = a.join(h);
    svc.on_message(a.dyn_link(), &j);
    until("A joined", || a.received() >= 5).await;
    let m = f.manager_request(40);
    svc.on_message(f.dyn_link(), &m);
    f.take();
    let j = f.join(h);
    svc.on_message(f.dyn_link(), &j);
    until("F joined", || f.received() >= 5).await;
    until("both members in the registry", || {
        svc.registry
            .all_facts()
            .iter()
            .any(|x| x.host_id == h && x.members.len() == 2)
    })
    .await;
    a.take();
    f.take();
    let facts = ServerFacts {
        world: Arc::new(frontier_world::rules::World::new(
            frontier_world::model::AccountBook::in_memory(),
        )),
        host: Some(svc.clone()),
        broker: None,
        roster: None,
        bus: Default::default(),
        pvp_rows: Vec::new(),
        rules: None,
        beacon: true,
    };
    let who = if admin == "A" { &a } else { &f };
    let ok = facts.queue_command(
        QueueKind::Host,
        QueuedCommand {
            serial: "admin:j1:transfer".into(),
            cmd: "transfer".into(),
            args: vec!["8".into()],
            player: who.character.to_string(),
            from_beat: None,
        },
    );
    assert!(ok, "queue_command took the transfer");
    let mut orders = [None, None];
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        for (i, c) in [&mut a, &mut f].into_iter().enumerate() {
            for g in c.take() {
                if g.msg == 9 && g.kind == 11 {
                    if let Some(o) = order_of(&g.body) {
                        orders[i] = Some(o);
                    }
                }
            }
        }
    }
    let one = |o: Option<(i64, i64)>| o.map_or(J::Null, |(s, b)| json!({"state": s, "bubble": b}));
    json!({"A": one(orders[0]), "F": one(orders[1])})
}

fn want(admin: &str, bt2: bool) -> J {
    let r = reference();
    r["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["admin"] == admin && (c["settings"].get("ah_bubble_protocol").is_some() == bt2))
        .map(|c| c["memberships"].clone())
        .unwrap()
}

/// Without per-member orders (not staging): the admin's link holds the order and the shared membership carries it to every console,
/// in both servers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_orders_the_admins_link_only() {
    assert_eq!(run("F", false).await, want("F", false));
}

/// Staging (bt2): the Python orders every member of the instance (the admin's goto ... force moves the whole instance to the target's
/// bubble, BA-6); the Rust queue_command sends Command::Transfer targeted at the admin's link only (social_facts.rs), so only the
/// admin moves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "Y12: differs, see NOTES_Y12"]
async fn bt2_orders_every_member_as_the_python() {
    assert_eq!(run("F", true).await, want("F", true), "admin = F (guest)");
    assert_eq!(run("A", true).await, want("A", true), "admin = A (host)");
}
