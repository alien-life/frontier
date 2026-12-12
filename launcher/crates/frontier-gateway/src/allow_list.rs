//! The account allow list: a closed world where only the listed accounts may play (the user 2026-10-24: prod back up after the full
//! promotion for testplayer1 / testplayer2 only, until their test; research/release/NOTES_PROMO.md).
//!
//! The list is `<manifest dir>/allow.json`, beside the version gate's gate.json, so each environment's gateway has its own. No file =
//! every account may connect (the behaviour before the list):
//!
//! ```json
//! {"xuids": ["0009F10000000001", "0009F10000000002"], "message": "optional one-line text"}
//! ```
//!
//! The XUID comes from the site-signed ticket, so the check runs after the ticket is verified and before the world check. The file is
//! re-read when its mtime changes (checked at each hello). Unlike the version gate, a file that does not parse fails CLOSED: it keeps
//! the last good list, and with none every account is refused (logged at error) - a typo must not open a world meant to be closed.
//! Removing the file opens the world at the next hello; nobody connected is kicked either way.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// The list's file name inside the manifest directory.
pub const FILE: &str = "allow.json";
/// The refusal code a launcher receives (it shows the message as text, like every refusal).
pub const CODE: &str = "closed";
const MAX_TEXT: usize = 240;
/// One line of an old launcher's notice row (version_gate::MAX_MESSAGE).
pub const MAX_MESSAGE: usize = crate::version_gate::MAX_MESSAGE;
pub const DEFAULT_MESSAGE: &str = "THE FRONTIER is closed for testing right now. Please check back soon.";

/// A list in force.
#[derive(Debug, Clone, PartialEq)]
pub struct AllowList {
    /// Upper-case 16-hex-digit XUIDs.
    pub xuids: Vec<String>,
    /// What a refused account shows.
    pub message: String,
}

fn xuid_ok(x: &str) -> bool {
    x.len() == 16 && x.bytes().all(|b| b.is_ascii_hexdigit())
}

impl AllowList {
    /// The list a file describes; Err = the file is unusable (the reason).
    pub fn parse(b: &[u8]) -> Result<AllowList, String> {
        let v: serde_json::Value = serde_json::from_slice(b).map_err(|e| e.to_string())?;
        let o = v.as_object().ok_or("not a JSON object")?;
        let arr = o.get("xuids").and_then(|x| x.as_array()).ok_or("xuids is not a list")?;
        let mut xuids = Vec::with_capacity(arr.len());
        for x in arr {
            let s = x.as_str().ok_or("an xuid is not a string")?.trim();
            if !xuid_ok(s) {
                return Err(format!("{s:?} is not a 16-hex-digit XUID"));
            }
            xuids.push(s.to_ascii_uppercase());
        }
        let message = match o.get("message") {
            None | Some(serde_json::Value::Null) => DEFAULT_MESSAGE.to_string(),
            Some(serde_json::Value::String(m)) => {
                let m = m.trim();
                if m.is_empty() {
                    DEFAULT_MESSAGE.to_string()
                } else if m.len() > MAX_TEXT || m.chars().any(char::is_control) {
                    return Err(format!("message is longer than {MAX_TEXT} characters or not one line"));
                } else if m.chars().count() > MAX_MESSAGE {
                    return Err(format!("message is {} characters; at most {MAX_MESSAGE} fit an old launcher's notice row", m.chars().count()));
                } else {
                    m.to_string()
                }
            }
            Some(_) => return Err("message is not a string".into()),
        };
        Ok(AllowList { xuids, message })
    }

    pub fn admits(&self, xuid: &str) -> bool {
        self.xuids.iter().any(|x| x.eq_ignore_ascii_case(xuid.trim()))
    }
}

#[derive(Default)]
struct Cache {
    mtime: Option<SystemTime>,
    looked: bool,
    /// Some = a list in force (the last good one); None with `broken` = an unusable file and no good list: everyone is refused.
    list: Option<Arc<AllowList>>,
    broken: bool,
}

pub struct AllowStore {
    path: PathBuf,
    cache: Mutex<Cache>,
}

/// What the store says about one account.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// No list: the world is open.
    Open,
    Admitted,
    Refused(String),
}

impl AllowStore {
    pub fn new(path: PathBuf) -> AllowStore {
        AllowStore { path, cache: Mutex::new(Cache::default()) }
    }

    pub fn verdict(&self, xuid: &str) -> Verdict {
        let mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if !(c.looked && c.mtime == mtime) {
            c.looked = true;
            c.mtime = mtime;
            if mtime.is_none() {
                if c.list.take().is_some() || c.broken {
                    tracing::info!(path = %self.path.display(), "allow list removed: every account may connect");
                }
                c.broken = false;
            } else {
                match std::fs::read(&self.path).map_err(|e| e.to_string()).and_then(|b| AllowList::parse(&b)) {
                    Ok(l) => {
                        tracing::info!(accounts = l.xuids.len(), xuids = %l.xuids.join(","), message = %l.message, "allow list loaded: only these accounts may connect");
                        c.list = Some(Arc::new(l));
                        c.broken = false;
                    }
                    Err(e) => {
                        c.broken = c.list.is_none();
                        tracing::error!(path = %self.path.display(), error = %e,
                            kept = if c.broken { "none: every account is refused" } else { "the last good list" }, "allow list file unusable");
                    }
                }
            }
        }
        match (&c.list, c.broken) {
            (Some(l), _) if l.admits(xuid) => Verdict::Admitted,
            (Some(l), _) => Verdict::Refused(l.message.clone()),
            (None, true) => Verdict::Refused(DEFAULT_MESSAGE.to_string()),
            (None, false) => Verdict::Open,
        }
    }

    /// Some(message) when the account is refused (logged with the account).
    pub fn refusal(&self, remote: &SocketAddr, xuid: &str, tag: &str) -> Option<String> {
        match self.verdict(xuid) {
            Verdict::Refused(m) => {
                tracing::info!(%remote, xuid, tag, "account not on the allow list");
                Some(m)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parse_lists() {
        let l = AllowList::parse(br#"{"xuids":["0009f10000000001"," 0009F10000000002 "]}"#).unwrap();
        assert_eq!(l.xuids, vec!["0009F10000000001", "0009F10000000002"]);
        assert_eq!(l.message, DEFAULT_MESSAGE);
        assert!(l.admits("0009F10000000001") && l.admits("0009f10000000002") && !l.admits("0009F10000000005") && !l.admits(""));
        assert!(DEFAULT_MESSAGE.chars().count() <= MAX_MESSAGE);
        let l = AllowList::parse(br#"{"xuids":[],"message":"Closed."}"#).unwrap();
        assert!(l.xuids.is_empty() && l.message == "Closed." && !l.admits("0009F10000000001"), "an empty list closes the world");
        for bad in [&br#"{"xuids":"0009F10000000001"}"#[..], br#"{"xuids":["0009F1000000001"]}"#, br#"{"xuids":["0009G10000000001"]}"#,
            br#"{"xuids":[1]}"#, br#"{}"#, br#"[]"#, br#"{"xuids":[],"message":"two\nlines"}"#, b"{not json"] {
            assert!(AllowList::parse(bad).is_err(), "{} must be refused", String::from_utf8_lossy(bad));
        }
        let long = format!(r#"{{"xuids":[],"message":"{}"}}"#, "x".repeat(MAX_MESSAGE + 1));
        assert!(AllowList::parse(long.as_bytes()).is_err());
    }

    #[test]
    fn store_follows_the_file_and_fails_closed() {
        let dir = std::env::temp_dir().join(format!("fg-allow-{}-{}", std::process::id(), SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(FILE);
        let set = |text: &str, age: u64| {
            std::fs::write(&p, text).unwrap();
            let t = SystemTime::now() - Duration::from_secs(age);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(t).unwrap();
        };
        let remote: SocketAddr = "127.0.0.1:1".parse().unwrap();

        // a broken file with no good list before it: everyone refused
        set("{not json", 40);
        let s = AllowStore::new(p.clone());
        assert_eq!(s.verdict("0009F10000000001"), Verdict::Refused(DEFAULT_MESSAGE.into()));
        set(r#"{"xuids":["0009F10000000001","0009F10000000002"]}"#, 30);
        assert_eq!(s.verdict("0009F10000000001"), Verdict::Admitted);
        assert_eq!(s.verdict("0009f10000000002"), Verdict::Admitted);
        assert!(s.refusal(&remote, "0009F10000000005", "Guest Two").is_some());
        // a broken file after a good one keeps the good one
        set("{\"xuids\": [", 20);
        assert_eq!(s.verdict("0009F10000000002"), Verdict::Admitted);
        assert!(matches!(s.verdict("0009F10000000005"), Verdict::Refused(_)));
        set(r#"{"xuids":["0009F10000000002"],"message":"Back soon."}"#, 10);
        assert_eq!(s.verdict("0009F10000000001"), Verdict::Refused("Back soon.".into()));
        std::fs::remove_file(&p).unwrap();
        assert_eq!(s.verdict("0009F10000000005"), Verdict::Open, "no file = the world is open");
        assert!(s.refusal(&remote, "0009F10000000005", "x").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
