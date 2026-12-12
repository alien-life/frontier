//! X5-12: instance_beacon RAID2-S `raid_respawn` (the Python's Engine._respawn_policy wrapper): in a raid phase's instance (the raid layer
//! sends "raid_phase" [respawn_s, adds...]) only the phase's adds respawn, respawn_s after a wipe, while the boss lives; every other
//! squad never does (the bubble's own respawn policy is overridden); after "raid_phase_done" nothing respawns.

mod common;

use common::*;
use frontier_features::ContentStore;
use frontier_instance::*;
use serde_json::json;

fn respawns(s: &Scene) -> Vec<String> {
    s.logs("sandbox_respawn")
        .iter()
        .filter_map(|n| match n.get("slot") {
            Some(LogValue::S(x)) => Some(x.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn only_the_adds_respawn_while_the_boss_lives() {
    let doc = json!({"scenarios": {"moon_raid_1": {"bubbles": {"7": {
        "squads": [{"select": "AAAA0007/1/1", "units": [1]}, {"select": "AAAA0007/1/2", "units": [1]}],
        "respawn": {"after": "wipe", "seconds": 20}}}}}});
    let mut setup = Setup::new(
        "moon_raid_1",
        json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false}),
        dump(json!([
            {"slot": 1, "bundle": "AAAA0007", "type": 1, "index": 1, "bubble": 7, "auth": "8080071E", "sense": "80800357"},
            {"slot": 2, "bundle": "AAAA0007", "type": 1, "index": 2, "bubble": 7, "auth": "8080071E", "sense": "80800357"}
        ])),
    )
    .solo();
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc.to_string().as_bytes(), None)
        .unwrap();
    setup.store = st;
    let mut s = setup.build();
    s.join(1);
    s.command("raid_phase", &["5", "AAAA0007/1/1"]);
    s.enter(1, 7);
    s.advance(1500);
    let row = |g: i64, alive: i64| Record::st([(0, Record::int(g)), (0xC, Record::int(alive))]);
    let (k1, k2) = (key("AAAA0007/1/1"), key("AAAA0007/1/2"));
    s.sense(1, vec![(k1, row(1, 1)), (k2, row(1, 1))]);
    s.advance(100);
    s.sense(1, vec![(k1, row(1, 0)), (k2, row(1, 0))]);
    s.advance(4000);
    assert_eq!(
        respawns(&s),
        vec!["AAAA0007/1/1"],
        "only the add, not the boss squad (its bubble policy says 20 s)"
    );
    let gen_of = |s: &Scene| {
        s.logs("sandbox_respawn")
            .iter()
            .find_map(|n| match n.get("seconds_ms") {
                Some(LogValue::I(ms)) => Some(*ms),
                _ => None,
            })
    };
    assert_eq!(gen_of(&s), Some(5000), "respawn_s of the phase");
    s.advance(2000);
    assert!(s.fired().iter().any(|b| b == "place:AAAA0007/1/1"));
    // the boss is dead: the add's next wipe brings nothing
    s.command("raid_phase_done", &[]);
    s.sense(1, vec![(k1, row(2, 1))]);
    s.advance(100);
    s.sense(1, vec![(k1, row(2, 0))]);
    s.advance(30_000);
    assert_eq!(respawns(&s).len(), 1);
}
