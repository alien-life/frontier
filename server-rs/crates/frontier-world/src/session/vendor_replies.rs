//! X2b: the WorldServer's vendor and bounty replies (worldserver `_reply_vendor_buy` / `_reply_vendor_sell` / `_vendor_answer`
//! (+ econ_vendor's claim wrapper) / `_vendor_refuse` / `_bounty_abandon` / `_bounty_tick` (+ tower_x360's `_tower_tick`)).
//! The rules themselves live in crate::vendor and crate::bounties.

use serde_json::{json, Map, Value as Json};

use super::*;
use crate::bounties;
use crate::config::int_of;
use crate::gear::AddItem;
use crate::items::{Changes, ItemOptions};

/// The item functions through the prod wrappers (crate::econ), for crate::vendor / crate::bounties.
pub(crate) struct Grants<'a> {
    pub cat: &'a crate::catalog::Catalog,
    pub opts: &'a ItemOptions,
    pub carry: &'a std::sync::Mutex<std::collections::HashMap<u64, f64>>,
    /// inside bounties.after_buy: xp_rate's earning + fr2 bounty_xp
    pub bounty_xp: bool,
    pub lines: Vec<(&'static str, Json)>,
}

impl crate::vendor::PurchaseGrants for Grants<'_> {
    fn add_item(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        index: i64,
        equip_slot: Option<i64>,
        pattern: Option<i64>,
        stage: Option<String>,
        purchase: Option<(i64, i64)>,
    ) -> Result<(Changes, Map<String, Json>), String> {
        let args = AddItem {
            equip_slot,
            pattern,
            stage,
            purchase,
            ..Default::default()
        };
        crate::gear::add_item_with(c, inv, self.cat, index, &args, self.opts)
    }
    fn add_stack(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        index: i64,
        quantity: i64,
        bucket: Option<i64>,
    ) -> Result<(Changes, Map<String, Json>), String> {
        crate::econ::add_stack(c, inv, self.cat, index, quantity, bucket, None, self.opts)
    }
}

impl bounties::Grants for Grants<'_> {
    fn add_item(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        index: i64,
    ) -> bounties::Granted {
        let equip_slot = self.cat.item_get(index, "equip_slot").and_then(int_of);
        crate::vendor::PurchaseGrants::add_item(self, c, inv, index, equip_slot, None, None, None)
    }
    fn add_stack(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        index: i64,
        quantity: i64,
        bucket: Option<i64>,
    ) -> bounties::Granted {
        crate::vendor::PurchaseGrants::add_stack(self, c, inv, index, quantity, bucket)
    }
    fn add_xp(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        amount: i64,
    ) -> (Changes, Map<String, Json>) {
        let x = crate::econ::XpCtx {
            earning: self.bounty_xp,
            bounty: self.bounty_xp,
            carry: self.carry,
        };
        crate::econ::add_xp(
            c,
            inv,
            self.cat,
            amount,
            None,
            self.opts,
            &x,
            &mut self.lines,
        )
    }
}

/// Python's "{:,}".
fn py_thousands(n: i64) -> String {
    let d = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

impl Session {
    /// econ_vendor `_notice(account, nid, title, sub, ttl_s)`: one notice for this player (published by the actor).
    pub(crate) fn vendor_notice(&mut self, cx: &Cx, nid: &str, title: &str, sub: &str, ttl_s: f64) {
        let Some(acc) = cx.account.as_ref() else {
            return;
        };
        self.notices.push(frontier_instance::Notice {
            account_id: acc.account_id as i64,
            nid: nid.into(),
            title: title.into(),
            sub: sub.into(),
            countdown_s: None,
            ttl_s,
            cls: None,
            cancel: false,
        });
    }
}

fn hex_ref(dv: &Value) -> Json {
    crate::pyjson::log_json(dv)
}

impl Session {
    fn vendor_refuse(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        spec: &Map<String, Json>,
        reason: &str,
        fields: Json,
    ) -> Result<Vec<Out>, String> {
        let refuse = spec
            .get("refuse_code")
            .and_then(int_of)
            .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
        let name = item_request_name(number);
        let mut f = fields!("request" => name, "done" => false, "reason" => reason);
        if let (Json::Object(m), Json::Object(e)) = (&mut f, fields) {
            m.extend(e);
        }
        cx.log("ws_vendor", f);
        Ok(vec![self.status_reply(
            cx,
            number,
            msg_id,
            refuse,
            0,
            "item_refuse",
            None,
            fields!("request" => name, "unverified" => true),
        )?])
    }

    /// worldserver `_vendor_answer` (+ econ_vendor's claim: the flags set before the save, pushed before the status reply).
    #[allow(clippy::too_many_arguments)]
    fn vendor_answer(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        spec: &Map<String, Json>,
        cid: u64,
        changes: &Changes,
        note: Map<String, Json>,
        purpose: &str,
    ) -> Result<Vec<Out>, String> {
        let mut touched = Vec::new();
        let chain = cx
            .rules
            .opts
            .econ
            .vendor_rules
            .as_ref()
            .map(|r| r.claim_chain);
        if let (901, Some(chain), Some(v), Some(o)) = (
            number,
            chain,
            note.get("vendor").and_then(int_of),
            note.get("offer").and_then(int_of),
        ) {
            if let Some(c) = cx.account.as_mut().and_then(|a| a.character_mut(cid)) {
                let flags = c.entry("unlocks").or_insert_with(|| json!({}));
                if let Some(m) = flags.as_object_mut() {
                    for pos in crate::vendor::claim_positions(v, o, chain) {
                        if m.get(&pos.to_string()).and_then(int_of) != Some(2) {
                            m.insert(pos.to_string(), json!(2));
                            touched.push(pos);
                        }
                    }
                }
            }
        }
        cx.save();
        let (mut out, pushes) = self.items_push(cx, cid, changes, purpose)?;
        let version = pushes.iter().find(|p| p.0 == FAMILY_SELF).map(|p| p.1);
        let name = item_request_name(number);
        let mut f = Json::Object(note.clone());
        if let Json::Object(m) = &mut f {
            m.insert("request".into(), json!(name));
            m.insert("done".into(), json!(true));
            m.insert("character_id".into(), json!(cid));
            m.insert("unverified".into(), json!(true));
        }
        cx.log("ws_vendor", f);
        let code = spec_int(spec, "code", 0);
        let sv = self.status_value(cx, version);
        out.push(self.status_reply(
            cx,
            number,
            msg_id,
            code,
            sv,
            if number == 901 {
                "vendor_buy"
            } else {
                "vendor_sell"
            },
            None,
            fields!("request" => name, "pushed_version" => version, "unverified" => true),
        )?);
        if !touched.is_empty() {
            let key = (
                note.get("vendor").and_then(int_of).unwrap_or(-1),
                note.get("offer").and_then(int_of).unwrap_or(-1),
            );
            if let Some(root) = self.family4_live() {
                let c = cx
                    .account
                    .as_ref()
                    .and_then(|a| a.character(cid))
                    .cloned()
                    .ok_or("character gone")?;
                let flags = Self::character_unlocks(cx, &c, true);
                let v: std::collections::BTreeMap<i64, i64> = touched
                    .iter()
                    .map(|p| (*p, flags.get(p).copied().unwrap_or(0)))
                    .collect();
                let mut inner = std::collections::BTreeMap::new();
                inner.insert(0, Value::Int(cid as i128));
                inner.insert(CHARACTER_UNLOCKS, flags_value(&v));
                let objects = vec![(
                    object_class(4, 1).ok_or("no class (4, 1)")?,
                    cid,
                    Some(Value::st([(0, Value::Struct(inner))])),
                )];
                let purpose = format!(
                    "claim-once reward {} offer {}: unlock flags (delta)",
                    key.0, key.1
                );
                let (p, _v) = self.push(cx, FAMILY_SELF, root, objects, false, &purpose, true)?;
                let at = out.len() - 1;
                out.insert(at, p);
            }
            let claim = crate::vendor::claim_of(key.0, key.1);
            cx.log("econ_vendor", fields!("claimed" => claim.map(|c| c.0), "row" => key.0, "offer" => key.1,
                                          "node" => claim.map(|c| c.1), "positions" => touched, "character_id" => cid));
        }
        Ok(out)
    }

    /// worldserver `_reply_vendor_buy` (901 {s8 vendor, s16 offer, s64 time}).
    pub(super) fn reply_vendor_buy(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let (vix, offer) = (
            dv.get(0).and_then(Value::as_i64),
            dv.get(2).and_then(Value::as_i64),
        );
        let (Some(cid), Some(vix), Some(offer)) = (cid, vix, offer) else {
            return self.vendor_refuse(
                cx,
                number,
                msg_id,
                spec,
                "no character or not decodable",
                Json::Null,
            );
        };
        let rules = cx.rules;
        let econ = &rules.opts.econ;
        let Some(vendor) = econ.vendors.vendors.get(&vix) else {
            let why = match &econ.vendors.path {
                None => "no vendor table: ws_vendor_file (tools/vendor_table.py dump) is not set".to_string(),
                Some(p) => format!("no vendor table: ws_vendor_file (tools/vendor_table.py dump) {} lacks vendor {vix}", p.display()),
            };
            return self.vendor_refuse(
                cx,
                number,
                msg_id,
                spec,
                &why,
                fields!("vendor" => vix, "offer" => offer),
            );
        };
        let when = dv.get(8).and_then(Value::as_i64).unwrap_or(cx.now as i64);
        let cat = &rules.catalog;
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        if let Some(b) = &econ.bounties {
            let r = bounties::before_buy(b, &mut c, cat, vendor, offer);
            Self::put_character(cx, c.clone());
            if let Err(e) = r {
                return self.vendor_refuse(
                    cx,
                    number,
                    msg_id,
                    spec,
                    &e,
                    fields!("vendor" => vix, "offer" => offer, "time" => when),
                );
            }
        }
        // tower_x360's weekly seed replaces the dump's
        let seed = econ.weekly_seed(cx.now as i64).unwrap_or(econ.vendors.seed);
        let p = crate::vendor::Purchase {
            vendor,
            offer,
            time_s: when,
            seed,
            decrypt_arsenal: rules.cfg.str("ws_decrypt_rewards").unwrap_or("arsenal") == "arsenal",
            decrypt: &econ.decrypt,
            fr2: econ.fr2.as_ref(),
        };
        let mut px = crate::vendor::PurchaseCtx {
            rules: econ.vendor_rules.as_ref(),
            cat,
            row: vix,
            offer,
            notes: Vec::new(),
            consume: None,
            priced: None,
            refusal: None,
        };
        let mut g = Grants {
            cat,
            opts: &rules.opts,
            carry: &cx.world.xp_carry,
            bounty_xp: false,
            lines: Vec::new(),
        };
        let (c0, inv0) = (c.clone(), inv.clone());
        let res = crate::vendor::vendor_purchase(&p, &mut px, &mut c, &mut inv, &mut g);
        // KC-1: an engram decrypted into an item (fr2_decrypt with its pick), for the chat's drop lines once the purchase stands
        let decrypted = px
            .notes
            .iter()
            .find(|(n, f)| *n == "fr2_decrypt" && f.get("index").and_then(int_of).is_some())
            .map(|(_, f)| f.clone());
        for (n, f) in std::mem::take(&mut px.notes) {
            cx.log(n, f);
        }
        let (mut changes, mut note) = match res {
            Ok(x) => {
                if let Some(d) = decrypted {
                    let i = d.get("index").and_then(int_of).unwrap_or(-1);
                    let xuid = cx.account.as_ref().map(Account::xuid);
                    self.publish.push(("decrypt".into(), json!({"xuid": xuid, "character_id": cid, "engram": d.get("engram"),
                        "index": i, "name": cat.item_get(i, "name").or(d.get("name")), "tier": cat.item_get(i, "tier").or(d.get("tier"))})));
                }
                x
            }
            Err(e) => {
                // econ_vendor `_notice` (X6b: on the bus as WorldEvent::notice for the account's player)
                if let Some((kind, text)) = &px.refusal {
                    cx.log(
                        "econ_vendor",
                        fields!("notice" => "NOT AVAILABLE", "kind" => kind, "text" => text),
                    );
                    self.vendor_notice(
                        cx,
                        &format!("econ_refuse_{kind}"),
                        "NOT AVAILABLE",
                        text,
                        7.0,
                    );
                } else if let (Some(priced), true) = (&px.priced, e.starts_with("price:")) {
                    // REL1-B: short of an Eververse cost
                    let short_spin = priced.iter().any(|c| {
                        let i = c["item_index"].as_i64().unwrap_or(-1);
                        i == 1642
                            && crate::gear::stack_total(&c0, &inv0, i)
                                < c["amount"].as_i64().unwrap_or(0)
                    });
                    let title = format!(
                        "NEED {}",
                        priced
                            .iter()
                            .map(|c| {
                                let name =
                                    c["name"].as_str().filter(|n| !n.is_empty()).map_or_else(
                                        || format!("item {}", c["item_index"]),
                                        str::to_string,
                                    );
                                format!(
                                    "{} {name}",
                                    py_thousands(c["amount"].as_i64().unwrap_or(0))
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                    .to_uppercase();
                    let sub = if short_spin {
                        "Spinmetal comes from the Moon."
                    } else {
                        "Earn Glimmer from kills, events and chests."
                    };
                    self.vendor_notice(cx, "econ_refuse_need", &title, sub, 7.0);
                }
                return self.vendor_refuse(
                    cx,
                    number,
                    msg_id,
                    spec,
                    &e,
                    fields!("vendor" => vix, "offer" => offer, "time" => when),
                );
            }
        };
        if let Some((idx, _qty, quest)) = &px.consume {
            // econ_vendor: a quest component handed in
            let name = crate::vendor::display_name(cat, *idx, "The component").to_uppercase();
            self.vendor_notice(
                cx,
                &format!("econ_component_{idx}"),
                &name,
                &format!("Delivered to the {quest} quest."),
                7.0,
            );
        }
        let mut fx = bounties::Effects::default();
        if let Some(b) = &econ.bounties {
            g.bounty_xp = true;
            let (bch, bnotes) =
                bounties::after_buy(b, &mut c, &mut inv, cat, &note, &mut g, &mut fx, cx.now);
            changes.merge(bch);
            if !bnotes.is_empty() {
                note.insert("bounties".into(), Json::Array(bnotes));
            }
        }
        for (n, f) in std::mem::take(&mut g.lines) {
            cx.log(n, f);
        }
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
        }
        Self::put_character(cx, c);
        self.bounty_effects(cx, cid, fx);
        self.vendor_answer(
            cx,
            number,
            msg_id,
            spec,
            cid,
            &changes,
            note,
            &format!("901 vendor {vix} offer {offer} (delta)"),
        )
    }

    /// worldserver `_reply_vendor_sell` (903 {item reference, s32 quantity, s8 vendor}).
    pub(super) fn reply_vendor_sell(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Result<Vec<Out>, String> {
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        });
        let r = dv.get(0).filter(|v| matches!(v, Value::Struct(_)));
        let (Some(cid), Some(r)) = (cid, r) else {
            return self.vendor_refuse(
                cx,
                number,
                msg_id,
                spec,
                "no character or not decodable",
                Json::Null,
            );
        };
        let instanced = r.get(0).and_then(Value::as_i64).unwrap_or(0) != 0;
        let iid = r.get(8).and_then(Value::as_int).map_or(0, |i| i as u64);
        let index = r.get(0x10).and_then(Value::as_i64).unwrap_or(-1);
        let quantity = dv.get(0x18).and_then(Value::as_i64);
        let rules = cx.rules;
        let mut c = Self::character(cx, Some(cid)).ok_or("character gone")?;
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        let mut g = Grants {
            cat: &rules.catalog,
            opts: &rules.opts,
            carry: &cx.world.xp_carry,
            bounty_xp: false,
            lines: Vec::new(),
        };
        let glimmer = rules.cfg.int("ws_sell_glimmer", 0);
        let res = crate::vendor::vendor_sell(
            &mut c,
            &mut inv,
            &rules.catalog,
            &rules.opts,
            instanced,
            iid,
            index,
            quantity,
            glimmer,
            &mut g,
        );
        let (changes, mut note) = match res {
            Ok(x) => x,
            Err(e) => {
                let item = hex_ref(r);
                return self.vendor_refuse(cx, number, msg_id, spec, &e, fields!("item" => item));
            }
        };
        note.insert("vendor".into(), json!(dv.get(0x1C).and_then(Value::as_i64)));
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
        }
        Self::put_character(cx, c);
        self.vendor_answer(
            cx,
            number,
            msg_id,
            spec,
            cid,
            &changes,
            note,
            "903 sell (delta)",
        )
    }

    /// worldserver `_bounty_abandon`: 402 on a bounty in the bag. None when the reference names no bounty.
    pub(super) fn bounty_abandon(
        &mut self,
        cx: &mut Cx,
        number: u16,
        msg_id: u32,
        dv: &Value,
        spec: &Map<String, Json>,
    ) -> Option<Result<Vec<Out>, String>> {
        let b = cx.rules.opts.econ.bounties.as_ref()?;
        let cid = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        })?;
        let r = dv.get(0)?;
        let instanced = r.get(0).and_then(Value::as_i64).unwrap_or(0) != 0;
        let iid = r.get(8).and_then(Value::as_int).map_or(0, |i| i as u64);
        let index = r.get(0x10).and_then(Value::as_i64);
        let mut c = Self::character(cx, Some(cid))?;
        if !bounties::is_bounty_ref(b, &c, instanced, iid, index) {
            return None;
        }
        Some((|| {
            let name = item_request_name(number);
            let refuse = spec
                .get("refuse_code")
                .and_then(int_of)
                .unwrap_or_else(|| cx.rules.cfg.int("ws_item_refuse_code", 4));
            let mut inv = cx
                .account
                .as_ref()
                .map(|a| a.inventory.clone())
                .unwrap_or_default();
            let (changes, note) = match bounties::abandon(
                b,
                &mut c,
                &mut inv,
                &cx.rules.catalog,
                instanced,
                iid,
                index,
            ) {
                Some(Ok(x)) => x,
                Some(Err(e)) => {
                    cx.log(
                        "ws_bounty",
                        fields!("request" => name, "done" => false, "reason" => e),
                    );
                    return Ok(vec![self.status_reply(
                        cx,
                        number,
                        msg_id,
                        refuse,
                        0,
                        "item_refuse",
                        None,
                        fields!("request" => name, "unverified" => true),
                    )?]);
                }
                None => {
                    return Ok(vec![self.status_reply(
                        cx,
                        number,
                        msg_id,
                        refuse,
                        0,
                        "item_refuse",
                        None,
                        fields!("request" => name, "unverified" => true),
                    )?]);
                }
            };
            if let Some(a) = cx.account.as_mut() {
                a.inventory = inv;
            }
            Self::put_character(cx, c);
            cx.save();
            let (mut out, pushes) =
                self.items_push(cx, cid, &changes, "402 abandon bounty (delta)")?;
            let version = pushes.iter().find(|p| p.0 == FAMILY_SELF).map(|p| p.1);
            let mut f = Json::Object(note);
            if let Json::Object(m) = &mut f {
                m.insert("request".into(), json!(name));
                m.insert("done".into(), json!(true));
                m.insert("character_id".into(), json!(cid));
            }
            cx.log("ws_bounty", f);
            let code = spec_int(spec, "code", 0);
            let sv = self.status_value(cx, version);
            out.push(self.status_reply(
                cx,
                number,
                msg_id,
                code,
                sv,
                "item_action",
                None,
                fields!("request" => name, "pushed_version" => version, "unverified" => true),
            )?);
            Ok(out)
        })())
    }

    /// The effects of a bounty path (Effects): bounties.post into the character's queue, the world events this server consumes
    /// itself (econ_income's bounty_turn_in / dismantle rows: loot events applied at the next tick), the rest logged.
    pub(crate) fn bounty_effects(&mut self, cx: &mut Cx, cid: u64, fx: bounties::Effects) {
        if !fx.posts.is_empty() {
            let mut q = cx
                .world
                .bounty_pending
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let list = q.entry(cid).or_default();
            for mut e in fx.posts {
                if list.len() < bounties::MAX_PENDING {
                    e["t"] = json!(cx.now);
                    list.push(e);
                }
            }
        }
        for (topic, fields) in fx.events {
            if topic == "bounty_turn_in" || topic == "dismantle" {
                if let Some((_c, evs)) = crate::econ::custom_event_loot(
                    cx.account, cx.world, cx.rules, &topic, &fields, cx.now,
                ) {
                    self.pending_loot.extend(evs);
                }
            }
            cx.log("xdr_event", fields!("event" => topic, "fields" => fields));
        }
    }

    /// The gateway's tick for this session, event-driven (the PlayerActor calls it after each input; the parity harness's
    /// "tick" step): `_loot_tick`'s queued loot (econ_income rows of this server's own events), then `_bounty_tick`
    /// (+ tower_x360's `_tower_tick`).
    pub fn tick(&mut self, cx: &mut Cx) -> Vec<Out> {
        let evs = std::mem::take(&mut self.pending_loot);
        let mut out = if evs.is_empty() {
            Vec::new()
        } else {
            self.on_loot(cx, &evs)
        };
        // X6: fr5_crucible's stat policy push and raid_first's delivery (both wrapped _loot_tick outside the loot drain, which the
        // gateway ran before _bounty_tick)
        out.extend(self.p8_stats_tick(cx));
        out.extend(crate::raid_first::deliver(&cx.world.raid_first, self, cx));
        out.extend(crate::nightfall_loot::deliver(
            &cx.world.nightfall_loot,
            self,
            cx,
        ));
        // Y13 (Y12's y12_g5_give_ref): chat_cmd_x360 `_install_gifts` wraps the same `_loot_tick`: the /give gifts owed to this
        // account (nothing called gift_tick before: the ledger filled, the receiver never got the item)
        out.extend(self.gift_tick(cx));
        out.extend(self.bounty_tick(cx));
        out
    }

    /// chat_cmd_x360 deliver: the gifts owed to this account's player onto the character (own bucket, then LOST ITEMS), one push per
    /// item; the replies as "chat_reply" world events.
    pub fn gift_tick(&mut self, cx: &mut Cx) -> Vec<Out> {
        let Some(path) = cx.rules.gifts_path.clone() else {
            return Vec::new();
        };
        let Some(cid) = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        }) else {
            return Vec::new();
        };
        let Some(x) = cx.account.as_ref().map(|a| a.xuid().to_uppercase()) else {
            return Vec::new();
        };
        let mut owed = cx.world.gifts.owed(&path, &x, cx.now);
        if owed.is_empty() {
            return Vec::new();
        }
        let rules = cx.rules;
        let cat = &rules.catalog;
        let mut out = Vec::new();
        let mut placed_any = false;
        let mut retry = None;
        for g in owed.iter_mut() {
            let mut index = g.get("index").and_then(int_of).unwrap_or(-1);
            let name = g
                .get("name")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string();
            // CG-1: a custom item's row is its base for this character's class (items._custom_entries), tagged on the instance
            let custom = g.get("custom").and_then(Json::as_str).map(str::to_string);
            if let Some(cn) = &custom {
                let klass = Self::character(cx, Some(cid))
                    .and_then(|c| c.get("class").and_then(int_of));
                let base = rules.opts.econ.custom.entry(cn).and_then(|e| match e.get("base") {
                    Some(Json::Object(m)) => klass
                        .and_then(crate::loadout::class_name)
                        .and_then(|k| m.get(k))
                        .and_then(int_of),
                    Some(v) => int_of(v),
                    None => None,
                });
                match base {
                    Some(b) => {
                        index = b;
                        g["index"] = json!(b);
                    }
                    None => {
                        cx.log("chat_gift", fields!("op" => "no_base", "id" => g.get("id"), "xuid" => x, "custom" => cn.clone(),
                                                    "class" => klass, "character_id" => cid));
                        self.publish.push(("chat_reply".into(), json!({"xuid": x,
                            "text": format!("{name} is waiting: it has no version for this character's class.")})));
                        retry = Some(cx.now + 60.0);
                        continue;
                    }
                }
            }
            let mut where_ = Vec::new();
            while g.get("left").and_then(int_of).unwrap_or(0) > 0 {
                let order: Vec<i64> = [
                    cat.item_get(index, "bucket").and_then(int_of),
                    Some(crate::gifts::LOST_ITEMS),
                ]
                .into_iter()
                .flatten()
                .filter(|b| *b >= 0 && cat.buckets.contains_key(b))
                .collect();
                let mut got = None;
                for b in order {
                    let Some(mut c) = Self::character(cx, Some(cid)) else {
                        break;
                    };
                    let mut inv = cx
                        .account
                        .as_ref()
                        .map(|a| a.inventory.clone())
                        .unwrap_or_default();
                    let args = AddItem {
                        bucket: Some(b),
                        custom: custom.clone(),
                        ..Default::default()
                    };
                    match crate::gear::add_item_with(
                        &mut c,
                        &mut inv,
                        cat,
                        index,
                        &args,
                        &rules.opts,
                    ) {
                        Ok((ch, _)) => {
                            if let Some(a) = cx.account.as_mut() {
                                a.inventory = inv;
                            }
                            Self::put_character(cx, c);
                            got = Some((b, ch));
                            break;
                        }
                        Err(_) => continue,
                    }
                }
                let Some((b, ch)) = got else { break };
                placed_any = true;
                g["left"] = json!(g.get("left").and_then(int_of).unwrap_or(1) - 1);
                where_.push(if b == crate::gifts::LOST_ITEMS {
                    "LOST ITEMS"
                } else {
                    "inventory"
                });
                if let Ok((o, _)) = self.items_push(cx, cid, &ch, &format!("chat gift: {name}")) {
                    out.extend(o);
                }
            }
            if !where_.is_empty() {
                let mut places: Vec<&str> = where_.clone();
                places.sort_unstable();
                places.dedup();
                let times = if where_.len() > 1 {
                    format!(" x{}", where_.len())
                } else {
                    String::new()
                };
                self.publish.push(("chat_reply".into(), json!({"xuid": x, "text": format!("You received {name}{times} ({}).", places.join(", "))})));
                let mut line = fields!("op" => "delivered", "id" => g.get("id"), "xuid" => x, "index" => index, "n" => where_.len(),
                                       "into" => places, "character_id" => cid, "left" => g.get("left"));
                if let Some(cn) = &custom {
                    line["custom"] = json!(cn);
                }
                cx.log("chat_gift", line);
                if let Some(by) = g
                    .get("by")
                    .and_then(Json::as_str)
                    .filter(|b| !b.is_empty() && *b != x)
                {
                    self.publish.push(("chat_reply".into(), json!({"xuid": by, "text": format!("{x} received {name} x{}.", where_.len()),
                                                                   "about": x})));
                }
            }
            if g.get("left").and_then(int_of).unwrap_or(0) > 0 {
                retry = Some(cx.now + 60.0);
                let left = g.get("left").and_then(int_of).unwrap_or(0);
                cx.log(
                    "chat_gift",
                    fields!("op" => "full", "id" => g.get("id"), "xuid" => x, "left" => left),
                );
                self.publish.push(("chat_reply".into(), json!({"xuid": x,
                    "text": format!("{name} x{left} is waiting: your inventory and LOST ITEMS are full.")})));
                break;
            }
        }
        if placed_any {
            cx.save();
        }
        cx.world.gifts.settle(&path, &x, &owed, retry);
        out
    }

    /// worldserver `_bounty_tick` + tower_x360 `_tower_tick`.
    pub fn bounty_tick(&mut self, cx: &mut Cx) -> Vec<Out> {
        let Some(b) = cx.rules.opts.econ.bounties.as_ref() else {
            return Vec::new();
        };
        let Some(cid) = self.character.filter(|id| {
            cx.account
                .as_ref()
                .is_some_and(|a| a.character(*id).is_some())
        }) else {
            return Vec::new();
        };
        let rules = cx.rules;
        let events = cx
            .world
            .bounty_pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&cid)
            .unwrap_or_default();
        let mut out = Vec::new();
        let mut fx = bounties::Effects::default();
        if !events.is_empty() {
            let mut c = Self::character(cx, Some(cid)).unwrap_or_default();
            let mut inv = cx
                .account
                .as_ref()
                .map(|a| a.inventory.clone())
                .unwrap_or_default();
            let mut g = Grants {
                cat: &rules.catalog,
                opts: &rules.opts,
                carry: &cx.world.xp_carry,
                bounty_xp: false,
                lines: Vec::new(),
            };
            let mut changes = Changes::default();
            let mut notes = Vec::new();
            for ev in &events {
                let (d, n) = bounties::record(
                    b,
                    &mut c,
                    &mut inv,
                    &rules.catalog,
                    ev,
                    &mut g,
                    &mut fx,
                    cx.now,
                );
                changes.merge(d);
                notes.extend(n);
            }
            if let Some(a) = cx.account.as_mut() {
                a.inventory = inv;
            }
            Self::put_character(cx, c);
            if changes_any(&changes) {
                cx.save();
                match self.items_push(cx, cid, &changes, "bounty progress (delta)") {
                    Ok((o, _)) => out.extend(o),
                    Err(e) => cx.log("bap_error", fields!("error" => e, "where" => "bounty_tick")),
                }
                cx.log("ws_bounty", fields!("character_id" => cid, "events" => events.len(), "notes" => notes, "unverified" => true));
            } else if !notes.is_empty() {
                cx.log(
                    "ws_bounty",
                    fields!("character_id" => cid, "events" => events.len(), "notes" => notes),
                );
            }
        }
        if let Some(q) = &b.quests {
            cx.world
                .tower_online
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(cid, cx.now);
            let due = {
                let mut t = cx
                    .world
                    .tower_last_tick
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                let last = t.get(&cid).copied().unwrap_or(0.0);
                if cx.now - last < q.tick_s {
                    false
                } else {
                    t.insert(cid, cx.now);
                    true
                }
            };
            if due {
                let mut c = Self::character(cx, Some(cid)).unwrap_or_default();
                let mut inv = cx
                    .account
                    .as_ref()
                    .map(|a| a.inventory.clone())
                    .unwrap_or_default();
                let mut g = Grants {
                    cat: &rules.catalog,
                    opts: &rules.opts,
                    carry: &cx.world.xp_carry,
                    bounty_xp: false,
                    lines: Vec::new(),
                };
                let (mut changes, mut notes) = bounties::quest_tick(
                    b,
                    &mut c,
                    &mut inv,
                    &rules.catalog,
                    &rules.opts,
                    &mut g,
                    cx.now,
                );
                let shells = cx
                    .world
                    .tower_contracts
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&cid)
                    .unwrap_or_default();
                for shell in shells {
                    let (d, n) = bounties::grant_contract(
                        b,
                        &mut c,
                        &mut inv,
                        shell,
                        q.contract_wait_s,
                        &mut g,
                        cx.now,
                    );
                    changes.merge(d);
                    notes.extend(n);
                }
                if let Some(a) = cx.account.as_mut() {
                    a.inventory = inv;
                }
                Self::put_character(cx, c);
                if !notes.is_empty() {
                    cx.save();
                }
                if changes_any(&changes) {
                    match self.items_push(cx, cid, &changes, "tower quest tick (delta)") {
                        Ok((o, _)) => out.extend(o),
                        Err(e) => {
                            cx.log("bap_error", fields!("error" => e, "where" => "tower_tick"))
                        }
                    }
                    cx.log(
                        "tower_quest",
                        fields!("character_id" => cid, "notes" => notes, "unverified" => true),
                    );
                } else if !notes.is_empty() {
                    cx.log(
                        "tower_quest",
                        fields!("character_id" => cid, "notes" => notes),
                    );
                }
            }
        }
        self.bounty_effects(cx, cid, fx);
        out
    }
}

/// items.Changes.any().
pub(crate) fn changes_any(c: &Changes) -> bool {
    !c.char_slots.is_empty()
        || !c.account_slots.is_empty()
        || !c.items.is_empty()
        || c.equipped
        || c.progressions
        || c.level
        || !c.cooldowns.is_empty()
}

impl Session {
    /// X8 (C-X6b-2): econ_vendor `_cap_notice` for the VB2 clamps this thread noted (crate::econ::take_clamps): the clamp line
    /// every time, the NO ROOM FOR <item> notice once per (character, index) and process. -> the log notes
    pub fn cap_notices(&mut self, world: &crate::rules::World) -> Vec<Note> {
        let mut notes = Vec::new();
        // Y10: the handler notices raised without a session at hand (SENT TO THE POSTMASTER, NEW SUBCLASS)
        for q in crate::econ::take_notices() {
            let Some(account) = world.book.account_of_character(q.character_id) else {
                continue;
            };
            let n = frontier_instance::Notice {
                account_id: account as i64,
                nid: q.nid,
                title: q.title,
                sub: q.sub,
                countdown_s: None,
                ttl_s: q.ttl_s,
                cls: None,
                cancel: false,
            };
            if q.delay_s > 0.0 {
                self.delayed_notices.push((q.delay_s, n));
            } else {
                self.notices.push(n);
            }
        }
        for (cid, index, lost, cap) in crate::econ::take_clamps() {
            let name = crate::econ::stack_cap_name(index).unwrap_or("?");
            let mut f = Map::new();
            f.insert("clamp".into(), json!(index));
            f.insert("name".into(), json!(name));
            f.insert("lost".into(), json!(lost));
            f.insert("cap".into(), json!(cap));
            notes.push(Note {
                name: "econ_vendor",
                fields: f,
            });
            if !world
                .cap_notified
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert((cid, index))
            {
                continue;
            }
            let Some(account) = world.book.account_of_character(cid) else {
                continue;
            };
            let (nid, title, sub, ttl_s) = crate::econ::cap_notice_text(index, lost, cap);
            self.notices.push(frontier_instance::Notice {
                account_id: account as i64,
                nid,
                title,
                sub,
                countdown_s: None,
                ttl_s,
                cls: None,
                cancel: false,
            });
        }
        notes
    }

    /// missive_drop_x360 roll: after one grant of a listed table, `chance` percent gives the class's Vanguard Mentor Missive when it is
    /// usable (no missive held, the quest level, a quest left to start); one roll per character and table within `once_s`.
    pub(crate) fn missive_roll(
        &mut self,
        cx: &mut Cx,
        cid: u64,
        table: &str,
        src: Json,
        shared: bool,
    ) -> Vec<Out> {
        let econ = &cx.rules.opts.econ;
        let Some(m) = econ.missive.as_ref() else {
            return Vec::new();
        };
        if !m.tables.iter().any(|t| t == table) {
            return Vec::new();
        }
        let r = {
            let mut last = cx
                .world
                .missive_last
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let key = (cid, table.to_string());
            if last.get(&key).is_some_and(|t| cx.now - t < m.once_s) {
                return Vec::new();
            }
            last.insert(key, cx.now);
            cx.world
                .missive_rng
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .random()
                * 100.0
        };
        let roll = (r * 1000.0).round() / 1000.0;
        if r >= m.chance {
            cx.log("missive_drop", fields!("table" => table, "character_id" => cid, "roll" => roll, "chance" => m.chance,
                                          "hit" => false, "trigger" => src, "shared" => if shared { json!(true) } else { Json::Null }));
            return Vec::new();
        }
        let Some(mut c) = Self::character(cx, Some(cid)) else {
            return Vec::new();
        };
        let why = missive_usable(cx.rules, &mut c);
        Self::put_character(cx, c.clone());
        let missive = match why {
            Ok(m) => m,
            Err(w) => {
                cx.log("missive_drop", fields!("table" => table, "character_id" => cid, "roll" => roll, "chance" => m.chance, "hit" => true,
                                              "given" => false, "withheld" => w, "trigger" => src));
                return Vec::new();
            }
        };
        let Some(b) = econ.bounties.as_ref() else {
            return Vec::new();
        };
        let rules = cx.rules;
        let mut inv = cx
            .account
            .as_ref()
            .map(|a| a.inventory.clone())
            .unwrap_or_default();
        let mut g = Grants {
            cat: &rules.catalog,
            opts: &rules.opts,
            carry: &cx.world.xp_carry,
            bounty_xp: false,
            lines: Vec::new(),
        };
        let Ok((delta, note)) = bounties::give(b, &mut c, &mut inv, missive, &mut g) else {
            return Vec::new();
        };
        if let Some(a) = cx.account.as_mut() {
            a.inventory = inv;
        }
        Self::put_character(cx, c);
        cx.save();
        let out = if changes_any(&delta) {
            self.items_push(cx, cid, &delta, &format!("missive drop: table {table}"))
                .map(|r| r.0)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        cx.log("missive_drop", fields!("table" => table, "character_id" => cid, "roll" => roll, "chance" => m.chance, "hit" => true,
                                      "given" => missive, "slot" => note.get("slot"), "instance_id" => note.get("instance_id"),
                                      "trigger" => src, "sent" => !out.is_empty()));
        // X8 (C-X6b-2): missive_drop `_notice` - a reward: the brief form, never the banner (cls "reward", 7 s)
        if m.notice {
            if let Some(acc) = cx.account.as_ref() {
                self.notices.push(frontier_instance::Notice {
                    account_id: acc.account_id as i64,
                    nid: "missive_drop".into(),
                    title: m.title.clone(),
                    sub: m.sub.clone(),
                    countdown_s: None,
                    ttl_s: 7.0,
                    cls: Some("reward".into()),
                    cancel: false,
                });
            }
        }
        out
    }
}

/// missive_drop usable(): -> the missive index, or why it is withheld.
fn missive_usable(rules: &crate::rules::Rules, c: &mut Map<String, Json>) -> Result<i64, String> {
    let b = rules.opts.econ.bounties.as_ref();
    let Some(q) = b.and_then(|b| b.quests.as_ref()) else {
        return Err(
            "no quest engine (the Tower layer, handlers/tower_x360.py, is not installed)".into(),
        );
    };
    let b = b.ok_or("the bounty path is off (ws_bounties_file)")?;
    let klass = c.get("class").and_then(int_of).unwrap_or(0);
    let missive = *q
        .class_missive
        .get(&klass)
        .ok_or_else(|| format!("no missive for class {klass}"))?;
    let held: Vec<i64> = items::state(c)
        .map(|s| {
            bounties::held(b, s)
                .into_iter()
                .map(|(_, e)| e.index)
                .collect()
        })
        .unwrap_or_default();
    if [1431, 1432, 1433].iter().any(|m| held.contains(m)) {
        return Err("a missive is in the bag already".into());
    }
    let level = items::character_level(c).unwrap_or(0);
    if level < q.min_level {
        return Err(format!(
            "level {level} below the quest level {}",
            q.min_level
        ));
    }
    bounties::quests_mut(c); // (the engine's _done setdefault the quest state)
    if !q.startable(c) {
        return Err("no exotic quest left to start for this class".into());
    }
    Ok(missive)
}

#[cfg(test)]
mod notice_tests {
    #[test]
    fn thousands_like_python() {
        assert_eq!(super::py_thousands(5000), "5,000");
        assert_eq!(super::py_thousands(999), "999");
        assert_eq!(super::py_thousands(1234567), "1,234,567");
        assert_eq!(super::py_thousands(-1200), "-1,200");
    }
}
