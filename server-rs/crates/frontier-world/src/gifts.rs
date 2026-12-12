//! The /give gift ledger (XeniaDestiny/server/handlers/chat_cmd_x360.py CMD-1: find_item, give, deliver; X2b for X4's
//! SocialFacts::give_item). A gift is owed to a player (XUID) in `chat_gifts<sfx>.json` next to the world's account file, and delivered
//! on that player's world link (Session::tick): one instanced item per count into the item's own bucket, else LOST ITEMS (20); what
//! cannot be placed waits `give_retry_s` (60 s). The chat replies ("You received ...") go out as "chat_reply" {xuid, text} world events
//! (X4's chat side shows them).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::int_of;

pub const LOST_ITEMS: i64 = 20;
const COMMENT: &str = "CMD-1 (XeniaDestiny/server/handlers/chat_cmd_x360.py): /give gifts owed (delivered on the player's world link)";

/// Y13: wakes the receiver's world link (fn(XUID)): the gift goes out at once, not at that link's next client message.
pub type GiftWaker = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
pub struct Gifts {
    state: Mutex<Option<State>>,
    /// set once by the WorldService
    pub waker: std::sync::OnceLock<GiftWaker>,
}

struct State {
    path: PathBuf,
    doc: Map<String, Json>,
    seq: u64,
    retry: HashMap<String, f64>,
}

/// chat_cmd_x360 _sfx_path: `<prefix><sfx>.json` next to the account file (accounts<sfx>.json).
pub fn sfx_path(state_file: &Path, prefix: &str) -> PathBuf {
    let stem = state_file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("accounts");
    let sfx = stem
        .strip_prefix("accounts")
        .map_or_else(|| format!("_{stem}"), str::to_string);
    state_file
        .parent()
        .unwrap_or(Path::new("."))
        .join(format!("{prefix}{sfx}.json"))
}

fn givable(info: Option<&Json>) -> bool {
    info.is_some_and(|i| {
        i.get("instanced").is_some_and(crate::config::truthy)
            && i.get("bucket").is_some_and(|b| !b.is_null())
    })
}

/// CG-1 (the user 2026-10-30: "run /give 'admin cloak' to 'testplayer1' on staging"): a custom item of ws_custom_items_file by
/// `custom:<name>`, or a query equal to its name (any case, spaces read as underscores) -> (its name, how it reads: "Admin Cloak").
/// None: not a custom item. The class's base row is picked at delivery (the gift goes to the receiver's character then).
pub fn find_custom(custom: &crate::econ::custom::CustomItems, q: &str) -> Option<(String, String)> {
    let q = q.trim();
    let key = q
        .strip_prefix("custom:")
        .or_else(|| q.strip_prefix("CUSTOM:"))
        .unwrap_or(q)
        .trim()
        .to_lowercase()
        .replace(' ', "_");
    let items = custom.table.as_ref()?.get("items")?.as_object()?;
    let name = items.keys().find(|k| k.to_lowercase() == key)?.clone();
    let shown = name
        .split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ");
    Some((name, shown))
}

/// chat_cmd_x360 find_item: an index, an exact name or a unique prefix (any case) among the instanced items.
pub fn find_item(cat: &Catalog, q: &str) -> Result<(i64, String), String> {
    let q = q.trim();
    if q.is_empty() {
        return Err("Name an item.".into());
    }
    if q.bytes().all(|b| b.is_ascii_digit()) {
        let i: i64 = q
            .parse()
            .map_err(|_| format!("Item {q} is not an item that can be given."))?;
        let info = cat.item(i);
        if !givable(info) {
            return Err(format!("Item {q} is not an item that can be given."));
        }
        let name = info
            .and_then(|i| i.get("name"))
            .and_then(Json::as_str)
            .unwrap_or(q)
            .to_string();
        return Ok((i, name));
    }
    let ql = q.to_lowercase();
    let pool: Vec<(i64, String)> = cat
        .items
        .iter()
        .filter(|(_, v)| givable(Some(v)))
        .filter_map(|(i, v)| Some((*i, v.get("name")?.as_str()?.to_string())))
        .filter(|(_, n)| !n.is_empty())
        .collect();
    let exact: Vec<&(i64, String)> = pool
        .iter()
        .filter(|(_, n)| n.to_lowercase() == ql)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0].clone());
    }
    let pre: Vec<&(i64, String)> = if exact.is_empty() {
        pool.iter()
            .filter(|(_, n)| n.to_lowercase().starts_with(&ql))
            .collect()
    } else {
        exact
    };
    match pre.len() {
        1 => Ok(pre[0].clone()),
        0 => Err(format!("No item called {q}.")),
        n => Err(format!(
            "{n} items match: {}.",
            pre.iter()
                .take(4)
                .map(|(i, n)| format!("{n} ({i})"))
                .collect::<Vec<_>>()
                .join("; ")
        )),
    }
}

impl Gifts {
    fn with<R>(&self, path: &Path, f: impl FnOnce(&mut State) -> R) -> R {
        let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if g.as_ref().is_none_or(|s| s.path != path) {
            let doc = std::fs::read(path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
                .and_then(|d| d.as_object().cloned())
                .unwrap_or_default();
            *g = Some(State {
                path: path.to_path_buf(),
                doc,
                seq: 0,
                retry: HashMap::new(),
            });
        }
        let st = g.as_mut().expect("loaded");
        st.doc.entry("owed").or_insert_with(|| json!({}));
        st.doc.entry("done").or_insert_with(|| json!([]));
        f(st)
    }

    fn save(st: &mut State) {
        st.doc.insert("_comment".into(), json!(COMMENT));
        if let Some(d) = st.doc.get_mut("done").and_then(Json::as_array_mut) {
            let n = d.len();
            if n > 200 {
                d.drain(..n - 200);
            }
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&Json::Object(st.doc.clone())) {
            let _ = frontier_shell::store::write_json_atomic(&st.path, &bytes, false);
        }
    }

    /// chat_cmd_x360 give: the gift owed (and written) -> its id.
    #[allow(clippy::too_many_arguments)]
    pub fn give(
        &self,
        path: &Path,
        by: &str,
        xuid: &str,
        index: i64,
        name: &str,
        n: i64,
        custom: Option<&str>,
        now: f64,
    ) -> String {
        self.with(path, |st| {
            st.seq += 1;
            let gid = format!("g{}-{}", now as i64, st.seq);
            let owed = st
                .doc
                .get_mut("owed")
                .and_then(Json::as_object_mut)
                .expect("owed");
            let list = owed.entry(xuid.to_string()).or_insert_with(|| json!([]));
            if let Some(l) = list.as_array_mut() {
                let mut g = json!({"id": gid, "index": index, "name": name, "n": n, "left": n, "by": by,
                                   "t": (now * 10.0).round() / 10.0});
                if let Some(c) = custom {
                    // CG-1: the index is the receiving character's class row, set at delivery
                    g["custom"] = json!(c);
                }
                l.push(g);
            }
            Self::save(st);
            gid
        })
    }

    /// The gifts owed to `xuid` now (empty while its retry wait runs).
    pub fn owed(&self, path: &Path, xuid: &str, now: f64) -> Vec<Json> {
        self.with(path, |st| {
            if st.retry.get(xuid).is_some_and(|t| now < *t) {
                return Vec::new();
            }
            st.doc
                .get("owed")
                .and_then(|o| o.get(xuid))
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default()
        })
    }

    /// After a delivery pass: the gifts' `left` written back, finished ones moved to "done", a retry wait when one is still owed.
    pub fn settle(&self, path: &Path, xuid: &str, after: &[Json], retry_until: Option<f64>) {
        self.with(path, |st| {
            if let Some(t) = retry_until {
                st.retry.insert(xuid.to_string(), t);
            }
            let left: Vec<Json> = after.iter().filter(|g| g.get("left").and_then(int_of).unwrap_or(0) > 0).cloned().collect();
            let done: Vec<Json> = after
                .iter()
                .filter(|g| g.get("left").and_then(int_of).unwrap_or(0) <= 0)
                .map(|g| json!({"id": g.get("id"), "xuid": xuid, "index": g.get("index"), "n": g.get("n")}))
                .collect();
            let owed = st.doc.get_mut("owed").and_then(Json::as_object_mut).expect("owed");
            if left.is_empty() {
                owed.remove(xuid);
            } else {
                owed.insert(xuid.to_string(), Json::Array(left));
            }
            if let Some(d) = st.doc.get_mut("done").and_then(Json::as_array_mut) {
                d.extend(done);
            }
            Self::save(st);
        })
    }
}

/// X4's SocialFacts::give_item (chat_cmd_x360 /give): the item found and the gift owed to `to` (an XUID); delivered at that player's
/// next world tick. -> (gift id, index, name) or the refusal text.
pub fn give_item(
    world: &crate::rules::World,
    rules: &crate::rules::Rules,
    to: &str,
    query: &str,
    n: i64,
    by: &str,
    now: f64,
) -> Result<(String, i64, String), String> {
    let path = rules
        .gifts_path
        .as_ref()
        .ok_or("Gifts are off on this world.")?;
    // CG-1: `custom:<name>` is always a custom item; a plain query is one when it names a custom item exactly
    let explicit = query.trim().to_lowercase().starts_with("custom:");
    let (index, name, custom) = match find_custom(&rules.opts.econ.custom, query) {
        Some((c, shown)) => (-1, shown, Some(c)),
        None if explicit => {
            return Err(format!(
                "No custom item called {} (ws_custom_items_file).",
                query.trim()[7..].trim()
            ))
        }
        None => {
            let (i, n) = find_item(&rules.catalog, query)?;
            (i, n, None)
        }
    };
    let to = to.to_uppercase();
    let gid = world.gifts.give(
        path,
        by,
        &to,
        index,
        &name,
        n.max(1),
        custom.as_deref(),
        now,
    );
    // Y13: the Python's receiver gets it at its world link's next `_loot_tick` (every tick); here the link's tick runs per client
    // message, so the receiver's player actor is woken
    if let Some(w) = world.gifts.waker.get() {
        w(&to);
    }
    Ok((gid, index, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_round_trip() {
        assert_eq!(
            sfx_path(Path::new("/s/accounts_prod.json"), "chat_gifts"),
            PathBuf::from("/s/chat_gifts_prod.json")
        );
        assert_eq!(
            sfx_path(Path::new("/s/world.json"), "chat_gifts"),
            PathBuf::from("/s/chat_gifts_world.json")
        );
        let dir = std::env::temp_dir().join(format!("frontier_gifts_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("chat_gifts.json");
        let g = Gifts::default();
        let id = g.give(
            &path,
            "0009F10000000001",
            "0009F10000000002",
            1626,
            "Alchemist Cast",
            2,
            None,
            100.0,
        );
        let owed = g.owed(&path, "0009F10000000002", 100.0);
        assert_eq!(owed.len(), 1);
        assert_eq!(owed[0]["id"], json!(id));
        let mut after = owed.clone();
        after[0]["left"] = json!(0);
        g.settle(&path, "0009F10000000002", &after, None);
        assert!(g.owed(&path, "0009F10000000002", 101.0).is_empty());
        let doc: Json = serde_json::from_slice(&std::fs::read(&path).expect("file")).expect("json");
        assert_eq!(doc["done"].as_array().map(Vec::len), Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
