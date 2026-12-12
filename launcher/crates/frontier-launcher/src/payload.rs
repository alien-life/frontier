//! The embedded Xenia: extracted once into <data>/bin/<sha256 prefix>/ and re-checked at every start.

use std::path::PathBuf;

#[cfg(frontier_payload)]
static XENIA_ZST: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/xenia.zst"));

const EXE: &str = if cfg!(windows) { "xenia.exe" } else { "xenia" };

pub fn version() -> &'static str {
    #[cfg(frontier_payload)]
    {
        &env!("FRONTIER_XENIA_SHA256")[..12]
    }
    #[cfg(not(frontier_payload))]
    {
        "dev"
    }
}

fn sha256_file(p: &std::path::Path) -> Option<String> {
    use sha2::Digest as _;
    use std::io::Read as _;
    let mut f = std::fs::File::open(p).ok()?;
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The path of the Xenia to run (extracting it when needed).
pub fn xenia(paths: &crate::paths::Paths) -> Result<PathBuf, String> {
    #[cfg(frontier_payload)]
    {
        let sha = env!("FRONTIER_XENIA_SHA256");
        let dir = paths.bin().join(&sha[..16]);
        let exe = dir.join(EXE);
        if exe.exists() && sha256_file(&exe).as_deref() == Some(sha) {
            return Ok(exe);
        }
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let raw = zstd::decode_all(XENIA_ZST).map_err(|e| format!("the embedded emulator is damaged: {e}"))?;
        let tmp = dir.join(format!("{EXE}.part"));
        std::fs::write(&tmp, &raw).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
        }
        std::fs::rename(&tmp, &exe).map_err(|e| format!("cannot place {}: {e}", exe.display()))?;
        if sha256_file(&exe).as_deref() != Some(sha) {
            return Err("the emulator did not unpack correctly (disk full?)".into());
        }
        // older extracted versions are left for one start and then removed
        if let Ok(rd) = std::fs::read_dir(paths.bin()) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy() != sha[..16] {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        Ok(exe)
    }
    #[cfg(not(frontier_payload))]
    {
        let _ = (paths, sha256_file as fn(&std::path::Path) -> Option<String>);
        for var in ["FRONTIER_XENIA_BIN", "FRONTIER_DEV_XENIA"] {
            if let Some(p) = std::env::var_os(var).map(PathBuf::from) {
                return if p.exists() {
                    Ok(p)
                } else {
                    Err(format!("{var}: {} does not exist", p.display()))
                };
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let beside = dir.join(EXE);
                if beside.exists() {
                    return Ok(beside);
                }
            }
        }
        let cwd = PathBuf::from(EXE);
        if cwd.exists() {
            return Ok(cwd);
        }
        if let Some(path_env) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let cand = dir.join(EXE);
                if cand.exists() {
                    return Ok(cand);
                }
            }
        }
        Err(format!(
            "Could not find {EXE}. Place the patched {EXE} from xenia-frontier next to the launcher, on PATH, or set FRONTIER_XENIA_BIN."
        ))
    }
}
