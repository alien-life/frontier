//! Recognises the player's own Xbox 360 disc image from its bytes, in place (port of bundle/launcher/disc/disc.go): a few
//! sectors and the boot executable are read; nothing is copied, extracted or sent anywhere.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use sha1::{Digest, Sha1};

const SECTOR: u64 = 2048;
const MAGIC: &[u8] = b"MICROSOFT*XBOX*MEDIA";
/// Game partition offsets: plain xiso, XGD2, XGD3, XGD1.
const PARTITIONS: [u64; 4] = [0, 0xFD9_0000, 0x208_0000, 0x1830_0000];

/// The one build the server speaks (build 41375; values from the project's own disc, FINDINGS X-series).
pub struct Known {
    pub title_id: u32,
    pub media_id: &'static str,
    pub xex_size: u64,
    pub xex_sha1: &'static str,
    pub min_image: u64,
}

pub const BUILD_41375: Known = Known {
    title_id: crate::config::TITLE_ID,
    media_id: "088f3e06",
    xex_size: 21_315_584,
    xex_sha1: "a00532ecc3bcbba6f4f3836be15e3bb1968e7f45",
    min_image: 1 << 30,
};

#[derive(Debug, Clone)]
pub struct Verdict {
    pub layout: &'static str,
    pub title_id: u32,
    pub media_id: String,
    pub xex_sha1: String,
    pub image_size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    TooSmall,
    ReadError,
    NotXboxDisc,
    OtherDiscFormat,
    Container,
    NoBootFile,
    WrongTitle,
    WrongBuild,
    Truncated,
    HashMismatch,
}

impl Problem {
    /// What the player reads: short, and says what to do.
    pub fn message(self) -> &'static str {
        match self {
            Problem::TooSmall => "That file is far too small to be a disc image (the right one is about 8.7 GB).",
            Problem::ReadError => "The file could not be read. Is it still copying, or on a drive that went away?",
            Problem::NotXboxDisc => "That is not an Xbox 360 disc image. Use the .iso made from your own disc.",
            Problem::OtherDiscFormat => "That looks like a PS3 or DVD image. This needs the Xbox 360 disc.",
            Problem::Container => "That is an archive or a download package, not a plain disc image. Unpack it, or make a plain .iso of your disc.",
            Problem::NoBootFile => "The image has no boot file. It is damaged or not a game disc.",
            Problem::WrongTitle => "That is an Xbox 360 disc, but not the game this server runs.",
            Problem::WrongBuild => "Right game, different release. This server runs build 41375 of the disc.",
            Problem::Truncated => "The image is cut short (a copy or download stopped early). Copy it again.",
            Problem::HashMismatch => "The image's boot file does not match build 41375 (damaged image, or patched).",
        }
    }
}

fn read_at(f: &mut File, off: u64, n: usize) -> Result<Vec<u8>, Problem> {
    f.seek(SeekFrom::Start(off)).map_err(|_| Problem::ReadError)?;
    let mut b = vec![0u8; n];
    f.read_exact(&mut b).map_err(|_| Problem::ReadError)?;
    Ok(b)
}

struct Entry {
    name: String,
    sector: u32,
    size: u32,
    dir: bool,
}

fn read_dir(f: &mut File, part: u64, sec: u32, size: u32) -> Result<Vec<Entry>, Problem> {
    if size == 0 || size > 1 << 24 {
        return Err(Problem::NoBootFile);
    }
    let data = read_at(f, part + u64::from(sec) * SECTOR, size as usize)?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![0usize];
    // in-order walk of the XDVDFS binary tree (left, node, right); order does not matter for a lookup
    while let Some(off) = stack.pop() {
        if !seen.insert(off) || off + 14 > data.len() {
            continue;
        }
        let le16 = |o: usize| u16::from_le_bytes([data[o], data[o + 1]]);
        let le32 = |o: usize| u32::from_le_bytes([data[o], data[o + 1], data[o + 2], data[o + 3]]);
        let (left, right) = (le16(off), le16(off + 2));
        if left == 0xFFFF && right == 0xFFFF {
            continue;
        }
        let nl = data[off + 13] as usize;
        if off + 14 + nl > data.len() {
            continue;
        }
        out.push(Entry {
            name: String::from_utf8_lossy(&data[off + 14..off + 14 + nl]).into_owned(),
            sector: le32(off + 4),
            size: le32(off + 8),
            dir: data[off + 12] & 0x10 != 0,
        });
        if left != 0 {
            stack.push(left as usize * 4);
        }
        if right != 0 {
            stack.push(right as usize * 4);
        }
    }
    Ok(out)
}

/// OVL-SHIP: the image's files by path ("default.xex", "packages/<name>"), read in place for the content-overlay recipe
/// (overlay/recipe.rs). Nothing is copied or extracted: callers read the byte ranges a recipe names.
pub struct DiscFs {
    f: File,
    part: u64,
    size: u64,
    root: (u32, u32),
    dirs: std::collections::HashMap<String, Vec<(String, u64, u64, bool)>>,
}

impl DiscFs {
    pub fn open(path: &Path) -> Result<DiscFs, Problem> {
        let mut f = File::open(path).map_err(|_| Problem::ReadError)?;
        let size = f.metadata().map_err(|_| Problem::ReadError)?.len();
        let mut part = None;
        for off in PARTITIONS {
            if off + 32 * SECTOR + MAGIC.len() as u64 <= size && read_at(&mut f, off + 32 * SECTOR, MAGIC.len()).is_ok_and(|b| b == MAGIC) {
                part = Some(off);
                break;
            }
        }
        let part = part.ok_or(Problem::NotXboxDisc)?;
        let vd = read_at(&mut f, part + 32 * SECTOR, 0x20)?;
        let rsec = u32::from_le_bytes([vd[0x14], vd[0x15], vd[0x16], vd[0x17]]);
        let rsize = u32::from_le_bytes([vd[0x18], vd[0x19], vd[0x1a], vd[0x1b]]);
        Ok(DiscFs { f, part, size, root: (rsec, rsize), dirs: Default::default() })
    }

    fn listing(&mut self, dir: &str, sec: u32, size: u32) -> Result<&Vec<(String, u64, u64, bool)>, Problem> {
        if !self.dirs.contains_key(dir) {
            let v = read_dir(&mut self.f, self.part, sec, size)?
                .into_iter()
                .map(|e| (e.name, u64::from(e.sector), u64::from(e.size), e.dir))
                .collect();
            self.dirs.insert(dir.to_string(), v);
        }
        Ok(&self.dirs[dir])
    }

    /// (absolute offset in the image, size) of the file at `path` (components separated by '/', compared without case).
    pub fn find(&mut self, path: &str) -> Result<(u64, u64), Problem> {
        let (mut sec, mut size) = self.root;
        let mut dir = String::new();
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        for (i, name) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            let e = self
                .listing(&dir.clone(), sec, size)?
                .iter()
                .find(|e| e.0.eq_ignore_ascii_case(name) && e.3 != last)
                .cloned()
                .ok_or(Problem::NoBootFile)?;
            if last {
                let abs = self.part + e.1 * SECTOR;
                if abs + e.2 > self.size {
                    return Err(Problem::Truncated);
                }
                return Ok((abs, e.2));
            }
            dir = format!("{dir}/{name}");
            (sec, size) = (e.1 as u32, e.2 as u32);
        }
        Err(Problem::NoBootFile)
    }

    /// `n` bytes at absolute image offset `abs`.
    pub fn read(&mut self, abs: u64, n: usize) -> Result<Vec<u8>, Problem> {
        read_at(&mut self.f, abs, n)
    }

    /// Reads the 0x140-byte header of every `.pkg` file under `packages/` in place.
    pub fn package_headers(&mut self) -> Result<Vec<(String, u64, Vec<u8>)>, Problem> {
        let (rsec, rsize) = self.root;
        let pk = self
            .listing("", rsec, rsize)?
            .iter()
            .find(|e| e.3 && e.0.eq_ignore_ascii_case("packages"))
            .cloned()
            .ok_or(Problem::NoBootFile)?;
        let entries: Vec<(String, u64, u64, bool)> = self
            .listing("/packages", pk.1 as u32, pk.2 as u32)?
            .iter()
            .filter(|e| !e.3 && e.0.to_ascii_lowercase().ends_with(".pkg"))
            .cloned()
            .collect();
        let mut out = Vec::with_capacity(entries.len());
        for (name, sec, size, _) in entries {
            let abs = self.part + sec * SECTOR;
            if abs + 0x140 > self.size {
                return Err(Problem::Truncated);
            }
            let hdr = read_at(&mut self.f, abs, 0x140)?;
            out.push((name, size, hdr));
        }
        Ok(out)
    }
}

/// Checks the image at `path`. `progress` gets 0..=1000 while the boot executable is hashed.
pub fn verify(path: &Path, k: &Known, progress: &AtomicU32) -> Result<Verdict, Problem> {
    let mut f = File::open(path).map_err(|_| Problem::ReadError)?;
    let size = f.metadata().map_err(|_| Problem::ReadError)?.len();
    if size < k.min_image {
        return Err(Problem::TooSmall);
    }
    let head = read_at(&mut f, 0, 4096)?;
    const CONTAINERS: [&[u8]; 11] = [b"LIVE", b"PIRS", b"CON ", b"PK\x03\x04", b"7z\xBC\xAF", b"Rar!", b"CISO", b"RVZ\x01", b"WIA\x01", b"\x1f\x8b", b"\x28\xB5\x2F\xFD"];
    if CONTAINERS.iter().any(|m| head.starts_with(m)) {
        return Err(Problem::Container);
    }
    let mut part = None;
    for off in PARTITIONS {
        if off + 32 * SECTOR + MAGIC.len() as u64 > size {
            continue;
        }
        if read_at(&mut f, off + 32 * SECTOR, MAGIC.len()).is_ok_and(|b| b == MAGIC) {
            part = Some(off);
            break;
        }
    }
    let Some(part) = part else {
        if read_at(&mut f, 0x8001, 5).is_ok_and(|b| b == b"CD001") {
            return Err(Problem::OtherDiscFormat);
        }
        return Err(Problem::NotXboxDisc);
    };
    let vd = read_at(&mut f, part + 32 * SECTOR, 0x20)?;
    let rsec = u32::from_le_bytes([vd[0x14], vd[0x15], vd[0x16], vd[0x17]]);
    let rsize = u32::from_le_bytes([vd[0x18], vd[0x19], vd[0x1a], vd[0x1b]]);
    let root = read_dir(&mut f, part, rsec, rsize)?;
    let xex = root.iter().find(|e| e.name == "default.xex" && !e.dir).ok_or(Problem::NoBootFile)?;
    let base = part + u64::from(xex.sector) * SECTOR;
    if base + u64::from(xex.size) > size {
        return Err(Problem::Truncated);
    }
    let h = read_at(&mut f, base, 0x400)?;
    if !h.starts_with(b"XEX2") {
        return Err(Problem::NoBootFile);
    }
    let be32 = |b: &[u8], o: usize| u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let count = be32(&h, 20) as usize;
    let mut exec = None;
    for i in 0..count {
        let o = 24 + i * 8;
        if o + 8 > h.len() {
            break;
        }
        if be32(&h, o) == 0x40006 {
            exec = Some(be32(&h, o + 4));
        }
    }
    let exec = exec.ok_or(Problem::NoBootFile)?;
    let e = read_at(&mut f, base + u64::from(exec), 0x18)?;
    let media_id: String = e[0..4].iter().map(|b| format!("{b:02x}")).collect();
    let title_id = be32(&e, 12);
    let layout = match part {
        0 => "xiso",
        0xFD9_0000 => "XGD2",
        0x208_0000 => "XGD3",
        _ => "XGD1",
    };
    if title_id != k.title_id {
        return Err(Problem::WrongTitle);
    }
    // the boot executable's SHA-1, read in 1 MB pieces
    f.seek(SeekFrom::Start(base)).map_err(|_| Problem::ReadError)?;
    let mut hs = Sha1::new();
    let mut left = u64::from(xex.size);
    let total = left.max(1);
    let mut buf = vec![0u8; 1 << 20];
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        f.read_exact(&mut buf[..n]).map_err(|_| Problem::ReadError)?;
        hs.update(&buf[..n]);
        left -= n as u64;
        progress.store(((total - left) * 1000 / total) as u32, Ordering::Relaxed);
    }
    let xex_sha1: String = hs.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if u64::from(xex.size) != k.xex_size || xex_sha1 != k.xex_sha1 {
        return Err(if media_id != k.media_id { Problem::WrongBuild } else { Problem::HashMismatch });
    }
    Ok(Verdict { layout, title_id, media_id, xex_sha1, image_size: size })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_and_foreign_files_are_refused() {
        let d = std::env::temp_dir().join(format!("frontier-disc-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("small.iso");
        std::fs::write(&p, b"hello").unwrap();
        let prog = AtomicU32::new(0);
        assert_eq!(verify(&p, &BUILD_41375, &prog).unwrap_err(), Problem::TooSmall);
        // a sparse 1 GiB file starting with a zip magic
        let z = d.join("zip.iso");
        {
            let f = File::create(&z).unwrap();
            f.set_len(1 << 30).unwrap();
            use std::io::Write as _;
            (&f).write_all(b"PK\x03\x04").unwrap();
        }
        assert_eq!(verify(&z, &BUILD_41375, &prog).unwrap_err(), Problem::Container);
        let n = d.join("zero.iso");
        File::create(&n).unwrap().set_len(1 << 30).unwrap();
        assert_eq!(verify(&n, &BUILD_41375, &prog).unwrap_err(), Problem::NotXboxDisc);
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// The real disc, when present (never copied: read in place). XDR_TEST_DISC=<path>.
    #[test]
    fn real_disc_when_available() {
        let Some(p) = std::env::var_os("XDR_TEST_DISC") else { return };
        let prog = AtomicU32::new(0);
        let v = verify(Path::new(&p), &BUILD_41375, &prog).expect("the project's disc passes");
        assert_eq!(v.title_id, 0x4156_08F8);
        assert_eq!(prog.load(Ordering::Relaxed), 1000);
    }
}
