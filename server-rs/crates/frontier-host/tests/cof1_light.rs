//! COF1 (prod 2026-10-29 18:50Z, CHAMBER OF FLIES; notes/NOTES_COF1.md): the beacon layer over the shipped moon beacons
//! (server/instances/moon_beacons.json: raid_light = the box trigger into the light in act_moon_m6_reactor bubble 7,
//! raid_abyss_exit = the abyss's stranded rescue below z -920 with a respawn in place), three raiders in one instance.
//! * COF1-1: a fling that carries the body through the light's box between two prompt-poll reads fires the trigger (the
//!   straight path between the reads crosses the box); a read inside fires as before; walking short of the light, a gap longer
//!   than crossing_max_s, or a box with `"crossing": false` fire nothing;
//! * COF1-3: a read in the box that a gate refuses is logged with the link's last reads (`trigger_gated`), and a stranded rescue
//!   logs every member's state and last reads (`stranded_trace`);
//! * COF1-2: a revive-only raider's body below the map while every teammate is down (dead, or below the map too) is handed to
//!   darkness as the fireteam's wipe (bus FELL_OUT) instead of the respawn in place of the faller alone; with a teammate up, or
//!   once the wipe did not come, the respawn in place stays.

use std::collections::HashMap;
use std::path::PathBuf;

use frontier_host::beacon::spots::load_world_beacons;
use frontier_host::beacon::spots::Spots;
use frontier_host::beacon::{
    BeaconCfg, BeaconEnv, Beacons, FleetRes, IxPlan, Job, LinkView, Order, Read, Req,
};
use frontier_host::raid::Pending;
use serde_json::{json, Value as J};

const SC: &str = "act_moon_m6_reactor";
/// the abyss start (raid_abyss_exit's spot)
const START: [f64; 3] = [-2.84, 268.61, -874.68];
/// prod's good run: the read the trigger fired on (18:38:56Z)
const INSIDE: [f64; 3] = [-1.68, 355.33, -869.58];

#[derive(Default)]
struct Env {
    now: f64,
    links: HashMap<u64, LinkView>,
    pending: Vec<(u64, Req)>,
    jobs: Vec<Job>,
    logs: Vec<(String, J)>,
    orders: Vec<(u64, Order)>,
    fell: Vec<u64>,
    /// darkness is there (the host: the feature that marked revive_only); off = the env's default (no hand-off)
    darkness: bool,
}

impl BeaconEnv for Env {
    fn now(&self) -> f64 {
        self.now
    }
    fn wall(&self) -> f64 {
        self.now
    }
    fn view(&self, link: u64) -> Option<LinkView> {
        self.links.get(&link).cloned()
    }
    fn send(&mut self, _: u64, _: J) -> usize {
        1
    }
    fn notice(&mut self, _: u64, _: &str, _: &str, _: &str, _: f64) -> usize {
        1
    }
    fn where_req(&mut self, link: u64, _: &str, req: Req, _: f64) -> bool {
        self.pending.push((link, req));
        true
    }
    fn later(&mut self, _: f64, job: Job) {
        self.jobs.push(job);
    }
    fn fleet_enter(&mut self, _: u64, _: &str) -> FleetRes {
        FleetRes::default()
    }
    fn fleet_leave(&mut self, _: u64, _: bool) -> FleetRes {
        FleetRes::default()
    }
    fn fireteam_accounts(&self, _: u64) -> Option<Vec<i64>> {
        Some(self.links.values().filter_map(|v| v.account).collect())
    }
    fn entry_row(&self, _: &str) -> Option<i64> {
        None
    }
    fn order_transfer(&mut self, link: u64, o: Order) -> Option<Vec<J>> {
        let n = o.targets.len().max(1);
        self.orders.push((link, o));
        Some(vec![json!(1); n])
    }
    fn chain(&mut self, _: i64, _: i64, _: f64, _: &str, _: &str) {}
    fn host_cmd(&mut self, _: i64, _: &str, _: &[String], _: &str) {}
    fn script_beat(&mut self, _: u64, _: &str) {}
    fn return_solo(&mut self, _: u64, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn record_gateway(&mut self, _: &str, _: i64, _: [f64; 3]) {}
    fn place_player(&mut self, _: u64, _: [f64; 3], _: &str, _: i64) {}
    fn enter_hooks(&mut self, _: &str, _: &[(i64, Option<i64>)]) {}
    fn chained(&mut self, _: i64) {}
    fn put_launch(&mut self, _: i64, _: Pending) {}
    fn xuid(&self, link: u64) -> Option<String> {
        self.view(link)?.player
    }
    fn fell_out(&mut self, link: u64, _why: &str) -> bool {
        if !self.darkness {
            return false;
        }
        self.fell.push(link);
        true
    }
    fn log(&mut self, note: &str, fields: J) {
        if note != "link" {
            self.logs.push((note.to_string(), fields));
        }
    }
}

impl Env {
    fn notes(&self, n: &str) -> Vec<J> {
        self.logs
            .iter()
            .filter(|(k, _)| k == n)
            .map(|(_, v)| v.clone())
            .collect()
    }
}

struct Run {
    core: Beacons,
    env: Env,
}

const LINKS: [u64; 3] = [1, 2, 3];

impl Run {
    fn new(revive_only: bool, darkness: bool) -> Run {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let w = base.join("../../../server/instances/moon_beacons.json");
        let spots = Spots {
            radius_m: 3.0,
            warp: load_world_beacons(&w).expect("server/instances/moon_beacons.json"),
            ..Spots::default()
        };
        let raw = json!({"poll_s": 0.4, "stranded_in_place": true, "stranded_s": 10.0, "stranded_again_s": 30.0,
                         "stranded_dead_s": 20.0, "stranded_first_body_s": 60.0, "trigger_rearm_s": 30.0});
        let cfg = BeaconCfg::from_raw(raw.as_object().unwrap());
        let plan = IxPlan {
            patrol: "moon_patrols_1".into(),
            ..IxPlan::default()
        };
        let mut env = Env {
            now: 1000.0,
            darkness,
            ..Env::default()
        };
        for l in LINKS {
            let acc = 700 + l as i64;
            env.links.insert(
                l,
                LinkView {
                    link: l,
                    host_id: 9000,
                    player: Some(format!("0009F100000007{l:02X}")),
                    account: Some(acc),
                    character: Some(acc * 10 + 1),
                    scenario: SC.into(),
                    here: Some(7),
                    ready: true,
                    alive: true,
                    caps: vec!["markers".into(), "prompt".into()],
                    level: Some(20),
                    fleet: true,
                    leader: l == 1,
                    leader_present: Some(true),
                    per_member_orders: true,
                    revive_only,
                    members: LINKS.to_vec(),
                    ..LinkView::default()
                },
            );
        }
        let mut r = Run {
            core: Beacons::new(cfg, spots, plan, None),
            env,
        };
        for l in LINKS {
            r.core.tick(&mut r.env, l);
        }
        r
    }

    /// `link`'s pending poll read answered with `pos` (None = "the player has no object") at `t`, then the next poll asked
    fn read(&mut self, link: u64, t: f64, pos: Option<[f64; 3]>) {
        self.env.now = t;
        let i = self
            .env
            .pending
            .iter()
            .position(|(l, r)| *l == link && matches!(r, Req::Poll { .. }))
            .expect("a pending poll read");
        let (_, req) = self.env.pending.remove(i);
        let rd = Read {
            ok: pos.is_some(),
            pos,
            why: pos.is_none().then(|| "the player has no object".into()),
        };
        self.core.on_reply(&mut self.env, link, req, Some(rd));
        let jobs: Vec<Job> = std::mem::take(&mut self.env.jobs);
        for j in jobs {
            self.core.run(&mut self.env, j);
        }
    }

    fn tick(&mut self, t: f64) {
        self.env.now = t;
        for l in LINKS {
            self.core.tick(&mut self.env, l);
        }
    }

    fn fired(&self) -> Vec<J> {
        self.env
            .notes("trigger")
            .into_iter()
            .filter(|l| l["beacon"] == json!("raid_light"))
            .collect()
    }

    /// the reads of a walk from the start to y_end along the hallway (0.47 s apart, 6.5 m/s)
    fn walk(&mut self, link: u64, t0: f64, y_end: f64) -> f64 {
        let mut t = t0;
        let mut y = START[1];
        while y < y_end {
            self.read(link, t, Some([-2.5, y, -872.0]));
            t += 0.47;
            y += 6.5 * 0.47;
        }
        t
    }
}

#[test]
fn a_read_inside_the_light_fires_as_before() {
    let mut r = Run::new(false, false);
    let t = r.walk(1, 1001.0, 352.0);
    assert!(r.fired().is_empty(), "short of the light: {:?}", r.fired());
    r.read(1, t, Some(INSIDE));
    let f = r.fired();
    assert_eq!(f.len(), 1, "{:?}", r.env.logs);
    assert_eq!(f[0]["ok"], json!(true));
    assert_eq!(f[0]["to_bubble"], json!(8));
    assert_eq!(f[0]["zone"], json!("DC84314B"));
    assert_eq!(f[0]["targets"], json!(3));
    assert!(
        f[0].get("how").is_none(),
        "a read inside: the Python's line, no crossing keys: {}",
        f[0]
    );
    assert_eq!(r.env.orders.len(), 1);
    assert_eq!(r.env.orders[0].1.bubble, 8);
}

#[test]
fn a_fling_through_the_light_between_two_reads_fires() {
    // the read before the light, then the body thrown sideways and down out of the box in one read gap (0.47 s)
    let mut r = Run::new(false, false);
    let t = r.walk(2, 1001.0, 351.0);
    let before = r.core.links[&2].last_read.unwrap().1;
    assert!(before[1] < 352.5);
    r.read(2, t, Some([30.0, 380.0, -1010.0]));
    let f = r.fired();
    assert_eq!(f.len(), 1, "the path crossed the box: {:?}", r.env.logs);
    assert_eq!(f[0]["ok"], json!(true));
    assert_eq!(f[0]["how"], json!("crossed"));
    assert_eq!(f[0]["from_age_s"], json!(0.47));
    assert_eq!(f[0]["targets"], json!(3));
    assert_eq!(r.env.orders[0].1.bubble, 8);

    // straight through and past y 2000 (the far end of the box)
    let mut r = Run::new(false, false);
    let t = r.walk(3, 1001.0, 352.0);
    r.read(3, t, Some([-2.0, 2100.0, -870.0]));
    assert_eq!(r.fired().len(), 1, "{:?}", r.env.logs);
    assert_eq!(r.fired()[0]["how"], json!("crossed"));
}

#[test]
fn no_crossing_without_a_path_through_the_box() {
    // a fall off the side of the hallway short of the light: the path never meets the box
    let mut r = Run::new(false, false);
    let t = r.walk(1, 1001.0, 340.0);
    r.read(1, t, Some([40.0, 345.0, -1100.0]));
    assert!(r.fired().is_empty(), "{:?}", r.fired());

    // a gap longer than crossing_max_s (1 s: a lost read, a transfer) is no crossing
    let mut r = Run::new(false, false);
    let t = r.walk(1, 1001.0, 351.0);
    r.read(1, t + 1.5, Some([-2.0, 2100.0, -870.0]));
    assert!(r.fired().is_empty(), "{:?}", r.fired());

    // "crossing": false keeps the Python's box (a read must land inside)
    let mut r = Run::new(false, false);
    r.core
        .spots
        .warp
        .get_mut("raid_light")
        .unwrap()
        .opts
        .as_mut()
        .unwrap()
        .crossing = false;
    let t = r.walk(1, 1001.0, 351.0);
    r.read(1, t, Some([-2.0, 2100.0, -870.0]));
    assert!(r.fired().is_empty(), "{:?}", r.fired());
}

#[test]
fn a_gated_read_in_the_light_is_logged_with_the_reads() {
    let mut r = Run::new(false, false);
    let t = r.walk(1, 1001.0, 352.0);
    // the link is leaving by a launch (the gate the Python had too)
    r.core.links.get_mut(&1).unwrap().launching = Some(t - 5.0);
    r.read(1, t, Some(INSIDE));
    assert!(r.fired().is_empty());
    let g = r.env.notes("trigger_gated");
    assert_eq!(g.len(), 1, "{:?}", r.env.logs);
    assert_eq!(g[0]["beacon"], json!("raid_light"));
    assert_eq!(g[0]["how"], json!("inside"));
    assert!(
        g[0]["why"]
            .as_str()
            .unwrap()
            .starts_with("launching (5.0 s ago)"),
        "{}",
        g[0]
    );
    let reads = g[0]["reads"].as_array().unwrap();
    assert!(reads.len() >= 20, "{}", g[0]);
    // [age of the answer, the read]: the refused read is the last one
    assert_eq!(
        reads.last().unwrap(),
        &json!([0.0, [-1.68, 355.33, -869.58]]),
        "{}",
        g[0]
    );
    // capped per link
    for k in 0..30 {
        r.read(1, t + 0.47 * (k + 1) as f64, Some(INSIDE));
    }
    assert_eq!(r.env.notes("trigger_gated").len(), 20);
}

/// every member reads the start a few times (a body seen), then member `l` falls: reads below z -920 for `fall_s`
fn fall(r: &mut Run, l: u64, t0: f64, fall_s: f64) -> f64 {
    let mut t = t0;
    while t < t0 + fall_s {
        r.read(l, t, Some([-2.0, 300.0, -925.0 - (t - t0) * 20.0]));
        r.tick(t);
        t += 0.47;
    }
    t
}

fn start(r: &mut Run) -> f64 {
    let mut t = 1001.0;
    for _ in 0..4 {
        for l in LINKS {
            r.read(l, t, Some(START));
        }
        t += 0.47;
    }
    t
}

#[test]
fn the_fireteam_down_and_the_last_body_below_the_map_is_a_wipe_for_darkness() {
    // prod 18:51Z: two raiders dead in the abyss (revive only), the third's body falling out of the map
    let mut r = Run::new(true, true);
    let t = start(&mut r);
    r.env.now = t;
    r.core.death_seen(&mut r.env, 2, &[], &[750]);
    r.core.death_seen(&mut r.env, 3, &[], &[750]);
    let t = fall(&mut r, 1, t, 11.0);
    let st: Vec<J> = r.env.notes("stranded");
    assert_eq!(st.len(), 1, "{:?}", r.env.logs);
    assert_eq!(st[0]["mode"], json!("wipe"), "{}", st[0]);
    assert_eq!(st[0]["fell"], json!([7011]));
    assert_eq!(st[0]["dead"], json!([7021, 7031]));
    assert_eq!(
        r.env.fell,
        vec![1],
        "the faller goes to darkness as a death"
    );
    assert!(
        r.env.orders.is_empty(),
        "no respawn in place of the faller alone: {:?}",
        r.env.orders.len()
    );
    let tr = r.env.notes("stranded_trace");
    assert_eq!(tr.len(), 1);
    let ms = tr[0]["members"].as_array().unwrap();
    assert_eq!(ms.len(), 3);
    assert_eq!(ms[0]["character_id"], json!(7011));
    assert!(ms[0]["nobody_why"]
        .as_str()
        .unwrap()
        .starts_with("below z -920"));
    assert!(
        ms[1]["dead_s"].as_f64().is_some() && ms[2]["dead_s"].as_f64().is_some(),
        "{}",
        tr[0]
    );
    assert!(ms[0]["reads"].as_array().unwrap().len() >= 20);
    // the dead stay for darkness's wipe (no stranded order for them either)
    let t = fall(&mut r, 1, t, 5.0);
    assert_eq!(r.env.notes("stranded").len(), 1);
    // no wipe came (darkness disagreed): 30 s later the faller's rescue is the respawn in place
    fall(&mut r, 1, t, 30.0);
    let st = r.env.notes("stranded");
    assert_eq!(st.len(), 2, "{st:?}");
    assert_eq!(st[1]["mode"], json!("in_place"), "{}", st[1]);
    assert_eq!(r.env.orders.len(), 1);
    assert_eq!(r.env.orders[0].0, 1);
}

#[test]
fn everyone_below_the_map_goes_to_darkness_at_once() {
    let mut r = Run::new(true, true);
    let mut t = start(&mut r);
    let t0 = t;
    while t < t0 + 11.0 {
        for l in LINKS {
            r.read(l, t, Some([-2.0, 300.0, -925.0 - (t - t0) * 20.0]));
        }
        r.tick(t);
        t += 0.47;
    }
    let st = r.env.notes("stranded");
    assert_eq!(st.len(), 1, "one wipe for the fireteam: {st:?}");
    assert_eq!(st[0]["mode"], json!("wipe"));
    let mut fell = r.env.fell.clone();
    fell.sort();
    assert_eq!(fell, vec![1, 2, 3]);
    assert!(r.env.orders.is_empty());
}

#[test]
fn with_a_teammate_up_the_faller_respawns_in_place_as_before() {
    let mut r = Run::new(true, true);
    let t = start(&mut r);
    r.env.now = t;
    r.core.death_seen(&mut r.env, 2, &[], &[750]);
    // member 3 alive at the start: the faller is rescued alone (it can revive member 2)
    let mut t2 = t;
    let mut tt = t;
    while tt < t + 11.0 {
        r.read(3, t2, Some(START));
        t2 += 0.47;
        tt = fall(&mut r, 1, tt, 0.47);
    }
    let st = r.env.notes("stranded");
    assert_eq!(st.len(), 1, "{st:?}");
    assert_eq!(st[0]["mode"], json!("in_place"), "{}", st[0]);
    assert!(r.env.fell.is_empty());
    assert_eq!(r.env.orders.len(), 1);
}

#[test]
fn without_revive_only_or_darkness_nothing_changes() {
    // not revive-only (no raid rule): the faller's respawn in place, the dead get theirs by stranded_dead_s as before
    let mut r = Run::new(false, true);
    let t = start(&mut r);
    r.env.now = t;
    r.core.death_seen(&mut r.env, 2, &[], &[750]);
    r.core.death_seen(&mut r.env, 3, &[], &[750]);
    fall(&mut r, 1, t, 11.0);
    let st = r.env.notes("stranded");
    assert!(
        !st.is_empty() && st.iter().all(|s| s["mode"] == json!("in_place")),
        "{st:?}"
    );
    assert!(r.env.fell.is_empty());
    // revive-only but no darkness to hand it to (the env refuses): the respawn in place
    let mut r = Run::new(true, false);
    let t = start(&mut r);
    r.env.now = t;
    r.core.death_seen(&mut r.env, 2, &[], &[750]);
    r.core.death_seen(&mut r.env, 3, &[], &[750]);
    fall(&mut r, 1, t, 11.0);
    let st = r.env.notes("stranded");
    assert_eq!(st.len(), 1, "{st:?}");
    assert_eq!(st[0]["mode"], json!("in_place"));
}
