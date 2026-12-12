//! X5-4: FR22-2 pin_bubbles against the Python. fixtures/pin_bubbles_reference.json (fixtures/dump_pin_bubbles_reference.py):
//! cosmo_roam `_extra_time_of_day` for Patrol the Moon (moon_day.txt: pin_bubbles [7, 8]) at four wall-clock times and four bubbles,
//! pin 0.55. Here a moon_patrols_1 instance at each of those times: four members in bubbles 3 / 7 / 8 / 12, each member's Lifetime
//! time of day (MemberView.tod_sent) must be the Python's value.

mod common;

use common::*;
use frontier_instance::*;
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/pin_bubbles_reference.json");

#[test]
fn moon_pins_equal_the_python() {
    let doc: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut settings = doc["settings"].clone();
    settings["ah_player_sensor"] = json!(false);
    let pin = doc["pin"].as_f64().unwrap() as f32;
    let vals = doc["values"].as_array().unwrap();
    let mut n = 0;
    for chunk in vals.chunks(4) {
        let wall = chunk[0]["wall"].as_f64().unwrap();
        let mut setup = Setup::new(
            "moon_patrols_1",
            settings.clone(),
            dump(
                json!([{"slot": 1, "bundle": "726E51DE", "type": 16, "index": 1, "bubble": -1, "auth": "808008A3", "sense": null}]),
            ),
        );
        setup.cfg.time_of_day = TimeOfDay::All(pin);
        setup.cfg.spawn_delay_ms = Some(10);
        // the members' Lifetime rows go out ~20-40 ms after the instance's creation
        setup.wall_offset_ms = (wall * 1000.0).round() as i64 - 1000 - 30;
        let mut s = setup.build();
        for (i, c) in chunk.iter().enumerate() {
            s.join(i as u64 + 1);
            s.enter(i as u64 + 1, c["bubble"].as_u64().unwrap() as u8);
        }
        s.advance(20);
        let members = s.inst.view().members();
        for (i, c) in chunk.iter().enumerate() {
            let got = members[i].tod_sent.expect("a Lifetime went out");
            let want = c["value"].as_f64().unwrap() as f32;
            assert!(
                (got - want).abs() < 1e-4,
                "wall {wall} bubble {}: {got} vs {want}",
                c["bubble"]
            );
            n += 1;
        }
    }
    assert_eq!(n, 16);
}
