//! CG-1: the control directory's `give <player> <item ...> [n]` (world_admin.py give) asks SocialFacts::give_item for the named
//! player, the admin as the giver; the count is the last word when it is a number (1..10); refusals: usage, no_item, off (no ledger).

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::admin::{Admin, AdminCfg};
use frontier_social::facts::{AccountView, CharacterView};
use frontier_social::hub::RealEnv;
use serde_json::{json, Value};

const ADMIN: &str = "0009F10000000009";
const OTTER: &str = "0009F10000000001";

fn setup(gifts_on: bool) -> (Shared, Arc<Admin>) {
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 1_800_000_000.0,
        gifts_on,
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        for (i, (x, name)) in [(ADMIN, "teststaging1"), (OTTER, "testplayer1")]
            .iter()
            .enumerate()
        {
            g.accounts.push(AccountView {
                account_id: 100 + i as i64,
                xuid: x.to_string(),
                characters: vec![CharacterView {
                    id: 0x5000 + i as i64,
                    name: Some(name.to_string()),
                    class: Some(1),
                    level: Some(20),
                    selected_t: 1_799_999_000.0,
                    profile_t: 1_799_999_000.0,
                    session: None,
                }],
            });
        }
    }
    let bap = json!({"xdr_admin": {"admins": {ADMIN: "teststaging1"}}})
        .as_object()
        .cloned()
        .unwrap();
    let admin = Admin::new(
        AdminCfg::from_settings(Some(&bap)).expect("cfg"),
        bap,
        Arc::new(FakeHub(world.clone())),
        Arc::new(Facts(world.clone())),
        Arc::new(RealEnv::current()),
        Arc::new(|_n: &str, _f: Vec<(String, Value)>| {}),
        Arc::new(|_l: &Value| {}),
    );
    (world, admin)
}

async fn give(a: &Arc<Admin>, args: &[&str]) -> Value {
    a.run_command(&json!({"serial": "s1", "cmd": "give", "args": args}))
        .await
}

#[tokio::test]
async fn give_asks_the_ledger_for_the_named_player() {
    let (w, a) = setup(true);
    let r = give(&a, &["testplayer1", "admin", "cloak"]).await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(
        r["result"],
        json!({"gift": "g1-1", "index": -1, "name": "Admin Cloak", "n": 1, "to": OTTER, "to_name": "testplayer1"})
    );
    let r = give(&a, &["test", "admin", "cloak", "3"]).await;
    assert_eq!(r["ok"], false, "a prefix of two players is ambiguous: {r}");
    let r = give(&a, &["testplayer1", "admin", "cloak", "3"]).await;
    assert_eq!(r["result"]["n"], 3);
    assert_eq!(
        w.lock().unwrap().gives,
        [
            (
                OTTER.to_string(),
                "admin cloak".to_string(),
                1,
                ADMIN.to_string()
            ),
            (
                OTTER.to_string(),
                "admin cloak".to_string(),
                3,
                ADMIN.to_string()
            )
        ]
    );
}

#[tokio::test]
async fn give_refusals() {
    let (_, a) = setup(true);
    assert_eq!(give(&a, &["testplayer1"]).await["error"], "usage");
    assert_eq!(
        give(&a, &["testplayer1", "admin", "cloak", "11"]).await["error"],
        "usage"
    );
    let r = give(&a, &["testplayer1", "nothing"]).await;
    assert_eq!(
        (r["error"].as_str(), r["detail"].as_str()),
        (Some("no_item"), Some("No item called nothing."))
    );
    let (_, off) = setup(false);
    assert_eq!(
        give(&off, &["testplayer1", "admin", "cloak"]).await["error"],
        "off"
    );
}
