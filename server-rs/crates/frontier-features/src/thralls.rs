//! SP6 Cursed Thralls on the way to Omnigul (XeniaDestiny/server/handlers/omnigul_thralls_x360.py, setting `xdr_omnigul_thralls`):
//! two parts (the patrol's Skywatch bubble 0, Omnigul's Will row 346 bubble 10), each a list of squads placed with their AI
//! objective and task (squad_objectives `tick`: when a member is settled in the part's bubble, the squads whose latest order is
//! not this part's are placed), counts scaled by the instance's members (`per_member`, `max_cell`, chosen when every squad is
//! due), each with its own respawn; the part ends at its `until_beat` (the squads keep their units, the bubble's respawn from
//! there), and the instance part also at the beacon layer's end clear (Command "clear_bubble" with an "end_clear" source, Y11).
//! Not ported: the kill table override (`table`, null in staging and prod).

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_instance::{
    Feature, InstanceApi, InstanceEvent, LinkId, LogNote, Millis, Record, RowBody, SlotKey,
};
use serde_json::{json, Map, Value};

use crate::bus::{BeatFired, ReleaseSquads, BEAT, PLACE_SQUADS, RELEASE_SQUADS};
use crate::defend_feature::place_message;
use crate::json as js;
use crate::rows::SQUAD_AUTH;
use crate::sandbox::base_name;
use crate::slots::{key_text, slot_key};
use crate::Shared;

pub const SOURCE: &str = "omnigul thralls";
const TICK: u64 = 1;
const TICK_MS: Millis = 1_000;
const SPAWN_SETTLE_MS: Millis = 10_000;

fn default_tasks(objective: &str) -> Option<Value> {
    match objective.to_uppercase().as_str() {
        "34E80EED/3/18" => Some(json!([1, 1])),
        "74D68DD5/3/1" => Some(json!([1, 1, 1])),
        "74D68DD5/3/0" => Some(json!([1, 1, 1, 1, 1, 1, 1])),
        _ => None,
    }
}

/// One part (`_part`).
#[derive(Clone, Debug)]
pub struct Part {
    pub name: &'static str,
    pub scenario: String,
    pub rows: Option<Vec<i64>>,
    pub bubble: u8,
    pub settle_ms: Millis,
    pub until_beat: Option<String>,
    pub specs: Vec<Value>,
    pub per_member: i64,
    pub max_cell: i64,
}

fn part(raw: Option<&Value>, name: &'static str, top: &Map<String, Value>) -> Option<Part> {
    let r = raw?.as_object()?;
    if r.get("enabled") == Some(&Value::Bool(false)) {
        return None;
    }
    let mut specs = Vec::new();
    for s in r
        .get("squads")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(mut s) = s.as_object().cloned() else {
            continue;
        };
        if s.get("squad").and_then(slot_key).is_none() {
            continue;
        }
        if let Some(o) = s.get("objective").and_then(Value::as_str) {
            if s.get("tasks").is_none_or(Value::is_null) {
                if let Some(t) = default_tasks(o) {
                    s.insert("tasks".into(), t);
                }
            }
        }
        if !s.contains_key("respawn") {
            s.insert(
                "respawn".into(),
                r.get("respawn").cloned().unwrap_or(Value::Null),
            );
        }
        specs.push(Value::Object(s));
    }
    if specs.is_empty() {
        return None;
    }
    Some(Part {
        name,
        scenario: r
            .get("scenario")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        rows: r
            .get("rows")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(js::int).collect()),
        bubble: r.get("bubble").and_then(js::int).unwrap_or(0) as u8,
        settle_ms: js::ms(r.get("settle_s").and_then(js::float).unwrap_or(12.0)),
        until_beat: r
            .get("until_beat")
            .and_then(Value::as_str)
            .map(str::to_string),
        specs,
        per_member: r
            .get("per_member")
            .or(top.get("per_member"))
            .and_then(js::int)
            .unwrap_or(1),
        max_cell: top.get("max_cell").and_then(js::int).unwrap_or(8),
    })
}

/// `config` + `part_of`: the part this instance runs (its scenario and row), if any.
pub fn part_for(settings: &Map<String, Value>, scenario: &str, row: i64) -> Option<Part> {
    let raw = settings.get("xdr_omnigul_thralls")?.as_object()?;
    if !js::truthy(raw.get("enabled")) {
        return None;
    }
    let base = base_name(scenario);
    [
        part(raw.get("patrol"), "patrol", raw),
        part(raw.get("instance"), "instance", raw),
    ]
    .into_iter()
    .flatten()
    .find(|p| p.scenario == base && p.rows.as_ref().is_none_or(|r| r.contains(&row)))
}

/// `scale`: every non-zero cell + per_member for each member beyond the first, capped.
pub fn scale(cells: &[i64], members: i64, per_member: i64, max_cell: i64) -> Vec<i64> {
    let extra = (members - 1).max(0) * per_member.max(0);
    cells
        .iter()
        .map(|c| if *c > 0 { (c + extra).min(max_cell) } else { 0 })
        .collect()
}

pub struct Thralls {
    sh: Arc<Shared>,
    part: Part,
    /// the scaled specs in use and the member count they were scaled for
    specs: Option<(Vec<Value>, i64)>,
    /// the latest squad order sent per slot: (cells, objective reference)
    ordered: BTreeMap<SlotKey, (Vec<i64>, Option<SlotKey>)>,
    spawned_at: BTreeMap<LinkId, Millis>,
    mark: BTreeMap<LinkId, (Option<u8>, Millis)>,
    ended: bool,
}

impl Thralls {
    pub fn new(sh: Arc<Shared>, part: Part) -> Thralls {
        Thralls {
            sh,
            part,
            specs: None,
            ordered: BTreeMap::new(),
            spawned_at: BTreeMap::new(),
            mark: BTreeMap::new(),
            ended: false,
        }
    }

    /// `squad_objectives.due`: the specs whose latest order is not theirs (never placed, cleared, other counts / objective).
    fn due(&self, specs: &[Value]) -> Vec<String> {
        specs
            .iter()
            .filter_map(|s| {
                let key = s.get("squad").and_then(slot_key)?;
                let cells: Vec<i64> = js::one_or_many(s.get("cells"))
                    .iter()
                    .filter_map(|x| js::int(x))
                    .collect();
                let want = s.get("objective").and_then(slot_key);
                let due = match self.ordered.get(&key) {
                    None => true,
                    Some((c, o)) => *c != cells || (want.is_some() && *o != want),
                };
                due.then(|| key_text(&key))
            })
            .collect()
    }

    /// `squad_objectives.settled` for any member: spawned 10 s ago, `settle_s` in the part's bubble.
    fn settled(&mut self, api: &InstanceApi<'_>) -> bool {
        let now = api.now();
        let mut ok = false;
        for m in api.view().members() {
            if !m.spawned
                || self
                    .spawned_at
                    .get(&m.link)
                    .is_none_or(|t| now.saturating_sub(*t) < SPAWN_SETTLE_MS)
            {
                continue;
            }
            let here = m.entered_bubble.or(m.in_bubble);
            let e = self.mark.entry(m.link).or_insert((here, now));
            if e.0 != here {
                *e = (here, now);
            }
            if here == Some(self.part.bubble)
                && m.order.is_none()
                && now.saturating_sub(e.1) >= self.part.settle_ms
            {
                ok = true;
            }
        }
        ok
    }

    fn tick(&mut self, api: &mut InstanceApi<'_>) {
        if self.ended {
            return;
        }
        let n = api.view().members().len().max(1) as i64;
        let all_due = match &self.specs {
            None => true,
            Some((s, _)) => self.due(s).len() == s.len(),
        };
        if all_due && self.specs.as_ref().is_none_or(|(_, m)| *m != n) {
            let scaled: Vec<Value> = self
                .part
                .specs
                .iter()
                .map(|s| {
                    let mut s = s.clone();
                    let cells: Vec<i64> = js::one_or_many(s.get("cells"))
                        .iter()
                        .filter_map(|x| js::int(x))
                        .collect();
                    s["cells"] = json!(scale(&cells, n, self.part.per_member, self.part.max_cell));
                    s
                })
                .collect();
            self.specs = Some((scaled, n));
        }
        if !self.settled(api) {
            return;
        }
        let Some((specs, members)) = self.specs.clone() else {
            return;
        };
        let due = self.due(&specs);
        if due.is_empty() {
            return;
        }
        let todo: Vec<Value> = specs
            .into_iter()
            .filter(|s| {
                s.get("squad")
                    .and_then(slot_key)
                    .is_some_and(|k| due.contains(&key_text(&k)))
            })
            .collect();
        let (msg, out) = place_message(&self.sh, self.part.bubble, &todo, SOURCE.into());
        // the orders are known now (the script places them in this same handle call)
        for sq in &msg.squads {
            let obj = sq.entry.get("objective").and_then(slot_key);
            self.ordered.insert(sq.key, (sq.cells.clone(), obj));
        }
        api.raise_any(PLACE_SQUADS, Arc::new(msg));
        api.log(
            LogNote::new("omnigul_thralls")
                .s("part", self.part.name)
                .s("placed", Value::Array(out).to_string())
                .i("members", members)
                .i("bubble", self.part.bubble as i64),
        );
    }

    /// `_end`: the squads keep their units; their own respawn goes.
    fn end(&mut self, why: String, api: &mut InstanceApi<'_>) {
        if self.ended {
            return;
        }
        self.ended = true;
        let keys: Vec<SlotKey> = self
            .part
            .specs
            .iter()
            .filter_map(|s| s.get("squad").and_then(slot_key))
            .collect();
        api.raise_any(
            RELEASE_SQUADS,
            Arc::new(ReleaseSquads {
                keys,
                respawn: None,
            }),
        );
        api.cancel(TICK);
        api.log(
            LogNote::new("omnigul_thralls")
                .s("part", self.part.name)
                .s("ended", why),
        );
    }

    fn note_rows(&mut self, rows: &[frontier_instance::SensorRow]) {
        for r in rows.iter().filter(|r| r.auth == SQUAD_AUTH) {
            let RowBody::Value(v) = &r.body else { continue };
            let cells = match v.get(0x2C).and_then(|w| w.get(4)) {
                Some(Record::List(l)) => l
                    .iter()
                    .flatten()
                    .filter_map(|c| match c {
                        Record::Int(x) => Some(*x as i64),
                        _ => None,
                    })
                    .collect(),
                _ => continue,
            };
            let obj = v.get(0).and_then(|o| {
                Some(SlotKey {
                    bundle: o.int_at(&[0])? as u32,
                    kind: o.int_at(&[4])? as u16,
                    index: o.int_at(&[6])? as u16,
                })
            });
            if self.ordered.contains_key(&r.slot)
                || self
                    .part
                    .specs
                    .iter()
                    .any(|s| s.get("squad").and_then(slot_key) == Some(r.slot))
            {
                self.ordered.insert(r.slot, (cells, obj));
            }
        }
    }
}

impl Feature for Thralls {
    fn name(&self) -> &'static str {
        "omnigul_thralls"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::MemberJoined { .. } if !self.ended && !api.is_scheduled(TICK) => {
                api.schedule_in(TICK, TICK_MS)
            }
            InstanceEvent::Spawned { link, .. } => {
                self.spawned_at.entry(*link).or_insert(api.now());
            }
            InstanceEvent::MemberLeft { link, .. } => {
                self.spawned_at.remove(link);
                self.mark.remove(link);
            }
            InstanceEvent::RowsSent { rows, .. } => self.note_rows(rows),
            InstanceEvent::Custom { topic, .. } if topic == BEAT => {
                if let Some((_, b)) = ev.payload::<BeatFired>() {
                    if self.part.until_beat.as_deref() == Some(b.name.as_str()) {
                        let why = format!("beat {}", b.name);
                        self.end(why, api);
                    }
                }
            }
            // OW `xdr_end_cleared` (omnigul_thralls_x360 link_tick): the instance part is over once the beacon layer's end clear
            // took the area back (frontier-host area.rs sends Command "clear_bubble" [bubble, "end_clear <area>"]); without this
            // a clear makes the squads due again and the lead-up would be placed after the objective is complete
            InstanceEvent::Command { name, args }
                if name == "clear_bubble"
                    && self.part.name == "instance"
                    && args.get(1).is_some_and(|s| {
                        s.starts_with("end_clear") || s.starts_with("end clear")
                    }) =>
            {
                self.end("end clear".into(), api);
            }
            InstanceEvent::Timer { key } if *key == TICK => {
                self.tick(api);
                if !self.ended && !api.view().members().is_empty() {
                    api.schedule_in(TICK, TICK_MS);
                }
            }
            _ => {}
        }
    }
}
