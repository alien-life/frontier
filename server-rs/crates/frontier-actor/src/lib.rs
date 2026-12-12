//! Actor runtime: actors with bounded mailboxes, timers, supervision, metrics and a typed event bus (ARCHITECTURE.md
//! section 3.1). Owner W4.
//!
//! An actor owns its state and is driven by one tokio task. `handle` is synchronous on purpose: no `.await` inside an
//! actor, so one message is handled start to end without anything else interleaving, and nothing an actor does can make
//! another actor wait (the Python server's per-link tick before every client frame, NOTES_STALL.md STALL2-11/12, is the
//! failure this shape rules out). Async work (a file write, a lookup) is handed to a task that answers with a message.
//!
//! ```ignore
//! struct Counter(u32);
//! impl Actor for Counter {
//!     type Msg = u32;
//!     fn handle(&mut self, n: u32, ctx: &mut Ctx<Self>) { self.0 += n; if self.0 > 10 { ctx.stop() } }
//! }
//! let (addr, mut exit) = spawn(Counter(0), MailboxOpts::new("counter", 64));
//! addr.try_send(3)?;
//! ```

mod addr;
mod bus;
mod metrics;
mod runtime;
mod timers;

pub use addr::{Addr, Recipient, SendError, SendErrorKind};
pub use bus::{EventBus, PublishReport, SubscriberStats, Subscription};
pub use metrics::MetricsSnapshot;
pub use runtime::{
    spawn, Actor, ActorId, Ctx, Exit, ExitHandle, ExitNotice, MailboxOpts, Placement,
};
pub use timers::{TimerKey, WakeSlot};
