//! Stand-ins for the service crates whose constructors are not wired yet (V2 frontier-host; V4's WorldServer is wired). Each
//! takes its BAP types and answers the Python's default_reply silence (the request stays unanswered for the reply-order
//! rule), with a `bap_reply` note; the log's `unmatched`-free behaviour equals a bap-gateway rule without that engine.
//! Replaced by `frontier_host::service` / `frontier_world::service` as soon as they exist (NOTES_V1).

use std::sync::Arc;

use frontier_actor::EventBus;
use frontier_instance::WorldEvent;
use frontier_shell::{BapMessage, LinkHandle, Mounted, ReplySource, Service, ServiceCtx};

/// A named silence.
pub struct Silent(pub &'static str);

impl Service for Silent {
    fn name(&self) -> &str {
        self.0
    }
    fn handle(&self, link: &LinkHandle, msg: BapMessage) {
        let _ = link.respond(&msg, Vec::new(), ReplySource::Unanswered);
    }
}

/// STAND-IN for `frontier_host::service` (V2): 0x06 / 0x08 unanswered.
pub fn host_service(_ctx: &ServiceCtx, _bus: EventBus<WorldEvent>) -> Mounted {
    Mounted {
        types: vec![0x06, 0x08],
        service: Arc::new(Silent("activity host (stand-in)")),
    }
}
