//! R1-4: a console's own `fireteam` event no longer authorizes. A modified client listing a stranger as its fireteam and
//! itself as leader: /reset-instance is refused ("stranger"), and its fireteam chat does not reach the stranger. A claim
//! inside the server's fireteam (family-7 FIRETEAM_LEADERS) still works, and a claimed leader can only refuse the caller.

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::chat::{self, Chat};
use frontier_social::chat_cmd::{self, ChatCmd};
use frontier_social::facts::{AccountView, CharacterView};
use serde_json::{json, Value};

type Calls = Arc<Mutex<Vec<(String, String, String, i64)>>>;

const A: &str = "0009F10000000011";
const B: &str = "0009F10000000012";
const S: &str = "0009F10000000013";

fn setup(leaders: Vec<(i64, i64)>) -> (Shared, Arc<Chat>, Arc<ChatCmd>, Calls) {
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 1_800_000_000.0,
        leaders,
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        for (i, x) in [A, B, S].iter().enumerate() {
            g.accounts.push(AccountView {
                account_id: 100 + i as i64,
                xuid: x.to_string(),
                characters: vec![CharacterView {
                    id: 1000 + i as i64,
                    name: Some(format!("P{i}")),
                    class: Some(1),
                    level: Some(20),
                    selected_t: 1_799_999_000.0,
                    profile_t: 1_799_999_000.0,
                    session: None,
                }],
            });
            let c = g.conns.entry(x.to_string()).or_default();
            c.caps = ["chat".to_string()].into();
            c.conns.push(true);
        }
        g.next_inst = 1;
        g.insts.push(Inst {
            id: 1,
            key: json!(["patrol", 40]),
            host_id: 7,
            age: 0.0,
            created: Some(1_799_999_000.0),
            members: Vec::new(),
        });
        for x in [A, B, S] {
            g.add(&json!(["patrol", 40]), x, Some(1), None);
        }
    }
    let tmp = std::env::temp_dir().join(format!("x7b_ftclaim_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let bap = json!({
        "ws_state_file": tmp.join("accounts.json"),
        "xdr_chat": {"channels": ["instance", "fireteam", "global"], "fireteam_keep_s": 600},
        "xdr_chat_cmd": {},
    })
    .as_object()
    .cloned()
    .unwrap();
    let log: frontier_social::admin::LogFn = Arc::new(|_: &str, _: Vec<(String, Value)>| {});
    let (hub, facts, env) = (
        Arc::new(FakeHub(world.clone())),
        Arc::new(Facts(world.clone())),
        Arc::new(SimEnv(world.clone())),
    );
    let c = Chat::new(
        chat::config(Some(&bap)).unwrap(),
        bap.clone(),
        hub,
        facts.clone(),
        env,
        log.clone(),
        None,
    );
    let k = ChatCmd::new(
        chat_cmd::config(Some(&bap)).unwrap(),
        bap,
        c.clone(),
        None,
        facts,
        log,
    );
    let q: Calls = Arc::default();
    let q2 = q.clone();
    c.set_command_hook(Some(Arc::new(
        move |x: &str, ch: &str, t: &str, cid: i64| {
            q2.lock()
                .unwrap()
                .push((x.into(), ch.into(), t.into(), cid))
        },
    )));
    (world, c, k, q)
}

async fn say(
    w: &Shared,
    c: &Arc<Chat>,
    k: &Arc<ChatCmd>,
    q: &Calls,
    x: &str,
    ch: &str,
    text: &str,
) -> String {
    w.lock().unwrap().sent.clear();
    c.on_chat_send(
        x,
        &json!({"event": "chat_send", "ch": ch, "text": text, "cid": 1}),
        true,
    );
    let calls: Vec<_> = std::mem::take(&mut *q.lock().unwrap());
    for (x, ch, t, cid) in calls {
        k.clone().on_command(x, ch, t, cid).await;
    }
    serde_json::to_string(&w.lock().unwrap().sent).unwrap()
}

#[tokio::test]
async fn forged_claim_does_not_authorize() {
    // no server fireteam at all: A forges {members: [B, S], leader: A}
    let (w, c, k, q) = setup(Vec::new());
    c.on_fireteam_event(
        A,
        &json!({"event": "fireteam", "leader": A, "members": [B, S]}),
    );
    let out = say(&w, &c, &k, &q, A, "global", "/reset-instance").await;
    assert!(out.contains("Someone outside your fireteam"), "{out}");
    // fireteam chat reaches no one else
    let out = say(&w, &c, &k, &q, A, "fireteam", "hello team").await;
    assert!(!out.contains(B) && !out.contains(S), "{out}");
}

#[tokio::test]
async fn claim_inside_the_server_fireteam() {
    // the server's family-7 view: A leads B (S is a stranger in the instance)
    let (w, c, k, q) = setup(vec![(100, 100), (101, 100)]);
    // B forges itself leader: the server's leader (A) decides
    c.on_fireteam_event(
        B,
        &json!({"event": "fireteam", "leader": B, "members": [A]}),
    );
    let out = say(&w, &c, &k, &q, B, "global", "/reset-instance").await;
    assert!(out.contains("Only the fireteam leader"), "{out}");
    // B's chat to the fireteam reaches A (inside the server's fireteam), not S
    let out = say(&w, &c, &k, &q, B, "fireteam", "hi").await;
    assert!(out.contains(A) && !out.contains(S), "{out}");
    // A (the real leader) still meets the stranger check because S is in the instance
    let out = say(&w, &c, &k, &q, A, "global", "/reset-instance").await;
    assert!(out.contains("Someone outside your fireteam"), "{out}");
    // a claim naming another member as leader can refuse the caller (display hint, narrows only)
    c.on_fireteam_event(
        A,
        &json!({"event": "fireteam", "leader": B, "members": [B]}),
    );
    let out = say(&w, &c, &k, &q, A, "global", "/reset-instance").await;
    assert!(out.contains("Only the fireteam leader"), "{out}");
}
