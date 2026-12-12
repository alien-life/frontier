//! Head-of-line: the failure that made the rewrite (NOTES_STALL.md STALL2-11/12: one Python thread per link, a tick before
//! every client frame, frames queued for minutes). Several hundred links on 127.0.0.1, one link whose handler is slow (a
//! blocking sleep inside `route`, so it even holds one of the server's worker threads), every other link sending a
//! frame every 50 ms and timing the echo. The other links' latency must stay flat. Plus a burst: one link sends 100
//! frames in one write and gets them handled in arrival order without waiting on anything else.
//!
//! The server runs on its own 4-worker runtime (a std thread), the clients on the test's runtime. Numbers are printed
//! (`cargo test -p frontier-server --test hol -- --nocapture`) and bounded loosely so a busy machine does not fail them.

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use serde_json::json;
use tokio::io::AsyncWriteExt;

const LINKS: usize = 300;
const PERIOD: Duration = Duration::from_millis(50);
const RUN: Duration = Duration::from_secs(4);
const SLOW_XUID: &str = "00000000000AAAAA";

fn xuid(i: usize) -> String {
    format!("{:016X}", 0x0009_F100_0000_0000u64 + i as u64)
}

struct ServerThread {
    funnel: std::net::SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ServerThread {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn server_thread(dir: std::path::PathBuf, router: Arc<EchoRouter>) -> ServerThread {
    let (addr_tx, addr_rx) = std::sync::mpsc::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let join = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let server = start(
                &dir,
                json!({"identity_from": ["127.0.0.1"], "max_connections": 1024, "bap_frame_log": true}),
                &[],
                |c| services_with(c, router),
            )
            .await;
            addr_tx.send(server.funnel).unwrap();
            let _ = stop_rx.await;
            server.shutdown().await;
        });
    });
    let funnel = addr_rx.recv().unwrap();
    ServerThread {
        funnel,
        stop: Some(stop_tx),
        join: Some(join),
    }
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

/// One measuring client: a frame every PERIOD carrying its send time; each echo gives one round trip (ms).
async fn client(
    addr: std::net::SocketAddr,
    x: String,
    base: Instant,
    until: Instant,
    out: Arc<Mutex<Vec<f64>>>,
) {
    let s = connect(addr, Some(&x)).await;
    let (mut rd, mut wr) = s.into_split();
    let out2 = out.clone();
    let reader = tokio::spawn(async move {
        let mut h = [0u8; 6];
        loop {
            use tokio::io::AsyncReadExt;
            if rd.read_exact(&mut h).await.is_err() {
                break;
            }
            let len = u32::from_be_bytes([h[2], h[3], h[4], h[5]]) as usize;
            let mut p = vec![0u8; len];
            if rd.read_exact(&mut p).await.is_err() {
                break;
            }
            // inner: msg u16 | id u32 | status u16 | body (u64 ns since base)
            let sent = u64::from_be_bytes(p[8..16].try_into().unwrap());
            let now = base.elapsed().as_nanos() as u64;
            out2.lock().unwrap().push((now - sent) as f64 / 1e6);
        }
    });
    let mut tick = tokio::time::interval(PERIOD);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut id = 0u32;
    while Instant::now() < until {
        tick.tick().await;
        id += 1;
        let t = base.elapsed().as_nanos() as u64;
        if wr
            .write_all(&frame(10, id, &t.to_be_bytes()))
            .await
            .is_err()
        {
            break;
        }
    }
    // the last echoes must arrive before the half-close: a peer close ends the link and drops its queued output
    tokio::time::sleep(Duration::from_millis(1000)).await;
    drop(wr);
    let _ = tokio::time::timeout(Duration::from_secs(5), reader).await;
}

#[derive(Clone, Copy, PartialEq)]
enum Slow {
    None,
    InLinkActor,
    OwnActor,
}

async fn measure(mode: Slow) -> (Vec<f64>, usize) {
    let with_slow = mode != Slow::None;
    let dir = run_dir("hol");
    let router = Arc::new(EchoRouter {
        slow_in_own_actor: mode == Slow::OwnActor,
        ..Default::default()
    });
    router
        .slow_xuid
        .lock()
        .unwrap()
        .insert(SLOW_XUID.into(), Duration::from_millis(200));
    let srv = server_thread(dir.clone(), router.clone());
    let base = Instant::now();
    let until = base + RUN;
    let rtts = Arc::new(Mutex::new(Vec::new()));
    let mut tasks = Vec::new();
    // the slow link: a frame every 10 ms, each taking 200 ms of blocking work on the server
    if with_slow {
        let mut s = connect(srv.funnel, Some(SLOW_XUID)).await;
        tasks.push(tokio::spawn(async move {
            while Instant::now() < until {
                if s.write_all(&frame(10, 1, &0u64.to_be_bytes()))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            drop(s);
        }));
    }
    for i in 0..LINKS {
        tasks.push(tokio::spawn(client(
            srv.funnel,
            xuid(i),
            base,
            until,
            rtts.clone(),
        )));
    }
    for t in tasks {
        let _ = t.await;
    }
    // Every link must have opened: counted by the router (link_opened), not by the log's bap_open lines (a log line can
    // be dropped when the writer thread is starved: log_queue full under a concurrent build load), and waited for with a
    // generous bound (a starved runtime opens late, not never). What this proves is unchanged: no connection is lost.
    let want = LINKS + usize::from(with_slow);
    let t0 = std::time::Instant::now();
    while router.opened.lock().unwrap().len() < want && t0.elapsed() < Duration::from_secs(60) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let opened = router.opened.lock().unwrap().len();
    drop(srv);
    let v = rtts.lock().unwrap().clone();
    let lines = log_lines(&dir);
    for l in events(&lines, "bap_link_stats")
        .iter()
        .filter(|l| l["frame_max_s"].as_f64().unwrap_or(0.0) > 0.1)
    {
        eprintln!(
            "  slow link stats: frames={} frame_max_s={} wait_max_s={} buffered_max={}",
            l["frames"], l["frame_max_s"], l["wait_max_s"], l["buffered_max"]
        );
    }
    let mut why: std::collections::BTreeMap<String, usize> = Default::default();
    for l in events(&lines, "refused")
        .iter()
        .chain(events(&lines, "tcp_close").iter())
    {
        *why.entry(format!(
            "{} {}",
            l["event"],
            l.get("why").or(l.get("reason")).unwrap_or(&json!(""))
        ))
        .or_default() += 1;
    }
    eprintln!(
        "  tcp_open={} bap_open={} opened(router)={opened} log_dropped={:?} ends={why:?}",
        events(&lines, "tcp_open").len(),
        events(&lines, "bap_open").len(),
        events(&lines, "stop")
            .first()
            .map(|l| l["log_dropped"].clone())
    );
    let _ = std::fs::remove_dir_all(&dir);
    (v, opened)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn other_links_stay_flat_while_one_link_is_slow() {
    let expected = LINKS as f64 * RUN.as_secs_f64() / PERIOD.as_secs_f64();
    let mut rows = Vec::new();
    for (mode, label) in [
        (Slow::None, "baseline"),
        (Slow::OwnActor, "slow link, game actor on its own thread"),
        (
            Slow::InLinkActor,
            "slow link, blocking inside its LinkActor (anti-pattern)",
        ),
    ] {
        let (mut v, opened) = measure(mode).await;
        // Every link must open in the healthy modes. The anti-pattern mode blocks an I/O worker on purpose, which can starve
        // the accept loop on a loaded machine (2026-10-28: 299/301 while a replay load ran beside it); like its latencies below,
        // its open count is reported, not asserted.
        if mode == Slow::InLinkActor {
            eprintln!("  anti-pattern opened {opened} of {}", LINKS + 1);
        } else {
            assert_eq!(opened, LINKS + usize::from(mode != Slow::None));
        }
        let row = (
            label,
            v.len(),
            pct(&mut v, 0.5),
            pct(&mut v, 0.99),
            pct(&mut v, 1.0),
        );
        eprintln!("HOL {LINKS} links, a frame every {PERIOD:?} for {RUN:?} (expect ~{expected:.0}): {}: n={} p50={:.2} ms p99={:.2} ms max={:.2} ms",
                  row.0, row.1, row.2, row.3, row.4);
        rows.push((mode, row));
    }
    for (mode, (label, n, p50, p99, _)) in rows {
        // the anti-pattern row is reported, not asserted: it shows what blocking inside a LinkActor costs others
        if mode != Slow::InLinkActor {
            assert!(n as f64 > expected * 0.9, "{label}: frames lost ({n})");
            assert!(p99 < 50.0, "{label}: p99 {p99:.2} ms (goal < 50 ms)");
            assert!(p50 < 10.0, "{label}: p50 {p50:.2} ms");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_burst_of_100_frames_is_handled_in_arrival_order() {
    let dir = run_dir("burst");
    let router = Arc::new(EchoRouter {
        record: true,
        ..Default::default()
    });
    router
        .slow_xuid
        .lock()
        .unwrap()
        .insert(SLOW_XUID.into(), Duration::from_millis(200));
    let srv = server_thread(dir.clone(), router.clone());
    // a slow link busy at the same time
    let mut slow = connect(srv.funnel, Some(SLOW_XUID)).await;
    slow.write_all(
        &(0..20u32)
            .flat_map(|i| frame(10, i, b""))
            .collect::<Vec<u8>>(),
    )
    .await
    .unwrap();
    let mut s = connect(srv.funnel, Some(&xuid(1))).await;
    s.write_all(&frame(250, 0, b"")).await.unwrap(); // the link is up
    read_frame(&mut s).await.unwrap();
    let burst: Vec<u8> = (1..=100u32)
        .flat_map(|i| frame(10, i, &i.to_be_bytes()))
        .collect();
    let t0 = Instant::now();
    s.write_all(&burst).await.unwrap();
    let mut ids = Vec::new();
    for _ in 0..100 {
        ids.push(read_frame(&mut s).await.unwrap().1);
    }
    let took = t0.elapsed();
    let handled: Vec<u32> = router
        .seen
        .lock()
        .unwrap()
        .iter()
        .filter(|x| x.1 == 10 && x.0 == "t00002")
        .map(|x| x.2)
        .collect();
    eprintln!("burst: 100 frames in one write, all 100 answered in {:.2} ms (a 200 ms/frame link busy meanwhile)", took.as_secs_f64() * 1e3);
    assert_eq!(handled, (1..=100).collect::<Vec<_>>());
    assert_eq!(ids, (1..=100).collect::<Vec<_>>());
    assert!(took < Duration::from_millis(150), "burst took {took:?}");
    drop(slow);
    drop(srv);
    let _ = std::fs::remove_dir_all(&dir);
}
