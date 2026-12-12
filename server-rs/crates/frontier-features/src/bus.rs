//! The content features' messages to each other, raised with `InstanceApi::raise_any` and read with
//! `InstanceEvent::payload`: the Python's `_script_event` kinds between the engine's parts (squad_kill, squad_wiped, sense,
//! beat) and `_run_beat` (a run-time beat asked of the script by a respawn, an encounter, a command).

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_instance::{LinkId, LootNonce, Millis, Record, RowBody, SensorRow, SlotKey};
use serde_json::{Map, Value};

use crate::rows::{ACTOR_AUTH, SEQUENCE_AUTH, SQUAD_AUTH};

pub const SQUAD_KILL: &str = "squad_kill";
pub const SQUAD_WIPED: &str = "squad_wiped";
pub const SENSE: &str = "sense";
pub const BEAT: &str = "beat";
pub const RUN_BEAT: &str = "run_beat";
pub const PLACE_SQUADS: &str = "place_squads";
pub const CLEAR_SQUADS: &str = "clear_squads";

/// `squad_objectives.place`: squads placed in `bubble` with their AI objective and task (the objective rows first, one each), a new
/// generation each, registered as the script's placements (`respawn_never`: no sandbox respawn, the event owns them).
#[derive(Clone, Debug, PartialEq)]
pub struct PlaceSquads {
    pub bubble: u8,
    /// (objective slot text, its row entry)
    pub objectives: Vec<(String, Value)>,
    pub squads: Vec<SquadPlace>,
    pub source: String,
}

/// One squad of a [`PlaceSquads`].
#[derive(Clone, Debug, PartialEq)]
pub struct SquadPlace {
    pub key: SlotKey,
    pub cells: Vec<i64>,
    /// the sandbox entry keys: objective / task / i54
    pub entry: Map<String, Value>,
    /// its own respawn (squad_objectives `policy_for`): Never, a policy, or None = the bubble's
    pub respawn: Option<crate::sandbox::OwnRespawn>,
}

/// These placements get another own respawn (omnigul_thralls `_end`: None = the bubble's policy from here; the loot cave's hold:
/// Never while THE LOOT CAVE owns the stream's squads).
pub const RELEASE_SQUADS: &str = "release_squads";

#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseSquads {
    pub keys: Vec<SlotKey>,
    pub respawn: Option<crate::sandbox::OwnRespawn>,
}

/// `_clear_keys` asked from outside the script (an event's end, a squad given up).
#[derive(Clone, Debug, PartialEq)]
pub struct ClearSquads {
    pub bubble: u8,
    pub keys: Vec<SlotKey>,
    pub why: String,
}

/// CROTA-E2 moon_infiltrate `retask`: a squad's TASK CHANGE (the objective reference, +0x54 = i54, +0x58 = task, +0x4C 1; no
/// generation, no counts) as the run-time beat "retask:<squad>" WITHOUT the reset bit (F382 (3)); the placement's entry follows.
pub const RETASK: &str = "retask";

#[derive(Clone, Debug, PartialEq)]
pub struct Retask {
    pub key: SlotKey,
    pub objective: SlotKey,
    pub task: i64,
    pub i54: i64,
    pub why: String,
}

/// CROTA-E2 moon_infiltrate `pause`: the bubble's own squad placements (not cleared) remembered under `tag` and taken back with the
/// clear form, except `keep` (the event's own squads).
pub const PAUSE_BUBBLE: &str = "pause_bubble";

#[derive(Clone, Debug, PartialEq)]
pub struct PauseBubble {
    pub bubble: u8,
    pub keep: Vec<SlotKey>,
    pub tag: String,
}

/// CROTA-E2 moon_infiltrate `restore`: what `tag` paused back (a new generation each, its own entry and counts) when a member is
/// in the bubble (`present`), else the bubble marked for a fresh placement at the next entry (R133's left_cleared).
pub const RESTORE_BUBBLE: &str = "restore_bubble";

#[derive(Clone, Debug, PartialEq)]
pub struct RestoreBubble {
    pub bubble: u8,
    pub tag: String,
    pub present: bool,
}

/// A squad lost units by the client's Sense rows (combat, `_squad_changes`): `count` lost, `wiped` = its last.
#[derive(Clone, Debug, PartialEq)]
pub struct SquadKill {
    pub link: LinkId,
    pub slot: SlotKey,
    pub count: i64,
    pub wiped: bool,
    pub bubble: Option<u8>,
    /// the unit-death incident claimed for this fall (`_claim_death` / `_late_claim`; cosmo_roam's "cosmo_last_death")
    pub death: Option<Claimed>,
}

/// A claimed kill: who it is credited to and its loot nonce.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Claimed {
    pub character: Option<i64>,
    pub nonce: Option<LootNonce>,
}

/// One Sense row merged into the slot's state (monitors, `monitors.merge`): numeric members by offset, a nested struct's
/// members as (struct offset << 12) | member offset (M5 W3).
pub type Flat = BTreeMap<u32, f64>;

#[derive(Clone, Debug, PartialEq)]
pub struct SenseChange {
    pub link: LinkId,
    pub key: SlotKey,
    pub bubble: Option<u8>,
    pub before: Flat,
    pub after: Flat,
    /// the row's own members (nested ones too)
    pub raw: Record,
    /// a player monitor (Sense 0x808005C3)
    pub monitor: bool,
}

/// A beat's rows went out (`_script_event("beat", name=...)`).
#[derive(Clone, Debug, PartialEq)]
pub struct BeatFired {
    pub name: String,
    /// the member whose event fired it (the Python: the link whose engine ran the beat; "self")
    pub source: Option<LinkId>,
    pub bubble: Option<u8>,
    pub rows: Arc<Vec<SensorRow>>,
}

/// `_run_beat`: rows made at run time, sent as a beat after `delay_ms`; a later one of the same name replaces it (its name
/// stands for the slot it places, so a snapshot carries the latest order).
#[derive(Clone, Debug, PartialEq)]
pub struct RunBeat {
    pub name: String,
    pub rows: Vec<Value>,
    pub delay_ms: Millis,
    /// the event it is fired by, as the Python's `why` names it: "respawn", "left", "gone", "cap", "command", "spire", ...
    pub why: String,
    pub see: Option<String>,
    /// beat keys of its own ({"loot": table, "loot_to": "instance"} of an encounter's success, "transfer", ...)
    pub extra: Option<Map<String, Value>>,
}

/// pvp_match_x360 `_clear_old_beats`: run-time beats taken out of the beat state (definition, fired mark, queue, standing rows), so
/// a re-armed match's snapshots no longer carry the old match's rows.
pub const DROP_BEATS: &str = "drop_beats";

#[derive(Clone, Debug, PartialEq)]
pub struct DropBeats {
    pub names: Vec<String>,
}

/// fr5_crucible balance: the teams of the members (member index -> team) for their player sensor rows (ExtraRows).
pub const PVP_TEAMS: &str = "pvp_teams";

#[derive(Clone, Debug, PartialEq)]
pub struct PvpTeams {
    pub teams: BTreeMap<u8, i64>,
}

/// `_note_squad_order`: what the host last asked of a squad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SquadOrder {
    pub total: Option<i64>,
    pub generation: Option<i64>,
    pub hold: i64,
}

/// The squad / actor / sequence orders the host sent (fed by `InstanceEvent::RowsSent`).
#[derive(Clone, Debug, Default)]
pub struct Orders {
    pub squads: BTreeMap<SlotKey, SquadOrder>,
    /// R242 actors_spawned: actor slot -> generation
    pub actors: BTreeMap<SlotKey, i64>,
    /// R242 sequence_serials: sequence slot -> the highest serial sent
    pub sequences: BTreeMap<SlotKey, i64>,
}

impl Orders {
    /// One row the host sent. -> true when a fall of the squad's alive count is now expected (fewer units, a new
    /// generation, a hold): the host's change, not a kill.
    pub fn note(&mut self, row: &SensorRow) -> bool {
        let RowBody::Value(value) = &row.body else {
            return false;
        };
        if row.auth == ACTOR_AUTH {
            if let Some(g) = value.int_at(&[0]) {
                self.actors.insert(row.slot, g);
            }
        } else if row.auth == SEQUENCE_AUTH {
            if let Some(s) = value.int_at(&[4]) {
                let e = self.sequences.entry(row.slot).or_insert(s);
                *e = (*e).max(s);
            }
        }
        if row.auth != SQUAD_AUTH || !matches!(value, Record::Struct(_)) {
            return false;
        }
        let before = self.squads.get(&row.slot).copied();
        let keep = match before {
            Some(b) if !row.reset => b,
            _ => SquadOrder::default(),
        };
        let counts = match value.get(0x2C).and_then(|w| w.get(4)) {
            Some(Record::List(l)) => Some(
                l.iter()
                    .flatten()
                    .filter_map(|c| match c {
                        Record::Int(v) => Some(*v as i64),
                        _ => None,
                    })
                    .sum::<i64>(),
            ),
            _ => None,
        };
        let order = SquadOrder {
            total: counts.or(keep.total),
            generation: value.int_at(&[0x44]).or(keep.generation),
            hold: if value.get(0x5D).is_some() {
                value.int_at(&[0x5D]).unwrap_or(0)
            } else {
                keep.hold
            },
        };
        self.squads.insert(row.slot, order);
        let Some(before) = before else { return false };
        if order == before {
            return false;
        }
        let fewer = matches!((order.total, before.total), (Some(a), Some(b)) if a < b);
        fewer || order.generation != before.generation || order.hold == 1 || order.hold == 3
    }

    /// The generation the host last sent for a slot (squad or actor).
    pub fn generation(&self, key: &SlotKey) -> Option<i64> {
        let s = self.squads.get(key).and_then(|o| o.generation);
        let a = self.actors.get(key).copied();
        match (s, a) {
            (Some(x), Some(y)) => Some(x.max(y)),
            (x, y) => x.or(y),
        }
    }
}

/// `_bounty_pve_kill`'s call: one unit kill, claimed for a squad (`slot`; None = an actor's, or expired unclaimed) - the hook moon_loot's
/// elite rule wrapped.
pub const UNIT_KILLED: &str = "unit_killed";

#[derive(Clone, Debug, PartialEq)]
pub struct UnitKilled {
    pub character: Option<i64>,
    pub killer: Option<i64>,
    pub victim: Option<u32>,
    pub slot: Option<SlotKey>,
}

/// `loot.post` from the instance: the world event, and a `loot_post` line naming what was posted (so a run log shows the instance's
/// end of a roll; the WorldServer logs its loot_roll).
pub fn post_loot(api: &mut frontier_instance::InstanceApi<'_>, ev: frontier_instance::LootEvent) {
    use frontier_instance::LootSource;
    let (source, what) = match &ev.source {
        LootSource::SquadKill { slot, count, .. } => (
            "squad_kill",
            format!(
                "{} x{count}",
                slot.as_ref()
                    .map(crate::slots::key_text)
                    .unwrap_or_else(|| "unclaimed".into())
            ),
        ),
        LootSource::SquadWiped { slot, .. } => ("squad_wiped", crate::slots::key_text(slot)),
        LootSource::Incident { names, .. } => ("incident", names.join(",")),
        LootSource::Table { table, beat } => ("table", format!("{table} ({beat})")),
    };
    let mut n = frontier_instance::LogNote::new("loot_post")
        .i("character_id", ev.character_id)
        .s("source", source)
        .s("what", what)
        .b("nonce", ev.nonce.is_some());
    if let Some(s) = &ev.share {
        n = n.i(
            "share_candidates",
            (s.bubble_members.len() + s.instance_members.len()) as i64,
        );
    }
    api.log(n);
    api.publish(frontier_instance::WorldEvent::Content(
        frontier_instance::ContentEvent::Loot(ev),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rows::squad_body;

    fn row(v: Record, reset: bool) -> SensorRow {
        SensorRow {
            slot: SlotKey {
                bundle: 1,
                kind: 1,
                index: 2,
            },
            auth: SQUAD_AUTH,
            body: RowBody::Value(v),
            reset,
            sense: true,
        }
    }

    #[test]
    fn orders_expect_falls() {
        let mut o = Orders::default();
        assert!(!o.note(&row(squad_body(Some(&[2, 1]), Some(1), 0, 0), true)));
        assert!(
            !o.note(&row(squad_body(Some(&[2, 1]), Some(1), 0, 0), true)),
            "same order"
        );
        assert!(
            o.note(&row(squad_body(Some(&[1, 1]), Some(1), 0, 0), true)),
            "fewer"
        );
        assert!(
            o.note(&row(squad_body(Some(&[1, 1]), Some(2), 0, 0), true)),
            "new generation"
        );
        // a change-only row keeps what it does not name
        assert!(!o.note(&row(Record::st([(0x54, Record::int(3))]), false)));
        let k = SlotKey {
            bundle: 1,
            kind: 1,
            index: 2,
        };
        assert_eq!(o.squads[&k].total, Some(2));
        assert_eq!(o.generation(&k), Some(2));
    }
}

/// instance_x360 PT5-E2 `walk_in_retired` (instance_beacon_x360 `retired`): a console that takes beacons (the "prompt" cap) has no
/// walk-in gateway. Raised by the host's beacon layer for a member when its fact changes; the script gates the patrol's portal beats
/// (`cosmo_portal_*`) with it ([`crate::walk_in`]). No message for a link = the walk-in gateways stand for it (no beacon layer).
pub const WALK_IN: &str = "walk_in";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalkIn {
    pub link: LinkId,
    /// `retired(engine, None)`: the console takes beacons (the prompt cap)
    pub retired: bool,
    /// the gateway bubbles retired for it (`retired(engine, gw)`: the prompt cap and every area behind gw has an active beacon,
    /// `gateway_covered`); empty when `retired` is false
    pub gateways: std::collections::BTreeSet<i64>,
    /// PT7 `exit_beacon_only`: the instance layer's plan keys (`by_scenario`, base scenarios) of the areas this console leaves only
    /// by their exit beacon (retired and the area's exit spot measured); empty when `retired` is false
    pub exit_only: std::collections::BTreeSet<String>,
    /// WALL-B `own_sections` (instance_x360 `base_name` keeps these variant sections whole)
    pub own_sections: std::collections::BTreeSet<String>,
}
