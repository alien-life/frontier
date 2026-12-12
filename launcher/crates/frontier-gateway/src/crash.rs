//! CR: the receiving end of the launchers' crash reports (frontier-proto/src/report.rs; research/playtest/pt_20261020/NOTES_CR.md).
//! A report connection opens with `ReportHello` instead of `Hello`: the ticket is checked like a game sign-in, but no session is
//! registered, no manifest is sent and the game server need not be up. The bundle is stored as it came (zstd, never opened here)
//! beside a small JSON file whose identity fields (aid, xuid, gamertag) come from the verified ticket, never from the launcher.
//!
//! Store: `<dir>/<id>.zst` + `<id>.json`, id = `<UTC stamp>-a<aid>-<8 hex>`, so names sort by time and carry the account. Caps:
//! one report <= `max_report` bytes, the store <= `max_store` bytes (the oldest reports are removed first), `per_day` reports per
//! account in any 24 hours, two uploads at a time. Unset (`--crash-reports` not given) = every report is refused with
//! `reports_off` and the launcher keeps it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use frontier_proto::frames::{write_control, Control};
use frontier_proto::report::{code, ReportInfo, ZSTD_MAGIC};
use frontier_proto::{ticket, PROTO};
use quinn::{Connection, RecvStream, SendStream, VarInt};
use sha2::Digest as _;
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::Shared;

/// How long the bundle may take to arrive, and the reply after it.
const BODY_TIMEOUT: Duration = Duration::from_secs(120);
const CLOSE_WAIT: Duration = Duration::from_secs(1);
/// Uploads at a time (the gateway runs with MemoryMax=128M; each holds its bundle in memory).
const CONCURRENT: usize = 2;

#[derive(Clone, Debug)]
pub struct CrashCfg {
    pub dir: PathBuf,
    pub max_report: u64,
    pub max_store: u64,
    pub per_day: u32,
}

impl CrashCfg {
    /// The defaults behind `--crash-reports <dir>`: 4 MB a report, 512 MB in all, 10 a day per account.
    pub fn new(dir: PathBuf) -> CrashCfg {
        CrashCfg { dir, max_report: 4 << 20, max_store: 512 << 20, per_day: 10 }
    }
}

pub struct CrashStore {
    cfg: CrashCfg,
    slots: Semaphore,
    write: tokio::sync::Mutex<()>,
}

impl CrashStore {
    pub fn new(cfg: CrashCfg) -> Result<CrashStore> {
        std::fs::create_dir_all(&cfg.dir).with_context(|| format!("crash report directory {}", cfg.dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&cfg.dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(CrashStore { cfg, slots: Semaphore::new(CONCURRENT), write: tokio::sync::Mutex::new(()) })
    }

    pub fn cfg(&self) -> &CrashCfg {
        &self.cfg
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// "YYYYMMDDTHHMMSSZ" of a unix time (the launcher's session ids have the same shape).
pub fn stamp(t: i64) -> String {
    let (days, rem) = (t.div_euclid(86400), t.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", rem / 3600, rem / 60 % 60, rem % 60)
}

/// The ids in the store, oldest first, with the bytes each one holds (bundle + meta).
fn entries(dir: &Path) -> Vec<(String, u64)> {
    let mut by_id: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".zst").or_else(|| name.strip_suffix(".json")) else { continue };
            if !valid_id(id) {
                continue;
            }
            *by_id.entry(id.to_string()).or_default() += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    by_id.into_iter().collect()
}

/// `<16-char stamp>-a<digits>-<8 hex>`.
pub fn valid_id(id: &str) -> bool {
    let mut p = id.splitn(3, '-');
    let (Some(s), Some(a), Some(r)) = (p.next(), p.next(), p.next()) else { return false };
    s.len() == 16
        && s.ends_with('Z')
        && s.as_bytes()[8] == b'T'
        && a.len() > 1
        && a.starts_with('a')
        && a[1..].bytes().all(|b| b.is_ascii_digit())
        && r.len() == 8
        && r.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Reports of `aid` stored at or after `since` (a stamp).
fn count_since(dir: &Path, aid: u64, since: &str) -> u32 {
    let tag = format!("-a{aid}-");
    entries(dir).iter().filter(|(id, _)| id.as_str() >= since && id.contains(&tag)).count() as u32
}

/// Removes the oldest reports until `incoming` more bytes fit under `max`.
fn make_room(dir: &Path, max: u64, incoming: u64) {
    let list = entries(dir);
    let mut total: u64 = list.iter().map(|(_, n)| n).sum();
    for (id, n) in list {
        if total + incoming <= max {
            break;
        }
        let _ = std::fs::remove_file(dir.join(format!("{id}.zst")));
        let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
        total = total.saturating_sub(n);
        tracing::info!(id = %id, "crash report removed (store cap)");
    }
}

fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("part");
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

async fn refuse(mut send: SendStream, conn: &Connection, remote: &SocketAddr, code: &str, message: &str) {
    tracing::info!(%remote, code, "crash report refused");
    let _ = write_control(&mut send, &Control::Error { code: code.into(), message: message.into() }).await;
    let _ = send.finish();
    let _ = timeout(CLOSE_WAIT, send.stopped()).await;
    conn.close(VarInt::from_u32(0), code.as_bytes());
}

/// Serves a report connection whose first frame was `first` (a `ReportHello`), to the end of the connection.
pub async fn serve(first: Control, mut send: SendStream, mut recv: RecvStream, conn: Connection, shared: Arc<Shared>, remote: SocketAddr) {
    let Control::ReportHello { proto, launcher_version, ticket: tkt, info, size, sha256 } = first else {
        return refuse(send, &conn, &remote, "proto", "expected a report hello").await;
    };
    if proto != PROTO {
        return refuse(send, &conn, &remote, "proto", &format!("protocol {proto} is not supported; this gateway speaks {PROTO}")).await;
    }
    let claims = match ticket::verify(&tkt, &shared.site_key, now_unix()) {
        Ok(c) => c,
        Err(e) => return refuse(send, &conn, &remote, "bad_ticket", &e.to_string()).await,
    };
    let Some(store) = shared.crash.as_ref() else {
        return refuse(send, &conn, &remote, code::OFF, "This server does not take crash reports yet. The report stays on your computer.").await;
    };
    let cfg = store.cfg();
    if size == 0 || size > cfg.max_report || size > cfg.max_store {
        return refuse(send, &conn, &remote, code::SIZE, &format!("A crash report may be at most {} MB.", cfg.max_report >> 20)).await;
    }
    let since = stamp(now_unix() - 86_400);
    if count_since(&cfg.dir, claims.aid, &since) >= cfg.per_day {
        return refuse(send, &conn, &remote, code::RATE, "This account has sent the most crash reports a day allows. The report stays on your computer.").await;
    }
    let Ok(_slot) = store.slots.try_acquire() else {
        return refuse(send, &conn, &remote, code::BUSY, "The server is taking other crash reports. Try again in a minute.").await;
    };
    if write_control(&mut send, &Control::ReportGo { max_bytes: cfg.max_report }).await.is_err() {
        return;
    }
    let mut body = vec![0u8; size as usize];
    match timeout(BODY_TIMEOUT, recv.read_exact(&mut body)).await {
        Ok(Ok(_)) => {}
        _ => return refuse(send, &conn, &remote, code::BAD, "The crash report did not arrive in full.").await,
    }
    let digest: String = sha2::Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
    if body[..4.min(body.len())] != ZSTD_MAGIC || !digest.eq_ignore_ascii_case(&sha256) {
        return refuse(send, &conn, &remote, code::BAD, "The crash report arrived damaged.").await;
    }
    let info: ReportInfo = info.clamped();
    let now = now_unix();
    let rand = crate::identity::random_hex16().map(|h| h[..8].to_string()).unwrap_or_else(|_| format!("{:08x}", now as u32));
    let id = format!("{}-a{}-{rand}", stamp(now), claims.aid);
    let meta = serde_json::json!({
        "id": id,
        "received": stamp(now),
        "aid": claims.aid,
        "xuid": claims.xuid.to_ascii_uppercase(),
        "tag": claims.tag,
        "launcher_version": launcher_version.chars().take(64).collect::<String>(),
        "info": info,
        "size": size,
        "sha256": digest,
    });
    let stored = {
        let _w = store.write.lock().await;
        let dir = cfg.dir.clone();
        let (zst, js) = (dir.join(format!("{id}.zst")), dir.join(format!("{id}.json")));
        let meta_bytes = serde_json::to_vec_pretty(&meta).unwrap_or_default();
        let max = cfg.max_store;
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            make_room(&dir, max, body.len() as u64 + meta_bytes.len() as u64);
            write_private(&zst, &body)?;
            write_private(&js, &meta_bytes)
        })
        .await
        .map_err(std::io::Error::other)
        .and_then(|r| r)
    };
    if let Err(e) = stored {
        tracing::error!(error = %e, "crash report not written");
        return refuse(send, &conn, &remote, "server_error", "The server could not store the crash report.").await;
    }
    tracing::info!(%remote, aid = claims.aid, tag = %claims.tag, id = %id, kind = %info.kind, session = %info.session, size, "crash report stored");
    let _ = write_control(&mut send, &Control::ReportStored { id }).await;
    let _ = send.finish();
    let _ = timeout(CLOSE_WAIT, send.stopped()).await;
    conn.close(VarInt::from_u32(0), b"report stored");
}

/// The stored reports' meta files, oldest first (`frontier-gateway crash-list`).
pub fn list(dir: &Path) -> Vec<serde_json::Value> {
    entries(dir)
        .into_iter()
        .filter_map(|(id, _)| std::fs::read(dir.join(format!("{id}.json"))).ok().and_then(|b| serde_json::from_slice(&b).ok()))
        .collect()
}

/// One line per report: id, gamertag, xuid, kind, size, session, launcher, reason.
pub fn list_lines(dir: &Path) -> Vec<String> {
    list(dir)
        .iter()
        .map(|m| {
            let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
            let i = &m["info"];
            format!(
                "{}  {:<15} {}  {:<14} {:>8}  session {}  launcher {}  {}{}",
                s(&m["id"]),
                s(&m["tag"]),
                s(&m["xuid"]),
                s(&i["kind"]),
                m["size"].as_u64().unwrap_or(0),
                s(&i["session"]),
                s(&i["launcher"]),
                s(&i["reason"]),
                if s(&i["note"]).is_empty() { String::new() } else { format!("  note: {}", s(&i["note"])) }
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_and_ids() {
        assert_eq!(stamp(0), "19700101T000000Z");
        assert_eq!(stamp(1_792_540_800), "20261021T000000Z");
        assert!(valid_id("20261020T231500Z-a12-0011aabb"));
        assert!(!valid_id("20261020T231500Z-a12-0011aab"));
        assert!(!valid_id("../../etc/passwd"));
        assert!(!valid_id("20261020T231500Z-12-0011aabb"));
    }

    #[test]
    fn store_cap_and_rate_count() {
        let dir = std::env::temp_dir().join(format!("fg-crash-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (i, aid) in [(1, 7u64), (2, 7), (3, 8)] {
            let id = format!("2026102{i}T000000Z-a{aid}-0000000{i}");
            std::fs::write(dir.join(format!("{id}.zst")), vec![0u8; 100]).unwrap();
            std::fs::write(dir.join(format!("{id}.json")), b"{}").unwrap();
        }
        std::fs::write(dir.join("stray.txt"), b"x").unwrap();
        assert_eq!(entries(&dir).len(), 3);
        assert_eq!(count_since(&dir, 7, "20261021T000000Z"), 2);
        assert_eq!(count_since(&dir, 7, "20261022T000000Z"), 1);
        assert_eq!(count_since(&dir, 8, "20261021T000000Z"), 1);
        // 3 x 102 bytes stored; 150 more under a 360-byte cap: the oldest goes
        make_room(&dir, 360, 150);
        let left: Vec<String> = entries(&dir).into_iter().map(|e| e.0).collect();
        assert_eq!(left, ["20261022T000000Z-a7-00000002", "20261023T000000Z-a8-00000003"]);
        assert!(dir.join("stray.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
