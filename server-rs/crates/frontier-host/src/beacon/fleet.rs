//! XeniaDestiny handlers/instance_fireteam_x360.py's ENTER / LEAVE chains (PT5-D, BEACON_FT, PF2-5 own copy, WALL-B variant areas,
//! ENTER-1's rechain; X1d, NOTES_X1 X1-29): the fireteam LEADER's entry beacon takes every present member into the same instance (an
//! entry point read per member, then one `chain <row> <chain_s>` each, `stagger_s` apart); the leader's exit takes every member inside
//! back (each to its own entry point: the exact return); a non-leader leaves alone. Sans-IO: [`Fleet`] over a [`FleetEnv`].
//! The share rules (PM-1, unique host ids, ST-8) were ported earlier (crate::share / service.rs, X1-1); ENTER-1's launch watch / lifetime
//! hold and BEACON_FT-9's private chain end: crate::beacon::enter1 (X1e); the test trigger is not ported (NOTES_X1 X1-36).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Map, Value as J};

pub const PATROL_ROW: i64 = 40;

/// ENTRY_ROWS
pub fn entry_rows_default() -> BTreeMap<String, i64> {
    [
        ("dome_c", 140),
        ("array", 145),
        ("crota", 346),
        ("refinery", 329),
        ("rasputin", 331),
        ("command", 427),
        ("lair", 234),
    ]
    .into_iter()
    .map(|(a, r)| (a.to_string(), r))
    .collect()
}

/// REFUSAL_TEXT
pub fn refusal_text(why: &str) -> (String, String) {
    let (t, s) = match why {
        "not_leader" => (
            "ONLY THE FIRETEAM LEADER CAN START THIS",
            "the fireteam leader uses the beacon for the whole fireteam",
        ),
        "leader_absent" => (
            "THE FIRETEAM LEADER IS NOT IN THE PATROL",
            "the leader has to be in the patrol to take the fireteam in",
        ),
        "already_inside" => (
            "YOU ARE ALREADY IN AN INSTANCE",
            "leave by the exit beacon first",
        ),
        "busy" => (
            "ANOTHER FIRETEAM IS IN THIS INSTANCE",
            "a second fireteam cannot join a running instance",
        ),
        "no_area" => ("NO INSTANCE HERE", "this beacon has no instance"),
        "layer_absent" => (
            "INSTANCES ARE NOT READY",
            "the instance layer is not running",
        ),
        "not_inside" => (
            "YOU ARE NOT IN AN INSTANCE",
            "the exit beacon works inside an instance",
        ),
        "no_members" => ("NOBODY TO TAKE IN", "no fireteam member is in the patrol"),
        other => return (other.to_uppercase(), String::new()),
    };
    (t.to_string(), s.to_string())
}

/// xdr_fireteam_instance (DEFAULTS + the layer).
#[derive(Clone, Debug, PartialEq)]
pub struct FleetCfg {
    pub stagger_s: f64,
    pub where_timeout_s: f64,
    pub chain_s: f64,
    pub max_m: Option<f64>,
    pub refusal_s: f64,
    pub entry_rows: BTreeMap<String, i64>,
    pub variant_areas: BTreeSet<String>,
}

impl FleetCfg {
    pub fn from_raw(raw: &Map<String, J>) -> FleetCfg {
        let f = |k: &str, d: f64| raw.get(k).and_then(J::as_f64).unwrap_or(d);
        let mut rows = entry_rows_default();
        for (a, r) in raw
            .get("entry_rows")
            .and_then(J::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(r) = r
                .as_i64()
                .or_else(|| r.as_str().and_then(|s| s.parse().ok()))
            {
                rows.insert(a.clone(), r);
            }
        }
        FleetCfg {
            stagger_s: f("stagger_s", 1.0),
            where_timeout_s: f("where_timeout_s", 3.0),
            chain_s: f("chain_s", 3.0),
            max_m: raw.get("max_m").and_then(J::as_f64),
            refusal_s: f("refusal_s", 4.0),
            entry_rows: rows,
            variant_areas: raw
                .get("variant_areas")
                .and_then(J::as_array)
                .map(|a| a.iter().filter_map(J::as_str).map(str::to_string).collect())
                .unwrap_or_default(),
        }
    }
}

/// A live activity-host link as the fireteam module saw it (`_live_links()` engines).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FLink {
    pub link: u64,
    pub account: Option<i64>,
    pub character: Option<i64>,
    /// manager["activity_index"]
    pub row: Option<i64>,
    pub bubble: Option<i64>,
    pub transferring: bool,
    /// instance_x360 `_dead`
    pub dead: bool,
    /// WALL-B `xdr_area_variant`
    pub variant: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FJob {
    /// `_chain_one`
    Chain { leader: i64, account: i64 },
}

pub trait FleetEnv {
    fn now(&self) -> f64;
    /// every live link of every instance (`_live_links`)
    fn live(&self) -> Vec<FLink>;
    /// `leader_of(aid)` (crate::share's rules)
    fn leader_of(&self, account: i64) -> i64;
    /// `_fireteam_accounts(leader)` (the leader first)
    fn fireteam_accounts(&self, leader: i64) -> Vec<i64>;
    /// the accounts of the live members and pending launches of instance ("activity", row[, variant]); None = no instance
    fn instance_accounts(&self, row: i64, variant: Option<&str>) -> Option<Vec<Option<i64>>>;
    /// PF2-5 `own_copy(link, row)`
    fn own_copy(&self, row: i64) -> Option<String>;
    /// `_capture`: a `where` for the member; the answer comes back as [`Fleet::captured`] (false: not sent)
    fn where_req(&mut self, link: &FLink, leader: i64, account: i64, timeout_s: f64) -> bool;
    fn later(&mut self, delay_s: f64, job: FJob);
    fn chain(&mut self, character: i64, row: i64, chain_s: f64, serial: &str, from_beat: &str);
    /// BEACON_FT-14 CHAINED
    fn chained(&mut self, account: i64);
    /// ENTER-1 `_reset_chained`
    fn reset_chained(&mut self, _link: u64) -> Option<J> {
        None
    }
    /// `_return_one`: the exact return (instance_x360 `_return_now` with this entry point)
    fn return_one(
        &mut self,
        link: &FLink,
        area: &str,
        gateway: Option<i64>,
        entry: Option<[f64; 3]>,
        kind: &str,
    );
    fn notice(&mut self, link: u64, nid: &str, title: &str, sub: &str, ttl: f64);
    /// `_how(aid)`: how leader_of decided ("session" / "family7" / "self"; null when not known)
    fn how(&self, _account: i64) -> J {
        J::Null
    }
    /// `ix._player(engine)`: the link's console (the return line's "player")
    fn player(&self, _link: u64) -> Option<String> {
        None
    }
    /// `_log(what, **fields)` -> the `fireteam_instance` line
    fn log(&mut self, what: &str, fields: J);
}

#[derive(Clone, Debug, PartialEq)]
struct Rec {
    link: FLink,
    entry: Option<[f64; 3]>,
    why_no_entry: Option<String>,
    serial: Option<String>,
    skipped: Option<String>,
    done: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Group {
    leader: i64,
    area: String,
    row: i64,
    gateway: Option<i64>,
    t: f64,
    order: Vec<i64>,
    members: BTreeMap<i64, Rec>,
    pending: usize,
}

/// The module's state (STATE groups + seq).
pub struct Fleet {
    pub cfg: FleetCfg,
    /// area -> gateway bubble (ix.STATE areas; an area the instance layer does not know: no instance here)
    pub areas: BTreeMap<String, Option<i64>>,
    groups: BTreeMap<i64, Group>,
    seq: u64,
}

fn rp(p: &[f64; 3]) -> J {
    json!([
        (p[0] * 100.0).round() / 100.0,
        (p[1] * 100.0).round() / 100.0,
        (p[2] * 100.0).round() / 100.0
    ])
}

impl Fleet {
    pub fn new(cfg: FleetCfg, areas: BTreeMap<String, Option<i64>>) -> Fleet {
        Fleet {
            cfg,
            areas,
            groups: BTreeMap::new(),
            seq: 0,
        }
    }

    /// STATE["groups"].clear() (tests)
    pub fn reset_groups(&mut self) {
        self.groups.clear();
    }

    /// STATE["seq"] += 1 (the module's one serial counter: the fleet's chains and ENTER-1's relaunches)
    pub fn next_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    pub fn is_leader(env: &dyn FleetEnv, account: Option<i64>) -> bool {
        account.is_some_and(|a| env.leader_of(a) == a)
    }

    fn area_of_row(&self, row: Option<i64>) -> Option<String> {
        let row = row?;
        self.cfg
            .entry_rows
            .iter()
            .find(|(_, r)| **r == row)
            .map(|(a, _)| a.clone())
    }

    /// `_inside_area`
    pub fn inside_area(&self, l: &FLink) -> Option<String> {
        let area = self.area_of_row(l.row)?;
        if self.cfg.variant_areas.contains(&area) && l.variant.as_deref() != Some(area.as_str()) {
            return None;
        }
        Some(area)
    }

    /// `_unready`
    fn unready(l: &FLink) -> Option<&'static str> {
        if l.character.is_none() {
            return Some("no_character");
        }
        if l.row != Some(PATROL_ROW) {
            return Some(if l.row.is_some() {
                "not_in_patrol"
            } else {
                "loading"
            });
        }
        if l.bubble.is_none() {
            return Some("loading");
        }
        if l.transferring {
            return Some("transferring");
        }
        if l.dead {
            return Some("dead");
        }
        None
    }

    fn refuse(
        &self,
        env: &mut dyn FleetEnv,
        l: &FLink,
        why: &str,
        extra: J,
    ) -> (bool, Option<String>) {
        let (text, sub) = refusal_text(why);
        let nid = format!(
            "fireteam_{}",
            text.chars()
                .take(12)
                .collect::<String>()
                .to_lowercase()
                .replace(' ', "_")
        );
        env.notice(l.link, &nid, &text, &sub, self.cfg.refusal_s);
        let mut f = json!({"why": why, "character_id": l.character, "account_id": l.account});
        if let (Some(o), Some(e)) = (f.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        env.log("refused", f);
        (false, Some(why.to_string()))
    }

    /// `enter` -> (ok, why, present (character, account), skipped)
    pub fn enter(&mut self, env: &mut dyn FleetEnv, link: &FLink, area: &str) -> super::FleetRes {
        let res = |ok: (bool, Option<String>)| super::FleetRes {
            ok: ok.0,
            why: ok.1,
            ..super::FleetRes::default()
        };
        let row = self.cfg.entry_rows.get(area).copied();
        let gateway = self.areas.get(area).cloned();
        let (Some(row), Some(gateway)) = (row, gateway) else {
            return res(self.refuse(env, link, "no_area", json!({"area": area})));
        };
        let live = env.live();
        let Some(me) = link.account else {
            return res(self.refuse(env, link, "not_leader", json!({"area": area})));
        };
        if !Self::is_leader(env, link.account) {
            let lead = env.leader_of(me);
            if !live.iter().any(|m| m.account == Some(lead)) {
                return res(self.refuse(env, link, "leader_absent", json!({"area": area, "leader_account_id": lead, "state": "leader_not_connected"})));
            }
            return res(self.refuse(
                env,
                link,
                "not_leader",
                json!({"area": area, "leader_of": lead}),
            ));
        }
        if self.inside_area(link).is_some() || link.row.is_some_and(|r| r != PATROL_ROW) {
            return res(self.refuse(env, link, "already_inside", json!({"area": area})));
        }
        if let Some(why) = Self::unready(link) {
            return res(self.refuse(
                env,
                link,
                "leader_absent",
                json!({"area": area, "state": why}),
            ));
        }
        let group_aids: BTreeSet<i64> = env.fireteam_accounts(me).into_iter().collect();
        let mut by_acc: BTreeMap<i64, FLink> = BTreeMap::new();
        for m in &live {
            if let Some(a) = m.account {
                by_acc.entry(a).or_insert_with(|| m.clone());
            }
        }
        let variant = self.cfg.variant_areas.contains(area).then_some(area);
        let busy: Vec<Option<i64>> = env
            .instance_accounts(row, variant)
            .unwrap_or_default()
            .into_iter()
            .filter(|a| !a.is_some_and(|a| group_aids.contains(&a)))
            .collect();
        if !busy.is_empty() {
            let others: Vec<i64> = busy.iter().flatten().copied().collect();
            match env.own_copy(row) {
                None => return res(self.refuse(env, link, "busy", json!({"area": area, "row": row, "others": others}))),
                Some(how) => env.log(
                    "own_copy",
                    json!({"area": area, "row": row, "leader": me, "others": others, "how": how,
                           "hint": "PF2-5: xdr_beacon_own_copy: a stranger in the area's instance no longer locks this fireteam out"}),
                ),
            }
        }
        let mut present: Vec<FLink> = Vec::new();
        let mut skipped: Vec<J> = Vec::new();
        for aid in env.fireteam_accounts(me) {
            let Some(m) = by_acc.get(&aid) else {
                skipped.push(json!({"account_id": aid, "why": "not_connected"}));
                continue;
            };
            if m.link == link.link {
                present.push(m.clone());
                continue;
            }
            match Self::unready(m) {
                None => present.push(m.clone()),
                Some(why) => skipped
                    .push(json!({"account_id": aid, "character_id": m.character, "why": why})),
            }
        }
        if !present.iter().any(|m| m.link == link.link) {
            present.insert(0, link.clone());
        }
        let now = env.now();
        let mut g = Group {
            leader: me,
            area: area.into(),
            row,
            gateway,
            t: now,
            order: present.iter().filter_map(|m| m.account).collect(),
            members: BTreeMap::new(),
            pending: present.len(),
        };
        for m in &present {
            if let Some(a) = m.account {
                g.members.insert(
                    a,
                    Rec {
                        link: m.clone(),
                        entry: None,
                        why_no_entry: None,
                        serial: None,
                        skipped: None,
                        done: false,
                    },
                );
            }
        }
        env.log(
            "enter",
            json!({"area": area, "row": row, "leader": me, "leader_character_id": link.character,
                   "present": present.iter().map(|m| json!({"account_id": m.account, "character_id": m.character, "how": m.account.map_or(J::Null, |a| env.how(a))})).collect::<Vec<_>>(),
                   "skipped": skipped, "max_m": self.cfg.max_m}),
        );
        self.groups.insert(me, g);
        for m in &present {
            let Some(a) = m.account else { continue };
            if !env.where_req(m, me, a, self.cfg.where_timeout_s) {
                self.captured(env, me, a, None, Some("no notice connection".into()));
            }
        }
        super::FleetRes {
            ok: true,
            why: None,
            present: present.iter().map(|m| (m.character, m.account)).collect(),
            skipped: J::Array(skipped),
            returned: 0,
        }
    }

    /// `_capture`'s done: one member's entry point (or why none); the last one issues the chains.
    pub fn captured(
        &mut self,
        env: &mut dyn FleetEnv,
        leader: i64,
        account: i64,
        point: Option<[f64; 3]>,
        why: Option<String>,
    ) {
        let Some(g) = self.groups.get_mut(&leader) else {
            return;
        };
        let Some(r) = g.members.get_mut(&account) else {
            return;
        };
        if r.done {
            return;
        }
        r.done = true;
        r.entry = point;
        r.why_no_entry = if point.is_some() {
            None
        } else {
            why.or_else(|| Some("no answer (timeout)".into()))
        };
        g.pending = g.pending.saturating_sub(1);
        if g.pending == 0 {
            self.entry_ready(env, leader);
        }
    }

    /// `_entry_ready` + `_issue`
    fn entry_ready(&mut self, env: &mut dyn FleetEnv, leader: i64) {
        let Some(g) = self.groups.get_mut(&leader) else {
            return;
        };
        let base = g.members.get(&g.leader).and_then(|r| r.entry);
        if let (Some(max_m), Some(base)) = (self.cfg.max_m, base) {
            for aid in g.order.clone() {
                let Some(r) = g.members.get_mut(&aid) else {
                    continue;
                };
                if let Some(e) = r.entry {
                    let d = super::spots::dist3(&e, &base);
                    if d > max_m {
                        r.skipped = Some(format!("too_far: {d:.1} m"));
                        env.log("skipped", json!({"at": "entry", "account_id": aid, "why": "too_far", "distance_m": (d * 100.0).round() / 100.0, "max_m": max_m}));
                    }
                }
            }
        }
        let order: Vec<i64> = g
            .order
            .iter()
            .copied()
            .filter(|a| g.members.get(a).is_some_and(|r| r.skipped.is_none()))
            .collect();
        let gap = self.cfg.stagger_s;
        let (area, row) = (g.area.clone(), g.row);
        for (k, aid) in order.iter().enumerate() {
            // `ix._later(gap * k, ...)`: the leader's too (delay 0: after this call, as the Python's scheduler ran it)
            env.later(
                gap * k as f64,
                FJob::Chain {
                    leader,
                    account: *aid,
                },
            );
        }
        env.log(
            "issue",
            json!({"area": area, "row": row, "leader": leader, "members": order, "stagger_s": gap}),
        );
    }

    pub fn run(&mut self, env: &mut dyn FleetEnv, job: FJob) {
        match job {
            FJob::Chain { leader, account } => self.chain_one(env, leader, account),
        }
    }

    /// `_chain_one`: re-checked at its turn (the member's link now, from `live`)
    fn chain_one(&mut self, env: &mut dyn FleetEnv, leader: i64, aid: i64) {
        let live = env.live();
        let chain_s = self.cfg.chain_s;
        let Some(g) = self.groups.get_mut(&leader) else {
            return;
        };
        let (area, row) = (g.area.clone(), g.row);
        let Some(r) = g.members.get_mut(&aid) else {
            return;
        };
        if r.serial.is_some() || r.skipped.is_some() {
            return;
        }
        let cur = live.iter().find(|m| m.link == r.link.link).cloned();
        let why = match &cur {
            None => Some("not_connected"),
            Some(m) => Self::unready(m),
        };
        if let Some(why) = why {
            r.skipped = Some(format!("changed: {why}"));
            env.log(
                "skipped",
                json!({"at": "chain", "account_id": aid, "why": why, "area": area}),
            );
            return;
        }
        let m = cur.unwrap_or_default();
        self.seq += 1;
        env.chained(aid);
        let serial = format!("pt5d:enter:{row}:{}", self.seq);
        let cid = m.character.unwrap_or(0);
        if let Some(was) = env.reset_chained(m.link) {
            env.log(
                "rechain",
                json!({"account_id": aid, "character_id": cid, "row": row, "record_was_chained": was,
                       "hint": "ENTER-1: the record's chain mark of the lost launch was reset; this chain pushes the record again"}),
            );
        }
        env.chain(cid, row, chain_s, &serial, "pt5d_fireteam_enter");
        let entry = r.entry.map(|e| json!(e.to_vec()));
        r.serial = Some(serial.clone());
        env.log(
            "chain",
            json!({"area": area, "row": row, "account_id": aid, "character_id": cid, "serial": serial, "leader": leader, "entry": entry,
                   "hint": "PT5-D: one chain per member (a chain moves one link); the instance is the activity's (ah_shared_instance)"}),
        );
    }

    fn entry_point_of(&self, leader: i64, aid: i64) -> Option<[f64; 3]> {
        self.groups.get(&leader)?.members.get(&aid)?.entry
    }

    /// `leave`
    pub fn leave(
        &mut self,
        env: &mut dyn FleetEnv,
        link: &FLink,
        as_leader: bool,
    ) -> super::FleetRes {
        let live = env.live();
        let (targets, lead): (Vec<FLink>, Option<i64>) = if as_leader {
            if !Self::is_leader(env, link.account) {
                let lo = link.account.map(|a| env.leader_of(a));
                let (ok, why) = self.refuse(env, link, "not_leader", json!({"leader_of": lo}));
                return super::FleetRes {
                    ok,
                    why,
                    ..super::FleetRes::default()
                };
            }
            let me = link.account.unwrap_or(0);
            let accs = env.fireteam_accounts(me);
            let mut t: Vec<FLink> = Vec::new();
            for a in accs {
                if let Some(m) = live.iter().find(|m| m.account == Some(a)) {
                    if self.inside_area(m).is_some() {
                        t.push(m.clone());
                    }
                }
            }
            if !t.iter().any(|m| m.link == link.link) && self.inside_area(link).is_some() {
                t.insert(0, link.clone());
            }
            (t, Some(me))
        } else {
            let t = if self.inside_area(link).is_some() {
                vec![link.clone()]
            } else {
                Vec::new()
            };
            (t, link.account.map(|a| env.leader_of(a)))
        };
        if targets.is_empty() {
            let (ok, why) = self.refuse(env, link, "not_inside", json!({"as_leader": as_leader}));
            return super::FleetRes {
                ok,
                why,
                ..super::FleetRes::default()
            };
        }
        let mut returned = Vec::new();
        for m in &targets {
            let area = self.inside_area(m).unwrap_or_default();
            let gateway = self.areas.get(&area).cloned().flatten();
            let entry = match (lead, m.account) {
                (Some(l), Some(a)) => self.entry_point_of(l, a),
                _ => None,
            };
            env.return_one(
                m,
                &area,
                gateway,
                entry,
                if as_leader {
                    "fireteam_leave"
                } else {
                    "leave_alone"
                },
            );
            env.log(
                "return",
                json!({"area": area, "gateway": gateway, "account_id": m.account, "character_id": m.character,
                       "kind": if as_leader { "fireteam_leave" } else { "leave_alone" }, "entry": entry.map(|e| e.to_vec()), "player": env.player(m.link),
                       "hint": "PT5-D: the patrol chain for this link; the patrol launch goes back to the gateway (exact return)"}),
            );
            returned.push(json!({"account_id": m.account, "character_id": m.character, "area": area, "gateway": gateway, "entry": entry.map(|e| rp(&e))}));
        }
        let n = returned.len();
        env.log(
            "leave",
            json!({"as_leader": as_leader, "leader": lead, "returned": returned}),
        );
        super::FleetRes {
            ok: true,
            why: None,
            present: Vec::new(),
            skipped: J::Null,
            returned: n,
        }
    }
}
