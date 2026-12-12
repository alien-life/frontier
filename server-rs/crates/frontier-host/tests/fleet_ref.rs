//! Parity of crate::beacon::{fleet, enter1} with XeniaDestiny/server/handlers/instance_fireteam_x360.py (X1e, NOTES_X1 X1-35):
//! tools/fleet_ref.py ran the REAL Python module over fakes of what it reads (tests/data/fleet_ref.json); every step is replayed here
//! through [`Fleet`] (enter / leave / the entry point answers / the staggered chains) and [`Enter1`] (BEACON_FT-9's chain_end
//! decision and private send, ENTER-1's watch / check / relaunch / hold), with an env that mirrors those fakes, and every output is
//! compared: notices, `where` requests, chains, returns, scheduled delays, ENTER-1 timers, private timers, shared beats, time-of-day
//! rows, snapshot states, the step results and every `fireteam_instance` log line.

use std::collections::{BTreeMap, HashMap};

use frontier_host::beacon::enter1::{fmt_g, E1Job, EndRoute, Enter1, Enter1Cfg, Enter1Env};
use frontier_host::beacon::fleet::{FJob, FLink, Fleet, FleetCfg, FleetEnv};
use serde_json::{json, Map, Value as J};

const T0: f64 = 1_800_000_000.0;

#[derive(Clone, Debug, Default)]
struct L {
    id: u64,
    account: i64,
    row: i64,
    bubble: Option<i64>,
    inst: J,
    transferring: bool,
    dead: bool,
    left: bool,
    variant: Option<String>,
    raw: Map<String, J>,
    chained: Option<J>,
    client_busy: bool,
}

#[derive(Default)]
struct W {
    t: f64,
    names: Vec<String>,
    links: HashMap<String, L>,
    by_id: HashMap<u64, String>,
    next_id: u64,
    leaders: Vec<(i64, i64)>,
    pending: Vec<(J, Vec<i64>)>,
    /// the link whose enter is running (own_copy reads its raw settings)
    cur: Option<String>,
    fleet: Option<Fleet>,
    rec: BTreeMap<String, Vec<J>>,
    sched: Vec<FJob>,
    later: Vec<E1Job>,
    timers: Vec<(u64, String, Vec<Option<i64>>)>,
    cbs: Vec<(String, i64, i64)>,
    /// ix.STATE last_gw / gw (the exact return's entry per player and gateway)
    last_gw: HashMap<String, i64>,
    gw: HashMap<(String, i64), Option<J>>,
}

fn r4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

impl W {
    fn push(&mut self, k: &str, v: J) {
        self.rec.entry(k.to_string()).or_default().push(v);
    }
    fn l(&self, id: u64) -> &L {
        &self.links[&self.by_id[&id]]
    }
    fn player_of(&self, id: u64) -> String {
        format!("0009F100{:08X}", self.l(id).account)
    }
    fn flink(&self, l: &L) -> FLink {
        FLink {
            link: l.id,
            account: Some(l.account),
            character: Some(l.account * 10 + 1),
            row: Some(l.row),
            bubble: l.bubble,
            transferring: l.transferring,
            dead: l.dead,
            variant: l.variant.clone(),
        }
    }
    fn live_links(&self) -> Vec<&L> {
        // `_live_links`: the instances in creation order, their live members in join order
        let mut keys: Vec<J> = Vec::new();
        for n in &self.names {
            let k = &self.links[n].inst;
            if !keys.contains(k) {
                keys.push(k.clone());
            }
        }
        let mut out = Vec::new();
        for k in keys {
            for n in &self.names {
                let l = &self.links[n];
                if l.inst == k && !l.left {
                    out.push(l);
                }
            }
        }
        out
    }
}

impl FleetEnv for W {
    fn now(&self) -> f64 {
        self.t
    }
    fn live(&self) -> Vec<FLink> {
        self.live_links()
            .into_iter()
            .map(|l| self.flink(l))
            .collect()
    }
    fn leader_of(&self, a: i64) -> i64 {
        self.leaders
            .iter()
            .find(|(m, _)| *m == a)
            .map_or(a, |(_, l)| *l)
    }
    fn fireteam_accounts(&self, leader: i64) -> Vec<i64> {
        let mut v = vec![leader];
        for (m, l) in &self.leaders {
            if *l == leader && !v.contains(m) {
                v.push(*m);
            }
        }
        v
    }
    fn instance_accounts(&self, row: i64, variant: Option<&str>) -> Option<Vec<Option<i64>>> {
        let mut key = vec![json!("activity"), json!(row)];
        if let Some(v) = variant {
            key.push(json!(v));
        }
        let key = J::Array(key);
        let mut out: Vec<Option<i64>> = self
            .live_links()
            .into_iter()
            .filter(|l| l.inst == key)
            .map(|l| Some(l.account))
            .collect();
        let mut found = !out.is_empty() || self.names.iter().any(|n| self.links[n].inst == key);
        for (k, p) in &self.pending {
            if *k == key {
                found = true;
                out.extend(p.iter().map(|a| Some(*a)));
            }
        }
        found.then_some(out)
    }
    fn own_copy(&self, row: i64) -> Option<String> {
        let raw = &self.links[self.cur.as_ref()?].raw;
        if !raw
            .get("xdr_beacon_own_copy")
            .is_some_and(|v| v == &json!(true))
        {
            return None;
        }
        match raw.get("ah_shared_instance").and_then(J::as_str) {
            Some("fireteam") => Some("fireteam sharing".into()),
            Some("activity") => {
                let rows = raw.get("ah_stranger_share_rows")?.as_array()?;
                (!rows.iter().any(|r| r.as_i64() == Some(row)))
                    .then(|| "stranger split (ah_stranger_share_rows)".into())
            }
            _ => None,
        }
    }
    fn where_req(&mut self, l: &FLink, leader: i64, account: i64, timeout_s: f64) -> bool {
        let p = self.player_of(l.link);
        self.push("requests", json!([p, "where", timeout_s]));
        self.cbs.push((p, leader, account));
        true
    }
    fn later(&mut self, d: f64, j: FJob) {
        self.push("sched", json!(r4(d)));
        self.sched.push(j);
    }
    fn chain(&mut self, c: i64, row: i64, s: f64, serial: &str, from_beat: &str) {
        self.push(
            "chains",
            json!([
                c.to_string(),
                [row.to_string(), fmt_g(s)],
                serial,
                from_beat
            ]),
        );
    }
    fn chained(&mut self, _: i64) {}
    fn reset_chained(&mut self, link: u64) -> Option<J> {
        let n = self.by_id[&link].clone();
        self.links.get_mut(&n)?.chained.take()
    }
    fn return_one(
        &mut self,
        l: &FLink,
        area: &str,
        gw: Option<i64>,
        entry: Option<[f64; 3]>,
        kind: &str,
    ) {
        let p = self.player_of(l.link);
        if let Some(g) = gw {
            self.last_gw.insert(p.clone(), g);
            self.gw
                .insert((p.clone(), g), entry.map(|e| json!(e.to_vec())));
        }
        let g = self.last_gw.get(&p).copied();
        let e = g
            .and_then(|g| self.gw.get(&(p.clone(), g)).cloned())
            .flatten();
        self.push("returns", json!([l.account, area, g, e, kind]));
    }
    fn notice(&mut self, link: u64, nid: &str, title: &str, sub: &str, ttl: f64) {
        let p = self.player_of(link);
        self.push("notices", json!([p, nid, title, sub, ttl]));
    }
    fn how(&self, a: i64) -> J {
        json!(if self.leaders.iter().any(|(m, _)| *m == a) {
            "family7"
        } else {
            "self"
        })
    }
    fn player(&self, link: u64) -> Option<String> {
        Some(self.player_of(link))
    }
    fn log(&mut self, what: &str, fields: J) {
        let mut f = json!({"what": what, "_event": "fireteam_instance"});
        if let (Some(o), Some(e)) = (f.as_object_mut(), fields.as_object()) {
            o.extend(e.clone());
        }
        self.push("logs", f);
    }
}

impl Enter1Env for W {
    fn mono(&self) -> f64 {
        self.t
    }
    fn wall(&self) -> f64 {
        T0 + self.t
    }
    fn later(&mut self, d: f64, j: E1Job) {
        self.push("later", json!(r4(d)));
        self.later.push(j);
    }
    fn launch_taken(&self, link: u64) -> bool {
        self.l(link).left
    }
    fn transfer_busy(&self, link: u64) -> bool {
        self.l(link).client_busy
    }
    fn ids(&self, link: u64) -> (Option<i64>, Option<i64>) {
        let a = self.l(link).account;
        (Some(a * 10 + 1), Some(a))
    }
    fn reset_chained(&mut self, link: u64) -> Option<J> {
        FleetEnv::reset_chained(self, link)
    }
    fn next_seq(&mut self) -> u64 {
        self.fleet.as_mut().map_or(0, Fleet::next_seq)
    }
    fn chain(&mut self, c: i64, row: i64, s: f64, serial: &str, from_beat: &str) {
        FleetEnv::chain(self, c, row, s, serial, from_beat);
    }
    fn chained(&mut self, _: i64) {}
    fn log(&mut self, what: &str, fields: J) {
        FleetEnv::log(self, what, fields);
    }
}

/// numbers compare by value (the Python's 3.0 is JSON 3.0, a Rust i64 3)
fn same(a: &J, b: &J) -> bool {
    match (a, b) {
        (J::Number(x), J::Number(y)) => (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-9,
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (J::Object(x), J::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w)))
        }
        _ => a == b,
    }
}

fn with_fleet<R>(w: &mut W, f: impl FnOnce(&mut Fleet, &mut W) -> R) -> R {
    let mut fl = w.fleet.take().expect("fleet");
    let r = f(&mut fl, w);
    w.fleet = Some(fl);
    r
}

fn areas() -> BTreeMap<String, Option<i64>> {
    [("crota", Some(9)), ("array", Some(9)), ("wall", Some(4))]
        .into_iter()
        .map(|(a, g)| (a.to_string(), g))
        .collect()
}

/// The step's result as the Python's (refusals: ok / why; entries: + present; leaves: + the returned count)
fn result_of(op: &str, r: &frontier_host::beacon::FleetRes) -> J {
    if !r.ok {
        return json!({"ok": false, "why": r.why});
    }
    match op {
        "enter" => {
            json!({"ok": true, "present": r.present.iter().map(|p| p.1).collect::<Vec<_>>(), "skipped": r.skipped})
        }
        _ => json!({"ok": true, "returned": r.returned}),
    }
}

fn project_py(op: &str, res: &J) -> J {
    if res.get("ok") != Some(&json!(true)) {
        return json!({"ok": false, "why": res["why"]});
    }
    match op {
        "enter" => json!({"ok": true, "present": res["present"], "skipped": res["skipped"]}),
        _ => json!({"ok": true, "returned": res["returned"].as_array().map_or(0, Vec::len)}),
    }
}

#[test]
fn the_fleet_and_enter1_replay_the_python_module() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/fleet_ref.json");
    let doc: J = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut w = W {
        fleet: Some(Fleet::new(FleetCfg::from_raw(&Map::new()), areas())),
        ..W::default()
    };
    let mut e1 = Enter1::new(Enter1Cfg::default());
    let (mut equal, mut total, mut steps) = (0usize, 0usize, 0usize);
    let mut diffs: Vec<String> = Vec::new();
    for (i, s) in doc["steps"].as_array().unwrap().iter().enumerate() {
        w.t = s["t"].as_f64().unwrap_or(w.t);
        let op = s["op"].as_str().unwrap();
        let args = &s["args"];
        let name = |k: &str| args[k].as_str().unwrap_or_default().to_string();
        w.rec.clear();
        let res: J = match op {
            "world" => {
                w.links.clear();
                w.names.clear();
                w.by_id.clear();
                w.cbs.clear();
                w.sched.clear();
                w.later.clear();
                w.timers.clear();
                w.last_gw.clear();
                w.gw.clear();
                for (n, d) in s["links"].as_object().unwrap() {
                    w.next_id += 1;
                    let l = L {
                        id: w.next_id,
                        account: d["account"].as_i64().unwrap(),
                        row: d["row"].as_i64().unwrap(),
                        bubble: match d.get("bubble") {
                            None => Some(7),
                            Some(b) => b.as_i64(),
                        },
                        inst: d["inst"].clone(),
                        transferring: d["transferring"].as_bool().unwrap_or(false),
                        dead: d["dead"].as_bool().unwrap_or(false),
                        left: d["left"].as_bool().unwrap_or(false),
                        variant: d["variant"].as_str().map(str::to_string),
                        raw: d["raw_cfg"].as_object().cloned().unwrap_or_default(),
                        chained: d.get("chained").filter(|c| !c.is_null()).cloned(),
                        client_busy: false,
                    };
                    w.by_id.insert(l.id, n.clone());
                    w.names.push(n.clone());
                    w.links.insert(n.clone(), l);
                }
                w.leaders = s["leaders"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| (p[0].as_i64().unwrap(), p[1].as_i64().unwrap()))
                    .collect();
                w.pending = s["insts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        (
                            p[0].clone(),
                            p[1].as_array()
                                .unwrap()
                                .iter()
                                .filter_map(J::as_i64)
                                .collect(),
                        )
                    })
                    .collect();
                let cfg = s["cfg"].as_object().unwrap();
                let fl = w.fleet.as_mut().unwrap();
                fl.cfg = FleetCfg::from_raw(cfg);
                fl.reset_groups();
                e1.cfg = Enter1Cfg::from_raw(cfg);
                continue;
            }
            "clock" => continue,
            "mutate" => {
                let n = s["link"].as_str().unwrap().to_string();
                let l = w.links.get_mut(&n).unwrap();
                for (k, v) in s["kw"].as_object().unwrap() {
                    match k.as_str() {
                        "left" => l.left = v.as_bool().unwrap(),
                        "transferring" => l.transferring = v.as_bool().unwrap(),
                        "row" => l.row = v.as_i64().unwrap(),
                        "inst" => {
                            l.inst = v.clone();
                            // a member moved to another instance joins it last (the Python's members.append)
                            let pos = w.names.iter().position(|x| *x == n).unwrap();
                            let x = w.names.remove(pos);
                            w.names.push(x);
                        }
                        "variant" => l.variant = v.as_str().map(str::to_string),
                        "client_busy" => l.client_busy = v.as_bool().unwrap(),
                        "activity_record" => {
                            l.chained = v.get("chained").filter(|c| !c.is_null()).cloned()
                        }
                        other => panic!("mutate {other}"),
                    }
                }
                continue;
            }
            "enter" | "leave" => {
                let n = name("link");
                let fl = w.flink(&w.links[&n]);
                w.cur = Some(n);
                let r = with_fleet(&mut w, |f, w| {
                    if op == "enter" {
                        f.enter(w, &fl, args["area"].as_str().unwrap())
                    } else {
                        f.leave(w, &fl, args["as_leader"].as_bool().unwrap())
                    }
                });
                total += 1;
                let (got, want) = (result_of(op, &r), project_py(op, &s["res"]));
                if same(&got, &want) {
                    equal += 1;
                } else {
                    diffs.push(format!("step {i} {op} result: rust {got} python {want}"));
                }
                J::Null
            }
            "answer" => {
                let p = format!("0009F100{:08X}", w.links[&name("link")].account);
                let k = w.cbs.iter().position(|c| c.0 == p).unwrap();
                let (_, leader, account) = w.cbs.remove(k);
                let pt = args["point"].as_array().map(|a| {
                    [
                        a[0].as_f64().unwrap(),
                        a[1].as_f64().unwrap(),
                        a[2].as_f64().unwrap(),
                    ]
                });
                let why = pt.is_none().then(|| "no answer (timeout)".to_string());
                with_fleet(&mut w, |f, w| f.captured(w, leader, account, pt, why));
                J::Null
            }
            "run_sched" => {
                let jobs = std::mem::take(&mut w.sched);
                for j in jobs {
                    with_fleet(&mut w, |f, w| f.run(w, j));
                }
                J::Null
            }
            "chain_end" => {
                let n = name("link");
                let me = w.links[&n].clone();
                // `_outsiders`: live members of its instance outside its fireteam (the live feature computes the same over the view)
                let group = w.fireteam_accounts(w.leader_of(me.account));
                let outsiders: Vec<Option<i64>> = w
                    .live_links()
                    .into_iter()
                    .filter(|l| l.inst == me.inst && l.id != me.id && !group.contains(&l.account))
                    .map(|l| Some(l.account))
                    .collect();
                let route = e1.chain_end(
                    &mut w,
                    me.id,
                    args["seconds"].as_str(),
                    args["activity"].as_i64(),
                    args["parent"].as_str().unwrap(),
                    true,
                    outsiders,
                );
                match route {
                    EndRoute::Dropped => {}
                    EndRoute::Shared => {
                        let d = args["seconds"]
                            .as_str()
                            .and_then(|x| x.parse::<f64>().ok())
                            .unwrap_or(2.0);
                        w.push("beats", json!([n, "lifetime:chain_end", d]));
                    }
                    EndRoute::Private { delay, outsiders } => {
                        w.push("private_timers", json!(r4(delay)));
                        w.timers.push((
                            me.id,
                            args["parent"].as_str().unwrap().to_string(),
                            outsiders,
                        ));
                    }
                }
                J::Null
            }
            "fire_private" => {
                for (link, parent, out) in std::mem::take(&mut w.timers) {
                    let present = !w.l(link).left;
                    e1.private_fired(&mut w, link, present, &parent, &out);
                }
                J::Null
            }
            "run_later" => {
                if w.later.is_empty() {
                    J::Null
                } else {
                    let j = w.later.remove(0);
                    json!(e1.run(&mut w, j).as_str())
                }
            }
            "tod" => {
                let n = name("link");
                let id = w.links[&n].id;
                if !e1.tod_suppressed(&mut w, id) {
                    w.push("tod", json!([n, "sent"]));
                }
                J::Null
            }
            "snap" => {
                let n = name("link");
                let id = w.links[&n].id;
                let st = if e1.snapshot_held(&mut w, id, Some(7)) {
                    8
                } else {
                    3
                };
                w.push("snap", json!([n, st, st]));
                J::Null
            }
            other => panic!("op {other}"),
        };
        steps += 1;
        if matches!(op, "run_later") {
            total += 1;
            if same(&res, &s["res"]) {
                equal += 1;
            } else {
                diffs.push(format!(
                    "step {i} {op} result: rust {res} python {}",
                    s["res"]
                ));
            }
        }
        let want = s["out"].as_object().cloned().unwrap_or_default();
        let mut keys: Vec<String> = want.keys().cloned().collect();
        for k in w.rec.keys() {
            if !keys.contains(k) {
                keys.push(k.clone());
            }
        }
        for k in keys {
            let py = want
                .get(&k)
                .and_then(J::as_array)
                .cloned()
                .unwrap_or_default();
            let rs = w.rec.get(&k).cloned().unwrap_or_default();
            for n in 0..py.len().max(rs.len()) {
                total += 1;
                match (py.get(n), rs.get(n)) {
                    (Some(p), Some(r)) if same(p, r) => equal += 1,
                    (p, r) => diffs.push(format!(
                        "step {i} {op} {k}[{n}]: python {} rust {}",
                        p.map_or("-".into(), J::to_string),
                        r.map_or("-".into(), J::to_string)
                    )),
                }
            }
        }
    }
    eprintln!("fleet_ref: {equal} / {total} outputs equal over {steps} steps");
    for d in &diffs {
        eprintln!("  {d}");
    }
    assert!(diffs.is_empty(), "{} differences", diffs.len());
}
