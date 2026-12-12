//! `Actor`, `Ctx`, `spawn` and the task that drives one actor: mailbox messages and due timers, one at a time, each
//! inside `catch_unwind` so a panic ends that actor only (ARCHITECTURE.md principle 6).

use std::any::Any;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, watch, Notify};
use tokio::time::Instant;

use crate::addr::{try_send_on, Addr, Recipient, SendError, Shared};
use crate::metrics::Metrics;
use crate::timers::{TimerKey, Timers};

/// An actor: state plus a synchronous message handler.
pub trait Actor: Send + Sized + 'static {
    type Msg: Send + 'static;

    /// Runs once on the actor's task before the first message.
    fn started(&mut self, _ctx: &mut Ctx<Self>) {}

    /// One message (from the mailbox or from a timer that came due). Synchronous on purpose: no `.await` inside an
    /// actor. A panic here ends the actor with `Exit::Panicked`.
    fn handle(&mut self, msg: Self::Msg, ctx: &mut Ctx<Self>);

    /// Runs once when the actor ends, whatever the reason (also after a panic in `handle`).
    fn stopped(&mut self, _why: &Exit) {}
}

/// Process-unique actor serial (log lines, directory).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ActorId(pub u64);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

const YIELD_AFTER_BUSY: Duration = Duration::from_millis(1);
const YIELD_AFTER_MESSAGES: u32 = 64;

/// How an actor ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// `ctx.stop()`, or `started` asked for it.
    Stopped,
    /// `handle` / `started` panicked; the panic message.
    Panicked(String),
    /// Every address is gone: nobody can send to it any more.
    MailboxClosed,
    /// `Addr::kill(reason)`.
    Killed(String),
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Exit::Stopped => f.write_str("stopped"),
            Exit::Panicked(why) => write!(f, "panicked: {why}"),
            Exit::MailboxClosed => f.write_str("mailbox closed"),
            Exit::Killed(why) => write!(f, "killed: {why}"),
        }
    }
}

/// What a supervisor hears when one of its actors ends.
#[derive(Debug, Clone)]
pub struct ExitNotice {
    pub id: ActorId,
    pub name: Arc<str>,
    pub exit: Exit,
}

/// Spawn options: a name (logs, metrics) and the mailbox capacity; optionally who hears the exit.
#[derive(Debug, Clone)]
pub struct MailboxOpts {
    pub name: String,
    pub capacity: usize,
    pub supervisor: Option<Recipient<ExitNotice>>,
    pub placement: Placement,
}

/// Where an actor's task runs.
///
/// A `handle` that takes long (milliseconds of game logic) holds the worker thread it runs on, and tasks queued behind it
/// on that worker wait too (measured: tests/hol.rs of frontier-server, NOTES_W4 W4-4). Light actors (links, directory)
/// stay on the shared pool; heavy ones (an activity instance) get their own thread or a separate runtime, so the I/O
/// tasks of every link keep running whatever the game logic does.
#[derive(Debug, Clone, Default)]
pub enum Placement {
    /// The runtime of the caller of `spawn` (tokio::spawn).
    #[default]
    Current,
    /// A given runtime (e.g. a "logic" runtime apart from the I/O runtime).
    Runtime(tokio::runtime::Handle),
    /// A dedicated OS thread with its own single-threaded runtime (timers enabled).
    OwnThread,
}

impl MailboxOpts {
    pub fn new(name: impl Into<String>, capacity: usize) -> Self {
        MailboxOpts {
            name: name.into(),
            capacity: capacity.max(1),
            supervisor: None,
            placement: Placement::Current,
        }
    }
    pub fn placed(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }
    pub fn supervised_by(mut self, supervisor: Recipient<ExitNotice>) -> Self {
        self.supervisor = Some(supervisor);
        self
    }
}

/// Waits for (or polls) an actor's end.
#[derive(Clone)]
pub struct ExitHandle {
    id: ActorId,
    rx: watch::Receiver<Option<Exit>>,
}

impl ExitHandle {
    pub fn id(&self) -> ActorId {
        self.id
    }
    /// The exit, if the actor has ended.
    pub fn exit(&self) -> Option<Exit> {
        self.rx.borrow().clone()
    }
    /// Waits for the end.
    pub async fn wait(&mut self) -> Exit {
        loop {
            if let Some(exit) = self.rx.borrow_and_update().clone() {
                return exit;
            }
            if self.rx.changed().await.is_err() {
                // the task is gone without a word: only when the runtime itself shut down
                return self.rx.borrow().clone().unwrap_or(Exit::MailboxClosed);
            }
        }
    }
}

/// The actor's handle on its runtime during `started` / `handle`.
pub struct Ctx<A: Actor> {
    shared: Arc<Shared>,
    weak: mpsc::WeakSender<A::Msg>,
    timers: Timers<A::Msg>,
    stop: bool,
    since_yield: u32,
    busy_since_yield: Duration,
}

impl<A: Actor> Ctx<A> {
    /// The current time on tokio's clock (paused and advanced by hand in tests).
    pub fn now(&self) -> Instant {
        Instant::now()
    }

    /// The actor's own address, for handing to a task that will answer. None once every other address is gone (the
    /// actor is about to end with `MailboxClosed`).
    pub fn addr(&self) -> Option<Addr<A>> {
        self.weak.upgrade().map(|tx| Addr {
            tx,
            shared: self.shared.clone(),
        })
    }

    /// Sends a message straight into this actor's own mailbox (Full / Closed as for any sender).
    pub fn try_send_self(&self, msg: A::Msg) -> Result<(), SendError<A::Msg>> {
        match self.weak.upgrade() {
            Some(tx) => try_send_on(&tx, &self.shared, msg),
            None => Err(SendError::Closed(msg)),
        }
    }

    /// `msg` comes back to `handle` after `delay`.
    pub fn schedule_after(&mut self, delay: Duration, msg: A::Msg) -> TimerKey {
        self.timers.insert(Instant::now() + delay, msg)
    }

    /// `msg` comes back to `handle` at `at` (at once if `at` has passed).
    pub fn schedule_at(&mut self, at: Instant, msg: A::Msg) -> TimerKey {
        self.timers.insert(at, msg)
    }

    /// Cancels a timer: it never fires. False when it already fired or was cancelled.
    pub fn cancel(&mut self, key: TimerKey) -> bool {
        self.timers.cancel(key)
    }

    /// Timers scheduled and not yet fired.
    pub fn timers_pending(&self) -> usize {
        self.timers.len()
    }

    /// Ends the actor once the current `handle` returns (`Exit::Stopped`).
    pub fn stop(&mut self) {
        self.stop = true;
    }

    pub fn id(&self) -> ActorId {
        self.shared.id
    }
    pub fn name(&self) -> &str {
        &self.shared.name
    }
}

/// Starts `actor` on its own tokio task (needs a running tokio runtime).
pub fn spawn<A: Actor>(actor: A, opts: MailboxOpts) -> (Addr<A>, ExitHandle) {
    let capacity = opts.capacity.max(1);
    let (tx, rx) = mpsc::channel(capacity);
    let id = ActorId(NEXT_ID.fetch_add(1, Ordering::Relaxed));
    let shared = Arc::new(Shared {
        id,
        name: Arc::from(opts.name.as_str()),
        capacity,
        metrics: Metrics::default(),
        kill: Notify::new(),
        kill_reason: Mutex::new(None),
    });
    let (exit_tx, exit_rx) = watch::channel(None);
    let ctx = Ctx {
        shared: shared.clone(),
        weak: tx.downgrade(),
        timers: Timers::new(),
        stop: false,
        since_yield: 0,
        busy_since_yield: Duration::ZERO,
    };
    let fut = run(actor, rx, ctx, exit_tx, opts.supervisor);
    match opts.placement {
        Placement::Current => {
            tokio::spawn(fut);
        }
        Placement::Runtime(h) => {
            h.spawn(fut);
        }
        Placement::OwnThread => {
            let built = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            let name = format!("actor-{}", opts.name);
            match built {
                Ok(rt) => {
                    let spawned = std::thread::Builder::new()
                        .name(name)
                        .spawn(move || rt.block_on(fut));
                    if spawned.is_err() {
                        // no thread: the actor never runs; its mailbox reports Closed once the future is dropped
                    }
                }
                Err(_) => {
                    tokio::spawn(fut);
                }
            }
        }
    }
    (Addr { tx, shared }, ExitHandle { id, rx: exit_rx })
}

fn panic_text(payload: Box<dyn Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "panic with a non-string payload".to_string()
    }
}

fn kill_reason(shared: &Shared) -> Option<String> {
    shared.kill_reason.lock().ok().and_then(|r| r.clone())
}

/// One message through `handle`, timed. -> Some(exit) when the actor must end.
fn dispatch<A: Actor>(actor: &mut A, ctx: &mut Ctx<A>, msg: A::Msg, timer: bool) -> Option<Exit> {
    let t0 = std::time::Instant::now();
    let result = catch_unwind(AssertUnwindSafe(|| actor.handle(msg, ctx)));
    let took = t0.elapsed();
    ctx.shared.metrics.on_handled(took, timer);
    ctx.since_yield += 1;
    ctx.busy_since_yield += took;
    match result {
        Err(payload) => Some(Exit::Panicked(panic_text(payload))),
        Ok(()) if ctx.stop => Some(Exit::Stopped),
        Ok(()) => None,
    }
}

async fn run<A: Actor>(
    mut actor: A,
    mut rx: mpsc::Receiver<A::Msg>,
    mut ctx: Ctx<A>,
    exit_tx: watch::Sender<Option<Exit>>,
    supervisor: Option<Recipient<ExitNotice>>,
) {
    let shared = ctx.shared.clone();
    let exit = 'life: {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(|| actor.started(&mut ctx))) {
            break 'life Exit::Panicked(panic_text(payload));
        }
        if ctx.stop {
            break 'life Exit::Stopped;
        }
        loop {
            // timers that are due go first, one at a time, each checked for a kill in between
            while let Some(msg) = ctx.timers.pop_due(Instant::now()) {
                if let Some(why) = kill_reason(&shared) {
                    break 'life Exit::Killed(why);
                }
                if let Some(exit) = dispatch(&mut actor, &mut ctx, msg, true) {
                    break 'life exit;
                }
            }
            let deadline = ctx.timers.next_deadline();
            let sleep = async move {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::select! {
                biased;
                _ = shared.kill.notified() => {
                    break 'life Exit::Killed(kill_reason(&shared).unwrap_or_default());
                }
                msg = rx.recv() => match msg {
                    Some(msg) => {
                        if let Some(why) = kill_reason(&shared) {
                            break 'life Exit::Killed(why);
                        }
                        if let Some(exit) = dispatch(&mut actor, &mut ctx, msg, false) {
                            break 'life exit;
                        }
                    }
                    None => break 'life Exit::MailboxClosed,
                },
                _ = sleep => {}
            }
            // An actor whose mailbox never runs dry never returns Pending, so tokio's coop budget (128 operations) is
            // all that makes it yield: with slow handles that held its worker (and a task in that worker's LIFO slot)
            // for many seconds (frontier-server tests/hol.rs, NOTES_W4 W4-4). Yield after 1 ms of handling or 64 messages.
            if ctx.busy_since_yield >= YIELD_AFTER_BUSY || ctx.since_yield >= YIELD_AFTER_MESSAGES {
                ctx.since_yield = 0;
                ctx.busy_since_yield = Duration::ZERO;
                tokio::task::yield_now().await;
            }
        }
    };
    rx.close();
    let _ = catch_unwind(AssertUnwindSafe(|| actor.stopped(&exit)));
    drop(actor);
    if let Some(sup) = supervisor {
        let _ = sup.try_send(ExitNotice {
            id: shared.id,
            name: shared.name.clone(),
            exit: exit.clone(),
        });
    }
    let _ = exit_tx.send(Some(exit));
}
