//! STALL-1 peer watch (XeniaDestiny/server/handlers/peer_watch_x360.py; research/playtest/pt_20261026/NOTES_STALL.md): a read-only
//! diagnostic per shared instance over the consoles' own link reports - kind 44 report_lag_switch (the peers whose stream stalled),
//! kind 45 connection_quality_report (mean / max / jitter ms) - and each member's kind 21 transfer record (destination, source,
//! sub_stage 2 / 3 = at a boundary, 4 = the entry). `peer_watch` lines: state start / status / end / after (see the Python's docstring).
//!
//! Sans-IO: [`PeerWatch::observe`] takes one decoded notification of one member with the instance's live members and the time, and
//! returns the lines to log. The activity host (X1, frontier-host) feeds it from its notification path (REQUEST on the board): the
//! decode of kinds 44 / 45 and the transfer record are frontier-ah's.

use std::collections::{BTreeMap, HashMap, VecDeque};

use serde_json::{json, Map, Value};

use crate::admin::num;
use crate::hub::round_to;

pub const NOTE: &str = "peer_watch";

/// One decoded client notification.
#[derive(Debug, Clone, PartialEq)]
pub enum Observation {
    /// kind 44: the machines (hex) the report names
    LagSwitch(Vec<String>),
    /// kind 45: (mean, max, jitter) ms
    Quality(f64, f64, f64),
    /// kind 21: the member's transfer record after the merge: (destination, source, sub_stage, sequence)
    Transfer(Option<i64>, Option<i64>, Option<i64>, Option<i64>),
    /// any other kind (evaluated at most once a second)
    Other,
}

/// A live member of the instance.
#[derive(Debug, Clone, PartialEq)]
pub struct PeerMember {
    pub index: Option<i64>,
    /// notice_x360.player_for_engine: the XUID
    pub player: Option<String>,
    /// machine id, hex
    pub machine: Option<String>,
    pub bubble: Option<i64>,
}

#[derive(Debug, Clone)]
struct Border {
    dest: i64,
    src: Option<i64>,
    sub: i64,
    since: f64,
}

#[derive(Debug, Default)]
struct Watch {
    reports: VecDeque<(f64, String, String)>,
    active: bool,
    start: Option<f64>,
    last_report: Option<f64>,
    count: u64,
    lat: HashMap<String, (f64, f64, f64)>,
    border: HashMap<String, Border>,
    entries: Vec<Value>,
    last_status: Option<f64>,
    last_eval: f64,
    ended: Option<f64>,
    after: Vec<Value>,
}

/// `config`: None = off (xdr_peer_watch absent / false / enabled false)
pub fn config(bap: &Map<String, Value>) -> Option<Map<String, Value>> {
    let raw = bap.get("xdr_peer_watch")?;
    if raw.is_null() || raw == &json!(false) {
        return None;
    }
    let mut cfg = json!({"enabled": true, "window_s": 20.0, "start_reports": 6, "start_members": 2, "quiet_s": 20.0, "status_s": 30.0,
        "border_s": 30.0, "after_s": 60.0, "max_pairs": 24})
    .as_object()
    .cloned()
    .unwrap_or_default();
    if let Some(m) = raw.as_object() {
        cfg.extend(m.clone());
    }
    cfg.get("enabled")
        .is_none_or(frontier_shell::config::truthy)
        .then_some(cfg)
}

/// Every instance's watch (keyed by host id).
pub struct PeerWatch {
    pub cfg: Map<String, Value>,
    inst: HashMap<u64, Watch>,
}

impl PeerWatch {
    pub fn new(cfg: Map<String, Value>) -> PeerWatch {
        PeerWatch {
            cfg,
            inst: HashMap::new(),
        }
    }
    fn f(&self, k: &str) -> f64 {
        self.cfg.get(k).and_then(num).unwrap_or(0.0)
    }
    /// The instance ended: its watch goes.
    pub fn forget(&mut self, host_id: u64) {
        self.inst.remove(&host_id);
    }

    /// `observe`: one notification of member `me` (its machine hex) -> the `peer_watch` lines (fields) to write
    pub fn observe(
        &mut self,
        host_id: u64,
        me: &PeerMember,
        obs: &Observation,
        members: &[PeerMember],
        now: f64,
    ) -> Vec<Vec<(String, Value)>> {
        let cfg = self.cfg.clone();
        let w = self.inst.entry(host_id).or_default();
        let mh = me.machine.clone();
        let mut evaluate = false;
        match obs {
            Observation::LagSwitch(named) => {
                if let Some(mh) = &mh {
                    for n in named {
                        w.reports.push_back((now, mh.clone(), n.clone()));
                        w.last_report = Some(now);
                        if w.active {
                            w.count += 1;
                        }
                    }
                }
                evaluate = true;
            }
            Observation::Quality(a, b, c) => {
                if let Some(mh) = &mh {
                    w.lat.insert(mh.clone(), (*a, *b, *c));
                }
            }
            Observation::Transfer(dest, src, sub, _seq) => {
                if let Some(mh) = &mh {
                    track_border(w, mh, me, *dest, *src, *sub, now);
                }
                evaluate = true;
            }
            Observation::Other => {}
        }
        let mut out = Vec::new();
        if evaluate || now - w.last_eval >= 1.0 {
            w.last_eval = now;
            evaluate_watch(w, host_id, members, now, &cfg, &mut out);
        }
        let _ = self.f("window_s");
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn track_border(
    w: &mut Watch,
    mh: &str,
    me: &PeerMember,
    dest: Option<i64>,
    src: Option<i64>,
    sub: Option<i64>,
    now: f64,
) {
    let cur = w.border.get(mh).cloned();
    match (sub, dest) {
        (Some(s @ (2 | 3)), Some(d)) if d >= 0 => match w.border.get_mut(mh) {
            Some(b) if b.dest == d => b.sub = s,
            _ => {
                w.border.insert(
                    mh.to_string(),
                    Border {
                        dest: d,
                        src,
                        sub: s,
                        since: now,
                    },
                );
            }
        },
        _ => {
            if sub == Some(4) && (w.active || w.ended.is_some()) {
                let waited = cur
                    .as_ref()
                    .filter(|c| Some(c.dest) == dest)
                    .map(|c| json!(round_to(now - c.since, 1)))
                    .unwrap_or(Value::Null);
                let mut e =
                    json!({"player": me.player, "from": src, "to": dest, "waited_s": waited});
                if w.active {
                    e["after_start_s"] = json!(round_to(now - w.start.unwrap_or(now), 1));
                    w.entries.push(e);
                } else {
                    e["after_end_s"] = json!(round_to(now - w.ended.unwrap_or(now), 1));
                    w.after.push(e);
                }
            }
            w.border.remove(mh);
        }
    }
}

fn name_of(members: &[PeerMember], mh: &str) -> String {
    for m in members {
        if m.machine.as_deref() == Some(mh) {
            return m.player.clone().unwrap_or_else(|| {
                format!("member{}", m.index.map_or("?".into(), |i| i.to_string()))
            });
        }
    }
    mh.to_string()
}

fn member_rows(
    w: &Watch,
    members: &[PeerMember],
    now: f64,
    cfg: &Map<String, Value>,
) -> Vec<Value> {
    let border_s = cfg.get("border_s").and_then(num).unwrap_or(30.0);
    members
        .iter()
        .map(|m| {
            let mh = m.machine.clone().unwrap_or_default();
            let lat = w.lat.get(&mh);
            let at = w.border.get(&mh).filter(|b| now - b.since >= border_s).map(|b| {
                format!("{}->{} sub {} for {}s", b.src.map_or("None".into(), |s| s.to_string()), b.dest, b.sub, (now - b.since) as i64)
            });
            json!({"i": m.index, "player": m.player, "machine": m.machine, "bubble": m.bubble, "lat_ms": lat.map(|l| py_round0(l.0)), "at_border": at})
        })
        .collect()
}

/// Python round(x) -> int (half to even)
fn py_round0(x: f64) -> i64 {
    round_to(x, 0) as i64
}

fn pairs(w: &Watch, members: &[PeerMember], cfg: &Map<String, Value>) -> Value {
    let mut c: Vec<(String, u64)> = Vec::new();
    for (_t, rep, named) in &w.reports {
        let k = format!("{} -> {}", name_of(members, rep), name_of(members, named));
        match c.iter_mut().find(|(x, _)| *x == k) {
            Some(e) => e.1 += 1,
            None => c.push((k, 1)),
        }
    }
    // Counter.most_common: by count, ties in first-seen order
    let mut idx: Vec<usize> = (0..c.len()).collect();
    idx.sort_by(|a, b| c[*b].1.cmp(&c[*a].1).then(a.cmp(b)));
    let max = cfg.get("max_pairs").and_then(num).unwrap_or(24.0) as usize;
    let m: Map<String, Value> = idx
        .into_iter()
        .take(max)
        .map(|i| (c[i].0.clone(), json!(c[i].1)))
        .collect();
    Value::Object(m)
}

fn emit(
    state: &str,
    w: &Watch,
    host_id: u64,
    members: &[PeerMember],
    now: f64,
    cfg: &Map<String, Value>,
    extra: Vec<(&str, Value)>,
) -> Vec<(String, Value)> {
    let rows = member_rows(w, members, now, cfg);
    let held: Vec<Value> = rows
        .iter()
        .filter(|m| !m["at_border"].is_null())
        .map(|m| {
            if m["player"].is_null() {
                m["machine"].clone()
            } else {
                m["player"].clone()
            }
        })
        .collect();
    let mut f: Vec<(String, Value)> = vec![
        ("state".into(), json!(state)),
        ("host_id".into(), json!(format!("0x{host_id:016X}"))),
        ("members".into(), json!(rows)),
        ("reports".into(), pairs(w, members, cfg)),
        ("held".into(), json!(held)),
        ("entries".into(), json!(w.entries)),
    ];
    f.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
    f
}

fn evaluate_watch(
    w: &mut Watch,
    host_id: u64,
    members: &[PeerMember],
    now: f64,
    cfg: &Map<String, Value>,
    out: &mut Vec<Vec<(String, Value)>>,
) {
    let g = |k: &str| cfg.get(k).and_then(num).unwrap_or(0.0);
    let win = g("window_s");
    while w.reports.front().is_some_and(|r| now - r.0 > win) {
        w.reports.pop_front();
    }
    if let Some(ended) = w.ended {
        if now - ended >= g("after_s") {
            if !w.after.is_empty() {
                out.push(vec![
                    ("state".into(), json!("after")),
                    ("host_id".into(), json!(format!("0x{host_id:016X}"))),
                    ("after_s".into(), json!(g("after_s"))),
                    ("entries".into(), json!(w.after)),
                ]);
            }
            w.ended = None;
            w.after.clear();
        }
    }
    if !w.active {
        let reporters: std::collections::BTreeSet<&String> =
            w.reports.iter().map(|r| &r.1).collect();
        if w.reports.len() as f64 >= g("start_reports")
            && reporters.len() as f64 >= g("start_members")
        {
            let n = reporters.len();
            w.active = true;
            w.start = Some(now);
            w.count = w.reports.len() as u64;
            w.entries.clear();
            w.last_status = Some(now);
            out.push(emit(
                "start",
                w,
                host_id,
                members,
                now,
                cfg,
                vec![("window_s", json!(win)), ("members_reporting", json!(n))],
            ));
        }
        return;
    }
    if let Some(lr) = w.last_report {
        if now - lr >= g("quiet_s") {
            let start = w.start.unwrap_or(now);
            out.push(emit(
                "end",
                w,
                host_id,
                members,
                now,
                cfg,
                vec![
                    ("duration_s", json!(round_to(lr - start, 1))),
                    ("total_reports", json!(w.count)),
                ],
            ));
            w.active = false;
            w.start = None;
            w.count = 0;
            w.entries.clear();
            w.last_status = None;
            w.ended = Some(now);
            w.after.clear();
            return;
        }
    }
    if now - w.last_status.unwrap_or(now) >= g("status_s") {
        w.last_status = Some(now);
        let start = w.start.unwrap_or(now);
        out.push(emit(
            "status",
            w,
            host_id,
            members,
            now,
            cfg,
            vec![
                ("for_s", json!(round_to(now - start, 1))),
                ("total_reports", json!(w.count)),
            ],
        ));
    }
}

/// For the bus: the lines as a map (tests compare them).
pub fn fields_map(f: &[(String, Value)]) -> BTreeMap<String, Value> {
    f.iter().cloned().collect()
}
