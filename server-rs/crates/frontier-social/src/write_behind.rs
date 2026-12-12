//! R1-3: state-file writes off the caller's thread. chat_cmd's titles / playtime saves ran `write_json_atomic` (temp + fsync +
//! rename + dir fsync) inline on the notice reader task (the I/O runtime): a client's title_set flood held a runtime worker in
//! fsync. Here a save hands the document's bytes to one writer thread and returns; saves of the same path coalesce (the
//! newest bytes win: what lands on disk is the last state, as with the inline writes, minus the intermediate rewrites).
//! The file form is unchanged (the same `write_json_atomic`, no .prev copy).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// Called on the writer thread when a write fails (path, error text).
pub type OnError = Arc<dyn Fn(&Path, &str) + Send + Sync>;

#[derive(Default)]
struct Queue {
    pending: HashMap<PathBuf, Vec<u8>>,
    /// in the order first queued (a coalesced path keeps its place)
    order: Vec<PathBuf>,
    busy: bool,
    stop: bool,
    /// writes done (tests)
    written: u64,
}

struct Inner {
    q: Mutex<Queue>,
    cv: Condvar,
}

pub struct FileWriter {
    inner: Arc<Inner>,
    thread: Option<JoinHandle<()>>,
}

impl FileWriter {
    pub fn new(name: &str, on_error: OnError) -> FileWriter {
        let inner = Arc::new(Inner {
            q: Mutex::new(Queue::default()),
            cv: Condvar::new(),
        });
        let i2 = inner.clone();
        let thread = std::thread::Builder::new()
            .name(name.to_string())
            .spawn(move || run(&i2, &on_error))
            .ok();
        FileWriter { inner, thread }
    }

    /// Queues `data` for `path` (replacing bytes still queued for it). Never blocks on the disk.
    pub fn submit(&self, path: &Path, data: Vec<u8>) {
        let mut q = self.inner.q.lock().unwrap_or_else(|e| e.into_inner());
        if q.pending.insert(path.to_path_buf(), data).is_none() {
            q.order.push(path.to_path_buf());
        }
        drop(q);
        self.inner.cv.notify_all();
    }

    /// Blocks until everything queued so far is on disk (shutdown, tests).
    pub fn flush(&self) {
        if self.thread.is_none() {
            return;
        }
        let mut q = self.inner.q.lock().unwrap_or_else(|e| e.into_inner());
        while !q.pending.is_empty() || q.busy {
            q = self.inner.cv.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Writes done so far.
    pub fn written(&self) -> u64 {
        self.inner.q.lock().map(|q| q.written).unwrap_or(0)
    }
}

fn run(inner: &Inner, on_error: &OnError) {
    loop {
        let (path, data) = {
            let mut q = inner.q.lock().unwrap_or_else(|e| e.into_inner());
            q.busy = false;
            inner.cv.notify_all();
            loop {
                if !q.order.is_empty() {
                    break;
                }
                if q.stop {
                    return;
                }
                q = inner.cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            let path = q.order.remove(0);
            let data = q.pending.remove(&path).unwrap_or_default();
            q.busy = true;
            (path, data)
        };
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let r = frontier_shell::store::write_json_atomic(&path, &data, false);
        if let Ok(mut q) = inner.q.lock() {
            q.written += 1;
        }
        if let Err(e) = r {
            on_error(&path, &e.to_string());
        }
    }
}

impl Drop for FileWriter {
    /// Writes what is queued, then ends the thread.
    fn drop(&mut self) {
        if let Ok(mut q) = self.inner.q.lock() {
            q.stop = true;
        }
        self.inner.cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_and_flushes() {
        let dir = std::env::temp_dir().join(format!("wb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let w = FileWriter::new("wb-test", Arc::new(|_, _| {}));
        let p = dir.join("a.json");
        for i in 0..1000 {
            w.submit(&p, format!("{{\"n\": {i}}}\n").into_bytes());
        }
        w.flush();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{\"n\": 999}\n");
        assert!(w.written() < 1000, "coalesced: {}", w.written());
        w.submit(&dir.join("b.json"), b"{}\n".to_vec());
        drop(w);
        assert!(dir.join("b.json").exists(), "drop writes what is queued");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
