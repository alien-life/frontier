//! frontier-replay: the replay / differential / load harness (NOTES_V3). Every invocation goes through server-rs/tools/capped.sh.
//!
//!   frontier-replay extract  --out DIR [--since UNIX] [--until UNIX] LOG...
//!   frontier-replay list     --corpus DIR [selection]
//!   frontier-replay replay   --corpus DIR --addr HOST:PORT --out DIR [selection] [pacing]          (a server you started)
//!   frontier-replay run      --corpus DIR --server python|BIN --settings F --out DIR [selection] [pacing] [server opts]
//!   frontier-replay selfcheck --corpus DIR --settings F --out DIR [selection] [pacing] [--rounds N]
//!   frontier-replay diff     A/replies.jsonl B/replies.jsonl [--profile P] [--write-profile P2] [--out DIR]
//!   frontier-replay bench    --corpus DIR --server python|BIN --settings F --out DIR --n 1,4,8 --speed 1,2,4 [...]
//!   frontier-replay ah5      REPLIES.jsonl [--sess S] [--conn C] [--slot-hex SLOT]  (kind-5 rows per message, idle ticks left out)
//!   frontier-replay gate     --python --rust BIN --corpus DIR --settings F --out DIR [--profile P] [selection] [pacing]
//! selection: --session ID (repeat) | --n N [--skip K] [--min-messages M] [--source SUBSTR] [--clones K]
//! pacing:    --speed X (1 = recorded) --max-secs S (per session, from its start) --linger S --wait S --no-hex --sock-id-unsigned
//! server:    --seed-accounts FILE --set 'rule.key=JSON' (repeat) --cap 3G

use frontier_replay::client::Opts;
use frontier_replay::diff::{compare, Profile};
use frontier_replay::metrics::read_events;
use frontier_replay::run::{plans, replay, run_against, select, self_check, write_diff, Selection};
use frontier_replay::server::{Flavor, ServerSpec};
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Args {
    flags: Vec<(String, Option<String>)>,
    rest: Vec<String>,
}

const SWITCHES: [&str; 4] = ["--no-hex", "--python", "--replayable", "--sock-id-unsigned"];

impl Args {
    fn parse(v: Vec<String>) -> Args {
        let mut flags = Vec::new();
        let mut rest = Vec::new();
        let mut it = v.into_iter();
        while let Some(a) = it.next() {
            if a.starts_with("--") {
                if SWITCHES.contains(&a.as_str()) {
                    flags.push((a, None));
                } else {
                    let val = it.next();
                    flags.push((a, val));
                }
            } else {
                rest.push(a);
            }
        }
        Args { flags, rest }
    }
    fn get(&self, k: &str) -> Option<String> {
        self.flags
            .iter()
            .rev()
            .find(|(f, _)| f == k)
            .and_then(|(_, v)| v.clone())
    }
    fn all(&self, k: &str) -> Vec<String> {
        self.flags
            .iter()
            .filter(|(f, _)| f == k)
            .filter_map(|(_, v)| v.clone())
            .collect()
    }
    fn has(&self, k: &str) -> bool {
        self.flags.iter().any(|(f, _)| f == k)
    }
    fn num(&self, k: &str, d: f64) -> f64 {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(d)
    }
    fn need(&self, k: &str) -> Result<String, String> {
        self.get(k).ok_or_else(|| format!("{k} is required"))
    }
}

fn selection(a: &Args) -> Selection {
    Selection {
        sessions: a.all("--session"),
        n: a.num("--n", 1.0) as usize,
        min_messages: a.num("--min-messages", 20.0) as usize,
        source_filter: a.get("--source"),
        clones: a.num("--clones", 0.0) as usize,
        skip: a.num("--skip", 0.0) as usize,
    }
}

fn pacing(a: &Args) -> Opts {
    Opts {
        addr: "127.0.0.1:1"
            .parse()
            .unwrap_or_else(|_| std::net::SocketAddr::from(([127, 0, 0, 1], 1))),
        speed: a.num("--speed", 1.0).max(0.01),
        max_secs: a.num("--max-secs", 120.0),
        keep_hex: !a.has("--no-hex"),
        linger: a.num("--linger", 3.0),
        wait: Duration::from_secs_f64(a.num("--wait", 20.0)),
        sock_id_unsigned: a.has("--sock-id-unsigned"),
    }
}

fn spec(a: &Args, server: &str) -> Result<ServerSpec, String> {
    let flavor = if server == "python" {
        Flavor::Python
    } else {
        Flavor::Rust(PathBuf::from(server))
    };
    Ok(ServerSpec {
        flavor,
        settings: PathBuf::from(a.need("--settings")?),
        extra: a.all("--set"),
        seed_accounts: a.get("--seed-accounts").map(PathBuf::from),
        cap: a.get("--cap").unwrap_or_else(|| "3G".into()),
    })
}

fn print_metrics(name: &str, m: &frontier_replay::metrics::RunMetrics) {
    println!(
        "{name}: sessions {} conns {} c2s {} s2c {} | reply ms p50 {:.1} p99 {:.1} max {:.1} | ingest ms p50 {:.1} p99 {:.1} max {:.1} | ack lag ms p50 {:.0} p99 {:.0} (n {}) | server CPU {:.2} s over {:.1} s ({:.0} %), mem peak {:.0} MB | errors {} handler_errors {}",
        m.sessions,
        m.conns,
        m.c2s,
        m.s2c,
        m.reply_ms_all.p50,
        m.reply_ms_all.p99,
        m.reply_ms_all.max,
        m.ingest_ms.p50,
        m.ingest_ms.p99,
        m.ingest_ms.max,
        m.ack_lag_ms.p50,
        m.ack_lag_ms.p99,
        m.ack_lag_ms.n,
        m.server_cpu_s,
        m.wall_s,
        if m.wall_s > 0.0 { 100.0 * m.server_cpu_s / m.wall_s } else { 0.0 },
        m.server_mem_peak_mb,
        m.errors.values().sum::<usize>(),
        m.handler_errors
    );
    for (k, v) in &m.errors {
        println!("  error x{v}: {k}");
    }
}

async fn main_inner() -> Result<(), String> {
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() {
        return Err("usage: see the head of src/main.rs or notes/NOTES_V3.md".into());
    }
    let cmd = argv.remove(0);
    let a = Args::parse(argv);
    match cmd.as_str() {
        "extract" => {
            let out = PathBuf::from(a.need("--out")?);
            let files: Vec<PathBuf> = a.rest.iter().map(PathBuf::from).collect();
            let r = frontier_replay::corpus::extract(
                &files,
                &out,
                a.num("--since", 0.0),
                a.num("--until", f64::MAX),
            )
            .map_err(|e| e.to_string())?;
            println!("{r:?}");
        }
        "list" => {
            let corpus = PathBuf::from(a.need("--corpus")?);
            let mut sel = selection(&a);
            if !a.has("--n") {
                sel.n = usize::MAX;
            }
            for s in select(&corpus, &sel).map_err(|e| e.to_string())? {
                println!(
                    "{}  {:>6} msgs  {:>6.0} s  gw {} ah {} signon {}  {}",
                    s.id,
                    s.messages,
                    s.end_ts - s.start_ts,
                    s.gateway_links,
                    s.ah_links,
                    s.has_signon,
                    s.problems.first().cloned().unwrap_or_default()
                );
            }
        }
        "replay" => {
            let corpus = PathBuf::from(a.need("--corpus")?);
            let sel = selection(&a);
            let picked = select(&corpus, &sel).map_err(|e| e.to_string())?;
            let ps = plans(&corpus, &picked, sel.clones).map_err(|e| e.to_string())?;
            let opts = Opts {
                addr: a
                    .need("--addr")?
                    .parse()
                    .map_err(|e| format!("--addr: {e}"))?,
                ..pacing(&a)
            };
            let evs = replay(ps, opts, Path::new(&a.need("--out")?))
                .await
                .map_err(|e| e.to_string())?;
            print_metrics("replay", &frontier_replay::metrics::from_events(&evs));
        }
        "run" => {
            let corpus = PathBuf::from(a.need("--corpus")?);
            let sel = selection(&a);
            let picked = select(&corpus, &sel).map_err(|e| e.to_string())?;
            let ps = plans(&corpus, &picked, sel.clones).map_err(|e| e.to_string())?;
            let o = run_against(
                &spec(&a, &a.need("--server")?)?,
                ps,
                pacing(&a),
                Path::new(&a.need("--out")?),
            )
            .await?;
            print_metrics("run", &o.metrics);
        }
        "selfcheck" => {
            let corpus = PathBuf::from(a.need("--corpus")?);
            let sel = selection(&a);
            let picked = select(&corpus, &sel).map_err(|e| e.to_string())?;
            let ps = plans(&corpus, &picked, sel.clones).map_err(|e| e.to_string())?;
            let (_, text) = self_check(
                &spec(&a, "python")?,
                ps,
                pacing(&a),
                Path::new(&a.need("--out")?),
                a.num("--rounds", 1.0) as usize,
            )
            .await?;
            println!("{text}");
        }
        "diff" => {
            if a.rest.len() != 2 {
                return Err("diff A/replies.jsonl B/replies.jsonl".into());
            }
            let ea = read_events(Path::new(&a.rest[0])).map_err(|e| e.to_string())?;
            let eb = read_events(Path::new(&a.rest[1])).map_err(|e| e.to_string())?;
            let profile = load_profile(a.get("--profile"))?;
            let rep = compare(&ea, &eb, &profile);
            if let Some(wp) = a.get("--write-profile") {
                // a self-check pair: what differed becomes (part of) the profile
                let mut p = profile.clone();
                frontier_replay::diff::merge_profile(
                    &mut p,
                    &frontier_replay::diff::profile_from(&rep, &ea),
                );
                std::fs::write(&wp, serde_json::to_string_pretty(&p).unwrap_or_default())
                    .map_err(|e| e.to_string())?;
            }
            let out = PathBuf::from(a.get("--out").unwrap_or_else(|| "diff_out".into()));
            print!(
                "{}",
                write_diff(&out, &rep, &a.rest[0], &a.rest[1]).map_err(|e| e.to_string())?
            );
        }
        "ah5" => {
            if a.rest.len() != 1 {
                return Err("ah5 REPLIES.jsonl [--sess S] [--conn C] [--slot-hex SLOT]".into());
            }
            let ev = read_events(Path::new(&a.rest[0])).map_err(|e| e.to_string())?;
            let (s, c, h) = (a.get("--sess"), a.get("--conn"), a.get("--slot-hex"));
            for l in frontier_replay::diff::ah5_dump(&ev, s.as_deref(), c.as_deref(), h.as_deref())
            {
                println!("{l}");
            }
        }
        "bench" => {
            let corpus = PathBuf::from(a.need("--corpus")?);
            let out = PathBuf::from(a.need("--out")?);
            let sp = spec(&a, &a.need("--server")?)?;
            let ns: Vec<usize> = a
                .get("--n")
                .unwrap_or("1".into())
                .split(',')
                .filter_map(|x| x.parse().ok())
                .collect();
            let speeds: Vec<f64> = a
                .get("--speed")
                .unwrap_or("1".into())
                .split(',')
                .filter_map(|x| x.parse().ok())
                .collect();
            let mut rows = Vec::new();
            for &n in &ns {
                let mut sel = selection(&a);
                sel.n = n;
                let picked = select(&corpus, &sel).map_err(|e| e.to_string())?;
                let ps = plans(&corpus, &picked, sel.clones).map_err(|e| e.to_string())?;
                for &sp_x in &speeds {
                    let name = format!("n{}x{}", ps.len(), sp_x);
                    let opts = Opts {
                        speed: sp_x,
                        keep_hex: false,
                        ..pacing(&a)
                    };
                    let o = run_against(&sp, ps.clone(), opts, &out.join(&name)).await?;
                    print_metrics(&name, &o.metrics);
                    rows.push(serde_json::json!({"name": name, "sessions": ps.len(), "speed": sp_x, "metrics": o.metrics}));
                }
            }
            std::fs::write(
                out.join("bench.json"),
                serde_json::to_string_pretty(&rows).unwrap_or_default(),
            )
            .map_err(|e| e.to_string())?;
        }
        "gate" => {
            let corpus = PathBuf::from(a.need("--corpus")?);
            let out = PathBuf::from(a.need("--out")?);
            let rust = a.need("--rust")?;
            let sel = selection(&a);
            let picked = select(&corpus, &sel).map_err(|e| e.to_string())?;
            let ps = plans(&corpus, &picked, sel.clones).map_err(|e| e.to_string())?;
            let profile = load_profile(a.get("--profile"))?;
            let py = run_against(
                &spec(&a, "python")?,
                ps.clone(),
                pacing(&a),
                &out.join("python"),
            )
            .await?;
            print_metrics("python", &py.metrics);
            let rs = run_against(&spec(&a, &rust)?, ps, pacing(&a), &out.join("rust")).await?;
            print_metrics("rust", &rs.metrics);
            let rep = compare(&py.events, &rs.events, &profile);
            print!(
                "{}",
                write_diff(&out, &rep, "python", "rust").map_err(|e| e.to_string())?
            );
            let clean = rep
                .keys
                .values()
                .all(|k| k.differs == 0 && k.missing == 0 && k.extra == 0);
            println!("GATE {}", if clean { "PASS" } else { "FAIL" });
            if !clean {
                std::process::exit(1);
            }
        }
        other => return Err(format!("unknown command {other}")),
    }
    Ok(())
}

fn load_profile(p: Option<String>) -> Result<Profile, String> {
    match p {
        None => Ok(Profile::default()),
        Some(p) => {
            serde_json::from_str(&std::fs::read_to_string(&p).map_err(|e| format!("{p}: {e}"))?)
                .map_err(|e| format!("{p}: {e}"))
        }
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    if let Err(e) = main_inner().await {
        eprintln!("frontier-replay: {e}");
        std::process::exit(2);
    }
}
