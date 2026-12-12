//! The WorldServer: accounts, characters, orbit, inventory, loot, vendors, as sans-IO rules plus the PlayerActor service
//! (ARCHITECTURE.md section 9). Owner V4. Design and parity: notes/NOTES_V4.md.
//!
//! - [`session::Session`]: one gateway link's WorldServer (worldserver.Engine + gamestate.Connection), sans-IO.
//! - [`rules::Rules`] / [`rules::World`]: the immutable settings + content, and the process-wide state (the account book).
//! - [`model`]: accounts as the state file holds them; [`model::AccountBook`] (also what 0x17 / the join check read).
//! - [`actor`]: PlayerActor (one per player, off the I/O runtime), AccountsWriter (the state file through the Store).
//! - [`service`]: the frontier-shell `Service` for BAP 0x0A / 0x0C / 0x0E and the constructor [`service::service`].
//! - [`feature::WorldFeature`]: hook points for wave 3.

pub mod actor;
pub mod bounties;
pub mod catalog;
pub mod config;
pub mod content;
pub mod dyes;
pub mod econ;
pub mod events;
pub mod feature;
pub mod gear;
pub mod gifts;
pub mod items;
pub mod loadout;
pub mod loot;
pub mod model;
pub mod nodes;
pub mod pyjson;
pub mod pyrandom;
pub mod rules;
pub mod service;
pub mod session;
pub mod stats;
pub mod vendor;

pub use feature::WorldFeature;
pub use model::{Account, AccountBook, AccountsRead};
pub use rules::{Rules, World};
pub use service::{accounts, service, service_with, BAP_TYPES};
pub use session::{Cx, Note, Out, Session};
pub mod beacon_grants;
pub mod cave;
pub mod control_cmd;
pub mod crucible;
pub mod moon_loot;
pub mod nightfall_loot;
pub mod raid_first;
pub mod sandbox_loot;
pub mod wall;
