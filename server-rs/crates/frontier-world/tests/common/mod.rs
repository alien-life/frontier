//! The scenario runner shared by the parity tests: a scenario (py_ref.py's format) replayed into frontier_world::Session
//! with one player per identity, every Out compared with the Python's.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::io::Read;

use frontier_world::model::{hex, Account, AccountBook};
use frontier_world::rules::{Rules, World};
use frontier_world::session::{Cx, Session};
use serde_json::Value as Json;

/// X8: the notices every scenario's sessions queued (Session.notices, which the actor publishes), by scenario name, in order.
pub static NOTICES: std::sync::Mutex<Vec<(String, frontier_instance::Notice)>> =
    std::sync::Mutex::new(Vec::new());

pub fn read_gz_doc(path: &str) -> Json {
    let f = std::fs::File::open(path).expect("vectors file");
    let mut s = String::new();
    flate2::read::GzDecoder::new(f)
        .read_to_string(&mut s)
        .expect("gzip");
    serde_json::from_str::<Json>(&s).expect("json")
}

pub fn read_gz(path: &str) -> Vec<Json> {
    read_gz_doc(path).as_array().cloned().unwrap_or_default()
}

pub fn vectors() -> Vec<Json> {
    read_gz(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/py_vectors.json.gz"
    ))
}

pub fn content_root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../destiny_re")
}

pub fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap_or(0))
        .collect()
}

/// Runs one scenario; -> (per message: (equal, total), first differences)
pub fn run(v: &Json, counts: &mut BTreeMap<String, (usize, usize)>) -> Vec<String> {
    let name = v["name"].as_str().unwrap_or("?");
    let sc = &v["scenario"];
    let expected = &v["result"];
    let settings = sc["cfg"].as_object().cloned().unwrap_or_default();
    let rules = Rules::new(&settings, &content_root()).expect("rules");
    let book = match &sc["state"] {
        Json::Null => AccountBook::in_memory(),
        d => AccountBook::from_document(d).expect("fixture state"),
    };
    let world = World::new(book);
    // X6: raid_first's record beside a temp accounts file (the Python's py_ref puts ws_state_file in its temp dir)
    let rf_dir = std::env::temp_dir().join(format!("x6_parity_{}_{name}", std::process::id()));
    let _ = std::fs::create_dir_all(&rf_dir);
    let mut rf_settings = settings.clone();
    rf_settings.insert(
        "ws_state_file".into(),
        Json::from(rf_dir.join("accounts.json").display().to_string()),
    );
    world.raid_first.configure(&rf_settings, None);
    world.nightfall_loot.configure(&rf_settings, None);
    let mut sessions: HashMap<i64, Session> = HashMap::new();
    let mut players: HashMap<String, Option<Account>> = HashMap::new();
    let mut diffs = Vec::new();
    let mut token = 0u64;
    let mut shared_pending: HashMap<i64, Vec<frontier_world::loot::LootIn>> = HashMap::new();
    for (i, step) in sc["steps"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        let key = step["session"].as_i64().unwrap_or(0);
        let identity = step["identity"].as_str().map(str::to_string);
        let pkey = identity.clone().unwrap_or_else(|| format!("session {key}"));
        let player = players.entry(pkey).or_insert(None);
        let session = sessions.entry(key).or_insert_with(|| {
            token += 1;
            Session::new(identity.clone(), token)
        });
        let payload = unhex(step["hex"].as_str().unwrap_or(""));
        let id = step["id"].as_u64().unwrap_or(0) as u32;
        let op = step["op"].as_str().unwrap_or("");
        let mut cx = Cx {
            rules: &rules,
            world: &world,
            now: step["t"].as_f64().unwrap_or(0.0),
            account: player,
            features: &[],
            notes: Vec::new(),
            dirty: false,
        };
        let label = match op {
            "req" => format!("req {}", u16::from_be_bytes([payload[0], payload[1]])),
            "sub" => format!("sub family {}", payload[0]),
            "unsub" => format!("unsub family {}", payload[0]),
            "loot" => "loot events".to_string(),
            "join" => "activity join".to_string(),
            "join_tick" => "activity join + record".to_string(),
            "player_tick" => "family-2 follow".to_string(),
            "fireteam_tick" => "family-7 follow".to_string(),
            "emit" => format!("emit {}", step["topic"].as_str().unwrap_or("")),
            "chain" => "beat chain".to_string(),
            "m4" => "m4 completion".to_string(),
            "give" => "fixture give".to_string(),
            "tick" => "tick (loot + bounty)".to_string(),
            "leave" => "activity leave".to_string(),
            "crucible_reward" => "crucible reward".to_string(),
            "post" => "bounty post".to_string(),
            "abandon" => "req 402 abandon".to_string(),
            other => other.to_string(),
        };
        let outs = match op {
            "req" => session.on_request(&mut cx, id, &payload),
            "sub" => session.on_subscribe(&mut cx, 0x0C, id, &payload),
            "unsub" => session.on_subscribe(&mut cx, 0x0E, id, &payload),
            "close" => Some(session.on_close(&mut cx)),
            "emit" if step["topic"] == "nightfall_complete" => {
                // X6: nightfall_loot's award, then this link's delivery (its _loot_tick wrapper)
                world
                    .nightfall_loot
                    .award(&step["fields"], cx.now, &rules.loot.engram_kinds);
                Some(frontier_world::nightfall_loot::deliver(
                    &world.nightfall_loot,
                    session,
                    &mut cx,
                ))
            }
            "emit" if step["topic"] == "raid_complete" => {
                // X6: raid_first's award, then this link's tick part of _loot_tick (the delivery)
                world.raid_first.award(&step["fields"], cx.now);
                Some(frontier_world::raid_first::deliver(
                    &world.raid_first,
                    session,
                    &mut cx,
                ))
            }
            "rechain_ft" => {
                session.reset_chained(&mut cx, step["serial"].as_str().unwrap_or("pt5d:enter:"));
                Some(Vec::new())
            }
            "rechain" => {
                session.reset_chained(&mut cx, "beacon:enter:raid:186:1");
                Some(Vec::new())
            }
            "leave" => {
                session.activity_left(&mut cx);
                Some(Vec::new())
            }
            "crucible_reward" => {
                let ev = crucible_event(&settings, session.character, &step["fields"]);
                match frontier_world::econ::custom_event_loot(
                    cx.account,
                    &world,
                    &rules,
                    "crucible_reward",
                    &ev,
                    cx.now,
                ) {
                    Some((_cid, evs)) => {
                        cx.dirty = true;
                        Some(session.on_loot(&mut cx, &evs))
                    }
                    None => Some(Vec::new()),
                }
            }
            "emit" => {
                let topic = step["topic"].as_str().unwrap_or("").to_string();
                if let Some(b) = rules.opts.econ.bounties.as_ref() {
                    frontier_world::bounties::bridge(b, &world, &topic, &step["fields"], cx.now);
                }
                match frontier_world::econ::custom_event_loot(
                    cx.account,
                    &world,
                    &rules,
                    &topic,
                    &step["fields"],
                    cx.now,
                ) {
                    Some((_cid, evs)) => {
                        cx.dirty = true;
                        Some(session.on_loot(&mut cx, &evs))
                    }
                    None => Some(Vec::new()),
                }
            }
            "m4" => {
                // X8: m4_earth record_completion on the character; the first time its activity_complete goes through the bus
                // consumers (tower_x360's bounty bridge, econ_income) as the actor would route it, then the loot tick
                session.m4_record(&mut cx, &step["fields"]);
                let mut evs = Vec::new();
                for (topic, f) in std::mem::take(&mut session.publish) {
                    if let Some(b) = rules.opts.econ.bounties.as_ref() {
                        frontier_world::bounties::bridge(b, &world, &topic, &f, cx.now);
                    }
                    if let Some((_cid, e)) = frontier_world::econ::custom_event_loot(
                        cx.account, &world, &rules, &topic, &f, cx.now,
                    ) {
                        cx.dirty = true;
                        evs.extend(e);
                    }
                }
                Some(session.on_loot(&mut cx, &evs))
            }
            "player_tick" => Some(session.player_tick(&mut cx).unwrap_or_default()),
            "fireteam_tick" => Some(session.fireteam_tick(&mut cx).unwrap_or_default()),
            "join_tick" => {
                session.activity_joined(&mut cx, step["activity"].as_i64());
                Some(session.activity_record_auto(&mut cx).unwrap_or_default())
            }
            "join" => {
                session.activity_joined(&mut cx, step["activity"].as_i64());
                Some(Vec::new())
            }
            "command" => {
                let args: Vec<String> = step["args"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                Some(
                    frontier_world::control_cmd::run(
                        session,
                        &mut cx,
                        step["cmd"].as_str().unwrap_or(""),
                        &args,
                        "test",
                        None,
                    )
                    .outs,
                )
            }
            "chain" => Some(
                session
                    .chain(&mut cx, step["activity"].as_i64().unwrap_or(0), false)
                    .unwrap_or_default(),
            ),
            "loot" => {
                let raw = step["events"].as_array().cloned().unwrap_or_default();
                let events: Vec<frontier_world::loot::LootIn> = raw
                    .iter()
                    .map(frontier_world::loot::LootIn::from_json)
                    .collect();
                // Z2: an event with "share_to" also goes to the other members as the WorldService fans it out (share_targets_with)
                for ev in raw.iter().filter(|e| e.get("share_to").is_some()) {
                    if let Some(owner) = session.character {
                        for (cid, copy) in share_copies(&rules, &world, owner as i64, ev, cx.now) {
                            shared_pending.entry(cid).or_default().push(copy);
                        }
                    }
                }
                Some(session.on_loot(&mut cx, &events))
            }
            "give" => {
                give(&rules, &world, &mut cx, session.character, step);
                Some(Vec::new())
            }
            "tick" => {
                // Z2: the shared copies queued for this character roll first (the Python's _loot_tick drains them with its own)
                let mut outs = match session
                    .character
                    .and_then(|c| shared_pending.remove(&(c as i64)))
                {
                    Some(copies) => session.on_loot(&mut cx, &copies),
                    None => Vec::new(),
                };
                outs.extend(session.tick(&mut cx));
                Some(outs)
            }
            // Y10: the instance's "squad_table" / "squad_table_drop" world events as the WorldServer's route_event takes them
            "cave_keys" => {
                world.cave.event_keys(
                    &serde_json::json!({"squads": step["squads"], "table": step["table"], "ttl_s": step["ttl_s"]}),
                    cx.now,
                );
                Some(Vec::new())
            }
            "cave_drop" => {
                world
                    .cave
                    .event_drop(&serde_json::json!({"squads": step["squads"]}));
                Some(Vec::new())
            }
            "post" => {
                if let (Some(b), Some(cid)) = (rules.opts.econ.bounties.as_ref(), session.character)
                {
                    frontier_world::bounties::post(b, &world, cid, &step["event"], None, cx.now);
                }
                Some(Vec::new())
            }
            "abandon" => {
                let p = unhex(expected["steps"][i]["hex_used"].as_str().unwrap_or(""));
                session.on_request(&mut cx, id, &p)
            }
            _ => panic!("op {op}"),
        };
        // the actor's publish_session: the notices raised without a session (Y10: postmaster, NEW SUBCLASS; X8 clamps), the
        // delayed ones as if their timer ran
        let _ = session.cap_notices(&world);
        let delayed: Vec<_> = session.delayed_notices.drain(..).map(|d| d.1).collect();
        session.notices.extend(delayed);
        for n in session.notices.drain(..) {
            NOTICES
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((name.to_string(), n));
        }
        if cx.dirty {
            if let Some(acc) = cx.account.as_ref() {
                world.book.commit(acc);
            }
        }
        let errors: Vec<String> = cx
            .notes
            .iter()
            .filter(|n| n.name == "bap_error")
            .map(|n| Json::Object(n.fields.clone()).to_string())
            .collect();
        if op == "close" {
            sessions.remove(&key);
        }
        let got: Option<Vec<Json>> = outs.map(|o| {
            o.iter()
                .map(|o| serde_json::json!([o.msg, o.id, o.status, hex(&o.payload)]))
                .collect()
        });
        let want: Option<Vec<Json>> = expected["steps"][i]["outs"].as_array().cloned();
        if let Ok(dir) = std::env::var("PARITY_DUMP") {
            let _ = std::fs::write(
                format!("{dir}/{name}.{i}.json"),
                serde_json::json!({"rust": got, "python": want, "rust_state": world.book.document().0}).to_string(),
            );
        }
        let c = counts.entry(label.clone()).or_insert((0, 0));
        c.1 += 1;
        if got == want {
            c.0 += 1;
        } else {
            diffs.push(format!(
                "{name} step {i} ({label}): rust {} python {} {errors:?}",
                serde_json::to_string(&got).unwrap_or_default(),
                serde_json::to_string(&want).unwrap_or_default()
            ));
        }
    }
    if !expected["state"].is_null() {
        let (doc, _) = world.book.document();
        let mut a = doc["accounts"].clone();
        let mut b = expected["state"]["accounts"].clone();
        normalise(&mut a);
        normalise(&mut b);
        let c = counts.entry("state file".into()).or_insert((0, 0));
        c.1 += 1;
        if a == b {
            c.0 += 1;
        } else {
            diffs.push(format!("{name}: state differs:\n rust {a}\n python {b}"));
        }
    }
    diffs
}

/// Numbers compared as numbers (an integer-valued float equals the integer). X2-12: fr2 armour_rolls' mark "fr2_ar" on a WEAPON
/// record is left out (the Python's item_values marks the stored pieces at some sends and not at others; a weapon has no armour
/// column, so the mark changes no output: NOTES_X2 X2-5 / X2-12).
pub fn normalise(v: &mut Json) {
    if let Json::Object(o) = v {
        if o.get("equip_slot")
            .and_then(Json::as_i64)
            .is_some_and(|s| (6..=8).contains(&s))
        {
            o.remove("fr2_ar");
        }
    }
    match v {
        Json::Number(n) => {
            if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f.abs() < 9.0e15 {
                    *v = Json::from(f as i64);
                }
            }
        }
        Json::Array(a) => a.iter_mut().for_each(normalise),
        Json::Object(o) => o.values_mut().for_each(normalise),
        _ => {}
    }
}

/// X2b: py_ref's "give" fixture step: stacks / items through the prod wrappers, stored character flags, XP; no push.
fn give(rules: &Rules, world: &World, cx: &mut Cx, cid: Option<u64>, step: &Json) {
    let (Some(cid), Some(acc)) = (cid, cx.account.as_mut()) else {
        return;
    };
    let mut inv = acc.inventory.clone();
    let Some(c) = acc.character_mut(cid) else {
        return;
    };
    let cat = &rules.catalog;
    for s in step["stacks"].as_array().cloned().unwrap_or_default() {
        let (i, q) = (s[0].as_i64().unwrap_or(0), s[1].as_i64().unwrap_or(0));
        let b = cat.item_get(i, "bucket").and_then(|v| v.as_i64());
        frontier_world::econ::add_stack(c, &mut inv, cat, i, q, b, None, &rules.opts)
            .expect("give stack");
    }
    for i in step["items"].as_array().cloned().unwrap_or_default() {
        let i = i.as_i64().unwrap_or(0);
        let args = frontier_world::gear::AddItem {
            equip_slot: cat.item_get(i, "equip_slot").and_then(|v| v.as_i64()),
            ..Default::default()
        };
        frontier_world::gear::add_item_with(c, &mut inv, cat, i, &args, &rules.opts)
            .expect("give item");
    }
    for e in step["custom"].as_array().cloned().unwrap_or_default() {
        let i = e[0].as_i64().unwrap_or(0);
        let args = frontier_world::gear::AddItem {
            equip_slot: cat.item_get(i, "equip_slot").and_then(|v| v.as_i64()),
            equip: true,
            custom: e[1].as_str().map(str::to_string),
            ..Default::default()
        };
        frontier_world::gear::add_item_with(c, &mut inv, cat, i, &args, &rules.opts)
            .expect("give custom item");
    }
    if let Some(f) = step["flags"].as_object().filter(|f| !f.is_empty()) {
        let u = c.entry("unlocks").or_insert_with(|| serde_json::json!({}));
        for (k, v) in f {
            u[k] = v.clone();
        }
    }
    if let Some(xp) = step["xp"].as_i64() {
        let x = frontier_world::econ::XpCtx {
            earning: false,
            bounty: false,
            carry: &world.xp_carry,
        };
        let mut lines = Vec::new();
        frontier_world::econ::add_xp(c, &mut inv, cat, xp, None, &rules.opts, &x, &mut lines);
    }
    acc.inventory = inv;
    cx.dirty = true;
}

/// X6: the "crucible_reward" event as frontier-features publishes it (fr5_fairplay reward_tables / bonus_tables / gear_tables with the
/// plan's tier rules, known = None) for this character.
fn crucible_event(settings: &serde_json::Map<String, Json>, cid: Option<u64>, f: &Json) -> Json {
    let cfg = settings
        .get("xdr_fr5_rewards")
        .cloned()
        .unwrap_or(Json::Null);
    let get = |k: &str, d: Json| cfg.get(k).cloned().unwrap_or(d);
    let truthy = |v: &Json| frontier_world::config::truthy(v);
    let (mode, result, tier) = (
        f["mode"].as_str().unwrap(),
        f["result"].as_str().unwrap(),
        f["tier"].as_str().unwrap(),
    );
    let base = get(result, Json::from(format!("crucible_{result}")))
        .as_str()
        .unwrap()
        .to_string();
    let mut tables = Vec::new();
    if truthy(&get("per_mode", Json::Bool(true))) {
        tables.push(match base.strip_prefix("crucible_") {
            Some(rest) => format!("crucible_{mode}_{rest}"),
            None => format!("{base}_{mode}"),
        });
    }
    tables.push(base);
    let bonus: Vec<String> = if truthy(&get("bonus", Json::Bool(false))) && tier != "floor" {
        vec![
            format!("crucible_bonus_{mode}_{result}"),
            format!("crucible_bonus_{result}"),
        ]
    } else {
        Vec::new()
    };
    let mut gear = Vec::new();
    if truthy(&get("gear", Json::Bool(false))) && tier == "full" {
        if mode == "ironbanner" {
            gear.push(format!("crucible_gear_ironbanner_{result}"));
        }
        gear.push(format!("crucible_gear_{result}"));
    }
    let floor_none = cfg
        .get("participation")
        .and_then(|p| p.get("floor"))
        .and_then(Json::as_str)
        == Some("none");
    serde_json::json!({"character_id": cid, "result": result, "mode": mode, "tier": tier, "tables": tables, "bonus": bonus,
                       "gear": gear, "table_dropped": tier == "floor" && floor_none})
}

/// Z2: the shared copies of a loot step's event with "share_to" [[character id, bubble], ...] and "share_bubble" (the kill's
/// bubble): the instance's LootShare under ah_loot_share's ship policy (frontier-features combat::loot_share: kill "bubble", boss
/// "instance", kill_xp "killer"), then the WorldService's fan-out (service.rs: share_targets_with with the cave's squad tables,
/// LootIn::from_event = no FR2 table, no nonce).
fn share_copies(
    rules: &Rules,
    world: &World,
    owner: i64,
    ev: &Json,
    now: f64,
) -> Vec<(i64, frontier_world::loot::LootIn)> {
    use frontier_instance::{LootEvent, LootShare, LootSource, ShareScope, SlotKey};
    let bubble = ev["share_bubble"].as_i64().map(|b| b as u8);
    let mut instance_members = Vec::new();
    let mut bubble_members = Vec::new();
    for m in ev["share_to"].as_array().cloned().unwrap_or_default() {
        let c = m[0].as_i64().unwrap_or(0);
        if c == owner || instance_members.contains(&c) {
            continue;
        }
        instance_members.push(c);
        if bubble.is_some() && m[1].as_i64().map(|b| b as u8) == bubble {
            bubble_members.push(c);
        }
    }
    let slot = ev["slot"].as_array().map(|a| SlotKey {
        bundle: u32::from_str_radix(a[0].as_str().unwrap_or("0"), 16).unwrap_or(0),
        kind: a[1].as_u64().unwrap_or(0) as u16,
        index: a[2].as_u64().unwrap_or(0) as u16,
    });
    let source = match ev["source"].as_str() {
        Some("squad_wiped") => LootSource::SquadWiped {
            slot: slot.expect("slot"),
            was: ev["was"].as_i64(),
        },
        _ => LootSource::SquadKill {
            slot,
            count: ev["count"].as_i64().unwrap_or(1),
            alive: ev["alive"].as_i64(),
            was: ev["was"].as_i64(),
            unclaimed: false,
            victim_label: None,
            bubble: None,
            scenario: None,
        },
    };
    let le = LootEvent {
        character_id: owner,
        source,
        nonce: None,
        share: Some(LootShare {
            scope: ShareScope::Bubble,
            boss_scope: ShareScope::Instance,
            bubble,
            bubble_members,
            instance_members,
            kill_xp_all: false,
        }),
    };
    let cave = rules.opts.cave.as_deref();
    let ov = |slot: Option<(i64, i64, i64)>, what: &str| {
        world
            .cave
            .squad_table(cave, slot, what, now, |t| rules.loot.tables.contains_key(t))
    };
    frontier_world::loot::share_targets_with(&rules.loot, &le, &ov)
        .into_iter()
        .map(|(cid, shared)| {
            let mut copy = frontier_world::loot::LootIn::from_event(&le);
            copy.nonce = None;
            copy.shared = Some(shared);
            (cid, copy)
        })
        .collect()
}
