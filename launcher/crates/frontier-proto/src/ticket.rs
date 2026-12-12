//! The website's game tickets: `ft1.<payload b64url>.<signature b64url>`, an Ed25519 signature over the ASCII bytes
//! "ft1." + payload (website/src/lib/accounts.ts). Payload: {"v":1,"aid","xuid","tag","vip","iat","exp","jti"}.

use base64::Engine as _;
use serde::{Deserialize, Serialize};

const PREFIX: &str = "ft1.";
/// Clock skew allowed between the website and the gateway, seconds.
pub const SKEW: i64 = 60;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Claims {
    pub v: u32,
    pub aid: u64,
    pub xuid: String,
    pub tag: String,
    pub vip: String,
    pub iat: i64,
    pub exp: i64,
    #[serde(default)]
    pub jti: String,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum TicketError {
    #[error("not a game ticket")]
    Format,
    #[error("the ticket's signature is not the website's")]
    Signature,
    #[error("the ticket has expired")]
    Expired,
    #[error("the ticket is not valid yet")]
    NotYet,
    #[error("the ticket's identity is malformed")]
    Identity,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

/// Splits a ticket into (signed bytes, payload, signature) without checking it.
fn split(t: &str) -> Result<(&str, Vec<u8>, Vec<u8>), TicketError> {
    let rest = t.strip_prefix(PREFIX).ok_or(TicketError::Format)?;
    let dot = rest.find('.').ok_or(TicketError::Format)?;
    let payload = b64().decode(&rest[..dot]).map_err(|_| TicketError::Format)?;
    let sig = b64().decode(&rest[dot + 1..]).map_err(|_| TicketError::Format)?;
    Ok((&t[..PREFIX.len() + dot], payload, sig))
}

/// The claims without verification (the launcher shows the expiry; it never trusts them for anything else).
pub fn peek(t: &str) -> Result<Claims, TicketError> {
    let (_, payload, _) = split(t)?;
    serde_json::from_slice(&payload).map_err(|_| TicketError::Format)
}

/// Verifies signature, time window and identity shape. `key` is the website's raw 32-byte Ed25519 public key.
pub fn verify(t: &str, key: &[u8; 32], now: i64) -> Result<Claims, TicketError> {
    let (signed, payload, sig) = split(t)?;
    let vk = ed25519_dalek::VerifyingKey::from_bytes(key).map_err(|_| TicketError::Signature)?;
    let sig = ed25519_dalek::Signature::from_slice(&sig).map_err(|_| TicketError::Signature)?;
    vk.verify_strict(signed.as_bytes(), &sig).map_err(|_| TicketError::Signature)?;
    let c: Claims = serde_json::from_slice(&payload).map_err(|_| TicketError::Format)?;
    if c.v != 1 {
        return Err(TicketError::Format);
    }
    if now > c.exp + SKEW {
        return Err(TicketError::Expired);
    }
    if now + SKEW < c.iat {
        return Err(TicketError::NotYet);
    }
    let xuid_ok = c.xuid.len() == 16 && c.xuid.starts_with("0009") && c.xuid.chars().all(|ch| ch.is_ascii_hexdigit());
    let vip_ok = crate::parse_ipv4(&c.vip).is_some_and(crate::is_virtual);
    let tag_ok = !c.tag.is_empty() && c.tag.len() <= 15;
    if !(xuid_ok && vip_ok && tag_ok) {
        return Err(TicketError::Identity);
    }
    Ok(c)
}

/// Makes a ticket (tests and the gateway's dev mode; the website signs the real ones).
pub fn sign(c: &Claims, key: &ed25519_dalek::SigningKey) -> String {
    use ed25519_dalek::Signer as _;
    let payload = b64().encode(serde_json::to_vec(c).expect("claims serialise"));
    let signed = format!("{PREFIX}{payload}");
    let sig = key.sign(signed.as_bytes());
    format!("{signed}.{}", b64().encode(sig.to_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(now: i64) -> Claims {
        Claims { v: 1, aid: 1, xuid: "0009F10000000001".into(), tag: "Guardian".into(), vip: "10.99.0.3".into(), iat: now, exp: now + 600, jti: "ab".into() }
    }

    #[test]
    fn sign_verify() {
        let sk = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let t = sign(&claims(1000), &sk);
        assert_eq!(verify(&t, &pk, 1100).unwrap().tag, "Guardian");
        assert_eq!(verify(&t, &pk, 1000 + 600 + SKEW + 1), Err(TicketError::Expired));
        assert_eq!(verify(&t, &pk, 1000 - SKEW - 1), Err(TicketError::NotYet));
        let other = ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]).verifying_key().to_bytes();
        assert_eq!(verify(&t, &other, 1100), Err(TicketError::Signature));
        // a changed payload breaks the signature
        let mut parts: Vec<&str> = t.splitn(3, '.').collect();
        let forged = b64().encode(serde_json::to_vec(&Claims { tag: "Other".into(), ..claims(1000) }).unwrap());
        parts[1] = &forged;
        assert_eq!(verify(&parts.join("."), &pk, 1100), Err(TicketError::Signature));
        assert_eq!(peek(&t).unwrap().aid, 1);
        assert_eq!(verify("nope", &pk, 0), Err(TicketError::Format));
    }

    #[test]
    fn identity_checked() {
        let sk = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let t = sign(&Claims { vip: "192.168.1.2".into(), ..claims(1000) }, &sk);
        assert_eq!(verify(&t, &pk, 1000), Err(TicketError::Identity));
    }
}
