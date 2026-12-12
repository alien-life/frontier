//! ServerRE CX1 (WP L, PLAN_CX1 I4): the game's own crash folder in a crash report v2.
//!
//! On a fatal error (RELEASE_VHALT and the like) the game writes `cache1:\temp\crash_folder\crash_folder_<YYYYMMDD_HHMMSS>\`
//! (crash_info.txt, report_in_progress.txt, active_packages.txt, bug_screenshot.bmp, processing.metadata.xml, crash_archive.zip).
//! Xenia mounts `cache1:` as the host directory `cache1` relative to its working directory (`HostPathDevice("\\CACHE1", "cache1")`,
//! xenia_main.cc, --mount_cache=true from the manifest), and the launcher starts Xenia in its storage directory (session.rs
//! `current_dir(&storage)`), so the folder is `<data>/storage/cache1/temp/crash_folder/` on every OS:
//! Linux `~/.local/share/the-frontier[-staging]/storage/...`, Windows `%LOCALAPPDATA%\TheFrontier[Staging]\storage\...`.
//! The stamp in the folder's name is the guest clock, which is UTC here (crash_info.txt: timezone_seconds_offset_from_UTC: 0).

use std::path::{Path, PathBuf};

/// Text parts are cut to this size.
const TEXT_MAX: u64 = 16 << 10;
/// The thumbnail's box.
pub const THUMB_W: u32 = 640;
pub const THUMB_H: u32 = 360;
/// The largest BMP read (a 1280x720 32-bit screenshot is 3.6 MB).
const BMP_MAX: u64 = 64 << 20;

/// The crash folder's directory under the launcher's storage directory.
pub fn crash_root(storage: &Path) -> PathBuf {
    storage.join("cache1").join("temp").join("crash_folder")
}

/// "crash_folder_20261030_014024" -> unix seconds (UTC).
pub fn folder_time(name: &str) -> Option<i64> {
    let s = name.strip_prefix("crash_folder_")?;
    let (d, t) = s.split_once('_')?;
    if d.len() != 8 || t.len() < 6 || !d.bytes().chain(t.bytes().take(6)).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = |s: &str| s.parse::<i64>().ok();
    let (y, m, dd) = (n(&d[..4])?, n(&d[4..6])?, n(&d[6..8])?);
    let (hh, mm, ss) = (n(&t[..2])?, n(&t[2..4])?, n(&t[4..6])?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&dd) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // days from civil (Howard Hinnant)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + dd - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86400 + hh * 3600 + mm * 60 + ss)
}

fn mtime_unix(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs() as i64)
}

/// The newest crash folder written during the session (its name's stamp or its modification time at or after `since`, both
/// UTC; 5 s of slack for the clocks).
pub fn newest_folder(root: &Path, since: i64) -> Option<PathBuf> {
    let rd = std::fs::read_dir(root).ok()?;
    rd.flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let stamp = folder_time(&name);
            let t = stamp.or_else(|| mtime_unix(&e.path()))?;
            let fresh = t >= since - 5 || mtime_unix(&e.path()).is_some_and(|m| m >= since - 5);
            (name.starts_with("crash_folder_") && fresh).then(|| (t, e.path()))
        })
        .max_by_key(|x| x.0)
        .map(|x| x.1)
}

/// What the game said in crash_info.txt: the halt and its information ("RELEASE_VHALT", "Injecting an update ...").
pub fn halt_of(crash_info: &str) -> Option<(String, String)> {
    let mut lines = crash_info.lines();
    let mut halt = String::new();
    let mut info = String::new();
    while let Some(l) = lines.next() {
        match l.trim() {
            "halt:" => halt = lines.next().unwrap_or("").trim().to_string(),
            "halt information:" => info = lines.next().unwrap_or("").trim().to_string(),
            _ => {}
        }
    }
    (!halt.is_empty() || !info.is_empty()).then_some((halt, info))
}

/// The package names of active_packages.txt ("Name: packages\360_ui_core_000a_0.pkg"), one per line.
pub fn package_names(active: &str) -> String {
    let mut out = String::new();
    for l in active.lines() {
        if let Some(n) = l.trim().strip_prefix("Name:") {
            out.push_str(n.trim());
            out.push('\n');
        }
    }
    out
}

/// The game's crash folder, read for a report.
#[derive(Clone, Debug, Default)]
pub struct GameCrash {
    /// The folder's name ("crash_folder_20261030_014024").
    pub folder: String,
    /// (part name, text, bytes on disk).
    pub texts: Vec<(String, String, u64)>,
    /// (halt, halt information) from crash_info.txt.
    pub halt: Option<(String, String)>,
    /// The thumbnail (PNG) of bug_screenshot.bmp.
    pub screenshot: Option<Vec<u8>>,
    /// Why there is no thumbnail: "none" (no bmp), "black" (every pixel black: the emulator does not capture the picture),
    /// "unreadable".
    pub screenshot_note: String,
}

fn read_text(p: &Path) -> Option<(String, u64)> {
    use std::io::Read as _;
    let f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    let mut buf = Vec::new();
    f.take(TEXT_MAX).read_to_end(&mut buf).ok()?;
    Some((String::from_utf8_lossy(&buf).into_owned(), len))
}

/// Reads the folder: crash_info.txt, the package names, report_in_progress.txt and a thumbnail of bug_screenshot.bmp.
pub fn read_folder(dir: &Path) -> GameCrash {
    let mut g = GameCrash { folder: dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), ..Default::default() };
    if let Some((t, l)) = read_text(&dir.join("crash_info.txt")) {
        g.halt = halt_of(&t);
        g.texts.push(("game_crash_info.txt".into(), t, l));
    }
    if let Some((t, l)) = read_text_full(&dir.join("active_packages.txt")) {
        g.texts.push(("game_packages.txt".into(), package_names(&t), l));
    }
    if let Some((t, l)) = read_text(&dir.join("report_in_progress.txt")) {
        g.texts.push(("game_report_in_progress.txt".into(), t, l));
    }
    let bmp = dir.join("bug_screenshot.bmp");
    match std::fs::metadata(&bmp) {
        Err(_) => g.screenshot_note = "none".into(),
        Ok(m) if m.len() > BMP_MAX => g.screenshot_note = "unreadable".into(),
        Ok(_) => match std::fs::read(&bmp).ok().and_then(|b| decode_bmp(&b)) {
            None => g.screenshot_note = "unreadable".into(),
            Some(img) if img.is_black() => g.screenshot_note = "black".into(),
            Some(img) => match png(&img.thumbnail(THUMB_W, THUMB_H)) {
                Some(p) => g.screenshot = Some(p),
                None => g.screenshot_note = "unreadable".into(),
            },
        },
    }
    g
}

/// active_packages.txt is about 12 KB; read up to 256 KB of it (only the names are sent).
fn read_text_full(p: &Path) -> Option<(String, u64)> {
    use std::io::Read as _;
    let f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    let mut buf = Vec::new();
    f.take(256 << 10).read_to_end(&mut buf).ok()?;
    Some((String::from_utf8_lossy(&buf).into_owned(), len))
}

// ---- the screenshot -------------------------------------------------------------------------------------------------------

/// An RGB picture, 8 bits a channel, rows top first.
#[derive(Clone, Debug, PartialEq)]
pub struct Rgb {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl Rgb {
    /// Every pixel (nearly) black: the game's capture holds nothing.
    pub fn is_black(&self) -> bool {
        self.px.iter().all(|&b| b < 4)
    }

    /// Box-filtered down to fit `bw` x `bh` (aspect kept; never enlarged).
    pub fn thumbnail(&self, bw: u32, bh: u32) -> Rgb {
        let s = (bw as f64 / self.w as f64).min(bh as f64 / self.h as f64).min(1.0);
        let (tw, th) = (((self.w as f64 * s).round() as u32).max(1), ((self.h as f64 * s).round() as u32).max(1));
        let mut px = Vec::with_capacity((tw * th * 3) as usize);
        for ty in 0..th {
            let (y0, y1) = ((ty as u64 * self.h as u64 / th as u64) as u32, (((ty as u64 + 1) * self.h as u64).div_ceil(th as u64)) as u32);
            for tx in 0..tw {
                let (x0, x1) = ((tx as u64 * self.w as u64 / tw as u64) as u32, (((tx as u64 + 1) * self.w as u64).div_ceil(tw as u64)) as u32);
                let mut acc = [0u64; 3];
                let mut n = 0u64;
                for y in y0..y1.min(self.h) {
                    let row = (y * self.w * 3) as usize;
                    for x in x0..x1.min(self.w) {
                        let i = row + (x * 3) as usize;
                        acc[0] += self.px[i] as u64;
                        acc[1] += self.px[i + 1] as u64;
                        acc[2] += self.px[i + 2] as u64;
                        n += 1;
                    }
                }
                let n = n.max(1);
                px.extend(acc.iter().map(|a| ((a + n / 2) / n) as u8));
            }
        }
        Rgb { w: tw, h: th, px }
    }
}

fn u16le(b: &[u8], o: usize) -> Option<u32> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?) as u32)
}
fn u32le(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// A 24- or 32-bit uncompressed BMP (BI_RGB, or BI_BITFIELDS with byte-aligned masks) -> RGB. The game's own header has a wrong
/// file size field (0x36), so only the info header and the pixel offset are trusted.
pub fn decode_bmp(b: &[u8]) -> Option<Rgb> {
    if b.get(..2)? != b"BM" {
        return None;
    }
    let off = u32le(b, 10)? as usize;
    let hsz = u32le(b, 14)?;
    if hsz < 40 {
        return None;
    }
    let w = u32le(b, 18)? as i32;
    let hraw = u32le(b, 22)? as i32;
    let bpp = u16le(b, 28)?;
    let comp = u32le(b, 30)?;
    if w <= 0 || hraw == 0 || w > 8192 || hraw.unsigned_abs() > 8192 || !(bpp == 24 || bpp == 32) {
        return None;
    }
    let (w, h, top_down) = (w as u32, hraw.unsigned_abs(), hraw < 0);
    // channel byte positions in a pixel: (r, g, b)
    let mut pos = (2usize, 1usize, 0usize);
    match comp {
        0 => {}
        3 | 6 if bpp == 32 => {
            let masks = (u32le(b, 54)?, u32le(b, 58)?, u32le(b, 62)?);
            let at = |m: u32| -> Option<usize> { [0xFFu32, 0xFF00, 0xFF_0000, 0xFF00_0000].iter().position(|&x| x == m) };
            pos = (at(masks.0)?, at(masks.1)?, at(masks.2)?);
        }
        _ => return None,
    }
    let bypp = (bpp / 8) as usize;
    let stride = (w as usize * bypp).div_ceil(4) * 4;
    if b.len() < off + stride * h as usize {
        return None;
    }
    let mut px = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h as usize {
        let src_row = if top_down { y } else { h as usize - 1 - y };
        let row = &b[off + src_row * stride..off + src_row * stride + w as usize * bypp];
        for p in row.chunks_exact(bypp) {
            px.extend_from_slice(&[p[pos.0], p[pos.1], p[pos.2]]);
        }
    }
    Some(Rgb { w, h, px })
}

/// The picture as a PNG.
pub fn png(img: &Rgb) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, img.w, img.h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::High);
        let mut w = e.write_header().ok()?;
        w.write_image_data(&img.px).ok()?;
        w.finish().ok()?;
    }
    Some(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A synthetic BMP: `bpp` 24 or 32, bottom-up unless `top_down`; pixel (x, y) = (x, y, x ^ y) mod 256.
    pub fn synthetic_bmp(w: u32, h: u32, bpp: u16, top_down: bool) -> Vec<u8> {
        let bypp = (bpp / 8) as usize;
        let stride = (w as usize * bypp).div_ceil(4) * 4;
        let mut b = Vec::new();
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&0x36u32.to_le_bytes()); // wrong on purpose, as the game writes it
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&(if top_down { -(h as i32) } else { h as i32 }).to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&bpp.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for row in 0..h {
            let y = if top_down { row } else { h - 1 - row };
            let mut r = Vec::with_capacity(stride);
            for x in 0..w {
                let (rr, gg, bb) = (x as u8, y as u8, (x ^ y) as u8);
                r.extend_from_slice(&[bb, gg, rr]);
                if bypp == 4 {
                    r.push(0xFF);
                }
            }
            r.resize(stride, 0);
            b.extend_from_slice(&r);
        }
        b
    }

    #[test]
    fn bmp_decodes_and_shrinks() {
        for (bpp, td) in [(24, false), (32, true), (32, false), (24, true)] {
            let img = decode_bmp(&synthetic_bmp(13, 7, bpp, td)).unwrap_or_else(|| panic!("{bpp} {td}"));
            assert_eq!((img.w, img.h), (13, 7));
            for (x, y) in [(0u32, 0u32), (12, 0), (5, 6), (12, 6)] {
                let i = ((y * 13 + x) * 3) as usize;
                assert_eq!(&img.px[i..i + 3], &[x as u8, y as u8, (x ^ y) as u8], "{bpp} {td} ({x},{y})");
            }
            assert!(!img.is_black());
        }
        // 1280x720 (the game's size) -> 640x360, each pixel the mean of its 2x2 block
        let big = decode_bmp(&synthetic_bmp(1280, 720, 32, true)).unwrap();
        let t = big.thumbnail(THUMB_W, THUMB_H);
        assert_eq!((t.w, t.h), (640, 360));
        let at = |x: u32, y: u32| &t.px[((y * 640 + x) * 3) as usize..((y * 640 + x) * 3 + 3) as usize];
        // block (2x..2x+1, 2y..2y+1): r = 2x + 0.5 -> rounds up, g = 2y + 0.5
        assert_eq!(&at(3, 5)[..2], &[7, 11]);
        let p = png(&t).unwrap();
        assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
        // a 4:3 picture fits the box by height; a small one is not enlarged
        let t43 = Rgb { w: 800, h: 600, px: vec![9; 800 * 600 * 3] }.thumbnail(THUMB_W, THUMB_H);
        assert_eq!((t43.w, t43.h), (480, 360));
        assert_eq!(Rgb { w: 10, h: 10, px: vec![9; 300] }.thumbnail(THUMB_W, THUMB_H).w, 10);
        // broken input is refused, not a panic
        let mut cut = synthetic_bmp(13, 7, 24, false);
        cut.truncate(100);
        assert!(decode_bmp(&cut).is_none());
        assert!(decode_bmp(b"BMxx").is_none());
        let mut rle = synthetic_bmp(4, 4, 24, false);
        rle[30] = 1;
        assert!(decode_bmp(&rle).is_none());
    }

    #[test]
    fn folder_names_and_text() {
        assert_eq!(folder_time("crash_folder_20261030_014024"), Some(1_793_324_424));
        assert_eq!(crate::crash::stamp(1_793_324_424), "20261030T014024Z");
        assert_eq!(folder_time("crash_folder_2026103_014024"), None);
        assert_eq!(folder_time("other_20261030_014024"), None);
        let info = "stack:\nsession_id:\nFri_x\nhalt:\n  RELEASE_VHALT\nhalt information:\n  Injecting an update into gameworld with a blank update mask.\nfatal error detected\n";
        assert_eq!(halt_of(info), Some(("RELEASE_VHALT".into(), "Injecting an update into gameworld with a blank update mask.".into())));
        assert_eq!(halt_of("nothing"), None);
        let pk = "---Loaded package---\nName: packages\\360_ui_core_000a_0.pkg\nBuilt by content farm: yes\n---Loaded package---\nName: packages\\360_globals_0157_0.pkg\n";
        assert_eq!(package_names(pk), "packages\\360_ui_core_000a_0.pkg\npackages\\360_globals_0157_0.pkg\n");
    }

    #[test]
    fn newest_folder_of_the_session() {
        let root = std::env::temp_dir().join(format!("frontier_game_crash_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for n in ["crash_folder_20261020_001902", "crash_folder_20261030_014024", "crash_folder_20261030_013000", "junk"] {
            std::fs::create_dir_all(root.join(n)).unwrap();
        }
        let since = folder_time("crash_folder_20261030_013453").unwrap();
        assert_eq!(newest_folder(&root, since).unwrap().file_name().unwrap(), "crash_folder_20261030_014024");
        // nothing written during a later session (the folders' mtimes are now, so ask from the future)
        assert!(newest_folder(&root, crate::crash::now_unix() + 3600).is_none());
        // a black screenshot (what Xenia gives today) is left out and named
        let d = root.join("crash_folder_20261030_014024");
        std::fs::write(d.join("crash_info.txt"), "halt:\n  RELEASE_VHALT\n").unwrap();
        let mut black = synthetic_bmp(64, 36, 32, true);
        for b in &mut black[54..] {
            *b = 0;
        }
        std::fs::write(d.join("bug_screenshot.bmp"), &black).unwrap();
        let g = read_folder(&d);
        assert_eq!((g.screenshot.is_none(), g.screenshot_note.as_str()), (true, "black"));
        assert_eq!(g.halt.as_ref().unwrap().0, "RELEASE_VHALT");
        std::fs::write(d.join("bug_screenshot.bmp"), synthetic_bmp(64, 36, 24, false)).unwrap();
        let g = read_folder(&d);
        assert!(g.screenshot.as_ref().is_some_and(|p| p.starts_with(b"\x89PNG")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
