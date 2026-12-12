//! Procedures over the parts: pick sessions, replay them against a running server, run a server + replay + numbers, the
//! Python-vs-Python self-check, the load bench and the gate (NOTES_V3 V3-6).

use crate::client::{run_session, session_xuid, Ev, Opts, Plan, Recorder};
use crate::corpus::{load_conns, load_sessions};
use crate::diff::{compare, merge_profile, profile_from, summary_text, DiffReport, Profile};
use crate::metrics::{add_server_log, from_events, RunMetrics};
use crate::model::SessionInfo;
use crate::server::{Server, ServerSpec};
use std::collections::HashSet;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;

#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub sessions: Vec<String>,
    pub n: usize,
    pub min_messages: usize,
    pub source_filter: Option<String>,
    /// extra copies of every picked session under other XUIDs (load runs)
    pub clones: usize,
    /// skip this many eligible sessions before picking (a different sample)
    pub skip: usize,
}

/// The sessions to replay: named ones, else the first `n` replayable ones with distinct XUIDs (one console per XUID at a time).
pub fn select(corpus: &Path, sel: &Selection) -> std::io::Result<Vec<SessionInfo>> {
    let all = load_sessions(corpus)?;
    if !sel.sessions.is_empty() {
        return Ok(all
            .into_iter()
            .filter(|s| sel.sessions.contains(&s.id))
            .collect());
    }
    let mut seen = HashSet::new();
    Ok(all
        .into_iter()
        .filter(|s| {
            s.replayable && s.messages >= sel.min_messages.max(1) && s.xuid != "0000000000000000"
        })
        .filter(|s| {
            sel.source_filter
                .as_ref()
                .is_none_or(|f| s.source.contains(f.as_str()))
        })
        .filter(|s| seen.insert(s.xuid.clone()))
        .skip(sel.skip)
        .take(sel.n.max(1))
        .collect())
}

pub fn plans(corpus: &Path, picked: &[SessionInfo], clones: usize) -> std::io::Result<Vec<Plan>> {
    let mut conns = load_conns(corpus, picked)?;
    let mut out = Vec::new();
    for (i, s) in picked.iter().enumerate() {
        let cs = conns.remove(&s.id).unwrap_or_default();
        let xuid = session_xuid(s);
        out.push(Plan {
            label: format!("s{i:03}"),
            info: s.clone(),
            conns: cs.clone(),
            xuid,
            clone_of: None,
        });
        for k in 0..clones {
            // clone XUIDs: 0009F1F0 then a running number (never a real console: real ones are 0009F100000000xx)
            let cx = 0x0009_F1F0_0000_0000 | ((i as u64) << 12) | (k as u64 + 1);
            out.push(Plan {
                label: format!("s{i:03}c{k:02}"),
                info: s.clone(),
                conns: cs.clone(),
                xuid: cx,
                clone_of: Some(xuid),
            });
        }
    }
    Ok(out)
}

/// Replays `plans` concurrently against `opts.addr`; the recording goes to `out` (replies.jsonl). -> the events.
pub async fn replay(plans: Vec<Plan>, opts: Opts, out: &Path) -> std::io::Result<Vec<Ev>> {
    std::fs::create_dir_all(out)?;
    let base = Instant::now();
    let (rec, mut rx) = Recorder::new(base);
    let opts = Arc::new(opts);
    let mut tasks = Vec::new();
    for p in plans {
        tasks.push(tokio::spawn(run_session(
            p,
            opts.clone(),
            rec.clone(),
            base,
        )));
    }
    drop(rec);
    let path = out.join("replies.jsonl");
    let writer = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<Ev>> {
        let mut w = BufWriter::new(std::fs::File::create(path)?);
        let mut all = Vec::new();
        while let Some(e) = rx.blocking_recv() {
            serde_json::to_writer(&mut w, &e)?;
            w.write_all(b"\n")?;
            all.push(e);
        }
        w.flush()?;
        Ok(all)
    });
    for t in tasks {
        let _ = t.await;
    }
    writer.await.map_err(std::io::Error::other)?
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub dir: PathBuf,
    pub events: Vec<Ev>,
    pub metrics: RunMetrics,
}

/// Starts a server, replays, stops it, measures. Its directory: `<out>/server/` (run dir, log, state copy) + replies.jsonl +
/// metrics.json.
pub async fn run_against(
    spec: &ServerSpec,
    plans: Vec<Plan>,
    opts: Opts,
    out: &Path,
) -> Result<RunOutcome, String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut srv = Server::start(spec, &out.join("server")).await?;
    let opts = Opts {
        addr: format!("127.0.0.1:{}", srv.port)
            .parse()
            .map_err(|e| format!("{e}"))?,
        ..opts
    };
    let before = srv.usage();
    let t0 = Instant::now();
    let res = replay(plans, opts, out).await;
    let wall = t0.elapsed().as_secs_f64();
    tokio::time::sleep(Duration::from_millis(300)).await; // the server's last log lines
    let after = srv.usage();
    srv.stop().await;
    let events = res.map_err(|e| e.to_string())?;
    let mut m = from_events(&events);
    m.wall_s = wall;
    if let (Some((c0, _)), Some((c1, peak))) = (before, after) {
        m.server_cpu_s = c1 - c0;
        m.server_mem_peak_mb = peak as f64 / 1048576.0;
    }
    let _ = add_server_log(&mut m, &srv.log_path(), &events);
    let _ = std::fs::write(
        out.join("metrics.json"),
        serde_json::to_string_pretty(&m).unwrap_or_default(),
    );
    Ok(RunOutcome {
        dir: out.to_path_buf(),
        events,
        metrics: m,
    })
}

pub fn write_diff(out: &Path, rep: &DiffReport, a: &str, b: &str) -> std::io::Result<String> {
    std::fs::create_dir_all(out)?;
    std::fs::write(
        out.join("diff.json"),
        serde_json::to_string_pretty(rep).map_err(std::io::Error::other)?,
    )?;
    let text = summary_text(rep, a, b);
    std::fs::write(out.join("diff.txt"), &text)?;
    Ok(text)
}

/// Python vs Python (two runs, fresh state each): the differences between them ARE the nondeterminism -> a profile.
pub async fn self_check(
    spec: &ServerSpec,
    plans: Vec<Plan>,
    opts: Opts,
    out: &Path,
    rounds: usize,
) -> Result<(Profile, String), String> {
    let a = run_against(spec, plans.clone(), opts.clone(), &out.join("a")).await?;
    let mut profile = Profile::default();
    let mut text = String::new();
    for r in 0..rounds.max(1) {
        let b = run_against(
            spec,
            plans.clone(),
            opts.clone(),
            &out.join(format!("b{r}")),
        )
        .await?;
        let rep = compare(&a.events, &b.events, &Profile::default());
        merge_profile(&mut profile, &profile_from(&rep, &a.events));
        text = write_diff(
            &out.join(format!("raw{r}")),
            &rep,
            "python-a",
            &format!("python-b{r}"),
        )
        .map_err(|e| e.to_string())?;
    }
    // the check of the check: a third run compared under the profile must be clean
    let c = run_against(spec, plans, opts, &out.join("c")).await?;
    let rep = compare(&a.events, &c.events, &profile);
    let after = write_diff(&out.join("normalised"), &rep, "python-a", "python-c")
        .map_err(|e| e.to_string())?;
    std::fs::write(
        out.join("profile.json"),
        serde_json::to_string_pretty(&profile).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    Ok((
        profile,
        format!("raw (before the profile):\n{text}\nnormalised (a third run):\n{after}"),
    ))
}
