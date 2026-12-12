//! The player's own default.xex -> the game's code image in memory (OVL-SHIP), for the block decoder (oodle.rs). The XEX is
//! read from the player's disc, decrypted with the console's public retail key (the same step every Xbox 360 emulator does) and
//! laid out by its basic-compression block list. The image is never written anywhere.

use aes::cipher::{BlockCipherDecrypt, KeyInit};
use sha1::{Digest, Sha1};

/// The Xbox 360 retail XEX key (public; Xenia's xex_module.cc carries the same 16 bytes).
const RETAIL_KEY: [u8; 16] = [0x20, 0xB1, 0x85, 0xA5, 0x9D, 0x28, 0xFD, 0xC3, 0x40, 0x58, 0x3F, 0xBB, 0x08, 0x96, 0xBF, 0x91];

pub struct Image {
    pub base: u32,
    pub bytes: Vec<u8>,
}

fn be32(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4).map(|x| u32::from_be_bytes([x[0], x[1], x[2], x[3]])).ok_or_else(|| "the boot file is cut short".to_string())
}

/// `xex` = default.xex's bytes; `want_sha1` = the build's known hash (hex), checked first.
pub fn image(xex: &[u8], want_sha1: &str) -> Result<Image, String> {
    let sha: String = Sha1::digest(xex).iter().map(|b| format!("{b:02x}")).collect();
    if sha != want_sha1 {
        return Err(format!("the disc's boot file is not build 41375's (sha1 {})", &sha[..12]));
    }
    if xex.get(0..4) != Some(b"XEX2") {
        return Err("the boot file is not an XEX2".into());
    }
    let pe_off = be32(xex, 8)? as usize;
    let sec_off = be32(xex, 16)? as usize;
    let count = be32(xex, 20)? as usize;
    let mut ffi = None;
    for i in 0..count.min(64) {
        if be32(xex, 24 + i * 8)? == 0x3FF {
            ffi = Some(be32(xex, 28 + i * 8)? as usize);
        }
    }
    let ffi = ffi.ok_or("the boot file has no file-format header")?;
    let info_size = be32(xex, ffi)? as usize;
    let fmt = be32(xex, ffi + 4)?;
    if fmt != 0x0001_0001 {
        return Err(format!("unexpected boot-file format {fmt:08x} (encrypted + basic compression expected)"));
    }
    let img_size = be32(xex, sec_off + 4)? as usize;
    let load = be32(xex, sec_off + 0x110)?;
    let key = xex.get(sec_off + 0x150..sec_off + 0x160).ok_or("the boot file is cut short")?;
    if img_size > 64 << 20 || pe_off >= xex.len() || !(8..=4096).contains(&info_size) {
        return Err("the boot file's header is not sane".into());
    }
    // the session key, then AES-128-CBC (IV 0) over the whole body
    let retail = aes::Aes128Dec::new_from_slice(&RETAIL_KEY).map_err(|_| "key")?;
    let mut sk = aes::Block::try_from(key).map_err(|_| "key")?;
    retail.decrypt_block(&mut sk);
    let cipher = aes::Aes128Dec::new_from_slice(&sk).map_err(|_| "key")?;
    let body = &xex[pe_off..];
    let n = body.len() / 16 * 16;
    let mut data = body[..n].to_vec();
    let mut prev = [0u8; 16];
    for chunk in data.as_chunks_mut::<16>().0 {
        let c = *chunk;
        let mut b = aes::Block::try_from(&c[..]).map_err(|_| "block")?;
        cipher.decrypt_block(&mut b);
        for i in 0..16 {
            chunk[i] = b[i] ^ prev[i];
        }
        prev = c;
    }
    let mut out = Vec::with_capacity(img_size);
    let mut p = 0usize;
    for i in 0..(info_size - 8) / 8 {
        let ds = be32(xex, ffi + 8 + i * 8)? as usize;
        let zs = be32(xex, ffi + 12 + i * 8)? as usize;
        let d = data.get(p..p + ds).ok_or("the boot file's block list runs past its data")?;
        out.extend_from_slice(d);
        p += ds;
        out.resize(out.len() + zs, 0);
    }
    if out.len() > img_size || !out.starts_with(b"MZ") {
        return Err("the boot file did not decrypt to an image (wrong key or damaged)".into());
    }
    out.resize(img_size, 0);
    Ok(Image { base: load, bytes: out })
}
