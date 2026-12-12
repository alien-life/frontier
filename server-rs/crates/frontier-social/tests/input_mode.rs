//! KBM input_mode (PLAN_KBM 3.5 / D2): the notice event sets the player's mode, logged and published on CHANGE only, read back per
//! XUID, pad by default and again after the player's last notice connection is gone. No Python twin exists (the KBM session's
//! contract: notice_x360 counted the event as event_unrouted).

#![allow(clippy::type_complexity)]

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use frontier_actor::{EventBus, Recipient};
use frontier_instance::WorldEvent;
use frontier_social::hub::Hub;
use frontier_social::input_mode::{self, InputMode, InputModes};
use serde_json::{json, Value};

const P: &str = "0009000000C00001";

#[test]
fn input_mode_per_player() {
    let world: Shared = Arc::new(Mutex::new(World::default()));
    world
        .lock()
        .unwrap()
        .conns
        .entry(P.into())
        .or_default()
        .conns
        .push(true);
    let hub: Arc<dyn Hub> = Arc::new(FakeHub(world.clone()));
    let lines: Arc<Mutex<Vec<(String, Vec<(String, Value)>)>>> = Arc::default();
    let l2 = lines.clone();
    let bus: EventBus<WorldEvent> = EventBus::new();
    let seen: Arc<Mutex<Vec<(String, Option<i64>, InputMode)>>> = Arc::default();
    let s2 = seen.clone();
    bus.subscribe(Recipient::from_sink("test", move |ev: WorldEvent| {
        if let Some(e) = input_mode::from_event(&ev) {
            s2.lock().unwrap().push(e);
        }
    }));
    let modes = InputModes::new(
        hub.clone(),
        Arc::new(move |n: &str, f| l2.lock().unwrap().push((n.to_string(), f))),
        Some(bus.clone()),
        Arc::new(|x: &str| (x == P).then_some(77)),
    );
    // the mount subscribes it on the hub; here the hub's dispatch is the subscriber call itself
    let m2 = modes.clone();
    hub.subscribe(
        input_mode::EVENT,
        "t",
        Some(Arc::new(move |p: &str, m: &Value| m2.on_event(p, m))),
    );
    let ev = |mode: &str| {
        let f = world
            .lock()
            .unwrap()
            .subs
            .get("input_mode")
            .cloned()
            .unwrap();
        f(P, &json!({"event": "input_mode", "mode": mode}));
    };
    assert_eq!(modes.mode(P), InputMode::Pad, "nothing heard: pad");
    ev("kbm");
    assert_eq!(modes.mode(P), InputMode::Kbm);
    assert_eq!(modes.mode(&P.to_lowercase()), InputMode::Kbm);
    ev("kbm"); // the once-a-minute repeat: no new line, no new event
    ev("kbm");
    assert_eq!(lines.lock().unwrap().len(), 1);
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        &[(P.to_string(), Some(77), InputMode::Kbm)]
    );
    let (note, f) = lines.lock().unwrap()[0].clone();
    assert_eq!(note, "input_mode");
    assert!(f.contains(&("mode".into(), json!("kbm"))) && f.contains(&("was".into(), Value::Null)));
    ev("weird"); // refused, logged, mode kept
    assert_eq!(modes.mode(P), InputMode::Kbm);
    ev("pad");
    assert_eq!(modes.mode(P), InputMode::Pad);
    assert_eq!(seen.lock().unwrap().len(), 2);
    ev("kbm");
    assert_eq!(modes.all(), vec![(P.to_string(), InputMode::Kbm)]);
    assert_eq!(InputMode::Kbm.tag(), "KB");
    // the link goes: pad at once for readers, dropped (and published as pad) at the prune
    world.lock().unwrap().conns.clear();
    assert_eq!(modes.mode(P), InputMode::Pad);
    assert!(modes.all().is_empty());
    assert_eq!(modes.prune(), 1);
    assert_eq!(
        seen.lock().unwrap().last().cloned(),
        Some((P.to_string(), Some(77), InputMode::Pad))
    );
    // back: nothing remembered
    world
        .lock()
        .unwrap()
        .conns
        .entry(P.into())
        .or_default()
        .conns
        .push(true);
    assert_eq!(modes.mode(P), InputMode::Pad);
}
