//! BEACON_FT-9 on the live host (X1e, NOTES_X1 X1-33): a fireteam's chain in a patrol instance that a stranger shares ends with a
//! Lifetime 8 on the chained link ONLY (instance_fireteam_x360 `_install_private_end`); before X1e the WorldServer's chain_end ran
//! the script's shared beat "lifetime:chain_end" and every member got the Lifetime 8 (the stranger was sent to orbit).

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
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

/// staging's composition for this: one shared instance per activity (every row shared), the fireteam module and the beacons
fn svc(sink: Arc<Collect>, teams: Arc<Teams>, ft: J) -> Arc<HostService> {
    let settings = fixture_settings(json!({
        "ah_shared_instance": true, "ah_bubble_protocol": "bt2", "ah_supersede_rejoin": true,
        "ah_entity_index_scheme": "pool", "ah_member_index_reuse": "above",
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_handlers": ["instance_beacon_x360.py"],
        "xdr_instance_beacon": {"raid": false},
        "xdr_fireteam_instance": ft,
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

fn console(id: u64, acc: i64) -> Console {
    Console::new(id, id as u8, acc, Some(&xuid(acc)))
}

async fn into_patrol(s: &HostService, c: &mut Console) -> u64 {
    let m = c.manager_request(40);
    s.on_message(c.dyn_link(), &m);
    let r = c.take();
    let h = u64::from_be_bytes(r[0].body[1..9].try_into().unwrap());
    let j = c.join(h);
    s.on_message(c.dyn_link(), &j);
    until("the join", || c.received() >= 3).await;
    let r = c.refresh(7);
    s.on_message(c.dyn_link(), &r);
    h
}

/// the conns that got a Lifetime 8: a Rows update with lifetime_state 8 (the private end) or the shared beat
fn lifetime8(sink: &Collect) -> Vec<String> {
    let mut v: Vec<String> = sink
        .notes("ah_send")
        .into_iter()
        .filter(|(_, l)| {
            let f = |k: &str| l.get(k).cloned().unwrap_or(J::Null);
            f("lifetime_state") == json!(8) || f("step") == json!("beat") // the shared beat "lifetime:chain_end" (its Lifetime is a row of the beat)
        })
        .map(|(c, _)| c)
        .collect();
    v.sort();
    v.dedup();
    v
}

async fn three(ft: J) -> (Arc<Collect>, Arc<HostService>, u64) {
    let sink = Arc::new(Collect::default());
    let teams = Arc::new(Teams::default());
    teams.leaders.lock().unwrap().insert(102, 101);
    let s = svc(sink.clone(), teams, ft);
    let mut a = console(1, 101);
    let mut b = console(2, 102);
    let mut c = console(3, 103);
    let h = into_patrol(&s, &mut a).await;
    assert_eq!(
        into_patrol(&s, &mut b).await,
        h,
        "the member shares its leader's patrol"
    );
    assert_eq!(
        into_patrol(&s, &mut c).await,
        h,
        "the stranger shares it too (every row shared)"
    );
    until("three members", || {
        s.registry.members_of_host(h).map(|m| m.len()) == Some(3)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    (sink, s, h)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fireteam_chain_ends_on_the_chained_link_only() {
    let (sink, s, h) = three(json!({"stagger_s": 1.0})).await;
    // the fleet chained the leader (pt5d:enter:145:1); the WorldServer answers with the host link's part
    s.registry.note_chain(1011, 145, "pt5d:enter:145:1");
    assert!(s.command(
        h,
        Command::Feature {
            name: "chain_end".into(),
            args: vec!["0.05".into(), "145".into(), "1011".into()]
        }
    ));
    until("the private end", || {
        sink.notes("fireteam_instance").iter().any(|(_, l)| {
            l.get("what") == Some(&json!("private_end")) && l.get("sent") == Some(&json!(true))
        })
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        lifetime8(&sink),
        vec!["t00001".to_string()],
        "the Lifetime 8 on the leader's link only"
    );
    let pe: Vec<J> = sink
        .notes("fireteam_instance")
        .into_iter()
        .filter(|(_, l)| l.get("what") == Some(&json!("private_end")))
        .map(|(_, l)| {
            J::Object(
                l.fields
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect(),
            )
        })
        .collect();
    assert_eq!(pe[0]["queued"], json!(true));
    assert_eq!(
        pe[0]["outsiders"],
        json!([103]),
        "the stranger is the outsider (a list, as the Python's line)"
    );
    assert!(pe[1]["why"]["parent"]
        .as_str()
        .unwrap()
        .contains("pt5d:enter:145:1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chain_of_another_module_keeps_the_shared_end() {
    // ah_mm_regroup / a mission beat's chain: the shared beat as before (every member ends the activity)
    let (sink, s, h) = three(json!({"stagger_s": 1.0})).await;
    s.registry.note_chain(1011, 40, "mm_regroup:0:1");
    assert!(s.command(
        h,
        Command::Feature {
            name: "chain_end".into(),
            args: vec!["0.05".into(), "40".into(), "1011".into()]
        }
    ));
    until("the shared end", || lifetime8(&sink).len() == 3).await;
    assert!(!sink
        .notes("fireteam_instance")
        .iter()
        .any(|(_, l)| l.get("what") == Some(&json!("private_end"))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_chain_end_off_is_the_old_shared_end() {
    let (sink, s, h) =
        three(json!({"private_chain_end": false, "relaunch_after_s": 0, "lifetime_hold_s": 0}))
            .await;
    s.registry.note_chain(1011, 145, "pt5d:enter:145:1");
    s.command(
        h,
        Command::Feature {
            name: "chain_end".into(),
            args: vec!["0.05".into(), "145".into(), "1011".into()],
        },
    );
    until("the shared end (the stranger too)", || {
        lifetime8(&sink).len() == 3
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chain_end_for_a_character_elsewhere_is_not_run_here() {
    let (sink, s, h) = three(json!({"stagger_s": 1.0})).await;
    assert!(s.command(
        h,
        Command::Feature {
            name: "chain_end".into(),
            args: vec!["0.05".into(), "145".into(), "9991".into()]
        }
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        lifetime8(&sink).is_empty(),
        "nobody of this instance gets a Lifetime 8"
    );
    assert!(sink
        .notes("fireteam_instance")
        .iter()
        .any(|(_, l)| l.get("what") == Some(&json!("stale_end"))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enter1_relaunches_a_console_that_stays() {
    // ENTER-1 on the live host: the member's entry chain ended (privately: the stranger 103 shares the patrol), the console never
    // left; after relaunch_after_s its chain goes out once more (enter1:retry:, noted for its chain_end), then the retry's watch gives up
    let (sink, s, h) =
        three(json!({"relaunch_after_s": 0.2, "relaunch_settle_s": 0.0, "lifetime_hold_s": 5.0}))
            .await;
    s.registry.note_chain(1021, 145, "pt5d:enter:145:7");
    assert!(s.command(
        h,
        Command::Feature {
            name: "chain_end".into(),
            args: vec!["0.05".into(), "145".into(), "1021".into()]
        }
    ));
    let what = |w: &str| {
        sink.notes("fireteam_instance")
            .into_iter()
            .filter(|(_, l)| l.get("what") == Some(&json!(w)))
            .count()
    };
    until("the relaunch", || what("relaunch") == 1).await;
    assert_eq!(
        s.registry
            .take_chain(1021, 145)
            .as_deref()
            .map(|x| x.starts_with("enter1:retry:145:")),
        Some(true),
        "the relaunch chain went out (ContentEvent::Chain noted by the instance actor)"
    );
    s.registry.note_chain(1021, 145, "enter1:retry:145:1");
    s.command(
        h,
        Command::Feature {
            name: "chain_end".into(),
            args: vec!["0.05".into(), "145".into(), "1021".into()],
        },
    );
    until("launch_lost after the one retry", || {
        what("launch_lost") == 1
    })
    .await;
    assert_eq!(what("relaunch"), 1, "relaunch_tries 1");
}
