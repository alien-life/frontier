//! sandbox_ctl's host commands run by a member's link (destiny_re activityhost `Engine._command`: `_command_spawn` / `_command_form`,
//! `_command_objects`, `_command_devices`, `_command_sequence`) and squad_objectives `clear_bubble` (OW: the objective's end, the raid
//! phase's lens clear, the restart), on the script's state (a child module of script.rs: placements, orders and beats are one state).
//!
//! Commands: `Command::Feature "sandbox_ctl" [runner_character_id, cmd, args...]` (X1c's raid layer: the gate's relic and Crota, the
//! vanish re-place) and `"clear_bubble" [bubble, source]`. Every effect is a run-time beat with the Python's name (place:<slot>,
//! form:<name>:<bubble>[:then<k>], objects:<serial>, devices:<serial>, sequence:<serial>, actor_clear:<slot>), so it goes to every
//! member and stands in later snapshots. Result lines: `sandbox_result` {cmd, ok, ...}, `squad_objective` end_clear.
//! Not ported: ah_spawn_make_room (F714 `_make_room`, off in every composition), the `_units_note` status text.

use std::collections::{BTreeMap, BTreeSet};

use frontier_instance::{InstanceApi, LinkId, LogNote, SlotKey};
use serde_json::{json, Map, Value};

use super::Script;
use crate::bus::RunBeat;
use crate::json;
use crate::rows::{ACTOR_AUTH, OBJECT_AUTH, SQUAD_AUTH};
use crate::sandbox::{self, Placed, SectionSource};
use crate::slots::{key_text, slot_key};

fn slot_json(k: &SlotKey) -> Value {
    json!({"bundle": format!("{:08X}", k.bundle), "type": k.kind, "index": k.index})
}

fn keys_of(text: &str) -> Result<Vec<SlotKey>, String> {
    let keys: Vec<Option<SlotKey>> = text
        .split(',')
        .filter(|t| !t.trim().is_empty())
        .map(|t| slot_key(&json!(t.trim())))
        .collect();
    if keys.is_empty() || keys.iter().any(Option::is_none) {
        return Err("objects as B/T/I[,B/T/I...]".into());
    }
    Ok(keys.into_iter().flatten().collect())
}

fn bubble_arg(a: Option<&String>) -> Result<u8, String> {
    a.and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|b| (0..64).contains(b))
        .map(|b| b as u8)
        .ok_or_else(|| "a bubble index 0..63".into())
}

impl Script {
    fn ctl_beat(
        &mut self,
        name: String,
        rows: Vec<Value>,
        delay_ms: u64,
        see: String,
        source: Option<LinkId>,
        now: u64,
    ) {
        self.run_beat(
            &RunBeat {
                name,
                rows,
                delay_ms,
                why: self.ctl_why.clone(),
                see: Some(see),
                extra: None,
            },
            source,
            now,
        );
    }

    fn ctl_serial(&mut self) -> u64 {
        self.ctl_serial += 1;
        self.ctl_serial
    }

    /// `Command::Feature "sandbox_ctl" [runner_character_id, cmd, args...]`
    pub(super) fn sandbox_ctl(&mut self, args: &[String], api: &mut InstanceApi<'_>) {
        let runner = args.first().and_then(|a| json::int_text(a));
        let source = {
            let view = api.view();
            let members = view.members();
            members
                .iter()
                .find(|m| Some(m.identity.character_id) == runner)
                .or(members.first())
                .map(|m| m.link)
        };
        let cmd = args.get(1).cloned().unwrap_or_default();
        let rest: Vec<String> = args.iter().skip(2).cloned().collect();
        let res = match cmd.as_str() {
            "objects" => self.cmd_objects(&rest, source, api),
            "devices" => self.cmd_devices(&rest, source, api),
            "sequence" => self.cmd_sequence(&rest, source, api),
            "spawn" => self.cmd_spawn(&rest, source, api),
            "clear" | "respawn" | "chain_end" => {
                self.command(&cmd, &rest, api);
                return;
            }
            "time" => Self::cmd_time(&rest, api),
            "transfer" => Self::cmd_transfer(&rest, source, api),
            "praetorian" => Err(
                "no Spire encounter is running on this link (switch_praetorian is not ported)"
                    .into(),
            ),
            other => Err(format!("not a host-link command: {other}")),
        };
        let mut n = LogNote::new("sandbox_result")
            .s("cmd", cmd)
            .b("ok", res.is_ok());
        n = match res {
            Ok(s) => n.s("result", s),
            Err(e) => n.s("error", e),
        };
        if let Some(l) = source {
            n = n.at(l);
        }
        api.log(n);
    }

    /// `time <fraction>`: the instance's time of day (an admin override; the Lifetime delta goes to every member whose value moved)
    fn cmd_time(a: &[String], api: &mut InstanceApi<'_>) -> Result<String, String> {
        let v = a
            .first()
            .and_then(|s| s.parse::<f64>().ok())
            .ok_or("a fraction of the day, 0 <= x < 1")?;
        if !(0.0..1.0).contains(&v) {
            return Err("a fraction of the day, 0 <= x < 1".into());
        }
        api.set_time_of_day(Some(v as f32));
        Ok(format!("time_of_day {v}"))
    }

    /// `transfer <bubble> [zone]`: a transfer order for the runner's link (with a zone: the Lifetime spawn override first, R66)
    fn cmd_transfer(
        a: &[String],
        source: Option<LinkId>,
        api: &mut InstanceApi<'_>,
    ) -> Result<String, String> {
        let bubble = bubble_arg(a.first())?;
        let zone = match a.get(1) {
            Some(z) => Some(json::u32_of(&json!(z)).ok_or("a zone as 8 hex digits")?),
            None => None,
        };
        let link = source.ok_or("no member")?;
        let given = api.order_transfer(frontier_instance::TransferSpec {
            bubble,
            zone,
            targets: frontier_instance::OrderTargets::Links(vec![link]),
            targeted: true,
            delay_ms: 0,
            settle_ms: None,
        });
        Ok(format!(
            "bubble {bubble} handle {} zone {zone:?} given {}",
            (bubble as i64) << 3,
            given.len()
        ))
    }

    /// `_command_objects`: `objects <bubble> <B/T/I,...> on|off`
    fn cmd_objects(
        &mut self,
        a: &[String],
        source: Option<LinkId>,
        api: &mut InstanceApi<'_>,
    ) -> Result<String, String> {
        let bubble = bubble_arg(a.first())?;
        let keys = keys_of(a.get(1).map(String::as_str).unwrap_or(""))?;
        let exists = match a.get(2).map(String::as_str) {
            Some("on") => true,
            Some("off") => false,
            _ => return Err("on or off".into()),
        };
        let mut rows = Vec::new();
        let mut gens = Vec::new();
        for k in &keys {
            let g = self
                .object_gens
                .get(k)
                .copied()
                .unwrap_or(0)
                .max(self.known_generation(k))
                + 1;
            self.object_gens.insert(*k, g);
            gens.push(g);
            rows.push(json!({"slot": slot_json(k), "auth": format!("{OBJECT_AUTH:08X}"), "has_sense": true, "builder": "object",
                             "args": {"exists": exists, "generation": g}}));
        }
        let serial = self.ctl_serial();
        let now = api.now();
        self.ctl_beat(
            format!("objects:{serial}"),
            rows,
            0,
            format!("objects command: bubble {bubble}, exists {}", exists as i64),
            source,
            now,
        );
        Ok(format!(
            "bubble {bubble} exists {} generations {gens:?}",
            exists as i64
        ))
    }

    /// `_command_devices`: `devices <bubble> <B/T/I,...> [value]`
    fn cmd_devices(
        &mut self,
        a: &[String],
        source: Option<LinkId>,
        api: &mut InstanceApi<'_>,
    ) -> Result<String, String> {
        let bubble = bubble_arg(a.first())?;
        let keys = keys_of(a.get(1).map(String::as_str).unwrap_or(""))?;
        let value = match a.get(2) {
            Some(v) => v.parse::<f64>().map_err(|e| e.to_string())?,
            None => 1.0,
        };
        let mut rows = Vec::new();
        for k in &keys {
            let s = self.device_serials.get(k).copied().unwrap_or(0) + 1;
            self.device_serials.insert(*k, s);
            let g = self.object_gens.get(k).copied().unwrap_or(1).max(1);
            rows.push(json!({"slot": slot_json(k), "auth": format!("{OBJECT_AUTH:08X}"), "has_sense": true, "builder": "object",
                             "args": {"exists": true, "generation": g, "records": [{"switch": value, "serial": s}]}}));
        }
        let serial = self.ctl_serial();
        let now = api.now();
        self.ctl_beat(
            format!("devices:{serial}"),
            rows,
            0,
            format!("devices command: bubble {bubble}, value {value}"),
            source,
            now,
        );
        Ok(format!("bubble {bubble} value {value}"))
    }

    /// `_command_sequence`: `sequence <B/5/I,...>`
    fn cmd_sequence(
        &mut self,
        a: &[String],
        source: Option<LinkId>,
        api: &mut InstanceApi<'_>,
    ) -> Result<String, String> {
        let keys = keys_of(a.first().map(String::as_str).unwrap_or(""))
            .map_err(|_| "sequence slots as B/5/I[,B/5/I...]")?;
        if keys.iter().any(|k| k.kind != 5) {
            return Err("sequence slots as B/5/I[,B/5/I...]".into());
        }
        let mut rows = Vec::new();
        for k in &keys {
            let s = (self.ctl_sequences.get(k).copied().unwrap_or(0) + 1) % 0xFF;
            self.ctl_sequences.insert(*k, s);
            rows.push(json!({"slot": slot_json(k), "builder": "sequence", "args": {"start": "$time", "serial": s}}));
        }
        let serial = self.ctl_serial();
        let now = api.now();
        self.ctl_beat(
            format!("sequence:{serial}"),
            rows,
            0,
            "sequence command (R242)".into(),
            source,
            now,
        );
        Ok(format!("{} sequence(s)", keys.len()))
    }

    /// `_command_spawn` (`spawn <bubble> [all|*|<index>|B/T/I[,..]|<form>] [units|-|content] [task]`)
    fn cmd_spawn(
        &mut self,
        a: &[String],
        source: Option<LinkId>,
        api: &mut InstanceApi<'_>,
    ) -> Result<String, String> {
        let bubble = bubble_arg(a.first())?;
        let what = a.get(1).cloned().unwrap_or_else(|| "all".into());
        let units = a
            .get(2)
            .filter(|u| *u != "-" && *u != "content")
            .map(|u| u.parse::<i64>())
            .transpose()
            .map_err(|e| e.to_string())?;
        let task = a
            .get(3)
            .map(|t| t.parse::<i64>())
            .transpose()
            .map_err(|e| e.to_string())?;
        let sh = self.sh.clone();
        let slots = sh.slots.bubble(bubble as i32);
        let is_digit = !what.is_empty() && what.chars().all(|c| c.is_ascii_digit());
        if what != "all" && what != "*" && !is_digit && !what.contains('/') {
            return self.cmd_form(bubble, &what, source, api);
        }
        let spec = if is_digit {
            json!({"index": what.parse::<i64>().unwrap_or(0)})
        } else if what.contains(',') {
            json!(what.split(',').collect::<Vec<_>>())
        } else {
            json!(what)
        };
        let (keys, problems) = sandbox::select(Some(&spec), &slots, 1);
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        if keys.is_empty() {
            return Err(if slots.is_empty() {
                format!("no squad slot to place: bubble {bubble} has no sensor dump")
            } else {
                format!("no squad of bubble {bubble} fits {what:?}")
            });
        }
        let known = sh
            .sandbox
            .as_ref()
            .map(|s| s.counts.clone())
            .unwrap_or_default();
        let now = api.now();
        let mut placed = Vec::new();
        for key in keys {
            let before = self.placed.get(&key).cloned();
            let base: Vec<i64> = known
                .get(&key)
                .cloned()
                .filter(|c| !c.is_empty())
                .or_else(|| {
                    before
                        .as_ref()
                        .map(|b| b.counts.clone())
                        .filter(|c| !c.is_empty())
                })
                .unwrap_or_else(|| vec![1]);
            let counts = match units {
                Some(u) => vec![u; base.len()],
                None => base,
            };
            let mut entry = before.as_ref().map(|b| b.entry.clone()).unwrap_or_default();
            if let Some(t) = task {
                entry.insert("task".into(), json!(t));
            }
            let generation = self
                .orders
                .squads
                .get(&key)
                .and_then(|o| o.generation)
                .unwrap_or(0)
                + 1;
            let (value, _p) = sandbox::squad_value(&key, &entry, generation, &counts, &slots);
            let row = json!({"slot": slot_json(&key), "auth": format!("{SQUAD_AUTH:08X}"), "has_sense": true, "value": value});
            self.placed.insert(
                key,
                Placed {
                    counts: counts.clone(),
                    entry,
                    generation,
                    bubble: bubble as i64,
                    cleared: false,
                    source: "command".into(),
                    respawn: before.and_then(|b| b.respawn),
                },
            );
            self.ctl_beat(
                format!("place:{}", key_text(&key)),
                vec![row],
                0,
                format!("squad {} placed (sandbox_ctl spawn)", key_text(&key)),
                source,
                now,
            );
            placed.push(format!("{} x{counts:?} g{generation}", key_text(&key)));
        }
        Ok(format!("bubble {bubble}: {}", placed.join(", ")))
    }

    /// `_command_form`: a named form of the sandbox file (else built-in) as run-time beats
    fn cmd_form(
        &mut self,
        bubble: u8,
        name: &str,
        source: Option<LinkId>,
        api: &mut InstanceApi<'_>,
    ) -> Result<String, String> {
        let sh = self.sh.clone();
        let sd = sh
            .sandbox
            .clone()
            .ok_or("no sandbox file (ah_sandbox_file)")?;
        let scenario = sh.scenario.clone();
        let section = sandbox::form_section(&sd.doc, name, &scenario, bubble as i64)
            .ok_or_else(|| format!("no form {name:?} for scenario {scenario} bubble {bubble}"))?;
        let slots = sh.slots.bubble(bubble as i32);
        let now = api.now();
        let p = sandbox::placement_rows(
            &sd,
            sh.settings.unit_budget,
            &scenario,
            bubble as i64,
            &slots,
            &BTreeMap::new(),
            SectionSource::Given(&section),
            &mut self.rng,
        );
        let mut others = Vec::new();
        let mut squads = 0;
        for entry in p.rows {
            let key = entry.get("slot").and_then(slot_key);
            match key.filter(|k| k.kind == 1 && p.placed.contains_key(k)) {
                Some(k) => {
                    let mut info = p.placed[&k].clone();
                    let mut entry = entry;
                    let order = self.orders.squads.get(&k).and_then(|o| o.generation);
                    if let Some(og) =
                        order.filter(|og| info.generation != 0 && *og >= info.generation)
                    {
                        // placed before: a NEW generation, or the client keeps the old units
                        info.generation = og + 1;
                        let (value, _p) = sandbox::squad_value(
                            &k,
                            &info.entry,
                            info.generation,
                            &info.counts,
                            &slots,
                        );
                        entry["value"] = value;
                    }
                    info.source = format!("form {name}");
                    self.placed.insert(k, info);
                    self.ctl_beat(
                        format!("place:{}", key_text(&k)),
                        vec![entry],
                        0,
                        format!("squad {} ({name} form)", key_text(&k)),
                        source,
                        now,
                    );
                    squads += 1;
                }
                None => others.push(entry),
            }
        }
        let n_others = others.len();
        if !others.is_empty() {
            self.ctl_beat(
                format!("form:{name}:{bubble}"),
                others,
                0,
                format!("the {name} form's objective / device rows of bubble {bubble}"),
                source,
                now,
            );
        }
        let steps: Vec<Value> = section
            .get("then")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for (k, step) in steps.iter().enumerate() {
            let Some(st) = step.as_object() else { continue };
            let sp = sandbox::placement_rows(
                &sd,
                sh.settings.unit_budget,
                &scenario,
                bubble as i64,
                &slots,
                &BTreeMap::new(),
                SectionSource::Given(st),
                &mut self.rng,
            );
            for (key, mut info) in sp.placed {
                info.source = format!("form {name} step {}", k + 1);
                self.placed.insert(key, info);
            }
            let delay = st.get("delay").and_then(json::float).unwrap_or(0.0);
            self.ctl_beat(
                format!("form:{name}:{bubble}:then{}", k + 1),
                sp.rows,
                json::ms(delay),
                format!("step {} of the {name} form", k + 1),
                source,
                now,
            );
        }
        Ok(format!(
            "form {name} bubble {bubble}: {squads} squad(s), {n_others} other row(s), {} step(s)",
            steps.len()
        ))
    }

    /// squad_objectives `clear_bubble(engine, cfg, log, bubble, source, block_beats=True)`
    pub(super) fn clear_bubble(
        &mut self,
        bubble: u8,
        source_text: &str,
        api: &mut InstanceApi<'_>,
    ) -> (Vec<String>, Vec<String>, Vec<String>) {
        self.ctl_why =
            json!({"event": "end_clear", "source": source_text, "bubble": bubble}).to_string();
        let sh = self.sh.clone();
        let slots = sh.slots.bubble(bubble as i32);
        let own: BTreeSet<SlotKey> = slots.iter().map(|s| s.key).collect();
        let placed_bubble = |k: &SlotKey, placed: &BTreeMap<SlotKey, Placed>| {
            placed.get(k).is_some_and(|p| p.bubble == bubble as i64)
        };
        let here = |k: &SlotKey, placed: &BTreeMap<SlotKey, Placed>| {
            own.contains(k) || placed_bubble(k, placed)
        };
        let now = api.now();
        let mut squads: BTreeMap<SlotKey, Option<Vec<i64>>> = BTreeMap::new();
        let mut actors: BTreeSet<SlotKey> = BTreeSet::new();
        let (mut blocked, mut dropped) = (Vec::new(), Vec::new());
        for beat in self.all_beats() {
            let mut keys = Vec::new();
            for r in &beat.rows {
                let Some(o) = r.as_object() else { continue };
                let kind = match o.get("builder").and_then(Value::as_str) {
                    Some("squad") => Some("squad"),
                    Some("actor") => Some("actor"),
                    Some(_) => None,
                    None => match o.get("auth").and_then(json::u32_of) {
                        Some(a) if a == SQUAD_AUTH => Some("squad"),
                        Some(a) if a == ACTOR_AUTH => Some("actor"),
                        _ => None,
                    },
                };
                let Some(kind) = kind else { continue };
                let Some(k) = o
                    .get("slot")
                    .and_then(slot_key)
                    .filter(|k| here(k, &self.placed))
                else {
                    continue;
                };
                keys.push((r.clone(), k, kind));
            }
            if keys.is_empty() || self.end_blocked.contains(&beat.name) {
                continue;
            }
            let run_time = !beat.ons.is_empty() && beat.ons.iter().all(|o| o.event == "run_time");
            if run_time && self.queue.iter().any(|q| q.name == beat.name) {
                dropped.push(beat.name.clone());
            }
            if self.fired.contains_key(&beat.name) || run_time {
                for (r, k, kind) in keys {
                    let builder = r.get("builder").is_some();
                    let args = r.get("args").cloned().unwrap_or(Value::Null);
                    if kind == "squad" && k.kind == 1 {
                        let counts = if builder {
                            args.get("counts")
                                .and_then(Value::as_array)
                                .map(|c| c.iter().filter_map(json::int).collect())
                        } else {
                            let wanted = r
                                .get("value")
                                .and_then(|v| v.get("44").or_else(|| v.get("0x2C")));
                            wanted
                                .and_then(|w| w.get("4"))
                                .and_then(Value::as_array)
                                .map(|c| vec![0; c.len()])
                        };
                        squads.entry(k).or_insert(counts);
                    } else if kind == "actor" && k.kind == 2 {
                        let spawn = if builder {
                            args.get("spawn").is_none_or(|s| json::truthy(Some(s)))
                        } else {
                            r.get("value")
                                .and_then(|v| v.get("6"))
                                .and_then(json::int)
                                .unwrap_or(1)
                                != 0
                        };
                        if spawn {
                            actors.insert(k);
                        }
                    }
                }
            } else {
                let seq = self.fire_seq;
                self.fire_seq += 1;
                self.fired.insert(beat.name.clone(), (now, seq));
                self.end_blocked.insert(beat.name.clone());
                blocked.push(beat.name.clone());
            }
        }
        if !blocked.is_empty() || !dropped.is_empty() {
            let gone: BTreeSet<&String> = blocked.iter().chain(dropped.iter()).collect();
            self.queue.retain(|q| !gone.contains(&q.name));
        }
        for (k, info) in &self.placed {
            if info.bubble == bubble as i64 && !info.cleared && k.kind == 1 {
                squads.insert(
                    *k,
                    (!sandbox::cellless(&info.entry)).then(|| {
                        if info.counts.is_empty() {
                            vec![0]
                        } else {
                            info.counts.clone()
                        }
                    }),
                );
            }
        }
        for (k, alive) in &self.sense_alive {
            if k.kind == 1 && *alive > 0 && here(k, &self.placed) && !squads.contains_key(k) {
                squads.insert(*k, Some(vec![0]));
            }
        }
        squads.retain(|k, _| !self.placed.get(k).is_some_and(|p| p.cleared));
        for (k, (_, spawn)) in &self.actors_spawned {
            if k.kind == 2 && *spawn && here(k, &self.placed) {
                actors.insert(*k);
            }
        }
        actors.retain(|k| self.actors_spawned.get(k).is_none_or(|(_, s)| *s));
        let mut cleared = Vec::new();
        let source = api.view().members().first().map(|m| m.link);
        for (key, counts) in squads {
            let generation = self.known_generation(&key) + 1;
            let mut info = self.placed.get(&key).cloned().unwrap_or_else(|| Placed {
                counts: counts.clone().unwrap_or_else(|| vec![0]),
                entry: if counts.is_some() {
                    Map::new()
                } else {
                    let mut m = Map::new();
                    m.insert("cells".into(), json!(false));
                    m
                },
                generation: 0,
                bubble: bubble as i64,
                cleared: false,
                source: source_text.to_string(),
                respawn: None,
            });
            let mut entry = info.entry.clone();
            entry.insert("task".into(), Value::Null);
            entry.insert("seed".into(), json!(false));
            entry.insert("hold".into(), json!(0));
            if counts.is_none() {
                entry.insert("cells".into(), json!(false));
            }
            let n = counts
                .as_ref()
                .map(Vec::len)
                .filter(|n| *n > 0)
                .unwrap_or(info.counts.len().max(1));
            let (value, _p) = sandbox::squad_value(&key, &entry, generation, &vec![0; n], &slots);
            info.cleared = true;
            info.generation = generation;
            self.placed.insert(key, info);
            let row = json!({"slot": slot_json(&key), "auth": format!("{SQUAD_AUTH:08X}"), "has_sense": true, "value": value});
            self.ctl_beat(
                format!("place:{}", key_text(&key)),
                vec![row],
                0,
                format!("OW: squad {} taken back at the objective's end (generation {generation}, wanted counts 0, removal 0)", key_text(&key)),
                source,
                now,
            );
            cleared.push(key_text(&key));
        }
        let mut removed = Vec::new();
        for key in actors {
            let generation = self.known_generation(&key) + 1;
            self.actors_spawned.insert(key, (generation, false));
            let row = json!({"slot": slot_json(&key), "builder": "actor", "args": {"generation": generation, "spawn": false, "mode": 0}});
            self.ctl_beat(
                format!("actor_clear:{}", key_text(&key)),
                vec![row],
                0,
                format!("OW: actor {} removed at the objective's end (generation {generation}, spawn 0, mode 0)", key_text(&key)),
                source,
                now,
            );
            removed.push(key_text(&key));
        }
        let mut n = LogNote::new("squad_objective")
            .s("end_clear", source_text)
            .i("bubble", bubble as i64)
            .s("squads", cleared.join(","))
            .s("actors", removed.join(","));
        if !blocked.is_empty() {
            n = n.s("blocked", blocked.join(","));
        }
        api.log(n);
        self.ctl_why = "command".into();
        (cleared, removed, blocked)
    }
}
