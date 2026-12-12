//! instance_x360's xdr_instance on the beacon areas (frontier_host::area): X649's boss rule, SP7's actor-form end, the SLAIN countdown,
//! the auto leave (chain 40 + the armed return at the area's return zone), end_clear - inside a real frontier-instance Instance.

#[path = "../../frontier-instance/tests/common/mod.rs"]
mod common;

use std::sync::Arc;

use common::*;
use frontier_features::bus::{Claimed, SenseChange, SquadKill, SENSE, SQUAD_KILL, SQUAD_WIPED};
use frontier_host::area::AreaLayer;
use frontier_host::raid::loopback_command;
use frontier_instance::*;
use serde_json::json;

struct Driver;

fn key(t: &str) -> SlotKey {
    let p: Vec<&str> = t.split('/').collect();
    SlotKey {
        bundle: u32::from_str_radix(p[0], 16).unwrap(),
        kind: p[1].parse().unwrap(),
        index: p[2].parse().unwrap(),
    }
}

impl Feature for Driver {
    fn name(&self) -> &'static str {
        "driver"
    }
    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let InstanceEvent::Command { name, args } = ev else {
            return;
        };
        match name.as_str() {
            "kill" => {
                let k = SquadKill {
                    link: LinkId(1),
                    slot: key(&args[0]),
                    count: 1,
                    wiped: true,
                    bubble: Some(10),
                    death: (args[1] == "1").then_some(Claimed {
                        character: Some(22),
                        nonce: None,
                    }),
                };
                api.raise_any(SQUAD_KILL, Arc::new(k.clone()));
                api.raise_any(SQUAD_WIPED, Arc::new(k));
            }
            "actor_dead" => {
                let s = SenseChange {
                    link: LinkId(1),
                    key: key(&args[0]),
                    bubble: Some(10),
                    before: [(0x30u32, 0.0)].into_iter().collect(),
                    after: [(0x30u32, 1.0)].into_iter().collect(),
                    raw: Record::default(),
                    monitor: false,
                };
                api.raise_any(SENSE, Arc::new(s));
            }
            _ => {}
        }
    }
}

fn layer(extra: serde_json::Value) -> Option<AreaLayer> {
    let areas = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../server/scenarios_roam/areas.json");
    if !areas.exists() {
        return None; // a checkout without XeniaDestiny/server beside it
    }
    let mut s = json!({"xdr_handlers_early": ["instance_x360.py"], "xdr_handlers": ["instance_beacon_x360.py"],
        "xdr_instance_beacon": {"raid": false},
        "xdr_instance": {"areas": ["array", "crota", "rasputin"], "areas_file": areas.display().to_string(), "auto_leave_s": 30.0,
                         "boss_notice_delay_s": 4.0, "inside": {"crota": [10], "rasputin": [17, 18, 19]},
                         "boss_names": {"crota": "OMNIGUL", "rasputin": "ULTRA OGRE"}}});
    if let Some(o) = extra.as_object() {
        for (k, v) in o {
            s["xdr_instance"][k] = v.clone();
        }
    }
    AreaLayer::from_settings(
        s.as_object().unwrap(),
        std::path::Path::new("/nonexistent/destiny_re"),
    )
}

fn cmd(s: &mut Scene, name: &str, args: &[&str]) {
    s.input(Input::Command(Command::Feature {
        name: name.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
    }));
}

fn events(s: &Scene, from: usize) -> Vec<WorldEvent> {
    s.out[from..]
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn rasputin_ogre_slain_counts_down_then_everyone_goes_back() {
    let Some(l) = layer(json!({})) else { return };
    let f = l.feature("act_moon_m6_rasputin").map(|_| ()).is_none();
    assert!(f, "no area for another scenario");
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("act_cosmo_m6_rasputin@cosmo").unwrap()))
        .joined();
    let m = s.mark();
    cmd(&mut s, "kill", &["60AA1F18/1/32", "0"]);
    assert!(s
        .logs("instance")
        .iter()
        .any(|n| n.get("boss") == Some(&LogValue::S("not slain".into()))));
    cmd(&mut s, "kill", &["60AA1F18/1/32", "1"]);
    cmd(&mut s, "kill", &["60AA1F18/1/32", "1"]);
    assert_eq!(
        s.logs("instance")
            .iter()
            .filter(|n| n.get("boss") == Some(&LogValue::S("slain".into())))
            .count(),
        1,
        "once"
    );
    s.advance(2_000);
    let clears: Vec<String> = events(&s, m)
        .iter()
        .filter_map(loopback_command)
        .map(|c| format!("{c:?}"))
        .collect();
    assert_eq!(
        clears.len(),
        3,
        "end_clear: the inside bubbles 17, 18, 19 ({clears:?})"
    );
    s.advance(2_000);
    let n: Vec<Notice> = events(&s, m)
        .iter()
        .filter_map(|e| e.as_notice().cloned())
        .collect();
    assert_eq!(n.len(), 2);
    assert_eq!(
        (n[0].title.as_str(), n[0].countdown_s),
        ("ULTRA OGRE SLAIN - RETURNING TO THE COSMODROME", Some(30.0))
    );
    s.advance(30_000);
    // X1d: the auto leave goes through the beacon layer's exit (Command "auto_leave" per member, looped back into the instance;
    // crate::beacon's fleet leave chains and arms the return: tests/beacon_scene.rs)
    let leaves: Vec<Vec<String>> = events(&s, m)
        .iter()
        .filter_map(loopback_command)
        .filter_map(|c| match c {
            Command::Feature { name, args } if name == "auto_leave" => Some(args),
            _ => None,
        })
        .collect();
    assert_eq!(leaves.len(), 2, "{leaves:?}");
    assert!(
        leaves.iter().all(|a| a.len() == 3 && a[2] == "rasputin"),
        "{leaves:?}"
    );
}

#[test]
fn omnigul_ends_on_her_actors_not_her_squad() {
    let Some(l) =
        layer(json!({"boss_actor_end": {"74D68DD5/1/48": ["74D68DD5/2/51", "74D68DD5/2/53"]}}))
    else {
        return;
    };
    let mut s = Scene::bare(InstanceConfig::default())
        .with_feature(Box::new(Driver))
        .with_feature(Box::new(l.feature("cosmo_portal_2@cosmo").unwrap()))
        .joined();
    cmd(&mut s, "kill", &["74D68DD5/1/48", "1"]);
    assert!(
        !s.logs("instance")
            .iter()
            .any(|n| n.get("boss") == Some(&LogValue::S("slain".into()))),
        "her squad's wipe is not her death"
    );
    cmd(&mut s, "actor_dead", &["74D68DD5/2/51"]);
    assert!(
        !s.logs("instance")
            .iter()
            .any(|n| n.get("boss") == Some(&LogValue::S("slain".into()))),
        "one of two doppelgangers"
    );
    cmd(&mut s, "actor_dead", &["74D68DD5/2/53"]);
    assert!(s
        .logs("instance")
        .iter()
        .any(|n| n.get("boss") == Some(&LogValue::S("slain".into()))));
    s.advance(34_100);
    let leaves = events(&s, 0)
        .iter()
        .filter_map(loopback_command)
        .filter(|c| matches!(c, Command::Feature { name, args } if name == "auto_leave" && args[2] == "crota"))
        .count();
    assert_eq!(leaves, 2, "every member is asked to leave");
}
