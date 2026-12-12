//! Who may share an instance (X1, wave 3): the fireteam rules of XeniaDestiny handlers/instance_fireteam_x360.py (BEACON_FT
//! `leader_of` / `_session_leader` / `_published` / `_ina`, ST-8 `_family7_stale`, PM-1 `stranger_rows` / `_launch_view` /
//! `_same_fireteam` / `_may_share`, BEACON_FT-12 `_make_unique_host`) and fireteam_x360.py `_share_ok`, as pure functions over a
//! snapshot of the parties (members and launches) and the WorldServer's [`FireteamSource`]. The service (service.rs) takes the
//! snapshot under its routing lock and decides; nothing here blocks or reads a clock (`now` is passed in).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use frontier_shell::fireteams::FireteamSource;
use serde_json::{Map, Value as J};
use sha1::{Digest, Sha1};

use crate::content::int_of;

/// A console as the fireteam rules see it: a member (its join's account, character, machine) or a launch (`_LaunchView`: the
/// account its gateway identity / 0x06 names, the character, the machine).
#[derive(Debug, Clone, PartialEq)]
pub struct Party {
    pub account_id: i64,
    pub character_id: Option<i64>,
    pub machine: Option<[u8; 8]>,
}

/// xdr_fireteam_instance's keys the rules read (instance_fireteam_x360.DEFAULTS).
#[derive(Debug, Clone)]
pub struct FtCfg {
    pub session_fireteam: bool,
    pub session_max_age_s: f64,
    pub stale_family7: bool,
    pub stale_family7_grace_s: f64,
    /// ET-1 (research/playtest/pt_20261029/NOTES_ET1.md): with stale_family7, a console's `error.lost_fireteam` (client_error reason
    /// 67) after its claim makes the entry stale at once, before any 702
    pub stale_family7_lost: bool,
    pub unique_host_ids: bool,
    /// instance_fireteam_x360 is composed (its wrappers run: unique host ids, the PM-1 split)
    pub installed: bool,
}

impl FtCfg {
    pub fn from_settings(s: &Map<String, J>) -> FtCfg {
        let installed = handler_listed(s, "instance_fireteam_x360.py")
            && s.get("xdr_fireteam_instance").is_some_and(J::is_object);
        let c = s.get("xdr_fireteam_instance").and_then(J::as_object);
        let f = |k: &str, d: f64| c.and_then(|c| c.get(k)).and_then(J::as_f64).unwrap_or(d);
        let b = |k: &str, d: bool| {
            c.and_then(|c| c.get(k)).map_or(d, |v| match v {
                J::Bool(x) => *x,
                J::Null => false,
                J::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
                J::String(s) => !s.is_empty(),
                _ => true,
            })
        };
        FtCfg {
            session_fireteam: b("session_fireteam", true),
            session_max_age_s: f("session_max_age_s", 120.0),
            stale_family7: b("stale_family7", false),
            stale_family7_grace_s: f("stale_family7_grace_s", 20.0),
            stale_family7_lost: b("stale_family7_lost", true),
            unique_host_ids: b("unique_host_ids", true),
            installed,
        }
    }
}

/// Whether a handler module is composed (xdr_handlers / xdr_handlers_early name it).
pub fn handler_listed(s: &Map<String, J>, module: &str) -> bool {
    ["xdr_handlers", "xdr_handlers_early"].iter().any(|k| {
        s.get(*k).and_then(J::as_array).is_some_and(|a| {
            a.iter()
                .filter_map(J::as_str)
                .any(|m| m.rsplit('/').next() == Some(module))
        })
    })
}

/// The fireteam rules over one snapshot.
pub struct Rules<'a> {
    pub src: &'a dyn FireteamSource,
    pub cfg: &'a FtCfg,
    /// unix seconds
    pub now: f64,
}

impl Rules<'_> {
    /// `_published`: the fresh 60-byte fireteam session this party's character published, or None (none, zero XNKID or host
    /// address, older than session_max_age_s).
    pub fn published(&self, p: &Party) -> Option<[u8; 60]> {
        let pb = self.src.published(p.account_id, p.character_id)?;
        let d = pb.session;
        if !d[..8].iter().any(|b| *b != 0) || !d[8..12].iter().any(|b| *b != 0) {
            return None;
        }
        let age = self.cfg.session_max_age_s;
        if age > 0.0 && self.now - pb.profile_t > age {
            return None;
        }
        Some(d)
    }

    /// `_ina`: bytes 2..6 of the machine id (its ina), when not zero.
    pub fn ina(p: &Party) -> Option<[u8; 4]> {
        let m = p.machine?;
        let ina = [m[2], m[3], m[4], m[5]];
        ina.iter().any(|b| *b != 0).then_some(ina)
    }

    /// `_session_leader`: the account whose console hosts the session `aid`'s console publishes, when that is another live console
    /// publishing the same session.
    pub fn session_leader(&self, aid: i64, live: &[Party]) -> Option<i64> {
        if !self.cfg.session_fireteam {
            return None;
        }
        let me = live.iter().find(|m| m.account_id == aid)?;
        let sess = self.published(me)?;
        if Self::ina(me).as_ref().map(|x| &x[..]) == Some(&sess[8..12]) {
            return None;
        }
        for m in live {
            if std::ptr::eq(m, me) || Self::ina(m).as_ref().map(|x| &x[..]) != Some(&sess[8..12]) {
                continue;
            }
            if let Some(own) = self.published(m) {
                if own[..8] == sess[..8] {
                    return Some(m.account_id);
                }
            }
        }
        None
    }

    /// `_family7_leader`: FIRETEAM_LEADERS' entry for `aid`, unless ST-8 finds it stale.
    pub fn family7_leader(&self, aid: i64, live: &[Party]) -> Option<i64> {
        let lead = self.src.family7_leader(aid)?;
        if lead != aid && self.family7_stale(aid, lead, live) {
            return None;
        }
        Some(lead)
    }

    /// `_family7_stale` (ST-8, stale_family7): the console's fresh 702s since its claim on `leader` do not carry the leader's session.
    pub fn family7_stale(&self, aid: i64, leader: i64, live: &[Party]) -> bool {
        if !self.cfg.stale_family7 {
            return false;
        }
        let Some((claimed, at)) = self.src.claim(aid) else {
            return false;
        };
        if claimed != leader {
            return false;
        }
        if self.cfg.stale_family7_lost && self.src.lost_fireteam(aid).is_some_and(|t| t >= at) {
            return true;
        }
        let Some(me) = live.iter().find(|m| m.account_id == aid) else {
            return false;
        };
        let Some(sess) = self.published(me) else {
            return false;
        };
        let t702 = self
            .src
            .published(me.account_id, me.character_id)
            .map_or(0.0, |p| p.profile_t);
        if t702 < at + self.cfg.stale_family7_grace_s {
            return false;
        }
        let lsess = live
            .iter()
            .find(|m| m.account_id == leader)
            .and_then(|l| self.published(l));
        match lsess {
            Some(l) => sess[..8] != l[..8],
            None => Self::ina(me).is_some_and(|i| sess[8..12] == i),
        }
    }

    /// ET-1: what the log shows of `aid`'s family-7 entry ({leader, claim_age_s, lost_fireteam_age_s, stale}), None without one.
    pub fn family7_note(&self, aid: i64, live: &[Party]) -> Option<J> {
        let lead = self.src.family7_leader(aid).filter(|l| *l != aid)?;
        let age = |t: f64| ((self.now - t) * 10.0).round() / 10.0;
        Some(serde_json::json!({
            "leader": lead,
            "claim_age_s": self.src.claim(aid).filter(|(l, _)| *l == lead).map(|(_, t)| age(t)),
            "lost_fireteam_age_s": self.src.lost_fireteam(aid).map(age),
            "stale": self.family7_stale(aid, lead, live),
        }))
    }

    /// `leader_of`: the session's host, else the family-7 leader, else itself.
    pub fn leader_of(&self, aid: i64, live: &[Party]) -> i64 {
        self.session_leader(aid, live)
            .or_else(|| self.family7_leader(aid, live))
            .unwrap_or(aid)
    }

    /// `_same_fireteam`: how a launching console and another party are one fireteam ("self" / "leader" / "session"), or None.
    pub fn same_fireteam(
        &self,
        view: &Party,
        other: &Party,
        live: &[Party],
    ) -> Option<&'static str> {
        if view.account_id == other.account_id {
            return Some("self");
        }
        if self.leader_of(view.account_id, live) == self.leader_of(other.account_id, live) {
            return Some("leader");
        }
        match (self.published(view), self.published(other)) {
            (Some(a), Some(b)) if a[..8] == b[..8] => Some("session"),
            _ => None,
        }
    }

    /// `_may_share`: a member of the instance, or a launch under way into it, is in `view`'s fireteam -> (true, how); an instance with
    /// only launches the split did not place -> (true, "launching"); else (false, None). `pending` = the split's launches into it
    /// (still within 120 s), `unknown` = other pending launches.
    pub fn may_share(
        &self,
        view: &Party,
        members: &[Party],
        pending: &[Party],
        unknown: usize,
        live: &[Party],
    ) -> (bool, Option<&'static str>) {
        let others: Vec<&Party> = members.iter().chain(pending.iter()).collect();
        for m in &others {
            if let Some(how) = self.same_fireteam(view, m, live) {
                return (true, Some(how));
            }
        }
        if others.is_empty() && unknown > 0 {
            return (true, Some("launching"));
        }
        (false, None)
    }

    /// fireteam_x360 `_share_ok` (ah_shared_instance "fireteam"): the launching account joins a live instance only when a member
    /// there has the same family-7 leader. `account` None (no gateway identity, or an account unknown) = share.
    pub fn share_ok(&self, account: Option<i64>, members: &[i64]) -> bool {
        let Some(me) = account else {
            return true;
        };
        if members.is_empty() {
            return true;
        }
        let lead = |a: i64| self.src.family7_leader(a).unwrap_or(a);
        let mine = lead(me);
        members.iter().any(|m| lead(*m) == mine)
    }
}

/// PM-1 `stranger_rows`: the rows where strangers may share (ah_stranger_share_rows; "pvp" = every PvP row), None when unset.
pub fn stranger_rows(s: &Map<String, J>, base: &Path) -> Option<BTreeSet<i32>> {
    let raw = s.get("ah_stranger_share_rows")?;
    if raw.is_null() {
        return None;
    }
    let items: Vec<&J> = match raw {
        J::Array(a) => a.iter().collect(),
        x => vec![x],
    };
    let mut rows = BTreeSet::new();
    for x in items {
        if let Some(t) = x.as_str().filter(|t| t.trim().eq_ignore_ascii_case("pvp")) {
            let _ = t;
            rows.extend(pvp_rows(&pvp_root(s, base)));
        } else if let Some(i) = int_of(x) {
            rows.insert(i as i32);
        }
    }
    Some(rows)
}

/// pvp_match_x360.pvp_rows's root: xdr_pvp_scenarios_dir, else XeniaDestiny/server/scenarios_pvp beside destiny_re/.
fn pvp_root(s: &Map<String, J>, base: &Path) -> PathBuf {
    if let Some(d) = s
        .get("xdr_pvp_scenarios_dir")
        .and_then(J::as_str)
        .filter(|d| !d.is_empty())
    {
        let p = Path::new(d);
        return if p.is_absolute() {
            p.to_path_buf()
        } else {
            base.join(p)
        };
    }
    base.parent()
        .unwrap_or(Path::new("."))
        .join("XeniaDestiny/server/scenarios_pvp")
}

/// pvp_match_x360.pvp_rows: the playlist rows of variants.json and the `activities` of every scenario directory.
pub fn pvp_rows(root: &Path) -> BTreeSet<i32> {
    let read =
        |p: PathBuf| -> Option<J> { serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok() };
    let mut rows = BTreeSet::new();
    if let Some(v) = read(root.join("variants.json")) {
        if let Some(a) = v.get("activities").and_then(J::as_object) {
            rows.extend(a.keys().filter_map(|k| k.trim().parse::<i32>().ok()));
        }
    }
    let mut names: Vec<_> = std::fs::read_dir(root)
        .map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).collect())
        .unwrap_or_default();
    names.sort();
    for d in names {
        if let Some(sc) = read(d.join("scenario.json")) {
            if let Some(a) = sc.get("activities").and_then(J::as_array) {
                rows.extend(a.iter().filter_map(int_of).map(|i| i as i32));
            }
        }
    }
    rows
}

/// BEACON_FT-12 `_make_unique_host`: the n-th derived host id for an instance whose creator's host id another live instance holds:
/// 0x03 << 56 | sha1(b"xdr unique host:%d:%r:%d" % (old, key, n))[:6].
pub fn derived_host_id(old: u64, key_repr: &str, n: u32) -> u64 {
    let mut h = Sha1::new();
    h.update(format!("xdr unique host:{old}:{key_repr}:{n}").as_bytes());
    let d = h.finalize();
    let mut six = [0u8; 8];
    six[2..8].copy_from_slice(&d[..6]);
    0x0300_0000_0000_0000 | u64::from_be_bytes(six)
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_shell::fireteams::Published;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Src {
        leaders: HashMap<i64, i64>,
        sessions: HashMap<i64, Published>,
    }
    impl FireteamSource for Src {
        fn family7_leader(&self, a: i64) -> Option<i64> {
            self.leaders.get(&a).copied()
        }
        fn published(&self, a: i64, _c: Option<i64>) -> Option<Published> {
            self.sessions.get(&a).cloned()
        }
    }
    fn party(a: i64, ina: u8) -> Party {
        Party {
            account_id: a,
            character_id: None,
            machine: Some([2, 0, 10, 99, 0, ina, 0, 0]),
        }
    }
    fn sess(xnkid: u8, host_ina: u8, t: f64) -> Published {
        let mut s = [0u8; 60];
        s[0] = 0x58;
        s[7] = xnkid;
        s[8..12].copy_from_slice(&[10, 99, 0, host_ina]);
        Published {
            session: s,
            profile_t: t,
        }
    }
    fn cfg() -> FtCfg {
        FtCfg::from_settings(&Map::new())
    }

    #[test]
    fn strangers_do_not_share_fireteams_do() {
        // two strangers, each publishing its own session: not one fireteam (gate4: each its own instance)
        let mut src = Src::default();
        src.sessions.insert(1, sess(1, 1, 1000.0));
        src.sessions.insert(2, sess(2, 2, 1000.0));
        let c = cfg();
        let r = Rules {
            src: &src,
            cfg: &c,
            now: 1010.0,
        };
        let live = [party(1, 1), party(2, 2)];
        assert_eq!(r.leader_of(1, &live), 1);
        assert_eq!(r.same_fireteam(&live[1], &live[0], &live), None);
        assert_eq!(
            r.may_share(&live[1], &live[..1], &[], 0, &live),
            (false, None)
        );
        // member 2 joined 1's fireteam: its 702 publishes 1's session -> session leader 1
        src.sessions.insert(2, sess(1, 1, 1005.0));
        let r = Rules {
            src: &src,
            cfg: &c,
            now: 1010.0,
        };
        assert_eq!(r.session_leader(2, &live), Some(1));
        assert_eq!(r.same_fireteam(&live[1], &live[0], &live), Some("leader"));
        // a stale 702 (older than session_max_age_s) counts for nothing
        let r = Rules {
            src: &src,
            cfg: &c,
            now: 1200.0,
        };
        assert_eq!(r.leader_of(2, &live), 2);
        // family 7 alone
        let mut src = Src::default();
        src.leaders.insert(2, 1);
        let r = Rules {
            src: &src,
            cfg: &c,
            now: 0.0,
        };
        assert_eq!(r.leader_of(2, &live), 1);
        assert!(r.share_ok(Some(2), &[1]));
        assert!(!r.share_ok(Some(3), &[1]));
        assert!(r.share_ok(None, &[1]));
        // only unknown launches under way: share ("launching")
        assert_eq!(
            r.may_share(&party(3, 3), &[], &[], 1, &live),
            (true, Some("launching"))
        );
    }

    #[test]
    fn unique_host_is_the_pythons() {
        // python3 -c 'import hashlib; old=0x030049FB6ED04677; d=hashlib.sha1(b"xdr unique host:%d:%r:%d" % (old, ("activity", 0, 1), 1)).digest();
        //             print(hex(0x0300000000000000 | int.from_bytes(d[:6], "big")))'
        assert_eq!(
            derived_host_id(0x0300_49FB_6ED0_4677, "('activity', 0, 1)", 1),
            0x0300_12E8_5BA2_832A
        );
    }
}
