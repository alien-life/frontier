//! NETOPS-2 Crota's shield and the clones' health trigger on the raid core (instance_beacon_x360 raid_shield_tick / _trigger_health /
//! _wipe_kill_then_restart): the netops world events the instance publishes and the decisions on the watch's events.

use std::sync::Arc;

use frontier_host::raid::{Job, LaunchBook, RMember, Raid, RaidCfg, RaidEnv, RaidSpec};
use serde_json::{json, Value as J};

#[derive(Default)]
struct Env {
    now: f64,
    netops: Vec<(String, J)>,
    notices: Vec<J>,
    logs: Vec<(String, J)>,
    jobs: Vec<Job>,
}

fn m(link: u64) -> RMember {
    RMember {
        link,
        account: 10 + link as i64,
        character: 100 + link as i64,
        transferring: false,
    }
}

impl RaidEnv for Env {
    fn now(&self) -> f64 {
        self.now
    }
    fn wall(&self) -> f64 {
        self.now
    }
    fn members(&self) -> Vec<RMember> {
        vec![m(1), m(2)]
    }
    fn holder(&self, _b: u8) -> Option<RMember> {
        Some(m(2))
    }
    fn later(&mut self, _d: f64, job: Job) {
        self.jobs.push(job);
    }
    fn notice(
        &mut self,
        m: &RMember,
        nid: &str,
        title: &str,
        _sub: &str,
        countdown: Option<f64>,
        _ttl: f64,
        _cls: Option<&str>,
    ) {
        self.notices.push(
            json!({"account": m.account, "nid": nid, "title": title, "countdown": countdown}),
        );
    }
    fn cancel(&mut self, m: &RMember, nid: &str) {
        self.notices
            .push(json!({"account": m.account, "nid": nid, "cancel": true}));
    }
    fn chain(&mut self, _c: i64, _r: i64, _s: f64, _serial: &str) {}
    fn host_cmd(&mut self, _r: i64, _c: &str, _a: &[String], _s: &str) {}
    fn event(&mut self, _t: &str, _f: J) {}
    fn player(&self, _m: &RMember) -> Option<String> {
        None
    }
    fn darkness_done(&mut self) {}
    fn clear_bubble(&mut self, _b: u8, _w: &str) {}
    fn host_id(&self) -> u64 {
        7
    }
    fn netops(&mut self, topic: &str, fields: J) {
        self.netops.push((topic.to_string(), fields));
    }
    fn log(&mut self, note: &'static str, fields: J) {
        self.logs.push((note.to_string(), fields));
    }
}

fn spec() -> Arc<RaidSpec> {
    Arc::new(
        RaidSpec::from_doc(&json!({"raid": {"phases": [
            {"id": "phogoth", "scenario": "moon_portal_2", "row": 176, "boss": "7AE7A451/1/4",
             "clones": {"slot": "7AE7A451/1/33", "bubble": 8, "units": 5, "after_s": 60, "window_s": 90,
                        "trigger": {"source": "timer", "fallback": "timer", "netops": "health", "health_at": 0.5},
                        "wipe": {"delay_s": 6, "action": "restart", "fallback": "restart", "netops": "kill_then_restart"}}},
            {"id": "crota", "scenario": "act_moon_m4_uppercitadel", "row": 186, "boss": "502EF696/1/35",
             "shield": {"slot": "502EF696/1/35", "except": [4], "window_s": 12, "countdown": true}}]}}))
        .unwrap()
        .unwrap(),
    )
}

fn cfg() -> RaidCfg {
    RaidCfg {
        raid_netops: true,
        netops: true,
        ..RaidCfg::default()
    }
}

fn what(e: &Env) -> Vec<String> {
    e.logs
        .iter()
        .filter(|(n, _)| n == "raid_netops")
        .map(|(_, f)| f["what"].as_str().unwrap_or("").to_string())
        .collect()
}

#[test]
fn crotas_shield_opens_on_a_sword_hit_and_closes_after_the_window() {
    let mut r = Raid::new(
        spec(),
        cfg(),
        LaunchBook::default(),
        "act_moon_m4_uppercitadel",
    );
    let mut e = Env {
        now: 100.0,
        ..Env::default()
    };
    r.tick(&mut e, &m(1));
    assert!(e.netops.is_empty(), "nothing before the placement");
    r.boss_rows(&e, Some(3));
    r.tick(&mut e, &m(1));
    let topics: Vec<&str> = e.netops.iter().map(|x| x.0.as_str()).collect();
    assert_eq!(topics, ["netops_watch", "netops_hold"], "X7-4: one Hold");
    let tag = e.netops[1].1["tag"].as_str().unwrap().to_string();
    assert!(
        tag.starts_with("raid:shield:hold:") && tag.ends_with(":crota"),
        "{tag}"
    );
    assert_eq!(e.netops[0].1["hits"], true);
    assert_eq!(
        (
            e.netops[1].1["immune"].clone(),
            e.netops[1].1["except"].clone()
        ),
        (json!(true), json!([4]))
    );
    // a gun hit (type 1) does nothing; the sword (type 4) opens the window at the next tick
    r.netops_event(
        &mut e,
        &json!({"tag": "raid:shield:crota", "kind": "hit", "type": 1}),
    );
    e.now = 101.0;
    r.tick(&mut e, &m(1));
    assert_eq!(what(&e), ["shield_armed"]);
    r.netops_event(&mut e, &json!({"tag": "raid:shield:crota", "kind": "hit", "type": 4, "attacker_xuid": "0009F10000000002"}));
    e.now = 102.0;
    r.tick(&mut e, &m(1));
    assert_eq!(what(&e), ["shield_armed", "shield_down"]);
    assert_eq!(
        e.netops.last().unwrap(),
        &(
            "netops_hold".to_string(),
            json!({"tag": tag, "immune": false})
        ),
        "the window: the Hold's update"
    );
    assert_eq!(
        e.notices
            .iter()
            .filter(|n| n["nid"] == "raid_shield" && n["countdown"] == 12.0)
            .count(),
        2
    );
    e.now = 114.5;
    r.tick(&mut e, &m(1));
    assert_eq!(what(&e), ["shield_armed", "shield_down", "shield_up"]);
    assert_eq!(
        e.netops.last().unwrap(),
        &(
            "netops_hold".to_string(),
            json!({"tag": tag, "immune": true})
        )
    );
    // the boss killed: released (restore + unwatch)
    r.claim(&e, "502EF696/1/35");
    r.wiped(&mut e, &m(1), "502EF696/1/35");
    r.tick(&mut e, &m(1));
    assert_eq!(what(&e).last().map(String::as_str), Some("shield_released"));
    assert!(e.netops.iter().any(|x| x.0 == "netops_unwatch"));
    assert!(e
        .netops
        .iter()
        .any(|x| x.0 == "netops_release" && x.1 == json!({"tag": tag, "restore": true})));
    assert!(!e
        .netops
        .iter()
        .any(|x| x.0 == "netops_set" && x.1["tag"] != "raid:shield:stagger"));
}

#[test]
fn clones_on_health_then_kill_then_restart() {
    let mut r = Raid::new(spec(), cfg(), LaunchBook::default(), "moon_portal_2");
    let mut e = Env {
        now: 100.0,
        ..Env::default()
    };
    r.boss_rows(&e, Some(1));
    r.tick(&mut e, &m(1)); // armed
    e.now = 101.0;
    r.tick(&mut e, &m(1)); // the health watch asked, not crossed
    assert_eq!(e.netops[0].0, "netops_watch");
    assert_eq!(e.netops[0].1["thresholds"], json!([0.5]));
    // a non-local death is not the boss at 50 %; the crossing is
    r.netops_event(
        &mut e,
        &json!({"tag": "raid:health:phogoth:1", "kind": "death", "local": false}),
    );
    r.netops_event(&mut e, &json!({"tag": "raid:health:phogoth:1", "kind": "health", "fraction": 0.49, "crossed": 0.5}));
    e.now = 102.0;
    r.tick(&mut e, &m(1));
    assert_eq!(what(&e), ["health_watch", "health_not_local", "health_due"]);
    // the window passes: kill_then_restart = the restart booked, then one netops_kill per member
    e.now = 193.0;
    r.tick(&mut e, &m(1));
    let kills = e.netops.iter().filter(|x| x.0 == "netops_kill").count();
    assert_eq!(kills, 2);
    assert!(e
        .logs
        .iter()
        .any(|(n, f)| n == "raid_restart" && f["by"] == "clones:kill_then_restart"));
    assert!(e.logs.iter().any(|(n, f)| n == "raid_clones"
        && f["what"] == "wipe_action"
        && f["action"] == "kill_then_restart"));
}

#[test]
fn without_raid_netops_the_health_trigger_falls_back_to_the_timer() {
    let mut r = Raid::new(
        spec(),
        RaidCfg::default(),
        LaunchBook::default(),
        "moon_portal_2",
    );
    let mut e = Env {
        now: 100.0,
        ..Env::default()
    };
    r.boss_rows(&e, Some(1));
    r.tick(&mut e, &m(1));
    e.now = 160.0;
    r.tick(&mut e, &m(1));
    assert!(e.netops.is_empty());
    assert!(e
        .logs
        .iter()
        .any(|(n, f)| n == "raid_clones" && f["what"] == "spawn"));
}
