//! instance_fireteam_x360's ST-8 `ghost_rescue` (X1e, NOTES_X1 X1-37; research/playtest/pt_20261024/NOTES_ST8.md; staging composes it:
//! server/layers/st8_stranger_guard.txt). The 1.00 client takes a member only when its session has a peer for it: a console the
//! PM-1 split placed into a LIVE instance (SHARED_JOINS) that a member then refuses (kind 13 release_peer_reservation for a machine
//! with no reservation, either way round) is relaunched once - a `chain <row>` on its own character, serial "st8:rescue:", whose
//! Lifetime 8 goes to its link only (BEACON_FT-9) - and that instance stays closed to its account's 0x06 for ghost_avoid_s (the
//! split's `avoided`). `_ghost_of`, `_rescue`, `_install_ghost_rescue`.
//!
//! ServerRE CX1 B1 (research/playtest/pt_20261030/DESIGN_RESILIENCE.md B1, NOTES_CX1_S2.md S2-1): a placement the split made through
//! a fireteam relation (`how` self / leader / session) is not rescued on the kind 13. The kind 13 opens a watch (`ghost_watch`
//! start); ghost_confirm_s later the console's own membership acknowledgement (kind 36) decides: acknowledged -> `ghost_watch` ok and
//! nothing else; still a member without one -> the rescue as before. "launching" placements (and ghost_confirm_s 0) keep the
//! immediate rescue. Why kind 36 and not a spawn incident: the refused consoles of the logs spawned a body in their own empty copy
//! (3 of 3), and they acknowledged no membership in the window; real joiners acknowledged within 29 s (102 of 102 that acknowledged).

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value as J};

use crate::service::InstKey;
use frontier_instance::LinkId;

pub const RESCUE_PREFIX: &str = "st8:rescue:";

/// xdr_fireteam_instance's ghost_* settings (DEFAULTS), only while ghost_rescue is on.
#[derive(Clone, Debug, PartialEq)]
pub struct GhostCfg {
    pub window_s: f64,
    pub chain_s: f64,
    pub avoid_s: f64,
    /// BEACON_FT-9's private end is on this host (the beacons with the fleet): else a rescue chain's Lifetime 8 would be shared
    pub private_end: bool,
    /// ServerRE CX1 B1: seconds a fireteam-relation placement is watched after its refusal before the rescue (`ghost_confirm_s`);
    /// 0 = the rescue at the refusal, as before
    pub confirm_s: f64,
}

/// ServerRE CX1 B1: `ghost_confirm_s` when the layer does not set it
pub const CONFIRM_S: f64 = 30.0;

impl GhostCfg {
    /// None unless instance_fireteam_x360.py is composed with `ghost_rescue` true.
    pub fn from_settings(s: &Map<String, J>, private_end: bool) -> Option<GhostCfg> {
        if !crate::share::handler_listed(s, "instance_fireteam_x360.py") {
            return None;
        }
        let raw = s.get("xdr_fireteam_instance")?.as_object()?;
        if !crate::settings::truthy(raw.get("ghost_rescue")) {
            return None;
        }
        let f = |k: &str, d: f64| match raw.get(k) {
            None => d,
            Some(v) => v.as_f64().unwrap_or(0.0),
        };
        Some(GhostCfg {
            window_s: f("ghost_window_s", 60.0),
            chain_s: match raw.get("ghost_chain_s").and_then(J::as_f64) {
                Some(v) if v != 0.0 => v,
                _ => 3.0,
            },
            avoid_s: f("ghost_avoid_s", 600.0),
            private_end,
            confirm_s: f("ghost_confirm_s", CONFIRM_S).max(0.0),
        })
    }
}

/// SHARED_JOINS' record: the split placed this link into a live instance.
#[derive(Clone, Debug, PartialEq)]
pub struct SharedJoin {
    pub t: f64,
    pub key: InstKey,
    pub account: i64,
    pub how: Option<String>,
}

/// ServerRE CX1 B1: an open watch on a refused fireteam-relation placement.
#[derive(Clone, Debug, PartialEq)]
pub struct Watch {
    /// the registry's instance id
    pub inst: u64,
    pub rec: SharedJoin,
    pub other_account: Option<i64>,
    /// the refusal (`kind 13 release_unknown from ...`)
    pub why: String,
    /// when the kind 13 came
    pub opened: f64,
}

/// SHARED_JOINS / RESCUED / the rescued links (`xdr_st8_rescued`), in the registry.
#[derive(Default, Debug)]
pub struct Ghosts {
    pub joins: HashMap<LinkId, SharedJoin>,
    pub rescued: HashMap<i64, f64>,
    pub done: HashSet<LinkId>,
    pub seq: u64,
    /// ServerRE CX1 B1: the open watches (placed link -> its watch)
    pub watches: HashMap<LinkId, Watch>,
    /// ServerRE CX1 B1: placed links a watch showed to be members (acknowledged): a later kind 13 opens no new watch
    pub confirmed: HashSet<LinkId>,
}

impl Ghosts {
    /// the split's placement into a live instance (the Python dropped records older than 600 s at each split)
    pub fn placed(&mut self, link: LinkId, j: SharedJoin) {
        let now = j.t;
        self.joins.retain(|_, r| now - r.t <= 600.0);
        // ServerRE CX1 B1: a watch whose instance ended (no confirm came) is dropped with the old records
        self.watches.retain(|_, w| now - w.opened <= 600.0);
        let joins = &self.joins;
        self.confirmed.retain(|l| joins.contains_key(l));
        self.joins.insert(link, j);
    }

    /// `_ghost_of`: (ghost, its record, the other side) for a kind 13 sent by `releaser` naming `target` (the member with that
    /// machine), in the instance `key`
    pub fn ghost_of(
        &self,
        cfg: &GhostCfg,
        key: &InstKey,
        releaser: LinkId,
        target: Option<LinkId>,
        now: f64,
    ) -> Option<(LinkId, SharedJoin, LinkId)> {
        let target = target?;
        for (ghost, other) in [(target, releaser), (releaser, target)] {
            if ghost == other {
                continue;
            }
            if let Some(r) = self.joins.get(&ghost) {
                if r.key == *key && now - r.t <= cfg.window_s {
                    return Some((ghost, r.clone(), other));
                }
            }
        }
        None
    }
}

/// What `_rescue` decided: the chain to queue (character, row, chain_s, serial) and the avoid entry, or nothing; and its log line.
#[derive(Debug, PartialEq)]
pub struct Rescue {
    pub avoid: Option<(i64, InstKey, f64)>,
    pub chain: Option<(i64, i64, f64, String)>,
    pub line: Option<J>,
    /// ServerRE CX1 B1: a watch was opened: confirm it this many seconds from now (the caller's timer)
    pub watch_s: Option<f64>,
}

impl Rescue {
    fn none(line: Option<J>) -> Rescue {
        Rescue {
            avoid: None,
            chain: None,
            line,
            watch_s: None,
        }
    }
}

/// ServerRE CX1 B1: does a refusal of this placement wait for the outcome? Fireteam relations do; "launching" (and an unknown `how`)
/// keep the immediate rescue, as does ghost_confirm_s 0.
pub fn watched(cfg: &GhostCfg, rec: &SharedJoin) -> bool {
    cfg.confirm_s > 0.0 && matches!(rec.how.as_deref(), Some("self" | "leader" | "session"))
}

/// ServerRE CX1 B1: the kind 13 of a watched placement: open the watch (once per link; a rescued link gets none).
#[allow(clippy::too_many_arguments)]
pub fn open_watch(
    g: &mut Ghosts,
    cfg: &GhostCfg,
    inst: u64,
    ghost: LinkId,
    rec: &SharedJoin,
    other_account: Option<i64>,
    why: &str,
    now: f64,
) -> Rescue {
    if g.done.contains(&ghost) || g.watches.contains_key(&ghost) || g.confirmed.contains(&ghost) {
        return Rescue::none(None);
    }
    g.watches.insert(
        ghost,
        Watch {
            inst,
            rec: rec.clone(),
            other_account,
            why: why.to_string(),
            opened: now,
        },
    );
    let mut r = Rescue::none(Some(
        json!({"what": "ghost_watch", "state": "start", "account_id": rec.account, "key": rec.key.to_json(), "how": rec.how,
               "refused_by": other_account, "placed_s_ago": ((now - rec.t) * 100.0).round() / 100.0, "confirm_s": cfg.confirm_s,
               "why": why,
               "hint": "CX1 B1: a fireteam-relation placement is not rescued on the kind 13: its own membership acknowledgement decides at confirm_s"}),
    ));
    r.watch_s = Some(cfg.confirm_s);
    r
}

/// What the watched console showed at confirm_s (the instance's view of its link).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// no longer a member of the instance
    Gone,
    /// a member that never acknowledged a membership
    NoAck,
    /// a member that acknowledged this generation (kind 36)
    Acked(u32),
}

/// ServerRE CX1 B1: the watch's end. Gone / acknowledged -> one `ghost_watch` line; a member without an acknowledgement -> the
/// rescue (why "no membership acknowledgement N s after a refused placement"). None: no watch on this link.
#[allow(clippy::too_many_arguments)]
pub fn confirm(
    g: &mut Ghosts,
    cfg: &GhostCfg,
    ghost: LinkId,
    outcome: Outcome,
    character: Option<i64>,
    row_of_link: Option<i64>,
    now: f64,
) -> Option<Rescue> {
    let w = g.watches.remove(&ghost)?;
    let after = ((now - w.opened) * 10.0).round() / 10.0;
    let base = |state: &str| {
        json!({"what": "ghost_watch", "state": state, "account_id": w.rec.account, "key": w.rec.key.to_json(), "how": w.rec.how,
               "refused_by": w.other_account, "after_s": after})
    };
    match outcome {
        Outcome::Gone => {
            let mut l = base("gone");
            l["why"] = json!("left the instance before confirm_s: nothing to rescue");
            Some(Rescue::none(Some(l)))
        }
        Outcome::Acked(gen) => {
            g.confirmed.insert(ghost);
            let mut l = base("ok");
            l["acked_generation"] = json!(gen);
            l["why"] =
                json!("the console acknowledged its membership: a member, not a ghost (no rescue)");
            Some(Rescue::none(Some(l)))
        }
        Outcome::NoAck => {
            let why = format!(
                "no membership acknowledgement {:.0} s after a refused placement ({})",
                now - w.opened,
                w.why
            );
            Some(rescue(
                g,
                cfg,
                ghost,
                &w.rec,
                w.other_account,
                character,
                row_of_link,
                &why,
                now,
            ))
        }
    }
}

/// `_rescue(ghost, rec, other, why)`
#[allow(clippy::too_many_arguments)]
pub fn rescue(
    g: &mut Ghosts,
    cfg: &GhostCfg,
    ghost: LinkId,
    rec: &SharedJoin,
    other_account: Option<i64>,
    character: Option<i64>,
    row_of_link: Option<i64>,
    why: &str,
    now: f64,
) -> Rescue {
    let mut out = Rescue::none(None);
    let aid = rec.account;
    if g.done.contains(&ghost) {
        return out;
    }
    if let Some(t) = g.rescued.get(&aid) {
        if now - t < cfg.avoid_s {
            out.line = Some(
                json!({"what": "ghost_rescue", "account_id": aid, "key": rec.key.to_json(), "sent": false,
                                   "why": format!("rescued {:.0} s ago", now - t)}),
            );
            return out;
        }
    }
    g.done.insert(ghost);
    out.avoid = Some((aid, rec.key.clone(), now + cfg.avoid_s));
    let row = match &rec.key {
        InstKey::Activity { index, .. } => Some(i64::from(*index)),
        _ => row_of_link,
    };
    let (Some(row), Some(cid), true) = (row, character, cfg.private_end) else {
        let why = if row.is_none() || character.is_none() {
            "no row / character"
        } else {
            "private_chain_end is not installed (a shared Lifetime 8 would end the activity for every member): the instance is only closed to it"
        };
        out.line = Some(
            json!({"what": "ghost_rescue", "account_id": aid, "key": rec.key.to_json(), "sent": false,
                               "avoid_s": cfg.avoid_s, "why": why}),
        );
        return out;
    };
    g.rescued.insert(aid, now);
    g.seq += 1;
    let serial = format!("{RESCUE_PREFIX}{row}:{}", g.seq);
    out.chain = Some((cid, row, cfg.chain_s, serial.clone()));
    out.line = Some(
        json!({"what": "ghost_rescue", "account_id": aid, "character_id": cid, "key": rec.key.to_json(), "row": row,
                           "serial": serial, "sent": true, "why": why, "how": rec.how, "refused_by": other_account,
                           "placed_s_ago": ((now - rec.t) * 100.0).round() / 100.0, "avoid_s": cfg.avoid_s,
                           "hint": "ST-8: the split's placement was refused by the console (no session peer): relaunched once, this instance closed to it"}),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> InstKey {
        InstKey::Activity {
            index: 0,
            variant: None,
            map: None,
            n: 0,
        }
    }

    #[test]
    fn once_per_avoid_window_and_only_split_placements() {
        let cfg = GhostCfg {
            window_s: 60.0,
            chain_s: 3.0,
            avoid_s: 600.0,
            private_end: true,
            confirm_s: 0.0,
        };
        let mut g = Ghosts::default();
        g.placed(
            LinkId(2),
            SharedJoin {
                t: 100.0,
                key: key(),
                account: 22,
                how: Some("family7".into()),
            },
        );
        // the host refuses the placed console (kind 13 from link 1 naming link 2's machine)
        let (ghost, rec, other) = g
            .ghost_of(&cfg, &key(), LinkId(1), Some(LinkId(2)), 110.0)
            .unwrap();
        assert_eq!((ghost, other), (LinkId(2), LinkId(1)));
        // ... the placed console refuses a member (kind 13 from link 2): the same ghost
        assert_eq!(
            g.ghost_of(&cfg, &key(), LinkId(2), Some(LinkId(1)), 110.0)
                .unwrap()
                .0,
            LinkId(2)
        );
        // too late, a link the split did not place
        assert!(g
            .ghost_of(&cfg, &key(), LinkId(1), Some(LinkId(2)), 161.0)
            .is_none());
        assert!(g
            .ghost_of(&cfg, &key(), LinkId(1), Some(LinkId(3)), 110.0)
            .is_none());
        let r = rescue(
            &mut g,
            &cfg,
            ghost,
            &rec,
            Some(11),
            Some(221),
            None,
            "x",
            110.0,
        );
        assert_eq!(r.chain, Some((221, 0, 3.0, "st8:rescue:0:1".to_string())));
        assert_eq!(r.avoid.as_ref().map(|a| a.2), Some(710.0));
        // once per link; a second link of the account within avoid_s: refused with the line
        assert_eq!(
            rescue(
                &mut g,
                &cfg,
                ghost,
                &rec,
                Some(11),
                Some(221),
                None,
                "x",
                111.0
            )
            .line,
            None
        );
        let r = rescue(
            &mut g,
            &cfg,
            LinkId(9),
            &rec,
            Some(11),
            Some(221),
            None,
            "x",
            120.0,
        );
        assert!(r.chain.is_none() && r.line.unwrap()["why"] == json!("rescued 10 s ago"));
        // no private end: only closed
        let mut g2 = Ghosts::default();
        let r = rescue(
            &mut g2,
            &GhostCfg {
                private_end: false,
                ..cfg.clone()
            },
            LinkId(5),
            &rec,
            None,
            Some(1),
            None,
            "x",
            0.0,
        );
        assert!(r.chain.is_none() && r.avoid.is_some());
    }

    fn cfg30() -> GhostCfg {
        GhostCfg {
            window_s: 60.0,
            chain_s: 3.0,
            avoid_s: 600.0,
            private_end: true,
            confirm_s: 30.0,
        }
    }

    fn rec(how: &str) -> SharedJoin {
        SharedJoin {
            t: 100.0,
            key: key(),
            account: 22,
            how: Some(how.into()),
        }
    }

    /// CX1 B1: fireteam relations wait for the outcome; "launching", an unknown how and confirm_s 0 keep the immediate rescue
    #[test]
    fn only_fireteam_relations_are_watched() {
        let c = cfg30();
        for how in ["self", "leader", "session"] {
            assert!(watched(&c, &rec(how)), "{how}");
        }
        assert!(!watched(&c, &rec("launching")));
        assert!(!watched(
            &c,
            &SharedJoin {
                how: None,
                ..rec("x")
            }
        ));
        assert!(!watched(
            &GhostCfg {
                confirm_s: 0.0,
                ..c
            },
            &rec("leader")
        ));
        let s: Map<String, J> = serde_json::from_value(json!({
            "xdr_handlers_early": ["instance_fireteam_x360.py"],
            "xdr_fireteam_instance": {"ghost_rescue": true}}))
        .unwrap();
        assert_eq!(
            GhostCfg::from_settings(&s, true).unwrap().confirm_s,
            CONFIRM_S
        );
        let s: Map<String, J> = serde_json::from_value(json!({
            "xdr_handlers_early": ["instance_fireteam_x360.py"],
            "xdr_fireteam_instance": {"ghost_rescue": true, "ghost_confirm_s": 0}}))
        .unwrap();
        assert_eq!(GhostCfg::from_settings(&s, true).unwrap().confirm_s, 0.0);
    }

    /// CX1 B1: the watch's three ends: acknowledged (no rescue), no acknowledgement (the rescue), gone (nothing)
    #[test]
    fn a_watch_ends_on_the_consoles_acknowledgement() {
        let c = cfg30();
        // acknowledged: ok, no chain, no avoid; the link can still be rescued later by nothing (the watch is gone)
        let mut g = Ghosts::default();
        g.placed(LinkId(2), rec("leader"));
        let r = open_watch(
            &mut g,
            &c,
            7,
            LinkId(2),
            &rec("leader"),
            Some(11),
            "kind 13",
            100.2,
        );
        assert_eq!(r.watch_s, Some(30.0));
        assert!(r.chain.is_none() && r.avoid.is_none());
        assert_eq!(r.line.as_ref().unwrap()["what"], json!("ghost_watch"));
        assert_eq!(r.line.as_ref().unwrap()["state"], json!("start"));
        // a second kind 13 while watched: no second watch, no line
        let r2 = open_watch(
            &mut g,
            &c,
            7,
            LinkId(2),
            &rec("leader"),
            Some(11),
            "kind 13",
            101.0,
        );
        assert_eq!(r2, Rescue::none(None));
        let r = confirm(
            &mut g,
            &c,
            LinkId(2),
            Outcome::Acked(5),
            Some(221),
            None,
            130.2,
        )
        .unwrap();
        assert!(r.chain.is_none() && r.avoid.is_none());
        let l = r.line.unwrap();
        assert_eq!(
            (l["state"].clone(), l["acked_generation"].clone()),
            (json!("ok"), json!(5))
        );
        assert!(
            confirm(
                &mut g,
                &c,
                LinkId(2),
                Outcome::NoAck,
                Some(221),
                None,
                131.0
            )
            .is_none(),
            "one end per watch"
        );
        // a later kind 13 naming the confirmed member: no new watch
        assert_eq!(
            open_watch(
                &mut g,
                &c,
                7,
                LinkId(2),
                &rec("leader"),
                Some(11),
                "kind 13",
                140.0
            ),
            Rescue::none(None)
        );
        // no acknowledgement: today's rescue, why names the watch
        let mut g = Ghosts::default();
        open_watch(
            &mut g,
            &c,
            7,
            LinkId(3),
            &rec("session"),
            Some(11),
            "kind 13 release_unknown from a member",
            100.2,
        );
        let r = confirm(
            &mut g,
            &c,
            LinkId(3),
            Outcome::NoAck,
            Some(221),
            None,
            130.2,
        )
        .unwrap();
        assert_eq!(r.chain, Some((221, 0, 3.0, "st8:rescue:0:1".to_string())));
        assert_eq!(r.avoid.as_ref().map(|a| a.2), Some(730.2));
        let l = r.line.unwrap();
        assert_eq!(l["what"], json!("ghost_rescue"));
        assert!(
            l["why"]
                .as_str()
                .unwrap()
                .starts_with("no membership acknowledgement 30 s after a refused placement"),
            "{l}"
        );
        // after a rescue no new watch opens for that link
        assert_eq!(
            open_watch(&mut g, &c, 7, LinkId(3), &rec("session"), None, "x", 140.0),
            Rescue::none(None)
        );
        // gone: a line, nothing else
        let mut g = Ghosts::default();
        open_watch(&mut g, &c, 7, LinkId(4), &rec("self"), None, "x", 100.0);
        let r = confirm(&mut g, &c, LinkId(4), Outcome::Gone, Some(221), None, 130.0).unwrap();
        assert!(r.chain.is_none() && r.avoid.is_none());
        assert_eq!(r.line.unwrap()["state"], json!("gone"));
    }
}
