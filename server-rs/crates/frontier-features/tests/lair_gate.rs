//! Y8 (A1 #2): instance_beacon_x360 PT6-A2 `_install_lair_gate` - the patrol's Rocketyard trigger beat `lair_entry`
//! (destiny_re/play/sandbox_patrol.json: `sandbox:cosmo_patrols_1:lair_entry`, bubble 20, chain to row 234 = the Devils' Lair) neither
//! matches nor fires for a console with the "prompt" cap (its beacon is the way in); `instance_beacon_gated` is logged once per
//! member and beat. A console without the cap (or with no beacon layer) keeps the walk-in, as in the Python.
//! The walk-in fact comes from the beacon layer on the bus (WALK_IN); here a small feature raises it.

mod common;
use std::sync::Arc;

use common::*;
use frontier_features::bus::{WalkIn, WALK_IN};
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::json;

/// The beacon layer's stand-in: `prompt` links get `retired` at their join; the command `y8_retire <link>` retires one later.
struct Beacons {
    prompt: Vec<u64>,
}

impl Beacons {
    fn raise(api: &mut InstanceApi<'_>, link: LinkId) {
        api.raise_any(
            WALK_IN,
            Arc::new(WalkIn {
                link,
                retired: true,
                gateways: Default::default(),
                exit_only: Default::default(),
                own_sections: Default::default(),
            }),
        );
    }
}

impl Feature for Beacons {
    fn name(&self) -> &'static str {
        "y8_beacons"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { link, .. } if self.prompt.contains(&link.0) => {
                Self::raise(api, *link)
            }
            InstanceEvent::Command { name, args } if name == "y8_retire" => {
                if let Some(l) = args.first().and_then(|a| a.parse::<u64>().ok()) {
                    Self::raise(api, LinkId(l));
                }
            }
            _ => {}
        }
    }
}

const LAIR: &str = "sandbox:cosmo_patrols_1:lair_entry";

fn scene(prompt: &[u64], delay: f64) -> Scene {
    let beats = json!([
        {"name": LAIR, "on": {"event": "incident", "match": "trigger", "bubble": 20}, "delay": delay,
         "chain": {"activity": 234, "seconds": 2}, "rows": []},
        {"name": "sandbox:cosmo_patrols_1:other_trigger", "on": {"event": "incident", "match": "trigger", "bubble": 20},
         "delay": delay, "rows": []}
    ]);
    let mut setup = Setup::new(
        "cosmo_patrols_1",
        json!({"ah_script_file": "chain.json", "ah_player_sensor": false}),
        dump(json!([
            {"slot": 1, "bundle": "6F9FB620", "type": 1, "index": 9, "bubble": 20, "auth": "8080071E", "sense": "80800357"}
        ])),
    );
    let mut st = ContentStore::new();
    st.add_script(
        "chain.json",
        serde_json::to_vec(&json!({ "beats": beats }))
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    setup.store = st;
    let mut s = setup.solo().build();
    s.inst.add_feature(Box::new(Beacons {
        prompt: prompt.to_vec(),
    }));
    s
}

fn trigger() -> Incident {
    Incident {
        records: vec![vec![1191]],
        ..Default::default()
    }
}

fn chains_234(s: &Scene) -> usize {
    s.content()
        .iter()
        .filter(|e| matches!(e, ContentEvent::Chain { activity: 234, .. }))
        .count()
}

#[test]
fn prompt_console_gets_no_lair_chain() {
    let mut s = scene(&[1], 0.5);
    s.join(1);
    s.enter(1, 20);
    s.incident(1, trigger());
    s.advance(1000);
    assert_eq!(chains_234(&s), 0, "no walk-in to the Devils' Lair");
    assert!(
        !s.fired().iter().any(|b| b == LAIR),
        "the beat neither matched nor fired"
    );
    // the other trigger beat of the bubble is not gated
    assert!(s
        .fired()
        .iter()
        .any(|b| b == "sandbox:cosmo_patrols_1:other_trigger"));
    let gated = s.logs("instance_beacon_gated");
    assert_eq!(gated.len(), 1);
    assert_eq!(gated[0].get("beat"), Some(&LogValue::S(LAIR.into())));
    assert_eq!(gated[0].get("when"), Some(&LogValue::S("match".into())));
    // again: still gated, logged once
    s.incident(1, trigger());
    s.advance(1000);
    assert_eq!(chains_234(&s), 0);
    assert_eq!(s.logs("instance_beacon_gated").len(), 1);
}

#[test]
fn console_without_prompt_keeps_the_walk_in() {
    let mut s = scene(&[], 0.5);
    s.join(1);
    s.enter(1, 20);
    s.incident(1, trigger());
    s.advance(1000);
    assert_eq!(
        chains_234(&s),
        1,
        "the Python's walk-in stands without the cap"
    );
    assert!(s.logs("instance_beacon_gated").is_empty());
}

#[test]
fn queued_lair_beat_is_dropped_when_due() {
    let mut s = scene(&[], 5.0);
    s.join(1);
    s.enter(1, 20);
    s.incident(1, trigger());
    s.advance(1000);
    // the console's caps arrive while the beat waits in the queue
    s.command("y8_retire", &["1"]);
    s.advance(6000);
    assert_eq!(chains_234(&s), 0);
    let gated = s.logs("instance_beacon_gated");
    assert_eq!(gated.len(), 1);
    assert_eq!(gated[0].get("when"), Some(&LogValue::S("due".into())));
}
