//! Numbers of one replay run (NOTES_V3 V3-4): request -> reply latency per message kind (the replay's clock), the server's
//! ingest lag per client message (the replay's send time -> the server's own `bap_message` line for that message: the STALL2-11
//! upstream backlog), membership -> kind-36 ack lag from the server log (stall/acklag_local.py's metric), errors.

use crate::client::Ev;
use crate::corpus::open_lines;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::BufRead;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Dist {
    pub n: usize,
    pub p50: f64,
    pub p90: f64,
    pub p99: f64,
    pub max: f64,
}

impl Dist {
    pub fn of(mut v: Vec<f64>) -> Dist {
        if v.is_empty() {
            return Dist::default();
        }
        v.sort_by(f64::total_cmp);
        let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
        Dist {
            n: v.len(),
            p50: q(0.5),
            p90: q(0.9),
            p99: q(0.99),
            max: v[v.len() - 1],
        }
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RunMetrics {
    pub sessions: usize,
    pub conns: usize,
    pub c2s: usize,
    pub s2c: usize,
    pub errors: BTreeMap<String, usize>,
    /// request key -> reply latency ms (the replay's view)
    pub reply_ms: BTreeMap<String, Dist>,
    pub reply_ms_all: Dist,
    /// client message -> the server's log line of it, ms
    pub ingest_ms: Dist,
    /// membership sent -> its kind-36 echo logged, ms (includes the recorded client pacing)
    pub ack_lag_ms: Dist,
    pub server_cpu_s: f64,
    pub server_mem_peak_mb: f64,
    pub wall_s: f64,
    pub server_log_lines: u64,
    pub handler_errors: usize,
}

pub fn from_events(evs: &[Ev]) -> RunMetrics {
    let mut m = RunMetrics::default();
    let mut lat: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut sess = std::collections::HashSet::new();
    for e in evs {
        sess.insert(&e.sess);
        match e.dir.as_str() {
            "open" => m.conns += 1,
            "c2s" => m.c2s += 1,
            "s2c" => {
                m.s2c += 1;
                if let Some(l) = e.lat_ms {
                    lat.entry(e.key.clone()).or_default().push(l);
                }
            }
            "error" => {
                *m.errors
                    .entry(format!("{}: {}", e.key, e.note.clone().unwrap_or_default()))
                    .or_default() += 1
            }
            "close" => {
                if let Some(n) = &e.note {
                    let short: String = n.chars().take(80).collect();
                    *m.errors.entry(format!("close: {short}")).or_default() += 1;
                }
            }
            _ => {}
        }
    }
    m.sessions = sess.len();
    m.reply_ms_all = Dist::of(lat.values().flatten().copied().collect());
    m.reply_ms = lat.into_iter().map(|(k, v)| (k, Dist::of(v))).collect();
    m
}

/// Reads the server's log: ingest lag (joined with the replay's c2s events by peer port + message counter), ack lag,
/// handler errors.
pub fn add_server_log(m: &mut RunMetrics, log: &Path, evs: &[Ev]) -> std::io::Result<()> {
    // (port, n) -> replay send wall_us
    let sent: HashMap<(u16, u64), u64> = evs
        .iter()
        .filter(|e| e.dir == "c2s")
        .filter_map(|e| Some(((e.port, e.n?), e.wall_us)))
        .collect();
    let mut conn_port: HashMap<String, u16> = HashMap::new();
    let mut ingest = Vec::new();
    let mut gen_sent: HashMap<(String, u64), f64> = HashMap::new();
    let mut acks = Vec::new();
    for line in open_lines(log)?.lines() {
        let line = line?;
        m.server_log_lines += 1;
        let interesting = line.contains("\"tcp_open\"")
            || line.contains("\"bap_message\"")
            || line.contains("\"membership")
            || line.contains("handler_error");
        if !interesting {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let conn = v
            .get("conn")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let ts = v.get("ts").and_then(Value::as_f64).unwrap_or(0.0);
        let wall = v
            .get("wall_us")
            .and_then(Value::as_u64)
            .unwrap_or((ts * 1e6) as u64);
        match (
            v.get("event").and_then(Value::as_str),
            v.get("note").and_then(Value::as_str),
        ) {
            (Some("tcp_open"), _) => {
                if let Some(p) = v
                    .get("peer")
                    .and_then(Value::as_str)
                    .and_then(|p| p.rsplit(':').next()?.parse().ok())
                {
                    conn_port.insert(conn, p);
                }
            }
            (Some("handler_error"), _) | (_, Some("handler_error")) => m.handler_errors += 1,
            (_, Some("bap_message")) if v.get("dir").and_then(Value::as_str) == Some("c2s") => {
                let n = v.get("n").and_then(Value::as_u64).unwrap_or(0);
                if let Some(&send) = conn_port.get(&conn).and_then(|p| sent.get(&(*p, n))) {
                    ingest.push((wall as f64 - send as f64) / 1e3);
                }
            }
            (_, Some("ah_send")) if v.get("step").and_then(Value::as_str) == Some("membership") => {
                let g = v.get("generation").and_then(Value::as_u64).or_else(|| {
                    v.get("body_hex")
                        .and_then(Value::as_str)
                        .and_then(crate::extract::membership_generation)
                        .map(u64::from)
                });
                if let Some(g) = g {
                    gen_sent.entry((conn, g)).or_insert(ts);
                }
            }
            (_, Some("ah_client")) if v.get("kind").and_then(Value::as_u64) == Some(36) => {
                if let Some(g) = v
                    .get("value")
                    .and_then(|x| x.get("+0x0"))
                    .and_then(Value::as_u64)
                {
                    if let Some(t) = gen_sent.get(&(conn, g)) {
                        acks.push((ts - t) * 1e3);
                    }
                }
            }
            _ => {}
        }
    }
    m.ingest_ms = Dist::of(ingest);
    m.ack_lag_ms = Dist::of(acks);
    Ok(())
}

pub fn read_events(path: &Path) -> std::io::Result<Vec<Ev>> {
    let mut out = Vec::new();
    for line in open_lines(path)?.lines() {
        let line = line?;
        if let Ok(e) = serde_json::from_str::<Ev>(&line) {
            out.push(e);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let d = Dist::of((1..=100).map(f64::from).collect());
        assert_eq!(d.n, 100);
        assert_eq!(d.p50, 51.0);
        assert_eq!(d.p99, 99.0);
        assert_eq!(d.max, 100.0);
        assert_eq!(Dist::of(vec![]).n, 0);
    }
}
