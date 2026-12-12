//! The matchmaking sessions the consoles create on their lobby links, across links: what a find-sessions task is answered
//! with (XeniaDestiny/server/handlers/lobby_x360.py `SESSIONS_X360` and its functions; ST-3, ST-6, DC1, FR23-Q, FR23-J,
//! ST-8 C; the PS3 path's `SESSIONS` of handlers/lobby.py).
//!
//! The Python kept it in a module-level dict under a lock, shared by every link thread. Here it is a plain struct with one
//! owner (frontier-server's lobby directory actor); links send it their tasks. Time is an input (`now`, Unix seconds as the
//! Python's `time.time()`).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::tasks::{find_result, parse_typed, FindLayout, Task, TypedArg};

/// One created session (the Python's entry dict).
#[derive(Debug, Clone, PartialEq)]
pub struct MatchSession {
    /// the lobby link that created it (the server's connection id)
    pub conn: String,
    pub peer: Option<String>,
    /// the session id the lobby assigned (8 bytes)
    pub id: Vec<u8>,
    /// create time
    pub t: f64,
    /// the player (gateway identity, upper-case XUID) of the link, if known
    pub owner: Option<String>,
    /// task 1's first blob: the console's 36-byte address record
    pub record: Vec<u8>,
    /// task 1's (or 2's) last blob: the game part {XNKID, record, key, ...} as uploaded
    pub info: Vec<u8>,
    pub u32s: Vec<u32>,
    /// ST-6: the activity of the game part (0 Tower, 40 Cosmodrome patrol, 46 Crucible)
    pub act: Option<u32>,
    /// when it was advertised (task 2), if it was
    pub adv: Option<f64>,
}

impl MatchSession {
    /// lobby.py `find_result` for this session.
    pub fn result(&self, layout: FindLayout) -> Vec<u8> {
        find_result(&self.record, &self.id, &self.u32s, &self.info, layout)
    }
}

/// lobby_x360.py `_activity_of`: the u32 that follows the first blob of a game part, or `None`.
pub fn activity_of(info: &[u8]) -> Option<u32> {
    let (items, _) = parse_typed(info, 64);
    match (items.first(), items.get(1)) {
        (Some(TypedArg::Blob(_)), Some(TypedArg::U32(v))) => Some(*v),
        _ => None,
    }
}

/// The settings of a find (`demonware-lobby` rule; prod values in server/layers: find_sessions "others", find_match
/// "activity", find_wait 15, find_tiebreak true, find_live_owner false).
#[derive(Debug, Clone, PartialEq)]
pub struct FindConfig {
    /// find_sessions = "others": sessions are remembered and offered (else every find gets the default reply)
    pub others: bool,
    pub layout: FindLayout,
    /// seconds a created session stays findable without a delete
    pub max_age: f64,
    /// DC1: a closed / replaced link's sessions are forgotten; a searcher never gets its own player's sessions
    pub forget_dead: bool,
    /// DC1: an advertised session only while its player is a live activity-host member
    pub live_owner: bool,
    /// FR23-Q: only sessions created before the searcher's own latest one
    pub tiebreak: bool,
    /// ST-6 find_match = "activity": only sessions of the searcher's own activity
    pub match_activity: bool,
    /// ST-6: seconds a find may wait for an older session to be advertised (0 = answer at once)
    pub wait: f64,
    /// only sessions created in the last this-many seconds are waited for
    pub wait_window: f64,
}

impl Default for FindConfig {
    fn default() -> Self {
        Self {
            others: false,
            layout: FindLayout::F531,
            max_age: 3600.0,
            forget_dead: true,
            live_owner: false,
            tiebreak: false,
            match_activity: false,
            wait: 0.0,
            wait_window: 120.0,
        }
    }
}

/// A join-watchdog boot of the searcher (FR23-J, sys.modules["xdr_join_watchdog_avoid"].AVOID[owner]): until `until`, its
/// searches skip the sessions of `owners` (for an owner with a `before_by_owner` time, only sessions made before it).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Avoid {
    pub owners: HashSet<String>,
    pub before_by_owner: HashMap<String, f64>,
    pub until: f64,
}

/// What the rest of the server knows that a find filters on.
#[derive(Debug, Clone, Default)]
pub struct FindFilters<'a> {
    /// DC1 find_live_owner: the gateway identities (upper case) of the live activity-host members; `None` = no filter
    pub live_owners: Option<&'a HashSet<String>>,
    /// FR23-J: the searcher's avoid entry, if any
    pub avoid: Option<&'a Avoid>,
}

/// The answer of one find step.
#[derive(Debug, Clone, PartialEq)]
pub enum FindStep {
    /// answer with these sessions (possibly none) after `waited` seconds
    Done {
        found: Vec<MatchSession>,
        waited: f64,
    },
    /// ST-6 early arrival: ask again in 0.25 s (the Python slept 0.25 s and looped)
    Wait,
}

/// The re-ask interval of [`FindStep::Wait`].
pub const FIND_POLL: f64 = 0.25;

/// R1-2 bounds (the Python had none: one link could grow the dict without end). Measured in the recorded corpus
/// (server-rs/corpus/connect/lobby.jsonl.gz, 1,115 creates): at most 3 sessions of one link alive at once (2 in 27 cases,
/// 3 once: a console re-creates before its delete arrives), task payloads <= 451 bytes, the address record 36 bytes.
/// A link's sessions beyond this: its oldest one goes.
pub const MAX_SESSIONS_PER_CONN: usize = 4;
/// All links together: beyond this the oldest session (by create time) goes.
pub const MAX_SESSIONS: usize = 4096;
/// A create / advert whose address record is longer is not stored (the console's record is 36 bytes).
pub const MAX_RECORD: usize = 256;
/// A create / advert whose game part is longer is not stored (prod: < 451 bytes).
pub const MAX_INFO: usize = 4096;

/// What [`MatchDirectory::remember`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remembered {
    /// stored; these (conn, session id hex) were evicted to make room (per-link or global cap)
    Stored { evicted: Vec<(String, String)> },
    /// not stored: a blob is over [`MAX_RECORD`] / [`MAX_INFO`] (record size, info size)
    Refused { record: usize, info: usize },
}

#[derive(Debug, Clone, Default)]
pub struct MatchDirectory {
    /// (key, session) in insertion order (the Python dict's order, which breaks ties of equal create times); the 360 path
    /// keys "conn/sid hex", the PS3 path the sid hex (as the two Python dicts)
    sessions: Vec<(String, MatchSession)>,
    /// the PS3 path's global session-id counter (`session_ids` = "global")
    next_global: u64,
}

fn x360_key(conn: &str, id: &[u8]) -> String {
    format!("{conn}/{}", crate::hex(id))
}

fn upper(s: &str) -> String {
    s.to_uppercase()
}

impl MatchDirectory {
    pub fn new() -> Self {
        Self::default()
    }

    fn insert(&mut self, key: String, entry: MatchSession) -> Vec<(String, String)> {
        if let Some((_, e)) = self.sessions.iter_mut().find(|(k, _)| *k == key) {
            *e = entry;
            return Vec::new();
        }
        let mut evicted = Vec::new();
        // R1-2: the link's own oldest beyond MAX_SESSIONS_PER_CONN, then the oldest of all beyond MAX_SESSIONS
        loop {
            let mine = self
                .sessions
                .iter()
                .filter(|(_, e)| e.conn == entry.conn)
                .count();
            let pick = if mine >= MAX_SESSIONS_PER_CONN {
                self.oldest(|e| e.conn == entry.conn)
            } else if self.sessions.len() >= MAX_SESSIONS {
                self.oldest(|_| true)
            } else {
                None
            };
            let Some(i) = pick else { break };
            let (_, e) = self.sessions.remove(i);
            evicted.push((e.conn, crate::hex(&e.id)));
        }
        self.sessions.push((key, entry));
        evicted
    }

    /// The index of the oldest session (create time, then insertion order) that `f` accepts.
    fn oldest(&self, f: impl Fn(&MatchSession) -> bool) -> Option<usize> {
        self.sessions
            .iter()
            .enumerate()
            .filter(|(_, (_, e))| f(e))
            .min_by(|a, b| a.1 .1.t.total_cmp(&b.1 .1.t).then(a.0.cmp(&b.0)))
            .map(|(i, _)| i)
    }

    fn too_big(record: &[u8], info: &[u8]) -> bool {
        record.len() > MAX_RECORD || info.len() > MAX_INFO
    }

    fn remove(&mut self, key: &str) -> Option<MatchSession> {
        let i = self.sessions.iter().position(|(k, _)| k == key)?;
        Some(self.sessions.remove(i).1)
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn sessions(&self) -> impl Iterator<Item = &MatchSession> {
        self.sessions.iter().map(|(_, e)| e)
    }

    /// The next PS3 global session number (lobby.py `_GLOBAL["next"]`).
    pub fn next_global_id(&mut self) -> u64 {
        self.next_global += 1;
        self.next_global
    }

    /// lobby_x360.py `_remember_session`: a console's task 1 (create session). R1-2: bounded (see [`Remembered`]).
    pub fn remember(
        &mut self,
        conn: &str,
        session_id: &[u8],
        task: &Task,
        peer: Option<&str>,
        owner: Option<&str>,
        now: f64,
    ) -> Remembered {
        let blobs = task.blobs();
        let record: &[u8] = blobs.first().copied().unwrap_or_default();
        let info: &[u8] = if blobs.len() > 1 {
            blobs[blobs.len() - 1]
        } else {
            &[]
        };
        if Self::too_big(record, info) {
            return Remembered::Refused {
                record: record.len(),
                info: info.len(),
            };
        }
        let info = info.to_vec();
        let entry = MatchSession {
            conn: conn.to_string(),
            peer: peer.map(str::to_string),
            id: session_id.to_vec(),
            t: now,
            owner: owner.map(str::to_string),
            record: record.to_vec(),
            act: activity_of(&info),
            info,
            u32s: task.u32s().into_iter().take(2).collect(),
            adv: None,
        };
        let evicted = self.insert(x360_key(conn, session_id), entry);
        Remembered::Stored { evicted }
    }

    /// The PS3 path's create (lobby.py: keyed by the session id alone). R1-2: the same bounds as [`Self::remember`].
    pub fn remember_ps3(
        &mut self,
        conn: &str,
        session_id: &[u8],
        task: &Task,
        peer: Option<&str>,
        now: f64,
    ) {
        let blobs = task.blobs();
        let record: &[u8] = blobs.first().copied().unwrap_or_default();
        let info: &[u8] = if blobs.len() > 1 {
            blobs[blobs.len() - 1]
        } else {
            &[]
        };
        if Self::too_big(record, info) {
            return;
        }
        let entry = MatchSession {
            conn: conn.to_string(),
            peer: peer.map(str::to_string),
            id: session_id.to_vec(),
            t: now,
            owner: None,
            record: blobs.first().map(|b| b.to_vec()).unwrap_or_default(),
            info: if blobs.len() > 1 {
                blobs[blobs.len() - 1].to_vec()
            } else {
                Vec::new()
            },
            u32s: task.u32s().into_iter().take(2).collect(),
            act: None,
            adv: None,
        };
        self.insert(crate::hex(session_id), entry);
    }

    /// The PS3 path's delete (task 3): every blob argument that is a known session id.
    pub fn forget_ps3(&mut self, task: &Task) {
        for b in task.blobs() {
            self.remove(&crate::hex(b));
        }
    }

    /// lobby_x360.py `_update_session`: task 2 (the console advertises its session). -> the entry, or `None`.
    pub fn update(&mut self, conn: &str, task: &Task, now: f64) -> Option<&MatchSession> {
        let blobs = task.blobs();
        if blobs.len() < 3 {
            return None;
        }
        let first = blobs[0];
        if Self::too_big(blobs[1], blobs[blobs.len() - 1]) {
            return None; // R1-2: an oversized advert is not stored
        }
        let sid = &first[first.len().saturating_sub(8)..];
        let key = x360_key(conn, sid);
        let e = self
            .sessions
            .iter_mut()
            .find(|(k, _)| *k == key)
            .map(|(_, e)| e)?;
        e.record = blobs[1].to_vec();
        e.info = blobs[blobs.len() - 1].to_vec();
        e.u32s = task.u32s().into_iter().take(2).collect();
        e.act = activity_of(&e.info);
        e.adv = Some(now);
        Some(e)
    }

    /// lobby_x360.py `_forget_session`: task 3 (delete): the link's sessions whose id ends one of the blobs.
    pub fn forget_session(&mut self, conn: &str, task: &Task) {
        let blobs = task.blobs();
        self.sessions.retain(|(_, e)| {
            if e.conn != conn {
                return true;
            }
            let raw = &e.id;
            !blobs
                .iter()
                .any(|b| b.len() >= raw.len() && &b[b.len() - raw.len()..] == raw.as_slice())
        });
    }

    /// lobby_x360.py `forget_conn` (DC1): the link closed. -> the forgotten session ids (hex)
    pub fn forget_conn(&mut self, conn: &str) -> Vec<String> {
        let keys: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, e)| e.conn == conn)
            .map(|(k, _)| k.clone())
            .collect();
        keys.iter()
            .filter_map(|k| self.remove(k))
            .map(|e| crate::hex(&e.id))
            .collect()
    }

    /// lobby_x360.py `forget_owner` (DC1): a new lobby link of `owner`: its other links' sessions are a dead console's.
    /// -> (conn, session id hex)
    pub fn forget_owner(&mut self, owner: &str, keep_conn: &str) -> Vec<(String, String)> {
        if owner.is_empty() {
            return Vec::new();
        }
        let keys: Vec<String> = self
            .sessions
            .iter()
            .filter(|(_, e)| e.owner.as_deref() == Some(owner) && e.conn != keep_conn)
            .map(|(k, _)| k.clone())
            .collect();
        keys.iter()
            .filter_map(|k| self.remove(k))
            .map(|e| (e.conn, crate::hex(&e.id)))
            .collect()
    }

    /// lobby_x360.py `_own_latest`: the link's newest session.
    pub fn own_latest(&self, conn: &str) -> Option<&MatchSession> {
        self.sessions
            .iter()
            .map(|(_, e)| e)
            .filter(|e| e.conn == conn)
            .reduce(|a, b| if b.t > a.t { b } else { a })
    }

    fn tiebreak_key(e: &MatchSession) -> (f64, String, String) {
        (e.t, e.conn.clone(), crate::hex(&e.id))
    }

    fn older_than(a: &(f64, String, String), b: &(f64, String, String)) -> bool {
        match a.0.total_cmp(&b.0) {
            std::cmp::Ordering::Less => true,
            std::cmp::Ordering::Greater => false,
            std::cmp::Ordering::Equal => (&a.1, &a.2) < (&b.1, &b.2),
        }
    }

    /// lobby_x360.py `_tiebreak_younger`: the session ids the tie-break hides from this searcher (for the log only).
    pub fn tiebreak_younger(&self, conn: &str, cfg: &FindConfig) -> Vec<String> {
        let Some(own) = self.own_latest(conn) else {
            return Vec::new();
        };
        if !cfg.tiebreak {
            return Vec::new();
        }
        let k = Self::tiebreak_key(own);
        self.sessions
            .iter()
            .map(|(_, e)| e)
            .filter(|e| {
                e.conn != conn && !e.info.is_empty() && Self::older_than(&k, &Self::tiebreak_key(e))
            })
            .map(|e| crate::hex(&e.id))
            .collect()
    }

    /// lobby_x360.py `_others_for`: the candidates a searcher may be given, oldest first.
    pub fn others_for(
        &self,
        conn: &str,
        cfg: &FindConfig,
        owner: Option<&str>,
        filters: &FindFilters<'_>,
        now: f64,
    ) -> Vec<MatchSession> {
        let mut found: Vec<MatchSession> = self
            .sessions
            .iter()
            .map(|(_, e)| e)
            .filter(|e| e.conn != conn && now - e.t <= cfg.max_age && !e.info.is_empty())
            .cloned()
            .collect();
        found.sort_by(|a, b| a.t.total_cmp(&b.t));
        if cfg.tiebreak {
            if let Some(own) = self.own_latest(conn) {
                let k = Self::tiebreak_key(own);
                found.retain(|e| Self::older_than(&Self::tiebreak_key(e), &k));
            }
        }
        if let (Some(o), true) = (owner, cfg.forget_dead) {
            found.retain(|e| e.owner.as_deref() != Some(o));
        }
        if cfg.live_owner {
            if let Some(live) = filters.live_owners {
                found.retain(|e| match (&e.adv, &e.owner) {
                    (Some(_), Some(o)) => live.contains(&upper(o)),
                    _ => true,
                });
            }
        }
        if owner.is_some() {
            if let Some(av) = filters
                .avoid
                .filter(|a| now < a.until && !a.owners.is_empty())
            {
                found.retain(|x| {
                    let o = upper(x.owner.as_deref().unwrap_or(""));
                    !av.owners.contains(&o)
                        || av
                            .before_by_owner
                            .get(&o)
                            .is_some_and(|&before| x.t > before)
                });
            }
        }
        if cfg.match_activity {
            if let Some(act) = self.own_latest(conn).and_then(|e| e.act) {
                found.retain(|e| e.act == Some(act));
            }
        }
        found
    }

    /// One step of lobby_x360.py `_find_answer`. `started` = when the find arrived; on [`FindStep::Wait`] ask again after
    /// [`FIND_POLL`] seconds with the same `started`.
    pub fn find_step(
        &self,
        conn: &str,
        cfg: &FindConfig,
        owner: Option<&str>,
        filters: &FindFilters<'_>,
        now: f64,
        started: f64,
    ) -> FindStep {
        let found = self.others_for(conn, cfg, owner, filters, now);
        let waited = now - started;
        let adv: Vec<MatchSession> = found.iter().filter(|e| e.adv.is_some()).cloned().collect();
        if !adv.is_empty() {
            return FindStep::Done { found: adv, waited };
        }
        let own_t = self.own_latest(conn).map(|e| e.t);
        let window = if cfg.wait_window > 0.0 {
            cfg.wait_window
        } else {
            120.0
        };
        let older = found
            .iter()
            .any(|e| own_t.is_none_or(|t| e.t < t) && now - e.t < window);
        if cfg.wait <= 0.0 || !older || waited >= cfg.wait {
            return FindStep::Done { found, waited };
        }
        FindStep::Wait
    }

    /// The note value of found sessions.
    pub fn describe(found: &[MatchSession]) -> Value {
        Value::from(found.iter().map(|e| json!({"session_id": crate::hex(&e.id), "conn": e.conn, "peer": e.peer, "record": crate::hex(&e.record)})).collect::<Vec<_>>())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tasks::typed_blob;
    use super::*;

    fn create(info_act: u32) -> Task {
        let mut info = typed_blob(&[0u8; 80]);
        info.push(8);
        info.extend(info_act.to_le_bytes());
        let mut args = typed_blob(&[0xA0; 36]);
        args.extend([8, 1, 0, 0, 0, 8, 2, 0, 0, 0]);
        args.extend(typed_blob(&info));
        super::super::tasks::parse_task(&[&[0x8A, 3, 1][..], &args].concat())
    }

    #[test]
    fn create_find_delete() {
        let mut d = MatchDirectory::new();
        let cfg = FindConfig {
            others: true,
            tiebreak: true,
            ..Default::default()
        };
        d.remember(
            "t1",
            &[5, 0, 0, 0, 0, 0, 0, 1],
            &create(40),
            None,
            Some("A"),
            100.0,
        );
        d.remember(
            "t2",
            &[5, 0, 0, 0, 0, 0, 0, 1],
            &create(40),
            None,
            Some("B"),
            101.0,
        );
        assert_eq!(d.len(), 2);
        assert_eq!(d.own_latest("t1").unwrap().act, Some(40));
        let f = FindFilters::default();
        // tie-break: the older (t1) gets nothing and hosts, the younger gets t1's
        assert!(d.others_for("t1", &cfg, Some("A"), &f, 102.0).is_empty());
        assert_eq!(d.others_for("t2", &cfg, Some("B"), &f, 102.0)[0].conn, "t1");
        assert_eq!(
            d.tiebreak_younger("t1", &cfg),
            vec!["0500000000000001".to_string()]
        );
        // wait for the older session's advert
        let wcfg = FindConfig {
            wait: 15.0,
            ..cfg.clone()
        };
        assert_eq!(
            d.find_step("t2", &wcfg, Some("B"), &f, 102.0, 102.0),
            FindStep::Wait
        );
        let upd = super::super::tasks::parse_task(
            &[
                &[0x8A, 3, 2][..],
                &typed_blob(&[5, 0, 0, 0, 0, 0, 0, 1]),
                &typed_blob(&[1; 36]),
                &typed_blob(create(40).blobs()[1]),
            ]
            .concat(),
        );
        assert!(d.update("t1", &upd, 103.0).is_some());
        assert!(
            matches!(d.find_step("t2", &wcfg, Some("B"), &f, 103.0, 102.0), FindStep::Done { ref found, .. } if found.len() == 1)
        );
        assert!(matches!(
            d.find_step("t2", &wcfg, Some("B"), &f, 200.0, 102.0),
            FindStep::Done { .. }
        ));
        // avoid list and owners
        let av = Avoid {
            owners: ["A".to_string()].into(),
            before_by_owner: HashMap::new(),
            until: 1e12,
        };
        assert!(d
            .others_for(
                "t2",
                &cfg,
                Some("B"),
                &FindFilters {
                    live_owners: None,
                    avoid: Some(&av)
                },
                104.0
            )
            .is_empty());
        assert_eq!(
            d.forget_owner("A", "t9"),
            vec![("t1".to_string(), "0500000000000001".to_string())]
        );
        let del = super::super::tasks::parse_task(
            &[&[0x8A, 3, 3][..], &typed_blob(&[5, 0, 0, 0, 0, 0, 0, 1])].concat(),
        );
        d.forget_session("t2", &del);
        assert!(d.is_empty());
    }

    fn create_info(info_len: usize, record_len: usize) -> Task {
        let mut args = typed_blob(&vec![0xA0; record_len]);
        args.extend([8, 1, 0, 0, 0, 8, 2, 0, 0, 0]);
        args.extend(typed_blob(&vec![0x11; info_len]));
        super::super::tasks::parse_task(&[&[0x8A, 3, 1][..], &args].concat())
    }

    /// R1-2: one link's creates in a loop keep at most MAX_SESSIONS_PER_CONN of its sessions (its oldest goes), all links
    /// together at most MAX_SESSIONS (the oldest goes), and oversized blobs are not stored.
    #[test]
    fn bounded() {
        let mut d = MatchDirectory::new();
        let mut evicted = 0;
        for i in 0..1000u64 {
            match d.remember(
                "t1",
                &(0x0500_0000_0000_0000u64 | i).to_be_bytes(),
                &create(40),
                None,
                Some("A"),
                100.0 + i as f64,
            ) {
                Remembered::Stored { evicted: e } => evicted += e.len(),
                r => panic!("{r:?}"),
            }
        }
        assert_eq!(d.len(), MAX_SESSIONS_PER_CONN);
        assert_eq!(evicted, 1000 - MAX_SESSIONS_PER_CONN);
        // the newest stay
        assert_eq!(d.own_latest("t1").unwrap().t, 1099.0);
        assert!(d.sessions().all(|e| e.t >= 1096.0));
        // the corpus' worst case (3 alive on one link) is untouched
        let mut d = MatchDirectory::new();
        for i in 0..3u64 {
            let r = d.remember(
                "t1",
                &[5, 0, 0, 0, 0, 0, 0, i as u8],
                &create(40),
                None,
                None,
                i as f64,
            );
            assert_eq!(r, Remembered::Stored { evicted: vec![] });
        }
        // the global cap: many links
        let mut d = MatchDirectory::new();
        for i in 0..(MAX_SESSIONS + 10) {
            d.remember(
                &format!("t{i}"),
                &[5, 0, 0, 0, 0, 0, 0, 1],
                &create(40),
                None,
                None,
                i as f64,
            );
        }
        assert_eq!(d.len(), MAX_SESSIONS);
        assert!(d.sessions().all(|e| e.t >= 10.0));
        // oversized blobs
        let mut d = MatchDirectory::new();
        assert_eq!(
            d.remember(
                "t1",
                &[5, 0, 0, 0, 0, 0, 0, 1],
                &create_info(900 * 1024, 36),
                None,
                None,
                1.0
            ),
            Remembered::Refused {
                record: 36,
                info: 900 * 1024
            }
        );
        assert_eq!(
            d.remember(
                "t1",
                &[5, 0, 0, 0, 0, 0, 0, 1],
                &create_info(80, 4000),
                None,
                None,
                1.0
            ),
            Remembered::Refused {
                record: 4000,
                info: 80
            }
        );
        assert!(d.is_empty());
        assert!(matches!(
            d.remember(
                "t1",
                &[5, 0, 0, 0, 0, 0, 0, 1],
                &create_info(451, 36),
                None,
                None,
                1.0
            ),
            Remembered::Stored { .. }
        ));
    }
}
