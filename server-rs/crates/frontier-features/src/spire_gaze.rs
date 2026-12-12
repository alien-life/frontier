//! The Gorgons' Labyrinth (destiny_re encounters.py `Gaze`, XeniaDestiny W8 R286; vault_atheon_x360 `Labyrinth`, V3): a squad turning
//! aware (Sense `seen_member`, +0x15) starts a `deadline` s timer for that squad (`solo_deadline` / twice when "solo"); the squad's wipe
//! cancels it (`gorgon_saved`); a timer that runs out is the hard wipe (`gaze_wipe`): the members to the wipe transfer and, with
//! "regenerate", every squad entry with "units" placed again. The Labyrinth adds the EXIT: a player monitor whose `member` (default
//! "all") reaches `at_least` ends the encounter (its success block: rows, loot, transfer - `skip_transfer` with xdr_vault_v3.puzzle
//! "skip" -, the checkpoint event). Log notes `vog_gaze` / `vog_labyrinth`.

use std::collections::BTreeMap;

use frontier_instance::{LogNote, SlotKey};
use serde_json::{Map, Value};

use crate::bus::Flat;
use crate::encounter::Action;
use crate::json as js;
use crate::slots::key_text;
use crate::vault_enc::{fnum, key, list, obj, Base};

/// `monitors._member`: "any" 0, "all" 1, "count" 4, "previous" 8, "0x4", "0xC.0" nested, a number.
pub fn monitor_member(v: Option<&Value>, default: u32) -> u32 {
    match v {
        Some(Value::String(s)) => {
            let t = s.trim().to_lowercase();
            match t.as_str() {
                "any" => 0,
                "all" => 1,
                "count" => 4,
                "previous" | "prev" => 8,
                _ => {
                    if let Some((o, i)) = t.split_once('.') {
                        let o = js::int_text(o.trim_start_matches('+')).unwrap_or(0) as u32;
                        let i = js::int_text(i).unwrap_or(0) as u32;
                        (o << 12) | i
                    } else {
                        js::int_text(t.trim_start_matches('+')).unwrap_or(default as i64) as u32
                    }
                }
            }
        }
        Some(x) => js::int(x).map_or(default, |i| i as u32),
        None => default,
    }
}

/// The Labyrinth's exit (vault_atheon_x360 `Labyrinth`), when the encounter is one.
#[derive(Debug, Default)]
pub struct Exit {
    pub key: Option<SlotKey>,
    pub member: u32,
    pub min: f64,
    pub spec: Map<String, Value>,
    pub exited: bool,
    pub checkpoint: Option<String>,
    /// xdr_vault_v3.puzzle == "skip"
    pub skip_puzzle: bool,
}

pub struct Gaze {
    pub b: Base,
    squads: Vec<SlotKey>,
    entries: BTreeMap<SlotKey, Map<String, Value>>,
    member: u32,
    pub deadline: f64,
    pub timers: BTreeMap<SlotKey, f64>,
    alive: BTreeMap<SlotKey, f64>,
    pub wipes: i64,
    pub saved: i64,
    pub exit: Option<Exit>,
    /// the vault_checkpoint events raised (encounter, checkpoint)
    pub checkpoints: Vec<(String, String)>,
}

impl Gaze {
    /// `Gaze(spec)`; `labyrinth` = Some(xdr_vault_v3) makes it the Labyrinth (its "solo", "labyrinth_wipe_zone",
    /// "labyrinth_exit_monitor", "puzzle").
    pub fn new(
        mut spec: Map<String, Value>,
        bubble: u8,
        labyrinth: Option<&Map<String, Value>>,
    ) -> Gaze {
        if let Some(v3) = labyrinth {
            if spec.get("solo").is_none_or(Value::is_null) {
                spec.insert("solo".into(), Value::Bool(js::truthy(v3.get("solo"))));
            }
            if let Some(zone) = v3
                .get("labyrinth_wipe_zone")
                .filter(|z| js::truthy(Some(z)))
            {
                if let Some(t) = spec
                    .get_mut("wipe")
                    .and_then(Value::as_object_mut)
                    .and_then(|w| w.get_mut("transfer"))
                    .and_then(Value::as_object_mut)
                {
                    let z = zone
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| zone.to_string());
                    t.insert("zone".into(), Value::String(z));
                }
            }
        }
        let mut squads = Vec::new();
        let mut entries = BTreeMap::new();
        for e in list(spec.get("squads")) {
            let k = key(e.get("select").or(Some(&e)));
            let Some(k) = k else { continue };
            squads.push(k);
            if let Some(o) = e.as_object() {
                entries.insert(k, o.clone());
            }
        }
        let member = js::int_text(
            spec.get("seen_member")
                .and_then(Value::as_str)
                .unwrap_or("0x15"),
        )
        .or_else(|| spec.get("seen_member").and_then(js::int))
        .unwrap_or(0x15) as u32;
        let dl = fnum(&spec, "deadline", 10.0);
        let deadline = if js::truthy(spec.get("solo")) {
            fnum(&spec, "solo_deadline", 2.0 * dl)
        } else {
            dl
        };
        let note = if labyrinth.is_some() {
            "vog_labyrinth"
        } else {
            "vog_gaze"
        };
        let mut g = Gaze {
            b: Base::new(note, spec.clone(), bubble),
            squads,
            entries,
            member,
            deadline,
            timers: BTreeMap::new(),
            alive: BTreeMap::new(),
            wipes: 0,
            saved: 0,
            exit: None,
            checkpoints: Vec::new(),
        };
        let n =
            g.b.line("start")
                .s(
                    "squads",
                    g.squads.iter().map(key_text).collect::<Vec<_>>().join(","),
                )
                .s("deadline", format!("{deadline}"))
                .b("solo", js::truthy(spec.get("solo")));
        g.b.push(n);
        if let Some(v3) = labyrinth {
            let mut ex = obj(spec.get("exit"));
            if let Some(m) = v3
                .get("labyrinth_exit_monitor")
                .filter(|m| js::truthy(Some(m)))
            {
                ex.insert("monitor".into(), m.clone());
            }
            let exit = Exit {
                key: key(ex.get("monitor")),
                member: monitor_member(
                    Some(ex.get("member").unwrap_or(&Value::String("all".into()))),
                    1,
                ),
                min: fnum(&ex, "at_least", 1.0),
                checkpoint: ex
                    .get("checkpoint")
                    .or(spec.get("checkpoint"))
                    .and_then(Value::as_str)
                    .map(str::to_string),
                skip_puzzle: v3.get("puzzle").and_then(Value::as_str).unwrap_or("roam") == "skip",
                spec: ex,
                exited: false,
            };
            let n =
                g.b.line("labyrinth")
                    .s("exit", exit.key.as_ref().map(key_text).unwrap_or_default())
                    .i("member", exit.member as i64);
            g.b.push(n);
            g.exit = Some(exit);
        }
        g
    }

    pub fn on_sense(&mut self, k: SlotKey, before: &Flat, after: &Flat, now: f64) {
        if self.b.done {
            return;
        }
        if let Some(ex) = &self.exit {
            if ex.key == Some(k) {
                if after.get(&ex.member).copied().unwrap_or(0.0) >= ex.min {
                    self.exit_now();
                }
                return;
            }
        }
        if !self.squads.contains(&k) {
            return;
        }
        self.b.sense.entry(k).or_default().extend(after.iter());
        if let Some(a) = after.get(&0xC) {
            self.alive.insert(k, *a);
        }
        let seen_now = after.get(&self.member).copied().unwrap_or(0.0);
        let seen_was = before.get(&self.member).copied().unwrap_or(0.0);
        if seen_now >= 1.0
            && seen_was < 1.0
            && !self.timers.contains_key(&k)
            && self.alive.get(&k) != Some(&0.0)
        {
            self.timers.insert(k, now + self.deadline);
            let n = self
                .b
                .line("gorgon_seen")
                .s("squad", key_text(&k))
                .s("deadline", format!("{}", self.deadline))
                .i("timers", self.timers.len() as i64);
            self.b.push(n);
        }
    }

    pub fn on_squad_wiped(&mut self, k: SlotKey, now: f64) {
        if self.b.done {
            return;
        }
        if let Some(t) = self.timers.remove(&k) {
            self.saved += 1;
            let n = self
                .b
                .line("gorgon_saved")
                .s("squad", key_text(&k))
                .s("left", format!("{:.1}", t - now))
                .i("timers", self.timers.len() as i64);
            self.b.push(n);
        } else if self.squads.contains(&k) {
            let n = self.b.line("gorgon_killed").s("squad", key_text(&k));
            self.b.push(n);
        }
    }

    pub fn tick(&mut self, now: f64, known: &dyn Fn(SlotKey) -> i64) {
        if self.b.done {
            return;
        }
        let mut due: Vec<(f64, SlotKey)> = self
            .timers
            .iter()
            .filter(|(_, t)| **t <= now + 0.02)
            .map(|(k, t)| (*t, *k))
            .collect();
        due.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let Some((_, k)) = due.first().copied() else {
            return;
        };
        self.wipes += 1;
        self.timers.clear();
        let wipe = obj(self.b.spec.get("wipe"));
        let n = self
            .b
            .line("gaze_wipe")
            .s("squad", key_text(&k))
            .i("wipes", self.wipes)
            .b("log_only", js::truthy(wipe.get("log_only")))
            .b("regenerate", js::truthy(wipe.get("regenerate")));
        self.b.push(n);
        if js::truthy(wipe.get("log_only")) {
            return;
        }
        if let Some(t) = wipe.get("transfer").filter(|t| t.is_object()) {
            self.b.actions.push(Action {
                name: "gaze:wipe".into(),
                rows: Vec::new(),
                what: "wipe".into(),
                transfer: Some(t.clone()),
                beat: None,
            });
        }
        if js::truthy(wipe.get("regenerate")) {
            let mut rows = Vec::new();
            for (ek, e) in self.entries.clone() {
                if e.get("units").is_some_and(|u| !u.is_null()) {
                    let mut e2 = e.clone();
                    let u = list(e.get("units"));
                    e2.insert(
                        "units".into(),
                        if u.is_empty() {
                            serde_json::json!([1])
                        } else {
                            Value::Array(u)
                        },
                    );
                    rows.push(self.b.squad_row(ek, &e2, known(ek)));
                }
            }
            if !rows.is_empty() {
                let n = rows.len();
                self.b.act(
                    format!("gaze:regenerate:{}", self.wipes),
                    rows,
                    "regenerate",
                );
                let l = self.b.line("regenerate").i("squads", n as i64);
                self.b.push(l);
            }
            self.alive.clear();
        }
    }

    fn exit_now(&mut self) {
        let Some(ex) = self.exit.as_mut() else { return };
        if ex.exited {
            return;
        }
        ex.exited = true;
        self.b.done = true;
        let running = self.timers.len();
        self.timers.clear();
        let suc = obj(ex.spec.get("success"));
        let beat = suc.get("loot").filter(|l| js::truthy(Some(l))).map(|l| {
            let mut m = Map::new();
            m.insert("loot".into(), l.clone());
            m.insert(
                "loot_to".into(),
                suc.get("loot_to")
                    .cloned()
                    .unwrap_or(Value::String("instance".into())),
            );
            m
        });
        let rows = list(suc.get("rows"));
        let mut transfer = suc.get("transfer").filter(|t| t.is_object()).cloned();
        if ex.skip_puzzle {
            if let Some(s) = suc.get("skip_transfer").filter(|t| t.is_object()) {
                transfer = Some(s.clone());
            }
        }
        let checkpoint = ex.checkpoint.clone();
        let exit_key = ex.key.as_ref().map(key_text).unwrap_or_default();
        let n = self
            .b
            .line("exit")
            .s("monitor", exit_key)
            .i("gaze_timers_cleared", running as i64)
            .i("wipes", self.wipes)
            .i("saved", self.saved)
            .s("checkpoint", checkpoint.clone().unwrap_or_default());
        self.b.push(n);
        if !rows.is_empty() || beat.is_some() || transfer.is_some() {
            self.b
                .act_full("labyrinth:exit".into(), rows, "exit", beat, transfer);
        }
        if let Some(c) = checkpoint {
            self.checkpoints.push(("labyrinth".into(), c.clone()));
            let n = self.b.line("checkpoint").s("name", c);
            self.b.push(n);
        }
    }

    pub fn due(&self, now: f64) -> Option<f64> {
        if self.b.done {
            return None;
        }
        self.timers
            .values()
            .copied()
            .reduce(f64::min)
            .map(|t| (t - now).max(0.0))
    }

    pub fn take(&mut self) -> (Vec<LogNote>, Vec<Action>) {
        self.b.take()
    }
}
