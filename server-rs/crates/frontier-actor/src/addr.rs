//! Addresses: the sending side of an actor's bounded mailbox, plus a type-erased `Recipient<M>` for heterogeneous
//! subscribers (the event bus, supervisors, services that answer whoever asked).

use std::fmt;
use std::marker::PhantomData;
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, Notify};

use crate::metrics::{Metrics, MetricsSnapshot};
use crate::runtime::{Actor, ActorId};

/// State one actor shares with every address of it.
pub(crate) struct Shared {
    pub(crate) id: ActorId,
    pub(crate) name: Arc<str>,
    pub(crate) capacity: usize,
    pub(crate) metrics: Metrics,
    pub(crate) kill: Notify,
    pub(crate) kill_reason: Mutex<Option<String>>,
}

/// Why a message was not put in a mailbox; the message comes back.
#[derive(PartialEq, Eq)]
pub enum SendError<M> {
    /// The mailbox is at capacity. The caller's policy decides: wait (`send().await`), drop and count, or close.
    Full(M),
    /// The actor has ended.
    Closed(M),
}

/// `SendError` without the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendErrorKind {
    Full,
    Closed,
}

impl<M> SendError<M> {
    pub fn kind(&self) -> SendErrorKind {
        match self {
            SendError::Full(_) => SendErrorKind::Full,
            SendError::Closed(_) => SendErrorKind::Closed,
        }
    }
    pub fn into_inner(self) -> M {
        match self {
            SendError::Full(m) | SendError::Closed(m) => m,
        }
    }
}

impl<M> fmt::Debug for SendError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.kind())
    }
}

impl<M> fmt::Display for SendError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::Full(_) => f.write_str("mailbox full"),
            SendError::Closed(_) => f.write_str("actor ended"),
        }
    }
}

impl<M> std::error::Error for SendError<M> {}

/// The address of one actor. Cheap to clone; every clone keeps the mailbox open (when all are gone and the actor
/// holds none, the actor ends with `Exit::MailboxClosed`).
pub struct Addr<A: Actor> {
    pub(crate) tx: mpsc::Sender<A::Msg>,
    pub(crate) shared: Arc<Shared>,
}

impl<A: Actor> Clone for Addr<A> {
    fn clone(&self) -> Self {
        Addr {
            tx: self.tx.clone(),
            shared: self.shared.clone(),
        }
    }
}

impl<A: Actor> fmt::Debug for Addr<A> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Addr({}#{})", self.shared.name, self.shared.id.0)
    }
}

impl<A: Actor> Addr<A> {
    /// Puts `msg` in the mailbox without waiting.
    pub fn try_send(&self, msg: A::Msg) -> Result<(), SendError<A::Msg>> {
        try_send_on(&self.tx, &self.shared, msg)
    }

    /// Waits for room in the mailbox (the "wait" policy; only for senders that may wait, never a link's reader).
    pub async fn send(&self, msg: A::Msg) -> Result<(), SendError<A::Msg>> {
        match self.tx.reserve().await {
            Ok(permit) => {
                permit.send(msg);
                self.shared.metrics.on_depth(self.depth());
                Ok(())
            }
            Err(_) => Err(SendError::Closed(msg)),
        }
    }

    /// Ends the actor after the message it is handling now (if any), without going through the mailbox: the way out
    /// when the mailbox is full. The first reason given is the one the actor's `stopped` sees (`Exit::Killed`).
    pub fn kill(&self, reason: impl Into<String>) {
        if let Ok(mut r) = self.shared.kill_reason.lock() {
            if r.is_none() {
                *r = Some(reason.into());
            }
        }
        self.shared.kill.notify_one();
    }

    /// A type-erased sender of `M` into this actor's mailbox (`M` converts into the actor's message).
    pub fn recipient<M>(&self) -> Recipient<M>
    where
        M: Send + 'static,
        A::Msg: From<M>,
    {
        Recipient {
            inner: Arc::new(AddrSink::<A, M> {
                addr: self.clone(),
                _m: PhantomData,
            }),
        }
    }

    pub fn id(&self) -> ActorId {
        self.shared.id
    }
    pub fn name(&self) -> &str {
        &self.shared.name
    }
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
    /// Messages in the mailbox now.
    pub fn depth(&self) -> usize {
        self.shared.capacity - self.tx.capacity()
    }
    pub fn capacity(&self) -> usize {
        self.shared.capacity
    }
    pub fn metrics(&self) -> MetricsSnapshot {
        self.shared.metrics.snapshot(self.depth())
    }
    /// Snapshot, then reset the windowed values (high-water, handle max): for periodic `*_stats` lines.
    pub fn take_metrics_window(&self) -> MetricsSnapshot {
        self.shared.metrics.take_window(self.depth())
    }
}

pub(crate) fn try_send_on<M>(
    tx: &mpsc::Sender<M>,
    shared: &Shared,
    msg: M,
) -> Result<(), SendError<M>> {
    match tx.try_reserve() {
        Ok(permit) => {
            permit.send(msg);
            shared.metrics.on_depth(shared.capacity - tx.capacity());
            Ok(())
        }
        Err(mpsc::error::TrySendError::Full(())) => {
            shared.metrics.on_full();
            Err(SendError::Full(msg))
        }
        Err(mpsc::error::TrySendError::Closed(())) => Err(SendError::Closed(msg)),
    }
}

trait Sink<M>: Send + Sync {
    fn try_send(&self, msg: M) -> Result<(), SendError<M>>;
    fn is_closed(&self) -> bool;
    fn name(&self) -> &str;
}

struct AddrSink<A: Actor, M> {
    addr: Addr<A>,
    _m: PhantomData<fn(M)>,
}

impl<A, M> Sink<M> for AddrSink<A, M>
where
    A: Actor,
    M: Send + 'static,
    A::Msg: From<M>,
{
    fn try_send(&self, msg: M) -> Result<(), SendError<M>> {
        // reserve first, convert after: a refused message comes back unconverted
        let shared = &self.addr.shared;
        match self.addr.tx.try_reserve() {
            Ok(permit) => {
                permit.send(A::Msg::from(msg));
                shared
                    .metrics
                    .on_depth(shared.capacity - self.addr.tx.capacity());
                Ok(())
            }
            Err(mpsc::error::TrySendError::Full(())) => {
                shared.metrics.on_full();
                Err(SendError::Full(msg))
            }
            Err(mpsc::error::TrySendError::Closed(())) => Err(SendError::Closed(msg)),
        }
    }
    fn is_closed(&self) -> bool {
        self.addr.is_closed()
    }
    fn name(&self) -> &str {
        self.addr.name()
    }
}

struct FnSink<F> {
    f: F,
    name: String,
}

impl<M, F> Sink<M> for FnSink<F>
where
    F: Fn(M) -> Result<(), SendError<M>> + Send + Sync,
{
    fn try_send(&self, msg: M) -> Result<(), SendError<M>> {
        (self.f)(msg)
    }
    fn is_closed(&self) -> bool {
        false
    }
    fn name(&self) -> &str {
        &self.name
    }
}

struct InfallibleSink<F> {
    f: F,
    name: String,
}

impl<M, F> Sink<M> for InfallibleSink<F>
where
    F: Fn(M) + Send + Sync,
{
    fn try_send(&self, msg: M) -> Result<(), SendError<M>> {
        (self.f)(msg);
        Ok(())
    }
    fn is_closed(&self) -> bool {
        false
    }
    fn name(&self) -> &str {
        &self.name
    }
}

/// A non-blocking sender of `M` to someone: an actor (`Addr::recipient`) or a function (`Recipient::from_fn`, for
/// adapters and tests).
pub struct Recipient<M> {
    inner: Arc<dyn Sink<M>>,
}

impl<M> Clone for Recipient<M> {
    fn clone(&self) -> Self {
        Recipient {
            inner: self.inner.clone(),
        }
    }
}

impl<M> fmt::Debug for Recipient<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Recipient({})", self.inner.name())
    }
}

impl<M: Send + 'static> Recipient<M> {
    pub fn from_fn<F>(name: impl Into<String>, f: F) -> Self
    where
        F: Fn(M) -> Result<(), SendError<M>> + Send + Sync + 'static,
    {
        Recipient {
            inner: Arc::new(FnSink {
                f,
                name: name.into(),
            }),
        }
    }

    /// A function that always accepts (an observer: event routing, logging). Same as `from_fn` with `Ok(())`, without a
    /// closure returning `Result<(), SendError<M>>` (clippy's result_large_err for large `M`).
    pub fn from_sink<F>(name: impl Into<String>, f: F) -> Self
    where
        F: Fn(M) + Send + Sync + 'static,
    {
        Recipient {
            inner: Arc::new(InfallibleSink {
                f,
                name: name.into(),
            }),
        }
    }

    pub fn try_send(&self, msg: M) -> Result<(), SendError<M>> {
        self.inner.try_send(msg)
    }
    pub fn is_closed(&self) -> bool {
        self.inner.is_closed()
    }
    pub fn name(&self) -> &str {
        self.inner.name()
    }
}
