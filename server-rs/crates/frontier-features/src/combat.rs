//! (d) Combat: kill credit and squad rows (`activityhost.py`: the kind-18 incident path of `on_notification`, `_kill_credit`,
//! `_claim_death`, `_expire_deaths`, `_late_claim`, `_squad_changes`, `_actor_death_credit`, `_loot_share`, the bounty hooks
//! `_bounty_pve_kill` / `_bounty_incident`). A unit death (kind 18) waits up to `ah_death_window` for the squad row (kind 6) that
//! shows which squad lost the unit; the fall then counts as a kill of the credited character (H87 / F780: the payload's
//! attacker, not always the sender). Effects: `squad_kill` / `squad_wiped` for the other features (the sandbox respawn, the
//! script's beats, encounters) and loot / bounty events for the WorldServer (ARCHITECTURE 9.2).

use std::collections::BTreeMap;
use std::sync::Arc;

use frontier_instance::{
    ContentEvent, Feature, Incident, InstanceApi, InstanceEvent, InstanceView, LinkId, LogNote,
    LootEvent, LootNonce, LootShare, LootSource, Millis, Mode, Record, ShareScope, SlotKey,
    WorldEvent, DOMAIN,
};

use crate::bus::{Claimed, Orders, SenseChange, SquadKill, SENSE, SQUAD_KILL, SQUAD_WIPED};
use crate::incident;
use crate::rows::SQUAD_SENSE;
use crate::slots::key_text;
use crate::Shared;

/// the death expiry timer
const EXPIRE_TIMER: u64 = 1;
/// `_claim_death` takes an incident up to this much past the window
const CLAIM_GRACE_MS: Millis = 500;

const UNIT_FACTIONS: [&str; 5] = ["hive", "fallen", "cabal", "vex", "taken"];
const UNIT_BASES: [&str; 23] = [
    "knight",
    "thrall",
    "trooper",
    "nightmask",
    "ogre",
    "wizard",
    "dreg",
    "vandal",
    "captain",
    "shank",
    "servitor",
    "pike",
    "acolyte",
    "walker",
    "legionary",
    "phalanx",
    "psion",
    "colossus",
    "centurion",
    "goblin",
    "hobgoblin",
    "harpy",
    "minotaur",
];
const UNIT_SUFFIXES: [&str; 5] = ["", "_major", "_minor", "_ultra", "_elite"];

/// FNV-1 (multiply, then xor) as `activityhost._fnv1`.
pub fn fnv1(text: &str) -> u32 {
    text.bytes().fold(0x811C_9DC5u32, |h, c| {
        h.wrapping_mul(0x0100_0193) ^ c as u32
    })
}

/// `activityhost.unit_label`: a kill's victim type hash -> (label, race, major), None for no known unit (a player's is the FNV
/// basis). race: fallen | hive | vex | cabal (taken: None); major: true for _major / _elite / _ultra, false for _minor.
pub fn unit_label(type_hash: u32) -> Option<(String, Option<&'static str>, Option<bool>)> {
    for f in UNIT_FACTIONS {
        for b in UNIT_BASES {
            for s in UNIT_SUFFIXES {
                let label = format!("{f}_{b}{s}");
                if fnv1(&label) == type_hash {
                    let race = (f != "taken").then_some(f);
                    let major = match s {
                        "_major" | "_elite" | "_ultra" => Some(true),
                        "_minor" => Some(false),
                        _ => None,
                    };
                    return Some((label, race, major));
                }
            }
        }
    }
    None
}

/// A kill incident waiting for its squad row.
#[derive(Clone, Debug, PartialEq)]
pub struct Death {
    pub t: Millis,
    pub ints: Vec<u16>,
    pub nonce: Option<LootNonce>,
    /// the credited character (None: the sender has no character)
    pub character: Option<i64>,
    pub member: Option<u8>,
    pub sender_character: Option<i64>,
    pub rule: String,
    pub killer: Option<i64>,
    pub victim: Option<u32>,
    pub late: bool,
}

/// `_kill_credit`'s answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Credit {
    pub character: Option<i64>,
    pub nonce: Option<LootNonce>,
    pub member: Option<u8>,
    pub killer: Option<i64>,
    pub rule: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SquadState {
    pub generation: Option<i64>,
    pub alive: Option<i64>,
    pub alive_basis: bool,
    pub expect_fall: Option<Millis>,
}

/// One squad row's outcome (the `squads` list of the Python's ah_client line).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SquadNote {
    pub slot: Option<SlotKey>,
    pub alive: Option<i64>,
    pub was: Option<i64>,
    pub kills: i64,
    pub wiped: bool,
    pub host_change: bool,
    pub unattributed: bool,
    pub late: bool,
    pub ignored: bool,
    pub credited: Option<i64>,
}

pub struct Combat {
    sh: Arc<Shared>,
    pub squads: BTreeMap<SlotKey, SquadState>,
    orders: Orders,
    pending: Vec<Death>,
    unclaimed: Vec<(Death, Millis)>,
    /// every squad row outcome, newest last (bounded; tests and status)
    pub notes: Vec<SquadNote>,
}

impl Combat {
    pub fn new(sh: Arc<Shared>) -> Combat {
        Combat {
            sh,
            squads: BTreeMap::new(),
            orders: Orders::default(),
            pending: Vec::new(),
            unclaimed: Vec::new(),
            notes: Vec::new(),
        }
    }

    pub fn pending(&self) -> &[Death] {
        &self.pending
    }

    fn character(view: &InstanceView<'_>, link: LinkId) -> Option<i64> {
        view.member(link).map(|m| m.identity.character_id)
    }

    /// `_kill_credit` (ah_kill_credit; H87 / F780): whose kill this link's kill incident is.
    pub fn kill_credit(
        &self,
        view: &InstanceView<'_>,
        link: LinkId,
        incident: Option<&Incident>,
        nonce: Option<LootNonce>,
    ) -> Credit {
        let own = Self::character(view, link);
        let member = view.member(link).map(|m| m.index);
        let base = |rule: String, killer: Option<i64>| Credit {
            character: own,
            nonce,
            member,
            killer,
            rule,
        };
        let Some(attacker) = incident.and_then(|i| i.killer.as_ref()) else {
            return base(
                "sender: the payload is not a kill payload that decodes".into(),
                None,
            );
        };
        let killer = attacker.player.filter(|p| *p != 0);
        let Some(killer) = killer else {
            let th = attacker
                .type_hash
                .map(|h| format!("{h:08X}"))
                .unwrap_or_default();
            return base(
                format!("sender: an AI unit's kill (attacker type {th})"),
                None,
            );
        };
        if Some(killer) == own {
            return base("the sender's own kill".into(), Some(killer));
        }
        if !self.sh.settings.kill_credit_killer {
            return base(
                format!("sender (ah_kill_credit); the killer was {killer}"),
                Some(killer),
            );
        }
        let m = view
            .members()
            .into_iter()
            .find(|m| m.link != link && m.identity.character_id == killer);
        match m {
            None => base(
                format!("sender: the killer {killer} is no member of this link's instance"),
                Some(killer),
            ),
            // the killer's client recorded no kill incident (the authority's link reports it): no nonce of its own, so its
            // drops go into its inventory
            Some(m) => Credit {
                character: Some(killer),
                nonce: None,
                member: Some(m.index),
                killer: Some(killer),
                rule: format!(
                    "the killer: member {}, named by the payload's attacker (the sender {:?} reported it)",
                    m.index, member
                ),
            },
        }
    }

    fn bounty_kill(&self, view: &InstanceView<'_>, death: &Death, api_out: &mut Vec<WorldEvent>) {
        if !self.sh.settings.bounties {
            return;
        }
        let Some(owner) = death.character else { return };
        let ints: Vec<i64> = death.ints.iter().map(|v| *v as i64).collect();
        let activity = view
            .members()
            .iter()
            .find(|m| m.identity.character_id == owner)
            .map_or(self.sh.activity_index, |m| m.activity_index);
        api_out.push(crate::bounty_post::post(
            owner,
            crate::bounty_post::pve_kill(
                death.victim,
                &ints,
                (activity >= 0).then_some(activity as i64),
                &self.sh.scenario,
                &self.sh.settings.bounty_kill_detail,
            ),
            &self.sh.scenario,
        ));
        api_out.push(WorldEvent::Content(ContentEvent::UnitKill {
            host_id: view.host_id(),
            character_id: owner,
            victim_type: death.victim,
            ints: death.ints.clone(),
            scenario: self.sh.scenario.clone(),
            activity_index: self.sh.activity_index,
        }));
    }

    /// `_claim_death`: the unit-death incident that came just before a squad's fall belongs to it.
    fn claim_death(
        &mut self,
        now: Millis,
        slot: &SlotKey,
        field: &str,
        api: &mut InstanceApi<'_>,
    ) -> Option<Death> {
        let window = self.sh.settings.death_window_ms + CLAIM_GRACE_MS;
        let pos = self
            .pending
            .iter()
            .position(|d| now.saturating_sub(d.t) <= window)?;
        let death = self.pending.remove(pos);
        api.raise_any(
            crate::bus::UNIT_KILLED,
            Arc::new(crate::bus::UnitKilled {
                character: death.character,
                killer: death.killer,
                victim: death.victim,
                slot: (field != "actor").then_some(*slot),
            }),
        );
        let mut ev = Vec::new();
        self.bounty_kill(&api.view(), &death, &mut ev);
        for e in ev {
            api.publish(e);
        }
        let mut n = LogNote::new("ah_death")
            .s("who", "unit_death")
            .l("ints", death.ints.iter().map(|v| *v as i64).collect())
            .j(
                if field == "actor" { "actor" } else { "squad" },
                slot_list_json(slot),
            )
            .s("credit", death.rule.clone());
        if let Some(c) = death.character {
            n = n.i("character", c);
        }
        if let Some(k) = death.killer {
            n = n.i("killer", k);
        }
        api.log(n);
        Some(death)
    }

    /// `_expire_deaths`: a kill incident no squad row claimed within ah_death_window still counts (its loot rolls).
    fn expire_deaths(&mut self, api: &mut InstanceApi<'_>) {
        let now = api.now();
        let window = self.sh.settings.death_window_ms;
        let (old, keep): (Vec<Death>, Vec<Death>) = self
            .pending
            .drain(..)
            .partition(|d| now.saturating_sub(d.t) > window);
        self.pending = keep;
        for death in old {
            api.raise_any(
                crate::bus::UNIT_KILLED,
                Arc::new(crate::bus::UnitKilled {
                    character: death.character,
                    killer: death.killer,
                    victim: death.victim,
                    slot: None,
                }),
            );
            let mut ev = Vec::new();
            self.bounty_kill(&api.view(), &death, &mut ev);
            for e in ev {
                api.publish(e);
            }
            let mut posted = false;
            if let (Some(owner), true) = (death.character, self.sh.settings.loot_enabled) {
                let share = self.loot_share(&api.view(), owner, None, death.member);
                crate::bus::post_loot(
                    api,
                    LootEvent {
                        character_id: owner,
                        source: LootSource::SquadKill {
                            slot: None,
                            count: 1,
                            alive: None,
                            was: None,
                            unclaimed: true,
                            victim_label: death.victim.and_then(unit_label).map(|l| l.0),
                            bubble: death
                                .member
                                .and_then(|i| {
                                    api.view().members().into_iter().find(|m| m.index == i)
                                })
                                .and_then(|m| m.entered_bubble.or(m.in_bubble))
                                .map(i64::from),
                            scenario: Some(api.view().scenario().name.clone()),
                        },
                        nonce: death.nonce,
                        share,
                    },
                );
                posted = true;
            }
            api.log(
                LogNote::new("ah_death")
                    .s("who", "unit_death")
                    .l("ints", death.ints.iter().map(|v| *v as i64).collect())
                    .j("squad", "null".into())
                    .b("loot_posted", posted)
                    .s("credit", death.rule.clone()),
            );
            self.unclaimed.push((death, now));
        }
    }

    /// `_late_claim`: a squad's fall after its kill incident expired unclaimed.
    fn late_claim(
        &mut self,
        now: Millis,
        slot: &SlotKey,
        field: &str,
        api: &mut InstanceApi<'_>,
    ) -> Option<Death> {
        let limit = self.sh.settings.late_claim_window_ms;
        self.unclaimed
            .retain(|(_, exp)| now.saturating_sub(*exp) <= limit);
        if self.unclaimed.is_empty() {
            return None;
        }
        let (mut death, _) = self.unclaimed.remove(0);
        death.late = true;
        api.log(
            LogNote::new("ah_death")
                .s("who", "unit_death")
                .l("ints", death.ints.iter().map(|v| *v as i64).collect())
                .j(
                    if field == "actor" { "actor" } else { "squad" },
                    slot_list_json(slot),
                )
                .b("late", true)
                .s("credit", death.rule.clone()),
        );
        Some(death)
    }

    fn loot_share(
        &self,
        view: &InstanceView<'_>,
        owner: i64,
        bubble: Option<u8>,
        sender_member: Option<u8>,
    ) -> Option<LootShare> {
        loot_share(&self.sh, view, owner, bubble, sender_member)
    }

    fn arm(&self, api: &mut InstanceApi<'_>) {
        match self.pending.iter().map(|d| d.t).min() {
            Some(t) => api.schedule_at(EXPIRE_TIMER, t + self.sh.settings.death_window_ms + 1),
            None => api.cancel(EXPIRE_TIMER),
        }
    }

    /// kind 18.
    fn on_incident(&mut self, link: LinkId, inc: &Incident, api: &mut InstanceApi<'_>) {
        let now = api.now();
        if !self.pending.is_empty() {
            self.expire_deaths(api);
        }
        let words = self.sh.words.clone();
        let kill = words.get("kill").unwrap_or(649);
        let first: &[u16] = inc.records.first().map(Vec::as_slice).unwrap_or(&[]);
        let nonce = if !inc.data.is_empty() && first.contains(&kill) {
            incident::loot_nonce(&inc.data)
        } else {
            None
        };
        let mut credit = if first.contains(&kill) {
            Some(self.kill_credit(&api.view(), link, Some(inc), nonce))
        } else {
            None
        };
        let sender = Self::character(&api.view(), link);
        for ints in &inc.records {
            let names = words.names(ints);
            if names.iter().any(|n| n == "player_death") {
                api.log(
                    LogNote::new("ah_death")
                        .s("who", "player_death")
                        .l("ints", ints.iter().map(|v| *v as i64).collect()),
                );
            } else if names.iter().any(|n| n == "unit_death") {
                let c = credit
                    .get_or_insert_with(|| self.kill_credit(&api.view(), link, None, nonce))
                    .clone();
                self.pending.push(Death {
                    t: now,
                    ints: ints.clone(),
                    nonce: c.nonce,
                    character: c.character,
                    member: c.member,
                    sender_character: sender,
                    rule: c.rule,
                    killer: c.killer,
                    victim: inc.victim.as_ref().and_then(|v| v.type_hash),
                    late: false,
                });
            }
            self.bounty_incident(link, inc, &names, ints, api);
        }
        // the incident's own loot event goes to the credited character
        let to = credit.as_ref().and_then(|c| c.character).or(sender);
        if let (Some(to), true, false) = (to, self.sh.settings.loot_enabled, inc.records.is_empty())
        {
            let mut slots = incident::incident_slots(&inc.data, &self.sh.slots);
            for s in &inc.slots {
                if !slots.contains(s) {
                    slots.push(*s);
                }
            }
            crate::bus::post_loot(
                api,
                LootEvent {
                    character_id: to,
                    source: LootSource::Incident {
                        records: inc.records.clone(),
                        slots,
                        names: words.names(first),
                    },
                    nonce: match &credit {
                        Some(c) => c.nonce,
                        None => nonce,
                    },
                    share: None,
                },
            );
        }
    }

    /// PF7 `_bounty_incident`: a player death resets the "... without dying" counters.
    fn bounty_incident(
        &self,
        link: LinkId,
        inc: &Incident,
        names: &[String],
        ints: &[u16],
        api: &mut InstanceApi<'_>,
    ) {
        if !self.sh.settings.bounties {
            return;
        }
        if !names.iter().any(|n| n == "player_death") {
            // PF7: with ws_bounty_kill_detail "all" the client's own super multi-kill incident -> pve_multikill for this link
            if self.sh.settings.bounty_kill_detail == "all"
                && ints.contains(&(crate::bounty_post::INCIDENT_SUPER_MULTIKILL as u16))
            {
                if let Some(c) = Self::character(&api.view(), link) {
                    api.publish(crate::bounty_post::post(
                        c,
                        crate::bounty_post::pve_multikill(),
                        &self.sh.scenario,
                    ));
                }
            }
            return;
        }
        let victim = inc
            .victim
            .as_ref()
            .and_then(|v| v.player)
            .filter(|p| *p != 0);
        let Some(owner) = victim.or_else(|| Self::character(&api.view(), link)) else {
            return;
        };
        let pvp = ints.contains(&1087) || self.sh.scenario.starts_with("pvp_");
        let killer_ai = inc
            .killer
            .as_ref()
            .is_some_and(|k| k.player.filter(|p| *p != 0).is_none());
        api.publish(crate::bounty_post::post(
            owner,
            crate::bounty_post::player_death(pvp, killer_ai, &self.sh.scenario),
            &self.sh.scenario,
        ));
        api.publish(WorldEvent::Content(ContentEvent::PlayerDeath {
            character_id: owner,
            pvp,
            killer_ai,
            scenario: self.sh.scenario.clone(),
        }));
    }

    /// `_squad_changes`: the squad rows of a kind 6.
    fn on_sense(
        &mut self,
        link: LinkId,
        rows: &[frontier_instance::SenseRow],
        api: &mut InstanceApi<'_>,
    ) {
        let now = api.now();
        for row in rows {
            let key = row.slot;
            if self.sh.slots.sense_of(&key) != Some(SQUAD_SENSE)
                || !matches!(row.value, Record::Struct(_))
            {
                continue;
            }
            let bubble = self.sh.slots.bubble_of(&key);
            {
                let view = api.view();
                if view.config().mode == Mode::Shared {
                    // only the console that holds the squad's bubble simulates it
                    let holder = view.holder(bubble.unwrap_or(DOMAIN));
                    let mine = view.member(link).map(|m| m.identity.machine);
                    if holder.is_some() && holder != mine {
                        self.push_note(SquadNote {
                            slot: Some(key),
                            ignored: true,
                            ..Default::default()
                        });
                        continue;
                    }
                }
            }
            let first = !self.squads.contains_key(&key);
            let state = self.squads.entry(key).or_default();
            let generation = row.value.int_at(&[0]);
            let mut alive = row.value.int_at(&[0xC]);
            let cells: Option<Vec<i64>> = match row.value.get(0x18).and_then(|c| c.get(4)) {
                Some(Record::List(l)) => Some(
                    l.iter()
                        .map(|c| match c {
                            Some(Record::Int(v)) => *v as i64,
                            _ => 0,
                        })
                        .collect(),
                ),
                _ => None,
            };
            let placed = generation.is_some() && generation != state.generation;
            if let Some(g) = generation {
                state.generation = Some(g);
            }
            if placed && state.alive_basis {
                state.alive = None;
            }
            if alive.is_none() && !placed && state.alive.is_none() {
                if let Some(c) = &cells {
                    // M5 (W5): a squad the client never counts is wiped when as many units are lost as the host asked for
                    if let Some(total) = self
                        .orders
                        .squads
                        .get(&key)
                        .and_then(|o| o.total)
                        .filter(|t| *t > 0)
                    {
                        if c.iter().sum::<i64>() >= total {
                            state.alive = Some(total);
                            alive = Some(0);
                            state.alive_basis = true;
                        }
                    }
                }
            }
            let Some(alive) = alive else {
                let _ = first;
                continue;
            };
            let was = state.alive;
            state.alive = Some(alive);
            let fell = was.is_some_and(|w| alive < w);
            let mut deaths = Vec::new();
            if fell && !placed {
                let lost = was.unwrap_or(0) - alive;
                while !self.pending.is_empty() && (deaths.len() as i64) < lost {
                    match self.claim_death(now, &key, "squad", api) {
                        Some(d) => deaths.push(d),
                        None => break,
                    }
                }
                if deaths.is_empty() {
                    if let Some(d) = self.late_claim(now, &key, "squad", api) {
                        deaths.push(d);
                    }
                }
            }
            let state = self.squads.entry(key).or_default();
            let expected = if fell { state.expect_fall.take() } else { None };
            let mut note = SquadNote {
                slot: Some(key),
                alive: Some(alive),
                was,
                ..Default::default()
            };
            if fell && placed {
                note.host_change = true;
            } else if fell
                && deaths.is_empty()
                && expected.is_some_and(|t| {
                    now.saturating_sub(t) <= self.sh.settings.host_change_window_ms
                })
            {
                // the host itself asked for fewer units a moment ago: not a kill
                note.host_change = true;
            } else if fell {
                let w = was.unwrap_or(0);
                note.kills = w - alive;
                note.wiped = alive == 0;
                let death = deaths.first().cloned();
                note.late = death.as_ref().is_some_and(|d| d.late);
                let attributed = death.is_some();
                let gate = self.sh.settings.loot_needs_incident;
                let credited = if gate { deaths.len() as i64 } else { w - alive };
                let owner = death
                    .as_ref()
                    .and_then(|d| d.character)
                    .or_else(|| Self::character(&api.view(), link));
                note.credited = owner;
                let claimed = deaths.last().map(|d| Claimed {
                    character: d.character,
                    nonce: d.nonce,
                });
                api.raise_any(
                    SQUAD_KILL,
                    Arc::new(SquadKill {
                        link,
                        slot: key,
                        count: w - alive,
                        wiped: alive == 0,
                        bubble,
                        death: claimed,
                    }),
                );
                if alive == 0 {
                    api.raise_any(
                        SQUAD_WIPED,
                        Arc::new(SquadKill {
                            link,
                            slot: key,
                            count: w - alive,
                            wiped: true,
                            bubble,
                            death: claimed,
                        }),
                    );
                }
                if note.late {
                    // rolled already when the kill incident expired unclaimed
                } else if !attributed && gate {
                    // R84: a fall with no kill incident is not a kill of the player's
                    note.unattributed = true;
                } else if self.sh.loot_held.contains(&key) {
                    // cosmo_roam SP7 (_install_boss_loot_hold): an actor-form boss squad's fall is not her death; her table
                    // rolls at her actor's death flag (cosmo::CosmoRoam)
                    api.log(
                        LogNote::new("cosmo_boss")
                            .s("loot", "held")
                            .s("slot", key_text(&key))
                            .s("source", if alive == 0 { "squad_wiped" } else { "squad_kill" })
                            .s("hint", "SP7: an actor-form boss squad's fall is not her death; her table rolls at her actor's death flag"),
                    );
                } else if let (Some(owner), true) = (owner, self.sh.settings.loot_enabled) {
                    let sender_member = api.view().member(link).map(|m| m.index);
                    let share = self.loot_share(&api.view(), owner, bubble, sender_member);
                    let nonce = death.as_ref().and_then(|d| d.nonce);
                    crate::bus::post_loot(
                        api,
                        LootEvent {
                            character_id: owner,
                            source: LootSource::SquadKill {
                                slot: Some(key),
                                count: credited,
                                alive: Some(alive),
                                was,
                                unclaimed: false,
                                victim_label: death
                                    .as_ref()
                                    .and_then(|d| d.victim)
                                    .and_then(unit_label)
                                    .map(|l| l.0),
                                bubble: api
                                    .view()
                                    .member(link)
                                    .and_then(|m| m.entered_bubble.or(m.in_bubble))
                                    .map(i64::from),
                                scenario: Some(api.view().scenario().name.clone()),
                            },
                            nonce,
                            share: share.clone(),
                        },
                    );
                    if alive == 0 {
                        crate::bus::post_loot(
                            api,
                            LootEvent {
                                character_id: owner,
                                source: LootSource::SquadWiped { slot: key, was },
                                nonce: None,
                                share,
                            },
                        );
                    }
                }
            }
            self.push_note(note);
        }
    }

    fn push_note(&mut self, n: SquadNote) {
        if self.notes.len() >= 256 {
            self.notes.remove(0);
        }
        self.notes.push(n);
    }

    /// W8 (R285) `_actor_death_credit` (ah_spire_actor_death): an actor's Sense +0x30 turning 1 is its death.
    fn actor_death(&mut self, ch: &SenseChange, api: &mut InstanceApi<'_>) {
        let now_dead = ch.after.get(&0x30).is_some_and(|v| *v != 0.0);
        let was_dead = ch.before.get(&0x30).is_some_and(|v| *v != 0.0);
        if !now_dead || was_dead {
            return;
        }
        let now = api.now();
        let claimed = match self.claim_death(now, &ch.key, "actor", api) {
            Some(d) => Some(d),
            None => self.late_claim(now, &ch.key, "actor", api),
        };
        let mut n = LogNote::new("ah_actor_death")
            .s("actor", key_text(&ch.key))
            .b("credited", claimed.is_some());
        if let Some(d) = &claimed {
            n = n.s("credit", d.rule.clone());
        }
        api.log(n);
    }
}

impl Feature for Combat {
    fn name(&self) -> &'static str {
        "combat"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::Incident { link, incident } => {
                self.on_incident(*link, incident, api);
                self.arm(api);
            }
            InstanceEvent::Sense { link, update } => {
                self.on_sense(*link, &update.rows, api);
                self.arm(api);
            }
            InstanceEvent::Timer { key } if *key == EXPIRE_TIMER => {
                self.expire_deaths(api);
                self.arm(api);
            }
            InstanceEvent::RowsSent { rows, .. } => {
                let now = api.now();
                for r in rows.iter() {
                    if self.orders.note(r) {
                        self.squads.entry(r.slot).or_default().expect_fall = Some(now);
                    }
                }
            }
            InstanceEvent::Custom { .. } => {
                if let Some((SENSE, ch)) = ev.payload::<SenseChange>() {
                    if self.sh.settings.spire_actor_death && ch.key.kind == 2 {
                        self.actor_death(ch, api);
                        self.arm(api);
                    }
                }
            }
            _ => {}
        }
    }
}

/// `ShareScope` as the Python names it.
pub fn scope_name(s: ShareScope) -> &'static str {
    match s {
        ShareScope::Killer => "killer",
        ShareScope::Bubble => "bubble",
        ShareScope::Instance => "instance",
    }
}

/// SP4 `_loot_share`: the other members that roll the kill too (the WorldServer applies the table's own scope).
pub fn loot_share(
    sh: &Shared,
    view: &InstanceView<'_>,
    owner: i64,
    bubble: Option<u8>,
    sender_member: Option<u8>,
) -> Option<LootShare> {
    let policy = sh.settings.loot_share.as_ref()?;
    if view.config().mode == Mode::Solo {
        return None;
    }
    let members = view.members();
    let bubble = bubble.or_else(|| {
        members
            .iter()
            .find(|m| m.identity.character_id == owner)
            .and_then(|m| m.entered_bubble)
            .or_else(|| {
                members
                    .iter()
                    .find(|m| Some(m.index) == sender_member)
                    .and_then(|m| m.entered_bubble)
            })
    });
    let mut instance_members = Vec::new();
    let mut bubble_members = Vec::new();
    for m in &members {
        let c = m.identity.character_id;
        if c == owner || instance_members.contains(&c) {
            continue;
        }
        instance_members.push(c);
        if bubble.is_some() && m.entered_bubble == bubble {
            bubble_members.push(c);
        }
    }
    if instance_members.is_empty() {
        return None;
    }
    Some(LootShare {
        scope: policy.kill,
        boss_scope: policy.boss,
        bubble,
        bubble_members,
        instance_members,
        kill_xp_all: policy.kill_xp_all,
    })
}

/// The Python's `ah_death` squad / actor field: ["BUNDLE", type, index] (activityhost `_claim_death`'s slot list; the lane plans
/// test `sq[:1] == ["74D68DD5"]`).
fn slot_list_json(k: &SlotKey) -> String {
    serde_json::json!([format!("{:08X}", k.bundle), k.kind, k.index]).to_string()
}
