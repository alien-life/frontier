//! control.py's CHARACTER commands on the WorldServer (destiny_re worldserver.py `_command`, `_command_chain`, `_is_command_for_me`,
//! `_precharacter_accept`; X6b, NOTES_X6B X6B-5), for X7's control-dir port (frontier-server sandbox_control.rs, board 07:57Z):
//!
//! - IN  "sandbox_character" {offer, serial, cmd, args, player, t}: re-offered until taken; every player actor sees it, the session it
//!   names ([`is_for_me`]) takes it ONCE per offer id ([`Offers::take`], process-wide).
//! - OUT "sandbox_taken" {offer} at once; "sandbox_result" {offer, serial, cmd, ok, result | error} when done; `chain`'s host part
//!   "sandbox_queue_host" {serial: "<serial>/end", cmd: "chain_end", args: ["<delay>"], player, activity, character_id}.
//!
//! Ported: give (a stack; instanced items without flags, each through the prod add_item chain), xp, level, wxp, abilities, chain.
//! Not ported (answered `ok: false` with "not ported on the Rust server"): inventory, equip, unequip, kit, ammo, bounty, give with
//! equip / replace / force / crossclass or custom:<name>, and the character-select path (R265's `_precharacter_accept`). Dev tools
//! only: no player sees them.

use std::collections::HashSet;
use std::sync::Mutex;

use serde_json::{json, Map, Value as Json};

use crate::items::Changes;
use crate::session::{Cx, Out, Session};

pub const OFFER: &str = "sandbox_character";
pub const TAKEN: &str = "sandbox_taken";
pub const RESULT: &str = "sandbox_result";
pub const QUEUE_HOST: &str = "sandbox_queue_host";

/// control.USAGE of the ported commands (the error text's " - usage: ...").
fn usage(cmd: &str) -> &'static str {
    match cmd {
        "give" => "give <item index> [quantity] [equip] [replace] [force] [crossclass] | give custom:<name> [equip] [replace]",
        "xp" => "xp <amount>",
        "level" => "level <level>",
        "wxp" => "wxp <amount|max>",
        "abilities" => "abilities <grenade> <super> <melee> <jump> <sprint> (index[:hex+hex...], -1 = none)",
        "chain" => "chain <activity index> [seconds] [noend] [orbit]",
        _ => "",
    }
}

/// The offers taken in this process (each offer id at most once).
#[derive(Default)]
pub struct Offers(Mutex<HashSet<u64>>);

impl Offers {
    /// -> true for the first taker of `offer`
    pub fn take(&self, offer: u64) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(offer)
    }
}

/// `_is_command_for_me`: no player = any session with a character; else its character's name / id (decimal, %016x, 0x%016x) or
/// the account's XUID text / id, case-insensitive.
pub fn is_for_me(player: Option<&str>, session: &Session, cx: &Cx) -> bool {
    let Some(cid) = session.character else {
        return false;
    };
    let Some(wanted) = player.filter(|p| !p.is_empty()) else {
        return true;
    };
    let mut names = vec![
        cid.to_string(),
        format!("{cid:016x}"),
        format!("0x{cid:016x}"),
    ];
    if let Some(acc) = cx.account.as_ref() {
        if let Some(n) = acc
            .character(cid)
            .and_then(|c| c.get("name"))
            .and_then(Json::as_str)
        {
            names.push(n.to_string());
        }
        names.push(acc.xuid());
        names.push(acc.account_id.to_string());
    }
    let w = wanted.to_lowercase();
    names
        .iter()
        .filter(|n| !n.is_empty())
        .any(|n| n.to_lowercase() == w)
}

fn any(ch: &Changes) -> bool {
    !ch.char_slots.is_empty()
        || !ch.account_slots.is_empty()
        || !ch.items.is_empty()
        || ch.equipped
        || ch.progressions
        || ch.level
        || !ch.cooldowns.is_empty()
}

/// What one command did: ok + result | error, the Outs for the link, and chain's host part.
pub struct Done {
    pub ok: bool,
    pub result: Json,
    pub outs: Vec<Out>,
    pub queue_host: Option<Json>,
}

impl Done {
    fn err(cmd: &str, e: impl std::fmt::Display) -> Done {
        Done {
            ok: false,
            result: json!(format!("{e} - usage: {}", usage(cmd))),
            outs: Vec::new(),
            queue_host: None,
        }
    }
}

/// `_command(cfg, log, command)` on this session's character. `serial` / `player` are the command's (chain's host part).
pub fn run(
    session: &mut Session,
    cx: &mut Cx,
    cmd: &str,
    args: &[String],
    serial: &str,
    player: Option<&str>,
) -> Done {
    let Some(cid) = session.character else {
        return Done::err(cmd, "no character on this connection");
    };
    if cmd == "chain" {
        return chain(session, cx, args, serial, player);
    }
    let Some(acc) = cx.account.as_ref() else {
        return Done::err(cmd, "no account");
    };
    let Some(mut c) = acc.character(cid).cloned() else {
        return Done::err(cmd, "no character");
    };
    let mut inv = acc.inventory.clone();
    let rules = cx.rules;
    let (cat, opts) = (&rules.catalog, &rules.opts);
    let mut changes = Changes::default();
    let mut notes: Vec<Json> = Vec::new();
    let mut lines: Vec<(&'static str, Json)> = Vec::new();
    let r: Result<(), String> = (|| {
        match cmd {
            "give" => {
                let first = args.first().ok_or("list index out of range")?;
                if first.to_lowercase().starts_with("custom:") {
                    return Err("give custom:<name> is not ported on the Rust server".into());
                }
                let words: Vec<String> = args[1..].iter().map(|a| a.to_lowercase()).collect();
                let flags: Vec<&String> = words
                    .iter()
                    .filter(|w| ["equip", "replace", "force", "crossclass"].contains(&w.as_str()))
                    .collect();
                let numbers: Vec<&String> = words.iter().filter(|w| !flags.contains(w)).collect();
                if numbers
                    .iter()
                    .any(|w| !w.chars().all(|ch| ch.is_ascii_digit()) || w.is_empty())
                    || numbers.len() > 1
                {
                    return Err(format!("unknown word(s) {numbers:?}"));
                }
                if !flags.is_empty() {
                    return Err("give with equip / replace / force / crossclass is not ported on the Rust server".into());
                }
                let index: i64 = first
                    .parse()
                    .map_err(|_| format!("invalid literal for int() with base 10: '{first}'"))?;
                let quantity: i64 = numbers.first().and_then(|n| n.parse().ok()).unwrap_or(1);
                if quantity < 1 {
                    return Err("quantity >= 1".into());
                }
                let info = cat.item(index).cloned().unwrap_or(Json::Null);
                let bucket = info.get("bucket").and_then(Json::as_i64);
                if info.get("instanced") == Some(&Json::Bool(false)) {
                    let (d, note) = crate::gear::add_stack(
                        &mut c, &mut inv, cat, index, quantity, bucket, None,
                    )?;
                    changes.merge(d);
                    notes.push(Json::Object(note));
                } else {
                    if bucket.is_none() && info.get("equip_slot").and_then(Json::as_i64).is_none() {
                        return Err(format!("the bucket of item {index} is not known (not in game/arsenal.json, the built-in table or ws_item_catalog_file)"));
                    }
                    let mut given = Vec::new();
                    let mut not_given = Vec::new();
                    for _ in 0..quantity {
                        match crate::gear::add_item_with(
                            &mut c,
                            &mut inv,
                            cat,
                            index,
                            &crate::gear::AddItem::default(),
                            opts,
                        ) {
                            Ok((d, note)) => {
                                changes.merge(d);
                                given.push(Json::Object(note));
                            }
                            Err(e) => not_given.push(json!({"index": index, "reason": e})),
                        }
                    }
                    if given.is_empty() {
                        let why = not_given
                            .first()
                            .and_then(|n| n["reason"].as_str())
                            .unwrap_or("")
                            .to_string();
                        return Err(format!("{why} - nothing given"));
                    }
                    let mut s = Map::new();
                    s.insert("given".into(), json!(given));
                    if !not_given.is_empty() {
                        s.insert("not_given".into(), json!(not_given));
                    }
                    notes.push(Json::Object(s));
                }
            }
            "xp" | "level" => {
                let a: i64 = args
                    .first()
                    .ok_or("list index out of range")?
                    .parse()
                    .map_err(|_| {
                        format!("invalid literal for int() with base 10: '{}'", args[0])
                    })?;
                let current = crate::econ::progression::experience(&c, cat);
                let target = if cmd == "xp" {
                    a + current
                } else {
                    cat.xp_for_level(a)
                };
                if target < 0 {
                    return Err("experience cannot go below 0".into());
                }
                // items.add_xp through the prod wrappers (fr2 gear_sync / weapon_level, level_send, progression; not earning)
                let x = crate::econ::XpCtx {
                    earning: false,
                    bounty: false,
                    carry: &cx.world.xp_carry,
                };
                let (d, note) = crate::econ::add_xp(
                    &mut c,
                    &mut inv,
                    cat,
                    target - current,
                    None,
                    opts,
                    &x,
                    &mut lines,
                );
                changes.merge(d);
                notes.push(Json::Object(note));
            }
            "wxp" => {
                if !crate::gear::progress_on(opts) {
                    return Err("ws_weapon_progress and ws_armour_progress are off (set one to earn or max)".into());
                }
                let a = args.first().ok_or("list index out of range")?;
                let amount = if a.eq_ignore_ascii_case("max") {
                    1_000_000_000
                } else {
                    a.parse()
                        .map_err(|_| format!("invalid literal for int() with base 10: '{a}'"))?
                };
                let (d, w) = crate::items::add_gear_xp(&mut c, cat, amount, opts);
                changes.merge(d);
                notes.push(if w.is_empty() {
                    json!({"weapon_xp": "no worn weapon or armour piece with a progression to raise"})
                } else {
                    json!({"weapon_xp": w})
                });
            }
            "abilities" => {
                let mut values = Vec::new();
                for a in args {
                    let (head, mods) = a.split_once(':').unwrap_or((a.as_str(), ""));
                    let mut words: Vec<i64> = Vec::new();
                    for w in mods.split('+').filter(|w| !w.is_empty()) {
                        words.push(
                            i64::from_str_radix(w, 16).map_err(|_| {
                                format!("invalid literal for int() with base 16: '{w}'")
                            })? & 0xFFFF_FFFF,
                        );
                    }
                    if words.len() > 8 {
                        return Err(format!("{a}: at most 8 modifier hashes per entry"));
                    }
                    words.resize(8, 0);
                    let index: i64 = head
                        .parse()
                        .map_err(|_| format!("invalid literal for int() with base 10: '{head}'"))?;
                    values.push((index, words));
                }
                if values.len() != 5 || !values.iter().all(|(i, _)| (-1..=127).contains(i)) {
                    return Err("five indices, each -1 (none) or 0..127".into());
                }
                let v: Vec<Json> = values
                    .iter()
                    .map(|(i, w)| json!({"index": i, "words": w}))
                    .collect();
                let s = crate::items::state_mut(&mut c, true).ok_or("no state")?;
                s.insert("abilities".into(), json!(v));
                notes.push(json!({"abilities": v, "order": "grenade, super, melee, jump, sprint (research's reading)"}));
            }
            "inventory" | "equip" | "unequip" | "kit" | "ammo" | "bounty" => {
                return Err(format!("{cmd} is not ported on the Rust server"));
            }
            other => return Err(format!("not a character command: {other}")),
        }
        Ok(())
    })();
    for (n, f) in lines {
        cx.notes.push(crate::session::Note {
            name: n,
            fields: f.as_object().cloned().unwrap_or_default(),
        });
    }
    if let Err(e) = r {
        return Done::err(cmd, e);
    }
    if let Some(a) = cx.account.as_mut() {
        a.inventory = inv;
        if let Some(slot) = a.character_mut(cid) {
            *slot = c.clone();
        }
    }
    cx.dirty = true;
    if cmd == "abilities" {
        let peer = session
            .peer_push(
                cx,
                &c,
                "sandbox_ctl abilities: the peer gear block's ability entries (delta)",
                false,
            )
            .ok()
            .flatten();
        let pushed = peer.is_some();
        return Done {
            ok: true,
            result: json!({"character_id": cid, "done": notes, "pushed": pushed}),
            outs: peer.into_iter().collect(),
            queue_host: None,
        };
    }
    let (outs, pushes) = if any(&changes) {
        match session.items_push(cx, cid, &changes, &format!("sandbox_ctl {cmd} (delta)")) {
            Ok((o, p)) => (o, p),
            Err(e) => return Done::err(cmd, e),
        }
    } else {
        (Vec::new(), Vec::new())
    };
    let pushes: Json = if pushes.is_empty() {
        Json::Null
    } else {
        json!(pushes
            .iter()
            .map(|(f, v)| json!({"family": f, "version": v}))
            .collect::<Vec<_>>())
    };
    Done {
        ok: true,
        result: json!({"character_id": cid, "done": notes, "pushes": pushes,
                       "level": crate::items::character_level(&c)}),
        outs,
        queue_host: None,
    }
}

/// `_command_chain`: the activity record steps are Session::chain's; the host part (Lifetime 8 after `delay`) is queued.
fn chain(
    session: &mut Session,
    cx: &mut Cx,
    args: &[String],
    serial: &str,
    player: Option<&str>,
) -> Done {
    let parsed: Result<(i64, bool, bool, f64), String> = (|| {
        let a = args.first().ok_or("list index out of range")?;
        let index: i64 = a
            .parse()
            .map_err(|_| format!("invalid literal for int() with base 10: '{a}'"))?;
        let words: Vec<String> = args[1..].iter().map(|w| w.to_lowercase()).collect();
        let orbit = words.iter().any(|w| w == "orbit");
        let end = !words.iter().any(|w| w == "noend") && !orbit;
        let numbers: Vec<&String> = words
            .iter()
            .filter(|w| *w != "noend" && *w != "orbit")
            .collect();
        if numbers.len() > 1 {
            return Err(format!("unknown word(s) {:?}", &numbers[1..]));
        }
        let delay: f64 = match numbers.first() {
            Some(n) => n
                .parse()
                .map_err(|_| format!("could not convert string to float: '{n}'"))?,
            None => 2.0,
        };
        if !(0..0x8000).contains(&index) || !(0.0..=600.0).contains(&delay) {
            return Err("an activity index 0..32767 and 0..600 seconds".into());
        }
        Ok((index, orbit, end, delay))
    })();
    let (index, orbit, end, delay) = match parsed {
        Ok(p) => p,
        Err(e) => return Done::err("chain", e),
    };
    let outs = match session.chain(cx, index, orbit) {
        Ok(o) => o,
        Err(e) => return Done::err("chain", e),
    };
    let cid = session.character.unwrap_or(0);
    let end_serial = format!("{serial}/end");
    let queue_host = end.then(|| {
        json!({"serial": end_serial, "cmd": "chain_end", "args": [fmt_g(delay)], "player": player,
               "parent": serial, "activity": index, "character_id": cid})
    });
    Done {
        ok: true,
        result: json!({"character_id": cid, "to_activity": index,
                       "lifetime_end": if end { json!({"after": delay, "serial": end_serial}) } else { Json::Null }}),
        outs,
        queue_host,
    }
}

/// Python's "%g" for the delay (2.0 -> "2", 0.5 -> "0.5").
fn fmt_g(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}
