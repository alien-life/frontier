//! Extra rows (`activityhost.py` `_row_entries`, `_extra_rows`, `_timed_rows`, `_send_timed_rows`, the player-sensor broadcast
//! of `_snapshot`, `ah_arm_triggers`): the row that binds each member to a player sensor (`ah_player_sensor`, on by default:
//! without it the client holds in connect state 0x21 and the player may not spawn), the settings' own rows (`ah_rows`, the
//! `ah_rows_file`), each with its "when" (snapshot / spawn / {after: join | snapshot | spawn, seconds}), and the armed
//! player triggers of a bubble's snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{
    Feature, InstanceApi, InstanceEvent, InstanceView, LinkId, LogNote, Millis, Mode, RowRequest,
    SensorRow,
};
use serde_json::{json, Value};

use crate::json;
use crate::rows::{lay_row, resolve_row, trigger_body, RowCtx, TRIGGER_TYPE};
use crate::Shared;

/// timed rows ("after" a step)
const TIMED: u64 = 1;

#[derive(Clone, Debug, PartialEq)]
enum When {
    Snapshot,
    Spawn,
    After(&'static str, Millis),
}

/// `_whens`.
fn whens(e: &Value) -> Result<Vec<When>, String> {
    let raw = e.get("when").cloned().unwrap_or(json!("snapshot"));
    let mut out = Vec::new();
    for it in json::one_or_many(Some(&raw)) {
        match it {
            Value::String(s) if s == "snapshot" => out.push(When::Snapshot),
            Value::String(s) if s == "spawn" => out.push(When::Spawn),
            Value::Object(o) => {
                let step = match o.get("after").and_then(Value::as_str) {
                    Some("join") => "join",
                    Some("snapshot") => "snapshot",
                    Some("spawn") => "spawn",
                    _ => return Err(format!("when: {it} (expected snapshot, spawn or {{after: join|snapshot|spawn, seconds: N}})")),
                };
                out.push(When::After(
                    step,
                    json::ms(o.get("seconds").and_then(json::float).unwrap_or(0.0)),
                ));
            }
            other => {
                return Err(format!(
                    "when: {other} (expected snapshot, spawn or {{after: ..}})"
                ))
            }
        }
    }
    Ok(out)
}

/// which entries an update takes: (entry ident, its whens, the entries already live)
type Wanted<'a> = &'a dyn Fn(&str, &[When], &BTreeSet<String>) -> bool;
/// (resolved rows by ident, (source, error) of the entries that could not be built)
type Resolved = (Vec<(String, SensorRow)>, Vec<(String, String)>);

pub struct ExtraRows {
    sh: Arc<Shared>,
    /// fr5_crucible balance: member index -> team, the faction of its player sensor row (bus::PvpTeams)
    teams: BTreeMap<u8, i64>,
    /// row_times: "$time" of a row stays the time of its first build
    row_times: BTreeMap<String, i64>,
    /// rows_live: entries already sent at a later step (kept in snapshots)
    live: BTreeSet<String>,
    /// rows_done: (entry, when) sent
    done: BTreeSet<(String, String)>,
    steps: BTreeMap<&'static str, Millis>,
    /// members whose own sensor row went to the others
    sensor_sent: BTreeSet<LinkId>,
    /// X9 `rows_done` (ident, "late"): "snapshot" entries already in a snapshot or sent as a late delta (instance-wide, as the
    /// Python's shared STATE)
    late_done: BTreeSet<String>,
    /// X9: members whose engine has the "snapshot" step (a real snapshot with a bubble: `step_times["snapshot"]` is per link)
    snapped: BTreeSet<LinkId>,
    reported: BTreeSet<String>,
    /// row errors met while contributing (contribute cannot log): logged at the next event (the snapshot's own BubbleEntered)
    deferred: Vec<(String, String)>,
}

impl ExtraRows {
    pub fn new(sh: Arc<Shared>) -> ExtraRows {
        ExtraRows {
            sh,
            row_times: BTreeMap::new(),
            teams: BTreeMap::new(),
            live: BTreeSet::new(),
            done: BTreeSet::new(),
            steps: BTreeMap::new(),
            sensor_sent: BTreeSet::new(),
            late_done: BTreeSet::new(),
            snapped: BTreeSet::new(),
            reported: BTreeSet::new(),
            deferred: Vec::new(),
        }
    }

    /// `_row_entries` for one receiving link: (ident, entry). The player sensor: one per member, member k on the k-th type-12
    /// slot, with that member's character and bubble (a shared instance), or this link's (solo).
    fn entries(&self, view: &InstanceView<'_>, receiver: Option<LinkId>) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        if let Some(p) = &self.sh.settings.player_sensor {
            let po = p.as_object().cloned().unwrap_or_default();
            let mut args = serde_json::Map::new();
            for (k, v) in &po {
                if !["slot", "when", "auth", "reset", "has_sense"].contains(&k.as_str()) {
                    args.insert(k.clone(), v.clone());
                }
            }
            args.entry("player_id").or_insert(json!("$player_id"));
            args.entry("faction").or_insert(json!(0));
            args.entry("assigned").or_insert(json!(1));
            args.entry("bubble").or_insert(json!("$bubble"));
            let mut entry = json!({"slot": po.get("slot").cloned().unwrap_or(json!({"type": 12, "nth": 0})),
                                   "builder": "player_sensor", "args": args,
                                   "when": po.get("when").cloned().unwrap_or(json!("snapshot"))});
            for k in ["auth", "reset", "has_sense"] {
                if let Some(v) = po.get(k) {
                    entry[k] = v.clone();
                }
            }
            if view.config().mode == Mode::Solo {
                out.push(("ah_player_sensor".to_string(), entry));
            } else {
                for m in view.members() {
                    let mut mine = entry.clone();
                    if let Some(n) = mine["slot"].get("nth").and_then(json::int) {
                        mine["slot"]["nth"] = json!(n + m.index as i64);
                    }
                    if let Some(t) = self.teams.get(&m.index) {
                        // fr5_crucible's `_row_entries` wrapper: the balanced team (pvp_match piece 1 adds the base)
                        mine["args"]["faction"] = json!(t);
                    }
                    // `if member is not self`: the receiving link's own row keeps "$player_id" / "$bubble" (the bubble of the
                    // update); the other members' carry their character and instance bubble (G1 07:35Z: Rust sent -1 for self)
                    if Some(m.link) != receiver {
                        mine["args"]["player_id"] = json!(m.identity.character_id);
                        mine["args"]["bubble"] =
                            json!(m.entered_bubble.map(|b| b as i64).unwrap_or(-1));
                    }
                    out.push((format!("ah_player_sensor[{}]", m.index), mine));
                }
            }
        }
        for (i, e) in self.sh.settings.rows.iter().enumerate() {
            out.push((format!("ah_rows[{i}]"), e.clone()));
        }
        for (i, e) in self.sh.rows_file.iter().flat_map(|f| f.iter()).enumerate() {
            out.push((format!("ah_rows_file[{i}]"), e.clone()));
        }
        out
    }

    /// `_extra_rows`: the entries `wanted(ident, whens)` selects, resolved for `link`.
    fn rows_for(
        &mut self,
        view: &InstanceView<'_>,
        link: Option<LinkId>,
        bubble: Option<u8>,
        wanted: Wanted<'_>,
    ) -> Resolved {
        let now_time = view.activity_time() as i64;
        let base = self.sh.base_facts(view, link, bubble);
        let mut out = Vec::new();
        let mut errors = Vec::new();
        for (src, e) in self.entries(view, link) {
            let ident = format!("{src}:{e}");
            let w = match whens(&e) {
                Ok(w) => w,
                Err(err) => {
                    errors.push((src, err));
                    continue;
                }
            };
            if !wanted(&ident, &w, &self.live) {
                continue;
            }
            let t = *self.row_times.entry(ident.clone()).or_insert(now_time);
            let mut facts = base.clone();
            facts.set("time", t);
            let ctx = RowCtx {
                slots: &self.sh.slots,
                facts: &facts,
                lifetime_flag: self.sh.settings.lifetime_flag,
                marker_sub: self.sh.settings.marker_sub,
                images: self.sh.m5_images.as_deref(),
                marker_kind: self.sh.m5_kind.as_ref(),
            };
            match resolve_row(&e, &ctx) {
                Ok(r) => out.push((ident, r)),
                Err(err) => errors.push((src, err)),
            }
        }
        (out, errors)
    }

    fn report(&mut self, errors: Vec<(String, String)>, api: &mut InstanceApi<'_>) {
        for (src, err) in errors {
            if self.reported.insert(format!("{src}: {err}")) {
                api.log(
                    LogNote::new("ah_rows_error")
                        .s("source", src)
                        .s("error", err)
                        .s("hint", "this row is left out; the others are sent"),
                );
            }
        }
    }

    /// The next due "after" row.
    fn next_due(&self, view: &InstanceView<'_>) -> Option<Millis> {
        let mut due = None;
        let first = view.members().first().map(|m| m.link);
        for (src, e) in self.entries(view, first) {
            let ident = format!("{src}:{e}");
            for w in whens(&e).unwrap_or_default() {
                if let When::After(step, s) = w {
                    if let Some(t) = self.steps.get(step) {
                        if !self.done.contains(&(ident.clone(), format!("{step}+{s}"))) {
                            let d = t + s;
                            due = Some(due.map_or(d, |x: Millis| x.min(d)));
                        }
                    }
                }
            }
        }
        due
    }

    fn rearm(&self, api: &mut InstanceApi<'_>) {
        let due = self.next_due(&api.view());
        match due {
            Some(d) => api.schedule_at(TIMED, d.max(api.now())),
            None => api.cancel(TIMED),
        }
    }

    /// `_send_timed_rows`: the "after" rows due now, as one delta to every member.
    fn send_timed(&mut self, api: &mut InstanceApi<'_>) {
        let now = api.now();
        let view = api.view();
        let mut due = BTreeSet::new();
        let first = view.members().first().map(|m| m.link);
        for (src, e) in self.entries(&view, first) {
            let ident = format!("{src}:{e}");
            for w in whens(&e).unwrap_or_default() {
                if let When::After(step, s) = w {
                    if self.steps.get(step).is_some_and(|t| now >= t + s) {
                        let k = (ident.clone(), format!("{step}+{s}"));
                        if !self.done.contains(&k) {
                            due.insert(k);
                        }
                    }
                }
            }
        }
        if due.is_empty() {
            return;
        }
        let idents: BTreeSet<String> = due.iter().map(|d| d.0.clone()).collect();
        let source = view.members().first().map(|m| m.link);
        let bubble = source
            .and_then(|l| view.member(l))
            .and_then(|m| m.entered_bubble);
        let (rows, errors) =
            self.rows_for(&view, source, bubble, &|ident, _, _| idents.contains(ident));
        self.done.extend(due);
        self.report(errors, api);
        let mut out = Vec::new();
        for (ident, r) in rows {
            self.live.insert(ident);
            out.push(r);
        }
        if !out.is_empty() {
            api.broadcast_rows(out);
        }
    }
}

impl ExtraRows {
    /// X9 `_timed_rows` "late" + `_send_timed_rows`: an entry meant for the snapshot that was not in any snapshot when it went
    /// out (another member's sensor row once that member joined or its instance bubble changed: the entry carries the member's
    /// character and bubble, so a change is a new entry) is sent as one delta to every member, by the first member engine
    /// with a real snapshot behind it (the Python sends it at that engine's next tick; here at the event that changed it).
    fn send_late(&mut self, api: &mut InstanceApi<'_>) {
        let mut batches: Vec<Vec<SensorRow>> = Vec::new();
        let mut all_errors = Vec::new();
        {
            let view = api.view();
            let engines: Vec<(LinkId, Option<u8>)> = view
                .members()
                .iter()
                .filter(|m| self.snapped.contains(&m.link))
                .map(|m| (m.link, m.entered_bubble))
                .collect();
            for (engine, bubble) in engines {
                let late_done = &self.late_done;
                let due: BTreeSet<String> = self
                    .entries(&view, Some(engine))
                    .into_iter()
                    .map(|(src, e)| (format!("{src}:{e}"), e))
                    .filter(|(ident, e)| {
                        !late_done.contains(ident)
                            && whens(e).is_ok_and(|w| w.contains(&When::Snapshot))
                    })
                    .map(|(ident, _)| ident)
                    .collect();
                if due.is_empty() {
                    continue;
                }
                self.late_done.extend(due.iter().cloned());
                let (rows, errors) = self.rows_for(&view, Some(engine), bubble, &|ident, _, _| {
                    due.contains(ident)
                });
                all_errors.extend(errors);
                let mut batch = Vec::new();
                for (ident, r) in rows {
                    self.live.insert(ident);
                    batch.push(r);
                }
                if !batch.is_empty() {
                    batches.push(batch);
                }
            }
        }
        self.report(all_errors, api);
        for rows in batches {
            api.broadcast_rows(rows);
        }
    }
}

impl Feature for ExtraRows {
    fn name(&self) -> &'static str {
        "extra_rows"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        let now = api.now();
        if !self.deferred.is_empty() {
            let errors = std::mem::take(&mut self.deferred);
            self.report(errors, api);
        }
        if let Some((crate::bus::PVP_TEAMS, t)) = ev.payload::<crate::bus::PvpTeams>() {
            self.teams.extend(t.teams.iter().map(|(k, v)| (*k, *v)));
            // (a new faction is a new entry: the Python's next engine tick sends it late)
            self.send_late(api);
            return;
        }
        match ev {
            InstanceEvent::MemberJoined { .. } => {
                self.steps.entry("join").or_insert(now);
                self.send_late(api);
            }
            InstanceEvent::BubbleEntered { link, .. } => {
                self.steps.entry("snapshot").or_insert(now);
                self.snapped.insert(*link);
                self.send_late(api);
            }
            InstanceEvent::SnapshotSent { link, bubble, .. } => {
                // a shared instance: this member's player sensor row for the others (each client binds the sensor naming its
                // own player), once, at its FIRST snapshot of any kind (`_snapshot` runs it for real and waited snapshots
                // alike: the joiner's row reaches the members already in with its waited start-bubble snapshot; X9, G1
                // 08:55Z), its "$bubble" = that snapshot's bubble (-1 global)
                if api.view().config().mode == Mode::Shared
                    && self.sh.settings.player_sensor.is_some()
                    && self.sensor_sent.insert(*link)
                {
                    let view = api.view();
                    let mine = view
                        .member(*link)
                        .map(|m| format!("ah_player_sensor[{}]:", m.index));
                    let others: Vec<LinkId> = view
                        .members()
                        .iter()
                        .map(|m| m.link)
                        .filter(|l| l != link)
                        .collect();
                    if let (Some(mine), false) = (mine, others.is_empty()) {
                        let (rows, errors) =
                            self.rows_for(&view, Some(*link), *bubble, &|ident, _, _| {
                                ident.starts_with(&mine)
                            });
                        self.report(errors, api);
                        let rows: Vec<SensorRow> = rows.into_iter().map(|r| r.1).collect();
                        if !rows.is_empty() {
                            api.send_rows_to(&others, rows);
                        }
                    }
                }
            }
            InstanceEvent::Spawned { .. } => {
                self.steps.entry("spawn").or_insert(now);
            }
            InstanceEvent::MemberLeft { link, .. } => {
                self.sensor_sent.remove(link);
                self.snapped.remove(link);
            }
            InstanceEvent::Timer { key } if *key == TIMED => self.send_timed(api),
            _ => return,
        }
        self.rearm(api);
    }

    fn contribute(&mut self, req: &RowRequest, view: &InstanceView<'_>, rows: &mut Vec<SensorRow>) {
        let (link, bubble, spawn) = match *req {
            RowRequest::Snapshot { link, bubble, .. } => (link, bubble, false),
            RowRequest::Spawn { link, bubble } => (link, bubble, true),
        };
        if !spawn && self.sh.settings.arm_triggers_for(bubble) {
            // ah_arm_triggers: every player-trigger slot (type 29) of the bubble armed {armed 1, since 0}
            for s in self.sh.slots.bubble(bubble.map_or(-1, i32::from)) {
                if s.key.kind == TRIGGER_TYPE && s.record {
                    if let Some(auth) = s.auth {
                        lay_row(
                            rows,
                            SensorRow {
                                slot: s.key,
                                auth,
                                body: frontier_instance::RowBody::Value(trigger_body(true, 0)),
                                reset: true,
                                sense: s.sense.is_some(),
                            },
                        );
                    }
                }
            }
        }
        let (got, errors) = if spawn {
            self.rows_for(view, Some(link), bubble, &|_, w, _| {
                w.contains(&When::Spawn)
            })
        } else {
            // `in_snapshot`: an entry for the snapshot is marked (ident, "late") - one that appears after this goes out as a delta
            for (src, e) in self.entries(view, Some(link)) {
                if whens(&e).is_ok_and(|w| w.contains(&When::Snapshot)) {
                    self.late_done.insert(format!("{src}:{e}"));
                }
            }
            self.rows_for(view, Some(link), bubble, &|ident, w, live| {
                w.contains(&When::Snapshot) || live.contains(ident)
            })
        };
        self.deferred.extend(errors);
        for (ident, r) in got {
            if spawn {
                self.live.insert(ident);
            }
            lay_row(rows, r);
        }
    }
}
