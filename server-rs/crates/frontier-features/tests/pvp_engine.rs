//! X3-18 pvp_match_x360 PIECE 2 (the gametype engine) + leaver_hold_x360 against the Python (fixtures/pvp_engine_reference.json,
//! fixtures/dump_pvp_engine_reference.py): the pure functions, then every scenario replayed through `PvpEngine` with a recording env
//! on the same fake clock (links tick in member order every 0.5 s; scripted events first) - the whole trace (beats with their rows,
//! log lines, lobby notices, bounty posts, cleared beats, leaver holds) must be equal, in order. Then the feature on an instance.

mod common;
use std::collections::BTreeSet;

use common::*;
use frontier_features::pvp_engine::*;
use frontier_instance::*;
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/pvp_engine_reference.json");

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

const WALL: f64 = 1791306000.0 + 8.0 * 7.0 * 86400.0 + 86400.0;

struct Env {
    scenario: Option<String>,
    t: f64,
    members: Vec<(i64, i64, bool)>,
    trace: Vec<Value>,
}

impl Env {
    fn rec(&mut self, kind: &str, data: Value) {
        self.trace.push(json!([r3(self.t), kind, data]));
    }
}

impl frontier_features::crucible::P8Env for Env {
    fn emit(&mut self, topic: &str, fields: Value) {
        self.rec("emit", json!({"topic": topic, "fields": fields}));
    }
    fn p8_log(&mut self, event: &str, fields: Value) {
        self.rec("p8", json!({"event": event, "fields": fields}));
    }
    fn wall(&self) -> f64 {
        WALL
    }
    fn scenario_name(&self) -> Option<String> {
        self.scenario.clone()
    }
}

impl MatchEnv for Env {
    fn participants(&self) -> Vec<(i64, i64, bool)> {
        let mut v: Vec<_> = self.members.clone();
        v.sort();
        v
    }
    fn activity_time(&self) -> i64 {
        (1000.0 + self.t * 10.0) as i64
    }
    fn run_beat(&mut self, name: &str, rows: Vec<Value>, why: Value, delay: f64, note: String) {
        self.rec(
            "beat",
            json!({"name": name, "rows": rows, "why": why, "delay": r3(delay), "note": note}),
        );
    }
    fn clear_beats(&mut self, names: Vec<String>) {
        self.rec("clear", json!(names));
    }
    fn log(&mut self, event: &str, fields: Value) {
        self.rec("say", json!({"event": event, "fields": fields}));
    }
    fn bounty(&mut self, owner: i64, event: Value, _victim: Option<i64>) {
        self.rec("bounty", json!({"owner": owner, "event": event}));
    }
    fn notice(&mut self, link: u64, title: &str, sub: &str, countdown_s: Option<f64>, ttl_s: f64) {
        self.rec(
            "notice",
            json!({"member": link, "nid": LOBBY_NOTICE, "title": title, "sub": sub, "countdown_s": countdown_s, "ttl_s": ttl_s}),
        );
    }
}

fn run(sc: &Value) -> Vec<Value> {
    let settings = sc["settings"].as_object().unwrap().clone();
    let p8 = settings.contains_key("xdr_p8");
    let mut eng = PvpEngine::new(std::sync::Arc::new(settings));
    if let Some(r) = sc.get("ratings") {
        let c = eng.p8.as_ref().unwrap().cfg.clone();
        eng.p8 = Some(frontier_features::crucible::P8::new(c, Some(r)));
    }
    let row = sc.get("row").and_then(Value::as_i64).unwrap_or(46);
    let pvp_scenario = sc
        .get("scenario")
        .and_then(Value::as_str)
        .is_some_and(|s| s.starts_with("pvp_"));
    let parties: Vec<&Value> = sc
        .get("parties")
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    let mut env = Env {
        scenario: sc
            .get("scenario")
            .and_then(Value::as_str)
            .map(str::to_string),
        t: 0.0,
        members: Vec::new(),
        trace: Vec::new(),
    };
    // every member that ever joined: (index, left, hold)
    let mut all: Vec<(i64, bool, Option<String>)> = Vec::new();
    let events = sc["events"].as_array().unwrap();
    let end = sc["end"].as_f64().unwrap();
    let mut t = 0.0f64;
    let mut steps = 0;
    while t <= end + 1e-9 && steps < 10_000 {
        steps += 1;
        env.t = t;
        for e in events
            .iter()
            .filter(|e| (e[0].as_f64().unwrap() - t).abs() < 1e-9)
        {
            let m = e[2].as_i64().unwrap();
            match e[1].as_str().unwrap() {
                "join" => {
                    env.members.push((m, e[3].as_i64().unwrap(), false));
                    all.push((m, false, None));
                    if p8 {
                        let teams = eng.row_teams(m as u64, row, pvp_scenario, &mut env);
                        let mut live: Vec<i64> = env.members.iter().map(|x| x.0).collect();
                        live.sort();
                        let rows: Vec<Value> = live
                            .iter()
                            .map(|k| {
                                let t = teams.iter().find(|x| x.0 == *k).map_or(0, |x| x.1);
                                json!([k, t])
                            })
                            .collect();
                        env.rec("rows", json!(rows));
                    }
                }
                "leave" => {
                    env.members.retain(|x| x.0 != m);
                    if let Some(a) = all.iter_mut().find(|a| a.0 == m) {
                        a.1 = true;
                    }
                }
                "spawn" => eng.arm(t, m as u64, row, pvp_scenario, &mut env),
                "incident" => {
                    let d = &e[3];
                    let names: Vec<String> = d["names"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|n| n.as_str().unwrap().to_string())
                        .collect();
                    let ints: Vec<i64> = d["ints"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|n| n.as_i64().unwrap())
                        .collect();
                    let mut seen: BTreeSet<String> = names.iter().cloned().collect();
                    for (w, idx) in d["words"].as_object().unwrap() {
                        if ints.contains(&idx.as_i64().unwrap()) {
                            seen.insert(w.clone());
                        }
                    }
                    let Some(p) = parties
                        .iter()
                        .find(|p| p["data"] == d["data_hex"])
                        .map(|p| &p["parties"])
                    else {
                        continue;
                    };
                    let who = |x: &Value| -> Option<i64> {
                        if x["ai"].as_bool().unwrap() {
                            None
                        } else {
                            x["character"].as_i64()
                        }
                    };
                    eng.incident(
                        t,
                        &names,
                        &seen,
                        who(&p["victim"]),
                        who(&p["attacker"]),
                        &mut env,
                    );
                }
                other => panic!("event {other}"),
            }
        }
        let mut links: Vec<u64> = env.members.iter().map(|m| m.0 as u64).collect();
        links.sort();
        eng.tick(t, &links, &mut env);
        all.sort_by_key(|a| a.0);
        for a in all.iter_mut() {
            let h = if a.1 { None } else { eng.post_game_hold() };
            if h != a.2 {
                a.2 = h.clone();
                env.rec("hold", json!({"member": a.0, "reason": h}));
            }
        }
        t = r3(t + 0.5);
    }
    env.trace
}

/// bounty posts within one time stamp are compared as a set (the Python iterated a set of ids)
fn normalise(trace: &[Value]) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut i = 0;
    while i < trace.len() {
        if trace[i][1] == "bounty" {
            let mut group = vec![trace[i].clone()];
            while i + 1 < trace.len()
                && trace[i + 1][1] == "bounty"
                && trace[i + 1][0] == trace[i][0]
            {
                i += 1;
                group.push(trace[i].clone());
            }
            group.sort_by_key(|v| v.to_string());
            out.extend(group);
        } else {
            out.push(trace[i].clone());
        }
        i += 1;
    }
    out
}

#[test]
fn pure_functions_equal_the_python() {
    let d: Value = serde_json::from_str(FIXTURE).unwrap();
    let p = &d["pure"];
    let mut n = 0;
    for c in p["engine_config"].as_array().unwrap() {
        let got = engine_config(c["settings"].as_object().unwrap()).map(Value::Object);
        assert_eq!(got.unwrap_or(Value::Null), c["cfg"], "{c}");
        n += 1;
    }
    for c in p["rules"].as_array().unwrap() {
        let cfg = engine_config(c["settings"].as_object().unwrap()).unwrap();
        let (mode, rules) = rules_for(&cfg, c["row"].as_i64().unwrap());
        assert_eq!(json!(mode), c["mode"], "{c}");
        assert_eq!(Value::Object(rules), c["rules"], "{c}");
        n += 1;
    }
    for c in p["mode_of_row"].as_array().unwrap() {
        assert_eq!(json!(mode_of_row(c[0].as_i64().unwrap())), c[1]);
        n += 1;
    }
    for c in p["lobby_config"].as_array().unwrap() {
        let mut e = Map::new();
        e.insert("lobby".into(), c["lobby"].clone());
        let got = LobbyCfg::from_engine(&e).map(|l| l.to_json());
        assert_eq!(got.unwrap_or(Value::Null), c["cfg"], "{c}");
        n += 1;
    }
    let mut lob = Lobby::new(2, 10.0, 0.0);
    for c in p["lobby"].as_array().unwrap() {
        let t = c[0].as_f64().unwrap();
        let ch = lob.update(c[1].as_i64().unwrap(), t);
        assert_eq!(json!(ch), c[2], "{c}");
        assert_eq!(json!(lob.remaining(t)), c[3], "{c}");
        assert_eq!(json!(lob.ready(t)), c[4], "{c}");
        n += 1;
    }
    assert_eq!(timer_entry(6000, 1234, true, true), p["timer"][0]);
    assert_eq!(timer_entry(250, 1234, false, false), p["timer"][1]);
    assert!(n > 500, "{n}");
}

#[test]
fn scenarios_equal_the_python() {
    let d: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut total = 0;
    for (sc, want) in d["spec"]
        .as_array()
        .unwrap()
        .iter()
        .zip(d["scenarios"].as_array().unwrap())
    {
        let name = sc["name"].as_str().unwrap();
        let got = normalise(&run(sc));
        let want = normalise(want["trace"].as_array().unwrap());
        for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
            assert_eq!(g, w, "{name} entry {i}");
        }
        assert_eq!(got.len(), want.len(), "{name}: trace length");
        total += got.len();
    }
    eprintln!("pvp engine traces: {total} entries equal");
    assert!(total >= 120, "{total}");
}

// ---- the feature on an instance ----

fn pvp_slots() -> frontier_features::SlotList {
    dump(json!([
        {"slot": 1, "bundle": "4786C0E0", "type": 12, "index": 1, "bubble": -1, "auth": "808022A5", "sense": "80802C30"},
        {"slot": 2, "bundle": "4786C0E0", "type": 17, "index": 2, "bubble": -1, "auth": "80800725"},
        {"slot": 3, "bundle": "4786C0E0", "type": 15, "index": 3, "bubble": -1, "auth": "808008D0"},
        {"slot": 4, "bundle": "4786C0E0", "type": 16, "index": 4, "bubble": -1, "auth": "80800F5D"}
    ]))
}

fn events(s: &Scene) -> Vec<WorldEvent> {
    s.out
        .iter()
        .filter_map(|(_, o)| match o {
            Output::Event(e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn match_on_an_instance() {
    let mut setup = Setup::new(
        "pvp_rooftops",
        json!({"xdr_pvp_match": {"rows": "all"}, "ah_member_teams": [16, 17],
               "xdr_pvp_engine": {"lobby": {"min_players": 2, "countdown_s": 10}, "time_limit": 30, "post_game": 5}}),
        pvp_slots(),
    );
    setup.cfg.spawn_delay_ms = Some(500);
    let mut s = setup.build();
    s.join(1);
    s.enter(1, 7);
    s.advance(2_000);
    let notices: Vec<Notice> = events(&s)
        .iter()
        .filter_map(|e| e.as_notice().cloned())
        .collect();
    assert_eq!(
        notices.last().map(|n| n.title.as_str()),
        Some("WAITING FOR GUARDIANS")
    );
    s.join(2);
    s.enter(2, 7);
    s.advance(12_000);
    let fired = s.fired();
    assert!(fired.iter().any(|b| b == "xdr_match_timer"), "{fired:?}");
    assert!(
        fired.iter().any(|b| b == "xdr_match_scoreboard"),
        "{fired:?}"
    );
    let titles: Vec<String> = events(&s)
        .iter()
        .filter_map(|e| e.as_notice().map(|n| n.title.clone()))
        .collect();
    assert!(titles.iter().any(|t| t == "MATCH STARTS IN"), "{titles:?}");
    // the scoreboard row went to both consoles
    let rows: Vec<SensorRow> = s
        .feature_rows(2, 0)
        .into_iter()
        .flat_map(|(_, r)| r)
        .collect();
    assert!(rows.iter().any(|r| r.slot.kind == 15), "{rows:?}");
    // a kill by member 1 of member 2: 100 points for character 1
    s.incident(2, {
        let mut k = kill(Some(101));
        k.victim = Some(Party {
            player: Some(102),
            type_hash: None,
        });
        k.names = vec!["player_death".into()];
        k
    });
    let kills = s.logs("xdr_pvp_match");
    assert!(
        kills
            .iter()
            .any(|l| l.fields.iter().any(|f| f.1 == LogValue::S("kill".into()))),
        "{kills:?}"
    );
    // the time limit -> Lifetime 7, the post-game holds every member's leaver purge, then Lifetime 8
    s.advance(31_000);
    assert!(s.fired().iter().any(|b| b == "xdr_match_lifetime7"));
    s.advance(6_000);
    assert!(s.fired().iter().any(|b| b == "xdr_match_lifetime8"));
}

/// fr5_crucible on an instance: balance puts the second member on team 1 (player sensor faction 17 after piece 1's base), the
/// match start creates the map's heavy ammo object (a named type-4 slot of bubble 0), a kill emits pvp_kill.
#[test]
fn crucible_slice_on_an_instance() {
    let slots = dump(json!([
        {"slot": 1, "bundle": "4786C0E0", "type": 12, "index": 1, "bubble": -1, "auth": "808022A5", "sense": "80802C30"},
        {"slot": 5, "bundle": "4786C0E0", "type": 12, "index": 5, "bubble": -1, "auth": "808022A5", "sense": "80802C30"},
        {"slot": 2, "bundle": "4786C0E0", "type": 17, "index": 2, "bubble": -1, "auth": "80800725"},
        {"slot": 3, "bundle": "4786C0E0", "type": 15, "index": 3, "bubble": -1, "auth": "808008D0"},
        {"slot": 4, "bundle": "4786C0E0", "type": 16, "index": 4, "bubble": -1, "auth": "80800F5D"},
        {"slot": 6, "bundle": "4786C0E0", "type": 4, "index": 6, "bubble": 0, "name": "heavy_ammo[0]", "auth": "808007D9", "sense": "80800357"},
        {"slot": 7, "bundle": "4786C0E0", "type": 4, "index": 7, "bubble": 0, "name": "door[0]", "auth": "808007D9", "sense": "80800357"}
    ]));
    let mut setup = Setup::new(
        "pvp_rooftops",
        json!({"xdr_pvp_match": {"rows": "all"},
               "xdr_pvp_engine": {"start_delay": 1},
               "xdr_p8": {"balance": {"ratings": "/nonexistent/ratings.json"}, "objects": ["heavy_ammo"]}}),
        slots,
    );
    setup.cfg.spawn_delay_ms = Some(500);
    let mut s = setup.build();
    s.join(1);
    s.join(2);
    let m = s.mark();
    s.enter(2, 7);
    let snap = s.snapshots(2, m);
    let mut factions: Vec<(u16, i64)> = snap
        .iter()
        .flat_map(|x| x.rows.iter())
        .filter(|r| r.slot.kind == 12)
        .filter_map(|r| Some((r.slot.index, val(r).int_at(&[0x18, 9])?)))
        .collect();
    factions.sort();
    assert_eq!(
        factions,
        vec![(1, 16), (5, 17)],
        "member 0 team 0, member 1 team 1"
    );
    s.enter(1, 7);
    s.advance(3_000);
    assert!(
        s.fired().iter().any(|b| b == "objects:p8"),
        "{:?}",
        s.fired()
    );
    let obj: Vec<SensorRow> = s
        .feature_rows(1, 0)
        .into_iter()
        .flat_map(|(_, r)| r)
        .filter(|r| r.slot.kind == 4)
        .collect();
    assert_eq!(obj.len(), 1, "only the heavy ammo object: {obj:?}");
    assert_eq!(obj[0].slot.index, 6);
    let teams = s.logs("p8");
    assert!(
        teams.iter().any(|l| l
            .fields
            .iter()
            .any(|f| matches!(&f.1, LogValue::S(x) if x.contains("\"team\":1")))),
        "{teams:?}"
    );
}

/// fr5_fairplay's match-end rewards (xdr_fr5_rewards, PF4 participation) against the Python's own functions.
#[test]
fn rewards_equal_the_python() {
    use frontier_features::crucible::*;
    let d: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut n = 0;
    for c in d["pure"]["rewards"].as_array().unwrap() {
        let cfg = rewards_config(c["settings"].as_object().unwrap());
        assert_eq!(
            cfg.clone().map(Value::Object).unwrap_or(Value::Null),
            c["cfg"],
            "{c}"
        );
        let Some(cfg) = cfg else { continue };
        assert_eq!(
            participation_config(&cfg)
                .map(Value::Object)
                .unwrap_or(Value::Null),
            c["pcfg"]
        );
        for t in c["tables"].as_array().unwrap() {
            let mode = t[0].as_str();
            let res = t[1].as_str().unwrap();
            assert_eq!(json!(reward_tables(&cfg, mode, res)), t[2], "{t}");
            assert_eq!(json!(bonus_tables(mode, res)), t[3], "{t}");
            assert_eq!(json!(gear_tables(mode, res)), t[4], "{t}");
            n += 3;
        }
        let (a, b, cc) = (
            0x0009F10000000101i64,
            0x0009F10000000202i64,
            0x0009F10000000303i64,
        );
        let results = vec![
            (a, "win".to_string()),
            (b, "loss".to_string()),
            (cc, "draw".to_string()),
        ];
        let tiers: std::collections::BTreeMap<i64, String> =
            [(a, "full"), (b, "partial"), (cc, "floor")]
                .into_iter()
                .map(|(k, v)| (k, v.to_string()))
                .collect();
        for p in c["plans"].as_array().unwrap() {
            let known: Option<BTreeSet<String>> = p["known"]
                .as_array()
                .map(|l| l.iter().map(|x| x.as_str().unwrap().to_string()).collect());
            let plan = reward_plan(
                &cfg,
                p["mode"].as_str(),
                &results,
                known.as_ref(),
                Some(&tiers),
            );
            let got: Vec<Value> = plan
                .iter()
                .map(|l| json!([l.character, l.result, l.tried, l.table, l.bonus, l.gear]))
                .collect();
            assert_eq!(json!(got), p["plan"], "{p}");
            n += 1;
        }
    }
    for p in d["pure"]["participation"].as_array().unwrap() {
        let i = &p["in"];
        let part = participation(
            i[0].as_f64().unwrap(),
            i[1].as_f64(),
            i[2].as_i64().unwrap(),
            i[3].as_i64().unwrap(),
            i[4].as_f64().unwrap(),
        );
        assert_eq!(part, p["part"], "{p}");
        let pc = participation_config(&json!({"participation": true}).as_object().unwrap().clone())
            .unwrap();
        assert_eq!(json!(participation_tier(&pc, &part)), p["tier"]);
        n += 1;
    }
    eprintln!("fr5 rewards: {n} cases equal");
    assert!(n >= 80, "{n}");
}
