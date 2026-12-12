//! Parity of crate::beacon with XeniaDestiny/server/handlers/instance_beacon_x360.py (X1d, NOTES_X1 X1-28): tools/beacon_ref.py drove
//! the REAL Python module over server/tests/test_instance_beacon.py's fakes (tests/data/beacon_ref.json); every step is replayed here
//! through [`Beacons`] with an env that mirrors those fakes, and every output is compared: hub sends (markers sorted by id: the
//! Python's dict order is its file order), notices, `where` requests, fleet calls, chains, transfer orders, returns, placements, the
//! launch book, scheduled delays and log lines (the `link` line is `_beacon_tick`'s, which the reference does not call).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use frontier_host::beacon::spots::{load_beacons, load_world_beacons};
use frontier_host::beacon::{
    BeaconCfg, BeaconEnv, Beacons, FleetRes, IxPlan, Job, LaunchSpecs, LinkView, Order, Read, Req,
};
use frontier_host::raid::{Pending, RaidSpec};
use serde_json::{json, Value as J};

#[derive(Clone)]
struct L {
    view: LinkView,
}

#[derive(Default)]
struct Env {
    now: f64,
    links: BTreeMap<String, L>,
    by_id: HashMap<u64, String>,
    members: HashMap<String, Vec<String>>,
    teams: HashMap<i64, Vec<String>>,
    enter_ok: bool,
    pending: Vec<(u64, Req)>,
    jobs: Vec<Job>,
    rec: BTreeMap<&'static str, Vec<J>>,
    launches: BTreeMap<i64, Pending>,
}

impl Env {
    fn push(&mut self, k: &'static str, v: J) {
        self.rec.entry(k).or_default().push(v);
    }
    fn name(&self, link: u64) -> &str {
        self.by_id.get(&link).map(String::as_str).unwrap_or("?")
    }
    fn player(&self, link: u64) -> String {
        self.links
            .get(self.name(link))
            .and_then(|l| l.view.player.clone())
            .unwrap_or_default()
    }
}

impl BeaconEnv for Env {
    fn now(&self) -> f64 {
        self.now
    }
    fn wall(&self) -> f64 {
        self.now
    }
    fn view(&self, link: u64) -> Option<LinkView> {
        self.links.get(self.name(link)).map(|l| l.view.clone())
    }
    fn send(&mut self, link: u64, msg: J) -> usize {
        let p = self.player(link);
        self.push("sends", json!([p, msg]));
        1
    }
    fn notice(&mut self, link: u64, nid: &str, title: &str, sub: &str, ttl: f64) -> usize {
        let p = self.player(link);
        self.push("notices", json!([p, nid, title, sub, ttl]));
        1
    }
    fn where_req(&mut self, link: u64, player: &str, req: Req, _t: f64) -> bool {
        self.push("requests", json!([player, "where"]));
        self.pending.push((link, req));
        true
    }
    fn later(&mut self, d: f64, job: Job) {
        self.push("sched", json!((d * 10000.0).round() / 10000.0));
        self.jobs.push(job);
    }
    fn fleet_enter(&mut self, link: u64, area: &str) -> FleetRes {
        let p = self.player(link);
        self.push("fleet", json!(["enter", p, area]));
        if !self.enter_ok {
            return FleetRes {
                ok: false,
                why: Some("busy".into()),
                skipped: J::Null,
                ..FleetRes::default()
            };
        }
        let v = self.view(link).unwrap_or_default();
        FleetRes {
            ok: true,
            why: None,
            present: vec![(v.character, v.account)],
            skipped: json!([]),
            returned: 0,
        }
    }
    fn fleet_leave(&mut self, link: u64, as_leader: bool) -> FleetRes {
        let p = self.player(link);
        self.push("fleet", json!(["leave", p, as_leader]));
        FleetRes {
            ok: true,
            returned: 1,
            ..FleetRes::default()
        }
    }
    fn fireteam_accounts(&self, link: u64) -> Option<Vec<i64>> {
        let v = self.view(link)?;
        let a = v.account?;
        Some(match self.teams.get(&a) {
            Some(t) => t
                .iter()
                .filter_map(|n| self.links.get(n).and_then(|l| l.view.account))
                .collect(),
            None => vec![a],
        })
    }
    fn entry_row(&self, _: &str) -> Option<i64> {
        None
    }
    fn order_transfer(&mut self, link: u64, o: Order) -> Option<Vec<J>> {
        let p = self.player(link);
        let mut spec = json!({"bubble": o.bubble, "members": o.members.clone().map_or(json!("self"), |m| json!(m)), "settle": 2.0, "why": o.why});
        if let Some(z) = o.zone {
            spec["zone"] = json!(format!("{z:08X}"));
        }
        self.push("orders", json!([p, spec]));
        Some(vec![json!(self.view(link)?.account)])
    }
    fn chain(&mut self, c: i64, row: i64, s: f64, serial: &str, _: &str) {
        self.push("chains", json!([c, row, s, serial]));
    }
    fn host_cmd(&mut self, _: i64, _: &str, _: &[String], _: &str) {}
    fn script_beat(&mut self, _: u64, _: &str) {}
    fn return_solo(&mut self, _: u64, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn record_gateway(&mut self, _: &str, _: i64, _: [f64; 3]) {}
    fn place_player(&mut self, link: u64, t: [f64; 3], why: &str, b: i64) {
        let p = self.player(link);
        self.push("placed", json!([p, t.to_vec(), why, b]));
    }
    fn enter_hooks(&mut self, _: &str, _: &[(i64, Option<i64>)]) {}
    fn chained(&mut self, _: i64) {}
    fn put_launch(&mut self, c: i64, p: Pending) {
        self.launches.insert(c, p);
    }
    fn xuid(&self, link: u64) -> Option<String> {
        self.view(link)?.player
    }
    fn log(&mut self, note: &str, fields: J) {
        // COF1-3: trigger_gated / stranded_trace are the Rust layer's own diagnostics (no Python line to compare)
        if !matches!(note, "link" | "trigger_gated" | "stranded_trace") {
            self.push("logs", json!([note, fields]));
        }
    }
}

/// Values equal, floats within 1e-6; missing keys = null (the Python passes None where Rust omits nothing).
fn same(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Number(x), J::Number(y)) => {
            (x.as_f64().unwrap_or(0.0) - y.as_f64().unwrap_or(0.0)).abs() < 1e-6
        }
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (J::Object(x), J::Object(y)) => x
            .keys()
            .chain(y.keys())
            .all(|k| same(x.get(k).unwrap_or(&J::Null), y.get(k).unwrap_or(&J::Null))),
        _ => a == b,
    }
}

fn norm(k: &str, v: &J) -> J {
    let mut v = v.clone();
    if k == "sends" {
        if let Some(a) = v.as_array_mut() {
            for s in a {
                if let Some(items) = s
                    .get_mut(1)
                    .and_then(|m| m.get_mut("items"))
                    .and_then(J::as_array_mut)
                {
                    items.sort_by(|x, y| x["id"].as_str().cmp(&y["id"].as_str()));
                }
            }
        }
    }
    v
}

#[test]
fn beacons_match_the_python() {
    replay("beacon_ref");
}

/// Y9: the RAID-DZ / RAID-WF stranded rules with and without darkness's revive-only mark (tools/revive_ref.py: a downed raider in
/// the lens, its revive, a body gone, a fall out of the map)
#[test]
fn revive_only_matches_the_python() {
    replay("revive_ref");
}

fn replay(name: &str) {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let data: J = serde_json::from_str(
        &std::fs::read_to_string(base.join(format!("tests/data/{name}.json"))).unwrap(),
    )
    .unwrap();
    let dir = std::env::temp_dir().join(format!("{name}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let fx = dir.join("beacons.json");
    std::fs::write(&fx, data["fixture"].to_string()).unwrap();
    let mut plan = IxPlan {
        patrol: "cosmo_patrols_1".into(),
        ..IxPlan::default()
    };
    for (id, a) in data["areas"].as_object().unwrap() {
        plan.by_scenario.insert(
            a["scenario"].as_str().unwrap().into(),
            (id.clone(), a["land"].as_i64().unwrap()),
        );
        if let Some(l) = a["min_level"].as_i64() {
            plan.min_level.insert(id.clone(), l);
        }
    }
    for (id, v) in data["inside"].as_object().unwrap() {
        plan.inside.insert(
            id.clone(),
            v.as_array().unwrap().iter().filter_map(J::as_i64).collect(),
        );
    }
    let (mut total, mut equal) = (0, 0);
    let mut diffs: Vec<String> = Vec::new();
    for sc in data["scenarios"].as_array().unwrap() {
        let name = sc["name"].as_str().unwrap();
        let settings = sc["settings"].as_object().unwrap().clone();
        let cfg = BeaconCfg::from_raw(&settings);
        let mut spots = load_beacons(&fx).unwrap();
        for (k, p) in sc["measured"].as_object().unwrap() {
            let pos: Vec<f64> = p
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_f64().unwrap())
                .collect();
            let (kind, area) = k
                .strip_prefix("exit:")
                .map_or(("entry", k.as_str()), |a| ("exit", a));
            let m = if kind == "exit" {
                &mut spots.exit
            } else {
                &mut spots.entry
            };
            m.get_mut(area).unwrap().pos = Some([pos[0], pos[1], pos[2]]);
        }
        let mut launches: Option<Arc<dyn LaunchSpecs>> = None;
        if let Some(w) = settings.get("world_beacons_file").and_then(J::as_str) {
            if !std::path::Path::new(w).exists() {
                return; // a checkout without XeniaDestiny/server beside it
            }
            spots.warp = load_world_beacons(std::path::Path::new(w)).unwrap();
            launches = RaidSpec::load(w, &base)
                .unwrap()
                .map(|r| Arc::new(r) as Arc<dyn LaunchSpecs>);
        }
        let mut core = Beacons::new(cfg, spots, plan.clone(), launches);
        let mut env = Env {
            enter_ok: true,
            ..Env::default()
        };
        for (i, (lid, l)) in sc["links"].as_object().unwrap().iter().enumerate() {
            let id = 100 + i as u64;
            let acc = l["account"].as_i64().unwrap();
            if let Some(inst) = l["inst"].as_str() {
                env.members
                    .entry(inst.into())
                    .or_default()
                    .push(lid.clone());
            }
            if let Some(t) = l["team"].as_array() {
                env.teams.insert(
                    acc,
                    t.iter().map(|x| x.as_str().unwrap().to_string()).collect(),
                );
            }
            let view = LinkView {
                link: id,
                host_id: id,
                player: Some(l["player"].as_str().unwrap().into()),
                account: Some(acc),
                character: Some(0x0200_0000_0000_0000 + acc),
                scenario: l["scenario"].as_str().unwrap().into(),
                here: l["bubble"].as_i64(),
                ready: true,
                alive: true,
                caps: l.get("caps").and_then(J::as_array).map_or_else(
                    || vec!["markers".into(), "prompt".into()],
                    |a| a.iter().map(|c| c.as_str().unwrap().into()).collect(),
                ),
                level: Some(l.get("level").and_then(J::as_i64).unwrap_or(20)),
                fleet: true,
                leader: !l.get("member").and_then(J::as_bool).unwrap_or(false),
                members: vec![id],
                ..LinkView::default()
            };
            env.by_id.insert(id, lid.clone());
            env.links.insert(lid.clone(), L { view });
        }
        for (inst, ls) in env.members.clone() {
            let ids: Vec<u64> = ls.iter().map(|n| env.links[n].view.link).collect();
            let host = 9000 + inst.len() as u64 + ids[0];
            for n in &ls {
                let v = &mut env.links.get_mut(n).unwrap().view;
                v.members = ids.clone();
                v.host_id = host;
            }
        }
        for (k, st) in sc["steps"].as_array().unwrap().iter().enumerate() {
            let s = &st["step"];
            if let Some(t) = s["now"].as_f64() {
                env.now = t;
            }
            let link = s["link"].as_str().map(|n| env.links[n].view.link);
            match s["op"].as_str().unwrap() {
                "tick" => {
                    core.tick(&mut env, link.unwrap());
                }
                "answer" if s.get("none_pending").is_some() => {}
                "answer" => {
                    let (l, req) = env.pending.pop().unwrap();
                    let rd = if s.get("ok").and_then(J::as_bool) == Some(false) {
                        Read {
                            ok: false,
                            pos: None,
                            why: Some("the player has no object".into()),
                        }
                    } else {
                        let p: Vec<f64> = s["pos"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|x| x.as_f64().unwrap())
                            .collect();
                        Read {
                            ok: true,
                            pos: Some([p[0], p[1], p[2]]),
                            why: None,
                        }
                    };
                    core.on_reply(&mut env, l, req, Some(rd));
                }
                "run" => {
                    for j in std::mem::take(&mut env.jobs) {
                        core.run(&mut env, j);
                    }
                }
                "done" => {
                    let p = env.player(link.unwrap());
                    core.prompt_done(&mut env, &p, s["id"].as_str().unwrap_or(""));
                }
                "set" => {
                    let n = s["link"].as_str().unwrap().to_string();
                    for (k, v) in s["attrs"].as_object().unwrap() {
                        let lv = &mut env.links.get_mut(&n).unwrap().view;
                        match k.as_str() {
                            "bubble" => lv.here = v.as_i64(),
                            "transferring" => lv.transferring = v.as_bool().unwrap(),
                            "left" => lv.alive = !v.as_bool().unwrap(),
                            "member" => lv.leader = !v.as_bool().unwrap(),
                            "level" => lv.level = v.as_i64(),
                            // darkness_x360's engine mark (the host: bus REVIVE_ONLY -> the beacon feature's view)
                            "xdr_revive_only" => lv.revive_only = v.as_str().is_some(),
                            other => panic!("set {other}"),
                        }
                    }
                }
                "death" => {
                    let ints: Vec<i64> = s["ints"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(J::as_i64)
                        .collect();
                    let names: Vec<String> = s["names"]
                        .as_array()
                        .map(|a| a.iter().map(|x| x.as_str().unwrap().into()).collect())
                        .unwrap_or_default();
                    core.death_seen(&mut env, link.unwrap(), &names, &ints);
                }
                "auto_leave" => {
                    core.auto_leave(&mut env, link.unwrap(), s["area"].as_str().unwrap());
                }
                "enter_ok" => env.enter_ok = s["ok"].as_bool().unwrap(),
                other => panic!("op {other}"),
            }
            let mut got: BTreeMap<&str, J> = std::mem::take(&mut env.rec)
                .into_iter()
                .map(|(k, v)| (k, J::Array(v)))
                .collect();
            got.insert(
                "launches",
                J::Array(
                    env.launches
                        .iter()
                        .map(|(c, p)| {
                            json!([format!("{:016x}", *c as u64), p.row, p.phase, p.serial])
                        })
                        .collect(),
                ),
            );
            for (key, want) in st["out"].as_object().unwrap() {
                total += 1;
                let g = got.get(key.as_str()).cloned().unwrap_or(J::Array(vec![]));
                if same(&norm(key, want), &norm(key, &g)) {
                    equal += 1;
                } else {
                    diffs.push(format!(
                        "{name} step {k} ({}) {key}:\n  python {want}\n  rust   {g}",
                        s["op"]
                    ));
                }
            }
        }
    }
    eprintln!("{name}: {equal} / {total} outputs equal");
    assert!(
        diffs.is_empty(),
        "{} differences:\n{}",
        diffs.len(),
        diffs
            .iter()
            .take(12)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
