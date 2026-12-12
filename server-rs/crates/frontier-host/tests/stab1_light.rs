//! STAB1-L (prod 2026-11-01/02, THE LIGHT lockout; research/playtest/pt_20261102/PLAN_STAB1.md S1, NOTES_STAB1_L.md): a positional
//! trigger's re-arm (`trigger_rearm_s`, 30 s) is kept per instance, as the Python's `xdr_triggered` on `engine.instance`. The Rust
//! layer kept it per host id for the life of the process and compared it with each instance's own clock (its age), so a fire at
//! instance age T blocked the same host's later instances until each was T + 30 s old (the players waited in the light, the fire
//! came at the first moment allowed, and T climbed every run).
//!
//! Real host (the shell's notice port with a real NoticeHub, a notice client answering `where`, the HostService with the beacon
//! layer), a box trigger on the fixture patrol's bubble 7 (raid_light's form): the console fires it in instance A, leaves, opens
//! instance B with the same host id, and its first read inside B's box fires again (before: refused for ~30 s, no line).

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use frontier_host::{AccountLookup, AccountOwner, Collect, HostDeps, HostService};
use frontier_shell::notice_hub::NoticeHub;
use frontier_shell::{config, Core, Server, Services};
use serde_json::{json, Value as J};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

fn xuid(acc: i64) -> String {
    format!("0009F100{:08X}", acc)
}

struct Book;
impl AccountLookup for Book {
    fn account_id(&self, p: &[u8]) -> Option<i64> {
        (p.len() == 36 && p[..4] == [0, 9, 0xF1, 0])
            .then(|| i64::from(u32::from_be_bytes(p[4..8].try_into().unwrap())))
    }
    fn owner(&self, a: i64) -> Option<AccountOwner> {
        let x = xuid(a);
        Some(AccountOwner {
            platform_id: frontier_host::service::xuid_platform_id(&x, 36)?,
            xuid: x,
            characters: vec![a * 10 + 1],
        })
    }
}

/// What the console answers to `where`.
type Body = Arc<Mutex<Option<[f64; 3]>>>;

async fn console_notice(port: u16, player: &str, body: Body) -> Arc<Mutex<u32>> {
    let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (rd, mut wr) = s.into_split();
    let hello = json!({"hello": {"player": player, "caps": ["markers", "prompt"]}});
    wr.write_all(format!("SRX1 XUID {player}\n{hello}\n").as_bytes())
        .await
        .unwrap();
    let asked = Arc::new(Mutex::new(0u32));
    let n = asked.clone();
    tokio::spawn(async move {
        let mut rd = BufReader::new(rd);
        loop {
            let mut l = String::new();
            match rd.read_line(&mut l).await {
                Ok(k) if k > 0 => {}
                _ => return,
            }
            let Ok(v) = serde_json::from_str::<J>(&l) else {
                continue;
            };
            if v["type"] != "where" {
                continue;
            }
            *n.lock().unwrap() += 1;
            let pos = *body.lock().unwrap();
            let reply = match pos {
                Some(p) => {
                    json!({"reply": "where", "req": v["req"], "ok": true, "x": p[0], "y": p[1], "z": p[2]})
                }
                None => {
                    json!({"reply": "where", "req": v["req"], "ok": false, "why": "the player has no object"})
                }
            };
            if wr.write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                return;
            }
        }
    });
    asked
}

async fn hub(tag: &str) -> (NoticeHub, Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("frontier-stab1-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rules = dir.join("rules.json");
    std::fs::write(&rules, r#"{"rules": [{"name": "bap-gateway", "handler": "handlers/bap.py:handle", "settings": {}}]}"#).unwrap();
    let cfgf = dir.join("config.json");
    std::fs::write(
        &cfgf,
        r#"{"tcp_port": 0, "sniff_timeout": 0.3, "rules_reload_s": 0}"#,
    )
    .unwrap();
    let args: Vec<String> = [
        "--run-dir", &dir.display().to_string(), "--rules", &rules.display().to_string(), "--config", &cfgf.display().to_string(),
        "--rule-set", r#"bap-gateway.xdr_notice={"host": "127.0.0.1", "port": 0, "identity_from": ["127.0.0.1"]}"#,
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let core = Core::open(config::load(&args, &HashMap::new()).unwrap()).unwrap();
    let hub = NoticeHub::new(
        core.notice.clone(),
        core.settings_rx.clone(),
        core.log.clone(),
    );
    let mut s = Services::stubs(&core.log);
    s.notice = Arc::new(hub.clone());
    let server = Server::start(core, s).await.unwrap();
    (hub, server, dir)
}

/// inside the light's box (below)
const BOX_IN: [f64; 3] = [40.0, 40.0, 5.0];
/// in bubble 7, away from the box
const BOX_AWAY: [f64; 3] = [-60.0, -60.0, 5.0];

fn svc(sink: Arc<Collect>, dir: &std::path::Path) -> Arc<HostService> {
    // raid_light's form (moon_beacons.json: a box trigger, no prompt, a fireteam transfer in the same instance) on the fixture
    // patrol's bubble 7 (cosmo_patrols_1 stands in for act_moon_m6_reactor)
    let world = dir.join("world_beacons.json");
    std::fs::write(
        &world,
        json!({"beacons": [{"id": "stab1_light", "kind": "entry", "scenario": "cosmo_patrols_1", "bubble": 7,
            "pos": [40.0, 30.0, 5.0], "trigger": {"x": [30.0, 50.0], "y": [32.0, 2000.0], "z": [-10.0, 20.0]},
            "label": "THE LIGHT", "prompt": "THE LIGHT", "notice": "", "marker": false,
            "to": {"bubble": 8, "zone": "DC84314B"}}]})
        .to_string(),
    )
    .unwrap();
    let ib = json!({"raid": false, "world_beacons_file": world.display().to_string(), "world_consoles": ["*"],
                    "poll_s": 0.1, "trigger_rearm_s": 30.0});
    let extra = json!({
        "ah_bubble_protocol": "bt2", "ah_spawn_delay": 0.05, "ah_shared_instance": true,
        "xdr_handlers_early": ["instance_x360.py", "instance_fireteam_x360.py"],
        "xdr_handlers": ["instance_beacon_x360.py"],
        "xdr_fireteam_instance": {"stagger_s": 1.0},
        "xdr_instance": {"patrol": "no_patrol_here"},
        "xdr_instance_beacon": ib,
    });
    let h = HostService::new(HostDeps {
        settings: fixture_settings(extra),
        base: crate_dir(),
        sink,
        bus: None,
        accounts: Some(Arc::new(Book)),
        share: None,
        features: Some(frontier_host::features::content_features()),
        placement: frontier_actor::Placement::Current,
        instance_mailbox: 4096,
        log_hex: false,
    })
    .unwrap();
    Arc::new(h)
}

/// the console in the fixture's patrol (row 40), in bubble 7 -> the instance's host id
async fn enter(s: &HostService, c: &mut Console) -> u64 {
    let m = c.manager_request(40);
    s.on_message(c.dyn_link(), &m);
    let r = c.take();
    let host = u64::from_be_bytes(r[0].body[1..9].try_into().unwrap());
    let j = c.join(host);
    s.on_message(c.dyn_link(), &j);
    until("the join", || c.received() >= 3).await;
    let t = c.transfer(56, -1, 1, 4);
    s.on_message(c.dyn_link(), &t);
    let r = c.refresh(7);
    s.on_message(c.dyn_link(), &r);
    host
}

fn note(sink: &Collect, n: &str) -> Vec<J> {
    sink.notes(n)
        .into_iter()
        .map(|(_, l)| {
            J::Object(
                l.fields
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.clone()))
                    .collect(),
            )
        })
        .collect()
}

fn fires(sink: &Collect) -> Vec<J> {
    note(sink, "instance_beacon_trigger")
        .into_iter()
        .filter(|l| l["beacon"] == json!("stab1_light") && l["ok"] == json!(true))
        .collect()
}

async fn wait_reads(asked: &Arc<Mutex<u32>>, n: u32) {
    let from = *asked.lock().unwrap();
    for _ in 0..400 {
        if *asked.lock().unwrap() >= from + n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the poll stopped asking `where`");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_instance_of_the_same_host_fires_the_light_at_once() {
    let (hub, server, dir) = hub("light").await;
    let port = server.notice.as_ref().unwrap().port();
    let sink = Arc::new(Collect::default());
    let s = svc(sink.clone(), &dir);
    s.beacons
        .as_ref()
        .expect("the beacon layer")
        .set_hub(hub.clone());
    let me = xuid(311);
    let body: Body = Arc::new(Mutex::new(Some(BOX_AWAY)));
    let asked = console_notice(port, &me, body.clone()).await;
    for _ in 0..300 {
        if !hub.caps(&me).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // instance A: reads away from the light, then into it -> the fire
    let mut a = Console::new(31, 31, 311, Some(&me));
    let host_a = enter(&s, &mut a).await;
    wait_reads(&asked, 3).await;
    assert!(
        fires(&sink).is_empty(),
        "{:?}",
        note(&sink, "instance_beacon_trigger")
    );
    *body.lock().unwrap() = Some(BOX_IN);
    until("the fire in instance A", || !fires(&sink).is_empty()).await;
    assert_eq!(fires(&sink).len(), 1);
    // the console leaves A (the fireteam's wipe / a reset / a relaunch) and opens instance B: a new host link, the same host id
    *body.lock().unwrap() = Some(BOX_AWAY);
    let l = a.leave();
    s.on_message(a.dyn_link(), &l);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut b = Console::new(32, 31, 311, Some(&me));
    let host_b = enter(&s, &mut b).await;
    assert_eq!(
        host_a, host_b,
        "the same console's next instance has the same host id"
    );
    wait_reads(&asked, 3).await;
    // into B's light inside its first seconds: it fires (before STAB1: refused until B was as old as A at its fire + 30 s)
    *body.lock().unwrap() = Some(BOX_IN);
    for _ in 0..300 {
        if fires(&sink).len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        fires(&sink).len(),
        2,
        "the light fires again in the new instance: triggers {:?} gated {:?}",
        note(&sink, "instance_beacon_trigger"),
        note(&sink, "instance_beacon_trigger_gated")
    );
    // A's actor ended with its last member: its marks went with its feature (Drop -> instance_gone); B's fire is the one left
    let layer = s.beacons.as_ref().unwrap();
    let mut marks = Default::default();
    for _ in 0..400 {
        marks = layer.core.lock().unwrap().marked_instances();
        if marks.len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(marks.iter().next().unwrap().0, host_b);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- the core over the shipped beacon files (cof1_light.rs's harness): instances as LinkView::instance + a clock per instance ----

mod core {
    use std::collections::HashMap;
    use std::path::PathBuf;

    use frontier_host::beacon::spots::{load_beacons, load_world_beacons, Spots};
    use frontier_host::beacon::{
        BeaconCfg, BeaconEnv, Beacons, FleetRes, IxPlan, Job, LinkView, Order, Read, Req,
    };
    use frontier_host::raid::Pending;
    use serde_json::{json, Value as J};

    pub const SC: &str = "act_moon_m6_reactor";
    /// the abyss start (raid_abyss_exit's spot)
    pub const START: [f64; 3] = [-2.84, 268.61, -874.68];
    /// prod's good run: the read the trigger fired on (2026-10-29 18:38:56Z)
    pub const INSIDE: [f64; 3] = [-1.68, 355.33, -869.58];
    pub const HOST: u64 = 0x0300_F5A3_52CF_1224;

    #[derive(Default)]
    pub struct Env {
        /// the instance's clock (its age: the actor's base is its first input)
        pub now: f64,
        /// the process clock = now + this; None = the instance clock (what the layer compared before STAB1-L)
        pub mono_off: Option<f64>,
        pub links: HashMap<u64, LinkView>,
        pub pending: Vec<(u64, Req)>,
        pub jobs: Vec<Job>,
        pub logs: Vec<(String, J)>,
        pub sends: Vec<(u64, J)>,
        pub orders: Vec<(u64, Order)>,
        pub cmds: Vec<(i64, String)>,
    }

    impl BeaconEnv for Env {
        fn now(&self) -> f64 {
            self.now
        }
        fn wall(&self) -> f64 {
            self.now
        }
        fn mono(&self) -> f64 {
            self.now + self.mono_off.unwrap_or(0.0)
        }
        fn view(&self, link: u64) -> Option<LinkView> {
            self.links.get(&link).cloned()
        }
        fn send(&mut self, l: u64, m: J) -> usize {
            self.sends.push((l, m));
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
        fn host_cmd(&mut self, c: i64, cmd: &str, _: &[String], _: &str) {
            self.cmds.push((c, cmd.into()));
        }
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
        fn log(&mut self, note: &str, fields: J) {
            if note != "link" {
                self.logs.push((note.to_string(), fields));
            }
        }
    }

    impl Env {
        pub fn notes(&self, n: &str) -> Vec<J> {
            self.logs
                .iter()
                .filter(|(k, _)| k == n)
                .map(|(_, v)| v.clone())
                .collect()
        }
    }

    pub struct Run {
        pub core: Beacons,
        pub env: Env,
        pub links: Vec<u64>,
        pub tmpl: LinkView,
    }

    pub fn base() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../server/instances")
    }

    pub fn cfg(extra: J) -> BeaconCfg {
        let mut raw = json!({"poll_s": 0.4, "stranded_in_place": true, "stranded_s": 10.0, "stranded_again_s": 30.0,
                             "stranded_dead_s": 20.0, "stranded_first_body_s": 60.0, "trigger_rearm_s": 30.0,
                             "world_consoles": ["*"]});
        for (k, v) in extra.as_object().unwrap() {
            raw[k] = v.clone();
        }
        BeaconCfg::from_raw(raw.as_object().unwrap())
    }

    impl Run {
        /// the moon's world beacons (raid_light, the Hellmouth's death trigger); `patrol` = the plan's patrol scenario
        pub fn moon(patrol: &str, solo: bool) -> Run {
            let spots = Spots {
                radius_m: 3.0,
                warp: load_world_beacons(&base().join("moon_beacons.json")).unwrap(),
                ..Spots::default()
            };
            let plan = IxPlan {
                patrol: patrol.into(),
                ..IxPlan::default()
            };
            let tmpl = LinkView {
                host_id: HOST,
                scenario: SC.into(),
                here: Some(7),
                ready: true,
                alive: true,
                caps: vec!["markers".into(), "prompt".into()],
                level: Some(20),
                fleet: true,
                leader_present: Some(true),
                per_member_orders: true,
                solo,
                ..LinkView::default()
            };
            Run {
                core: Beacons::new(cfg(json!({})), spots, plan, None),
                env: Env::default(),
                links: Vec::new(),
                tmpl,
            }
        }

        /// the Wall's beacons (wall_beacons.json: the `once` objective wall_gate in bubble 3)
        pub fn wall() -> Run {
            let spots = load_beacons(&base().join("wall_beacons.json")).unwrap();
            let sc = "act_cosmo_m0_highway@wall";
            let plan = IxPlan {
                patrol: "cosmo_patrols_1".into(),
                own_sections: [sc.to_string()].into(),
                ..IxPlan::default()
            };
            let tmpl = LinkView {
                host_id: HOST,
                scenario: sc.into(),
                here: Some(3),
                ready: true,
                alive: true,
                caps: vec!["markers".into(), "prompt".into()],
                level: Some(20),
                fleet: true,
                leader_present: Some(true),
                per_member_orders: true,
                fired: vec!["wall_s2_shown".into()],
                ..LinkView::default()
            };
            Run {
                core: Beacons::new(cfg(json!({})), spots, plan, None),
                env: Env::default(),
                links: Vec::new(),
                tmpl,
            }
        }

        /// a new instance (`serial`, the same host id) with these member links, its clock starting at `t`: the previous instance's
        /// links leave first (the console's host link closes), as on the live host
        pub fn instance(&mut self, serial: u64, links: &[u64], t: f64) {
            self.env.now = t;
            for l in std::mem::take(&mut self.links) {
                self.env.links.remove(&l);
                self.core.link_gone(&self.env, l);
                self.env.pending.retain(|(x, _)| *x != l);
            }
            for (i, l) in links.iter().enumerate() {
                // the same consoles again (players / accounts by position), new host links
                let acc = 700 + i as i64 + 1;
                let mut v = self.tmpl.clone();
                v.link = *l;
                v.instance = serial;
                v.player = Some(format!("0009F100000007{:02X}", i + 1));
                v.account = Some(acc);
                v.character = Some(acc * 10 + 1);
                v.leader = i == 0;
                v.members = links.to_vec();
                self.env.links.insert(*l, v);
            }
            self.links = links.to_vec();
            for l in links {
                self.core.tick(&mut self.env, *l);
            }
        }

        /// `link`'s pending poll read answered with `pos` at `t`
        pub fn read(&mut self, link: u64, t: f64, pos: Option<[f64; 3]>) {
            self.env.now = t;
            let i = self
                .env
                .pending
                .iter()
                .position(|(l, r)| *l == link && matches!(r, Req::Poll { .. }))
                .expect("a pending poll read");
            let (_, req) = self.env.pending.remove(i);
            self.answer(link, req, pos);
        }

        pub fn answer(&mut self, link: u64, req: Req, pos: Option<[f64; 3]>) {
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

        pub fn fired(&self) -> Vec<J> {
            self.env
                .notes("trigger")
                .into_iter()
                .filter(|l| l["beacon"] == json!("raid_light") && l["ok"] == json!(true))
                .collect()
        }

        pub fn rearm(&self) -> Vec<J> {
            self.env
                .notes("trigger_gated")
                .into_iter()
                .filter(|l| l["why"] == json!("rearm"))
                .collect()
        }

        /// the walk from the abyss start into the light (reads 0.47 s apart, 6.5 m/s); -> the time of the read inside
        pub fn walk_in(&mut self, link: u64, t0: f64) -> f64 {
            let mut t = t0;
            let mut y = START[1];
            while y < 352.0 {
                self.read(link, t, Some([-2.5, y, -872.0]));
                t += 0.47;
                y += 6.5 * 0.47;
            }
            self.read(link, t, Some(INSIDE));
            t
        }
    }
}

use core::{Run, HOST, INSIDE};

#[test]
fn a_fire_at_age_300_leaves_a_new_instance_of_the_host_free_at_age_50() {
    // instance A: the light fires at A's age ~300 s (a player's runs fired at 91 .. 453 s)
    let mut r = Run::moon("moon_patrols_1", false);
    r.instance(1, &[1, 2, 3], 280.0);
    let t = r.walk_in(1, 285.0);
    assert!(t > 295.0, "{t}");
    assert_eq!(r.fired().len(), 1, "{:?}", r.env.logs);
    assert_eq!(r.fired()[0]["targets"], json!(3));
    // instance B: a reset / relaunch, the same host id, its clock from 0; the walk into the light at B's age ~50 s
    r.instance(2, &[4, 5, 6], 40.0);
    let t = r.walk_in(4, 41.0);
    assert!(t < 55.0, "{t}");
    let f = r.fired();
    assert_eq!(
        f.len(),
        2,
        "B's light fires (before STAB1-L: refused until B's age 330): {:?}",
        r.env.logs
    );
    assert_eq!(f[1]["character_id"], json!(7011));
    assert!(r.rearm().is_empty(), "{:?}", r.rearm());
    assert_eq!(r.env.orders.len(), 2);
}

#[test]
fn the_host_id_alone_was_the_lockout() {
    // the same two instances keyed as before STAB1-L (no instance serial: the host id alone): B's read inside is refused, now
    // with a `trigger_gated` why "rearm" line carrying the ages (the old code wrote no line)
    let mut r = Run::moon("moon_patrols_1", false);
    r.instance(0, &[1, 2, 3], 280.0);
    let t_a = r.walk_in(1, 285.0);
    assert_eq!(r.fired().len(), 1);
    r.instance(0, &[4, 5, 6], 40.0);
    let t = r.walk_in(4, 41.0);
    assert_eq!(r.fired().len(), 1, "{:?}", r.env.logs);
    let g = r.rearm();
    assert_eq!(g.len(), 1, "{:?}", r.env.logs);
    assert_eq!(g[0]["beacon"], json!("raid_light"));
    assert_eq!(g[0]["how"], json!("inside"));
    assert_eq!(g[0]["gate"], J::Null);
    assert_eq!(g[0]["age_s"], json!((t * 100.0).round() / 100.0));
    assert_eq!(g[0]["fired_age_s"], json!((t_a * 100.0).round() / 100.0));
    assert_eq!(g[0]["holder"], json!(format!("{HOST:016X}")));
    assert_eq!(g[0]["instance"], json!(0));
    assert_eq!(g[0]["rearm_s"], json!(30.0));
}

#[test]
fn inside_one_instance_the_rearm_still_holds_30_s() {
    let mut r = Run::moon("moon_patrols_1", false);
    r.instance(1, &[1, 2, 3], 100.0);
    let t = r.walk_in(1, 101.0);
    assert_eq!(r.fired().len(), 1);
    // member 2 (a target of the fire: its arrival watch) reads inside 1 s later: refused by the watch first -> the rearm line with
    // the gate
    r.read(2, t + 1.0, Some(INSIDE));
    let g = r.rearm();
    assert_eq!(g.len(), 1, "{:?}", r.env.logs);
    assert!(
        g[0]["gate"].as_str().unwrap().starts_with("warp_pending"),
        "{}",
        g[0]
    );
    assert!(
        r.env
            .notes("trigger_gated")
            .iter()
            .all(|l| l["why"] == json!("rearm")),
        "within the re-arm no COF1 gate line: {:?}",
        r.env.notes("trigger_gated")
    );
    // its watch over (the arrival placed), 10 s after the fire: the re-arm refuses, no fire
    r.core.links.get_mut(&2).unwrap().warp_pending = None;
    r.read(2, t + 10.0, Some(INSIDE));
    assert_eq!(r.fired().len(), 1, "{:?}", r.env.logs);
    let g = r.rearm();
    assert_eq!(g.len(), 2);
    assert_eq!(g[1]["gate"], J::Null);
    assert_eq!(g[1]["since_fire_s"], json!(10.0));
    assert_eq!(g[1]["instance"], json!(1));
    // capped per link (REARM_LOG_CAP 4)
    for k in 0..10 {
        r.read(2, t + 11.0 + k as f64, Some(INSIDE));
    }
    assert_eq!(r.rearm().len(), 4);
    assert_eq!(r.fired().len(), 1);
    // past trigger_rearm_s: fires again (once per instance, re-armed after 30 s: unchanged)
    r.read(2, t + 31.0, Some(INSIDE));
    assert_eq!(r.fired().len(), 2, "{:?}", r.env.logs);
}

#[test]
fn a_solo_link_keeps_its_own_rearm_per_instance() {
    let mut r = Run::moon("moon_patrols_1", true);
    r.instance(1, &[1], 280.0);
    let t = r.walk_in(1, 285.0);
    assert_eq!(r.fired().len(), 1);
    // the same solo link inside its own instance 5 s later (its watch over): refused, holder = the link
    r.core.links.get_mut(&1).unwrap().warp_pending = None;
    r.read(1, t + 5.0, Some(INSIDE));
    assert_eq!(r.fired().len(), 1);
    let g = r.rearm();
    assert_eq!(g.len(), 1, "{:?}", r.env.logs);
    assert_eq!(g[0]["holder"], json!(1));
    // the console's next instance: a new link, at age 50 -> fires
    r.instance(2, &[7], 40.0);
    r.walk_in(7, 41.0);
    assert_eq!(r.fired().len(), 2, "{:?}", r.env.logs);
}

#[test]
fn an_instance_gone_drops_its_marks() {
    let mut r = Run::moon("moon_patrols_1", false);
    r.instance(1, &[1, 2, 3], 100.0);
    r.walk_in(1, 101.0);
    r.instance(2, &[4, 5, 6], 10.0);
    r.walk_in(4, 11.0);
    assert_eq!(r.fired().len(), 2);
    assert_eq!(
        r.core.marked_instances(),
        [(HOST, 1), (HOST, 2)].into_iter().collect()
    );
    r.core.instance_gone(1);
    assert_eq!(r.core.marked_instances(), [(HOST, 2)].into_iter().collect());
    // 0 (an env without serials) is never dropped
    r.core.instance_gone(0);
    assert_eq!(r.core.marked_instances().len(), 1);
}

/// the Wall's gate (wall_beacons.json wall_gate, `once`): a read at the gate shows the prompt, the hold (prompt_done + the fresh read)
/// uses it -> the objective line; -> the prompts sent for it
fn wall_gate_use(r: &mut Run, link: u64, t: f64) -> usize {
    let gate = [409.6, -789.21, 17.59];
    let before = r.prompts(link);
    r.read(link, t, Some(gate));
    let p: Vec<J> = r
        .env
        .sends
        .iter()
        .filter(|(l, m)| {
            *l == link && m["type"] == json!("prompt") && m["text"] == json!("OPEN THE GATE")
        })
        .map(|(_, m)| m.clone())
        .collect();
    if p.len() == before {
        return 0;
    }
    let id = p.last().unwrap()["id"].as_str().unwrap().to_string();
    let player = r.env.links[&link].player.clone().unwrap();
    r.core.prompt_done(&mut r.env, &player, &id);
    let i = r
        .env
        .pending
        .iter()
        .position(|(l, q)| *l == link && matches!(q, frontier_host::beacon::Req::Fresh { .. }))
        .expect("the fresh read");
    let (_, req) = r.env.pending.remove(i);
    r.answer(link, req, Some(gate));
    p.len()
}

impl Run {
    fn prompts(&self, link: u64) -> usize {
        self.env
            .sends
            .iter()
            .filter(|(l, m)| {
                *l == link && m["type"] == json!("prompt") && m["text"] == json!("OPEN THE GATE")
            })
            .count()
    }
    fn objective_ok(&self) -> usize {
        self.env
            .notes("objective")
            .iter()
            .filter(|l| l["ok"] == json!(true) && l["objective"] == json!("wall_gate"))
            .count()
    }
}

#[test]
fn a_once_objective_is_usable_again_in_a_new_instance() {
    let mut r = Run::wall();
    r.instance(1, &[1], 50.0);
    assert!(
        wall_gate_use(&mut r, 1, 51.0) > 0,
        "the gate's prompt: {:?}",
        r.env.logs
    );
    assert_eq!(r.objective_ok(), 1, "{:?}", r.env.logs);
    assert_eq!(r.env.cmds.len(), 1, "the devices command");
    // used: no prompt again in this instance (once)
    let n = r.prompts(1);
    for k in 0..3 {
        r.read(1, 60.0 + k as f64, Some([300.0, -700.0, 0.0]));
        r.read(1, 60.5 + k as f64, Some([409.6, -789.21, 17.59]));
    }
    assert_eq!(r.prompts(1), n, "once per instance");
    // the next Wall run of the same host (a new instance): the gate opens again (before STAB1-L: never again for this host id
    // until the server restarted)
    r.instance(2, &[2], 30.0);
    assert!(
        wall_gate_use(&mut r, 2, 31.0) > 0,
        "the gate's prompt in the new instance: {:?}",
        r.env.logs
    );
    assert_eq!(r.objective_ok(), 2, "{:?}", r.env.logs);
    assert_eq!(r.env.cmds.len(), 2);
}

#[test]
fn a_once_objective_keyed_by_the_host_alone_stayed_used() {
    // the old key (no serial: the host id): the second run's gate shows no prompt
    let mut r = Run::wall();
    r.instance(0, &[1], 50.0);
    assert!(wall_gate_use(&mut r, 1, 51.0) > 0);
    r.instance(0, &[2], 30.0);
    assert_eq!(wall_gate_use(&mut r, 2, 31.0), 0, "{:?}", r.env.logs);
    assert_eq!(r.objective_ok(), 1);
}

/// a placement onto a beacon starts in instance A (`on_place` start: walk_off + its 60 s hold), the console is in instance B
/// (another clock) and walks off: is the walk-off still held?
fn walk_off_held_in_b(mono: bool) -> bool {
    let mut r = Run::moon("moon_patrols_1", false);
    r.env.mono_off = mono.then_some(1000.0);
    r.instance(1, &[1], 500.0);
    let p = r.env.links[&1].player.clone().unwrap();
    r.core.on_place(&r.env, &p, "arrival", "nowhere", "start");
    assert!(r.core.walk_off[&p].contains(&("exit".to_string(), "nowhere".to_string())));
    // B: 120 s later on the process clock, its own clock at 20
    r.instance(2, &[2], 20.0);
    if mono {
        r.env.mono_off = Some(1000.0 + 500.0 + 100.0);
    }
    r.read(2, 20.5, Some(core::START));
    r.core
        .walk_off
        .get(&p)
        .is_some_and(|s| s.contains(&("exit".to_string(), "nowhere".to_string())))
}

#[test]
fn a_walk_off_hold_ends_on_the_process_clock() {
    // the instance clock (before STAB1-L): A's hold (its age 500 + 60) holds B's walk-off for B's first ~540 s
    assert!(walk_off_held_in_b(false));
    // the process clock: the hold ended 60 s after it started
    assert!(!walk_off_held_in_b(true));
}

/// the Hellmouth's death trigger (moon_beacons.json hellmouth_jump, moon_patrols_1 bubble 2): a fall in the pit in instance A,
/// then in instance B a death by the map at B's age = A's fall age while B's body stood far from the pit
fn pit_judged_on_a_stale_fall(mono: bool) -> Vec<J> {
    let mut r = Run::moon("no_patrol_here", false);
    r.tmpl.scenario = "moon_patrols_1".into();
    r.tmpl.here = Some(2);
    // shown without the raid layer / the setting (the launch itself then fails: only the pit judgement is looked at)
    let hj = r.core.spots.warp.get_mut("hellmouth_jump").unwrap();
    hj.requires = None;
    hj.requires_setting = None;
    r.env.mono_off = mono.then_some(1000.0);
    r.instance(1, &[1], 399.5);
    r.read(1, 400.0, Some([0.0, -36.0, -3.0]));
    r.read(1, 400.4, Some([0.0, -36.0, -8.0]));
    r.read(1, 400.8, Some([0.0, -36.0, -8.5]));
    r.instance(2, &[2], 399.5);
    if mono {
        r.env.mono_off = Some(1200.0);
    }
    r.read(2, 400.2, Some([200.0, 200.0, 0.0]));
    r.read(2, 400.6, Some([200.0, 200.0, 0.0]));
    r.env.now = 401.0;
    r.core
        .death_seen(&mut r.env, 2, &[], &[270, 510, 750, 1187, 976]);
    r.env
        .notes("trigger")
        .into_iter()
        .filter(|l| l["how"] == json!("death"))
        .collect()
}

#[test]
fn death_reads_are_judged_on_the_process_clock() {
    // the instance clock (before STAB1-L): instance A's fall at the same age counted as B's fall into the pit
    let old = pit_judged_on_a_stale_fall(false);
    assert_eq!(old.len(), 1, "{old:?}");
    assert_eq!(old[0]["mode"], json!("launch"), "{}", old[0]);
    assert!(old[0]["pit"].is_object(), "{}", old[0]);
    // the process clock: only B's own reads are in the window: not in the pit
    let new = pit_judged_on_a_stale_fall(true);
    assert_eq!(new.len(), 1, "{new:?}");
    assert!(
        new[0]["why"]
            .as_str()
            .unwrap()
            .starts_with("not in the pit"),
        "{}",
        new[0]
    );
}
