//! ServerRE CX1 (S1): the diagnostics' state, sans-IO (ARCHITECTURE 1.3): observations in, timers and lines out. Time is an
//! input (`now`: monotonic seconds; `wall`: unix seconds), so every rule is tested without a clock.
//!
//! I7 (research/playtest/pt_20261030/PLAN_CX1.md, DESIGN_CRASH_UB 4.3 e): 5 s after an abnormal close (an instance leave
//! Closed / Silent, or a lobby / gateway close of a player who is in an instance or just dropped out of one) and after every
//! client_error, one `blackbox` line for that player: its instance, the instance's last 120 s of membership events, the player's
//! link closes within +-5 s, its last kind-21 transfer, `where` answer and client_error, the other members' drops from -60 s
//! to +5 s. At most one pending blackbox per player: a second trigger inside the 5 s joins the first.
//!
//! I2: on every membership change of an instance (join, leave, host change) each member's notice link gets the `instance`
//! object, at most one per second per player (the latest state wins).

use std::collections::{HashMap, HashSet, VecDeque};

use frontier_instance::{LeaveReason, LinkId, TransferBlock};
use serde_json::{json, Map, Value as J};

/// The window of instance events kept and shown (I7: 120 s).
pub const EVENT_WINDOW_S: f64 = 120.0;
/// At most this many events per instance (I7: 64).
pub const RING_MAX: usize = 64;
/// The line's size bound in bytes (I7: 8 KB), the envelope (ts, wall_us, seq, event, conn, note) included.
pub const MAX_LINE_BYTES: usize = 8192;
/// What the envelope takes at most (`{"ts":..,"wall_us":..,"seq":..,"event":"handler","conn":"..","note":"blackbox"`).
const ENVELOPE_BYTES: usize = 160;
/// Link closes shown around the trigger (I7: +-5 s).
pub const CLOSE_WINDOW_S: f64 = 5.0;
/// drops_nearby: other members' abnormal leaves from -60 s to +5 s.
pub const DROPS_BEFORE_S: f64 = 60.0;
pub const DROPS_AFTER_S: f64 = 5.0;
/// A gateway / lobby close counts as abnormal while the player is in an instance, or this long after an abnormal leave.
pub const RECENT_DROP_S: f64 = 10.0;
/// No second "closed" blackbox for a player from a link close this soon after its last one (the rest of a title return).
pub const REFIRE_S: f64 = 10.0;
/// Link closes kept per player.
const CLOSES_MAX: usize = 16;
/// A detail string's length.
const DETAIL_MAX: usize = 160;
/// Ended instances are forgotten this long after their end (a pending blackbox may still need the ring).
const ENDED_KEEP_S: f64 = 130.0;
/// Players with nothing happening for this long are forgotten (bounded memory).
const PLAYER_IDLE_S: f64 = 1800.0;

/// One live member as the instance actor reports it.
#[derive(Debug, Clone, PartialEq)]
pub struct MemberSnap {
    pub index: u8,
    pub link: LinkId,
    /// the activity-host link's conn id (`t00016`)
    pub conn: String,
    /// the gateway XUID (upper case), when the registry knows it
    pub xuid: Option<String>,
    pub account_id: i64,
    pub character_id: i64,
    pub machine: [u8; 8],
}

/// An instance after a membership change.
#[derive(Debug, Clone, PartialEq)]
pub struct InstSnap {
    /// the registry's instance id
    pub inst: u64,
    pub host_id: u64,
    /// the key as the log shows it (`["activity", 40]`)
    pub key: J,
    /// the activity row, -1 when none
    pub row: i64,
    pub scenario: String,
    pub generation: u32,
    /// live members in member-index order
    pub members: Vec<MemberSnap>,
    /// the members that left in this change: (account, member index, reason)
    pub left: Vec<(i64, u8, LeaveReason)>,
}

/// One instance event that is not a membership change (from the instance's log lines or its world events).
#[derive(Debug, Clone, PartialEq)]
pub struct InstEv {
    pub what: String,
    pub member_index: Option<u8>,
    pub account_id: Option<i64>,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

/// The link roles of I7's link_closes: the Demonware lobby, the gateway BAP link, the activity-host BAP link.
pub const ROLE_LOBBY: &str = "lobby";
pub const ROLE_BAP: &str = "bap";
pub const ROLE_AH: &str = "ah";

#[derive(Debug, Clone, PartialEq)]
pub enum Obs {
    Membership(InstSnap),
    Event {
        inst: u64,
        ev: InstEv,
    },
    /// a member's kind 21 named a transfer (the merged +0xB8 block after the instance handled it)
    Transfer {
        link: LinkId,
        block: TransferBlock,
    },
    /// the instance actor ended
    Ended {
        inst: u64,
    },
    LinkClosed {
        xuid: Option<String>,
        conn: String,
        role: &'static str,
        why: String,
    },
    ClientError {
        xuid: String,
        conn: String,
        state: Option<u64>,
        reason: Option<u64>,
        activity: Option<u64>,
    },
    /// a `where` reply of the player's Xenia ({"reply":"where","ok":..,"x":..} or {"ok":false,"why":..})
    Where {
        xuid: String,
        msg: J,
    },
}

/// What the actor has to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// fire player `xuid`'s pending blackbox `serial` after the delay
    Arm { xuid: String, serial: u64 },
    /// send this `instance` object to the player's notice links now
    Notice { xuid: String, msg: J },
    /// flush the player's held `instance` object after `after_s`
    ArmNotice { xuid: String, after_s: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BookCfg {
    pub blackbox: bool,
    pub instance_notice: bool,
    /// I2's minimum interval per player (1 s)
    pub notice_interval_s: f64,
}

impl Default for BookCfg {
    fn default() -> Self {
        BookCfg {
            blackbox: true,
            instance_notice: true,
            notice_interval_s: 1.0,
        }
    }
}

#[derive(Debug, Clone)]
struct Ev {
    t: f64,
    what: String,
    member_index: Option<u8>,
    account_id: Option<i64>,
    reason: Option<String>,
    detail: Option<String>,
}

#[derive(Debug, Clone)]
struct Inst {
    host_id: u64,
    key: J,
    row: i64,
    scenario: String,
    generation: u32,
    members: Vec<MemberSnap>,
    ring: VecDeque<Ev>,
    ended_at: Option<f64>,
}

impl Inst {
    fn push(&mut self, ev: Ev) {
        while self
            .ring
            .front()
            .is_some_and(|e| e.t < ev.t - EVENT_WINDOW_S - DROPS_AFTER_S)
            || self.ring.len() >= RING_MAX
        {
            self.ring.pop_front();
        }
        self.ring.push_back(ev);
    }

    fn mm_host(members: &[MemberSnap]) -> Option<&MemberSnap> {
        members.iter().min_by_key(|m| m.index)
    }

    fn view(&self, members: Vec<MemberSnap>) -> InstView {
        InstView {
            host_id: self.host_id,
            key: self.key.clone(),
            row: self.row,
            scenario: self.scenario.clone(),
            generation: self.generation,
            members,
        }
    }
}

/// The instance as a blackbox shows it (the members at the trigger: for a leave, before it).
#[derive(Debug, Clone)]
struct InstView {
    host_id: u64,
    key: J,
    row: i64,
    scenario: String,
    generation: u32,
    members: Vec<MemberSnap>,
}

#[derive(Debug, Clone)]
struct Pending {
    serial: u64,
    t: f64,
    wall: f64,
    why: &'static str,
    conn: String,
    inst: Option<u64>,
    view: Option<InstView>,
}

/// A client_error report: (state, reason, activity).
type ClientErr = (Option<u64>, Option<u64>, Option<u64>);

#[derive(Debug, Clone, Default)]
struct Player {
    account_id: Option<i64>,
    character_id: Option<i64>,
    /// the instance it is a member of now
    inst: Option<u64>,
    /// the last instance it was a member of
    last_inst: Option<u64>,
    /// its activity-host link
    ah_conn: Option<String>,
    /// (t, reason) of its last instance leave
    last_leave: Option<(f64, LeaveReason)>,
    transfer: Option<(f64, TransferBlock)>,
    where_: Option<(f64, J)>,
    client_error: Option<(f64, ClientErr)>,
    /// (t, conn, role, why)
    closes: VecDeque<(f64, String, &'static str, String)>,
    pending: Option<Pending>,
    last_fired: Option<f64>,
    seen: f64,
}

/// A blackbox line ready for the sink: the trigger's conn and the fields in I7's order.
#[derive(Debug, Clone, PartialEq)]
pub struct BlackboxLine {
    pub conn: String,
    pub fields: Vec<(&'static str, J)>,
}

impl BlackboxLine {
    /// The rendered size of the fields as server.jsonl writes them (`,"key":value` each).
    pub fn fields_bytes(fields: &[(&'static str, J)]) -> usize {
        fields
            .iter()
            .map(|(k, v)| k.len() + 4 + v.to_string().len())
            .sum()
    }

    pub fn get(&self, k: &str) -> Option<&J> {
        self.fields.iter().find(|f| f.0 == k).map(|f| &f.1)
    }
}

#[derive(Default)]
pub struct Book {
    pub cfg: BookCfg,
    insts: HashMap<u64, Inst>,
    players: HashMap<String, Player>,
    links: HashMap<LinkId, String>,
    serial: u64,
    notice_last: HashMap<String, f64>,
    notice_held: HashMap<String, J>,
    notice_armed: HashSet<String>,
    /// blackbox lines made, triggers merged into a pending one
    pub fired: u64,
    pub merged: u64,
}

fn reason_name(r: LeaveReason) -> &'static str {
    match r {
        LeaveReason::LeaveRequest => "LeaveRequest",
        LeaveReason::Closed => "Closed",
        LeaveReason::Silent { .. } => "Silent",
        LeaveReason::Superseded => "Superseded",
        LeaveReason::Kicked => "Kicked",
    }
}

fn abnormal(r: LeaveReason) -> Option<&'static str> {
    match r {
        LeaveReason::Closed => Some("closed"),
        LeaveReason::Silent { .. } => Some("silent"),
        _ => None,
    }
}

fn r2(x: f64) -> J {
    // + 0.0: no "-0.0" in the line
    J::from((x * 100.0).round() / 100.0 + 0.0)
}

fn machine_hex(m: &[u8; 8]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn host_hex(id: u64) -> String {
    format!("0x{id:016X}")
}

fn cut(s: &str, n: usize) -> String {
    if s.len() <= n {
        return s.to_string();
    }
    let mut end = n;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &s[..end])
}

/// The I2 object for one member.
pub fn instance_notice(snap: &InstSnap, member_index: u8) -> J {
    let mm = Inst::mm_host(&snap.members)
        .map(|m| machine_hex(&m.machine))
        .unwrap_or_default();
    json!({"type": "instance", "host_id": host_hex(snap.host_id), "row": snap.row, "scenario": snap.scenario,
           "member_index": member_index, "members": snap.members.len(), "mm_host": mm, "generation": snap.generation})
}

impl Book {
    pub fn new(cfg: BookCfg) -> Book {
        Book {
            cfg,
            ..Book::default()
        }
    }

    fn player(&mut self, xuid: &str, now: f64) -> &mut Player {
        let p = self.players.entry(xuid.to_ascii_uppercase()).or_default();
        p.seen = now;
        p
    }

    /// One observation. -> what the actor has to do (timers, notices).
    pub fn observe(&mut self, now: f64, wall: f64, obs: Obs) -> Vec<Action> {
        let mut acts = Vec::new();
        match obs {
            Obs::Membership(s) => self.membership(now, wall, s, &mut acts),
            Obs::Event { inst, ev } => {
                if let Some(i) = self.insts.get_mut(&inst) {
                    i.push(Ev {
                        t: now,
                        what: ev.what,
                        member_index: ev.member_index,
                        account_id: ev.account_id,
                        reason: ev.reason,
                        detail: ev.detail.map(|d| cut(&d, DETAIL_MAX)),
                    });
                }
            }
            Obs::Transfer { link, block } => {
                if let Some(x) = self.links.get(&link).cloned() {
                    self.player(&x, now).transfer = Some((now, block));
                }
            }
            Obs::Ended { inst } => {
                if let Some(i) = self.insts.get_mut(&inst) {
                    i.ended_at = Some(now);
                }
            }
            Obs::LinkClosed {
                xuid,
                conn,
                role,
                why,
            } => {
                let Some(x) = xuid else {
                    return acts;
                };
                let p = self.player(&x, now);
                if p.closes.len() >= CLOSES_MAX {
                    p.closes.pop_front();
                }
                p.closes.push_back((now, conn.clone(), role, why));
                // the activity-host link's own close is the instance's leave "Closed" (the trigger comes with it)
                let in_instance = p.inst.is_some()
                    || p.last_leave
                        .is_some_and(|(t, r)| now - t <= RECENT_DROP_S && abnormal(r).is_some());
                let refire = p.last_fired.is_some_and(|t| now - t < REFIRE_S);
                if role != ROLE_AH && in_instance && !refire {
                    let inst = p.inst.or(p.last_inst);
                    self.trigger(now, wall, &x, "closed", conn, inst, None, &mut acts);
                }
            }
            Obs::ClientError {
                xuid,
                conn,
                state,
                reason,
                activity,
            } => {
                let p = self.player(&xuid, now);
                p.client_error = Some((now, (state, reason, activity)));
                let inst = p.inst.or(p.last_inst);
                self.trigger(
                    now,
                    wall,
                    &xuid,
                    "client_error",
                    conn,
                    inst,
                    None,
                    &mut acts,
                );
            }
            Obs::Where { xuid, msg } => {
                let mut w = Map::new();
                for k in ["ok", "x", "y", "z", "check", "why"] {
                    if let Some(v) = msg.get(k) {
                        w.insert(k.into(), v.clone());
                    }
                }
                self.player(&xuid, now).where_ = Some((now, J::Object(w)));
            }
        }
        acts
    }

    fn membership(&mut self, now: f64, wall: f64, s: InstSnap, acts: &mut Vec<Action>) {
        let prev = self.insts.get(&s.inst).map(|i| i.members.clone());
        let inst = self.insts.entry(s.inst).or_insert_with(|| Inst {
            host_id: s.host_id,
            key: s.key.clone(),
            row: s.row,
            scenario: s.scenario.clone(),
            generation: s.generation,
            members: Vec::new(),
            ring: VecDeque::new(),
            ended_at: None,
        });
        let prev = prev.unwrap_or_default();
        // the view at a leave: the members as they were before it
        let before = inst.view(prev.clone());
        inst.key = s.key.clone();
        inst.row = s.row;
        inst.scenario = s.scenario.clone();
        inst.generation = s.generation;
        for m in s
            .members
            .iter()
            .filter(|m| !prev.iter().any(|p| p.link == m.link))
        {
            inst.push(Ev {
                t: now,
                what: "join".into(),
                member_index: Some(m.index),
                account_id: Some(m.account_id),
                reason: None,
                detail: None,
            });
        }
        let mut drops: Vec<(String, &'static str, String)> = Vec::new();
        for (account, index, reason) in &s.left {
            inst.push(Ev {
                t: now,
                what: "leave".into(),
                member_index: Some(*index),
                account_id: Some(*account),
                reason: Some(reason_name(*reason).into()),
                detail: None,
            });
            let who = prev
                .iter()
                .find(|p| p.account_id == *account && p.index == *index)
                .or_else(|| prev.iter().find(|p| p.account_id == *account));
            if let (Some(why), Some(m)) = (abnormal(*reason), who) {
                if let Some(x) = &m.xuid {
                    drops.push((x.clone(), why, m.conn.clone()));
                }
            }
        }
        let old_host = Inst::mm_host(&prev).map(|m| (m.index, m.machine));
        let new_host = Inst::mm_host(&s.members).map(|m| (m.index, m.machine));
        if !prev.is_empty() && !s.members.is_empty() && old_host != new_host {
            inst.push(Ev {
                t: now,
                what: "host_change".into(),
                member_index: new_host.map(|h| h.0),
                account_id: Inst::mm_host(&s.members).map(|m| m.account_id),
                reason: None,
                detail: Some(format!(
                    "{} -> {}",
                    old_host.map_or("-".into(), |h| machine_hex(&h.1)),
                    new_host.map_or("-".into(), |h| machine_hex(&h.1))
                )),
            });
        }
        inst.members = s.members.clone();
        if s.members.is_empty() {
            inst.ended_at.get_or_insert(now);
        } else {
            inst.ended_at = None;
        }
        // players: who is where now
        for m in &s.members {
            let Some(x) = &m.xuid else { continue };
            self.links.insert(m.link, x.clone());
            let p = self.player(x, now);
            p.account_id = Some(m.account_id);
            p.character_id = Some(m.character_id);
            p.inst = Some(s.inst);
            p.last_inst = Some(s.inst);
            p.ah_conn = Some(m.conn.clone());
        }
        for p in prev
            .iter()
            .filter(|p| !s.members.iter().any(|m| m.link == p.link))
        {
            self.links.remove(&p.link);
            let Some(x) = &p.xuid else { continue };
            let reason = s
                .left
                .iter()
                .find(|l| l.0 == p.account_id)
                .map_or(LeaveReason::Superseded, |l| l.2);
            let pl = self.player(x, now);
            if pl.inst == Some(s.inst) {
                pl.inst = None;
            }
            pl.last_leave = Some((now, reason));
        }
        for (x, why, conn) in drops {
            self.trigger(
                now,
                wall,
                &x,
                why,
                conn,
                Some(s.inst),
                Some(before.clone()),
                acts,
            );
        }
        if self.cfg.instance_notice && !s.members.is_empty() {
            for m in &s.members {
                if let Some(x) = &m.xuid {
                    let msg = instance_notice(&s, m.index);
                    self.notice_offer(now, x, msg, acts);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger(
        &mut self,
        now: f64,
        wall: f64,
        xuid: &str,
        why: &'static str,
        conn: String,
        inst: Option<u64>,
        view: Option<InstView>,
        acts: &mut Vec<Action>,
    ) {
        if !self.cfg.blackbox {
            return;
        }
        let view = view.or_else(|| {
            inst.and_then(|i| self.insts.get(&i))
                .map(|i| i.view(i.members.clone()))
        });
        self.serial += 1;
        let serial = self.serial;
        let p = self.player(xuid, now);
        if p.pending.is_some() {
            self.merged += 1;
            return;
        }
        p.pending = Some(Pending {
            serial,
            t: now,
            wall,
            why,
            conn,
            inst,
            view,
        });
        acts.push(Action::Arm {
            xuid: xuid.to_ascii_uppercase(),
            serial,
        });
    }

    /// I2: send now, or hold the latest until a second has passed since the last one.
    fn notice_offer(&mut self, now: f64, xuid: &str, msg: J, acts: &mut Vec<Action>) {
        let x = xuid.to_ascii_uppercase();
        let last = self.notice_last.get(&x).copied();
        match last {
            Some(t) if now - t < self.cfg.notice_interval_s => {
                self.notice_held.insert(x.clone(), msg);
                if self.notice_armed.insert(x.clone()) {
                    acts.push(Action::ArmNotice {
                        xuid: x,
                        after_s: (t + self.cfg.notice_interval_s - now).max(0.0),
                    });
                }
            }
            _ => {
                self.notice_last.insert(x.clone(), now);
                acts.push(Action::Notice { xuid: x, msg });
            }
        }
    }

    /// The player's held `instance` object, due now (its timer fired).
    pub fn notice_flush(&mut self, now: f64, xuid: &str) -> Option<J> {
        self.notice_armed.remove(xuid);
        let msg = self.notice_held.remove(xuid)?;
        self.notice_last.insert(xuid.to_string(), now);
        Some(msg)
    }

    /// The pending blackbox `serial` of `xuid` is due: -> its line (None when it was replaced or the player is gone).
    pub fn fire(&mut self, now: f64, xuid: &str, serial: u64) -> Option<BlackboxLine> {
        let p = self.players.get_mut(xuid)?;
        if p.pending.as_ref().map(|x| x.serial) != Some(serial) {
            return None;
        }
        let pend = p.pending.take()?;
        p.last_fired = Some(now);
        self.fired += 1;
        let p = self.players.get(xuid)?;
        Some(self.line(xuid, p, &pend))
    }

    fn line(&self, xuid: &str, p: &Player, pend: &Pending) -> BlackboxLine {
        let t0 = pend.t;
        let inst = pend.inst.and_then(|i| self.insts.get(&i));
        let instance = pend.view.as_ref().map_or(J::Null, |v| {
            let members: Vec<J> = v
                .members
                .iter()
                .map(|m| json!({"index": m.index, "account_id": m.account_id, "machine": machine_hex(&m.machine)}))
                .collect();
            json!({"host_id": host_hex(v.host_id), "key": v.key, "row": v.row, "scenario": v.scenario,
                   "mm_host": Inst::mm_host(&v.members).map(|m| machine_hex(&m.machine)),
                   "generation": v.generation, "members": members})
        });
        let mut events: Vec<J> = inst
            .map(|i| {
                i.ring
                    .iter()
                    .filter(|e| e.t >= t0 - EVENT_WINDOW_S)
                    .map(|e| {
                        let mut o = Map::new();
                        o.insert("dt_s".into(), r2(e.t - t0));
                        o.insert("what".into(), J::from(e.what.clone()));
                        if let Some(x) = e.member_index {
                            o.insert("member_index".into(), J::from(x));
                        }
                        if let Some(x) = e.account_id {
                            o.insert("account_id".into(), J::from(x));
                        }
                        if let Some(x) = &e.reason {
                            o.insert("reason".into(), J::from(x.clone()));
                        }
                        if let Some(x) = &e.detail {
                            o.insert("detail".into(), J::from(x.clone()));
                        }
                        J::Object(o)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut link_closes: Vec<J> = p
            .closes
            .iter()
            .filter(|c| (c.0 - t0).abs() <= CLOSE_WINDOW_S)
            .map(|c| json!({"conn": c.1, "role": c.2, "dt_s": r2(c.0 - t0), "reason": cut(&c.3, 80)}))
            .collect();
        let mut drops: Vec<J> = inst
            .map(|i| {
                i.ring
                    .iter()
                    .filter(|e| {
                        e.what == "leave"
                            && e.account_id != p.account_id
                            && matches!(e.reason.as_deref(), Some("Closed" | "Silent"))
                            && e.t - t0 >= -DROPS_BEFORE_S
                            && e.t - t0 <= DROPS_AFTER_S
                    })
                    .map(|e| {
                        json!({"account_id": e.account_id, "dt_s": r2(e.t - t0),
                               "why": if e.reason.as_deref() == Some("Silent") { "silent" } else { "closed" }})
                    })
                    .collect()
            })
            .unwrap_or_default();
        let last_transfer = p.transfer.map_or(J::Null, |(t, b)| {
            json!({"dest": b.destination, "src": b.source, "sub": b.sub_stage, "seq": b.sequence, "sync": b.sync,
                   "age_s": r2(t0 - t)})
        });
        let last_where = p.where_.as_ref().map_or(J::Null, |(t, w)| {
            let mut o = w.as_object().cloned().unwrap_or_default();
            o.insert("age_s".into(), r2(t0 - t));
            J::Object(o)
        });
        let last_client_error = p.client_error.map_or(J::Null, |(t, (state, reason, activity))| {
            json!({"state": state, "reason": reason, "activity": activity, "age_s": r2(t0 - t)})
        });
        let hint = title_return(&p.closes, t0).map_or_else(
            || "ServerRE CX1 I7: the server's view 5 s after this player's abnormal close / client_error; join with the crash \
                report by xuid and time (DESIGN_CRASH_UB 4.3 e)"
                .to_string(),
            |gap| {
                format!(
                    "lobby close, then the gateway BAP link {gap:.2} s later: the console went back to the title \
                     (the XTB1 signature), not a server close"
                )
            },
        );
        let mut trimmed = 0usize;
        loop {
            let fields: Vec<(&'static str, J)> = vec![
                ("why", J::from(pend.why)),
                ("xuid", J::from(xuid)),
                ("account_id", p.account_id.map_or(J::Null, J::from)),
                ("character_id", p.character_id.map_or(J::Null, J::from)),
                ("link", J::from(pend.conn.clone())),
                ("trigger_ts", r2(pend.wall)),
                ("instance", instance.clone()),
                ("events", J::Array(events.clone())),
                ("link_closes", J::Array(link_closes.clone())),
                ("last_transfer", last_transfer.clone()),
                ("last_where", last_where.clone()),
                ("last_client_error", last_client_error.clone()),
                ("drops_nearby", J::Array(drops.clone())),
                ("trimmed", J::from(trimmed)),
                ("hint", J::from(hint.clone())),
            ];
            let size = BlackboxLine::fields_bytes(&fields);
            if size + ENVELOPE_BYTES + pend.conn.len() <= MAX_LINE_BYTES {
                let fields = fields
                    .into_iter()
                    .filter(|(k, v)| *k != "trimmed" || v != &J::from(0))
                    .collect();
                return BlackboxLine {
                    conn: pend.conn.clone(),
                    fields,
                };
            }
            // the oldest events go first, then the long lists, then the rest of the events
            trimmed += 1;
            if events.len() > 8 {
                events.remove(0);
            } else if link_closes.len() > 4 {
                link_closes.remove(0);
            } else if drops.len() > 4 {
                drops.remove(0);
            } else if !events.is_empty() {
                events.remove(0);
            } else if !link_closes.is_empty() {
                link_closes.remove(0);
            } else if !drops.is_empty() {
                drops.remove(0);
            } else {
                // cannot happen with bounded inputs; keep the line valid and small
                return BlackboxLine {
                    conn: pend.conn.clone(),
                    fields: vec![
                        ("why", J::from(pend.why)),
                        ("xuid", J::from(xuid)),
                        ("link", J::from(cut(&pend.conn, 64))),
                        ("trimmed", J::from(trimmed)),
                    ],
                };
            }
        }
    }

    /// Forgets ended instances and idle players (called every minute).
    pub fn prune(&mut self, now: f64) {
        let pending_insts: HashSet<u64> = self
            .players
            .values()
            .filter_map(|p| p.pending.as_ref().and_then(|x| x.inst))
            .collect();
        self.insts.retain(|id, i| {
            pending_insts.contains(id) || i.ended_at.is_none_or(|t| now - t < ENDED_KEEP_S)
        });
        let live: HashSet<u64> = self.insts.keys().copied().collect();
        self.players.retain(|_, p| {
            p.pending.is_some()
                || p.inst.is_some_and(|i| live.contains(&i))
                || now - p.seen < PLAYER_IDLE_S
        });
        let players = &self.players;
        self.notice_last
            .retain(|x, t| now - *t < PLAYER_IDLE_S || players.contains_key(x));
        self.links.retain(|_, x| players.contains_key(x));
    }

    pub fn sizes(&self) -> (usize, usize, usize) {
        (self.insts.len(), self.players.len(), self.links.len())
    }
}

/// The title-return signature: a lobby close, then a gateway BAP close within 1 s, around the trigger. -> the gap.
fn title_return(closes: &VecDeque<(f64, String, &'static str, String)>, t0: f64) -> Option<f64> {
    let near = |c: &&(f64, String, &'static str, String)| (c.0 - t0).abs() <= CLOSE_WINDOW_S;
    let lobby = closes.iter().filter(near).find(|c| c.2 == ROLE_LOBBY)?;
    let bap = closes
        .iter()
        .filter(near)
        .find(|c| c.2 == ROLE_BAP && c.0 >= lobby.0 && c.0 - lobby.0 <= 1.0)?;
    Some(bap.0 - lobby.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(i: u8, acc: i64) -> MemberSnap {
        MemberSnap {
            index: i,
            link: LinkId(acc as u64),
            conn: format!("t{acc:05}"),
            xuid: Some(format!("0009F100{acc:08X}")),
            account_id: acc,
            character_id: acc * 10 + 1,
            machine: [0x5C, 0, 0, 0, 0, 0, 0, acc as u8],
        }
    }

    fn snap(members: Vec<MemberSnap>, left: Vec<(i64, u8, LeaveReason)>, gen: u32) -> Obs {
        Obs::Membership(InstSnap {
            inst: 7,
            host_id: 0x0300_0F33_1663_1448,
            key: json!(["activity", 40]),
            row: 40,
            scenario: "cosmodrome_patrol".into(),
            generation: gen,
            members,
            left,
        })
    }

    fn x(acc: i64) -> String {
        format!("0009F100{acc:08X}")
    }

    fn arms(a: &[Action]) -> Vec<(String, u64)> {
        a.iter()
            .filter_map(|a| match a {
                Action::Arm { xuid, serial } => Some((xuid.clone(), *serial)),
                _ => None,
            })
            .collect()
    }

    fn three() -> Book {
        let mut b = Book::new(BookCfg::default());
        b.observe(0.0, 1e9, snap(vec![member(0, 501)], vec![], 1));
        b.observe(
            1.0,
            1e9,
            snap(vec![member(0, 501), member(1, 502)], vec![], 2),
        );
        b.observe(
            2.0,
            1e9,
            snap(
                vec![member(0, 501), member(1, 502), member(2, 503)],
                vec![],
                3,
            ),
        );
        b
    }

    #[test]
    fn a_closed_leave_fires_with_the_instance_and_its_events() {
        let mut b = three();
        b.observe(
            3.0,
            1e9,
            Obs::Event {
                inst: 7,
                ev: InstEv {
                    what: "purge".into(),
                    member_index: Some(0),
                    account_id: None,
                    reason: None,
                    detail: Some("count=79".into()),
                },
            },
        );
        b.observe(
            4.0,
            1e9,
            Obs::Transfer {
                link: LinkId(502),
                block: TransferBlock {
                    destination: Some(64),
                    source: Some(56),
                    sequence: Some(2),
                    sub_stage: Some(4),
                    sync: None,
                },
            },
        );
        let a = b.observe(
            10.0,
            1e9 + 10.0,
            snap(
                vec![member(0, 501), member(2, 503)],
                vec![(502, 1, LeaveReason::Closed)],
                4,
            ),
        );
        assert_eq!(arms(&a), vec![(x(502), 1)]);
        let l = b.fire(15.0, &x(502), 1).unwrap();
        assert_eq!(l.conn, "t00502");
        assert_eq!(l.get("why"), Some(&json!("closed")));
        assert_eq!(l.get("account_id"), Some(&json!(502)));
        assert_eq!(l.get("character_id"), Some(&json!(5021)));
        let inst = l.get("instance").unwrap();
        assert_eq!(inst["host_id"], "0x03000F3316631448");
        assert_eq!(inst["row"], 40);
        assert_eq!(inst["scenario"], "cosmodrome_patrol");
        // the members before the leave, the leaver included
        assert_eq!(inst["members"].as_array().unwrap().len(), 3);
        assert_eq!(inst["mm_host"], "5c000000000000f5");
        let ev = l.get("events").unwrap().as_array().unwrap();
        let whats: Vec<&str> = ev.iter().map(|e| e["what"].as_str().unwrap()).collect();
        assert_eq!(whats, ["join", "join", "join", "purge", "leave"]);
        assert_eq!(ev[0]["dt_s"], -10.0);
        assert_eq!(ev[4]["reason"], "Closed");
        assert_eq!(ev[4]["dt_s"], 0.0);
        let t = l.get("last_transfer").unwrap();
        assert_eq!(t["dest"], 64);
        assert_eq!(t["sub"], 4);
        assert_eq!(t["age_s"], 6.0);
        assert_eq!(l.get("last_where"), Some(&J::Null));
        // a second fire of the same serial does nothing
        assert!(b.fire(16.0, &x(502), 1).is_none());
    }

    #[test]
    fn a_leave_request_or_supersede_is_no_trigger() {
        let mut b = three();
        let a = b.observe(
            5.0,
            1e9,
            snap(
                vec![member(0, 501), member(2, 503)],
                vec![(502, 1, LeaveReason::LeaveRequest)],
                4,
            ),
        );
        assert!(arms(&a).is_empty());
        // in orbit after a LeaveRequest: its gateway close later is no trigger either
        let a = b.observe(
            20.0,
            1e9,
            Obs::LinkClosed {
                xuid: Some(x(502)),
                conn: "t00010".into(),
                role: ROLE_BAP,
                why: "peer closed".into(),
            },
        );
        assert!(arms(&a).is_empty());
    }

    #[test]
    fn client_error_fires_with_the_report() {
        let mut b = three();
        b.observe(
            4.0,
            1e9,
            Obs::Where {
                xuid: x(503),
                msg: json!({"reply": "where", "req": 9, "ok": true, "x": 1.5, "y": 2.0, "z": -3.25, "datum": "0x1", "check": "ok"}),
            },
        );
        let a = b.observe(
            5.0,
            1e9,
            Obs::ClientError {
                xuid: x(503),
                conn: "t00020".into(),
                state: Some(31),
                reason: Some(111),
                activity: Some(229),
            },
        );
        assert_eq!(arms(&a).len(), 1);
        let (xx, serial) = arms(&a)[0].clone();
        let l = b.fire(10.0, &xx, serial).unwrap();
        assert_eq!(l.get("why"), Some(&json!("client_error")));
        assert_eq!(l.conn, "t00020");
        let e = l.get("last_client_error").unwrap();
        assert_eq!(
            (e["state"].clone(), e["reason"].clone(), e["age_s"].clone()),
            (json!(31), json!(111), json!(0.0))
        );
        let w = l.get("last_where").unwrap();
        assert_eq!(w["z"], -3.25);
        assert_eq!(w["age_s"], 1.0);
        assert!(w.get("datum").is_none());
        // the player is still in its instance: the instance is the live one
        assert_eq!(
            l.get("instance").unwrap()["members"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }

    /// XTB1: the lobby closes, the gateway BAP link 0.35 s later, then the activity-host link: one blackbox with all three.
    #[test]
    fn the_title_return_signature() {
        let mut b = three();
        let a = b.observe(
            30.0,
            1e9,
            Obs::LinkClosed {
                xuid: Some(x(502)),
                conn: "t00030".into(),
                role: ROLE_LOBBY,
                why: "peer closed".into(),
            },
        );
        assert_eq!(arms(&a), vec![(x(502), 1)]);
        let a = b.observe(
            30.35,
            1e9,
            Obs::LinkClosed {
                xuid: Some(x(502)),
                conn: "t00031".into(),
                role: ROLE_BAP,
                why: "peer closed".into(),
            },
        );
        assert!(arms(&a).is_empty());
        b.observe(
            30.4,
            1e9,
            Obs::LinkClosed {
                xuid: Some(x(502)),
                conn: "t00502".into(),
                role: ROLE_AH,
                why: "peer closed".into(),
            },
        );
        let a = b.observe(
            30.41,
            1e9,
            snap(
                vec![member(0, 501), member(2, 503)],
                vec![(502, 1, LeaveReason::Closed)],
                4,
            ),
        );
        assert!(arms(&a).is_empty(), "joined the pending one");
        assert_eq!(b.merged, 2, "the gateway close and the leave");
        let l = b.fire(35.0, &x(502), 1).unwrap();
        let c = l.get("link_closes").unwrap().as_array().unwrap();
        let roles: Vec<&str> = c.iter().map(|c| c["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["lobby", "bap", "ah"]);
        assert_eq!(c[1]["dt_s"], 0.35);
        assert!(
            l.get("hint").unwrap().as_str().unwrap().contains("title"),
            "{l:?}"
        );
        // the rest of the title return (a late close) makes no second line
        let a = b.observe(
            36.0,
            1e9,
            Obs::LinkClosed {
                xuid: Some(x(502)),
                conn: "t00032".into(),
                role: ROLE_BAP,
                why: "peer closed".into(),
            },
        );
        assert!(arms(&a).is_empty());
    }

    #[test]
    fn drops_nearby_when_two_members_drop_10_s_apart() {
        let mut b = three();
        let a = b.observe(
            100.0,
            1e9,
            snap(
                vec![member(0, 501), member(2, 503)],
                vec![(502, 1, LeaveReason::Closed)],
                4,
            ),
        );
        let first = arms(&a)[0].clone();
        let a = b.observe(
            110.0,
            1e9,
            snap(
                vec![member(0, 501)],
                vec![(503, 2, LeaveReason::Silent { own_timer: false })],
                5,
            ),
        );
        let second = arms(&a)[0].clone();
        assert_eq!(second.0, x(503));
        let l1 = b.fire(105.0, &first.0, first.1).unwrap();
        // the first fired before the second drop: +10 s is out of its +5 s window
        assert_eq!(l1.get("drops_nearby"), Some(&json!([])));
        let l2 = b.fire(115.0, &second.0, second.1).unwrap();
        assert_eq!(l2.get("why"), Some(&json!("silent")));
        assert_eq!(
            l2.get("drops_nearby"),
            Some(&json!([{"account_id": 502, "dt_s": -10.0, "why": "closed"}]))
        );
        // host change: none here (index 0 stayed)
        let ev = l2.get("events").unwrap().as_array().unwrap();
        assert!(!ev.iter().any(|e| e["what"] == "host_change"));
    }

    #[test]
    fn a_host_change_is_an_event() {
        let mut b = three();
        b.observe(
            5.0,
            1e9,
            snap(
                vec![member(1, 502), member(2, 503)],
                vec![(501, 0, LeaveReason::LeaveRequest)],
                4,
            ),
        );
        let a = b.observe(
            6.0,
            1e9,
            Obs::ClientError {
                xuid: x(503),
                conn: "t9".into(),
                state: None,
                reason: Some(67),
                activity: None,
            },
        );
        let (xx, s) = arms(&a)[0].clone();
        let l = b.fire(11.0, &xx, s).unwrap();
        let ev = l.get("events").unwrap().as_array().unwrap();
        let h = ev.iter().find(|e| e["what"] == "host_change").unwrap();
        assert_eq!(h["member_index"], 1);
        assert_eq!(h["detail"], "5c000000000000f5 -> 5c000000000000f6");
        assert_eq!(l.get("instance").unwrap()["mm_host"], "5c000000000000f6");
    }

    #[test]
    fn the_line_stays_under_8_kb() {
        let mut b = three();
        for i in 0..200 {
            b.observe(
                3.0 + f64::from(i) * 0.1,
                1e9,
                Obs::Event {
                    inst: 7,
                    ev: InstEv {
                        what: "fireteam_instance:regroup_filter".into(),
                        member_index: Some(1),
                        account_id: Some(72152866854465114),
                        reason: Some("x".repeat(40)),
                        detail: Some("d".repeat(500)),
                    },
                },
            );
        }
        for i in 0..40 {
            b.observe(
                23.0 + f64::from(i) * 0.05,
                1e9,
                Obs::LinkClosed {
                    xuid: Some(x(502)),
                    conn: format!("t{:05}", 900 + i),
                    role: ROLE_AH,
                    why: "w".repeat(300),
                },
            );
        }
        let a = b.observe(
            25.0,
            1e9,
            Obs::ClientError {
                xuid: x(502),
                conn: "t00010".into(),
                state: Some(1),
                reason: Some(2),
                activity: Some(3),
            },
        );
        let (xx, s) = arms(&a)[0].clone();
        let l = b.fire(30.0, &xx, s).unwrap();
        let size = BlackboxLine::fields_bytes(&l.fields) + ENVELOPE_BYTES;
        assert!(size <= MAX_LINE_BYTES, "{size}");
        // the ring is bounded to 64, the detail to 160 characters, and the line says it trimmed
        assert!(l.get("trimmed").and_then(J::as_u64).unwrap() > 0);
        let ev = l.get("events").unwrap().as_array().unwrap();
        assert!(!ev.is_empty() && ev.len() <= RING_MAX);
        assert!(ev[0]["detail"].as_str().unwrap().len() <= DETAIL_MAX + 3);
        // the newest events are the ones kept
        assert!(ev.last().unwrap()["dt_s"].as_f64().unwrap() > -6.0);
        assert!(l.get("link_closes").unwrap().as_array().unwrap().len() <= CLOSES_MAX);
    }

    #[test]
    fn the_instance_notice_is_throttled_per_player_latest_wins() {
        let mut b = Book::new(BookCfg::default());
        let notices = |a: &[Action]| -> Vec<(String, J)> {
            a.iter()
                .filter_map(|a| match a {
                    Action::Notice { xuid, msg } => Some((xuid.clone(), msg.clone())),
                    _ => None,
                })
                .collect()
        };
        let a = b.observe(0.0, 1e9, snap(vec![member(0, 501)], vec![], 1));
        let n = notices(&a);
        assert_eq!(n.len(), 1);
        assert_eq!(
            n[0].1,
            json!({"type": "instance", "host_id": "0x03000F3316631448", "row": 40, "scenario": "cosmodrome_patrol",
                   "member_index": 0, "members": 1, "mm_host": "5c000000000000f5", "generation": 1})
        );
        // 0.2 s later a second member: 502 gets it at once, 501 is held (armed once) ...
        let a = b.observe(
            0.2,
            1e9,
            snap(vec![member(0, 501), member(1, 502)], vec![], 2),
        );
        let n = notices(&a);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].0, x(502));
        assert_eq!(n[0].1["member_index"], 1);
        let x501 = x(501);
        let armed = |a: &[Action]| -> Vec<(String, f64)> {
            a.iter()
                .filter_map(|a| match a {
                    Action::ArmNotice { xuid, after_s } => Some((xuid.clone(), *after_s)),
                    _ => None,
                })
                .collect()
        };
        let arm = armed(&a);
        assert_eq!(arm.len(), 1);
        assert_eq!(arm[0].0, x501);
        assert!((arm[0].1 - 0.8).abs() < 1e-9);
        // ... and a third change 0.3 s later replaces what is held, without a second timer for 501
        let a = b.observe(
            0.5,
            1e9,
            snap(
                vec![member(0, 501), member(1, 502), member(2, 503)],
                vec![],
                3,
            ),
        );
        assert!(!armed(&a).iter().any(|(xx, _)| *xx == x501));
        let held = b.notice_flush(1.0, &x(501)).unwrap();
        assert_eq!(
            (held["members"].clone(), held["generation"].clone()),
            (json!(3), json!(3))
        );
        assert!(b.notice_flush(1.1, &x(501)).is_none());
        // the instance notice off: nothing
        let mut off = Book::new(BookCfg {
            instance_notice: false,
            ..BookCfg::default()
        });
        assert!(notices(&off.observe(0.0, 1e9, snap(vec![member(0, 501)], vec![], 1))).is_empty());
    }

    #[test]
    fn prune_forgets_ended_instances_and_idle_players() {
        let mut b = three();
        b.observe(
            5.0,
            1e9,
            snap(
                vec![],
                vec![
                    (501, 0, LeaveReason::LeaveRequest),
                    (502, 1, LeaveReason::LeaveRequest),
                    (503, 2, LeaveReason::LeaveRequest),
                ],
                4,
            ),
        );
        b.prune(100.0);
        assert_eq!(b.sizes().0, 1);
        b.prune(5.0 + ENDED_KEEP_S + 1.0);
        assert_eq!(b.sizes().0, 0);
        b.prune(5.0 + PLAYER_IDLE_S + 1.0);
        assert_eq!(b.sizes(), (0, 0, 0));
    }

    #[test]
    fn blackbox_off_makes_no_line() {
        let mut b = Book::new(BookCfg {
            blackbox: false,
            ..BookCfg::default()
        });
        b.observe(
            0.0,
            1e9,
            snap(vec![member(0, 501), member(1, 502)], vec![], 1),
        );
        let a = b.observe(
            1.0,
            1e9,
            snap(vec![member(0, 501)], vec![(502, 1, LeaveReason::Closed)], 2),
        );
        assert!(arms(&a).is_empty());
    }
}
