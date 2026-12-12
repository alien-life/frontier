//! What a replay must rewrite in the recorded client messages so a server that assigns its own values accepts them
//! (NOTES_V3 V3-3). Pure: learn pairs (recorded value, this server's value) from the replies, apply them to outgoing payloads.
//!
//! - Sign-on token and envelope keys: not rewritten in place - the replay signs on itself and the BAP hello carries ITS token
//!   (the hello and the sign-in exchange are rebuilt, the recorded ones are not sent; see client.rs).
//! - Host / session ids (u64): the 0x07 manager reply's host id; it reappears in 0x08's header u64, in the join request (+0x8),
//!   in the 0x10 ahp request. Learned per 0x07, substituted as 8 big-endian bytes anywhere in a client payload.
//! - The XUID (platform id, 8 bytes) and the derived account id, only when a session is cloned under another XUID (load runs).
//! - Membership generations echoed by kind 36: the client acks the generation of the k-th membership it received; the replay
//!   sends the generation of the k-th membership THIS server sent on that link (or the newest one when fewer arrived).

use frontier_ah::envelope::parse_client_notification;
use std::collections::HashMap;

#[derive(Debug, Default, Clone)]
pub struct Rewriter {
    subst: HashMap<u64, u64>,
    /// counts of applied substitutions (for the report)
    pub applied: u64,
}

impl Rewriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// The server gave `replay` where the recording had `recorded`.
    pub fn learn(&mut self, recorded: u64, replay: u64) {
        if recorded != replay && recorded != 0 {
            self.subst.insert(recorded, replay);
        }
    }

    pub fn pairs(&self) -> usize {
        self.subst.len()
    }

    pub fn map_u64(&mut self, v: u64) -> u64 {
        match self.subst.get(&v) {
            Some(&n) => {
                self.applied += 1;
                n
            }
            None => v,
        }
    }

    /// Replaces every learned 8-byte big-endian value in `buf` (non-overlapping, left to right).
    pub fn apply(&mut self, buf: &mut [u8]) {
        if self.subst.is_empty() || buf.len() < 8 {
            return;
        }
        let mut i = 0;
        while i + 8 <= buf.len() {
            let mut w = [0u8; 8];
            w.copy_from_slice(&buf[i..i + 8]);
            if let Some(&n) = self.subst.get(&u64::from_be_bytes(w)) {
                buf[i..i + 8].copy_from_slice(&n.to_be_bytes());
                self.applied += 1;
                i += 8;
            } else {
                i += 1;
            }
        }
    }
}

/// Per activity-host link: the generations of the memberships the recording's server sent, and those this server sent.
#[derive(Debug, Default, Clone)]
pub struct Generations {
    pub recorded: Vec<u32>,
    pub replay: Vec<u32>,
    pub rewritten: u64,
}

impl Generations {
    pub fn new(recorded: Vec<u32>) -> Self {
        Self {
            recorded,
            ..Self::default()
        }
    }

    /// The generation to echo for a recorded ack of `g`.
    pub fn map(&self, g: u32) -> u32 {
        let Some(k) = self.recorded.iter().position(|&r| r == g) else {
            return self.replay.last().copied().unwrap_or(g);
        };
        self.replay
            .get(k)
            .or(self.replay.last())
            .copied()
            .unwrap_or(g)
    }

    /// Rewrites a BAP 0x08 payload in place when it is a kind-36 membership ack (body = u32 generation, big-endian).
    pub fn rewrite_ack(&mut self, payload: &mut [u8]) -> bool {
        let (kind, body_len) = match parse_client_notification(payload) {
            Ok(n) => (n.kind, n.body.len()),
            Err(_) => return false,
        };
        if kind != 36 || body_len < 4 {
            return false;
        }
        let at = payload.len() - body_len;
        let mut w = [0u8; 4];
        w.copy_from_slice(&payload[at..at + 4]);
        let old = u32::from_be_bytes(w);
        let new = self.map(old);
        if new != old {
            payload[at..at + 4].copy_from_slice(&new.to_be_bytes());
            self.rewritten += 1;
        }
        true
    }
}

/// A XUID as the 8 bytes the client puts in payloads (the 360 platform id's first 8 bytes).
pub fn parse_xuid(hex: &str) -> Option<u64> {
    u64::from_str_radix(hex, 16).ok()
}

/// The account id the Python derives for a XUID never seen before (gamestate.auto_account_id over the 36-byte platform id).
pub fn account_id_for(xuid: u64) -> u64 {
    let pid = frontier_connect::srx1::Xuid(xuid).platform_id();
    frontier_connect::bap::link::auto_account_id(&pid)
}

/// A session cloned under another XUID: the platform id and the account id map to the clone's.
pub fn clone_pairs(rw: &mut Rewriter, recorded_xuid: u64, clone_xuid: u64) {
    rw.learn(recorded_xuid, clone_xuid);
    rw.learn(account_id_for(recorded_xuid), account_id_for(clone_xuid));
}

#[cfg(test)]
mod tests {
    use super::*;
    use frontier_ah::envelope::build_client_notification;

    #[test]
    fn substitutes_u64_values_anywhere() {
        let mut rw = Rewriter::new();
        rw.learn(0x030016CB8D07A4E5, 0x0300000000000042);
        rw.learn(5, 5); // equal: nothing to learn
        assert_eq!(rw.pairs(), 1);
        let mut join = hex("d7f14b3b030016cb8d07a4e502000a63000c0000030016cb8d07a4e5");
        rw.apply(&mut join);
        assert_eq!(
            join,
            hex("d7f14b3b030000000000004202000a63000c00000300000000000042")
        );
        assert_eq!(rw.applied, 2);
        assert_eq!(rw.map_u64(0x030016CB8D07A4E5), 0x0300000000000042);
        assert_eq!(rw.map_u64(7), 7);
        let mut short = vec![1, 2, 3];
        rw.apply(&mut short);
        assert_eq!(short, [1, 2, 3]);
    }

    #[test]
    fn membership_acks_follow_this_servers_generations() {
        let mut g = Generations::new(vec![1, 2, 3, 9]);
        g.replay = vec![1, 4];
        assert_eq!(g.map(1), 1);
        assert_eq!(g.map(2), 4);
        assert_eq!(g.map(9), 4, "fewer memberships arrived: the newest");
        assert_eq!(g.map(77), 4, "unknown recorded generation: the newest");
        let mut p = build_client_notification(36, Some(0), &2u32.to_be_bytes());
        assert!(g.rewrite_ack(&mut p));
        assert_eq!(&p[p.len() - 4..], &4u32.to_be_bytes());
        let mut p2 = build_client_notification(36, None, &1u32.to_be_bytes());
        assert!(g.rewrite_ack(&mut p2));
        assert_eq!(&p2[p2.len() - 4..], &1u32.to_be_bytes());
        let mut other = build_client_notification(21, Some(0), &[0u8; 6]);
        let before = other.clone();
        assert!(!g.rewrite_ack(&mut other));
        assert_eq!(other, before);
        assert_eq!(g.rewritten, 1);
        let empty = Generations::new(vec![]);
        assert_eq!(empty.map(3), 3);
    }

    #[test]
    fn clones_map_xuid_and_account() {
        // the account id of the platform id 0009F1000000000A on staging (login body + ws_reply 503 account_id,
        // 20261020T0021Z-stg-freeze; gamestate.auto_account_id gives the same)
        assert_eq!(account_id_for(0x0009F1000000000A), 72197623438676080);
        assert_eq!(account_id_for(0x0009F10000000009), 72186910129229314);
        let mut rw = Rewriter::new();
        clone_pairs(&mut rw, 0x0009F10000000009, 0x0009F1FF00000001);
        assert_eq!(
            rw.map_u64(72186910129229314),
            account_id_for(0x0009F1FF00000001)
        );
        let mut ids = hex("000101ff0009f10000000009");
        rw.apply(&mut ids);
        assert_eq!(ids, hex("000101ff0009f1ff00000001"));
    }

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
}
