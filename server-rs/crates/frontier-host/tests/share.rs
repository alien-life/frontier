//! Instance selection with prod's composition (X1, gate cause 1): ah_shared_instance true + instance_fireteam_x360's PM-1 stranger
//! split (ah_stranger_share_rows ["pvp"]) + BEACON_FT-12 unique host ids. Mirrors the Python run in the gate (replay_runs/gate4,
//! python/server/out/server/server.jsonl): every stranger's launch of row 0 got an instance of its own, keys ["activity", 0],
//! ["activity", 0, 1], ..., the host id derived from its own machine; a fireteam member shares its leader's instance.

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use common::*;
use frontier_host::adapter::Line;
use frontier_host::share::derived_host_id;
use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use frontier_shell::fireteams::{FireteamSource, Published};
use serde_json::{json, Value as J};

fn prod_like() -> J {
    json!({"ah_shared_instance": true, "ah_bubble_protocol": "bt2", "ah_supersede_rejoin": true,
           "ah_entity_index_scheme": "pool", "ah_member_index_reuse": "above",
           "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
           "xdr_fireteam_instance": {"stagger_s": 1.0},
           "ah_stranger_share_rows": ["pvp"]})
}

fn xuid(acc: i64) -> String {
    format!("0009F100{:08X}", acc)
}

/// gamestate.STORE: every test account logged in (its platform id = its XUID padded to 36 bytes).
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
    sessions: Mutex<HashMap<i64, Published>>,
}
impl FireteamSource for Teams {
    fn family7_leader(&self, a: i64) -> Option<i64> {
        self.leaders.lock().unwrap().get(&a).copied()
    }
    fn published(&self, a: i64, _c: Option<i64>) -> Option<Published> {
        self.sessions.lock().unwrap().get(&a).cloned()
    }
}

fn svc(sink: Arc<Collect>, teams: Arc<Teams>, extra: J) -> Arc<HostService> {
    let mut settings = fixture_settings(prod_like());
    if let J::Object(e) = extra {
        settings.extend(e);
    }
    Arc::new(
        HostService::new(HostDeps {
            settings,
            base: crate_dir(),
            sink,
            bus: None,
            accounts: Some(Arc::new(Book)),
            share: None,
            features: None,
            placement: frontier_actor::Placement::Current,
            instance_mailbox: 1024,
            log_hex: false,
        })
        .unwrap()
        .with_fireteams(teams),
    )
}

fn console(id: u64, acc: i64) -> Console {
    Console::new(id, id as u8, acc, Some(&xuid(acc)))
}

fn launch(svc: &HostService, c: &mut Console, row: i16) -> u64 {
    let m = c.manager_request(row);
    svc.on_message(c.dyn_link(), &m);
    let r = c.take();
    assert_eq!(r[0].msg, 7);
    u64::from_be_bytes(r[0].body[1..9].try_into().unwrap())
}

fn keys(sink: &Collect) -> Vec<J> {
    sink.notes("ah_instance")
        .into_iter()
        .filter_map(|(_, l)| l.get("key").cloned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn strangers_get_instances_of_their_own() {
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), Arc::new(Teams::default()), json!({}));
    let mut cs: Vec<Console> = (1..=3).map(|i| console(i, 100 + i as i64)).collect();
    let mut hosts = Vec::new();
    for c in cs.iter_mut() {
        let h = launch(&s, c, 0);
        let j = c.join(h);
        s.on_message(c.dyn_link(), &j);
        hosts.push(h);
    }
    for (i, c) in cs.iter().enumerate() {
        assert_eq!(
            hosts[i],
            frontier_host::service::host_id_for(&Default::default(), &c.machine)
        );
    }
    assert_eq!(
        keys(&sink),
        vec![
            json!(["activity", 0]),
            json!(["activity", 0, 1]),
            json!(["activity", 0, 2])
        ]
    );
    until("three instances", || s.registry.instances().len() == 3).await;
    let split = sink.notes("fireteam_instance");
    assert_eq!(
        split.len(),
        2,
        "the first launch saw no live instance: no line (the Python's `if seen or key != key0`)"
    );
    assert_eq!(
        split[1].1.get("seen").and_then(J::as_array).map(Vec::len),
        Some(2)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fireteam_shares_its_leaders_instance() {
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    teams.leaders.lock().unwrap().insert(202, 201);
    let s = svc(sink.clone(), teams.clone(), json!({}));
    let mut lead = console(1, 201);
    let h = launch(&s, &mut lead, 40);
    let j = lead.join(h);
    s.on_message(lead.dyn_link(), &j);
    until("the leader's join", || lead.received() >= 5).await;
    // family 7: 202 named 201 -> same instance
    let mut member = console(2, 202);
    assert_eq!(launch(&s, &mut member, 40), h);
    // a stranger -> its own
    let mut stranger = console(3, 203);
    assert_ne!(launch(&s, &mut stranger, 40), h);
    // a stranger whose fresh 702 publishes the leader's session (its console joined the leader's Xbox session) -> shares
    // (Console machines have a zero ina, so `_session_leader` names nobody; the equal published XNKIDs decide: "session")
    let mut sess = [0u8; 60];
    sess[..8].copy_from_slice(&[0, 0x58, 0x44, 0x52, 0, 2, 0, 1]);
    sess[8..12].copy_from_slice(&[10, 0, 0, 1]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    teams.sessions.lock().unwrap().insert(
        201,
        Published {
            session: sess,
            profile_t: now,
        },
    );
    teams.sessions.lock().unwrap().insert(
        204,
        Published {
            session: sess,
            profile_t: now,
        },
    );
    let mut friend = console(4, 204);
    assert_eq!(launch(&s, &mut friend, 40), h);
    let split = sink.notes("fireteam_instance");
    let hows: Vec<Option<&J>> = split.iter().map(|(_, l)| l.get("how")).collect();
    assert_eq!(
        hows,
        vec![
            Some(&json!("leader")),
            Some(&J::Null),
            Some(&json!("session"))
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rows_where_strangers_share() {
    let sink = Arc::new(Collect::default());
    let s = svc(
        sink.clone(),
        Arc::new(Teams::default()),
        json!({"ah_stranger_share_rows": [40]}),
    );
    let mut a = console(1, 301);
    let mut b = console(2, 302);
    let h = launch(&s, &mut a, 40);
    assert_eq!(
        launch(&s, &mut b, 40),
        h,
        "row 40 is a stranger row: one instance"
    );
    let mut c = console(3, 303);
    let mut d = console(4, 304);
    let h0 = launch(&s, &mut c, 0);
    assert_ne!(launch(&s, &mut d, 0), h0, "row 0 is not: split");
    // without instance_fireteam_x360 composed nothing splits (activityhost's own rule: one instance per activity)
    let sink2 = Arc::new(Collect::default());
    let s2 = svc(
        sink2,
        Arc::new(Teams::default()),
        json!({"xdr_handlers_early": []}),
    );
    let mut e = console(5, 305);
    let mut f = console(6, 306);
    let h = launch(&s2, &mut e, 0);
    assert_eq!(launch(&s2, &mut f, 0), h);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_instance_never_takes_a_live_ones_host_id() {
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), Arc::new(Teams::default()), json!({}));
    let mut a = console(1, 401);
    let h = launch(&s, &mut a, 0);
    // another account on the SAME machine (the creator's host id is sha1(machine)): a stranger -> key ("activity", 0, 1), derived id
    let mut b = Console::new(2, 1, 402, Some(&xuid(402)));
    assert_eq!(b.machine, a.machine);
    let hb = launch(&s, &mut b, 0);
    assert_eq!(hb, derived_host_id(h, "('activity', 0, 1)", 1));
    assert_eq!(
        sink.notes("fireteam_instance")
            .iter()
            .filter(|(_, l)| l.get("what") == Some(&json!("unique_host")))
            .count(),
        1
    );
}

/// R1-5 (notes/REVIEW_R1.md): a join that names another fireteam's live instance by its (derivable) host id is not placed there;
/// a fireteam member's join by the same host id is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_by_host_id_needs_a_reason() {
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    let s = svc(sink.clone(), teams.clone(), json!({}));
    let mut a = console(1, 201);
    let h = launch(&s, &mut a, 40);
    let j = a.join(h);
    s.on_message(a.dyn_link(), &j);
    until("a's instance", || s.registry.instances().len() == 1).await;
    // a stranger: no 0x06 of its own, the join names a's host id
    let mut b = console(2, 202);
    let j = b.join(h);
    s.on_message(b.dyn_link(), &j);
    assert_eq!(sink.notes("ah_join_host_refused").len(), 1);
    until("b elsewhere", || s.registry.instances().len() == 2).await;
    // a's fireteam member (family 7): the same join is placed in a's instance
    teams.leaders.lock().unwrap().insert(203, 201);
    let mut c = console(3, 203);
    let j = c.join(h);
    s.on_message(c.dyn_link(), &j);
    assert_eq!(
        sink.notes("ah_join_host_refused").len(),
        1,
        "the member is not refused"
    );
    until("c with a", || {
        s.registry
            .instances()
            .iter()
            .any(|(hid, _, n)| *hid == h && *n == 2)
    })
    .await;
}

/// X9 (L1's coop verdict, NOTES_L1 L1-3): coop_x360 reads the Python's log fields - the ah_instance "member" line's "machine"
/// (distinct machines = members) and an ah_scenario line with "followed": true for every guest that joined by host id without a
/// 0x06 of its own (activityhost._attach / _join). The Rust lines carry them with the Python's values.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn follower_lines_carry_machine_and_followed() {
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    teams.leaders.lock().unwrap().insert(202, 201);
    let s = svc(sink.clone(), teams.clone(), json!({}));
    let mut lead = console(1, 201);
    let h = launch(&s, &mut lead, 40);
    let j = lead.join(h);
    s.on_message(lead.dyn_link(), &j);
    until("the leader's join", || lead.received() >= 5).await;
    // the fireteam member's console joins by the host id alone (no 0x06): the follower
    let mut member = console(2, 202);
    let j = member.join(h);
    s.on_message(member.dyn_link(), &j);
    until("the follower's join", || member.received() >= 5).await;
    let members: Vec<Line> = sink
        .notes("ah_instance")
        .into_iter()
        .map(|(_, l)| l)
        .filter(|l| l.get("change") == Some(&json!("member")))
        .collect();
    assert_eq!(members.len(), 2, "{members:?}");
    let machines: std::collections::BTreeSet<String> = members
        .iter()
        .map(|l| l.get("machine").and_then(J::as_str).unwrap().to_string())
        .collect();
    assert_eq!(machines.len(), 2, "two machines: {members:?}");
    assert_eq!(
        machines.iter().next().map(String::len),
        Some(16),
        "8 bytes hex"
    );
    assert_eq!(
        members[1].get("character_id"),
        Some(&json!(2021)),
        "{members:?}"
    );
    assert!(members.iter().all(|l| l.get("host_id").is_some()));
    // Y8: Instance.describe() on the member line - run_beacon_ft.py matches `instance.key == ["activity", row]`
    for l in &members {
        let inst = l.get("instance").expect("instance");
        assert_eq!(inst["key"], json!(["activity", 40]), "{inst}");
        assert_eq!(inst["host_id"], *l.get("host_id").unwrap());
        assert_eq!(
            inst["members"][0]["machine"],
            *members[0].get("machine").unwrap()
        );
    }
    assert_eq!(
        members[1].get("instance").unwrap()["members"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let followed: Vec<Line> = sink
        .notes("ah_scenario")
        .into_iter()
        .map(|(_, l)| l)
        .filter(|l| l.get("followed") == Some(&json!(true)))
        .collect();
    assert_eq!(followed.len(), 1, "the follower only: {followed:?}");
    assert_eq!(followed[0].get("activity_index"), Some(&json!(40)));
}
