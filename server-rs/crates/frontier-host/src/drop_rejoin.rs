//! XeniaDestiny handlers/drop_rejoin_x360.py (ST-8 parts C / D, CB1 r33_avoid; X1, wave 3): a console that DROPPED out of an
//! instance can come back.
//!
//! Ported: `on_leave` (a leave "connection closed" / "silent" from an instance that still has members, its matchmaking host = the
//! lowest member index; recorded only when the player's gateway link closed within window_s of it: `_gw_closed_near` / `_decide`,
//! evaluated when the later of the two arrives instead of the Python's timer), mode "avoid" (`mark` into the shared avoid table)
//! and "reserve" (`reserve_dropped` when a lobby find hands the player the old host's older session: the reservation the host's spent
//! kind 12 would have made, made here AS that kind 12 from the host's link - the core's R216 path; then `_reserve_check` after
//! reserve_check_s: joined -> forgotten, else the avoid fallback), `on_find` / `_remember_find` and `on_client_error` (reason 33).
//! Left out: `_on_claim` (a family-7 claim on a member of the old instance: the WorldServer's subscribe, X2's side - a REQUEST), the
//! Python's per-reservation membership on the host's link only (the core's kind-12 path pushes its own membership).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use frontier_connect::lobby::directory::MatchSession;
use frontier_instance::{ClientMsg, JoinIdentity, LeaveReason};
use frontier_shell::avoid::AvoidTable;
use serde_json::{Map, Value as J};

use crate::adapter::{hex, host_hex, Line};
use crate::service::{Left, Registry};
use crate::share::handler_listed;
use crate::sink::LineSink;

const NOTE: &str = "drop_rejoin";
/// error.starting_private_activity_instance_timed_out_creating_client (CLOUDBERRY / rabbit)
pub const REASON_TIMED_OUT_CREATING_CLIENT: u64 = 33;

#[derive(Debug, Clone)]
pub struct DrCfg {
    pub reserve: bool,
    pub avoid_s: f64,
    pub window_s: f64,
    pub reserve_check_s: f64,
    pub drop_max_age_s: f64,
    pub r33_avoid: bool,
    pub r33_window_s: f64,
}

impl DrCfg {
    /// `config`: None unless the module is composed and xdr_drop_rejoin.enabled.
    pub fn from_settings(s: &Map<String, J>) -> Option<DrCfg> {
        let c = s.get("xdr_drop_rejoin")?.as_object()?;
        if !handler_listed(s, "drop_rejoin_x360.py") || !c.get("enabled").is_some_and(truthy) {
            return None;
        }
        let f = |k: &str, d: f64| c.get(k).and_then(J::as_f64).unwrap_or(d);
        Some(DrCfg {
            reserve: c.get("mode").and_then(J::as_str) == Some("reserve"),
            avoid_s: f("avoid_s", 43200.0),
            window_s: f("window_s", 20.0),
            reserve_check_s: f("reserve_check_s", 40.0),
            drop_max_age_s: f("drop_max_age_s", 43200.0),
            r33_avoid: c.get("r33_avoid").is_some_and(truthy),
            r33_window_s: f("r33_window_s", 30.0),
        })
    }
}

fn truthy(v: &J) -> bool {
    match v {
        J::Bool(b) => *b,
        J::Null => false,
        J::Number(n) => n.as_f64().unwrap_or(0.0) != 0.0,
        J::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn now_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// A drop (`rec`).
#[derive(Debug, Clone)]
pub struct Drop {
    pub t: f64,
    pub host_id: u64,
    /// the matchmaking host's gateway XUID
    pub host: String,
    pub machine: [u8; 8],
    pub identity: [u8; 0x28],
}

#[derive(Default)]
struct State {
    gw_closed: HashMap<String, f64>,
    /// drops waiting for the gateway close (the Python's window_s timer)
    waiting: HashMap<String, Drop>,
    drops: HashMap<String, Drop>,
    last_reserve: HashMap<String, f64>,
    /// r33: player -> (find time, owner -> newest session time handed out)
    finds: HashMap<String, (f64, HashMap<String, f64>)>,
    /// reservations to check: (due, player, drop)
    checks: Vec<(f64, String, Drop)>,
}

pub struct DropRejoin {
    pub cfg: DrCfg,
    avoid: AvoidTable,
    registry: Arc<Registry>,
    sink: Arc<dyn LineSink>,
    st: Mutex<State>,
}

impl DropRejoin {
    /// Built when the setting is on; registers itself as a leave listener of the registry.
    pub fn install(
        settings: &Map<String, J>,
        registry: Arc<Registry>,
        avoid: AvoidTable,
        sink: Arc<dyn LineSink>,
    ) -> Option<Arc<DropRejoin>> {
        let cfg = DrCfg::from_settings(settings)?;
        let me = Arc::new(DropRejoin {
            cfg,
            avoid,
            registry: registry.clone(),
            sink,
            st: Mutex::new(State::default()),
        });
        let weak = Arc::downgrade(&me);
        registry.add_leave_listener(Arc::new(move |l: &Left| {
            if let Some(d) = weak.upgrade() {
                d.on_leave(l, now_s());
            }
        }));
        me.log(Line::new(NOTE).f("installed", true));
        Some(me)
    }

    fn log(&self, line: Line) {
        self.sink.line("drop_rejoin", line);
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        f(&mut g)
    }

    /// worldserver.Engine.on_close of a gateway link (the player's whole console when it comes with an activity-host drop).
    pub fn gateway_closed(&self, xuid: &str, now: f64) {
        let player = xuid.to_uppercase();
        let waiting = self.with(|s| {
            s.gw_closed.insert(player.clone(), now);
            s.waiting.remove(&player)
        });
        if let Some(rec) = waiting {
            if (now - rec.t).abs() <= self.cfg.window_s {
                self.decide(&player, rec, now);
            } else {
                self.kept(&player, &rec);
            }
        }
    }

    /// LEAVE_LISTENERS `on_leave`.
    pub fn on_leave(&self, l: &Left, now: f64) {
        if !matches!(l.reason, LeaveReason::Closed | LeaveReason::Silent { .. }) {
            return;
        }
        let (Some(player), Some(machine), Some(identity)) = (&l.xuid, l.machine, l.identity) else {
            return;
        };
        let Some((_, Some(host), _)) = l.remaining.iter().min_by_key(|m| m.0) else {
            return;
        };
        if host == player {
            return;
        }
        let rec = Drop {
            t: now,
            host_id: l.host_id,
            host: host.clone(),
            machine,
            identity,
        };
        let near = self.with(|s| {
            s.gw_closed
                .get(player)
                .is_some_and(|t| (t - now).abs() <= self.cfg.window_s)
        });
        if near {
            self.decide(player, rec, now);
        } else {
            self.with(|s| {
                s.waiting.insert(player.clone(), rec);
            });
        }
    }

    fn kept(&self, player: &str, rec: &Drop) {
        self.log(
            Line::new(NOTE)
                .f("what", "kept")
                .f("player", player)
                .f("host", rec.host.clone())
                .f("host_id", host_hex(rec.host_id))
                .f("hint", "ST-8 C: the activity-host link went, the gateway link did not (one link, not a console drop): nothing recorded"),
        );
    }

    fn decide(&self, player: &str, rec: Drop, now: f64) {
        self.with(|s| {
            s.drops.insert(player.to_string(), rec.clone());
        });
        if !self.cfg.reserve {
            let e = self
                .avoid
                .mark(player, &rec.host, rec.t, self.cfg.avoid_s, now, NOTE);
            self.log(
                Line::new(NOTE)
                    .f("what", "avoid")
                    .f("player", player)
                    .f("host", rec.host.clone())
                    .f("host_id", host_hex(rec.host_id))
                    .f("until_s", (e.until - now).round()),
            );
        } else {
            self.log(
                Line::new(NOTE)
                    .f("what", "drop_recorded")
                    .f("player", player)
                    .f("host", rec.host.clone())
                    .f("host_id", host_hex(rec.host_id))
                    .f("machine", hex(&rec.machine)),
            );
        }
    }

    fn drop_of(&self, player: &str, now: f64) -> Option<Drop> {
        self.with(|s| {
            s.drops
                .get(player)
                .filter(|r| now - r.t <= self.cfg.drop_max_age_s)
                .cloned()
        })
    }

    /// `reserve_dropped` -> "reserved" or why not.
    pub fn reserve_dropped(&self, player: &str, trigger: &str, now: f64) -> &'static str {
        if !self.cfg.reserve {
            return "mode";
        }
        let Some(rec) = self.drop_of(player, now) else {
            return "no_drop";
        };
        if self.with(|s| now - s.last_reserve.get(player).copied().unwrap_or(0.0) < 10.0) {
            return "recent";
        }
        let Some(leader) = self.registry.member_by_xuid(rec.host_id, &rec.host) else {
            self.log(
                Line::new(NOTE)
                    .f("what", "reserve_skipped")
                    .f("player", player)
                    .f("trigger", trigger)
                    .f(
                        "why",
                        "the instance or its host is gone (a new instance needs nothing)",
                    ),
            );
            self.with(|s| s.drops.remove(player));
            return "host_gone";
        };
        if self.registry.has_machine(rec.host_id, &rec.machine) {
            return "member";
        }
        let msg = ClientMsg::ReservePeers {
            identities: vec![JoinIdentity::from_image(&rec.identity)],
        };
        let sent = self.registry.synthetic(
            rec.host_id,
            leader,
            msg,
            "drop_rejoin: the host's spent kind 12 for a dropped console",
        );
        self.with(|s| {
            s.last_reserve.insert(player.to_string(), now);
            s.checks.push((
                now + self.cfg.reserve_check_s,
                player.to_string(),
                rec.clone(),
            ));
        });
        self.log(
            Line::new(NOTE)
                .f("what", "reserved")
                .f("player", player)
                .f("trigger", trigger)
                .f("host", rec.host.clone())
                .f("host_id", host_hex(rec.host_id))
                .f("machine", hex(&rec.machine))
                .f("membership_queued", sent)
                .f("drop_age_s", ((now - rec.t) * 10.0).round() / 10.0),
        );
        "reserved"
    }

    /// `_reserve_check` for every check that is due (called from the find / error paths and [`DropRejoin::tick`]).
    pub fn tick(&self, now: f64) {
        let due: Vec<(f64, String, Drop)> = self.with(|s| {
            let (d, keep): (Vec<_>, Vec<_>) = s.checks.drain(..).partition(|c| c.0 <= now);
            s.checks = keep;
            d
        });
        for (_, player, rec) in due {
            if self.registry.has_machine(rec.host_id, &rec.machine) {
                self.with(|s| s.drops.remove(&player));
                self.log(
                    Line::new(NOTE)
                        .f("what", "rejoined")
                        .f("player", player)
                        .f("host", rec.host.clone()),
                );
                continue;
            }
            let e = self
                .avoid
                .mark(&player, &rec.host, rec.t, self.cfg.avoid_s, now, NOTE);
            self.log(
                Line::new(NOTE)
                    .f("what", "avoid")
                    .f("player", player)
                    .f("host", rec.host.clone())
                    .f("why", "the reservation was not claimed")
                    .f("until_s", (e.until - now).round()),
            );
        }
    }

    /// lobby_x360's hook `on_find`: `searcher`'s find was answered with `found`.
    pub fn on_find(&self, searcher: &str, found: &[MatchSession], now: f64) {
        self.tick(now);
        let player = searcher.to_uppercase();
        if self.cfg.r33_avoid {
            let mut by_owner: HashMap<String, f64> = HashMap::new();
            for e in found {
                if let Some(o) = e.owner.as_ref().map(|o| o.to_uppercase()) {
                    if o != player {
                        let t = by_owner.entry(o).or_insert(e.t);
                        *t = t.max(e.t);
                    }
                }
            }
            if !by_owner.is_empty() {
                self.with(|s| {
                    s.finds.insert(player.clone(), (now, by_owner));
                });
            }
        }
        let Some(rec) = self.drop_of(&player, now) else {
            return;
        };
        if found.iter().any(|e| {
            e.owner
                .as_ref()
                .is_some_and(|o| o.eq_ignore_ascii_case(&rec.host))
                && e.t < rec.t
        }) {
            self.reserve_dropped(
                &player,
                "lobby find answered with the old host's session",
                now,
            );
        }
    }

    /// `_on_claim` (X2's world event "family7_claim" {player, root}: drop_rejoin's on_subscribe wrapper): a family-7 subscribe (Join
    /// Fireteam) by a dropped console on an account that is a live member of its old instance -> the reservation.
    pub fn on_claim(&self, player: &str, root: i64, now: f64) -> Option<&'static str> {
        let player = player.to_uppercase();
        let d = self.drop_of(&player, now)?;
        let member = self
            .registry
            .facts_of_xuid(&d.host)
            .filter(|f| f.host_id == d.host_id)
            .is_some_and(|f| f.members.iter().any(|m| m.account_id == Some(root)));
        member.then(|| {
            self.reserve_dropped(
                &player,
                "Join Fireteam (family 7) on a member of the old instance",
                now,
            )
        })
    }

    /// bap_x360 CLIENT_ERROR_HOOKS `on_client_error`: reason 33 within r33_window_s of a find -> avoid what it handed out.
    pub fn on_client_error(&self, xuid: &str, reason: Option<u64>, now: f64) {
        self.tick(now);
        if !self.cfg.r33_avoid || reason != Some(REASON_TIMED_OUT_CREATING_CLIENT) {
            return;
        }
        let player = xuid.to_uppercase();
        let f = self.with(|s| s.finds.remove(&player));
        let Some((t, by_owner)) = f.filter(|(t, _)| now - t <= self.cfg.r33_window_s) else {
            self.log(Line::new(NOTE).f("what", "r33_no_find").f("player", player));
            return;
        };
        let mut owners: Vec<_> = by_owner.into_iter().collect();
        owners.sort_by(|a, b| a.0.cmp(&b.0));
        for (host, before) in owners {
            let e = self
                .avoid
                .mark(&player, &host, before, self.cfg.avoid_s, now, NOTE);
            self.log(
                Line::new(NOTE)
                    .f("what", "avoid")
                    .f("player", player.clone())
                    .f("host", host)
                    .f("why", "reason 33 after a find (timed out creating client)")
                    .f("find_age_s", ((now - t) * 10.0).round() / 10.0)
                    .f("until_s", (e.until - now).round()),
            );
        }
    }
}
