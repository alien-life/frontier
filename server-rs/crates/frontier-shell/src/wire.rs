//! The wire layer is W1's frontier-connect (ARCHITECTURE.md section 4). This module adapts it to the shell:
//!
//! - the BAP link's sans-IO state machine is [`SignInServer`]: it decrypts, answers the sign-in, applies the client's
//!   reply-order rule and seals, all with one GCM session. It therefore lives in the link actor (the reader only frames:
//!   decode -> [`Frame`] -> mailbox). ARCHITECTURE.md section 3 drew the open on the reader; one owner for both nonce
//!   counters and the reply order is what the protocol needs (NOTES_W4 W4-5), and GCM open costs microseconds.
//! - [`BapMessage`]: a decrypted client message as services see it (W1's [`Inbound`] + when its frame arrived).
//! - [`OsEntropy`]: W1's `Entropy` over the OS generator.
//! - [`sign_in_config`]: the `bap-gateway` rule settings -> [`SignInConfig`] (handlers/bap.py DEFAULTS, same keys).
//! - [`SignonRef`]: the sign-on registry shared by the HTTP sign-on path (writer) and every BAP link (reader).

use std::io::Read;
use std::sync::{Arc, RwLock};

use tokio::time::Instant;

pub use frontier_connect::bap::{
    message_name, BapDecoder, Credentials, Decoded, EnvelopeKeys, Frame, Hello, Inbound,
    InnerHeader, LinkOutput, OutMessage, ReplySource, Role, SignInClient, SignInConfig,
    SignInServer, SignonRegistry,
};
pub use frontier_connect::sniff::{sniff, Sniff, SniffConfig};
pub use frontier_connect::srx1::{parse_preamble, parse_srx1, PreambleParse, Srx1, Xuid};
pub use frontier_connect::{Entropy, Note};

use crate::config::RuleSettings;

/// A client message after sign-in decryption: what the router and the services get.
#[derive(Debug, Clone)]
pub struct BapMessage {
    pub inbound: Inbound,
    /// When the reader had the frame's last byte (the link stats' wait is measured from here).
    pub arrived: Instant,
}

impl BapMessage {
    pub fn msg(&self) -> u16 {
        self.inbound.header.msg
    }
    pub fn id(&self) -> u32 {
        self.inbound.header.id
    }
    pub fn payload(&self) -> &[u8] {
        &self.inbound.payload
    }
}

/// The sign-on registry, shared: the HTTP sign-on writes a token's keys, a link's hello reads them.
pub type SignonRef = Arc<RwLock<SignonRegistry>>;

/// R1-7: the sign-on tokens kept (the oldest beyond go). A console uses its token within seconds of its sign-on (the BAP hello);
/// a world has 6-8 players, staging a few dozen, each signing on once per boot: 4096 is ample headroom, and a keep-alive loop of
/// sign-ons no longer grows the process for its life (~150 B per entry: <= ~600 KiB).
pub const SIGNON_MAX_ENTRIES: usize = 4096;

/// The process's sign-on registry, bounded to [`SIGNON_MAX_ENTRIES`].
pub fn new_signon_ref() -> SignonRef {
    let mut r = SignonRegistry::new();
    r.max_entries = Some(SIGNON_MAX_ENTRIES);
    Arc::new(RwLock::new(r))
}

/// Read access for `SignInServer::on_frame` (a poisoned lock reads as empty).
pub struct SharedCredentials<'a>(pub &'a SignonRef);

impl Credentials for SharedCredentials<'_> {
    fn by_token(&self, token: &[u8]) -> Option<EnvelopeKeys> {
        self.0.read().ok().and_then(|r| r.by_token(token))
    }
    fn latest(&self) -> Option<EnvelopeKeys> {
        self.0.read().ok().and_then(|r| r.latest())
    }
}

/// W1's `Entropy` from the kernel (`/dev/urandom`). Used for the hello's GCM key, base nonce and envelope IV only.
pub struct OsEntropy;

impl Entropy for OsEntropy {
    fn fill(&mut self, out: &mut [u8]) {
        let ok = std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(out))
            .is_ok();
        if !ok {
            // no /dev/urandom (not Linux): SipHash with the process's random keys over a counter and the clock
            use std::hash::{BuildHasher, Hasher};
            let state = std::collections::hash_map::RandomState::new();
            for (i, chunk) in out.chunks_mut(8).enumerate() {
                let mut h = state.build_hasher();
                h.write_usize(i);
                h.write_u128(
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_nanos()),
                );
                let v = h.finish().to_le_bytes();
                chunk.copy_from_slice(&v[..chunk.len()]);
            }
        }
    }
}

fn hex_bytes<const N: usize>(s: Option<&str>) -> Option<[u8; N]> {
    let s = s?.trim();
    if s.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// handlers/bap.py DEFAULTS -> W1's SignInConfig (keys: envelope_aes_key_hex, envelope_hmac_key_hex, unknown_token,
/// gcm_key_hex, gcm_nonce_hex, envelope_iv_hex, hello_status, hello_frame_type, encrypt_replies, ordered_replies, role,
/// log_keys, max_log_bytes).
pub fn sign_in_config(s: &RuleSettings) -> SignInConfig {
    use frontier_connect::bap::signin::{RoleSetting, UnknownToken};
    let d = SignInConfig::default();
    let envelope_keys = match (
        hex_bytes::<16>(s.str("envelope_aes_key_hex")),
        hex_bytes::<16>(s.str("envelope_hmac_key_hex")),
    ) {
        (Some(aes_key), Some(hmac_key)) => Some(EnvelopeKeys { aes_key, hmac_key }),
        _ => None,
    };
    SignInConfig {
        envelope_keys,
        unknown_token: if s.str("unknown_token") == Some("silence") {
            UnknownToken::Silence
        } else {
            UnknownToken::Latest
        },
        gcm_key: hex_bytes(s.str("gcm_key_hex")),
        gcm_nonce: hex_bytes(s.str("gcm_nonce_hex")),
        envelope_iv: hex_bytes(s.str("envelope_iv_hex")),
        hello_status: s.i64("hello_status", i64::from(d.hello_status)) as u16,
        hello_frame_type: s.i64("hello_frame_type", i64::from(d.hello_frame_type)) as u8,
        encrypt_replies: s.flag("encrypt_replies", d.encrypt_replies),
        ordered_replies: s.flag("ordered_replies", d.ordered_replies),
        reply_order_wait_s: s.f64("reply_order_wait_s", d.reply_order_wait_s).max(0.0),
        role: match s.str("role") {
            Some("gateway") => RoleSetting::Gateway,
            Some("activity_host") | Some("activity-host") | Some("activityhost") => {
                RoleSetting::ActivityHost
            }
            _ => RoleSetting::Auto,
        },
        log_keys: s.flag("log_keys", d.log_keys),
        max_log_bytes: s.i64("max_log_bytes", d.max_log_bytes as i64).max(0) as usize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_map_onto_sign_in_config() {
        let m = json!({"gcm_key_hex": "000102030405060708090a0b0c0d0e0f", "ordered_replies": false, "role": "gateway",
                       "envelope_aes_key_hex": "00".repeat(16), "envelope_hmac_key_hex": "11".repeat(16), "hello_status": 500});
        let c = sign_in_config(&RuleSettings(m.as_object()));
        assert_eq!(
            c.gcm_key,
            Some([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15])
        );
        assert!(!c.ordered_replies && c.encrypt_replies);
        assert_eq!(c.hello_status, 500);
        assert_eq!(c.envelope_keys.unwrap().hmac_key, [0x11; 16]);
        let d = sign_in_config(&RuleSettings(None));
        assert!(d.gcm_key.is_none() && d.ordered_replies);
        let mut e = OsEntropy;
        let (mut a, mut b) = ([0u8; 16], [0u8; 16]);
        e.fill(&mut a);
        e.fill(&mut b);
        assert_ne!(a, b);
    }
}
