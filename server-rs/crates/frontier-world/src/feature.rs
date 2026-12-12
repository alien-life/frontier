//! Hook points for wave 3's WorldServer features (economy, progression, chat commands, fireteams, drop / rejoin), in place
//! of the Python handlers' monkeypatching of worldserver.Engine (NOTES_V4 V4-1 has the mapping). Features are registered in
//! a fixed order; every hook has a do-nothing default. Hooks run inside the PlayerActor (never on an I/O task) and must not
//! block.

use std::collections::BTreeMap;

use frontier_codec::Value;
use frontier_instance::WorldEvent;
use serde_json::{Map, Value as Json};

use crate::model::Account;
use crate::session::Out;

/// A loot grant before it is applied (worldserver `_loot_grant`'s arguments): a feature may change or cancel it.
#[derive(Clone, Debug, PartialEq)]
pub struct Grant {
    /// the loot table's name
    pub table: String,
    /// what triggered it ("kill", "activity_complete", a squad key, ...)
    pub trigger: String,
    /// item definition index -> quantity
    pub items: Vec<(i64, i64)>,
    pub cancelled: bool,
}

pub trait WorldFeature: Send + Sync {
    fn name(&self) -> &'static str;

    /// The 501 / 504 pass on the character before its family-4 delta is built (`_ensure_loadout`, `_subclass_grant`,
    /// `_ammo_stock` style passes: raid_gear, default_shader).
    fn on_character_load(
        &self,
        _character: &mut Map<String, Json>,
        _account: Option<&mut Account>,
    ) {
    }

    /// The character object's value as it is about to be sent (`Engine._character_value` wrappers).
    fn character_value(&self, _character: &Map<String, Json>, _value: &mut Value) {}

    /// The character's unlock flags as they are about to be sent (`Engine._character_unlocks`: m4_earth_x360).
    fn character_unlocks(&self, _character: &Map<String, Json>, _flags: &mut BTreeMap<i64, i64>) {}

    /// After a subscribe was answered (`Engine.on_subscribe` wrappers: drop_rejoin_x360). May append pushes.
    fn on_subscribe(&self, _family: u8, _root: u64, _out: &mut Vec<Out>) {}

    /// The gateway link closed (`Engine.on_close` wrappers: drop_rejoin_x360, fireteam_x360).
    fn on_close(&self, _character: Option<u64>, _account: Option<&Account>) {}

    /// A WorldServer request before the built-in reply; `Some` claims it (the Outs are the answer).
    fn on_request(
        &self,
        _number: u16,
        _msg_id: u32,
        _decoded: Option<&Value>,
        _character: Option<u64>,
        _account: Option<&mut Account>,
    ) -> Option<Vec<Out>> {
        None
    }

    /// A loot grant before it is applied (`_loot_grant` wrappers: missive_drop, cosmo_roam, fr2_economy).
    fn on_loot_grant(&self, _grant: &mut Grant, _account: &Account) {}

    /// An event of the event bus for this player (replaces the `_loot_tick` / `_bounty_tick` polls).
    fn on_world_event(&self, _event: &WorldEvent, _account: &mut Account) {}
}
