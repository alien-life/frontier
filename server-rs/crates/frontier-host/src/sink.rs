//! Where the activity host's log lines go: server.jsonl `handler` lines (the Python's `req.log(note, **fields)`), or a test
//! collector.

use std::sync::Mutex;

use frontier_shell::log::Logger;

use crate::adapter::Line;

pub trait LineSink: Send + Sync + 'static {
    fn line(&self, conn: &str, line: Line);
}

impl LineSink for Logger {
    fn line(&self, conn: &str, line: Line) {
        let fields = line
            .fields
            .into_iter()
            .map(|(k, v)| (std::borrow::Cow::Borrowed(k), v))
            .collect();
        self.note(conn, line.note, fields);
    }
}

/// Collects lines in memory (tests, the differential).
#[derive(Default)]
pub struct Collect(pub Mutex<Vec<(String, Line)>>);

impl Collect {
    pub fn take(&self) -> Vec<(String, Line)> {
        self.0
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default()
    }
    pub fn notes(&self, note: &str) -> Vec<(String, Line)> {
        self.0
            .lock()
            .map(|v| v.iter().filter(|(_, l)| l.note == note).cloned().collect())
            .unwrap_or_default()
    }
}

impl LineSink for Collect {
    fn line(&self, conn: &str, line: Line) {
        if let Ok(mut v) = self.0.lock() {
            v.push((conn.to_string(), line));
        }
    }
}

/// Drops everything (benchmarks).
pub struct Discard;

impl LineSink for Discard {
    fn line(&self, _conn: &str, _line: Line) {}
}
