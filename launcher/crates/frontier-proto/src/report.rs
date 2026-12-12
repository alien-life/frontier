//! Crash reports (CR, research/playtest/pt_20261020/NOTES_CR.md): what a launcher sends about a crashed game session, on a
//! connection of its own (no game session, no manifest, the world need not be up).
//!
//! Exchange on the first bi-stream of a fresh connection:
//!   launcher -> `Control::ReportHello { proto, launcher_version, ticket, info, size, sha256 }` (instead of `Hello`)
//!   gateway  -> `Control::ReportGo { max_bytes }`, or `Control::Error { code, message }` and close
//!   launcher -> `size` raw bytes (the zstd-compressed bundle), then finishes the stream
//!   gateway  -> `Control::ReportStored { id }`, or `Control::Error`
//! A gateway older than this cannot parse `ReportHello` and answers `Error { code: "proto" }` (its "expected a hello frame"):
//! the launcher keeps the report and offers it again later. Old launchers never send these frames.

use serde::{Deserialize, Serialize};

/// The bundle's format (the `schema` field of the JSON inside the zstd frame).
///
/// `frontier-crash/2` (ServerRE CX1, research/playtest/pt_20261030/PLAN_CX1.md I4): every v1 field and part stays as it was,
/// except that the raw `xenia.log` tail is replaced by `xenia.filtered.log` (the I6 noise dropped, a header with the counts, the last
/// 2,000 lines raw). New parts come first: `card.json` (<= 4 KB), `death.json` (Xenia's death note, when one was printed), the
/// game's `game_crash_info.txt`, `game_packages.txt`, `game_report_in_progress.txt` and `game_screenshot.png` (a part with
/// `"encoding": "base64"`: its `text` is the base64 of the file), then `build.json`. A bundle whose screenshot the player left out
/// has `"screenshot_declined": true`. `info.kind` keeps v1's names and adds the death note's (see ReportInfo::kind).
pub const SCHEMA: &str = "frontier-crash/2";
/// The previous format, for readers that take both.
pub const SCHEMA_V1: &str = "frontier-crash/1";
/// The largest bundle a launcher sends (compressed). The gateway's own cap (`--crash-report-mb`) may be lower or higher.
pub const MAX_BUNDLE: u64 = 3 << 20;
/// The first four bytes of a zstd frame: the gateway stores only bundles that start with them.
pub const ZSTD_MAGIC: [u8; 4] = [0x28, 0xB5, 0x2F, 0xFD];
/// The longest a text field of `ReportInfo` may be (the gateway cuts longer ones).
pub const MAX_FIELD: usize = 300;
/// The longest the player's own note ("what were you doing?") may be.
pub const MAX_NOTE: usize = 600;

/// Error codes of a report refusal (besides the gateway's general "proto" / "bad_ticket").
pub mod code {
    /// The gateway takes no reports (not configured).
    pub const OFF: &str = "reports_off";
    /// Too many reports from this account today.
    pub const RATE: &str = "report_rate";
    /// Larger than the gateway's cap, or empty.
    pub const SIZE: &str = "report_size";
    /// Not a zstd frame, or the bytes do not match the announced digest.
    pub const BAD: &str = "report_bad";
    /// Another upload is in progress on the gateway; try again later.
    pub const BUSY: &str = "report_busy";
}

/// The few fields the gateway's report list shows (the bundle has everything; these are copies). Every field is optional on the
/// wire, so later launchers can add more.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct ReportInfo {
    /// guest_crash | fatal | signal | exception | exit_code | killed | frozen | launcher_panic (v1), and since v2: the death
    /// note's kinds bugcheck | vhalt | raise | cpp_exception | break | debug_listener | device_lost | host_signal | death (a note
    /// of an unknown kind; its `fault` is reported as guest_crash and its `fatal` as fatal) and game_halt (the game wrote its
    /// crash folder, nothing else named a crash).
    pub kind: String,
    /// One line: what ended the game ("signal 11 (SIGSEGV)", Xenia's fatal line, ...).
    pub reason: String,
    /// The launcher's session id (the UTC start stamp, = the log directory's name), to line up with the server log.
    pub session: String,
    /// When the session started and ended (UTC, "YYYYMMDDTHHMMSSZ"); `ended` is the crash time.
    pub ended: String,
    /// "0.1.0 staging" / "0.1.0 prod" / "0.1.0 dev".
    pub launcher: String,
    /// The embedded Xenia's digest prefix.
    pub xenia: String,
    pub os: String,
    pub gpu: String,
    /// The player's note (optional, at most MAX_NOTE characters).
    pub note: String,
}

impl ReportInfo {
    /// Every field cut to its limit (on a character boundary), control characters replaced by spaces.
    pub fn clamped(mut self) -> ReportInfo {
        fn cut(s: &mut String, n: usize) {
            let t: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).take(n).collect();
            *s = t;
        }
        for f in [&mut self.kind, &mut self.reason, &mut self.session, &mut self.ended, &mut self.launcher, &mut self.xenia, &mut self.os, &mut self.gpu] {
            cut(f, MAX_FIELD);
        }
        cut(&mut self.note, MAX_NOTE);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_v2_keeps_v1_info() {
        // CX1: the bundle's schema moved to v2; ReportInfo (the gateway's copy) is unchanged, so a v1 meta still reads
        assert_eq!((SCHEMA, SCHEMA_V1), ("frontier-crash/2", "frontier-crash/1"));
        let v1: ReportInfo = serde_json::from_str(r#"{"kind":"guest_crash","reason":"r","session":"s","ended":"e","launcher":"l","xenia":"x","os":"o","gpu":"g","note":""}"#).unwrap();
        assert_eq!(serde_json::from_str::<ReportInfo>(&serde_json::to_string(&v1).unwrap()).unwrap(), v1);
    }

    #[test]
    fn clamp_fields() {
        let i = ReportInfo { reason: "x".repeat(1000), note: "a\nb\u{7}".into(), ..Default::default() }.clamped();
        assert_eq!(i.reason.len(), MAX_FIELD);
        assert_eq!(i.note, "a b ");
        // a later launcher's extra field is ignored; a missing one is empty
        let v: ReportInfo = serde_json::from_str(r#"{"kind":"signal","future":1}"#).unwrap();
        assert_eq!((v.kind.as_str(), v.reason.as_str()), ("signal", ""));
    }

    #[tokio::test]
    async fn report_frames_round_trip_and_unknown_frames_fail() {
        use crate::frames::{read_control, write_control, Control};
        let frames = [
            Control::ReportHello {
                proto: 1,
                launcher_version: "0.1.0".into(),
                ticket: "ft1.a.b".into(),
                info: ReportInfo { kind: "signal".into(), reason: "signal 11 (SIGSEGV)".into(), ..Default::default() },
                size: 1234,
                sha256: "00".repeat(32),
            },
            Control::ReportGo { max_bytes: 4 << 20 },
            Control::ReportStored { id: "20261021T000000Z-a1-0011aabb".into() },
        ];
        let mut buf = Vec::new();
        for c in &frames {
            write_control(&mut buf, c).await.unwrap();
        }
        let mut r = &buf[..];
        for c in &frames {
            assert_eq!(read_control(&mut r).await.unwrap().as_ref(), Some(c));
        }
        // what a gateway built before these variants does with one: the frame does not parse (it answers "proto")
        let unknown = br#"{"t":"report_hello_v9","x":1}"#;
        let mut wire = (unknown.len() as u32).to_be_bytes().to_vec();
        wire.extend_from_slice(unknown);
        assert!(read_control(&mut &wire[..]).await.is_err());
    }
}
