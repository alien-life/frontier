//! The admin layer's file side (admin_x360 `poll_once` / `_write_result`; sre_server/control.py `directory`): the server's control
//! directory `sandbox_control_dir` ("{run}/server/control"), `admin_commands.jsonl` read from where the last look ended (lines already
//! there at the first look belong to an earlier run), `admin_results.jsonl` appended one line per answer.
//!
//! This is the one place the social services poll: tools/world_admin.py talks to the server only through these files (locally and over
//! SSM on staging), so the reader looks every `poll_s` (0.5 s), as the Python's thread did. A look is one `stat` when nothing changed.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value};

use crate::admin::{CMD_FILE, RES_FILE};

/// `control.directory`: `sandbox_control_dir` with "{run}" = the server's run directory; None without a run directory.
pub fn control_dir(bap: Option<&Map<String, Value>>, run_dir: Option<&Path>) -> Option<PathBuf> {
    let raw = bap?.get("sandbox_control_dir")?.as_str()?;
    if raw.is_empty() {
        return None;
    }
    if raw.contains("{run}") {
        let run = run_dir?;
        return Some(PathBuf::from(raw.replace("{run}", &run.to_string_lossy())));
    }
    Some(PathBuf::from(raw))
}

/// One answer line as the Python wrote it: `json.dumps(line, separators=(",", ":"))` with "serial" FIRST (world_admin.py's SSM script
/// greps for the prefix `{"serial":"<s>",`), then the other keys.
pub fn result_line(line: &Value) -> String {
    let mut out = String::from("{");
    let mut first = true;
    let mut push = |k: &str, v: &Value| {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&serde_json::to_string(k).unwrap_or_default());
        out.push(':');
        out.push_str(&serde_json::to_string(v).unwrap_or_else(|_| "null".into()));
    };
    if let Value::Object(m) = line {
        if let Some(s) = m.get("serial") {
            push("serial", s);
        }
        for k in ["cmd", "ok"] {
            if let Some(v) = m.get(k) {
                push(k, v);
            }
        }
        for (k, v) in m {
            if !["serial", "cmd", "ok"].contains(&k.as_str()) {
                push(k, v);
            }
        }
    }
    out.push('}');
    out
}

/// R1-11: who owns the control directory and the files this process writes in it: `--chown` (set_owner, from the server's
/// config), else $SRE_CHOWN, else $DRE_UID:$DRE_GID (the harness: the server runs as root in its container while the host
/// tools - world_sandbox.py, xe2e, world_admin.py - append commands and read results as the run's user). None = this process's
/// user (the AWS box: user xdr; world_admin.py over SSM runs as root, which the mode does not stop).
static OWNER: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();

fn parse_owner(spec: &str) -> Option<(u32, u32)> {
    let (u, g) = spec.split_once(':').unwrap_or((spec, spec));
    Some((u.trim().parse().ok()?, g.trim().parse().ok()?))
}

/// The server's `--chown UID:GID` (config `chown`); call once at start, before the control directory is made.
pub fn set_owner(spec: Option<&str>) {
    let _ = OWNER.set(spec.and_then(parse_owner));
}

fn owner() -> Option<(u32, u32)> {
    *OWNER.get_or_init(|| {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        env("SRE_CHOWN")
            .or_else(|| {
                env("DRE_UID")
                    .map(|u| format!("{u}:{}", env("DRE_GID").unwrap_or_else(|| u.clone())))
            })
            .and_then(|s| parse_owner(&s))
    })
}

/// R1-11: `mode` and the owner (above) on a path of the control directory; errors are ignored (best effort, as the Python's
/// chmod).
pub fn secure(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
        if let Some((u, g)) = owner() {
            let _ = std::os::unix::fs::chown(path, Some(u), Some(g));
        }
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// The modes of the control directory and its files (R1-11; the Python made the directory 0777: any local account could
/// append admin / sandbox commands).
pub const DIR_MODE: u32 = 0o700;
pub const FILE_MODE: u32 = 0o600;

/// Directories already secured by this process (an existing directory is tightened once, e.g. one a Python server made 0777).
static SECURED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// `_ensure_dir`: made (or found) and secured: mode 0700, owned by the run's user when one is configured (see `owner`).
pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    if !path.is_dir() {
        std::fs::create_dir_all(path)?;
    }
    let mut done = SECURED.lock().unwrap_or_else(|e| e.into_inner());
    if !done.iter().any(|p| p == path) {
        secure(path, DIR_MODE);
        done.push(path.to_path_buf());
    }
    Ok(())
}

/// Opens a file of the control directory for appending, created 0600 (and given to the owner) when new.
pub fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(FILE_MODE);
    }
    let new = !path.exists();
    let f = o.open(path)?;
    if new {
        secure(path, FILE_MODE);
    }
    Ok(f)
}

/// Writes a whole file of the control directory through a temp file + rename, 0600 and the owner's.
pub fn write_replace(dir: &Path, name: &str, data: &[u8]) -> std::io::Result<()> {
    let tmp = dir.join(format!(".{name}.tmp"));
    let _ = std::fs::remove_file(&tmp);
    let mut o = std::fs::OpenOptions::new();
    o.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(FILE_MODE);
    }
    o.open(&tmp)?.write_all(data)?;
    secure(&tmp, FILE_MODE);
    std::fs::rename(&tmp, dir.join(name))
}

/// Appends one answer to admin_results.jsonl. -> Err with the reason (the caller logs it).
pub fn write_result(dir: &Path, line: &Value) -> std::io::Result<()> {
    ensure_dir(dir)?;
    let mut f = open_append(&dir.join(RES_FILE))?;
    let mut s = result_line(line);
    s.push('\n');
    f.write_all(s.as_bytes())
}

#[derive(Default)]
struct Reader {
    path: Option<PathBuf>,
    offset: u64,
    inode: Option<u64>,
}

/// The command file reader (`st.reader`).
pub struct CommandReader {
    dir: PathBuf,
    file: &'static str,
    lenient: bool,
    rd: Mutex<Reader>,
}

/// What one look found.
#[derive(Debug, PartialEq)]
pub enum Taken {
    /// a command line (an object)
    Command(Value),
    /// a line that is not a JSON object -> answered with bad_line
    Bad(String),
    /// the first look found bytes there: skipped (logged by the caller)
    Skipped(u64),
    /// valid JSON that is not an object (only from a reader made [`CommandReader::lenient`]; the others give `Bad`)
    Other(Value),
}

fn inode(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        1
    }
}

/// Lines longer than this are cut off at the reader (a runaway writer must not make the server read gigabytes).
const MAX_READ: u64 = 4 << 20;

impl CommandReader {
    pub fn new(dir: PathBuf) -> CommandReader {
        CommandReader::with_file(dir, CMD_FILE)
    }
    /// The same reader over another file of the directory (X7: control.py's commands.jsonl, frontier-server's sandbox control).
    pub fn with_file(dir: PathBuf, file: &'static str) -> CommandReader {
        CommandReader {
            dir,
            file,
            lenient: false,
            rd: Mutex::new(Reader::default()),
        }
    }
    /// JSON lines that are not objects come back as [`Taken::Other`] (control.py's parse answers them by their repr).
    pub fn lenient(mut self) -> CommandReader {
        self.lenient = true;
        self
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `poll_once`'s file part.
    pub fn take(&self) -> Vec<Taken> {
        let fname = self.dir.join(self.file);
        let Ok(mut rd) = self.rd.lock() else {
            return Vec::new();
        };
        let meta = match std::fs::metadata(&fname) {
            Ok(m) => m,
            Err(_) => {
                if rd.path.as_ref() != Some(&fname) {
                    *rd = Reader {
                        path: Some(fname),
                        offset: 0,
                        inode: None,
                    };
                }
                return Vec::new();
            }
        };
        let (size, ino) = (meta.len(), inode(&meta));
        if rd.path.as_ref() != Some(&fname) {
            *rd = Reader {
                path: Some(fname),
                offset: size,
                inode: Some(ino),
            };
            return if size > 0 {
                vec![Taken::Skipped(size)]
            } else {
                Vec::new()
            };
        }
        match rd.inode {
            None => {
                rd.inode = Some(ino);
                rd.offset = 0;
            }
            Some(i) if i != ino || size < rd.offset => {
                rd.inode = Some(ino);
                rd.offset = 0;
            }
            _ => {}
        }
        if size <= rd.offset {
            return Vec::new();
        }
        let Ok(mut f) = std::fs::File::open(&fname) else {
            return Vec::new();
        };
        if f.seek(SeekFrom::Start(rd.offset)).is_err() {
            return Vec::new();
        }
        let mut data = Vec::new();
        if f.take(MAX_READ).read_to_end(&mut data).is_err() {
            return Vec::new();
        }
        let Some(end) = data.iter().rposition(|b| *b == b'\n') else {
            if data.len() as u64 >= MAX_READ {
                rd.offset += data.len() as u64; // one line over the cap: dropped
            }
            return Vec::new();
        };
        rd.offset += end as u64 + 1;
        drop(rd);
        let lenient = self.lenient;
        String::from_utf8_lossy(&data[..=end])
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| match serde_json::from_str::<Value>(l) {
                Ok(v @ Value::Object(_)) => Taken::Command(v),
                Ok(v) if lenient => Taken::Other(v),
                Ok(_) => Taken::Bad("not an object".into()),
                Err(e) => Taken::Bad(e.to_string()),
            })
            .collect()
    }
}

/// The answer to a line that is not a JSON object.
pub fn bad_line(detail: &str, t: f64) -> Value {
    json!({"serial": null, "cmd": null, "ok": false, "error": "bad_line", "detail": detail.chars().take(200).collect::<String>(),
           "t": crate::hub::round_to(t, 3)})
}

#[cfg(all(test, unix))]
mod r1_11 {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// R1-11: the control directory 0700 (an existing 0777 one tightened), its files 0600.
    #[test]
    fn control_dir_and_files_private() {
        let base = std::env::temp_dir().join(format!("x7b_ctl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let d = base.join("control");
        ensure_dir(&d).unwrap();
        assert_eq!(mode(&d), 0o700);
        write_result(&d, &json!({"ok": true})).unwrap();
        assert_eq!(mode(&d.join(RES_FILE)), 0o600);
        write_replace(&d, "status.json", b"{}\n").unwrap();
        assert_eq!(mode(&d.join("status.json")), 0o600);
        let old = base.join("old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o777)).unwrap();
        ensure_dir(&old).unwrap();
        assert_eq!(
            mode(&old),
            0o700,
            "an existing world-writable directory is tightened"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn owner_specs() {
        assert_eq!(parse_owner("1000:1001"), Some((1000, 1001)));
        assert_eq!(parse_owner("1000"), Some((1000, 1000)));
        assert_eq!(parse_owner("x:1"), None);
    }
}
