//! Streams pulled server logs through the [`Extractor`] into a replay corpus (NOTES_V3 V3-1):
//! `<out>/conns.jsonl.gz` (one [`ConnRecord`] per line) and `<out>/sessions.json` (one [`SessionInfo`] per player and server
//! process). Logs are never loaded whole; identical files pulled into several directories are read once.

use crate::extract::Extractor;
use crate::model::{C2s, ConnKind, ConnRecord, SessionInfo};
use flate2::read::MultiGzDecoder;
use flate2::write::GzEncoder;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::hash::{DefaultHasher, Hasher};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// A log file opened as lines (gzip by extension).
pub fn open_lines(path: &Path) -> io::Result<Box<dyn BufRead>> {
    let f = File::open(path)?;
    if path.extension().is_some_and(|e| e == "gz") {
        Ok(Box::new(BufReader::with_capacity(
            1 << 20,
            MultiGzDecoder::new(f),
        )))
    } else {
        Ok(Box::new(BufReader::with_capacity(1 << 20, f)))
    }
}

/// Rotation rank: server.jsonl.5.gz (oldest) .. server.jsonl.1.gz, then server.jsonl (newest).
fn rotation(path: &Path) -> i64 {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let rest = name.trim_end_matches(".gz");
    match rest.rsplit_once(".jsonl.") {
        Some((_, n)) => n.parse::<i64>().map(|n| -n).unwrap_or(0),
        None => 1,
    }
}

/// Files grouped by directory (a stream), each in rotation order.
pub fn streams(files: &[PathBuf]) -> Vec<(String, Vec<PathBuf>)> {
    let mut by_dir: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for f in files {
        let dir = f
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        by_dir.entry(dir).or_default().push(f.clone());
    }
    for v in by_dir.values_mut() {
        v.sort_by_key(|p| (rotation(p), p.clone()));
    }
    by_dir.into_iter().collect()
}

fn fingerprint(path: &Path) -> io::Result<(u64, u64)> {
    let len = std::fs::metadata(path)?.len();
    let mut buf = vec![0u8; 1 << 16];
    let mut f = File::open(path)?;
    let n = f.read(&mut buf)?;
    let mut h = DefaultHasher::new();
    h.write(&buf[..n]);
    Ok((len, h.finish()))
}

/// The substrings of the lines the extractor reads (a cheap filter before JSON parsing).
const WANTED: [&str; 12] = [
    "\"tcp_open\"",
    "\"tcp_close\"",
    "\"http_request\"",
    "\"http_response\"",
    "\"tcp_data\"",
    "\"tcp_send\"",
    "\"bap_message\"",
    "\"bap_reply\"",
    "\"ws_reply\"",
    "\"ws_push\"",
    "\"ah_send\"",
    "\"start\"",
];

#[derive(Debug, Default)]
pub struct ExtractReport {
    pub files: usize,
    pub skipped_duplicates: usize,
    pub cut_files: Vec<String>,
    pub lines: u64,
    pub restarts: u32,
    pub conns: usize,
    pub sessions: usize,
    pub replayable: usize,
}

/// Extracts every stream into `out`. `min_ts` / `max_ts` keep only connections opened in that window.
pub fn extract(
    files: &[PathBuf],
    out: &Path,
    min_ts: f64,
    max_ts: f64,
) -> io::Result<ExtractReport> {
    std::fs::create_dir_all(out)?;
    let mut w = GzEncoder::new(
        File::create(out.join("conns.jsonl.gz"))?,
        flate2::Compression::new(6),
    );
    let mut rep = ExtractReport::default();
    let mut seen = HashSet::new();
    let mut summaries: Vec<ConnSummary> = Vec::new();
    for (stream, paths) in streams(files) {
        let mut x = Extractor::new(&short_stream(&stream));
        for p in paths {
            if !seen.insert(fingerprint(&p)?) {
                rep.skipped_duplicates += 1;
                continue;
            }
            rep.files += 1;
            for line in open_lines(&p)?.lines() {
                let line = match line {
                    Ok(l) => l,
                    Err(e)
                        if e.kind() == io::ErrorKind::InvalidData
                            && !e.to_string().contains("deflate") =>
                    {
                        continue
                    }
                    Err(e) => {
                        // a gzip file cut by the pull (incomplete deflate stream): its lines so far count
                        rep.cut_files.push(format!("{}: {e}", p.display()));
                        break;
                    }
                };
                if !WANTED.iter().any(|k| line.contains(k)) {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue; // a line cut by a crash or a rotation
                };
                for rec in x.push(&v) {
                    keep(&mut w, &mut summaries, rec, min_ts, max_ts)?;
                }
            }
        }
        for rec in x.finish() {
            keep(&mut w, &mut summaries, rec, min_ts, max_ts)?;
        }
        rep.lines += x.lines;
        rep.restarts += x.restarts;
    }
    w.finish()?;
    rep.conns = summaries.len();
    let sessions = group_sessions(&summaries);
    rep.sessions = sessions.len();
    rep.replayable = sessions.iter().filter(|s| s.replayable).count();
    serde_json::to_writer_pretty(File::create(out.join("sessions.json"))?, &sessions)?;
    Ok(rep)
}

/// The last two path parts of a stream directory (`prod_20261025T_lair2/server`).
fn short_stream(dir: &str) -> String {
    let parts: Vec<&str> = dir.rsplit('/').take(2).collect();
    parts.into_iter().rev().collect::<Vec<_>>().join("/")
}

/// What the session index needs of a connection.
#[derive(Debug, Clone)]
pub struct ConnSummary {
    pub source: String,
    pub conn: String,
    pub xuid: String,
    pub kind: ConnKind,
    pub open_ts: f64,
    pub end_ts: f64,
    pub messages: usize,
    pub signon: bool,
    pub problems: Vec<String>,
}

pub fn summary(rec: &ConnRecord) -> ConnSummary {
    let signon = rec
        .c2s
        .iter()
        .any(|c| matches!(c, C2s::Http { target, .. } if target.starts_with("/SignOn")));
    let messages = rec.c2s[..rec.complete_prefix]
        .iter()
        .filter(|c| matches!(c, C2s::Bap { .. }))
        .count();
    ConnSummary {
        source: rec.source.clone(),
        conn: rec.conn.clone(),
        xuid: rec.xuid.clone(),
        kind: rec.kind,
        open_ts: rec.open_ts,
        end_ts: rec.open_ts + rec.duration(),
        messages,
        signon,
        problems: rec.problems.clone(),
    }
}

fn keep(
    w: &mut impl Write,
    sums: &mut Vec<ConnSummary>,
    rec: ConnRecord,
    min_ts: f64,
    max_ts: f64,
) -> io::Result<()> {
    if rec.kind == ConnKind::Other || rec.open_ts < min_ts || rec.open_ts > max_ts {
        return Ok(());
    }
    serde_json::to_writer(&mut *w, &rec)?;
    w.write_all(b"\n")?;
    sums.push(summary(&rec));
    Ok(())
}

/// Sessions = a player's connections within one server process. Replayable = at least one BAP link whose messages are whole from
/// its first one (the sign-on is synthesised when the log lacks it).
pub fn group_sessions(sums: &[ConnSummary]) -> Vec<SessionInfo> {
    let mut by: BTreeMap<(String, String), Vec<&ConnSummary>> = BTreeMap::new();
    for c in sums {
        by.entry((c.source.clone(), c.xuid.clone()))
            .or_default()
            .push(c);
    }
    let mut out: Vec<SessionInfo> = by
        .into_iter()
        .map(|((source, xuid), mut cs)| {
            cs.sort_by(|a, b| a.open_ts.total_cmp(&b.open_ts));
            let bap: Vec<&&ConnSummary> = cs
                .iter()
                .filter(|c| {
                    matches!(
                        c.kind,
                        ConnKind::Gateway | ConnKind::ActivityHost | ConnKind::Bap
                    )
                })
                .collect();
            let replayable = bap
                .iter()
                .any(|c| c.kind == ConnKind::Gateway && c.messages > 0);
            let mut problems: Vec<String> = Vec::new();
            for c in &cs {
                for p in &c.problems {
                    let p = format!("{} {}", c.conn, p);
                    if problems.len() < 12 {
                        problems.push(p);
                    }
                }
            }
            SessionInfo {
                id: format!("{source}/{xuid}"),
                source,
                xuid,
                start_ts: cs.first().map(|c| c.open_ts).unwrap_or(0.0),
                end_ts: cs.iter().map(|c| c.end_ts).fold(0.0, f64::max),
                conns: cs.iter().map(|c| c.conn.clone()).collect(),
                messages: bap.iter().map(|c| c.messages).sum(),
                has_signon: cs.iter().any(|c| c.signon),
                gateway_links: bap.iter().filter(|c| c.kind == ConnKind::Gateway).count(),
                ah_links: bap
                    .iter()
                    .filter(|c| c.kind == ConnKind::ActivityHost)
                    .count(),
                replayable,
                problems,
            }
        })
        .collect();
    out.sort_by(|a, b| a.start_ts.total_cmp(&b.start_ts));
    out
}

pub fn load_sessions(dir: &Path) -> io::Result<Vec<SessionInfo>> {
    let f = File::open(dir.join("sessions.json"))?;
    serde_json::from_reader(BufReader::new(f)).map_err(io::Error::other)
}

/// The connection records of the given sessions (one pass over conns.jsonl.gz).
pub fn load_conns(
    dir: &Path,
    sessions: &[SessionInfo],
) -> io::Result<HashMap<String, Vec<ConnRecord>>> {
    let want: HashMap<(String, String), String> = sessions
        .iter()
        .flat_map(|s| {
            s.conns
                .iter()
                .map(move |c| ((s.source.clone(), c.clone()), s.id.clone()))
        })
        .collect();
    let mut out: HashMap<String, Vec<ConnRecord>> = HashMap::new();
    for line in open_lines(&dir.join("conns.jsonl.gz"))?.lines() {
        let line = line?;
        // the source and conn are the first fields: parse only the records asked for
        let head = &line[..line.len().min(200)];
        if !want
            .keys()
            .any(|(s, c)| head.contains(&format!("\"{c}\"")) && head.contains(s.as_str()))
        {
            continue;
        }
        let rec: ConnRecord = serde_json::from_str(&line).map_err(io::Error::other)?;
        if let Some(sid) = want.get(&(rec.source.clone(), rec.conn.clone())) {
            out.entry(sid.clone()).or_default().push(rec);
        }
    }
    for v in out.values_mut() {
        v.sort_by(|a, b| a.open_ts.total_cmp(&b.open_ts));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_order() {
        let files: Vec<PathBuf> = [
            "d/server.jsonl",
            "d/server.jsonl.1.gz",
            "d/server.jsonl.3.gz",
            "d/server.jsonl.2.gz",
            "e/x.jsonl",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        let s = streams(&files);
        assert_eq!(s.len(), 2);
        let names: Vec<String> = s[0].1.iter().map(|p| p.display().to_string()).collect();
        assert_eq!(
            names,
            [
                "d/server.jsonl.3.gz",
                "d/server.jsonl.2.gz",
                "d/server.jsonl.1.gz",
                "d/server.jsonl"
            ]
        );
        assert_eq!(short_stream("/a/b/prod_x/server"), "prod_x/server");
    }

    fn sum(conn: &str, xuid: &str, kind: ConnKind, open: f64, messages: usize) -> ConnSummary {
        ConnSummary {
            source: "s#0".into(),
            conn: conn.into(),
            xuid: xuid.into(),
            kind,
            open_ts: open,
            end_ts: open + 10.0,
            messages,
            signon: kind == ConnKind::Http,
            problems: vec![],
        }
    }

    #[test]
    fn sessions_group_by_player_and_process() {
        let s = group_sessions(&[
            sum("t2", "A", ConnKind::Gateway, 2.0, 5),
            sum("t1", "A", ConnKind::Http, 1.0, 0),
            sum("t3", "A", ConnKind::ActivityHost, 3.0, 9),
            sum("t4", "B", ConnKind::ActivityHost, 4.0, 9),
        ]);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].conns, ["t1", "t2", "t3"]);
        assert!(s[0].replayable && s[0].has_signon);
        assert_eq!(s[0].messages, 14);
        assert!(!s[1].replayable, "no gateway link");
    }
}
