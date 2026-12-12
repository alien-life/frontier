//! Y6: instance_x360's PT5-E2 walk-in retirement (XeniaDestiny/server/handlers/instance_x360.py `_retired`, `_portal_beat`,
//! `_gate_portal`, `_gate_due_portal`; the fact is instance_beacon_x360's `retired` / `gateway_covered`). A console that takes
//! beacons (the "prompt" cap) has no walk-in gateway: the patrol's portal beats (`cosmo_portal_<area>` in sandbox_roam.json
//! cosmo_patrols_1#cosmo: array bubble 0, crota 10, rasputin 15, and the tutorial overlay's hangar 13) neither match an entering
//! event nor stay queued for it. The beacon is its only way in (the user's rule, PT5-E2 / PT7).
//!
//! * [`match_gate`] (`_gate_portal`, the `_script_match` wrapper): a portal beat's "on" names a bubble, the event is a bubble /
//!   spawn in that bubble, and the gateway is retired for the event's link -> no match (logged once per member and beat).
//! * [`due_gate`] (`_gate_due_portal`, the `_beat_tick` wrapper): a due portal beat whose member (the queued item's source) has the
//!   gateway of its first bubble "on" retired (no bubble "on": the console's retirement alone) -> taken out of the queue.
//!
//! * [`leave_gate`] (PT7 `_gate_leave`, inside both wrappers): an area scenario's own way back to the patrol (`cosmo_leave` /
//!   `cosmo_exit_on_boss`, tools/cosmo_build.py) for a console that leaves that area only by its exit beacon (`exit_beacon_only`:
//!   retired and the area's exit spot measured) neither matches nor fires. Staging: the Last Array's `cosmo_leave` (bubble 6 of
//!   act_cosmo_m4_dome_c@cosmo; exit_on_boss is off on staging, so the `cosmo_exit_on_boss` beats stay disabled anyway).
//!
//! The beacon layer (frontier-host beacon/feature.rs) raises [`crate::bus::WalkIn`] per member; the script keeps the newest per link.
//! No fact for a link = the walk-in gateways stand (the Python's `walk_in_retired` None: no beacon layer composed).
//!
//! Not ported (STAGING_EXCEPTIONS E8): the walk-in half for consoles WITHOUT the prompt cap - the cooling gate after an exact return,
//! the PT4-C position watch (`_track_decide`), the armed / back HUD lines. Such a console keeps the plain portal beat (with X5's
//! portal_guard level / ladder / stay_bubble rules).

use std::collections::{BTreeMap, BTreeSet};

use frontier_instance::{LinkId, LogNote};

use crate::bus::WalkIn;

pub const WHY: &str = "PT5-E2: this console takes beacons; the walk-in gateway is retired for it";
pub const WHY_LEAVE: &str = "PT7: this console leaves the area by its exit beacon only";
/// PT7 LEAVE_BEATS: the area scenarios' own ways back to the patrol
pub const LEAVE_BEATS: [&str; 2] = ["cosmo_leave", "cosmo_exit_on_boss"];
pub const WHY_ARRIVE: &str =
    "FIX-LA: this console leaves the area by its exit beacon only; its own link orders its arrival at the leave beacon";
/// FIX-LA ARRIVE_BEATS: the area scenarios' own move out of the launch bubble (sandbox_roam.json `<scenario>@cosmo` beats[0]: 14 s
/// after the launch bubble, a transfer to the area's bubble, "self" = only the link that fired it, once per instance)
pub const ARRIVE_BEATS: [&str; 1] = ["cosmo_arrive"];

/// instance_x360 `base_name`: a variant section named in `own_sections` keeps its suffix; else the part before '@' and '#'.
pub fn base_name(scenario: &str, own: &BTreeSet<String>) -> String {
    if scenario.contains('@') && own.contains(scenario) {
        return scenario.to_string();
    }
    let s = scenario.split('@').next().unwrap_or(scenario);
    s.split('#').next().unwrap_or(s).to_string()
}

/// `_portal_beat`: the patrol's walk-in portal beat by its own name (the part after the last ':'), not the scenario part
/// (`sandbox:cosmo_portal_2@cosmo:9` is Crota's bubble-9 placement, not a portal).
pub fn portal_beat(name: &str) -> bool {
    name.rsplit(':')
        .next()
        .unwrap_or("")
        .starts_with("cosmo_portal_")
}

/// instance_beacon_x360 PT6-A2 LAIR_BEAT: the patrol's Rocketyard trigger beat (`sandbox:cosmo_patrols_1:lair_entry`, bubble 20,
/// chains row 234 = the Devils' Lair).
pub const LAIR_BEAT: &str = "lair_entry";
pub const WHY_LAIR: &str =
    "PT6-A2: this console takes beacons; the Rocketyard trigger does not start the Devils' Lair (use its beacon)";

/// `_lair_beat`: the beat itself or a scenario's `...:lair_entry`.
pub fn lair_beat(name: &str) -> bool {
    name == LAIR_BEAT || name.ends_with(&format!(":{LAIR_BEAT}"))
}

/// The members' walk-in facts.
#[derive(Clone, Debug, Default)]
pub struct WalkIns {
    by_link: BTreeMap<LinkId, WalkIn>,
    /// `xdr_return_gated`: (member, beat) match refusals already logged
    logged: BTreeSet<(LinkId, String)>,
    /// PT7: (member, beat, "match" / "due") leave refusals already logged
    leave_logged: BTreeSet<(LinkId, String, &'static str)>,
    /// PT6-A2 `xdr_beacon_gated`: (member, beat) Lair-gate lines already logged (match and due share it)
    lair_logged: BTreeSet<(LinkId, String)>,
}

impl WalkIns {
    pub fn set(&mut self, w: &WalkIn) {
        self.by_link.insert(w.link, w.clone());
    }

    pub fn gone(&mut self, link: LinkId) {
        self.by_link.remove(&link);
        self.logged.retain(|(l, _)| *l != link);
        self.leave_logged.retain(|(l, _, _)| *l != link);
        self.lair_logged.retain(|(l, _)| *l != link);
    }

    /// PT6-A2 `_gate_lair_match` / `_gate_due_lair`: the Rocketyard trigger beat for a console with the prompt cap (`retired`
    /// without a gateway) -> Some(the `instance_beacon_gated` line, or None when already logged for this member and beat): the
    /// match is dropped / the due beat taken out of the queue, so no chain to the Lair starts. `when` = "match" / "due". The
    /// script asks at "match" only once the trigger's own incident test passed (`_would_match_lair`: bubble, match, data, slot).
    pub fn lair_gate(
        &mut self,
        beat_name: &str,
        link: Option<LinkId>,
        when: &'static str,
        character_id: Option<i64>,
    ) -> Option<Option<LogNote>> {
        if !lair_beat(beat_name) || !self.retired(link, None) {
            return None;
        }
        let first = self
            .lair_logged
            .insert((link.unwrap_or(LinkId(0)), beat_name.to_string()));
        Some(first.then(|| {
            let mut n = LogNote::new("instance_beacon_gated")
                .s("beat", beat_name)
                .s("kind", "incident")
                .s("when", when)
                .s("why", WHY_LAIR);
            if let Some(c) = character_id {
                n = n.i("character_id", c);
            }
            if let Some(l) = link {
                n = n.at(l);
            }
            n
        }))
    }

    /// PT7 `_gate_leave`: a `cosmo_leave` / `cosmo_exit_on_boss` beat (`sandbox:<scenario>:<beat>`) of an area this member leaves
    /// by its exit beacon only. -> Some(line or None when already logged) when gated. `when` = "match" / "due".
    pub fn leave_gate(
        &mut self,
        beat_name: &str,
        link: Option<LinkId>,
        when: &'static str,
    ) -> Option<Option<LogNote>> {
        self.exit_only_gate(beat_name, link, when, &LEAVE_BEATS, "leave", WHY_LEAVE)
    }

    /// FIX-LA (NOTES_QA1A QA1A-2 gap 1): a `cosmo_arrive` beat (`sandbox:<scenario>:cosmo_arrive`) of an area this member leaves by
    /// its exit beacon only neither matches nor fires: the beacon layer's arrival (frontier-host beacon/arrival.rs
    /// `arrive_from_start`) orders every such member's own transfer to the leave beacon's bubble, with its spawn zone. The beat
    /// would move only the link that fired it (once per instance) to the area's land bubble, away from the leave beacon.
    /// -> Some(line or None when already logged) when gated. `when` = "match" / "due".
    pub fn arrive_gate(
        &mut self,
        beat_name: &str,
        link: Option<LinkId>,
        when: &'static str,
    ) -> Option<Option<LogNote>> {
        self.exit_only_gate(beat_name, link, when, &ARRIVE_BEATS, "arrive", WHY_ARRIVE)
    }

    fn exit_only_gate(
        &mut self,
        beat_name: &str,
        link: Option<LinkId>,
        when: &'static str,
        beats: &[&str],
        what: &'static str,
        why: &'static str,
    ) -> Option<Option<LogNote>> {
        let parts: Vec<&str> = beat_name.split(':').collect();
        if parts.len() < 3 || !beats.contains(&parts[parts.len() - 1]) {
            return None;
        }
        let w = link.and_then(|l| self.by_link.get(&l))?;
        let base = base_name(parts[1], &w.own_sections);
        if !w.exit_only.contains(&base) {
            return None;
        }
        let first =
            self.leave_logged
                .insert((link.unwrap_or(LinkId(0)), beat_name.to_string(), when));
        Some(first.then(|| {
            let mut n = LogNote::new("instance")
                .s(what, "gated")
                .s("beat", beat_name)
                .s("scenario", base)
                .s("when", when)
                .s("why", why);
            if let Some(l) = link {
                n = n.at(l);
            }
            n
        }))
    }

    /// `_retired(engine, gw)`
    pub fn retired(&self, link: Option<LinkId>, gw: Option<i64>) -> bool {
        let Some(w) = link.and_then(|l| self.by_link.get(&l)) else {
            return false;
        };
        match gw {
            None => w.retired,
            Some(g) => w.retired && w.gateways.contains(&g),
        }
    }

    /// `_gate_portal` (PT5-E2 part): -> Some(line or None when already logged) when the match is refused.
    /// `kind` the event ("bubble" / "spawn" / other), `on_bubble` the matched "on"'s bubble, `here` the event's bubble.
    pub fn match_gate(
        &mut self,
        beat_name: &str,
        kind: &str,
        on_bubble: Option<i64>,
        here: Option<i64>,
        link: Option<LinkId>,
    ) -> Option<Option<LogNote>> {
        if !portal_beat(beat_name) || !(kind == "bubble" || kind == "spawn") {
            return None;
        }
        let (Some(b), Some(h)) = (on_bubble, here) else {
            return None;
        };
        if b != h || !self.retired(link, Some(b)) {
            return None;
        }
        let first = self
            .logged
            .insert((link.unwrap_or(LinkId(0)), beat_name.to_string()));
        Some(first.then(|| {
            let mut n = LogNote::new("instance")
                .s("portal", "gated")
                .s("beat", beat_name)
                .i("gateway", h)
                .s("why", WHY);
            if let Some(l) = link {
                n = n.at(l);
            }
            n
        }))
    }

    /// `_gate_due_portal` (PT5-E2 part): -> the line when the due portal beat is taken out of the queue. `gateway` = the bubble of
    /// the beat's first bubble "on" (None: the beat names no bubble), `link` = the queued item's member.
    pub fn due_gate(
        &self,
        beat_name: &str,
        gateway: Option<i64>,
        link: Option<LinkId>,
    ) -> Option<LogNote> {
        if !portal_beat(beat_name) || !self.retired(link, gateway) {
            return None;
        }
        let mut n = LogNote::new("instance")
            .s("portal", "gated")
            .s("beat", beat_name)
            .s("when", "due")
            .s("why", WHY);
        if let Some(g) = gateway {
            n = n.i("gateway", g);
        }
        if let Some(l) = link {
            n = n.at(l);
        }
        Some(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(link: u64, retired: bool, gws: &[i64]) -> WalkIn {
        WalkIn {
            link: LinkId(link),
            retired,
            gateways: gws.iter().copied().collect(),
            exit_only: if retired {
                ["act_cosmo_m4_dome_c".to_string()].into()
            } else {
                BTreeSet::new()
            },
            own_sections: BTreeSet::new(),
        }
    }

    #[test]
    fn base_names() {
        let own: BTreeSet<String> = ["act_cosmo_m0_highway@wall".to_string()].into();
        assert_eq!(
            base_name("act_cosmo_m0_highway@wall", &own),
            "act_cosmo_m0_highway@wall"
        );
        assert_eq!(
            base_name("act_cosmo_m0_highway@cosmo", &own),
            "act_cosmo_m0_highway"
        );
        assert_eq!(base_name("cosmo_patrols_1#cosmo", &own), "cosmo_patrols_1");
    }

    #[test]
    fn portal_beat_names() {
        assert!(portal_beat("sandbox:cosmo_patrols_1:cosmo_portal_crota"));
        assert!(portal_beat("cosmo_portal_array"));
        assert!(!portal_beat("sandbox:cosmo_portal_2@cosmo:9"));
        assert!(!portal_beat("sandbox:cosmo_portal_1:cosmo_leave"));
    }

    #[test]
    fn retired_per_link_and_gateway() {
        let mut s = WalkIns::default();
        assert!(
            !s.retired(Some(LinkId(1)), Some(10)),
            "no fact: the walk-in stands"
        );
        s.set(&w(1, true, &[0, 10, 15]));
        s.set(&w(2, false, &[]));
        assert!(s.retired(Some(LinkId(1)), Some(10)));
        assert!(
            !s.retired(Some(LinkId(1)), Some(13)),
            "a gateway not covered by beacons stays open"
        );
        assert!(s.retired(Some(LinkId(1)), None));
        assert!(!s.retired(Some(LinkId(2)), Some(10)));
        let first = s.match_gate(
            "sandbox:cosmo_patrols_1:cosmo_portal_crota",
            "bubble",
            Some(10),
            Some(10),
            Some(LinkId(1)),
        );
        assert!(matches!(first, Some(Some(_))));
        let again = s.match_gate(
            "sandbox:cosmo_patrols_1:cosmo_portal_crota",
            "bubble",
            Some(10),
            Some(10),
            Some(LinkId(1)),
        );
        assert!(matches!(again, Some(None)), "refused again, logged once");
        assert!(s
            .match_gate(
                "x:cosmo_portal_crota",
                "bubble",
                Some(10),
                Some(10),
                Some(LinkId(2))
            )
            .is_none());
        assert!(s
            .match_gate(
                "x:cosmo_portal_crota",
                "incident",
                Some(10),
                Some(10),
                Some(LinkId(1))
            )
            .is_none());
        assert!(s
            .due_gate("x:cosmo_portal_crota", Some(10), Some(LinkId(1)))
            .is_some());
        assert!(s
            .due_gate("x:cosmo_leave", Some(10), Some(LinkId(1)))
            .is_none());
        // PT7: the Last Array's own way back is gated for the beacon console only
        let leave = "sandbox:act_cosmo_m4_dome_c@cosmo:cosmo_leave";
        assert!(matches!(
            s.leave_gate(leave, Some(LinkId(1)), "match"),
            Some(Some(_))
        ));
        assert!(matches!(
            s.leave_gate(leave, Some(LinkId(1)), "match"),
            Some(None)
        ));
        assert!(matches!(
            s.leave_gate(leave, Some(LinkId(1)), "due"),
            Some(Some(_))
        ));
        assert!(s.leave_gate(leave, Some(LinkId(2)), "match").is_none());
        assert!(s
            .leave_gate(
                "sandbox:act_cosmo_m2_dome_c@cosmo:cosmo_leave",
                Some(LinkId(1)),
                "match"
            )
            .is_none());
        assert!(
            s.leave_gate("cosmo_leave", Some(LinkId(1)), "match")
                .is_none(),
            "not a sandbox beat name"
        );
        s.gone(LinkId(1));
        assert!(s
            .due_gate("x:cosmo_portal_crota", Some(10), Some(LinkId(1)))
            .is_none());
    }

    /// FIX-LA: the Last Array's `cosmo_arrive` is gated for every exit-beacon-only member (not only one per instance), logged
    /// once per member, beat and when; a console without the fact, another area's beat and the leave beats are untouched.
    #[test]
    fn arrive_gate_per_member() {
        let mut s = WalkIns::default();
        let arrive = "sandbox:act_cosmo_m4_dome_c@cosmo:cosmo_arrive";
        assert!(
            s.arrive_gate(arrive, Some(LinkId(1)), "match").is_none(),
            "no fact: the beat stands"
        );
        s.set(&w(1, true, &[0]));
        s.set(&w(3, true, &[0]));
        s.set(&w(2, false, &[]));
        let first = s.arrive_gate(arrive, Some(LinkId(1)), "match");
        let Some(Some(n)) = first else {
            panic!("gated with a line: {first:?}")
        };
        let f: std::collections::BTreeMap<&str, String> = n
            .fields
            .iter()
            .map(|(k, v)| (*k, format!("{v:?}")))
            .collect();
        assert!(f["arrive"].contains("gated"), "{f:?}");
        assert!(f["scenario"].contains("act_cosmo_m4_dome_c"), "{f:?}");
        assert_eq!(n.link, Some(LinkId(1)));
        assert!(matches!(
            s.arrive_gate(arrive, Some(LinkId(1)), "match"),
            Some(None)
        ));
        assert!(
            matches!(
                s.arrive_gate(arrive, Some(LinkId(3)), "match"),
                Some(Some(_))
            ),
            "the second member is gated too"
        );
        assert!(matches!(
            s.arrive_gate(arrive, Some(LinkId(3)), "due"),
            Some(Some(_))
        ));
        assert!(s.arrive_gate(arrive, Some(LinkId(2)), "match").is_none());
        assert!(s
            .arrive_gate(
                "sandbox:act_cosmo_m5_refinery@cosmo:cosmo_arrive",
                Some(LinkId(1)),
                "match"
            )
            .is_none());
        assert!(s
            .arrive_gate(
                "sandbox:act_cosmo_m4_dome_c@cosmo:cosmo_leave",
                Some(LinkId(1)),
                "match"
            )
            .is_none());
        assert!(s.leave_gate(arrive, Some(LinkId(1)), "match").is_none());
    }
}
