//! The session manifest on disk: `<dir>/manifest.json` plus the patch and FOV files under `<dir>/files/`. The gateway inlines
//! the files, validates the result, and re-reads everything when manifest.json's mtime changes (checked at each hello).

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use anyhow::{anyhow, Context, Result};
use frontier_proto::manifest::{safe_name, Manifest};

pub struct ManifestStore {
    dir: PathBuf,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    mtime: Option<SystemTime>,
    manifest: Option<Arc<Manifest>>,
}

impl ManifestStore {
    pub fn new(dir: PathBuf) -> ManifestStore {
        ManifestStore { dir, cache: Mutex::new(Cache::default()) }
    }

    /// The current manifest with its files inlined and validated. Re-reads when manifest.json changed. If a re-read fails
    /// the last good manifest is kept (and the failure is logged); with no good manifest at all this is an error.
    pub fn load(&self) -> Result<Arc<Manifest>> {
        let path = self.dir.join("manifest.json");
        let mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(m), Some(cur)) = (mtime, cache.manifest.as_ref()) {
            if cache.mtime == Some(m) {
                return Ok(cur.clone());
            }
        }
        match read_manifest(&self.dir) {
            Ok(m) => {
                let m = Arc::new(m);
                cache.mtime = mtime;
                cache.manifest = Some(m.clone());
                tracing::info!(
                    files = m.files.len(),
                    patch_files = m.patch_files.len(),
                    aux_files = m.aux_files.len(),
                    fov_choices = m.fov.choices.len(),
                    "manifest loaded"
                );
                Ok(m)
            }
            Err(e) => match cache.manifest.clone() {
                Some(old) => {
                    tracing::error!(error = %format!("{e:#}"), "manifest reload failed; keeping the previous one");
                    Ok(old)
                }
                None => Err(e),
            },
        }
    }
}

fn read_manifest(dir: &std::path::Path) -> Result<Manifest> {
    let path = dir.join("manifest.json");
    let text = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let mut m: Manifest = serde_json::from_slice(&text).with_context(|| format!("parsing {}", path.display()))?;
    m.files.clear();
    for name in m.file_names() {
        if !safe_name(&name) {
            return Err(anyhow!("manifest file name {name:?} is not allowed"));
        }
        let data = fs::read(dir.join("files").join(&name)).with_context(|| format!("reading files/{name}"))?;
        m.inline(&name, &data);
    }
    m.validate().map_err(|e| anyhow!("manifest does not validate: {e}"))?;
    Ok(m)
}
