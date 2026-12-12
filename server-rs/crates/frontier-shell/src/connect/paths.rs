//! Where the files a rule names live. The Python resolves a handler's relative paths against the rule table's directory
//! (rules.py `base_dir`, = destiny_re/server: run.sh writes rules_x360.json there and runs from there), and the content
//! manifest's default is content_manifest.py DEFAULT_FILE = `<base_dir>/../game/manifest/manifest_en.pb`.
//!
//! Rust-only server-config key `path_map` (JSON object, prefix -> replacement, longest prefix first): the composed layers
//! name files under the run container's mount (`/rpcs3/XeniaDestiny/server/manifest/...`); a server that runs outside
//! that container maps the prefix to the checkout (`{"/rpcs3/": "/home/.../Destiny/"}`; server-rs/tools/lane_rust.sh).

use std::path::PathBuf;

use serde_json::Value;

use crate::config::Settings;

#[derive(Debug, Clone)]
pub struct Paths {
    pub base_dir: PathBuf,
    map: Vec<(String, String)>,
}

impl Paths {
    pub fn new(s: &Settings) -> Paths {
        let base_dir = s
            .rules
            .path
            .as_ref()
            .and_then(|p| std::path::absolute(p).ok())
            .and_then(|p| p.parent().map(PathBuf::from))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let mut map: Vec<(String, String)> = s
            .server_raw
            .get("path_map")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        map.sort_by_key(|p| std::cmp::Reverse(p.0.len()));
        Paths { base_dir, map }
    }

    /// A path as a rule names it: mapped, then made absolute against `base_dir`.
    pub fn resolve(&self, p: &str) -> PathBuf {
        let mut p = p.to_string();
        if let Some((from, to)) = self.map.iter().find(|(f, _)| p.starts_with(f.as_str())) {
            p = format!("{to}{}", &p[from.len()..]);
        }
        let pb = PathBuf::from(&p);
        if pb.is_absolute() {
            pb
        } else {
            self.base_dir.join(pb)
        }
    }

    /// The manifest file a rule names, or content_manifest.py DEFAULT_FILE.
    pub fn manifest(&self, setting: Option<&str>) -> PathBuf {
        match setting {
            Some(p) => self.resolve(p),
            None => {
                let root = self
                    .base_dir
                    .parent()
                    .map_or_else(|| self.base_dir.clone(), PathBuf::from);
                root.join("game").join("manifest").join("manifest_en.pb")
            }
        }
    }
}
