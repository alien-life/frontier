//! cosmo_roam_x360 on a real Instance (X3-3): the section hooks (extras, exit_on_boss, squad_respawn), boss_events with
//! boss_actor_end (XeniaDestiny/server/tests/test_boss_actor_end.py cosmo_checks + instance_checks on synthetic identities),
//! EC9's public beats and the golden chest's request.

mod common;
use common::*;
use frontier_features::content::{cosmo_mark, sandbox_key};
use frontier_features::cosmo::{custom_fields, weekly_reset};
use frontier_features::sandbox::{respawn_policy, scenario_section, squad_respawn, Respawn};
use frontier_features::{incident, ContentStore, SlotList};
use frontier_instance::*;
use serde_json::{json, Value};

const OMNI: &str = "74D68DD5/1/48";
const ACTOR: &str = "74D68DD5/2/49";
const OGRE: &str = "74D68DD5/1/32";

fn doc() -> Value {
    json!({"scenarios": {
        "cosmo_portal_2": {"bubbles": {"10": {"respawn": {"after": "wipe", "seconds": 60}}},
                           "beats": [{"name": "own", "on": {"event": "bubble", "bubble": 99}, "rows": []},
                                     {"name": "cosmo_exit_on_boss", "enabled": false, "on": {"event": "bubble", "bubble": 98}}]},
        "cosmo_portal_2#cosmo": {
            "bosses": {OMNI: {"id": "crota", "area": "crota", "table": "cosmo_boss_crota", "name": "Omnigul"},
                       OGRE: {"id": "ogre", "area": "crota", "table": "cosmo_boss_ogre"}},
            "squad_respawn": {OGRE: {"after": "wipe", "seconds": 900}},
            "beats": [{"name": "own", "on": {"event": "bubble", "bubble": 1}},
                      {"name": "pe_done", "on": {"event": "bubble", "bubble": 10}, "rows": []}],
            "beat_overrides": {"own": {"loot": "walker"}}}}})
}

fn slots() -> SlotList {
    dump(json!([
        {"slot": 48, "bundle": "74D68DD5", "type": 1, "index": 48, "bubble": 10, "auth": "8080071E", "sense": "80800357"},
        {"slot": 49, "bundle": "74D68DD5", "type": 2, "index": 49, "bubble": 10, "auth": "80800868", "sense": "808005D9"},
        {"slot": 32, "bundle": "74D68DD5", "type": 1, "index": 32, "bubble": 10, "auth": "8080071E", "sense": "80800357"}
    ]))
}

fn settings(features: &[&str], extra: Value) -> Value {
    let mut s = json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false, "ah_loot_share": true,
                       "ws_loot_tables": {"squad_kill": {"xp": 5}},
                       "xdr_cosmo": {"features": features}});
    for (k, v) in extra.as_object().unwrap() {
        s[k] = v.clone();
    }
    s
}

fn store(settings: &Value) -> ContentStore {
    let m = settings.as_object().unwrap();
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc().to_string().as_bytes(), None)
        .unwrap();
    st.add_sandbox_overlay(&sandbox_key(m).unwrap(), "sb.json", &[], cosmo_mark(m));
    st
}

fn scene(features: &[&str], extra: Value) -> Scene {
    let s = settings(features, extra);
    let mut setup = Setup::new("cosmo_portal_2", s.clone(), slots());
    setup.store = store(&s);
    setup.start_bubble = 10 << 3;
    let mut sc = setup.build();
    sc.join(1);
    sc.enter(1, 10);
    sc.join(2);
    sc.enter(2, 10);
    sc
}

fn customs(s: &Scene, topic: &str) -> Vec<Value> {
    s.out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(WorldEvent::Custom { topic: t, data }) if t == topic => {
                custom_fields(data).cloned()
            }
            _ => None,
        })
        .collect()
}

fn squad_loot(s: &Scene, slot: SlotKey) -> Vec<LootEvent> {
    s.content()
        .into_iter()
        .filter_map(|e| match e {
            ContentEvent::Loot(l) => match &l.source {
                LootSource::SquadKill { slot: Some(k), .. }
                | LootSource::SquadWiped { slot: k, .. }
                    if *k == slot =>
                {
                    Some(l)
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn actor_flag(v: i64) -> Record {
    Record::st([(0, Record::int(1)), (0x30, Record::int(v))])
}

#[test]
fn extras_lay_the_cosmo_section_over_the_scenario() {
    let s = settings(&["extras", "squad_respawn"], json!({}));
    let st = store(&s);
    let sd = st
        .sandbox(&sandbox_key(s.as_object().unwrap()).unwrap())
        .unwrap();
    let sec = scenario_section(&sd.doc, "cosmo_portal_2@346");
    let beats = sec["beats"].as_array().unwrap();
    let names: Vec<&str> = beats.iter().map(|b| b["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        ["own", "cosmo_exit_on_boss", "pe_done"],
        "the section's own name wins"
    );
    assert_eq!(beats[0]["loot"], "walker", "beat_overrides");
    assert_eq!(beats[1]["enabled"], false, "exit_on_boss off");
    assert!(sec["bosses"].get(OMNI).is_some());
    // squad_respawn: the Ogre comes back after 900 s; Omnigul keeps the bubble's 60 s; no bubble policy stays none
    let pol = respawn_policy(&sd.doc, "cosmo_portal_2", 10);
    assert_eq!(
        squad_respawn(&sd.doc, "cosmo_portal_2", &key(OGRE), pol),
        Some(Respawn {
            after_wipe: true,
            seconds: 900.0
        })
    );
    assert_eq!(
        squad_respawn(&sd.doc, "cosmo_portal_2", &key(OMNI), pol),
        pol
    );
    assert_eq!(
        squad_respawn(&sd.doc, "cosmo_portal_2", &key(OGRE), None),
        None
    );
    // exit_on_boss turns the beat on; without "extras" the section is the file's
    let s = settings(
        &["extras"],
        json!({"xdr_cosmo_extra": {"exit_on_boss": true}}),
    );
    let st = store(&s);
    let sd = st
        .sandbox(&sandbox_key(s.as_object().unwrap()).unwrap())
        .unwrap();
    assert_eq!(
        scenario_section(&sd.doc, "cosmo_portal_2")["beats"][1]["enabled"],
        true
    );
    let s = settings(&["day_cycle"], json!({}));
    assert_eq!(sandbox_key(s.as_object().unwrap()).unwrap(), "sb.json");
    // a "#cosmo" section is never extended by itself
    assert!(scenario_section(&sd.doc, "cosmo_portal_2#cosmo")
        .get("beats")
        .is_some_and(|b| b.as_array().unwrap().len() == 2));
}

/// test_boss_actor_end.py cosmo_checks: her squad's 0 alive with a claimed death is no kill and its roll is held; her actor's
/// death flag (both consoles report it) is boss_kill once per member and ONE roll with the kill's nonce, shared.
#[test]
fn actor_form_boss_ends_on_her_death_flag() {
    let mut s = scene(&["extras", "boss_events"], json!({}));
    let (sq, act) = (key(OMNI), key(ACTOR));
    s.sense(1, vec![(sq, squad_sense(1, 1)), (act, actor_flag(0))]);
    s.sense(2, vec![(act, actor_flag(0))]);
    let inc = kill(Some(101));
    let nonce = incident::loot_nonce(&inc.data);
    s.incident(1, inc);
    s.sense(1, vec![(sq, squad_sense(1, 0))]);
    assert!(
        customs(&s, "boss_kill").is_empty(),
        "the squad's fall is not her death"
    );
    assert!(squad_loot(&s, sq).is_empty(), "her squad's roll is held");
    let held = s.logs("cosmo_boss");
    assert!(held
        .iter()
        .any(|n| n.get("loot") == Some(&LogValue::S("held".into()))));
    assert!(held
        .iter()
        .any(|n| n.get("killed") == Some(&LogValue::B(false))));
    // her death flag, from both consoles
    s.sense(1, vec![(act, actor_flag(1))]);
    s.sense(2, vec![(act, actor_flag(1))]);
    let kills = customs(&s, "boss_kill");
    let who: Vec<i64> = kills
        .iter()
        .map(|k| k["character_id"].as_i64().unwrap())
        .collect();
    assert_eq!(who, [101, 102], "{kills:?}");
    assert!(kills
        .iter()
        .all(|k| k["boss"] == "crota" && k["scenario"] == "cosmo_portal_2"));
    let rolls = squad_loot(&s, sq);
    assert_eq!(rolls.len(), 1, "{rolls:?}");
    assert_eq!(rolls[0].character_id, 101);
    assert_eq!(rolls[0].nonce, nonce);
    assert_eq!(rolls[0].share.as_ref().unwrap().instance_members, vec![102]);
    let ended = s.logs("cosmo_boss");
    let last = ended.last().unwrap();
    assert_eq!(last.get("actor"), Some(&LogValue::S(ACTOR.into())));
    assert_eq!(last.get("attributed"), Some(&LogValue::B(true)));
    // a later report of the same flag: nothing new
    s.sense(1, vec![(act, actor_flag(0))]);
    s.sense(1, vec![(act, actor_flag(1))]);
    assert_eq!(customs(&s, "boss_kill").len(), 2);
}

/// X649: a squad boss's 0 alive counts only with a unit death claimed for it; then boss_kill for every member (ah_loot_share)
#[test]
fn squad_boss_needs_a_claimed_death() {
    let mut s = scene(&["extras", "boss_events"], json!({}));
    let ogre = key(OGRE);
    s.sense(1, vec![(ogre, squad_sense(1, 1))]);
    s.sense(1, vec![(ogre, squad_sense(1, 0))]);
    assert!(customs(&s, "boss_kill").is_empty());
    assert!(s
        .logs("cosmo_boss")
        .iter()
        .any(|n| matches!(n.get("hint"), Some(LogValue::S(h)) if h.starts_with("X649"))));
    s.sense(1, vec![(ogre, squad_sense(2, 1))]);
    s.incident(1, kill(Some(102)));
    s.sense(1, vec![(ogre, squad_sense(2, 0))]);
    let kills = customs(&s, "boss_kill");
    let who: Vec<i64> = kills
        .iter()
        .map(|k| k["character_id"].as_i64().unwrap())
        .collect();
    assert_eq!(
        who,
        [102, 101],
        "the killer first, then the share: {kills:?}"
    );
    // the squad boss's own rolls are combat's (not held)
    assert!(!squad_loot(&s, ogre).is_empty());
}

#[test]
fn boss_actor_end_setting_off_restores_the_squad_rule() {
    let mut s = scene(
        &["extras", "boss_events"],
        json!({"xdr_cosmo_extra": {"boss_actor_end": {}}}),
    );
    let sq = key(OMNI);
    s.sense(1, vec![(sq, squad_sense(1, 1))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(sq, squad_sense(1, 0))]);
    assert_eq!(customs(&s, "boss_kill").len(), 2);
    assert!(!squad_loot(&s, sq).is_empty(), "not held");
}

#[test]
fn public_beats_and_gold_chests() {
    let mut s = scene(&["extras", "boss_events", "gold_chests"], json!({}));
    // pe_done fired on bubble 10's entry: the Steppes event for both members (SP4 beat scope instance)
    s.advance(2000);
    let pe = customs(&s, "public_event");
    assert!(!pe.is_empty(), "{:?}", s.fired());
    assert_eq!(pe[0]["id"], "steppes");
    assert_eq!(pe[0]["area"], "patrol");
    assert_eq!(pe.len() % 2, 0, "{pe:?}");
    // a golden chest: [661, 860] with no decodable payload -> keyed by its ints, this week
    let inc = Incident {
        records: vec![vec![661, 860]],
        names: vec![],
        slots: vec![],
        killer: None,
        victim: None,
        data: vec![],
    };
    s.incident(2, inc);
    let g = customs(&s, "cosmo_gold_chest");
    assert_eq!(g.len(), 1);
    assert_eq!(g[0]["character_id"], 102);
    assert_eq!(g[0]["chest"], "cosmo_portal_2:ints-661-860");
    assert_eq!(g[0]["table"], "cosmo_gold_chest");
    let wall = 1_700_000_000_000i64 + s.now as i64;
    assert_eq!(g[0]["week"], weekly_reset(wall / 1000));
}

#[test]
fn weekly_reset_is_tuesday_1700_utc() {
    // 2026-10-27 (a Tuesday) 16:59:59 UTC -> the Tuesday before; 17:00:00 -> that day
    let tue_17 = 1_793_120_400; // 2026-10-27T17:00:00Z
    assert_eq!(weekly_reset(tue_17), tue_17);
    assert_eq!(weekly_reset(tue_17 - 1), tue_17 - 7 * 86_400);
    assert_eq!(weekly_reset(tue_17 + 6 * 86_400), tue_17);
}

/// squad_objectives install_confirm (F834) with cosmo_roam's area_tasks: a tasked squad's wipe waits 15 s; still 0 under the same
/// generation = the respawn; back within the window = no respawn (transient_wipe).
#[test]
fn tasked_squad_wipe_is_confirmed_before_the_respawn() {
    let sq = "9E5185DB/1/12";
    let doc = json!({"scenarios": {"act_cosmo_m5_refinery": {"bubbles": {"19": {
        "squads": [{"select": sq, "units": [2]}], "respawn": {"after": "wipe", "seconds": 30}}}}}});
    let settings = json!({"ah_sandbox_file": "sb.json", "ah_player_sensor": false,
        "xdr_cosmo_area_tasks": {"enabled": true, "areas": {"act_cosmo_m5_refinery": {"19": {sq: {"objective": "9E5185DB/3/0", "task": 1}}}}}});
    let m = settings.as_object().unwrap();
    let mut st = ContentStore::new();
    st.add_sandbox("sb.json", doc.to_string().as_bytes(), None)
        .unwrap();
    st.add_sandbox_overlay(&sandbox_key(m).unwrap(), "sb.json", &[], cosmo_mark(m));
    let slots = dump(json!([
        {"slot": 12, "bundle": "9E5185DB", "type": 1, "index": 12, "bubble": 19, "auth": "8080071E", "sense": "80800357"},
        {"slot": 0, "bundle": "9E5185DB", "type": 3, "index": 0, "bubble": 19, "auth": "808004FA", "sense": "80800387"}]));
    let mut setup = Setup::new("act_cosmo_m5_refinery@cosmo", settings.clone(), slots);
    setup.store = st;
    setup.start_bubble = 19 << 3;
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 19);
    s.advance(2_000);
    let k = key(sq);
    s.sense(1, vec![(k, squad_sense(1, 2))]);
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(k, squad_sense(1, 0))]);
    s.advance(5_000);
    s.sense(1, vec![(k, squad_sense(1, 1))]);
    s.advance(20_000);
    assert!(
        s.logs("sandbox_respawn").is_empty(),
        "back within confirm_s"
    );
    assert_eq!(
        s.logs("squad_objective")
            .iter()
            .filter(|n| n.get("transient_wipe").is_some())
            .count(),
        1
    );
    // a real wipe: still 0 after 15 s -> the bubble's respawn
    s.incident(1, kill(Some(101)));
    s.sense(1, vec![(k, squad_sense(1, 0))]);
    s.advance(10_000);
    assert!(s.logs("sandbox_respawn").is_empty());
    s.advance(6_000);
    assert_eq!(s.logs("sandbox_respawn").len(), 1);
}
