//! ServerRE CX1 (WP L, research/playtest/pt_20261030/PLAN_CX1.md I6): the launcher's filter of Xenia's log for a crash report v2.
//! The session's whole log on disk (xenia.1.log, then xenia.log) is read line by line; the noise lines of I6 are dropped and
//! counted, `Unimplemented XLIVEBASE message` is kept once per (app, msg), and the last RAW_LINES lines stay raw (unfiltered: they
//! surround the crash). The part `xenia.filtered.log` starts with a header that counts what was dropped.

use std::collections::{HashSet, VecDeque};
use std::io::BufRead as _;
use std::path::Path;

/// The newest lines kept as Xenia wrote them.
pub const RAW_LINES: usize = 2000;
/// The most filtered text held while reading (the oldest filtered lines beyond it are cut and counted).
const HOLD: usize = 24 << 20;
/// The longest line kept (a death note is at most 16 KB).
const LINE_MAX: usize = 20 << 10;

/// I6's noise patterns: (substring, the header's name for it).
pub const NOISE: [(&str, &str); 8] = [
    ("VdSwap(", "VdSwap"),
    ("Created tiled", "tiled texture"),
    ("Loaded tiled", "tiled texture"),
    ("Begin viz query", "viz query"),
    ("End viz query", "viz query"),
    ("HostPathDevice::ResolvePath", "ResolvePath"),
    ("Added handle:", "handle"),
    ("Removed handle:", "handle"),
];
const XLIVE: &str = "Unimplemented XLIVEBASE message ";

/// The noise class of a line (an index into the header's counters), or None.
pub fn noise(s: &str) -> Option<&'static str> {
    NOISE.iter().find(|(p, _)| s.contains(p)).map(|(_, n)| *n)
}

/// The (app, msg) key of an XLIVEBASE line: the text after the marker up to the first argument.
fn xlive_key(s: &str) -> Option<String> {
    let rest = &s[s.find(XLIVE)? + XLIVE.len()..];
    Some(rest.split(", arg").next().unwrap_or(rest).trim().to_string())
}

#[derive(Debug, Default)]
pub struct Filtered {
    /// Lines and bytes read from the files.
    pub lines_read: u64,
    pub bytes_read: u64,
    pub files: Vec<String>,
    /// Dropped lines per noise name (in NOISE order, names merged).
    pub dropped: Vec<(&'static str, u64)>,
    pub xlive_repeats: u64,
    pub xlive_kinds: usize,
    /// Filtered lines (older than the raw tail) cut while reading, beyond HOLD.
    pub cut_lines: u64,
    filtered: VecDeque<String>,
    filtered_bytes: usize,
    pub raw: VecDeque<String>,
}

impl Filtered {
    fn count(&mut self, name: &'static str) {
        if let Some(c) = self.dropped.iter_mut().find(|c| c.0 == name) {
            c.1 += 1;
        } else {
            self.dropped.push((name, 1));
        }
    }

    /// The part's text within `budget` bytes: the header, the newest filtered lines that fit, the raw tail (its oldest lines
    /// cut first when the raw tail alone is larger than half the budget). (text, the filtered lines left out for the budget).
    pub fn render(&self, budget: usize) -> (String, u64) {
        let raw_cap = budget / 2;
        let mut raw: Vec<&String> = Vec::new();
        let mut raw_bytes = 0usize;
        for l in self.raw.iter().rev() {
            if raw_bytes + l.len() + 1 > raw_cap && !raw.is_empty() {
                break;
            }
            raw_bytes += l.len() + 1;
            raw.push(l);
        }
        raw.reverse();
        let raw_cut = self.raw.len() - raw.len();
        let room = budget.saturating_sub(raw_bytes + 1024);
        let mut take = 0usize;
        let mut used = 0usize;
        for l in self.filtered.iter().rev() {
            if used + l.len() + 1 > room {
                break;
            }
            used += l.len() + 1;
            take += 1;
        }
        let left_out = (self.filtered.len() - take) as u64 + self.cut_lines;
        let dropped = self.dropped.iter().map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>().join(", ");
        let mut out = String::with_capacity(used + raw_bytes + 1024);
        out.push_str(&format!(
            "# xenia.filtered.log (launcher filter, PLAN_CX1 I6): {} lines, {} bytes read from {}\n",
            self.lines_read,
            self.bytes_read,
            if self.files.is_empty() { "nothing".to_string() } else { self.files.join(" + ") }
        ));
        out.push_str(&format!(
            "# dropped: {}{}XLIVEBASE repeats {} ({} kinds kept once)\n",
            dropped,
            if dropped.is_empty() { "" } else { ", " },
            self.xlive_repeats,
            self.xlive_kinds
        ));
        out.push_str(&format!("# left out for size: the oldest {left_out} filtered lines; raw tail: {} lines ({raw_cut} cut)\n", raw.len()));
        for l in self.filtered.iter().skip(self.filtered.len() - take) {
            out.push_str(l);
            out.push('\n');
        }
        out.push_str(&format!("# ---- raw tail: the last {} lines as Xenia wrote them ----\n", raw.len()));
        for l in raw {
            out.push_str(l);
            out.push('\n');
        }
        (out, left_out)
    }
}

/// Reads `files` (oldest first; missing ones are skipped) through the filter.
pub fn filter_files(files: &[&Path]) -> Filtered {
    let mut f = Filtered::default();
    let mut xlive_seen: HashSet<String> = HashSet::new();
    for p in files {
        let Ok(fh) = std::fs::File::open(p) else { continue };
        f.files.push(p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        let rd = std::io::BufReader::with_capacity(1 << 16, fh);
        for line in rd.split(b'\n') {
            let Ok(mut line) = line else { break };
            f.lines_read += 1;
            f.bytes_read += line.len() as u64 + 1;
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            line.truncate(LINE_MAX);
            let s = String::from_utf8_lossy(&line).into_owned();
            f.raw.push_back(s);
            if f.raw.len() <= RAW_LINES {
                continue;
            }
            // the oldest raw line leaves the raw tail: through the filter
            let old = f.raw.pop_front().unwrap_or_default();
            if let Some(n) = noise(&old) {
                f.count(n);
                continue;
            }
            if let Some(k) = xlive_key(&old) {
                if !xlive_seen.insert(k) {
                    f.xlive_repeats += 1;
                    continue;
                }
            }
            f.filtered_bytes += old.len() + 1;
            f.filtered.push_back(old);
            while f.filtered_bytes > HOLD {
                if let Some(x) = f.filtered.pop_front() {
                    f.filtered_bytes -= x.len() + 1;
                    f.cut_lines += 1;
                }
            }
        }
    }
    f.xlive_kinds = xlive_seen.len();
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_lines_are_named() {
        // as alpha.8 logged them (prod report 20261030T033732Z-a2-28a0def7, xenia.log)
        assert_eq!(noise("i> F80000F8 VdSwap(BFB5DCCC, 705AF950, FFCA3008, 705AF9A0, BEEF0001)"), Some("VdSwap"));
        assert_eq!(noise("G> F8000004 Created tiled 512x512x1 2D k_DXT4_5 texture with 10 packed mip levels"), Some("tiled texture"));
        assert_eq!(noise("i> F8000004 Begin viz query"), Some("viz query"));
        assert_eq!(noise("d> 00000F14 HostPathDevice::ResolvePath(scratch/x)"), Some("ResolvePath"));
        assert_eq!(noise("d> 0000002C Added handle:F8000064 for N2xe6kernel3xam10XamSessionE"), Some("handle"));
        assert_eq!(noise("!> F80000E8 ==== CRASH DUMP ===="), None);
        assert_eq!(noise("i> F8000004 Created linear 64x64x1 2D k_8_8_8_8 texture with 1 unpacked mip levels"), None);
        assert_eq!(xlive_key("w> F80000AC Unimplemented XLIVEBASE message app=FFFE07D1, msg=00058007, arg1=7004A1E0, arg2=00000000").as_deref(), Some("app=FFFE07D1, msg=00058007"));
    }

    #[test]
    fn filter_keeps_the_raw_tail_and_counts() {
        let dir = std::env::temp_dir().join(format!("frontier_logfilter_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut old = String::new();
        let mut cur = String::new();
        for i in 0..3000 {
            old.push_str(&format!("i> F80000F8 VdSwap({i:08X})\ni> 00001000 useful old {i}\n"));
        }
        for i in 0..5000 {
            cur.push_str(&format!("w> F80000AC Unimplemented XLIVEBASE message app=FFFE07D1, msg=0005800{}, arg1={i:08X}\n", i % 3));
            cur.push_str(&format!("G> F8000004 Created tiled 64x64 texture {i}\n"));
            cur.push_str(&format!("i> 00002000 useful new {i}\n"));
        }
        std::fs::write(dir.join("xenia.1.log"), &old).unwrap();
        std::fs::write(dir.join("xenia.log"), &cur).unwrap();
        let f = filter_files(&[&dir.join("xenia.1.log"), &dir.join("xenia.log"), &dir.join("missing.log")]);
        assert_eq!(f.lines_read, 6000 + 15000);
        assert_eq!(f.files, ["xenia.1.log", "xenia.log"]);
        assert_eq!(f.raw.len(), RAW_LINES);
        assert_eq!(f.xlive_kinds, 3);
        let (t, left) = f.render(64 << 20);
        assert_eq!(left, 0);
        let mut lines = t.lines();
        assert!(lines.next().unwrap().starts_with("# xenia.filtered.log") && t.contains("from xenia.1.log + xenia.log"));
        let dropped = lines.next().unwrap();
        assert!(dropped.contains("VdSwap 3000") && dropped.contains("XLIVEBASE repeats"), "{dropped}");
        // every useful line is there, in order; the raw tail still holds noise lines as written
        assert!(t.contains("useful old 0\n") && t.contains("useful old 2999\n") && t.contains("useful new 0\n") && t.contains("useful new 4999\n"));
        let raw = t.split("# ---- raw tail").nth(1).unwrap();
        assert_eq!(raw.lines().count(), RAW_LINES + 1);
        assert!(raw.contains("Created tiled 64x64 texture 4999") && raw.contains("XLIVEBASE"));
        let filtered = t.split("# ---- raw tail").next().unwrap();
        assert!(!filtered.contains("VdSwap(") && !filtered.contains("Created tiled"));
        assert_eq!(filtered.matches("XLIVEBASE message").count(), 3);
        // a small budget keeps the newest filtered lines and says how many were left out
        let (t2, left2) = f.render(64 << 10);
        assert!(t2.len() <= 64 << 10, "{}", t2.len());
        assert!(left2 > 0 && t2.contains(&format!("the oldest {left2} filtered lines")));
        assert!(t2.contains("useful new 4999") && !t2.contains("useful old 0\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
