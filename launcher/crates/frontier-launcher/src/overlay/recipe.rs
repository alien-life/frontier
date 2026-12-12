//! The overlay recipe (OVL-SHIP; written by tools/release/make_overlay_recipe.py, schema frontier-overlay-recipe/1): how to rebuild
//! each overlay delta file, byte for byte, from the player's own disc. It carries no disc bytes. Each file is the concatenation of
//! its ops, in order:
//!     [0, n]             n zero bytes
//!     [1, at, n]         n bytes of the recipe's literal pool (our own edits and the delta headers)
//!     [2, src, off, n]   n bytes of disc file sources[src] at offset off
//!     [3, job, off, n]   n bytes of decoded block decode[job] at offset off
//! Every source is checked (size, FNV-1a 64 of its first 64 KiB), every block's stored bytes (sha1) and decoded bytes (sha256), and
//! every built file (size, sha256), so a different disc or a wrong decode never reaches the install.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde::Deserialize;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::disc::DiscFs;

pub const SCHEMA: &str = "frontier-overlay-recipe/1";
const MAX_FILE: u64 = 64 << 20;
const MAX_TOTAL: u64 = 256 << 20;
const MAX_STORED: u64 = 1 << 20;
const BLOCK: u32 = 0x40000;

#[derive(Deserialize, Debug, Clone)]
pub struct Recipe {
    pub schema: String,
    pub build_id: String,
    pub dir: String,
    pub decoder: String,
    pub xex_sha1: String,
    pub sources: Vec<Source>,
    #[serde(default)]
    pub decode: Vec<Job>,
    pub files: Vec<FileRec>,
    pub literals: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Source {
    pub path: String,
    pub size: u64,
    pub head_fnv: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Job {
    pub src: usize,
    pub block: u32,
    pub offset: u64,
    pub stored: u64,
    pub sha1: String,
    pub raw_len: u32,
    pub size: u64,
    pub sha256: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct FileRec {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub ops: Vec<Vec<u64>>,
}

pub fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn fnv64(b: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for x in b {
        h = (h ^ u64::from(*x)).wrapping_mul(0x0000_0100_0000_01B3);
    }
    h
}

/// An overlay directory name: one plain component, as the manifest's XDR_CONTENT_OVERLAY (make_manifest.py OVERLAY_NAME_RE).
pub fn dir_name_ok(d: &str) -> bool {
    !d.is_empty() && d.len() <= 32 && d.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn path_ok(p: &str) -> bool {
    !p.is_empty() && p.len() <= 200 && p.split('/').all(frontier_proto::manifest::safe_name)
}

impl Recipe {
    pub fn parse(bytes: &[u8]) -> Result<Recipe, String> {
        let r: Recipe = serde_json::from_slice(bytes).map_err(|e| format!("the overlay recipe does not parse: {e}"))?;
        r.check()?;
        Ok(r)
    }

    /// Shape checks: names, indexes and sizes (before any disc read).
    pub fn check(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!("overlay recipe schema {:?} is not {SCHEMA}", self.schema));
        }
        if self.decoder != super::oodle::NAME {
            return Err(format!("overlay recipe wants decoder {:?}; this launcher has {}", self.decoder, super::oodle::NAME));
        }
        if !dir_name_ok(&self.dir) {
            return Err(format!("overlay directory name {:?} is not allowed", self.dir));
        }
        if self.files.is_empty() || self.files.len() > 64 {
            return Err("the overlay recipe lists no files (or too many)".into());
        }
        for s in &self.sources {
            if !path_ok(&s.path) {
                return Err(format!("overlay source {:?} is not allowed", s.path));
            }
        }
        for j in &self.decode {
            if j.src >= self.sources.len() || j.stored == 0 || j.stored > MAX_STORED || j.raw_len == 0 || j.raw_len > BLOCK || j.size > u64::from(j.raw_len) {
                return Err(format!("overlay decode job for block {} is not sane", j.block));
            }
        }
        let lits = self.literal_len()?;
        let mut total = 0u64;
        let mut names = std::collections::HashSet::new();
        for f in &self.files {
            if !frontier_proto::manifest::safe_name(&f.name) || !f.name.ends_with(".pkg.delta") || !names.insert(f.name.as_str()) {
                return Err(format!("overlay file name {:?} is not allowed", f.name));
            }
            if f.size > MAX_FILE {
                return Err(format!("overlay file {} is too large", f.name));
            }
            total += f.size;
            let mut n = 0u64;
            for op in &f.ops {
                let len = match (op.first(), op.len()) {
                    (Some(0), 2) => op[1],
                    (Some(1), 3) if op[1].checked_add(op[2]).is_some_and(|e| e <= lits) => op[2],
                    (Some(2), 4) if (op[1] as usize) < self.sources.len() => {
                        let s = &self.sources[op[1] as usize];
                        if op[2].checked_add(op[3]).is_none_or(|e| e > s.size) {
                            return Err(format!("overlay op past the end of {}", s.path));
                        }
                        op[3]
                    }
                    (Some(3), 4) if (op[1] as usize) < self.decode.len() => {
                        if op[2].checked_add(op[3]).is_none_or(|e| e > self.decode[op[1] as usize].size) {
                            return Err("overlay op past the end of a decoded block".into());
                        }
                        op[3]
                    }
                    _ => return Err(format!("overlay op {op:?} in {} is not valid", f.name)),
                };
                n = n.checked_add(len).ok_or("overlay op sizes overflow")?;
            }
            if n != f.size {
                return Err(format!("overlay file {}: its ops make {n} bytes, not {}", f.name, f.size));
            }
        }
        if total > MAX_TOTAL {
            return Err("the overlay is too large".into());
        }
        Ok(())
    }

    fn literal_len(&self) -> Result<u64, String> {
        Ok(self.literal_pool()?.len() as u64)
    }

    pub fn literal_pool(&self) -> Result<Vec<u8>, String> {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(&self.literals).map_err(|_| "the overlay recipe's literal pool is not base64".to_string())
    }

    pub fn needs_decoder(&self) -> bool {
        self.files.iter().any(|f| f.ops.iter().any(|o| o.first() == Some(&3)))
    }
}

/// What the build reports while it runs: (permille 0..=1000, a short line).
pub type Progress<'a> = &'a (dyn Fn(u32, &str) + Sync);

/// Builds every file of `r` from the disc image at `iso`. Returns (name, bytes), each checked against the recipe.
pub fn build(r: &Recipe, iso: &Path, progress: Progress<'_>) -> Result<Vec<(String, Vec<u8>)>, String> {
    let disc_err = |what: &str, p: crate::disc::Problem| format!("{what}: {}", p.message());
    let mut fs = DiscFs::open(iso).map_err(|p| disc_err("the disc image", p))?;
    progress(0, "Checking the disc's files");
    let mut abs = Vec::with_capacity(r.sources.len());
    for s in &r.sources {
        let (a, size) = fs.find(&s.path).map_err(|p| disc_err(&s.path, p))?;
        let head = fs.read(a, size.min(65536) as usize).map_err(|p| disc_err(&s.path, p))?;
        if size != s.size || format!("{:016x}", fnv64(&head)) != s.head_fnv {
            return Err(format!("{} on this disc is not the file the overlay was made for", s.path));
        }
        abs.push(a);
    }
    // the decoded blocks
    let mut decoded: Vec<Vec<u8>> = Vec::new();
    if r.needs_decoder() {
        progress(20, "Reading the game's decoder from your disc");
        let (xa, xs) = fs.find("default.xex").map_err(|p| disc_err("default.xex", p))?;
        let xex = fs.read(xa, xs as usize).map_err(|p| disc_err("default.xex", p))?;
        let img = super::xex::image(&xex, &r.xex_sha1)?;
        drop(xex);
        let mut stored = Vec::with_capacity(r.decode.len());
        for j in &r.decode {
            let b = fs.read(abs[j.src] + j.offset, j.stored as usize).map_err(|p| disc_err(&r.sources[j.src].path, p))?;
            if hex(&Sha1::digest(&b)) != j.sha1 {
                return Err(format!("block {} of {}: the stored bytes differ from the recipe's", j.block, r.sources[j.src].path));
            }
            stored.push(b);
        }
        let n = r.decode.len();
        let next = AtomicUsize::new(0);
        let done = AtomicUsize::new(0);
        type Slot = Mutex<Option<Result<Vec<u8>, String>>>;
        let slots: Vec<Slot> = (0..n).map(|_| Mutex::new(None)).collect();
        let workers = std::thread::available_parallelism().map(|p| p.get()).unwrap_or(2).clamp(1, 4).min(n.max(1));
        progress(50, &format!("Decoding {n} blocks of game data"));
        std::thread::scope(|sc| {
            for _ in 0..workers {
                sc.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= n {
                        break;
                    }
                    let j = &r.decode[i];
                    let res = super::oodle::decode(&img.bytes, img.base, &stored[i], j.raw_len).and_then(|d| {
                        if d.len() as u64 != j.size || hex(&Sha256::digest(&d)) != j.sha256 {
                            Err(format!("block {} of {} decoded to different bytes than the recipe's", j.block, r.sources[j.src].path))
                        } else {
                            Ok(d)
                        }
                    });
                    *slots[i].lock().unwrap() = Some(res);
                    let k = done.fetch_add(1, Ordering::SeqCst) + 1;
                    progress(50 + (k * 800 / n) as u32, &format!("Decoding game data: {k} of {n} blocks"));
                });
            }
        });
        for s in slots {
            decoded.push(s.into_inner().unwrap().unwrap_or_else(|| Err("a decode job did not run".into()))?);
        }
    }
    // the files
    progress(860, "Building the content files");
    let lits = r.literal_pool()?;
    let mut out = Vec::with_capacity(r.files.len());
    for f in &r.files {
        let mut buf = Vec::with_capacity(f.size as usize);
        for op in &f.ops {
            match op[0] {
                0 => buf.resize(buf.len() + op[1] as usize, 0),
                1 => buf.extend_from_slice(&lits[op[1] as usize..(op[1] + op[2]) as usize]),
                2 => {
                    let s = op[1] as usize;
                    let b = fs.read(abs[s] + op[2], op[3] as usize).map_err(|p| disc_err(&r.sources[s].path, p))?;
                    buf.extend_from_slice(&b);
                }
                _ => {
                    let d = &decoded[op[1] as usize];
                    buf.extend_from_slice(&d[op[2] as usize..(op[2] + op[3]) as usize]);
                }
            }
        }
        if buf.len() as u64 != f.size || hex(&Sha256::digest(&buf)) != f.sha256 {
            return Err(format!("{}: the rebuilt file differs from the recipe's (size {}, sha256 {})", f.name, buf.len(), &hex(&Sha256::digest(&buf))[..12]));
        }
        out.push((f.name.clone(), buf));
    }
    progress(950, "Content files verified");
    Ok(out)
}
