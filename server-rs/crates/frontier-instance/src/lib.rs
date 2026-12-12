//! The activity instance as a pure, event-driven state machine plus the Feature API that game logic plugs into
//! (ARCHITECTURE.md section 5). Owner W5. Design and the handler-hook mapping: `server-rs/notes/NOTES_W5.md`.
//!
//! ```text
//! Instance::handle(now, Input) -> Vec<Output>      deterministic, synchronous, no I/O, no clock reads
//! Instance::next_wake() -> Option<Millis>          the host wakes it then with Input::Wake
//! ```
//! Domain types only: the wave-2 ah adapter maps [`ClientMsg`] / [`HostMsg`] to frontier-ah's wire forms.
//! The reference is `destiny_re/server/sre_server/activityhost.py` (Instance, Engine); each function cites what it ports.

pub mod config;
pub mod core;
pub mod entity;
pub mod feature;
pub mod instance;
pub mod msg;
pub mod timers;
pub mod types;

pub use config::*;
pub use core::{InstanceInfo, Order};
pub use entity::{EntityMask, EntityPool};
pub use feature::{
    Feature, InstanceApi, InstanceEvent, InstanceView, MemberView, RowRequest, RowsSource,
};
pub use instance::Instance;
pub use msg::*;
pub use timers::{CoreTimer, TimerId};
pub use types::*;
