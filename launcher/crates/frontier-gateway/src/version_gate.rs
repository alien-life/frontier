//! VG: the launcher version gate (research/playtest/pt_20261020/NOTES_VG.md).
//!
//! The gate is `<manifest dir>/gate.json`, so each environment's gateway has its own (prod and staging bundle their own manifest
//! directory). No file, or no `min_launcher` in it = no gate (every launcher may connect, the behaviour before the gate):
//!
//! ```json
//! {"min_launcher": "0.1.0-alpha.5", "update_url": "https://frontier.nexus/download", "message": "optional, {url} and {min} filled in"}
//! ```
//!
//! The file is re-read when its mtime changes (checked at each hello), like the manifest; a file that does not parse keeps the last
//! good gate (or none) and is logged at error: a typo never locks players out, the deploy check (NOTES_VG) refuses it beforehand.
//!
//! A `Hello` from an older launcher is refused with `Error { code: "launcher_outdated", message }` before its ticket is looked at;
//! every launcher, including those from before the gate, shows that message as text. A `VersionCheck` (new launchers, at start,
//! no ticket) gets `VersionStatus`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use frontier_proto::frames::{write_control, Control};
use frontier_proto::version::{self, Version};
use quinn::{Connection, SendStream, VarInt};

/// The gate's file name inside the manifest directory.
pub const FILE: &str = "gate.json";
const MAX_TEXT: usize = 240;
/// The deployed launchers draw the refusal unwrapped in the setup screen's notice row beside "Dismiss": at the window's minimum
/// width (860 px, Inter 15 px) about 95 characters fit (NOTES_VG VG-1, screenshot vg_banner_860.png).
pub const MAX_MESSAGE: usize = 92;

/// gate.json as written by the deploy (unknown keys are ignored, so a later field never breaks an older gateway).
#[derive(Debug, Default)]
pub struct GateFile {
    pub min_launcher: Option<String>,
    pub update_url: Option<String>,
    pub message: Option<String>,
}

impl GateFile {
    /// A JSON object; each key absent, null or a string.
    pub fn parse(b: &[u8]) -> Result<GateFile, String> {
        let v: serde_json::Value = serde_json::from_slice(b).map_err(|e| e.to_string())?;
        let o = v.as_object().ok_or("not a JSON object")?;
        let get = |k: &str| match o.get(k) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(format!("{k} is not a string")),
        };
        Ok(GateFile { min_launcher: get("min_launcher")?, update_url: get("update_url")?, message: get("message")? })
    }
}

/// A gate in force.
#[derive(Debug, Clone, PartialEq)]
pub struct Gate {
    pub min: Version,
    pub min_text: String,
    pub url: Option<String>,
    /// What an out-of-date launcher shows.
    pub message: String,
}

fn one_line(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_TEXT && !s.chars().any(char::is_control)
}

impl Gate {
    /// The gate a file describes: Ok(None) = no gate; Err = the file is unusable (the reason).
    pub fn from_file(f: &GateFile) -> Result<Option<Gate>, String> {
        let Some(min_text) = f.min_launcher.as_deref().map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
        if min_text == version::LEGACY {
            return Err(format!("min_launcher {min_text} is the version of every launcher from before the gate, not a release"));
        }
        let min = Version::parse(min_text).ok_or_else(|| format!("min_launcher {min_text:?} is not a version (MAJOR.MINOR.PATCH[-PRE])"))?;
        let url = match f.update_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(u) if (u.starts_with("https://") || u.starts_with("http://")) && one_line(u) && !u.contains(' ') => Some(u.to_string()),
            Some(u) => return Err(format!("update_url {u:?} is not an http(s) URL on one line")),
        };
        let message = match f.message.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(m) if one_line(m) => m.replace("{min}", min_text).replace("{url}", url.as_deref().unwrap_or("the website")),
            Some(_) => return Err(format!("message is longer than {MAX_TEXT} characters or not one line")),
            None => default_message(url.as_deref()),
        };
        if message.chars().count() > MAX_MESSAGE {
            return Err(format!("the message an old launcher shows is {} characters; at most {MAX_MESSAGE} fit its one-line notice row", message.chars().count()));
        }
        Ok(Some(Gate { min, min_text: min_text.to_string(), url, message }))
    }

    /// Some(message) when a launcher reporting `launcher_version` is refused.
    pub fn refusal(&self, launcher_version: &str) -> Option<&str> {
        (!version::allowed(launcher_version, &self.min)).then_some(self.message.as_str())
    }

    /// The answer to a `VersionCheck`.
    pub fn status(&self, launcher_version: &str) -> Control {
        let refused = self.refusal(launcher_version);
        Control::VersionStatus {
            ok: refused.is_none(),
            min: Some(self.min_text.clone()),
            url: self.url.clone(),
            message: refused.unwrap_or_default().to_string(),
        }
    }
}

/// The text an old launcher shows in its one-line notice row (NOTES_VG VG-1): short, the URL last.
pub fn default_message(url: Option<&str>) -> String {
    match url {
        Some(u) => format!("This launcher is out of date. Download the new one at {u}"),
        None => "This launcher is out of date. Download the new one from the website.".into(),
    }
}

#[derive(Default)]
struct Cache {
    /// The mtime of the file last read (None = no file at the last look).
    mtime: Option<SystemTime>,
    looked: bool,
    gate: Option<Arc<Gate>>,
}

pub struct GateStore {
    path: PathBuf,
    cache: Mutex<Cache>,
}

impl GateStore {
    pub fn new(path: PathBuf) -> GateStore {
        GateStore { path, cache: Mutex::new(Cache::default()) }
    }

    /// The gate in force now (None = no gate).
    pub fn current(&self) -> Option<Arc<Gate>> {
        let mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.looked && c.mtime == mtime {
            return c.gate.clone();
        }
        c.looked = true;
        c.mtime = mtime;
        if mtime.is_none() {
            if c.gate.take().is_some() {
                tracing::info!(path = %self.path.display(), "version gate removed: every launcher may connect");
            }
            return None;
        }
        let parsed = std::fs::read(&self.path)
            .map_err(|e| e.to_string())
            .and_then(|b| GateFile::parse(&b))
            .and_then(|f| Gate::from_file(&f));
        match parsed {
            Ok(g) => {
                match &g {
                    Some(g) => tracing::info!(min = %g.min_text, url = g.url.as_deref().unwrap_or("-"), message = %g.message, "version gate loaded"),
                    None => tracing::info!(path = %self.path.display(), "version gate file without min_launcher: no gate"),
                }
                c.gate = g.map(Arc::new);
            }
            Err(e) => tracing::error!(path = %self.path.display(), error = %e, kept = c.gate.as_ref().map(|g| g.min_text.as_str()).unwrap_or("no gate"), "version gate file unusable; the last good gate stays"),
        }
        c.gate.clone()
    }

    /// Some(message) when a Hello from `launcher_version` is refused (logged with the versions).
    pub fn refusal(&self, remote: &SocketAddr, launcher_version: &str) -> Option<String> {
        let g = self.current()?;
        let m = g.refusal(launcher_version)?.to_string();
        tracing::info!(%remote, launcher = %launcher_version, min = %g.min_text, "launcher out of date");
        Some(m)
    }

    /// The answer to a `VersionCheck` (no gate = ok).
    pub fn status(&self, launcher_version: &str) -> Control {
        match self.current() {
            Some(g) => g.status(launcher_version),
            None => Control::VersionStatus { ok: true, min: None, url: None, message: String::new() },
        }
    }
}

/// Answers a `VersionCheck` connection and closes it.
pub async fn answer(mut send: SendStream, conn: &Connection, remote: &SocketAddr, store: &GateStore, launcher_version: &str) {
    let status = store.status(launcher_version);
    if let Control::VersionStatus { ok, min, .. } = &status {
        tracing::info!(%remote, launcher = %launcher_version, ok, min = min.as_deref().unwrap_or("-"), "version check");
    }
    let _ = write_control(&mut send, &status).await;
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
    conn.close(VarInt::from_u32(0), b"version check");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(min: Option<&str>, url: Option<&str>, msg: Option<&str>) -> GateFile {
        GateFile { min_launcher: min.map(Into::into), update_url: url.map(Into::into), message: msg.map(Into::into) }
    }

    #[test]
    fn gate_from_file() {
        assert_eq!(Gate::from_file(&GateFile::default()), Ok(None));
        assert_eq!(Gate::from_file(&file(Some("  "), Some("https://x"), None)), Ok(None));
        let g = Gate::from_file(&file(Some("0.1.0-alpha.5"), Some("https://frontier.nexus/download"), None)).unwrap().unwrap();
        assert_eq!(g.message, "This launcher is out of date. Download the new one at https://frontier.nexus/download");
        assert_eq!(g.refusal("0.1.0"), Some(g.message.as_str()));
        assert_eq!(g.refusal("0.1.0-alpha.4"), Some(g.message.as_str()));
        assert_eq!(g.refusal(""), Some(g.message.as_str()));
        assert_eq!(g.refusal("0.1.0-alpha.5"), None);
        assert_eq!(g.refusal("0.1.0-alpha.12"), None);
        let g = Gate::from_file(&file(Some("0.1.0-alpha.5"), None, Some("Get {min} at {url}."))).unwrap().unwrap();
        assert_eq!(g.message, "Get 0.1.0-alpha.5 at the website.");
        for bad in [file(Some("0.1.0"), None, None), file(Some("alpha5"), None, None), file(Some("0.1.0-alpha.5"), Some("ftp://x"), None),
            file(Some("0.1.0-alpha.5"), Some("https://a b"), None), file(Some("0.1.0-alpha.5"), None, Some("two\nlines")),
            file(Some("0.1.0-alpha.5"), None, Some(&"x".repeat(300)))] {
            assert!(Gate::from_file(&bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn the_default_message_fits_one_line_of_an_old_launcher() {
        // NOTES_VG VG-1: the deployed launchers draw the message unwrapped in one row
        assert!(default_message(Some("https://frontier.nexus/download")).len() <= MAX_MESSAGE);
        let long = format!("https://frontier.nexus/{}", "d".repeat(80));
        assert!(Gate::from_file(&file(Some("0.1.0-alpha.5"), Some(&long), None)).is_err(), "a default message too long for the row is refused");
    }

    #[test]
    fn store_follows_the_file() {
        let dir = std::env::temp_dir().join(format!("fg-gate-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(FILE);
        let s = GateStore::new(p.clone());
        let remote: SocketAddr = "127.0.0.1:1".parse().unwrap();
        assert!(s.current().is_none() && s.refusal(&remote, "0.1.0").is_none(), "no file = no gate");
        assert_eq!(s.status("0.1.0"), Control::VersionStatus { ok: true, min: None, url: None, message: String::new() });
        let set = |text: &str, age: u64| {
            std::fs::write(&p, text).unwrap();
            // a distinct mtime per write (the cache keys on it)
            let t = SystemTime::now() - Duration::from_secs(age);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        };
        set(r#"{"min_launcher":"0.1.0-alpha.5","update_url":"https://frontier.nexus/download","later_field":1}"#, 30);
        assert!(s.refusal(&remote, "0.1.0").is_some() && s.refusal(&remote, "0.1.0-alpha.5").is_none());
        assert!(matches!(s.status("0.1.0-alpha.4"), Control::VersionStatus { ok: false, ref min, .. } if min.as_deref() == Some("0.1.0-alpha.5")));
        set("{not json", 20);
        assert_eq!(s.current().unwrap().min_text, "0.1.0-alpha.5", "an unusable file keeps the last good gate");
        set(r#"{"min_launcher":"0.1.0-alpha.6"}"#, 10);
        assert_eq!(s.current().unwrap().min_text, "0.1.0-alpha.6");
        assert!(s.refusal(&remote, "0.1.0-alpha.5").is_some());
        set(r#"{"min_launcher":null}"#, 5);
        assert!(s.current().is_none(), "min_launcher unset = no gate");
        std::fs::remove_file(&p).unwrap();
        assert!(s.current().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
