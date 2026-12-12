//! The BAP link's cryptography (handlers/bap.py `nonce_inc`, `envelope_seal`, `envelope_open`, `Session.open` / `seal`), on
//! RustCrypto (the Python had its own AES in sre_server/aes.py, checked against FIPS-197, `openssl` and the GCM spec's cases).
//!
//! * the hello envelope (S->C 0x1A payload) = `u32 n | IV[16] | AES-128-CBC(PKCS#7(plaintext)) | HMAC-SHA256[32]`,
//!   `n = len(cipher) + 0x30`, MAC over `n | IV | cipher`; keys = sign-on reply fields 2.2 (CBC) and 2.3 (HMAC).
//!   Plaintext = GCM base nonce[12] | GCM key[16].
//! * frame type 1 = `tag[16] | AES-128-GCM(inner)`, no AAD. Nonces: server -> client = the base nonce, client -> server = the
//!   base nonce with byte 11 ^ 1; each is incremented (little endian, from byte 0) after every frame in its direction
//!   (game/BAP_SIGNIN.md; executed in research/run_bap_code.py). A frame whose tag does not verify does not advance it.

use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::Aes128;
use aes_gcm::aead::AeadInOut;
use aes_gcm::Aes128Gcm;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use thiserror::Error;

use super::frame::{encode_frame, FRAME_GCM};

pub type Key16 = [u8; 16];
pub type Nonce12 = [u8; 12];

/// handlers/bap.py `nonce_inc`: little-endian increment starting at byte 0, as the client does after each frame.
pub fn nonce_inc(nonce: &mut Nonce12) {
    for b in nonce.iter_mut() {
        *b = b.wrapping_add(1);
        if *b != 0 {
            break;
        }
    }
}

/// The client -> server nonce of a base nonce (byte 11 ^ 1).
pub fn c2s_nonce(base: &Nonce12) -> Nonce12 {
    let mut n = *base;
    n[11] ^= 1;
    n
}

/// AES-128-GCM with the detached 16-byte tag. -> (ciphertext, tag)
pub fn gcm_encrypt(
    key: &Key16,
    nonce: &Nonce12,
    plaintext: &[u8],
    aad: &[u8],
) -> (Vec<u8>, [u8; 16]) {
    let cipher = Aes128Gcm::new(&(*key).into());
    let mut buf = plaintext.to_vec();
    let nonce = aes_gcm::Nonce::<aes_gcm::aead::consts::U12>::from(*nonce);
    // encrypt cannot fail for these sizes (the only error is a message beyond GCM's 2^36-byte limit)
    let tag = match cipher.encrypt_inout_detached(&nonce, aad, buf.as_mut_slice().into()) {
        Ok(t) => t.into(),
        Err(_) => [0u8; 16],
    };
    (buf, tag)
}

/// AES-128-GCM decrypt: the plaintext, or `None` when the tag does not verify.
pub fn gcm_decrypt(
    key: &Key16,
    nonce: &Nonce12,
    ciphertext: &[u8],
    tag: &[u8; 16],
    aad: &[u8],
) -> Option<Vec<u8>> {
    let cipher = Aes128Gcm::new(&(*key).into());
    let mut buf = ciphertext.to_vec();
    let nonce = aes_gcm::Nonce::<aes_gcm::aead::consts::U12>::from(*nonce);
    let tag = aes_gcm::Tag::<aes_gcm::aead::consts::U16>::from(*tag);
    cipher
        .decrypt_inout_detached(&nonce, aad, buf.as_mut_slice().into(), &tag)
        .ok()?;
    Some(buf)
}

/// AES-128-CBC over whole blocks, no padding (sre_server/aes.py `aes_cbc_encrypt`). `None` if `data` is not whole blocks.
pub fn cbc_encrypt(key: &Key16, iv: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() % 16 != 0 {
        return None;
    }
    let aes = Aes128::new(&(*key).into());
    let mut prev = *iv;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let mut b = aes::Block::from(block);
        aes.encrypt_block(&mut b);
        prev = b.into();
        out.extend_from_slice(&prev);
    }
    Some(out)
}

/// AES-128-CBC decrypt over whole blocks, no padding (sre_server/aes.py `aes_cbc_decrypt`).
pub fn cbc_decrypt(key: &Key16, iv: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() % 16 != 0 {
        return None;
    }
    let aes = Aes128::new(&(*key).into());
    let mut prev = *iv;
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(16) {
        let mut b = aes::Block::try_from(chunk).ok()?;
        aes.decrypt_block(&mut b);
        for i in 0..16 {
            out.push(b[i] ^ prev[i]);
        }
        prev.copy_from_slice(chunk);
    }
    Some(out)
}

pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    // HMAC takes keys of any length; new_from_slice cannot fail
    let mut mac = match <Hmac<Sha256> as KeyInit>::new_from_slice(key) {
        Ok(m) => m,
        Err(_) => return [0; 32],
    };
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

pub fn hmac_sha1(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    let mut mac = match <Hmac<sha1::Sha1> as KeyInit>::new_from_slice(key) {
        Ok(m) => m,
        Err(_) => return [0; 20],
    };
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

/// Constant-time equality of two byte strings (the Python's `hmac.compare_digest`).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The sign-on reply's envelope keys (fields 2.2 and 2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopeKeys {
    pub aes_key: Key16,
    pub hmac_key: Key16,
}

/// handlers/bap.py `envelope_seal`.
pub fn envelope_seal(keys: &EnvelopeKeys, iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let pad = 16 - (plaintext.len() & 15);
    let mut padded = plaintext.to_vec();
    padded.extend(std::iter::repeat_n(pad as u8, pad));
    let cipher = cbc_encrypt(&keys.aes_key, iv, &padded).unwrap_or_default();
    let mut out = Vec::with_capacity(4 + 16 + cipher.len() + 32);
    out.extend_from_slice(&((cipher.len() + 0x30) as u32).to_be_bytes());
    out.extend_from_slice(iv);
    out.extend_from_slice(&cipher);
    let mac = hmac_sha256(&keys.hmac_key, &[&out]);
    out.extend_from_slice(&mac);
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum EnvelopeError {
    #[error("too short")]
    TooShort,
    #[error("length field")]
    LengthField,
    #[error("HMAC")]
    Hmac,
    #[error("padding")]
    Padding,
}

/// handlers/bap.py `envelope_open`: the plaintext, or the failed step (in the client's order of checks).
pub fn envelope_open(keys: &EnvelopeKeys, blob: &[u8]) -> Result<Vec<u8>, EnvelopeError> {
    if blob.len() < 4 {
        return Err(EnvelopeError::TooShort);
    }
    let n = u32::from_be_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    if n < 0x30 || (n - 0x30) % 16 != 0 || blob.len() < n + 4 {
        return Err(EnvelopeError::LengthField);
    }
    let size = n - 0x30;
    let (head, mac) = (&blob[..0x14 + size], &blob[0x14 + size..0x34 + size]);
    if !ct_eq(&hmac_sha256(&keys.hmac_key, &[head]), mac) {
        return Err(EnvelopeError::Hmac);
    }
    let iv: [u8; 16] = blob[4..0x14]
        .try_into()
        .map_err(|_| EnvelopeError::LengthField)?;
    let plain = cbc_decrypt(&keys.aes_key, &iv, &blob[0x14..0x14 + size])
        .ok_or(EnvelopeError::LengthField)?;
    let pad = plain.last().copied().unwrap_or(0) as usize;
    if !(1..=16).contains(&pad)
        || pad > plain.len()
        || plain[plain.len() - pad..]
            .iter()
            .any(|&b| b as usize != pad)
    {
        return Err(EnvelopeError::Padding);
    }
    Ok(plain[..plain.len() - pad].to_vec())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum OpenError {
    #[error("encrypted frame shorter than tag + inner header")]
    Short,
    #[error("GCM tag does not verify with this connection's key and the expected nonce")]
    Tag,
}

/// Which end of the link a [`GcmSession`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Server,
    Client,
}

/// The AES-128-GCM layer of one BAP link: one key, a nonce counter per direction.
#[derive(Clone)]
pub struct GcmSession {
    key: Key16,
    /// next nonce of the frames this end opens
    rx: Nonce12,
    /// next nonce of the frames this end seals
    tx: Nonce12,
    opened: u64,
    sealed: u64,
}

impl std::fmt::Debug for GcmSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GcmSession")
            .field("opened", &self.opened)
            .field("sealed", &self.sealed)
            .finish_non_exhaustive()
    }
}

impl GcmSession {
    /// handlers/bap.py `Session.start_gcm` for the server; the client's view swaps the directions.
    pub fn new(side: Side, key: Key16, base_nonce: Nonce12) -> Self {
        let (rx, tx) = match side {
            Side::Server => (c2s_nonce(&base_nonce), base_nonce),
            Side::Client => (base_nonce, c2s_nonce(&base_nonce)),
        };
        Self {
            key,
            rx,
            tx,
            opened: 0,
            sealed: 0,
        }
    }

    /// Opens the payload of a type-1 frame (`tag | ciphertext`) into the inner message. The receive nonce advances only when
    /// the tag verifies (handlers/bap.py: a failed frame is logged as `bap_decrypt_failed` and the next one tried with the
    /// same nonce).
    pub fn open(&mut self, payload: &[u8]) -> Result<Vec<u8>, OpenError> {
        if payload.len() < 16 + 6 {
            return Err(OpenError::Short);
        }
        let tag: [u8; 16] = payload[..16].try_into().map_err(|_| OpenError::Short)?;
        let plain =
            gcm_decrypt(&self.key, &self.rx, &payload[16..], &tag, b"").ok_or(OpenError::Tag)?;
        nonce_inc(&mut self.rx);
        self.opened += 1;
        Ok(plain)
    }

    /// Seals an inner message into a whole type-1 frame and advances the send nonce.
    pub fn seal(&mut self, inner: &[u8]) -> Vec<u8> {
        let (cipher, tag) = gcm_encrypt(&self.key, &self.tx, inner, b"");
        nonce_inc(&mut self.tx);
        self.sealed += 1;
        let mut payload = Vec::with_capacity(16 + cipher.len());
        payload.extend_from_slice(&tag);
        payload.extend_from_slice(&cipher);
        encode_frame(FRAME_GCM, &payload)
    }

    /// Frames opened so far (the Python's `c2s_count` on the server).
    pub fn opened(&self) -> u64 {
        self.opened
    }

    pub fn sealed(&self) -> u64 {
        self.sealed
    }

    pub fn key(&self) -> &Key16 {
        &self.key
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unhex;

    fn h(s: &str) -> Vec<u8> {
        unhex(s).unwrap()
    }

    /// selftest.py `aes_gcm`: test cases 1-4 of the GCM specification (AES-128).
    #[test]
    fn gcm_spec_cases() {
        let (_, tag) = gcm_encrypt(&[0; 16], &[0; 12], b"", b"");
        assert_eq!(crate::hex(&tag), "58e2fccefa7e3061367f1d57a4e7455a");
        let (c, t) = gcm_encrypt(&[0; 16], &[0; 12], &[0; 16], b"");
        assert_eq!(
            (crate::hex(&c), crate::hex(&t)),
            (
                "0388dace60b6a392f328c2b971b2fe78".into(),
                "ab6e47d42cec13bdf53a67b21257bddf".into()
            )
        );
        let key: Key16 = h("feffe9928665731c6d6a8f9467308308").try_into().unwrap();
        let nonce: Nonce12 = h("cafebabefacedbaddecaf888").try_into().unwrap();
        let plain = h("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255");
        let (c, t) = gcm_encrypt(&key, &nonce, &plain, b"");
        assert!(crate::hex(&c).starts_with("42831ec2217774244b7221b784d0d49c"));
        assert_eq!(crate::hex(&t), "4d5c2af327cd64a62cf35abd2ba6fab4");
        assert_eq!(gcm_decrypt(&key, &nonce, &c, &t, b"").unwrap(), plain);
        assert!(gcm_decrypt(&key, &nonce, &c, &[0; 16], b"").is_none());
        let aad = h("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        assert_eq!(
            crate::hex(&gcm_encrypt(&key, &nonce, &plain[..60], &aad).1),
            "5bc94fbc3221a5db94fae95ae7121a47"
        );
    }

    /// selftest.py `aes_cbc`: the FIPS-197 appendix C.1 example.
    #[test]
    fn cbc_fips() {
        let key: Key16 = (0..16).collect::<Vec<u8>>().try_into().unwrap();
        let out = cbc_encrypt(&key, &[0; 16], &h("00112233445566778899aabbccddeeff")).unwrap();
        assert_eq!(crate::hex(&out), "69c4e0d86a7b0430d8cdb78070b4c55a");
        let data: Vec<u8> = (0..144u8).map(|i| i.wrapping_mul(7)).collect();
        let iv = [9u8; 16];
        assert_eq!(
            cbc_decrypt(&key, &iv, &cbc_encrypt(&key, &iv, &data).unwrap()).unwrap(),
            data
        );
        assert!(cbc_encrypt(&key, &iv, &[1, 2, 3]).is_none());
    }

    #[test]
    fn nonces() {
        let mut n = [0xFF, 0xFF, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        nonce_inc(&mut n);
        assert_eq!(n[..3], [0, 0, 2]);
        let mut all = [0xFF; 12];
        nonce_inc(&mut all);
        assert_eq!(all, [0; 12]);
        assert_eq!(c2s_nonce(&[0; 12])[11], 1);
    }

    #[test]
    fn envelope_round_trip_and_errors() {
        let keys = EnvelopeKeys {
            aes_key: [3; 16],
            hmac_key: [5; 16],
        };
        let env = envelope_seal(&keys, &[7; 16], &[1; 28]);
        assert_eq!(env.len(), 84);
        assert_eq!(envelope_open(&keys, &env).unwrap(), vec![1; 28]);
        let mut bad = env.clone();
        bad[30] ^= 1;
        assert_eq!(envelope_open(&keys, &bad), Err(EnvelopeError::Hmac));
        assert_eq!(
            envelope_open(&keys, &env[..3]),
            Err(EnvelopeError::TooShort)
        );
        assert_eq!(
            envelope_open(&keys, &env[..40]),
            Err(EnvelopeError::LengthField)
        );
        let other = EnvelopeKeys {
            aes_key: [4; 16],
            hmac_key: [5; 16],
        };
        assert_eq!(envelope_open(&other, &env), Err(EnvelopeError::Padding));
    }

    #[test]
    fn session_directions() {
        let mut server = GcmSession::new(Side::Server, [9; 16], [1; 12]);
        let mut client = GcmSession::new(Side::Client, [9; 16], [1; 12]);
        let f = client.seal(b"\x00\x79\x00\x00\x00\x01");
        assert_eq!(server.open(&f[6..]).unwrap(), b"\x00\x79\x00\x00\x00\x01");
        // replay: the nonce moved on, the same frame no longer opens and does not move it again
        assert_eq!(server.open(&f[6..]), Err(OpenError::Tag));
        let f2 = client.seal(b"\x00\xfa\x00\x00\x00\x02");
        assert!(server.open(&f2[6..]).is_ok());
        let r = server.seal(b"\x00\xfb\x00\x00\x00\x02\x00\xc8");
        assert_eq!(
            client.open(&r[6..]).unwrap(),
            b"\x00\xfb\x00\x00\x00\x02\x00\xc8"
        );
        assert_eq!(server.open(&[0; 10]), Err(OpenError::Short));
    }
}
