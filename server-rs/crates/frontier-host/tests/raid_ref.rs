//! Parity of the raid layer (frontier_host::raid) with instance_beacon_x360.py's: tools/raid_ref.py runs the Python's phase chain, gate,
//! vanish look-again, darkness restart and return arrival over scripted steps (tests/data/raid_ref.json); every step is replayed here
//! through `Raid` with a scripted env and its outputs compared: chains, host commands, notices, bus events, log lines (without the
//! hub's `reached` count), the pending timers and the pending launches.

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_host::raid::{Job, LaunchBook, RMember, Raid, RaidCfg, RaidEnv, RaidLayer, RaidSpec};
use serde_json::{json, Value as J};

#[derive(Default)]
struct Out {
    chains: Vec<J>,
    host: Vec<J>,
    notices: Vec<J>,
    events: Vec<J>,
    logs: Vec<J>,
}

struct Env {
    now: f64,
    members: Vec<RMember>,
    players: BTreeMap<u64, String>,
    jobs: Vec<(f64, u64, usize, Job)>,
    cur: usize,
    seq: u64,
    out: Out,
    /// Y9: (link, slot) -> the alive count that console's squad row showed (the Python's engine.squads)
    alive: BTreeMap<(u64, String), i64>,
}

impl RaidEnv for Env {
    fn now(&self) -> f64 {
        self.now
    }
    fn wall(&self) -> f64 {
        self.now
    }
    fn members(&self) -> Vec<RMember> {
        self.members.clone()
    }
    fn holder(&self, _bubble: u8) -> Option<RMember> {
        None
    }
    fn later(&mut self, delay_s: f64, job: Job) {
        if matches!(job, Job::Clear { .. }) {
            return; // the Python's clear runs on a member tick (not in the reference harness)
        }
        self.seq += 1;
        self.jobs
            .push((self.now + delay_s, self.seq, self.cur, job));
    }
    fn notice(
        &mut self,
        m: &RMember,
        nid: &str,
        title: &str,
        sub: &str,
        countdown: Option<f64>,
        ttl: f64,
        cls: Option<&str>,
    ) {
        self.out.notices.push(json!({"account": m.account, "nid": nid, "title": title, "sub": sub, "countdown": countdown,
                                     "ttl": ttl, "cls": cls, "cancel": false}));
    }
    fn cancel(&mut self, m: &RMember, nid: &str) {
        self.out
            .notices
            .push(json!({"account": m.account, "nid": nid, "cancel": true}));
    }
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str) {
        self.out.chains.push(
            json!({"character": character, "row": row, "chain_s": chain_s, "serial": serial}),
        );
    }
    fn host_cmd(&mut self, runner: i64, cmd: &str, args: &[String], serial: &str) {
        self.out
            .host
            .push(json!({"cmd": cmd, "args": args, "character": runner, "serial": serial}));
    }
    fn event(&mut self, topic: &str, fields: J) {
        // KC-1's raid_boss_kill is Rust only (the Python reference has no such event): tests/raid_boss_kill.rs checks it
        if topic == "raid_boss_kill" {
            return;
        }
        self.out
            .events
            .push(json!({"topic": topic, "fields": fields}));
    }
    fn player(&self, m: &RMember) -> Option<String> {
        self.players.get(&m.link).cloned()
    }
    fn darkness_done(&mut self) {}
    fn host_id(&self) -> u64 {
        7
    }
    fn netops(&mut self, _topic: &str, _fields: J) {}
    fn clear_bubble(&mut self, _bubble: u8, _why: &str) {}
    fn squad_alive(&self, link: u64, slot: &str) -> Option<i64> {
        self.alive.get(&(link, slot.to_string())).copied()
    }
    fn log(&mut self, note: &'static str, fields: J) {
        if note == "raid_phase" && fields.get("what") == Some(&J::from("clear")) {
            return;
        }
        self.out.logs.push(json!({"note": note, "fields": fields}));
    }
}

fn norm(v: &J) -> J {
    // numbers compared as f64 (Python ints / floats and serde's u64 / f64 forms)
    match v {
        J::Number(n) => J::from(n.as_f64().unwrap_or(0.0)),
        J::Array(a) => J::Array(a.iter().map(norm).collect()),
        J::Object(o) => J::Object(o.iter().map(|(k, v)| (k.clone(), norm(v))).collect()),
        x => x.clone(),
    }
}

#[test]
fn the_raid_layer_equals_the_pythons() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/raid_ref.json");
    let doc: J = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let spec = Arc::new(RaidSpec::from_doc(&doc["world"]).unwrap().unwrap());
    let c = &doc["cfg"];
    let cfg = RaidCfg {
        chain_s: c["chain_s"].as_f64().unwrap(),
        launch_stagger_s: c["launch_stagger_s"].as_f64().unwrap(),
        launch_lead_s: c["launch_lead_s"].as_f64().unwrap(),
        launch_ttl_s: c["launch_ttl_s"].as_f64().unwrap(),
        vanish_s: c["vanish_s"].as_f64().unwrap(),
        vanish_max: c["vanish_max"].as_u64().unwrap() as u32,
        ..RaidCfg::default()
    };
    let book = LaunchBook::default();
    let layer = RaidLayer {
        spec: spec.clone(),
        cfg: cfg.clone(),
        book: book.clone(),
    };
    let players: BTreeMap<u64, String> = doc["players"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.parse().unwrap(), v.as_str().unwrap().to_string()))
        .collect();
    let mut env = Env {
        now: 0.0,
        members: Vec::new(),
        players,
        jobs: Vec::new(),
        cur: 0,
        seq: 0,
        out: Out::default(),
        alive: BTreeMap::new(),
    };
    // one Raid + member list per instance; a job runs in the instance that scheduled it
    let mut insts: Vec<(Raid, Vec<RMember>)> = Vec::new();
    let mut characters: Vec<i64> = Vec::new();
    let mut compared = 0;
    for (i, st) in doc["steps"].as_array().unwrap().iter().enumerate() {
        let s = &st["step"];
        env.now = st["now"].as_f64().unwrap();
        let link = s["link"].as_u64().unwrap_or(0);
        let origin = env.members.iter().find(|m| m.link == link).cloned();
        let mut answer = J::Null;
        let mut arrival_line = None;
        match s["op"].as_str().unwrap() {
            "instance" => {
                env.members = s["members"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| RMember {
                        link: m["link"].as_u64().unwrap(),
                        account: m["account"].as_i64().unwrap(),
                        character: m["character"].as_i64().unwrap(),
                        transferring: false,
                    })
                    .collect();
                for m in &env.members {
                    if !characters.contains(&m.character) {
                        characters.push(m.character);
                    }
                }
                let mut r = Raid::new(
                    spec.clone(),
                    cfg.clone(),
                    book.clone(),
                    s["scenario"].as_str().unwrap(),
                );
                env.cur = insts.len();
                r.started(&mut env);
                insts.push((r, env.members.clone()));
            }
            "placed" => insts[env.cur].0.boss_rows(&env, s["gen"].as_i64()),
            "tick" => {
                let o = origin.unwrap();
                insts[env.cur].0.tick(&mut env, &o);
            }
            "leave" => {
                for (_, ms) in insts.iter_mut() {
                    ms.retain(|m| m.link != link);
                }
                env.members.retain(|m| m.link != link);
            }
            "claim" => insts[env.cur].0.claim(&env, s["slot"].as_str().unwrap()),
            "alive" => {
                env.alive.insert(
                    (link, s["slot"].as_str().unwrap().to_string()),
                    s["alive"].as_i64().unwrap(),
                );
            }
            "wiped" => {
                insts[env.cur]
                    .0
                    .wiped(&mut env, &origin.unwrap(), s["slot"].as_str().unwrap())
            }
            "darkness" => {
                answer = insts[env.cur].0.darkness_wipe(
                    &mut env,
                    &origin.unwrap(),
                    s["delay_s"].as_f64().unwrap(),
                    s["notice"].as_str().unwrap_or(""),
                );
            }
            "advance" => {
                env.now = s["to"].as_f64().unwrap();
                while let Some(k) = env
                    .jobs
                    .iter()
                    .enumerate()
                    .filter(|(_, j)| j.0 <= env.now + 1e-9)
                    .min_by(|a, b| a.1 .0.total_cmp(&b.1 .0).then(a.1 .1.cmp(&b.1 .1)))
                    .map(|(k, _)| k)
                {
                    let (_, _, at, job) = env.jobs.remove(k);
                    let back = (env.cur, env.members.clone());
                    env.cur = at;
                    env.members = insts[at].1.clone();
                    insts[at].0.run(&mut env, job);
                    env.cur = back.0;
                    env.members = back.1;
                }
            }
            "arrival" => {
                let (start, line) = layer.arrival(
                    s["character"].as_i64().unwrap(),
                    s["row"].as_i64().unwrap(),
                    env.now,
                );
                answer = match start {
                    Some((b, z)) => {
                        json!({"start_bubble": b, "start_zone": z.map(|z| format!("{z:08X}"))})
                    }
                    None => J::Null,
                };
                arrival_line = line;
            }
            op => panic!("op {op}"),
        }
        let mut logs = std::mem::take(&mut env.out.logs);
        if let Some(l) = arrival_line {
            logs.push(json!({"note": "launch_arrival", "fields": l}));
        }
        let mut timers: Vec<f64> = env
            .jobs
            .iter()
            .map(|j| ((j.0 - env.now) * 1000.0).round() / 1000.0)
            .collect();
        timers.sort_by(f64::total_cmp);
        let mut pending: Vec<J> = characters
            .iter()
            .filter_map(|c| book.pending(*c).map(|p| (c, p)))
            .map(|(c, p)| {
                json!({"character": c, "row": p.row, "phase": p.phase, "serial": p.serial,
                       "start": p.start.map(|(b, z)| json!([b, z]))})
            })
            .collect();
        pending.sort_by_key(|p| p["character"].as_i64());
        let got = json!({
            "chains": std::mem::take(&mut env.out.chains),
            "host": std::mem::take(&mut env.out.host),
            "notices": std::mem::take(&mut env.out.notices),
            "events": std::mem::take(&mut env.out.events),
            "logs": logs,
            "timers": timers,
            "pending": pending,
        });
        let want = &st["out"];
        for k in [
            "chains", "host", "notices", "events", "logs", "timers", "pending",
        ] {
            assert_eq!(norm(&got[k]), norm(&want[k]), "step {i} {s}: {k}");
        }
        assert_eq!(norm(&answer), norm(&st["answer"]), "step {i} {s}: answer");
        compared += 1;
    }
    assert_eq!(compared, doc["steps"].as_array().unwrap().len());
}

#[test]
fn the_world_file_loads() {
    let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../server/instances/moon_beacons.json");
    let Ok(text) = std::fs::read_to_string(&d) else {
        return; // a checkout without XeniaDestiny/server beside it
    };
    let spec = RaidSpec::from_doc(&serde_json::from_str(&text).unwrap())
        .unwrap()
        .unwrap();
    let ids: Vec<&str> = spec.phases.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["sardok", "phogoth", "crota"]);
    assert_eq!(spec.phases[0].next.as_deref(), Some("phogoth"));
    assert_eq!(spec.phases[2].next, None);
    assert_eq!(
        spec.ret.as_ref().unwrap().start,
        Some((2, Some(0x7675_53F6)))
    );
    assert_eq!(
        spec.phases[2].gate.as_ref().unwrap().slots,
        ["502EF696/1/42", "502EF696/1/49"]
    );
    assert_eq!(spec.clear_on_end, Some((vec![8], 4.0)));
}
