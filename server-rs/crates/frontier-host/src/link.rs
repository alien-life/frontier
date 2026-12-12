//! The activity host's view of a console link. In the server it is frontier-shell's [`LinkHandle`]; the in-process simulation
//! (tests/sim.rs) plugs fake consoles in through the same trait, so every routing / instance path is tested without sockets.

use std::sync::Arc;

use frontier_shell::wire::{BapMessage, OutMessage, ReplySource};
use frontier_shell::LinkHandle;

/// The link is gone (closed, or its queue was full and the shell closed it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gone;

pub trait HostLink: Send + Sync + 'static {
    fn id(&self) -> frontier_instance::LinkId;
    fn conn(&self) -> &str;
    /// The gateway's SRX1 identity of the stream (or the XUID a service set): the B2 join check's player.
    fn xuid(&self) -> Option<Arc<str>>;
    /// The answer to a client request, in request order (0x06 -> 0x07).
    fn respond(&self, req: &BapMessage, outs: Vec<OutMessage>) -> Result<(), Gone>;
    /// A host message (0x09). A full link queue closes the link (ARCHITECTURE section 3): Err.
    fn push(&self, out: OutMessage) -> Result<(), Gone>;
    fn close(&self, why: &str);
}

/// frontier-shell's link.
pub struct ShellLink(pub LinkHandle);

impl HostLink for ShellLink {
    fn id(&self) -> frontier_instance::LinkId {
        frontier_instance::LinkId(self.0.id())
    }
    fn conn(&self) -> &str {
        self.0.conn()
    }
    fn xuid(&self) -> Option<Arc<str>> {
        self.0.xuid()
    }
    fn respond(&self, req: &BapMessage, outs: Vec<OutMessage>) -> Result<(), Gone> {
        self.0
            .respond(req, outs, ReplySource::Engine)
            .map_err(|_| Gone)
    }
    fn push(&self, out: OutMessage) -> Result<(), Gone> {
        self.0.push(out).map_err(|_| Gone)
    }
    fn close(&self, why: &str) {
        self.0.close(why)
    }
}
