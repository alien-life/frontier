//! Accounts as gamestate.py keeps them, and the book of committed accounts.
//!
//! The file (`ws_state_file`, default `server/state/accounts.json`) is `{"_comment", "accounts": [Account.to_json(), ...]}`.
//! Characters stay JSON objects: items.py, bounties.py and the XeniaDestiny handlers keep their own keys in them (every key
//! survives a load / save). Ids are u64 (the Python's are positive and below 2^63).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{json, Map, Value as Json};
use sha1::{Digest, Sha1};

/// gamestate.auto_account_id: a stable, positive, non-zero id from the platform id.
pub fn auto_account_id(platform_id: &[u8]) -> u64 {
    let mut h = Sha1::new();
    h.update(b"destiny_re account:");
    h.update(platform_id);
    let d = h.finalize();
    0x0100_0000_0000_0000 | be48(&d[..6])
}

fn be48(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |a, x| (a << 8) | u64::from(*x))
}

/// gamestate.Account.add_character's id: from the account id and the character's position.
pub fn character_id(account_id: u64, index: usize) -> u64 {
    let mut h = Sha1::new();
    h.update(b"destiny_re character:");
    h.update(account_id.to_be_bytes());
    h.update([index as u8]);
    let d = h.finalize();
    0x0200_0000_0000_0000 | be48(&d[..6])
}

/// The 360 platform id of a XUID: its 8 bytes padded with zeros (wire.py xuid_platform_id, FINDINGS X77).
pub fn xuid_platform_id(xuid: &str, size: usize) -> Option<Vec<u8>> {
    let t = xuid.trim();
    if t.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(size.max(t.len() / 2));
    for i in (0..t.len()).step_by(2) {
        out.push(u8::from_str_radix(t.get(i..i + 2)?, 16).ok()?);
    }
    if out.len() < size {
        out.resize(size, 0);
    }
    Some(out)
}

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// gamestate.Account.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub account_id: u64,
    pub platform_id: Vec<u8>,
    pub created: Json,
    pub logins: i64,
    pub client_key: Json,
    /// the 701 profile value (offset keys as strings), or None
    pub profile: Option<Json>,
    pub profile_updates: i64,
    /// [{"id", "race", "gender", "class", "appearance", "name", "created", "profile", "items", ...}]
    pub characters: Vec<Map<String, Json>>,
    pub unlocks: Map<String, Json>,
    pub unlocks_b: Map<String, Json>,
    pub inventory: Map<String, Json>,
    pub loadout_unlocks: Map<String, Json>,
    pub loadout_unlock_seen: Vec<i64>,
}

impl Account {
    pub fn new(account_id: u64, platform_id: &[u8], now: f64) -> Account {
        Account {
            account_id,
            platform_id: platform_id.to_vec(),
            created: json!(now),
            logins: 0,
            client_key: Json::Null,
            profile: None,
            profile_updates: 0,
            characters: Vec::new(),
            unlocks: Map::new(),
            unlocks_b: Map::new(),
            inventory: Map::new(),
            loadout_unlocks: Map::new(),
            loadout_unlock_seen: Vec::new(),
        }
    }

    /// The online name: the platform id up to its first zero, latin-1.
    pub fn platform_text(&self) -> String {
        self.platform_id
            .split(|b| *b == 0)
            .next()
            .unwrap_or(&[])
            .iter()
            .map(|b| char::from(*b))
            .collect()
    }

    /// The XUID of a 360 account (its platform id's first 8 bytes, upper hex).
    pub fn xuid(&self) -> String {
        hex(&self.platform_id[..self.platform_id.len().min(8)]).to_uppercase()
    }

    pub fn character_index(&self, id: u64) -> Option<usize> {
        self.characters.iter().position(|c| char_id(c) == id)
    }
    pub fn character(&self, id: u64) -> Option<&Map<String, Json>> {
        self.characters.iter().find(|c| char_id(c) == id)
    }
    pub fn character_mut(&mut self, id: u64) -> Option<&mut Map<String, Json>> {
        self.characters.iter_mut().find(|c| char_id(c) == id)
    }
    pub fn character_ids(&self) -> Vec<u64> {
        self.characters.iter().map(char_id).collect()
    }

    /// gamestate.Account.add_character.
    pub fn add_character(
        &mut self,
        race: i64,
        gender: i64,
        klass: i64,
        appearance: Json,
        name: &str,
        now: f64,
    ) -> u64 {
        let id = character_id(self.account_id, self.characters.len());
        let mut c = Map::new();
        c.insert("id".into(), json!(id));
        c.insert("race".into(), json!(race));
        c.insert("gender".into(), json!(gender));
        c.insert("class".into(), json!(klass));
        c.insert("appearance".into(), appearance);
        c.insert("name".into(), json!(name));
        c.insert("created".into(), json!(now));
        c.insert("profile".into(), Json::Null);
        self.characters.push(c);
        id
    }

    /// gamestate.Account.to_json.
    pub fn to_json(&self) -> Json {
        json!({
            "account_id": self.account_id,
            "platform_id": hex(&self.platform_id),
            "created": self.created,
            "logins": self.logins,
            "client_key": self.client_key,
            "profile": self.profile.clone().unwrap_or(Json::Null),
            "profile_updates": self.profile_updates,
            "characters": self.characters,
            "unlocks": self.unlocks,
            "unlocks_b": self.unlocks_b,
            "inventory": self.inventory,
            "loadout_unlocks": self.loadout_unlocks,
            "loadout_unlock_seen": self.loadout_unlock_seen,
        })
    }

    /// gamestate.Account.from_json (unknown top-level keys are dropped, as there).
    pub fn from_json(d: &Json) -> Result<Account, String> {
        let o = d.as_object().ok_or("an account is not an object")?;
        let account_id = o
            .get("account_id")
            .and_then(|v| v.as_u64().or_else(|| v.as_i64().map(|i| i as u64)))
            .ok_or("KeyError: 'account_id'")?;
        let platform_id = o
            .get("platform_id")
            .and_then(Json::as_str)
            .and_then(unhex)
            .ok_or("KeyError: 'platform_id'")?;
        let map_of = |k: &str| -> Map<String, Json> {
            o.get(k)
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default()
        };
        let characters = match o.get("characters") {
            Some(Json::Array(a)) => a
                .iter()
                .map(|c| c.as_object().cloned().ok_or("a character is not an object"))
                .collect::<Result<Vec<_>, _>>()?,
            _ => Vec::new(),
        };
        Ok(Account {
            account_id,
            platform_id,
            created: o.get("created").cloned().unwrap_or(Json::Null),
            logins: o.get("logins").and_then(Json::as_i64).unwrap_or(0),
            client_key: o.get("client_key").cloned().unwrap_or(Json::Null),
            profile: o.get("profile").filter(|p| !p.is_null()).cloned(),
            profile_updates: o.get("profile_updates").and_then(Json::as_i64).unwrap_or(0),
            characters,
            unlocks: map_of("unlocks"),
            unlocks_b: map_of("unlocks_b"),
            inventory: map_of("inventory"),
            loadout_unlocks: map_of("loadout_unlocks"),
            loadout_unlock_seen: o
                .get("loadout_unlock_seen")
                .and_then(Json::as_array)
                .map(|a| a.iter().filter_map(crate::config::int_of).collect())
                .unwrap_or_default(),
        })
    }
}

/// A character's id.
pub fn char_id(c: &Map<String, Json>) -> u64 {
    c.get("id")
        .and_then(|v| v.as_u64().or_else(|| v.as_i64().map(|i| i as u64)))
        .unwrap_or(0)
}

pub fn char_int(c: &Map<String, Json>, key: &str) -> i64 {
    c.get(key).and_then(crate::config::int_of).unwrap_or(0)
}

/// What another service may ask about accounts (V1's 0x17, V2's join check, the families of another player).
pub trait AccountsRead: Send + Sync {
    fn peek(&self, platform_id: &[u8]) -> Option<Arc<Account>>;
    fn by_id(&self, account_id: u64) -> Option<Arc<Account>>;
}

#[derive(Default)]
struct BookInner {
    order: Vec<Vec<u8>>,
    by_platform: HashMap<Vec<u8>, Arc<Account>>,
    seq: u64,
}

/// What loading the state file found (gamestate.Store.configure's description).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoadInfo {
    pub file: Option<PathBuf>,
    pub accounts: usize,
    pub load_error: Option<String>,
    pub load_warning: Option<String>,
    pub source: Option<&'static str>,
}

/// The committed accounts (gamestate.STORE): shared, read-mostly. Each signed-in account is owned by its PlayerActor,
/// which commits every change here; the [`crate::actor::AccountsWriter`] persists the book.
pub struct AccountBook {
    inner: Mutex<BookInner>,
    pub info: LoadInfo,
}

impl AccountBook {
    pub fn in_memory() -> AccountBook {
        AccountBook {
            inner: Mutex::new(BookInner::default()),
            info: LoadInfo::default(),
        }
    }

    /// gamestate.Store._load: the main file, else its .prev copy (and the damaged main file set aside).
    pub fn load(path: &Path) -> AccountBook {
        let (doc, source, error) = frontier_shell::store::read_json(path);
        let mut inner = BookInner::default();
        let mut info = LoadInfo {
            file: Some(path.to_path_buf()),
            ..LoadInfo::default()
        };
        let parsed: Result<(), String> = (|| {
            let accounts = doc
                .as_ref()
                .and_then(|d| d.get("accounts"))
                .and_then(Json::as_array)
                .cloned()
                .unwrap_or_default();
            for a in &accounts {
                let acc = Account::from_json(a)?;
                if !inner.by_platform.contains_key(&acc.platform_id) {
                    inner.order.push(acc.platform_id.clone());
                    inner
                        .by_platform
                        .insert(acc.platform_id.clone(), Arc::new(acc));
                }
            }
            Ok(())
        })();
        match (parsed, source) {
            (Err(e), _) => {
                inner = BookInner::default();
                info.load_error = Some(e);
            }
            (Ok(()), Some(frontier_shell::store::Source::Prev)) => {
                info.source = Some("prev");
                info.load_warning = Some(format!(
                    "{} did not load ({}); using {}.prev",
                    path.display(),
                    error.clone().unwrap_or_default(),
                    path.display()
                ));
                let _ = frontier_shell::store::set_aside(path);
            }
            (Ok(()), Some(frontier_shell::store::Source::Main)) => info.source = Some("main"),
            (Ok(()), None) => {
                if let Some(e) = error {
                    info.load_error = Some(e);
                }
            }
        }
        info.accounts = inner.order.len();
        AccountBook {
            inner: Mutex::new(inner),
            info,
        }
    }

    /// A book from a document already read (tests, fixtures).
    pub fn from_document(doc: &Json) -> Result<AccountBook, String> {
        let mut inner = BookInner::default();
        for a in doc
            .get("accounts")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
        {
            let acc = Account::from_json(&a)?;
            if !inner.by_platform.contains_key(&acc.platform_id) {
                inner.order.push(acc.platform_id.clone());
                inner
                    .by_platform
                    .insert(acc.platform_id.clone(), Arc::new(acc));
            }
        }
        let info = LoadInfo {
            accounts: inner.order.len(),
            ..LoadInfo::default()
        };
        Ok(AccountBook {
            inner: Mutex::new(inner),
            info,
        })
    }

    fn lock(&self) -> MutexGuard<'_, BookInner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// gamestate.Store.account_for: -> (the account, created now?). `wanted` = an id the settings pin.
    pub fn account_for(
        &self,
        platform_id: &[u8],
        wanted: Option<u64>,
        now: f64,
    ) -> (Account, bool) {
        let mut g = self.lock();
        if let Some(acc) = g.by_platform.get(platform_id) {
            let mut acc = (**acc).clone();
            if let Some(w) = wanted {
                if acc.account_id != w {
                    acc.account_id = w;
                }
            }
            return (acc, false);
        }
        let mut new_id = wanted.unwrap_or_else(|| auto_account_id(platform_id));
        if wanted.is_none() {
            // an account renamed to another online name keeps the id derived from its OLD name: a new account of that
            // old name must not get the same id (server/tools/rename_player.py)
            let taken: std::collections::HashSet<u64> =
                g.by_platform.values().map(|a| a.account_id).collect();
            let mut salt: u32 = 0;
            while taken.contains(&new_id) {
                salt += 1;
                let mut p = platform_id.to_vec();
                p.extend_from_slice(&salt.to_be_bytes());
                new_id = auto_account_id(&p);
            }
        }
        let acc = Account::new(new_id, platform_id, now);
        g.order.push(platform_id.to_vec());
        g.by_platform
            .insert(platform_id.to_vec(), Arc::new(acc.clone()));
        g.seq += 1;
        (acc, true)
    }

    /// A changed account: replaces the committed copy. -> the book's new sequence number.
    pub fn commit(&self, acc: &Account) -> u64 {
        let mut g = self.lock();
        if !g.by_platform.contains_key(&acc.platform_id) {
            g.order.push(acc.platform_id.clone());
        }
        g.by_platform
            .insert(acc.platform_id.clone(), Arc::new(acc.clone()));
        g.seq += 1;
        g.seq
    }

    pub fn seq(&self) -> u64 {
        self.lock().seq
    }

    pub fn accounts(&self) -> Vec<Arc<Account>> {
        let g = self.lock();
        g.order
            .iter()
            .filter_map(|p| g.by_platform.get(p).cloned())
            .collect()
    }

    /// The file's document (gamestate.Store.save) and the sequence it shows.
    pub fn document(&self) -> (Json, u64) {
        let seq = self.seq();
        let accounts: Vec<Json> = self.accounts().iter().map(|a| a.to_json()).collect();
        (
            json!({"_comment": "destiny_re server accounts (sre_server/gamestate.py); safe to delete",
                   "accounts": accounts}),
            seq,
        )
    }
}

impl AccountBook {
    /// The account that owns a character id (a scan of the committed accounts).
    pub fn account_of_character(&self, character_id: u64) -> Option<u64> {
        self.lock()
            .by_platform
            .values()
            .find(|a| a.character(character_id).is_some())
            .map(|a| a.account_id)
    }
}

impl AccountsRead for AccountBook {
    fn peek(&self, platform_id: &[u8]) -> Option<Arc<Account>> {
        self.lock().by_platform.get(platform_id).cloned()
    }
    fn by_id(&self, account_id: u64) -> Option<Arc<Account>> {
        self.lock()
            .by_platform
            .values()
            .find(|a| a.account_id == account_id)
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_match_the_python() {
        // gamestate.auto_account_id(bytes.fromhex("0009000000d35771").ljust(36, b"\0")) (reference run of py_ref.py)
        let p = xuid_platform_id("0009000000d35771", 36).unwrap();
        assert_eq!(auto_account_id(&p), 72114835019448642);
    }

    #[test]
    fn salt_loop_and_round_trip() {
        let b = AccountBook::in_memory();
        let (a, created) = b.account_for(b"x", None, 1.0);
        assert!(created);
        let (a2, created2) = b.account_for(b"x", None, 2.0);
        assert!(!created2);
        assert_eq!(a.account_id, a2.account_id);
        let j = a.to_json();
        assert_eq!(Account::from_json(&j).unwrap(), a);
    }
}
