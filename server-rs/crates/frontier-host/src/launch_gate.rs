//! The launch refusals and the strike level settings (X1, wave 3; X3's request 05:43Z): three XeniaDestiny handlers wrap
//! `activityhost.Engine._skipped("manager_reply")` so that a 0x06 gets NO 0x07 and no instance (the client drops the launch after its
//! wait and stays in orbit), plus one activity-settings source:
//! * strike_level_x360.py HIDE-1: `xdr_strike_levels.refuse` rows (the strike playlists above level 22), line `strike_levels`
//!   what=launch_refused; STRIKE-LV: `xdr_strike_levels.rows` {row: {level, offset, floor, scenario}} -> the world list's
//!   xdr_enemy_level_offset (3ED81027) / xdr_enemy_level_floor (1266DFFA) real32 entries for that row when the launch is the scenario
//!   the row names (`entries_for`, an [`crate::activity_settings::ActivitySettings`] source "strike_levels");
//! * venus_launch_x360.py REL1-E: `xdr_venus` {"off": true, "off_rows"} -> line `venus_off` what=launch_refused and the VENUS IS CLOSED
//!   notice to the launching account (WorldEvent::notice);
//! * m4_earth_x360.py LAIR-3 (`xdr_earth_overlay` with "progress"): a beat marked `end_orbit` (ContentEvent::BeatFired whose extra
//!   has "end_orbit": true, X3's script) notes every live member (character -> its launched row, `end_note`); a 0x06 naming one of those
//!   characters for the same row within `xdr_earth_end_orbit.window_s` (25) is refused (`end_refusal`), line `m4_end_orbit`.
//!
//! Order of the checks: strike_levels, venus_off, m4_end_orbit (the rows of the three never overlap on prod's composition).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use frontier_ah::host::{ActivitySetting, SettingValue};
use serde_json::{json, Map, Value as J};

use crate::share::handler_listed;

pub const HASH_OFFSET: u32 = 0x3ED8_1027;
pub const HASH_FLOOR: u32 = 0x1266_DFFA;
pub const VENUS_OFF_ROWS: [i32; 6] = [42, 121, 150, 151, 201, 202];
pub const VENUS_NOTICE: (&str, &str) = (
    "VENUS IS CLOSED",
    "Venus is not open on this server for now.",
);

#[derive(Clone, Debug, PartialEq)]
pub struct StrikeRow {
    pub level: f64,
    pub offset: f64,
    pub floor: f64,
    pub scenario: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EndNote {
    pub row: Option<i32>,
    pub t: f64,
    pub beat: String,
}

/// What refused a launch: the log line's note and fields, and a notice for the launching account (venus).
#[derive(Clone, Debug, PartialEq)]
pub struct Refusal {
    pub note: &'static str,
    pub fields: J,
    pub notice: Option<(&'static str, &'static str, &'static str)>,
}

#[derive(Default)]
pub struct LaunchGate {
    pub strike_rows: HashMap<i32, StrikeRow>,
    pub strike_refuse: BTreeSet<i32>,
    pub venus_off: Option<BTreeSet<i32>>,
    /// window_s when m4's end_orbit refusal is installed
    pub end_window_s: Option<f64>,
    end: Mutex<HashMap<i64, EndNote>>,
    counts: Mutex<(u64, u64)>,
}

fn f64_of(v: Option<&J>) -> Option<f64> {
    match v? {
        J::Number(n) => n.as_f64(),
        J::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn int_of(v: &J) -> Option<i32> {
    match v {
        J::Number(n) => n.as_i64().map(|x| x as i32),
        J::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

impl LaunchGate {
    pub fn from_settings(s: &Map<String, J>) -> LaunchGate {
        let mut g = LaunchGate::default();
        if let Some(c) = s
            .get("xdr_strike_levels")
            .and_then(J::as_object)
            .filter(|c| c.get("on") != Some(&J::Bool(false)))
            .filter(|_| handler_listed(s, "strike_level_x360.py"))
        {
            // parse_rows / parse_refuse: malformed entries left out
            if let Some(rows) = c.get("rows").and_then(J::as_object) {
                for (k, v) in rows {
                    let (Ok(row), Some(level)) = (k.trim().parse::<i32>(), f64_of(v.get("level")))
                    else {
                        continue;
                    };
                    g.strike_rows.insert(
                        row,
                        StrikeRow {
                            level,
                            offset: f64_of(v.get("offset")).unwrap_or(0.0),
                            floor: f64_of(v.get("floor")).unwrap_or(level),
                            scenario: v.get("scenario").and_then(J::as_str).map(str::to_string),
                        },
                    );
                }
            }
            g.strike_refuse = c
                .get("refuse")
                .and_then(J::as_array)
                .map(|a| a.iter().filter_map(int_of).collect())
                .unwrap_or_default();
        }
        if let Some(v) = s.get("xdr_venus").and_then(J::as_object) {
            if handler_listed(s, "venus_launch_x360.py") && v.get("off") == Some(&J::Bool(true)) {
                g.venus_off = Some(match v.get("off_rows").and_then(J::as_array) {
                    Some(a) => a.iter().filter_map(int_of).collect(),
                    None => VENUS_OFF_ROWS.into_iter().collect(),
                });
            }
        }
        let progress = s
            .get("xdr_earth_overlay")
            .and_then(J::as_array)
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("progress")));
        if progress {
            g.end_window_s = match s.get("xdr_earth_end_orbit") {
                None => Some(25.0),
                Some(J::Bool(false)) | Some(J::Null) => None,
                Some(J::Number(n)) if n.as_f64() == Some(0.0) => None,
                Some(J::String(x)) if x == "off" || x == "false" => None,
                Some(J::Object(o)) => Some(f64_of(o.get("window_s")).unwrap_or(25.0)),
                Some(_) => Some(25.0),
            };
        }
        g
    }

    /// strike_level_x360 `entries_for`: (entries, the log fields) for a launch of `row` into `scenario`.
    pub fn strike_entries(&self, row: i32, scenario: &str) -> (Vec<ActivitySetting>, Option<J>) {
        let Some(r) = self.strike_rows.get(&row) else {
            return (Vec::new(), None);
        };
        if let Some(want) = &r.scenario {
            if !scenario.is_empty() && scenario != want {
                return (
                    Vec::new(),
                    Some(
                        json!({"activity_index": row, "scenario": scenario, "skipped": format!("the launch is not {want}")}),
                    ),
                );
            }
        }
        (
            vec![
                ActivitySetting {
                    hash: HASH_OFFSET,
                    value: SettingValue::Real32(r.offset as f32),
                },
                ActivitySetting {
                    hash: HASH_FLOOR,
                    value: SettingValue::Real32(r.floor as f32),
                },
            ],
            Some(
                json!({"activity_index": row, "scenario": scenario, "level": r.level, "offset": r.offset, "floor": r.floor,
                        "hint": "XeniaDestiny/server/handlers/strike_level_x360.py: the row's enemy level for patches/game/strike_levels.json"}),
            ),
        )
    }

    /// m4_earth_x360 `end_note`: an end_orbit beat fired; (character, its launched row) of every live member. -> the notes made
    pub fn end_note(&self, members: &[(i64, Option<i32>)], beat: &str, now: f64) -> Vec<J> {
        if self.end_window_s.is_none() {
            return Vec::new();
        }
        let mut g = self.end.lock().unwrap_or_else(|p| p.into_inner());
        members
            .iter()
            .map(|(c, row)| {
                g.insert(
                    *c,
                    EndNote {
                        row: *row,
                        t: now,
                        beat: beat.to_string(),
                    },
                );
                json!({"character": c, "row": row})
            })
            .collect()
    }

    /// `_skipped("manager_reply")` of the three handlers for a 0x06 of `row` naming `characters` (the link's own first, then the
    /// request's member identities). `now` = monotonic seconds.
    pub fn refuse(&self, row: Option<i32>, characters: &[i64], now: f64) -> Option<Refusal> {
        if let Some(r) = row.filter(|r| self.strike_refuse.contains(r)) {
            let n = {
                let mut c = self.counts.lock().unwrap_or_else(|p| p.into_inner());
                c.0 += 1;
                c.0
            };
            return Some(Refusal {
                note: "strike_levels",
                fields: json!({"what": "launch_refused", "activity_index": r, "refused": n,
                               "hint": "HIDE-1: a strike playlist above level 22 (xdr_strike_levels refuse; server/layers/strike_levels.txt): no 0x07, no instance; the client drops the launch after its 0x07 wait"}),
                notice: None,
            });
        }
        if let (Some(off), Some(r)) = (&self.venus_off, row) {
            if off.contains(&r) {
                let n = {
                    let mut c = self.counts.lock().unwrap_or_else(|p| p.into_inner());
                    c.1 += 1;
                    c.1
                };
                return Some(Refusal {
                    note: "venus_off",
                    fields: json!({"what": "launch_refused", "activity_index": r, "refused": n,
                                   "hint": "REL1-E: Venus is off (xdr_venus off; server/layers/venus_off.txt): no 0x07, no instance; the client drops the launch after its 0x07 wait (slot error 0x16)"}),
                    notice: Some(("venus_off", VENUS_NOTICE.0, VENUS_NOTICE.1)),
                });
            }
        }
        let window = self.end_window_s?;
        let mut g = self.end.lock().unwrap_or_else(|p| p.into_inner());
        for c in characters {
            let Some(note) = g.get(c).cloned() else {
                continue;
            };
            if now - note.t > window {
                g.remove(c);
                continue;
            }
            if note.row.is_none() || row.is_none() || note.row == row {
                return Some(Refusal {
                    note: "m4_end_orbit",
                    fields: json!({"what": "relaunch_refused", "row": note.row, "t": note.t, "beat": note.beat, "character": c,
                                   "requested": row, "after_s": ((now - note.t) * 10.0).round() / 10.0,
                                   "hint": "LAIR-3: the strike ended (Lifetime 8) and the client asked for the same playlist row again by itself: no 0x07, it stays in orbit (handlers/m4_earth_x360.py, setting xdr_earth_end_orbit)"}),
                    notice: None,
                });
            }
        }
        None
    }
}

/// The gate shared by the service (refusals at 0x06) and the instance actors (end_orbit notes).
pub type SharedGate = Arc<LaunchGate>;

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(v: J) -> Map<String, J> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn strike_rows_refusals_and_entries() {
        let g = LaunchGate::from_settings(&settings(json!({
            "xdr_handlers": ["strike_level_x360.py"],
            "xdr_strike_levels": {"refuse": [228, "232", "x"], "rows": {"229": {"level": 18.0, "offset": 10.0, "floor": 18.0,
                "scenario": "cosmo_portal_1"}, "bad": {"level": 1}, "230": {"offset": 1}}}})));
        assert_eq!(g.strike_refuse, [228, 232].into_iter().collect());
        assert_eq!(g.strike_rows.len(), 1);
        let (e, _) = g.strike_entries(229, "cosmo_portal_1");
        assert_eq!(
            e,
            [
                ActivitySetting {
                    hash: HASH_OFFSET,
                    value: SettingValue::Real32(10.0)
                },
                ActivitySetting {
                    hash: HASH_FLOOR,
                    value: SettingValue::Real32(18.0)
                }
            ]
        );
        assert!(g.strike_entries(229, "venus_patrols_1").0.is_empty());
        assert!(g.strike_entries(234, "cosmo_portal_1").0.is_empty());
        let r = g.refuse(Some(228), &[], 0.0).unwrap();
        assert_eq!(
            (r.note, r.fields["refused"].as_u64()),
            ("strike_levels", Some(1))
        );
        assert!(g.refuse(Some(229), &[], 0.0).is_none());
        // without the handler listed: nothing
        let off =
            LaunchGate::from_settings(&settings(json!({"xdr_strike_levels": {"refuse": [228]}})));
        assert!(off.refuse(Some(228), &[], 0.0).is_none());
    }

    #[test]
    fn venus_off_rows() {
        let g = LaunchGate::from_settings(&settings(json!({
            "xdr_handlers_early": ["venus_launch_x360.py"], "xdr_venus": {"standins": [41], "off": true, "off_rows": [42, 121]}})));
        let r = g.refuse(Some(121), &[], 0.0).unwrap();
        assert_eq!(r.note, "venus_off");
        assert_eq!(r.notice.unwrap().1, "VENUS IS CLOSED");
        assert!(g.refuse(Some(150), &[], 0.0).is_none());
        let d = LaunchGate::from_settings(&settings(json!({
            "xdr_handlers_early": ["venus_launch_x360.py"], "xdr_venus": {"off": true}})));
        assert!(d.refuse(Some(202), &[], 0.0).is_some());
    }

    #[test]
    fn end_orbit_window() {
        let g = LaunchGate::from_settings(&settings(
            json!({"xdr_earth_overlay": ["scenarios", "progress"]}),
        ));
        assert_eq!(g.end_window_s, Some(25.0));
        let made = g.end_note(&[(7, Some(229)), (8, Some(229))], "lr_end", 100.0);
        assert_eq!(made.len(), 2);
        assert!(g.refuse(Some(234), &[7], 110.0).is_none(), "another row");
        let r = g.refuse(Some(229), &[99, 8], 110.0).unwrap();
        assert_eq!(
            (
                r.note,
                r.fields["character"].as_i64(),
                r.fields["after_s"].as_f64()
            ),
            ("m4_end_orbit", Some(8), Some(10.0))
        );
        assert!(
            g.refuse(Some(229), &[7], 126.0).is_none(),
            "the window is over"
        );
        let off = LaunchGate::from_settings(&settings(
            json!({"xdr_earth_overlay": ["progress"], "xdr_earth_end_orbit": "off"}),
        ));
        assert_eq!(off.end_window_s, None);
    }
}
