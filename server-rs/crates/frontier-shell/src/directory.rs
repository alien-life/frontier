//! Who is where: links, the players signed in on them, activity instances. One actor owns the maps (updated by the
//! owners' messages: a link reports itself opened / signed in / closed, an instance up / down); routing and admin read
//! them with `query`. The count of open BAP links is also kept in an atomic, because the lobby idle rule reads it on
//! the lobby connection's path (server.py `lobby_idle_action`: never close the lobby while a BAP link is open).

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;

use frontier_actor::{spawn, Actor, Addr, Ctx, MailboxOpts};
use tokio::sync::oneshot;

use crate::link::{LinkHandle, LinkId};

pub type InstanceId = u64;

/// One activity instance as the directory knows it. `handle` is whatever the instance's owner registers (its actor's
/// address); a reader downcasts it.
#[derive(Clone)]
pub struct InstanceEntry {
    pub id: InstanceId,
    pub name: String,
    pub members: Vec<LinkId>,
    pub handle: Arc<dyn Any + Send + Sync>,
}

#[derive(Default)]
pub struct DirectoryState {
    pub links: BTreeMap<LinkId, LinkHandle>,
    /// XUID (upper hex) -> its links, in the order they signed in.
    pub players: HashMap<Arc<str>, Vec<LinkId>>,
    pub instances: BTreeMap<InstanceId, InstanceEntry>,
}

impl DirectoryState {
    pub fn links_of(&self, xuid: &str) -> Vec<LinkHandle> {
        self.players
            .get(xuid)
            .map(|ids| {
                ids.iter()
                    .filter_map(|i| self.links.get(i).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }
}

type Query = Box<dyn FnOnce(&DirectoryState) + Send>;

pub enum DirMsg {
    LinkOpened(LinkHandle),
    LinkSignedIn(LinkHandle),
    /// the link's player changed (`LinkHandle::set_xuid`): out of `old`'s list, into the new one's
    LinkRebound(LinkHandle, Option<Arc<str>>),
    LinkClosed(LinkId),
    InstanceUp(InstanceEntry),
    InstanceMembers(InstanceId, Vec<LinkId>),
    InstanceDown(InstanceId),
    Query(Query),
}

pub struct DirectoryActor {
    state: DirectoryState,
}

impl Actor for DirectoryActor {
    type Msg = DirMsg;
    fn handle(&mut self, msg: DirMsg, _ctx: &mut Ctx<Self>) {
        let s = &mut self.state;
        match msg {
            DirMsg::LinkOpened(h) => {
                s.links.insert(h.id(), h);
            }
            DirMsg::LinkSignedIn(h) => {
                if let Some(x) = h.xuid() {
                    let ids = s.players.entry(x).or_default();
                    if !ids.contains(&h.id()) {
                        ids.push(h.id());
                    }
                }
            }
            DirMsg::LinkRebound(h, old) => {
                if let Some(x) = old {
                    if let Some(ids) = s.players.get_mut(&x) {
                        ids.retain(|i| *i != h.id());
                        if ids.is_empty() {
                            s.players.remove(&x);
                        }
                    }
                }
                if let Some(x) = h.xuid() {
                    let ids = s.players.entry(x).or_default();
                    if !ids.contains(&h.id()) {
                        ids.push(h.id());
                    }
                }
            }
            DirMsg::LinkClosed(id) => {
                if let Some(h) = s.links.remove(&id) {
                    if let Some(x) = h.xuid() {
                        if let Some(ids) = s.players.get_mut(&x) {
                            ids.retain(|i| *i != id);
                            if ids.is_empty() {
                                s.players.remove(&x);
                            }
                        }
                    }
                }
                for inst in s.instances.values_mut() {
                    inst.members.retain(|m| *m != id);
                }
            }
            DirMsg::InstanceUp(e) => {
                s.instances.insert(e.id, e);
            }
            DirMsg::InstanceMembers(id, members) => {
                if let Some(e) = s.instances.get_mut(&id) {
                    e.members = members;
                }
            }
            DirMsg::InstanceDown(id) => {
                s.instances.remove(&id);
            }
            DirMsg::Query(q) => q(s),
        }
    }
}

/// The directory's address plus the lock-free counters.
#[derive(Clone)]
pub struct Directory {
    addr: Addr<DirectoryActor>,
    bap_open: Arc<AtomicUsize>,
}

impl Directory {
    pub fn spawn(capacity: usize) -> Directory {
        let bap_open = Arc::new(AtomicUsize::new(0));
        let (addr, _exit) = spawn(
            DirectoryActor {
                state: DirectoryState::default(),
            },
            MailboxOpts::new("directory", capacity),
        );
        Directory { addr, bap_open }
    }

    /// BAP links open now.
    pub fn bap_open(&self) -> usize {
        self.bap_open.load(Relaxed)
    }

    fn tell(&self, msg: DirMsg) {
        // the directory's mailbox is large; if it is ever full, the update is lost and the next query shows it stale
        let _ = self.addr.try_send(msg);
    }
    pub fn link_opened(&self, h: &LinkHandle) {
        self.bap_open.fetch_add(1, Relaxed);
        self.tell(DirMsg::LinkOpened(h.clone()));
    }
    pub fn link_signed_in(&self, h: &LinkHandle) {
        self.tell(DirMsg::LinkSignedIn(h.clone()));
    }
    pub fn link_rebound(&self, h: &LinkHandle, old: Option<Arc<str>>) {
        self.tell(DirMsg::LinkRebound(h.clone(), old));
    }
    pub fn link_closed(&self, id: LinkId) {
        self.bap_open.fetch_sub(1, Relaxed);
        self.tell(DirMsg::LinkClosed(id));
    }
    pub fn instance_up(&self, e: InstanceEntry) {
        self.tell(DirMsg::InstanceUp(e));
    }
    pub fn instance_members(&self, id: InstanceId, members: Vec<LinkId>) {
        self.tell(DirMsg::InstanceMembers(id, members));
    }
    pub fn instance_down(&self, id: InstanceId) {
        self.tell(DirMsg::InstanceDown(id));
    }

    /// Runs `f` on the directory's state (in order after every update sent before). None if the directory is gone.
    pub async fn query<R: Send + 'static>(
        &self,
        f: impl FnOnce(&DirectoryState) -> R + Send + 'static,
    ) -> Option<R> {
        let (tx, rx) = oneshot::channel();
        let q: Query = Box::new(move |s| {
            let _ = tx.send(f(s));
        });
        self.addr.send(DirMsg::Query(q)).await.ok()?;
        rx.await.ok()
    }
}
