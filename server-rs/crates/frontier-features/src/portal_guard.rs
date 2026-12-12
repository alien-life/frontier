//! P3 / L2 the Cosmodrome's portal beats (XeniaDestiny/server/handlers/cosmo_roam_x360.py `portal_guard`, xdr_cosmo features): the
//! patrol's portal beats (sandbox_roam.json cosmo_patrols_1#cosmo "beats": cosmo_portal_array / _crota / _rasputin) chain a player who
//! stands 12 s in a gateway bubble into a mission area. The guard:
//!
//! * `_script_match` wrapper ([`gate`]): a beat's "min_level" / "max_level" must fit the character's level, and a beat's "ladder"
//!   {area, order, levels, tables} passes only for the area [`ladder_target`] picks (the first area of the gateway the character is level
//!   for and whose boss it has not killed, else the highest it is level for), on an ENTERING event (kind bubble / spawn whose "on" names
//!   no bubble or this one). A refusal is logged once per beat (per beat and target for the ladder) and per member: `cosmo_portal`.
//! * `_beat_tick` wrapper ([`stay_drop`]): a due beat with "stay_bubble" N is dropped when its member is no longer in bubble N.
//!
//! The character's level and boss kills come from the WorldServer (X2's Command::Feature "member_level" [character_id, level, boss_first
//! JSON], sent at the join and after a roll that changed them): [`Levels`]. The script feature (X3c) holds a `Levels`, feeds it the
//! command, and calls [`gate`] in `script_match` and [`stay_drop`] before firing a queued beat; this module is that rule.

use std::collections::{BTreeMap, BTreeSet};

use frontier_instance::LogNote;
use serde_json::Value;

use crate::json as js;

/// What the WorldServer told the instance about its characters (`items.character_level`, items state "boss_first").
#[derive(Clone, Debug, Default)]
pub struct Levels {
    /// character id -> (level, boss_first: table -> kills)
    pub by_character: BTreeMap<i64, (i64, Value)>,
}

impl Levels {
    /// Command::Feature "member_level" [character_id, level, boss_first JSON]. -> true when it was that command.
    pub fn on_command(&mut self, name: &str, args: &[String]) -> bool {
        if name != "member_level" {
            return false;
        }
        if let Some(cid) = args.first().and_then(|s| js::int_text(s)) {
            let level = args.get(1).and_then(|s| js::int_text(s)).unwrap_or(1);
            let bf = args
                .get(2)
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .filter(Value::is_object)
                .unwrap_or_else(|| Value::Object(Default::default()));
            self.by_character.insert(cid, (level, bf));
        }
        true
    }

    /// `char_level(engine)`: the character's level, 1 when unknown.
    pub fn level(&self, character_id: Option<i64>) -> i64 {
        character_id
            .and_then(|c| self.by_character.get(&c))
            .map_or(1, |l| l.0)
    }

    /// the character's boss_first record (empty when unknown)
    pub fn killed(&self, character_id: Option<i64>) -> Value {
        character_id
            .and_then(|c| self.by_character.get(&c))
            .map_or_else(|| Value::Object(Default::default()), |l| l.1.clone())
    }
}

/// `ladder_target(engine, lad)`: the first area of `order` the character is level for whose boss table it has not killed, else the
/// highest it is level for; None when it is level for none.
pub fn ladder_target(lad: &Value, level: i64, killed: &Value) -> Option<String> {
    let levels = lad.get("levels");
    let elig: Vec<String> = lad
        .get("order")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str().map(str::to_string))
        .filter(|a| level >= levels.and_then(|l| l.get(a)).and_then(js::int).unwrap_or(0))
        .collect();
    for a in &elig {
        let tab = lad
            .get("tables")
            .and_then(|t| t.get(a))
            .and_then(Value::as_str);
        let kills = tab
            .and_then(|t| killed.get(t))
            .and_then(js::int)
            .unwrap_or(0);
        if kills == 0 {
            return Some(a.clone());
        }
    }
    elig.last().cloned()
}

/// The guard's verdict on one match.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Pass,
    /// refused; the `cosmo_portal` line when this refusal is the first of its kind for the member
    Refuse(Option<LogNote>),
}

/// The per-member memory of logged refusals (`cosmo_guard_logged`, `cosmo_ladder_logged`).
#[derive(Clone, Debug, Default)]
pub struct Logged {
    pub guard: BTreeSet<String>,
    pub ladder: BTreeSet<(String, Option<String>)>,
}

/// `_script_match` wrapper. `beat` = the beat's JSON (its "min_level" / "max_level" / "ladder" keys; the Rust Beat keeps them in
/// `extra`), `kind` the event, `on_bubble` the matched "on"'s bubble, `bubble` the event's bubble.
#[allow(clippy::too_many_arguments)]
pub fn gate(
    beat_name: &str,
    beat: &Value,
    kind: &str,
    on_bubble: Option<i64>,
    bubble: Option<i64>,
    level: i64,
    killed: &Value,
    logged: &mut Logged,
) -> Verdict {
    let lo = beat.get("min_level").filter(|v| !v.is_null());
    let hi = beat.get("max_level").filter(|v| !v.is_null());
    let lad = beat.get("ladder").filter(|v| v.is_object());
    let entering =
        (kind == "bubble" || kind == "spawn") && (on_bubble.is_none() || on_bubble == bubble);
    if (lo.is_some() || hi.is_some()) && entering {
        let lo_i = lo.and_then(js::int);
        let hi_i = hi.and_then(js::int);
        if lo_i.is_some_and(|l| level < l) || hi_i.is_some_and(|h| level > h) {
            let line = logged.guard.insert(beat_name.to_string()).then(|| {
                let mut n = LogNote::new("cosmo_portal")
                    .s("beat", beat_name)
                    .i("level", level)
                    .b("passed", false);
                if let Some(l) = lo_i {
                    n = n.i("min_level", l);
                }
                if let Some(h) = hi_i {
                    n = n.i("max_level", h);
                }
                n
            });
            return Verdict::Refuse(line);
        }
    }
    if let Some(lad) = lad.filter(|_| entering) {
        let target = ladder_target(lad, level, killed);
        let this = lad.get("area").and_then(Value::as_str).map(str::to_string);
        if target != this {
            let line = logged
                .ladder
                .insert((beat_name.to_string(), target.clone()))
                .then(|| {
                    let mut n = LogNote::new("cosmo_portal").s("beat", beat_name);
                    if let Some(t) = &target {
                        n = n.s("target", t.clone());
                    }
                    if let Some(t) = &this {
                        n = n.s("this", t.clone());
                    }
                    n.b("passed", false)
                });
            return Verdict::Refuse(line);
        }
    }
    Verdict::Pass
}

/// `_beat_tick` wrapper: a due beat with "stay_bubble" N is dropped (with this line) when its member is in another bubble (`here` =
/// the member's in_bubble, else its snapshot bubble; unknown = kept).
pub fn stay_drop(beat_name: &str, beat: &Value, here: Option<i64>) -> Option<LogNote> {
    let stay = beat
        .get("stay_bubble")
        .filter(|v| !v.is_null())
        .and_then(js::int)?;
    let here = here?;
    (here != stay).then(|| {
        LogNote::new("cosmo_portal")
            .s("beat", beat_name)
            .i("stay_bubble", stay)
            .i("now_in", here)
            .b("passed", false)
    })
}
