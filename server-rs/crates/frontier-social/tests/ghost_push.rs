//! The Ghost light push (ghost_light_x360.py `_send` / `_on_reply` / on_tick_hook's due rule) as an event-driven service: a set from the
//! instance's "ghost_light" event is requested at once, acknowledged by a reply with the same count, retried every retry_s (fast_tries),
//! then every slow_retry_s, re-sent every heartbeat_s once acknowledged; a stale reply (an older set) changes nothing; a console without
//! the cap gets nothing (one caps line); a member that left gets nothing more. Behaviour test (the Python ran it from the host's tick).

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_social::ghost_push::{self, GhostPush};
use frontier_social::hub::{BoxFuture, Env};
use serde_json::{json, Map, Value};

const P: &str = "0009000000B20001";

/// the shared clock; spawned reply tasks run on tokio
struct TaskEnv(Shared);
impl Env for TaskEnv {
    fn now(&self) -> f64 {
        self.0.lock().unwrap().clock
    }
    fn sleep(&self, _s: f64) -> BoxFuture<()> {
        Box::pin(async {})
    }
    fn spawn(&self, fut: BoxFuture<()>) -> bool {
        tokio::spawn(fut);
        true
    }
}

async fn settle() {
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn ghost_light_push_protocol() {
    let world: Shared = Arc::new(Mutex::new(World {
        clock: 1000.0,
        ..World::default()
    }));
    {
        let mut g = world.lock().unwrap();
        let c = g.conns.entry(P.into()).or_default();
        c.conns.push(true);
        c.caps = ["ghost_light".to_string()].into();
    }
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let l2 = lines.clone();
    let bap: Map<String, Value> = json!({"xdr_ghost_light": {"retry_s": 3, "fast_tries": 2, "slow_retry_s": 30, "heartbeat_s": 120}}).as_object().cloned().unwrap();
    let gp = GhostPush::new(
        ghost_push::config(&bap).unwrap(),
        Arc::new(FakeHub(world.clone())),
        Arc::new(TaskEnv(world.clone())),
        Arc::new(move |_n: &str, f: Vec<(String, Value)>| {
            l2.lock()
                .unwrap()
                .push(f[0].1.as_str().unwrap_or("").to_string())
        }),
    );
    let reqs = |w: &Shared| {
        w.lock()
            .unwrap()
            .reqs
            .iter()
            .filter(|r| r[1] == "ghost_light")
            .count()
    };
    let boxes = vec![json!([0, 0, 0, 1, 1, 1]), json!([2, 2, 2, 3, 3, 3])];
    // a set: sent at once, acknowledged
    gp.on_set(P, json!(["cosmo", "day"]), boxes.clone(), json!(["a", "b"]));
    settle().await;
    assert_eq!(reqs(&world), 1);
    assert_eq!(world.lock().unwrap().reqs[0][2]["boxes"], json!(boxes));
    assert_eq!(gp.state(P), Some((true, 0)));
    // the same set again: nothing
    gp.on_set(P, json!(["cosmo", "day"]), boxes.clone(), json!(["a", "b"]));
    assert_eq!(gp.tick(), 0);
    // heartbeat: not before 120 s, then once
    world.lock().unwrap().clock += 119.0;
    assert_eq!(gp.tick(), 0);
    world.lock().unwrap().clock += 1.0;
    assert_eq!(gp.tick(), 1);
    settle().await;
    assert_eq!(
        gp.tick(),
        0,
        "no resend while the heartbeat's reply is pending / after it"
    );
    // a new key whose reply counts another number: not acked, retried at retry_s, then slow
    world.lock().unwrap().ghost_count = Some(7);
    gp.on_set(P, json!(["cosmo", "night"]), boxes.clone(), json!([]));
    settle().await;
    assert_eq!(gp.state(P), Some((false, 1)));
    world.lock().unwrap().clock += 2.9;
    assert_eq!(gp.tick(), 0);
    world.lock().unwrap().clock += 0.2;
    assert_eq!(gp.tick(), 1); // try 2 (fast_tries 2)
    settle().await;
    world.lock().unwrap().clock += 3.1;
    assert_eq!(gp.tick(), 1); // try 3 -> next at slow_retry_s
    settle().await;
    world.lock().unwrap().clock += 29.0;
    assert_eq!(gp.tick(), 0);
    world.lock().unwrap().clock += 1.1;
    world.lock().unwrap().ghost_count = None;
    assert_eq!(gp.tick(), 1);
    settle().await;
    assert_eq!(gp.state(P), Some((true, 0)));
    // a stale reply (an older set) changes nothing
    gp.on_reply(P, 0, &json!(["cosmo", "day"]), 2, None);
    assert_eq!(gp.state(P), Some((true, 0)));
    // the member left: nothing more
    gp.stop(P);
    world.lock().unwrap().clock += 500.0;
    assert_eq!(gp.tick(), 0);
    // no cap: one caps line, no request
    world.lock().unwrap().conns.get_mut(P).unwrap().caps.clear();
    let before = reqs(&world);
    gp.on_set(P, json!(["cosmo", "day"]), vec![], json!([]));
    gp.tick();
    assert_eq!(reqs(&world), before);
    let l = lines.lock().unwrap().clone();
    assert_eq!(l.iter().filter(|w| *w == "caps").count(), 1, "{l:?}");
    assert!(l.contains(&"stop".to_string()) && l.contains(&"reply".to_string()));
}
