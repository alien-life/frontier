//! fr5_crucible_x360's rating file (server/state/crucible_ratings.json, `xdr_p8.balance.ratings`; X6, NOTES_X6 X6-4): the process's
//! current ratings per file, read once at start and kept up to date from the instances' "crucible_ratings" world events, so that every
//! instance made later starts from the newest ratings (the Python's `Ratings.load` re-read the file whenever it changed).
//!
//! The instance side (frontier_features::crucible, X3-22) reads its ratings from the content store at its creation and, after a
//! match, publishes "crucible_ratings" {path, ratings[, changed]}; frontier-server's ratings.rs applies it here and writes the file
//! (statefile rules); the feature factory lays [`RatingsBook::all`] over the content store before each instance is made.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value as J};

/// The rating file the settings name (`balance.ratings`, default fr5_crucible's DEFAULT_RATINGS), or None while balance is off.
pub fn ratings_path(settings: &Map<String, J>) -> Option<String> {
    frontier_features::crucible::P8::ratings_path(settings)
}

/// `/rpcs3/<p>` -> beside the destiny_re root (in the run container this is the same path); relative -> under destiny_re.
pub fn resolve(base: &Path, p: &str) -> PathBuf {
    match p.strip_prefix("/rpcs3/") {
        Some(rest) => base.parent().unwrap_or(base).join(rest),
        None if Path::new(p).is_absolute() => PathBuf::from(p),
        None => base.join(p),
    }
}

/// `Ratings.load`'s filter: {hex id: number} entries only.
pub fn clean(doc: &J) -> J {
    let m: Map<String, J> = doc
        .as_object()
        .map(|o| {
            o.iter()
                .filter(|(_, v)| v.is_number())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    J::Object(m)
}

/// The newest ratings per file key (the setting's path text, as the content store keys it).
#[derive(Default, Debug)]
pub struct RatingsBook {
    docs: Mutex<BTreeMap<String, Arc<J>>>,
}

impl RatingsBook {
    pub fn new() -> RatingsBook {
        RatingsBook::default()
    }

    fn docs(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Arc<J>>> {
        self.docs.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// At start: the file the settings name, read with statefile's rules (the main file, else its `.prev`; a damaged file is set
    /// aside, never overwritten). A missing file = no ratings yet (nothing kept: the content store's own read stands).
    /// -> (key, the path read, a problem) for the log
    pub fn load(
        &self,
        settings: &Map<String, J>,
        base: &Path,
    ) -> Option<(String, PathBuf, Option<String>)> {
        let key = ratings_path(settings)?;
        let path = resolve(base, &key);
        let (doc, _source, error) = frontier_shell::store::read_json(&path);
        match doc {
            Some(d) => {
                self.docs().insert(key.clone(), Arc::new(clean(&d)));
            }
            None => {
                if error.is_some() && path.exists() {
                    frontier_shell::store::set_aside(&path);
                }
            }
        }
        Some((key, path, error))
    }

    pub fn get(&self, key: &str) -> Option<Arc<J>> {
        self.docs().get(key).cloned()
    }

    /// Every file's newest ratings (the feature factory lays them over the content store).
    pub fn all(&self) -> Vec<(String, Arc<J>)> {
        self.docs()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// One "crucible_ratings" event {path, ratings[, changed: [hex ids]]} -> (key, the document to write). With `changed` only those
    /// players are taken from the event (the Python's update re-read the file first, so a concurrent instance's players were kept);
    /// without it every entry of the event wins over the book's.
    pub fn apply(&self, f: &J) -> Option<(String, Arc<J>)> {
        let key = f
            .get("path")
            .and_then(J::as_str)
            .filter(|p| !p.is_empty())?;
        let ratings = f.get("ratings")?.as_object()?;
        let mut docs = self.docs();
        let mut cur: Map<String, J> = docs
            .get(key)
            .and_then(|d| d.as_object().cloned())
            .unwrap_or_default();
        match f.get("changed").and_then(J::as_array) {
            Some(ids) => {
                for id in ids.iter().filter_map(J::as_str) {
                    if let Some(v) = ratings.get(id).filter(|v| v.is_number()) {
                        cur.insert(id.to_string(), v.clone());
                    }
                }
            }
            None => {
                for (k, v) in ratings.iter().filter(|(_, v)| v.is_number()) {
                    cur.insert(k.clone(), v.clone());
                }
            }
        }
        let doc = Arc::new(J::Object(cur));
        docs.insert(key.to_string(), doc.clone());
        Some((key.to_string(), doc))
    }
}
