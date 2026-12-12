//! State files: `destiny_re/server/sre_server/statefile.py`'s rules, and a Store actor that writes behind on the blocking
//! pool so no link or instance ever waits for a disk.
//!
//! - [`write_json_atomic`]: a unique temp file in the same directory, fsync, (keep_prev: the current file hard-linked to
//!   `path.prev` first), rename over `path`, fsync of the directory. Mode 0644.
//! - [`read_json`]: the main file, else `path.prev` when the main file exists but does not parse; a missing main file is a
//!   fresh start even when a `.prev` exists (deleting the file is how a state is reset).
//! - [`set_aside`]: a damaged file moves to `path.corrupt-<UTC stamp>[.n]`.
//! - [`Store`]: `write(path, doc)` returns at once; per path at most one write is in flight, and writes that arrive
//!   meanwhile coalesce to the newest document (write-behind). `flush().await` waits until everything queued is on disk.
//!
//! Text differences from the Python's `json.dumps(indent=1)`: non-ASCII is written as UTF-8 (Python: `\uXXXX`) and
//! floats in Rust's shortest form; both read back as the same JSON.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

use frontier_actor::{spawn, Actor, Addr, Ctx, MailboxOpts};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::oneshot;

use crate::fields;
use crate::log::Logger;

static TMP_SERIAL: AtomicU64 = AtomicU64::new(0);

fn temp_name(dir: &Path, base: &str) -> PathBuf {
    let n = TMP_SERIAL.fetch_add(1, Relaxed);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    dir.join(format!(".{base}.{}.{n}.{t:08x}.tmp", std::process::id()))
}

/// `json.dumps(obj, indent=1)`-shaped bytes.
pub fn to_json_indent1(doc: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
    let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
    let _ = doc.serialize(&mut ser);
    out
}

fn fsync_dir(d: &Path) {
    if let Ok(f) = std::fs::File::open(d) {
        let _ = f.sync_all();
    }
}

/// statefile.py `_keep_prev`: `path.prev` becomes a hard link to the current file; failures are ignored.
fn keep_prev(path: &Path, dir: &Path, base: &str) {
    let tmp = temp_name(dir, base);
    if std::fs::hard_link(path, &tmp).is_ok() {
        let mut prev = path.as_os_str().to_owned();
        prev.push(".prev");
        if std::fs::rename(&tmp, PathBuf::from(prev)).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// statefile.py `write_json`. Blocking: call it on the blocking pool (the Store does).
pub fn write_json_atomic(path: &Path, data: &[u8], keep_prev_copy: bool) -> std::io::Result<()> {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let dir = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/"));
    let base = path
        .file_name()
        .map(|b| b.to_string_lossy().into_owned())
        .unwrap_or_default();
    std::fs::create_dir_all(&dir)?;
    let tmp = temp_name(&dir, &base);
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644));
        }
        if keep_prev_copy && path.exists() {
            keep_prev(&path, &dir, &base);
        }
        std::fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result?;
    fsync_dir(&dir);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Main,
    Prev,
}

/// statefile.py `read_json` -> (doc, source, why the main file was not used).
pub fn read_json(path: &Path) -> (Option<Value>, Option<Source>, Option<String>) {
    if !path.exists() {
        return (None, None, None);
    }
    let load = |p: &Path| -> Result<Value, String> {
        let text = std::fs::read(p).map_err(|e| format!("OSError: {e}"))?;
        serde_json::from_slice(&text).map_err(|e| format!("JSONDecodeError: {e}"))
    };
    match load(path) {
        Ok(doc) => (Some(doc), Some(Source::Main), None),
        Err(error) => {
            let mut prev = path.as_os_str().to_owned();
            prev.push(".prev");
            let prev = PathBuf::from(prev);
            match prev.exists().then(|| load(&prev)) {
                Some(Ok(doc)) => (Some(doc), Some(Source::Prev), Some(error)),
                _ => (None, None, Some(error)),
            }
        }
    }
}

/// statefile.py `set_aside`. -> the new name.
pub fn set_aside(path: &Path) -> Option<PathBuf> {
    if !path.exists() {
        return None;
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let stamp = utc_stamp(secs);
    let base = format!("{}.corrupt-{stamp}", path.display());
    let mut new = PathBuf::from(&base);
    let mut n = 0;
    while new.exists() {
        n += 1;
        new = PathBuf::from(format!("{base}.{n}"));
    }
    std::fs::rename(path, &new).ok()?;
    Some(new)
}

/// yyyymmddTHHMMSSZ from unix seconds (civil-from-days, H. Hinnant).
pub fn utc_stamp(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

type Done = oneshot::Sender<Result<(), String>>;

pub enum StoreMsg {
    Write {
        path: PathBuf,
        data: Vec<u8>,
        keep_prev: bool,
        done: Option<Done>,
    },
    Written {
        path: PathBuf,
        result: Result<(), String>,
    },
    Flush(oneshot::Sender<()>),
}

struct Pending {
    data: Vec<u8>,
    keep_prev: bool,
    waiters: Vec<Done>,
}

pub struct StoreActor {
    log: Logger,
    in_flight: HashMap<PathBuf, Vec<Done>>,
    queued: HashMap<PathBuf, Pending>,
    flushes: Vec<oneshot::Sender<()>>,
    pub writes: u64,
    pub coalesced: u64,
    pub errors: u64,
}

impl StoreActor {
    fn start(&mut self, path: PathBuf, p: Pending, ctx: &mut Ctx<Self>) {
        let Some(me) = ctx.addr() else { return };
        self.in_flight.insert(path.clone(), p.waiters);
        self.writes += 1;
        tokio::spawn(async move {
            let path2 = path.clone();
            let result = tokio::task::spawn_blocking(move || {
                write_json_atomic(&path2, &p.data, p.keep_prev)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
            // the wait policy: the result must reach the store (its mailbox only holds writes, never waits on a link)
            let _ = me.send(StoreMsg::Written { path, result }).await;
        });
    }

    fn idle(&self) -> bool {
        self.in_flight.is_empty() && self.queued.is_empty()
    }
}

impl Actor for StoreActor {
    type Msg = StoreMsg;
    fn handle(&mut self, msg: StoreMsg, ctx: &mut Ctx<Self>) {
        match msg {
            StoreMsg::Write {
                path,
                data,
                keep_prev,
                done,
            } => {
                if self.in_flight.contains_key(&path) {
                    let entry = self.queued.entry(path).or_insert_with(|| Pending {
                        data: Vec::new(),
                        keep_prev,
                        waiters: Vec::new(),
                    });
                    if !entry.data.is_empty() {
                        self.coalesced += 1;
                    }
                    entry.data = data;
                    entry.keep_prev = keep_prev;
                    entry.waiters.extend(done);
                } else {
                    self.start(
                        path,
                        Pending {
                            data,
                            keep_prev,
                            waiters: done.into_iter().collect(),
                        },
                        ctx,
                    );
                }
            }
            StoreMsg::Written { path, result } => {
                if let Err(e) = &result {
                    self.errors += 1;
                    self.log.write(
                        "store_error",
                        fields![("path", path.display().to_string()), ("error", e.as_str())],
                    );
                }
                for w in self.in_flight.remove(&path).unwrap_or_default() {
                    let _ = w.send(result.clone());
                }
                if let Some(next) = self.queued.remove(&path) {
                    self.start(path, next, ctx);
                }
                if self.idle() {
                    for f in self.flushes.drain(..) {
                        let _ = f.send(());
                    }
                }
            }
            StoreMsg::Flush(tx) => {
                if self.idle() {
                    let _ = tx.send(());
                } else {
                    self.flushes.push(tx);
                }
            }
        }
    }
}

/// The store's address.
#[derive(Clone)]
pub struct Store {
    addr: Addr<StoreActor>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("store mailbox full")]
    Full,
    #[error("store gone")]
    Gone,
    #[error("write failed: {0}")]
    Write(String),
}

impl Store {
    pub fn spawn(log: Logger, capacity: usize) -> Store {
        let actor = StoreActor {
            log,
            in_flight: HashMap::new(),
            queued: HashMap::new(),
            flushes: Vec::new(),
            writes: 0,
            coalesced: 0,
            errors: 0,
        };
        let (addr, _) = spawn(actor, MailboxOpts::new("store", capacity));
        Store { addr }
    }

    /// Queues `doc` for `path` (keep_prev, as every Python caller of write_json does by default). Never waits.
    pub fn write(&self, path: impl Into<PathBuf>, doc: &Value) -> Result<(), StoreError> {
        self.send(path.into(), to_json_indent1(doc), true, None)
    }

    /// As `write`, and waits for this document (or a newer one of the same path) to be on disk.
    pub async fn write_and_wait(
        &self,
        path: impl Into<PathBuf>,
        doc: &Value,
    ) -> Result<(), StoreError> {
        let (tx, rx) = oneshot::channel();
        self.send(path.into(), to_json_indent1(doc), true, Some(tx))?;
        rx.await
            .map_err(|_| StoreError::Gone)?
            .map_err(StoreError::Write)
    }

    fn send(
        &self,
        path: PathBuf,
        data: Vec<u8>,
        keep_prev: bool,
        done: Option<Done>,
    ) -> Result<(), StoreError> {
        self.addr
            .try_send(StoreMsg::Write {
                path,
                data,
                keep_prev,
                done,
            })
            .map_err(|e| match e {
                frontier_actor::SendError::Full(_) => StoreError::Full,
                frontier_actor::SendError::Closed(_) => StoreError::Gone,
            })
    }

    /// Waits until every write queued before is on disk.
    pub async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        if self.addr.send(StoreMsg::Flush(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// Reads on the blocking pool.
    pub async fn read(path: PathBuf) -> (Option<Value>, Option<Source>, Option<String>) {
        tokio::task::spawn_blocking(move || read_json(&path))
            .await
            .unwrap_or((None, None, Some("read task failed".into())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::BlobPolicy;
    use serde_json::json;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("frontier-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn atomic_write_prev_and_fallback() {
        let d = dir("atomic");
        let p = d.join("accounts.json");
        assert_eq!(read_json(&p), (None, None, None));
        write_json_atomic(&p, &to_json_indent1(&json!({"v": 1})), true).unwrap();
        assert!(!d.join("accounts.json.prev").exists());
        write_json_atomic(&p, &to_json_indent1(&json!({"v": 2})), true).unwrap();
        assert_eq!(
            read_json(&d.join("accounts.json.prev")).0,
            Some(json!({"v": 1}))
        );
        assert_eq!(
            read_json(&p),
            (Some(json!({"v": 2})), Some(Source::Main), None)
        );
        std::fs::write(&p, b"{broken").unwrap();
        let (doc, src, err) = read_json(&p);
        assert_eq!((doc, src), (Some(json!({"v": 1})), Some(Source::Prev)));
        assert!(err.unwrap().starts_with("JSONDecodeError"));
        let aside = set_aside(&p).unwrap();
        assert!(aside.to_string_lossy().contains("accounts.json.corrupt-"));
        assert_eq!(read_json(&p), (None, None, None)); // missing main = fresh start, .prev ignored
        let leftovers: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        assert_eq!(
            String::from_utf8(to_json_indent1(&json!({"a": [1]}))).unwrap(),
            "{\n \"a\": [\n  1\n ]\n}"
        );
    }

    #[test]
    fn stamp() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(1_793_145_600 + 3661), "20261028T010101Z");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn store_coalesces_and_flushes() {
        let d = dir("actor");
        let log = Logger::open(
            &d.join("server.jsonl"),
            64,
            BlobPolicy {
                hex: false,
                limit: 0,
            },
        )
        .unwrap();
        let store = Store::spawn(log, 1024);
        let p = d.join("chars.json");
        for i in 0..200 {
            store.write(&p, &json!({"i": i})).unwrap();
        }
        store.flush().await;
        assert_eq!(read_json(&p).0, Some(json!({"i": 199})));
        store
            .write_and_wait(d.join("other.json"), &json!([1, 2]))
            .await
            .unwrap();
        assert_eq!(read_json(&d.join("other.json")).0, Some(json!([1, 2])));
    }
}
