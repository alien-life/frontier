//! X5-12: control.py's HOST commands by name (X7's staging dev tools) and through "sandbox_ctl": time (the instance's override), transfer
//! (the runner's own order), objects by name, praetorian refused (no Spire switch in Rust), the result lines.

mod common;

use common::*;
use frontier_instance::*;
use serde_json::json;

#[test]
fn host_commands_by_name() {
    let setup = Setup::new(
        "cosmo_patrols_1",
        json!({"ah_player_sensor": false}),
        dump(
            json!([{"slot": 1, "bundle": "AAAA0007", "type": 4, "index": 9, "bubble": 7, "auth": "808007D9", "sense": "80800387"}]),
        ),
    );
    let mut s = setup.build();
    s.join(1);
    s.join(2);
    s.enter(1, 7);
    s.enter(2, 7);
    s.advance(500);
    s.command("time", &["0.25"]);
    assert_eq!(s.inst.view().time_of_day_override(), Some(0.25));
    s.command("sandbox_ctl", &["102", "transfer", "9", "D40694CE"]);
    s.advance(10);
    let orders: Vec<bool> = [1u64, 2]
        .iter()
        .map(|n| s.inst.view().member(LinkId(*n)).unwrap().order.is_some())
        .collect();
    assert_eq!(orders, vec![false, true], "the runner (character 102) only");
    s.command("objects", &["7", "AAAA0007/4/9", "on"]);
    s.advance(10);
    assert!(
        s.fired().iter().any(|b| b.starts_with("objects:")),
        "{:?}",
        s.fired()
    );
    s.command("praetorian", &["0", "fallback"]);
    s.command("sandbox_ctl", &["101", "time", "1.5"]);
    let results: Vec<(String, bool)> = s
        .logs("sandbox_result")
        .iter()
        .filter_map(|n| match (n.get("cmd"), n.get("ok")) {
            (Some(LogValue::S(c)), Some(LogValue::B(ok))) => Some((c.clone(), *ok)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        vec![
            ("time".to_string(), true),
            ("transfer".to_string(), true),
            ("objects".to_string(), true),
            ("praetorian".to_string(), false),
            ("time".to_string(), false)
        ]
    );
}
