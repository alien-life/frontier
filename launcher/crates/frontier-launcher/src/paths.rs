//! Where the launcher keeps its files: %LOCALAPPDATA%\TheFrontier (Windows), $XDG_DATA_HOME/the-frontier (Linux).
//! The staging launcher (feature "staging") keeps its own: TheFrontierStaging / the-frontier-staging, and its own session
//! directories, so it never reads or writes the production install. Staging only: FRONTIER_STAGING_DATA=<dir> is a lane's own
//! data directory (the refresh token then stays in its account file, not the credential store).

use std::path::PathBuf;

/// The data directory's name per OS, and the prefix of the per-session temp directories.
/// Uses `TheFrontierLocal` / `the-frontier-local` so self-hosted singleplayer never reads or overwrites a separate prod install.
#[cfg(not(feature = "staging"))]
pub const DATA_DIR: (&str, &str) = ("TheFrontierLocal", "the-frontier-local");
#[cfg(feature = "staging")]
pub const DATA_DIR: (&str, &str) = ("TheFrontierStaging", "the-frontier-staging");

fn data_dir_name() -> &'static str {
    if cfg!(windows) {
        DATA_DIR.0
    } else {
        DATA_DIR.1
    }
}

pub struct Paths {
    pub root: PathBuf,
    /// Staging lanes (FRONTIER_STAGING_DATA): the refresh token stays in this directory's owner-only account file, never in the
    /// OS credential store, so two lanes on one machine never share (or overwrite) one remembered device.
    pub lane: bool,
}

impl Paths {
    pub fn new() -> Paths {
        #[cfg(feature = "dev")]
        if let Some(d) = std::env::var_os("FRONTIER_DEV_DATA") {
            let root = PathBuf::from(d);
            let _ = std::fs::create_dir_all(&root);
            return Paths { root, lane: false };
        }
        // staging builds only: an agent lane's own data directory (settings, account, emulator, storage, logs)
        #[cfg(feature = "staging")]
        if let Some(d) = std::env::var_os("FRONTIER_STAGING_DATA").filter(|d| !d.is_empty()) {
            let root = PathBuf::from(d);
            let _ = std::fs::create_dir_all(&root);
            return Paths { root, lane: true };
        }
        let root = directories::BaseDirs::new()
            .map(|d| d.data_local_dir().join(data_dir_name()))
            .unwrap_or_else(|| std::env::temp_dir().join(DATA_DIR.1));
        let _ = std::fs::create_dir_all(&root);
        Paths { root, lane: false }
    }
    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    pub fn account_file(&self) -> PathBuf {
        self.root.join("account.json")
    }
    pub fn bin(&self) -> PathBuf {
        self.root.join("bin")
    }
    /// Xenia's profile, content and caches (survive between sessions; the shader / pipeline caches make later starts fast).
    pub fn storage(&self) -> PathBuf {
        self.root.join("storage")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    /// One session's patch files (server data): made at Play, deleted when the session ends.
    pub fn session_dir(&self, id: &str) -> PathBuf {
        std::env::temp_dir().join(format!("{}-{id}", DATA_DIR.1))
    }
}

/// Writes `data` to `path` through a temp file and a rename (owner-only on unix when `private`).
pub fn write_atomic(path: &std::path::Path, data: &[u8], private: bool) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write as _;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt as _;
            o.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        let mut f = o.open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn channel_has_its_own_files() {
        let p = super::Paths { root: std::path::PathBuf::from("/x"), lane: false };
        let s = p.session_dir("abc");
        let name = s.file_name().unwrap().to_string_lossy().into_owned();
        if cfg!(feature = "staging") {
            assert_eq!(super::DATA_DIR, ("TheFrontierStaging", "the-frontier-staging"));
            assert_eq!(name, "the-frontier-staging-abc");
        } else {
            assert_eq!(super::DATA_DIR, ("TheFrontierLocal", "the-frontier-local"));
            assert_eq!(name, "the-frontier-local-abc");
        }
    }
}
