//! ServerRE CX1 (S1, research/playtest/pt_20261030/PLAN_CX1.md I2 / I7; notes NOTES_CX1_S1.md): server diagnostics.
//!
//! - **I7 blackbox**: one `blackbox` handler line per abnormal drop / client_error, 5 s after it ([`book`]).
//! - **I2 instance notice**: `{"type":"instance", ...}` to every member's notice link on each membership change, at most one per
//!   second per player.
//!
//! One actor ([`DiagActor`]) owns the state; everything else only `try_send`s an observation to it (a full mailbox drops it and
//! counts), so no link, instance or notice reader ever waits on the diagnostics. The 5 s delay and the notice throttle are the
//! actor's own timers. Sources:
//! - the instance actors (membership after every handled input, kind-21 transfers, ended), and their log lines through
//!   [`DiagSink`] (purges, regroups, private ends, ghost rescues, join-watchdog boots, supersedes), chains from their events;
//! - frontier-server's link tap (gateway / activity-host closes, BAP 0xAB client errors), raw tap (lobby closes) and notice tap
//!   (`where` replies).
//!
//! Both are on by default; `xdr_diag: {"blackbox": false}` / `{"instance_notice": false}` in the bap settings turn one off (no
//! composition sets the key).

pub mod book;

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use frontier_actor::{spawn, Actor, Addr, Ctx, MailboxOpts, Placement};
use frontier_instance::{
    Instance, LeaveReason, LinkId, Record, TransferBlock, WorldEvent, REC_TRANSFER,
};
use serde_json::{Map, Value as J};
use tokio::time::Instant;

use crate::adapter::Line;
use crate::service::Registry;
use crate::sink::LineSink;
pub use book::{Action, Book, BookCfg, InstEv, InstSnap, MemberSnap, Obs};
pub use book::{ROLE_AH, ROLE_BAP, ROLE_LOBBY};

/// Sends one notice-link message to a player (the notice hub's `send`): -> connections reached.
pub type NoticeSend = Arc<dyn Fn(&str, &J) -> usize + Send + Sync>;

#[derive(Clone, Debug)]
pub struct DiagCfg {
    pub book: BookCfg,
    /// I7: the line is written this long after the trigger
    pub delay: Duration,
    pub mailbox: usize,
}

impl Default for DiagCfg {
    fn default() -> Self {
        DiagCfg {
            book: BookCfg::default(),
            delay: Duration::from_secs(5),
            mailbox: 8192,
        }
    }
}

impl DiagCfg {
    /// On by default; `xdr_diag.blackbox` / `xdr_diag.instance_notice` false turn one off.
    pub fn from_settings(s: &Map<String, J>) -> DiagCfg {
        let c = s.get("xdr_diag").and_then(J::as_object);
        let on = |k: &str| {
            c.and_then(|c| c.get(k))
                .and_then(J::as_bool)
                .unwrap_or(true)
        };
        DiagCfg {
            book: BookCfg {
                blackbox: on("blackbox"),
                instance_notice: on("instance_notice"),
                ..BookCfg::default()
            },
            ..DiagCfg::default()
        }
    }
}

pub enum DiagMsg {
    Obs(Obs),
    Fire { xuid: String, serial: u64 },
    FlushNotice(String),
    Prune,
}

pub struct DiagActor {
    book: Book,
    cfg: DiagCfg,
    sink: Arc<dyn LineSink>,
    notice: Option<NoticeSend>,
    base: Option<Instant>,
}

impl DiagActor {
    fn now(&mut self, ctx: &Ctx<Self>) -> f64 {
        let n = ctx.now();
        let b = *self.base.get_or_insert(n);
        n.saturating_duration_since(b).as_secs_f64()
    }
}

fn wall_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl Actor for DiagActor {
    type Msg = DiagMsg;

    fn started(&mut self, ctx: &mut Ctx<Self>) {
        let _ = self.now(ctx);
        ctx.schedule_after(Duration::from_secs(60), DiagMsg::Prune);
    }

    fn handle(&mut self, msg: DiagMsg, ctx: &mut Ctx<Self>) {
        let now = self.now(ctx);
        match msg {
            DiagMsg::Obs(o) => {
                for a in self.book.observe(now, wall_now(), o) {
                    match a {
                        Action::Arm { xuid, serial } => {
                            ctx.schedule_after(self.cfg.delay, DiagMsg::Fire { xuid, serial });
                        }
                        Action::Notice { xuid, msg } => {
                            if let Some(n) = &self.notice {
                                n(&xuid, &msg);
                            }
                        }
                        Action::ArmNotice { xuid, after_s } => {
                            ctx.schedule_after(
                                Duration::from_secs_f64(after_s.max(0.0)),
                                DiagMsg::FlushNotice(xuid),
                            );
                        }
                    }
                }
            }
            DiagMsg::Fire { xuid, serial } => {
                if let Some(l) = self.book.fire(now, &xuid, serial) {
                    let mut line = Line::new("blackbox");
                    line.fields = l.fields;
                    self.sink.line(&l.conn, line);
                }
            }
            DiagMsg::FlushNotice(xuid) => {
                if let (Some(msg), Some(n)) = (self.book.notice_flush(now, &xuid), &self.notice) {
                    n(&xuid, &msg);
                }
            }
            DiagMsg::Prune => {
                self.book.prune(now);
                ctx.schedule_after(Duration::from_secs(60), DiagMsg::Prune);
            }
        }
    }
}

/// The diagnostics' address. Cheap to clone; every call is a non-blocking `try_send` (a full mailbox drops and counts).
#[derive(Clone)]
pub struct DiagHandle {
    addr: Addr<DiagActor>,
    dropped: Arc<AtomicU64>,
    pub cfg: DiagCfg,
}

impl DiagHandle {
    /// Starts the actor (on the caller's runtime: its work is bookkeeping of microseconds) and hands the instance actors the
    /// handle through the registry (only instances made after this see it: install before the first link).
    pub fn install(
        cfg: DiagCfg,
        registry: &Registry,
        sink: Arc<dyn LineSink>,
        notice: Option<NoticeSend>,
    ) -> DiagHandle {
        let h = DiagHandle::start(cfg, sink, notice, Placement::Current);
        let _ = registry.diag.set(h.clone());
        h
    }

    pub fn start(
        cfg: DiagCfg,
        sink: Arc<dyn LineSink>,
        notice: Option<NoticeSend>,
        placement: Placement,
    ) -> DiagHandle {
        let actor = DiagActor {
            book: Book::new(cfg.book),
            cfg: cfg.clone(),
            sink,
            notice,
            base: None,
        };
        let (addr, _exit) = spawn(
            actor,
            MailboxOpts::new("diag", cfg.mailbox).placed(placement),
        );
        DiagHandle {
            addr,
            dropped: Arc::default(),
            cfg,
        }
    }

    fn obs(&self, o: Obs) {
        if self.addr.try_send(DiagMsg::Obs(o)).is_err() {
            self.dropped.fetch_add(1, Relaxed);
        }
    }

    /// Observations refused (mailbox full or the actor gone).
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Relaxed)
    }

    /// A link of a player closed (role [`ROLE_LOBBY`] / [`ROLE_BAP`] / [`ROLE_AH`]).
    pub fn link_closed(&self, xuid: Option<&str>, conn: &str, role: &'static str, why: &str) {
        if !self.cfg.book.blackbox {
            return;
        }
        self.obs(Obs::LinkClosed {
            xuid: xuid.map(str::to_ascii_uppercase),
            conn: conn.to_string(),
            role,
            why: why.to_string(),
        });
    }

    /// A BAP 0xAB client error report (frontier_connect ClientErrorReport).
    pub fn client_error(
        &self,
        xuid: &str,
        conn: &str,
        state: Option<u64>,
        reason: Option<u64>,
        activity: Option<u64>,
    ) {
        if !self.cfg.book.blackbox {
            return;
        }
        self.obs(Obs::ClientError {
            xuid: xuid.to_ascii_uppercase(),
            conn: conn.to_string(),
            state,
            reason,
            activity,
        });
    }

    /// A notice-link line of a player: only `where` replies are kept.
    pub fn notice_line(&self, xuid: &str, msg: &J) {
        if !self.cfg.book.blackbox || msg.get("reply").and_then(J::as_str) != Some("where") {
            return;
        }
        self.obs(Obs::Where {
            xuid: xuid.to_ascii_uppercase(),
            msg: msg.clone(),
        });
    }

    pub(crate) fn membership(&self, s: InstSnap) {
        self.obs(Obs::Membership(s));
    }

    pub(crate) fn event(&self, inst: u64, ev: InstEv) {
        if self.cfg.book.blackbox {
            self.obs(Obs::Event { inst, ev });
        }
    }

    pub(crate) fn transfer(&self, link: LinkId, block: TransferBlock) {
        if self.cfg.book.blackbox {
            self.obs(Obs::Transfer { link, block });
        }
    }

    pub(crate) fn ended(&self, inst: u64) {
        self.obs(Obs::Ended { inst });
    }

    /// The instance actor's sink with this tap in front (its log lines become instance events).
    pub(crate) fn tap(&self, inst: u64, inner: Arc<dyn LineSink>) -> Arc<dyn LineSink> {
        if !self.cfg.book.blackbox {
            return inner;
        }
        Arc::new(DiagSink {
            inner,
            diag: self.clone(),
            inst,
        })
    }
}

/// An instance actor's line sink: the lines go on unchanged; the ones that are instance events are also observed.
pub struct DiagSink {
    inner: Arc<dyn LineSink>,
    diag: DiagHandle,
    inst: u64,
}

impl LineSink for DiagSink {
    fn line(&self, conn: &str, line: Line) {
        if let Some(ev) = classify(&line) {
            self.diag.event(self.inst, ev);
        }
        self.inner.line(conn, line);
    }
}

/// `fireteam_instance` whats that are instance events (the rest, e.g. tod_held / snapshot_held, are per-link holds).
const FIRETEAM_WHATS: [&str; 8] = [
    "regroup_filter",
    "private_end",
    "ghost_rescue",
    "stale_end",
    "relaunch",
    "launch_lost",
    "lost_fireteam",
    "test_drop",
];

/// The instance's log lines that I7 lists as events: purge claims (`ah_leaver_purge`), regroups (`ah_mm_regroup`,
/// `regroup_notice`, fireteam_instance `regroup_filter`), private ends, ghost rescues (fireteam_instance), join-watchdog boots
/// (`join_watchdog` fired / left), supersedes. A cheap match on the note name first: ah_send / ah_client pass straight through.
pub fn classify(line: &Line) -> Option<InstEv> {
    let what: String = match line.note {
        "ah_leaver_purge" => "purge".into(),
        "ah_mm_regroup" => "regroup".into(),
        "regroup_notice" => "regroup_notice".into(),
        "ah_supersede" => "supersede".into(),
        "join_watchdog" => match line.get("what").and_then(J::as_str) {
            Some(w @ ("fired" | "left")) => format!("join_watchdog:{w}"),
            _ => return None,
        },
        "fireteam_instance" => match line.get("what").and_then(J::as_str) {
            Some(w) if FIRETEAM_WHATS.contains(&w) => w.to_string(),
            _ => return None,
        },
        _ => return None,
    };
    let int = |k: &str| line.get(k).and_then(J::as_i64);
    let member_index = int("member_index")
        .or_else(|| int("from_member"))
        .and_then(|i| u8::try_from(i).ok());
    let account_id = int("account_id");
    let reason = line
        .get("reason")
        .or_else(|| line.get("why"))
        .or_else(|| line.get("skipped"))
        .map(|v| match v {
            J::String(s) => s.clone(),
            o => o.to_string(),
        });
    let detail: Vec<String> = line
        .fields
        .iter()
        .filter(|(k, _)| {
            !matches!(
                *k,
                "hint" | "what" | "member_index" | "account_id" | "reason" | "why" | "skipped"
            )
        })
        .map(|(k, v)| match v {
            J::String(s) => format!("{k}={s}"),
            o => format!("{k}={o}"),
        })
        .collect();
    Some(InstEv {
        what,
        member_index,
        account_id,
        reason,
        detail: (!detail.is_empty()).then(|| detail.join(" ")),
    })
}

/// A chain published by the instance (ContentEvent::Chain): an instance event with its row and serial.
pub(crate) fn chain_event(ev: &WorldEvent) -> Option<InstEv> {
    let WorldEvent::Content(frontier_instance::ContentEvent::Chain {
        character_id,
        activity,
        seconds,
        noend,
        beat,
    }) = ev
    else {
        return None;
    };
    Some(InstEv {
        what: "chain".into(),
        member_index: None,
        account_id: None,
        reason: None,
        detail: Some(format!(
            "character_id={character_id} row={activity} seconds={seconds} noend={noend} beat={beat}"
        )),
    })
}

/// Whether a client message is a kind 21 that carries a transfer block.
pub(crate) fn is_transfer(msg: &frontier_instance::ClientMsg) -> bool {
    matches!(msg, frontier_instance::ClientMsg::Record(r) if matches!(r.get(REC_TRANSFER), Some(Record::Struct(_))))
}

/// The instance's members now, with what the registry knows of their links. `left`: the leaves since the last snapshot.
pub(crate) fn snapshot(
    inst: u64,
    host_id: u64,
    instance: &Instance,
    conn_of: &dyn Fn(LinkId) -> Option<String>,
    registry: &Registry,
    left: Vec<(i64, u8, LeaveReason)>,
) -> InstSnap {
    let view = instance.view();
    let members = view
        .members()
        .iter()
        .map(|m| MemberSnap {
            index: m.index,
            link: m.link,
            conn: conn_of(m.link).unwrap_or_default(),
            xuid: registry.xuid_of(m.link),
            account_id: m.identity.account_id,
            character_id: m.identity.character_id,
            machine: m.identity.machine.0,
        })
        .collect();
    let (key, row, scenario) = registry.diag_place(inst);
    InstSnap {
        inst,
        host_id,
        key,
        row,
        scenario,
        generation: view.generation(),
        members,
        left,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classify_picks_the_instance_events() {
        let l = Line::new("ah_leaver_purge")
            .f("member_index", 2)
            .f("count", 79)
            .f("purged_on", json!([0, 1]));
        let e = classify(&l).unwrap();
        assert_eq!(e.what, "purge");
        assert_eq!(e.member_index, Some(2));
        assert_eq!(e.detail.as_deref(), Some("count=79 purged_on=[0,1]"));
        let l = Line::new("fireteam_instance")
            .f("what", "ghost_rescue")
            .f("account_id", 7)
            .f("sent", true)
            .f("why", "refused")
            .f("hint", "long");
        let e = classify(&l).unwrap();
        assert_eq!(
            (
                e.what.as_str(),
                e.account_id,
                e.reason.as_deref(),
                e.detail.as_deref()
            ),
            ("ghost_rescue", Some(7), Some("refused"), Some("sent=true"))
        );
        assert!(classify(&Line::new("fireteam_instance").f("what", "tod_held")).is_none());
        assert_eq!(
            classify(&Line::new("join_watchdog").f("what", "fired"))
                .unwrap()
                .what,
            "join_watchdog:fired"
        );
        assert!(classify(&Line::new("join_watchdog").f("what", "watch")).is_none());
        assert!(classify(&Line::new("ah_send").f("step", "x")).is_none());
    }

    #[test]
    fn settings_default_on() {
        let c = DiagCfg::from_settings(&Map::new());
        assert!(c.book.blackbox && c.book.instance_notice);
        let m = json!({"xdr_diag": {"blackbox": false}})
            .as_object()
            .unwrap()
            .clone();
        let c = DiagCfg::from_settings(&m);
        assert!(!c.book.blackbox && c.book.instance_notice);
        assert_eq!(c.delay, Duration::from_secs(5));
    }
}
