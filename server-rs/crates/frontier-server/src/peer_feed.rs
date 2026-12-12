//! peer_watch_x360's feed (STALL-1 diagnostics; X7): frontier-host's [`PeerFeed`] (X1c's peer.rs: kinds 44 / 45 / 21 decoded, others once
//! a second, after the instance handled the message; `forget` at the instance's end) handed to frontier-social's peer watch, which writes
//! the `peer_watch` lines. Installed only when `xdr_peer_watch` is on (frontier-social then has a peer watch).

use frontier_host::peer::{PeerFeed, PeerMemberInfo, PeerObs};
use frontier_social::peer_watch::{Observation, PeerMember};
use frontier_social::PeerSink;

pub struct SocialPeerFeed(pub PeerSink);

fn member(m: &PeerMemberInfo) -> PeerMember {
    PeerMember {
        index: m.index,
        player: m.player.clone(),
        machine: m.machine.clone(),
        bubble: m.bubble,
    }
}

pub fn observation(o: &PeerObs) -> Observation {
    match o {
        PeerObs::LagSwitch(v) => Observation::LagSwitch(v.clone()),
        PeerObs::Quality(a, b, c) => Observation::Quality(*a, *b, *c),
        PeerObs::Transfer(d, s, u, q) => Observation::Transfer(*d, *s, *u, *q),
        PeerObs::Other => Observation::Other,
    }
}

impl PeerFeed for SocialPeerFeed {
    fn observe(
        &self,
        host_id: u64,
        me: &PeerMemberInfo,
        obs: &PeerObs,
        members: &[PeerMemberInfo],
        now: f64,
    ) {
        let ms: Vec<PeerMember> = members.iter().map(member).collect();
        self.0
            .observe(host_id, &member(me), &observation(obs), &ms, now);
    }
    fn forget(&self, host_id: u64) {
        self.0.forget(host_id);
    }
}
