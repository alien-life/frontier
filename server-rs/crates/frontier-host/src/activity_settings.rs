//! XeniaDestiny handlers/activity_settings_x360.py (NF5, STRIKE-LV; X1, wave 3): the activity's named settings in
//! global_activity_state's world list (+0x60 +0x10, at most 50), from the settings file (`xdr_activity_settings` = {"file": ...},
//! rows -> entries) and from other sources (`add_source`: the strike level, X3's). Ported: `rows` (re-read when the file changes),
//! `world_list`'s entry forms, `_entries` (the file source first, then the others by name), `_path` (container paths). The value is
//! filled per instance at its creation (the Python per send: the same for one instance).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use frontier_ah::host::{ActivitySetting, SettingValue, MAX_SETTINGS};
use serde_json::{Map, Value as J};

/// fn(activity index, scenario name) -> entries (activity_settings_x360 `add_source`).
pub type SettingSource = Arc<dyn Fn(i32, &str) -> Vec<ActivitySetting> + Send + Sync>;

/// The file's rows as last read and the (mtime, size) they were read at.
type FileRows = (
    Option<(std::time::SystemTime, u64)>,
    HashMap<i32, Vec<ActivitySetting>>,
);

#[derive(Default)]
pub struct ActivitySettings {
    file: Option<PathBuf>,
    cache: Mutex<FileRows>,
    sources: Mutex<BTreeMap<String, SettingSource>>,
}

/// One entry of the file (`{"hash": "F3BC4081", "type": "s32", "value": 2}`) -> the wire form (`world_list`).
pub fn entry(e: &J) -> Option<ActivitySetting> {
    let hash = match e.get("hash")? {
        J::String(s) => u32::from_str_radix(s.trim(), 16).ok()?,
        J::Number(n) => n.as_u64()? as u32,
        _ => return None,
    };
    let v = e.get("value")?;
    let int = || v.as_i64().or_else(|| v.as_f64().map(|f| f as i64));
    let value = match e.get("type")?.as_str()? {
        "bool" => SettingValue::Bool(int().or_else(|| v.as_bool().map(i64::from))? != 0),
        "real32" => SettingValue::Real32(v.as_f64()? as f32),
        "s32" => SettingValue::S32(int()? as i32),
        "u32" => SettingValue::U32((int()? & 0xFFFF_FFFF) as u32),
        _ => return None,
    };
    Some(ActivitySetting { hash, value })
}

/// `_path`: /rpcs3/XeniaDestiny/... when it does not exist here -> XeniaDestiny beside destiny_re (`base`); relative = under XeniaDestiny.
pub(crate) fn resolve(p: &str, base: &Path) -> PathBuf {
    let xd = base.parent().unwrap_or(Path::new(".")).join("XeniaDestiny");
    if let Some(rest) = p.strip_prefix("/rpcs3/XeniaDestiny/") {
        if !Path::new(p).exists() {
            return xd.join(rest);
        }
    }
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        xd.join(path)
    }
}

impl ActivitySettings {
    /// `install`: xdr_activity_settings = {"file": path} or a path; {"on": false} or no file = no file source.
    pub fn from_settings(s: &Map<String, J>, base: &Path) -> ActivitySettings {
        let file = match s.get("xdr_activity_settings") {
            Some(J::String(f)) => Some(f.clone()),
            Some(J::Object(o)) if o.get("on") != Some(&J::Bool(false)) => {
                o.get("file").and_then(J::as_str).map(str::to_string)
            }
            _ => None,
        }
        .filter(|f| !f.is_empty());
        ActivitySettings {
            file: file.map(|f| resolve(&f, base)),
            ..Default::default()
        }
    }

    pub fn add_source(&self, name: &str, f: SettingSource) {
        let mut g = self.sources.lock().unwrap_or_else(|p| p.into_inner());
        g.insert(name.to_string(), f);
    }

    /// `rows()`: {row: entries} of the file, re-read when its mtime / size change.
    fn file_rows(&self, row: i32) -> Vec<ActivitySetting> {
        let Some(path) = &self.file else {
            return Vec::new();
        };
        let Ok(md) = std::fs::metadata(path) else {
            return Vec::new();
        };
        let sig = md.modified().ok().map(|t| (t, md.len()));
        let mut g = self.cache.lock().unwrap_or_else(|p| p.into_inner());
        if g.0.is_none() || g.0 != sig {
            let doc: Option<J> = std::fs::read_to_string(path)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            let Some(doc) = doc else {
                return Vec::new();
            };
            let mut rows = HashMap::new();
            if let Some(r) = doc.get("rows").and_then(J::as_object) {
                for (k, v) in r {
                    if let (Ok(i), Some(a)) = (k.trim().parse::<i32>(), v.as_array()) {
                        rows.insert(i, a.iter().filter_map(entry).collect());
                    }
                }
            }
            *g = (sig, rows);
        }
        g.1.get(&row).cloned().unwrap_or_default()
    }

    /// `_entries`: the launch's entries from every source, the file first, then the others by name; at most 50.
    pub fn entries(&self, row: i32, scenario: &str) -> Vec<ActivitySetting> {
        if row < 0 {
            return Vec::new();
        }
        let mut out = self.file_rows(row);
        let sources: Vec<SettingSource> = {
            let g = self.sources.lock().unwrap_or_else(|p| p.into_inner());
            g.values().cloned().collect()
        };
        for f in sources {
            out.extend(f(row, scenario));
        }
        out.truncate(MAX_SETTINGS);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn entries_as_world_list() {
        assert_eq!(
            entry(&json!({"hash": "F3BC4081", "type": "s32", "value": 2})),
            Some(ActivitySetting {
                hash: 0xF3BC4081,
                value: SettingValue::S32(2)
            })
        );
        assert_eq!(
            entry(&json!({"hash": "7C28580C", "type": "real32", "value": -1.0})).map(|e| e.value),
            Some(SettingValue::Real32(-1.0))
        );
        assert_eq!(
            entry(&json!({"hash": "1", "type": "u32", "value": -1})).map(|e| e.value),
            Some(SettingValue::U32(0xFFFF_FFFF))
        );
        assert_eq!(
            entry(&json!({"hash": "1", "type": "text", "value": 1})),
            None
        );
    }

    #[test]
    fn the_nightfall_file() {
        // the repo's file (research/nightfall/make_activity_settings.py output): row 10 has Epic's s32 2 first
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../destiny_re");
        let xd = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../XeniaDestiny");
        if !base.is_dir() || !xd.join("server/nightfall/activity_settings.json").is_file() {
            // a worktree that does not sit beside destiny_re / XeniaDestiny (the file resolves through base's parent)
            eprintln!(
                "skipped: no destiny_re beside the checkout at {}",
                base.display()
            );
            return;
        }
        let s = json!({"xdr_activity_settings": {"file": "/rpcs3/XeniaDestiny/server/nightfall/activity_settings.json"}});
        let a = ActivitySettings::from_settings(s.as_object().unwrap(), &base);
        let e = a.entries(10, "x");
        assert!(!e.is_empty() && e.len() <= MAX_SETTINGS);
        assert_eq!(
            e[0],
            ActivitySetting {
                hash: 0xF3BC4081,
                value: SettingValue::S32(2)
            }
        );
        assert!(a.entries(40, "x").is_empty());
        a.add_source(
            "strike_level",
            Arc::new(|row, _| {
                if row == 40 {
                    vec![ActivitySetting {
                        hash: 1,
                        value: SettingValue::Bool(true),
                    }]
                } else {
                    vec![]
                }
            }),
        );
        assert_eq!(a.entries(40, "x").len(), 1);
    }
}
