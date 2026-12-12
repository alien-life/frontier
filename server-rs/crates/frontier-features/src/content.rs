//! Content loaded ONCE into immutable snapshots (ARCHITECTURE 9.2: no file polling inside an instance): mission scripts
//! (`ah_script_file`), sandbox documents (`ah_sandbox_file`, with their "content_file"), rows files (`ah_rows_file`) and
//! incident tables (`ah_incidents_file`), keyed by the path the settings name. The server builds a [`ContentStore`] at start
//! and swaps the whole `Arc` on a reload; every instance reads the snapshot it was made with.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use frontier_instance::SlotKey;
use serde_json::{Map, Value};

use crate::incident::Words;
use crate::json;
use crate::sandbox;
use crate::script::Beat;
use crate::slots::slot_key;

/// A sandbox document as loaded: the JSON (slot indices already mapped through its "index_map") and the units per cell of
/// its "content" / "content_file".
#[derive(Clone, Debug, Default)]
pub struct SandboxDoc {
    pub doc: Value,
    pub counts: BTreeMap<SlotKey, Vec<i64>>,
}

#[derive(Clone, Debug, Default)]
pub struct ContentStore {
    scripts: BTreeMap<String, Arc<Vec<Arc<Beat>>>>,
    sandboxes: BTreeMap<String, Arc<SandboxDoc>>,
    rows_files: BTreeMap<String, Arc<Vec<Value>>>,
    words: BTreeMap<String, Arc<Words>>,
    /// other JSON data files a feature names (ghost_light's sets)
    jsons: BTreeMap<String, Arc<Value>>,
    /// pvp_match_x360's PvP row set
    pvp_rows: Option<Arc<std::collections::BTreeSet<i64>>>,
    /// what could not be loaded (path -> why), for the instance's log
    pub problems: BTreeMap<String, String>,
}

fn parse(bytes: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("not JSON: {e}"))
}

impl ContentStore {
    pub fn new() -> ContentStore {
        ContentStore::default()
    }

    /// `script_for`: {"beats": [{"name", "on", "rows"}, ...]} or a bare list of beats.
    pub fn add_script(&mut self, key: &str, bytes: &[u8]) -> Result<usize, String> {
        let doc = parse(bytes)?;
        let listed = doc.get("beats").unwrap_or(&doc);
        let list = listed
            .as_array()
            .ok_or(r#"expected {"beats": [{"name", "on", "rows"}, ...]}"#)?;
        let mut beats = Vec::new();
        for b in list {
            if b.get("name").and_then(Value::as_str).is_none() {
                return Err(r#"expected {"beats": [{"name", "on", "rows"}, ...]}"#.into());
            }
            beats.push(Arc::new(Beat::from_json(b)));
        }
        let n = beats.len();
        self.scripts.insert(key.to_string(), Arc::new(beats));
        Ok(n)
    }

    /// `sandbox.load`: an object; "index_map" applied. `content_file`: the bytes of its "content_file" (research's
    /// squad_rows_<session>.json or a sensor_dump --squads output), when it has one.
    pub fn add_sandbox(
        &mut self,
        key: &str,
        bytes: &[u8],
        content_file: Option<&[u8]>,
    ) -> Result<(), String> {
        let mut doc = parse(bytes)?;
        if !doc.is_object() {
            return Err("expected an object".into());
        }
        if let Some(map) = doc
            .get("index_map")
            .cloned()
            .filter(|m| json::truthy(Some(m)))
        {
            doc = sandbox::remap_slots(&doc, &map);
        }
        let mut counts = BTreeMap::new();
        if let Some(c) = content_file {
            if let Ok(data) = parse(c) {
                counts = sandbox::content_file_counts(&data);
            }
        }
        for (k, v) in doc
            .get("content")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(key) = slot_key(&Value::String(k.clone())) {
                let c: Vec<i64> = json::one_or_many(Some(v))
                    .iter()
                    .filter_map(|x| json::int(x))
                    .collect();
                if !c.is_empty() {
                    counts.insert(key, c);
                }
            }
        }
        self.sandboxes
            .insert(key.to_string(), Arc::new(SandboxDoc { doc, counts }));
        Ok(())
    }

    /// m4_earth_x360 `_install_sandbox`'s load: the document `base_key` (already loaded) with `extras` laid over it in order
    /// (`merge_sandbox`), stored under `key`. The units per cell are the base's content file plus the merged "content".
    /// `mark`: the section hooks' data for this document (hooks::build_mark), kept in it under [`sandbox::COSMO_MARK`].
    pub fn add_sandbox_overlay(
        &mut self,
        key: &str,
        base_key: &str,
        extras: &[Value],
        mark: Option<Value>,
    ) {
        let Some(base) = self.sandboxes.get(base_key).cloned() else {
            return;
        };
        let mut doc = base.doc.clone();
        for x in extras {
            doc = merge_sandbox(&doc, x);
        }
        if let (Some(m), Some(o)) = (mark, doc.as_object_mut()) {
            o.insert(sandbox::COSMO_MARK.into(), m);
        }
        let mut counts = base.counts.clone();
        for (k, v) in doc
            .get("content")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(key) = slot_key(&Value::String(k.clone())) {
                let c: Vec<i64> = json::one_or_many(Some(v))
                    .iter()
                    .filter_map(|x| json::int(x))
                    .collect();
                if !c.is_empty() {
                    counts.insert(key, c);
                }
            }
        }
        self.sandboxes
            .insert(key.to_string(), Arc::new(SandboxDoc { doc, counts }));
    }

    /// `rows_file_for`: a list of row entries, or {"rows": [...]}.
    pub fn add_rows_file(&mut self, key: &str, bytes: &[u8]) -> Result<usize, String> {
        let doc = parse(bytes)?;
        let list = doc
            .get("rows")
            .unwrap_or(&doc)
            .as_array()
            .filter(|l| l.iter().all(Value::is_object))
            .ok_or(r#"expected a list of row entries, or {"rows": [...]}"#)?
            .clone();
        let n = list.len();
        self.rows_files.insert(key.to_string(), Arc::new(list));
        Ok(n)
    }

    /// `loot.incident_words(path)`.
    pub fn add_incidents(&mut self, key: &str, bytes: &[u8]) -> Result<(), String> {
        let doc = parse(bytes)?;
        self.words
            .insert(key.to_string(), Arc::new(Words::from_dump(&doc)));
        Ok(())
    }

    /// Loads every content file the settings name (`ah_script_file`, `ah_sandbox_file` (+ its "content_file"),
    /// `ah_rows_file`, `ah_incidents_file`), each path resolved by `resolve` (the server's rule: relative to the destiny_re
    /// root, as `items.resolve_path`). A file that cannot be used is recorded in `problems`; the rest loads.
    pub fn load_settings(
        &mut self,
        settings: &Map<String, Value>,
        resolve: &dyn Fn(&str) -> std::path::PathBuf,
    ) {
        let read = |p: &str| -> Result<Vec<u8>, String> {
            let path = resolve(p);
            std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))
        };
        if let Some(p) = settings.get("ah_script_file").and_then(Value::as_str) {
            if !self.scripts.contains_key(p) {
                if let Err(e) = read(p).and_then(|b| self.add_script(p, &b)) {
                    self.problems.insert(p.to_string(), e);
                }
            }
        }
        if let Some(p) = settings.get("ah_sandbox_file").and_then(Value::as_str) {
            if !self.sandboxes.contains_key(p) {
                let r = read(p).and_then(|b| {
                    let doc = parse(&b)?;
                    let cf = doc
                        .get("content_file")
                        .and_then(Value::as_str)
                        .and_then(|c| read(c).ok());
                    self.add_sandbox(p, &b, cf.as_deref())
                });
                if let Err(e) = r {
                    self.problems.insert(p.to_string(), e);
                }
            }
            // m4_earth_x360 "sandbox": the Earth file, then xdr_earth_sandbox_extra, laid over the base document
            let extras = earth_sandbox_paths(settings);
            let mut hook_problems = Vec::new();
            let read_json = |x: &str| read(x).and_then(|b| parse(&b));
            let mark = crate::hooks::build_mark(settings, &read_json, &mut hook_problems);
            if (!extras.is_empty() || mark.is_some()) && self.sandboxes.contains_key(p) {
                let key = sandbox_key(settings).unwrap_or_default();
                if !self.sandboxes.contains_key(&key) {
                    let mut files = Vec::new();
                    let mut failed = None;
                    for x in &extras {
                        match read(x).and_then(|b| parse(&b)) {
                            Ok(doc) => files.push(doc),
                            Err(e) => {
                                // the Python returns the base document (and names the problem) when a file is missing or bad
                                failed = Some(format!("xdr_earth_sandbox {x}: {e}"));
                                break;
                            }
                        }
                    }
                    if let Some(why) = hook_problems.first() {
                        self.problems
                            .insert(format!("{key} (section hooks)"), why.clone());
                    }
                    match failed {
                        None => self.add_sandbox_overlay(&key, p, &files, mark.clone()),
                        Some(why) => {
                            self.add_sandbox_overlay(&key, p, &[], mark.clone());
                            self.problems.insert(key, why);
                        }
                    }
                }
            }
        }
        if let Some((_, crate::pvp::Rows::Pvp)) = crate::pvp::config(settings) {
            if self.pvp_rows.is_none() {
                let root = settings
                    .get("xdr_pvp_scenarios_dir")
                    .and_then(Value::as_str)
                    .unwrap_or(crate::pvp::DEFAULT_ROOT);
                self.pvp_rows = Some(Arc::new(crate::pvp::pvp_rows(&resolve(root))));
            }
        }
        for p in crate::infiltrate::data_paths(settings) {
            if let std::collections::btree_map::Entry::Vacant(e) = self.jsons.entry(p.clone()) {
                match read(&p).and_then(|b| parse(&b)) {
                    Ok(v) => {
                        e.insert(Arc::new(v));
                    }
                    Err(err) => {
                        self.problems.insert(p, err);
                    }
                }
            }
        }
        if let Some(p) = crate::darkness::file_path(settings) {
            if let std::collections::btree_map::Entry::Vacant(e) = self.jsons.entry(p.clone()) {
                match read(&p).and_then(|b| parse(&b)) {
                    Ok(v) => {
                        e.insert(Arc::new(v));
                    }
                    Err(err) => {
                        self.problems.insert(p, err);
                    }
                }
            }
        }
        // fr5_crucible balance: the ratings file as it stands (a missing file = no ratings yet, as the Python's Ratings.load)
        if let Some(p) = crate::crucible::P8::ratings_path(settings) {
            if let std::collections::btree_map::Entry::Vacant(e) = self.jsons.entry(p.clone()) {
                if let Ok(v) = read(&p).and_then(|b| parse(&b)) {
                    e.insert(Arc::new(v));
                }
            }
        }
        // m5_objectives: the objective images (one file, or every <earth root>/<dir>/objective_images.json; X5-5)
        if crate::m5_images::enabled(settings) {
            match crate::m5_images::single_file(settings) {
                Some(p) => {
                    if let std::collections::btree_map::Entry::Vacant(e) =
                        self.jsons.entry(p.clone())
                    {
                        match read(&p).and_then(|b| parse(&b)) {
                            Ok(v) => {
                                e.insert(Arc::new(v));
                            }
                            Err(err) => {
                                self.problems.insert(p, err);
                            }
                        }
                    }
                }
                None => {
                    let root = resolve(&crate::m5_images::root(settings));
                    if let Ok(dirs) = std::fs::read_dir(&root) {
                        for d in dirs.flatten() {
                            let name = d.file_name().to_string_lossy().to_string();
                            let key = crate::m5_images::store_key(&name);
                            if self.jsons.contains_key(&key) {
                                continue;
                            }
                            let f = d.path().join("objective_images.json");
                            if let Ok(b) = std::fs::read(&f) {
                                match parse(&b) {
                                    Ok(v) => {
                                        self.jsons.insert(key, Arc::new(v));
                                    }
                                    Err(err) => {
                                        self.problems.insert(f.display().to_string(), err);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // moon_loot_x360: the Moon's node / chest slots and the elite squad census (X5)
        if let Some((data, elites)) = crate::moon_loot::paths(settings) {
            for p in [data, elites] {
                if let std::collections::btree_map::Entry::Vacant(e) = self.jsons.entry(p.clone()) {
                    match read(&p).and_then(|b| parse(&b)) {
                        Ok(v) => {
                            e.insert(Arc::new(v));
                        }
                        Err(err) => {
                            self.problems.insert(p, err);
                        }
                    }
                }
            }
        }
        if let Some(p) = crate::ghost::data_path(settings) {
            if let std::collections::btree_map::Entry::Vacant(e) = self.jsons.entry(p.clone()) {
                match read(&p).and_then(|b| parse(&b)) {
                    Ok(v) => {
                        e.insert(Arc::new(v));
                    }
                    Err(err) => {
                        self.problems.insert(p, err);
                    }
                }
            }
        }
        if let Some(p) = settings.get("ah_rows_file").and_then(Value::as_str) {
            if !self.rows_files.contains_key(p) {
                if let Err(e) = read(p).and_then(|b| self.add_rows_file(p, &b)) {
                    self.problems.insert(p.to_string(), e);
                }
            }
        }
        if let Some(p) = settings.get("ah_incidents_file").and_then(Value::as_str) {
            if !self.words.contains_key(p) {
                if let Err(e) = read(p).and_then(|b| self.add_incidents(p, &b)) {
                    self.problems.insert(p.to_string(), e);
                }
            }
        }
    }

    pub fn script(&self, key: &str) -> Option<Arc<Vec<Arc<Beat>>>> {
        self.scripts.get(key).cloned()
    }

    pub fn sandbox(&self, key: &str) -> Option<Arc<SandboxDoc>> {
        self.sandboxes.get(key).cloned()
    }

    /// A JSON data file loaded by [`ContentStore::load_settings`] (None when not loaded).
    /// pvp_match_x360 `pvp_rows` (loaded when `xdr_pvp_match` names the "pvp" rows)
    pub fn pvp_rows(&self) -> Option<Arc<std::collections::BTreeSet<i64>>> {
        self.pvp_rows.clone()
    }

    /// Replaces the JSON document of `key` (X6: the newest crucible ratings laid over the store before each instance).
    pub fn set_json(&mut self, key: &str, v: Arc<Value>) {
        self.jsons.insert(key.to_string(), v);
    }

    /// A JSON document under `key` (tests; the settings' own files are read by `load_settings`).
    pub fn add_json(&mut self, key: &str, doc: Value) {
        self.jsons.insert(key.to_string(), Arc::new(doc));
    }

    pub fn json(&self, key: &str) -> Option<Arc<Value>> {
        self.jsons.get(key).cloned()
    }

    pub fn rows_file(&self, key: &str) -> Option<Arc<Vec<Value>>> {
        self.rows_files.get(key).cloned()
    }

    pub fn words(&self, key: &str) -> Option<Arc<Words>> {
        self.words.get(key).cloned()
    }
}

/// Reads a file at load time (never inside an instance).
pub fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// m4_earth_x360's default Earth sandbox (`default_sandbox()`: ../scenarios_earth/sandbox_earth.json beside the handlers), as a
/// path relative to the destiny_re root the server resolves content against.
pub const EARTH_SANDBOX_DEFAULT: &str = "../XeniaDestiny/server/scenarios_earth/sandbox_earth.json";

/// The files m4_earth_x360's "sandbox" feature lays over `ah_sandbox_file`, in order: `xdr_earth_sandbox` (default
/// [`EARTH_SANDBOX_DEFAULT`]), then `xdr_earth_sandbox_extra` without repeating it. Empty unless `xdr_earth_overlay` lists
/// "sandbox" and a sandbox file is set.
pub fn earth_sandbox_paths(settings: &Map<String, Value>) -> Vec<String> {
    let listed = json::one_or_many(settings.get("xdr_earth_overlay"))
        .iter()
        .any(|f| f.as_str() == Some("sandbox"));
    if !listed
        || settings
            .get("ah_sandbox_file")
            .and_then(Value::as_str)
            .is_none()
    {
        return Vec::new();
    }
    let first = settings
        .get("xdr_earth_sandbox")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(EARTH_SANDBOX_DEFAULT)
        .to_string();
    let mut out = vec![first.clone()];
    for x in json::one_or_many(settings.get("xdr_earth_sandbox_extra")) {
        if let Some(p) = x.as_str().filter(|p| !p.is_empty() && *p != first) {
            out.push(p.to_string());
        }
    }
    out
}

/// The section hooks' data for a document of these settings (hooks::build_mark) with no files read: for callers that
/// build a document themselves (tests). The content store reads the hooks' data files.
pub fn cosmo_mark(settings: &Map<String, Value>) -> Option<Value> {
    crate::hooks::build_mark(settings, &|_| Err("not read".into()), &mut Vec::new())
}

/// The content-store key of an instance's sandbox document: `ah_sandbox_file`, or with the Earth overlay
/// "<file>+<overlay 1>+<overlay 2>..." (a different overlay list is a different document), and "#<cosmo mark>" when
/// cosmo_roam's section hooks are on.
pub fn sandbox_key(settings: &Map<String, Value>) -> Option<String> {
    let base = settings.get("ah_sandbox_file").and_then(Value::as_str)?;
    let extras = earth_sandbox_paths(settings);
    let mut key = std::iter::once(base.to_string())
        .chain(extras)
        .collect::<Vec<_>>()
        .join("+");
    if let Some(h) = crate::hooks::hooks_key(settings) {
        key.push('#');
        key.push_str(&h);
    }
    Some(key)
}

/// `m4_earth_x360.merge_sandbox`: `base` with the scenarios, forms, loot and content of `extra` laid over it (extra's scenario
/// sections replace the base's of the same name; "ambient_from" / "ambient_bubbles" copy the base's bubbles of another
/// scenario for the bubbles the section does not fill). `extra`'s slot references are remapped by its own index_map first.
pub fn merge_sandbox(base: &Value, extra: &Value) -> Value {
    let extra = match extra.get("index_map").filter(|m| json::truthy(Some(m))) {
        Some(m) => sandbox::remap_slots(extra, m),
        None => extra.clone(),
    };
    let mut out = base.as_object().cloned().unwrap_or_default();
    let mut scen = out
        .get("scenarios")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (name, section) in extra
        .get("scenarios")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let mut section = section.as_object().cloned().unwrap_or_default();
        let source = section.remove("ambient_from");
        let wanted = section.remove("ambient_bubbles");
        if let Some(src) = source
            .as_ref()
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let theirs = base
                .get("scenarios")
                .and_then(|s| s.get(src))
                .and_then(|s| s.get("bubbles"))
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut bubbles = section
                .get("bubbles")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for b in wanted
                .as_ref()
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let k = match b {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                if !bubbles.contains_key(&k) {
                    if let Some(v) = theirs.get(&k) {
                        bubbles.insert(k, v.clone());
                    }
                }
            }
            if !bubbles.is_empty() {
                section.insert("bubbles".into(), Value::Object(bubbles));
            }
        }
        scen.insert(name.clone(), Value::Object(section));
    }
    out.insert("scenarios".into(), Value::Object(scen));
    for key in ["forms", "loot", "content", "squads", "kinds"] {
        if let Some(x) = extra.get(key).and_then(Value::as_object) {
            let mut merged = out
                .get(key)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (k, v) in x {
                merged.insert(k.clone(), v.clone());
            }
            out.insert(key.into(), Value::Object(merged));
        }
    }
    if extra.get("default_units").is_some() && !out.contains_key("default_units") {
        out.insert("default_units".into(), extra["default_units"].clone());
    }
    Value::Object(out)
}
