//! The raid's timed mechanics (instance_beacon_x360.py RAID3-M clones, NETOPS-2 Crota's shield; X1c, NOTES_X1 X1-22), on [`Raid`]:
//! * the boss's PLACEMENT (`_boss_placement`: the script's placement record of the boss squad) is here the squad's generation in the
//!   rows the host sent (frontier-features' `Orders` over InstanceEvent::RowsSent): a new generation = a new placement (INFERRED equal:
//!   the Python's record is made by the same placement that sends that row);
//! * `raid_clones_tick` / `_clones_due` (trigger "timer"; NETOPS-2 "health" through the netops watch, falling back to the timer) /
//!   `_clones_spawn` / `raid_clones_wiped` / `_clones_wipe` (wipe "restart", "log"; NETOPS-2 "kill_then_restart" = the restart booked,
//!   then world event "netops_kill" per member);
//! * `raid_shield_tick` (raid_netops on, the phase's "shield"): at the placement an immune unit_set on the holder (re-sent when the holder
//!   changes or a member joins: the Python's Hold) and a hit watch; a hit of an `except` type (or, with trigger_health, a health drop) while
//!   immune opens window_s of normal damage (unit_set immune false [+ stagger]), then immune again; the boss's death / disappearance
//!   releases both.
//!
//! The ticks run on the feature's 1 s timer (the Python ran them on every host link tick).

use serde_json::{json, Value as J};

use super::{RMember, Raid, RaidEnv};

/// `_raid_clones_spec` (the parts used here).
#[derive(Clone, Debug, PartialEq)]
pub struct Clones {
    pub slot: String,
    pub bubble: u8,
    pub units: i64,
    pub after_s: f64,
    pub window_s: f64,
    pub title: String,
    pub sub: String,
    pub countdown: bool,
    pub saved_title: String,
    pub saved_sub: String,
    pub wipe_title: String,
    pub wipe_sub: String,
    pub wipe_countdown: bool,
    pub wipe_delay_s: f64,
    pub wipe_action: String,
    pub wipe_fallback: String,
    pub trigger_source: String,
    pub trigger_fallback: String,
    pub health_at: f64,
    pub arm_grace_s: f64,
    pub netops_trigger: Option<String>,
    pub netops_wipe: Option<String>,
    pub repeat_s: Option<f64>,
}

fn up(v: Option<&J>) -> String {
    v.and_then(J::as_str).unwrap_or("").to_uppercase()
}

impl Clones {
    pub fn parse(c: &J) -> Option<Clones> {
        let w = c.get("wipe").cloned().unwrap_or(J::Null);
        let t = c.get("trigger").cloned().unwrap_or(J::Null);
        let f = |v: &J, k: &str, d: f64| v.get(k).and_then(J::as_f64).unwrap_or(d);
        let mode = w.get("mode").and_then(J::as_str).unwrap_or("");
        let action = w
            .get("action")
            .and_then(J::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| {
                if mode == "relaunch" || mode.is_empty() {
                    "restart".into()
                } else {
                    mode.into()
                }
            });
        Some(Clones {
            slot: c.get("slot")?.as_str()?.to_uppercase(),
            bubble: f(c, "bubble", 8.0) as u8,
            units: f(c, "units", 5.0) as i64,
            after_s: f(c, "after_s", 60.0),
            window_s: f(c, "window_s", 90.0),
            title: up(c.get("title")),
            sub: up(c.get("sub")),
            countdown: c.get("countdown").and_then(J::as_bool).unwrap_or(true),
            saved_title: up(c.get("saved_title")),
            saved_sub: up(c.get("saved_sub")),
            wipe_title: up(w.get("title")),
            wipe_sub: up(w.get("sub")),
            wipe_countdown: w.get("countdown").and_then(J::as_bool).unwrap_or(false),
            wipe_delay_s: f(&w, "delay_s", 6.0),
            wipe_action: action,
            wipe_fallback: w
                .get("fallback")
                .and_then(J::as_str)
                .unwrap_or("restart")
                .into(),
            trigger_source: t
                .get("source")
                .and_then(J::as_str)
                .unwrap_or("timer")
                .into(),
            trigger_fallback: t
                .get("fallback")
                .and_then(J::as_str)
                .unwrap_or("timer")
                .into(),
            health_at: f(&t, "health_at", 0.5),
            arm_grace_s: f(&t, "arm_grace_s", 10.0),
            netops_trigger: t.get("netops").and_then(J::as_str).map(str::to_string),
            netops_wipe: w.get("netops").and_then(J::as_str).map(str::to_string),
            repeat_s: c.get("repeat_s").and_then(J::as_f64),
        })
    }
}

/// `_raid_shield_spec`.
#[derive(Clone, Debug, PartialEq)]
pub struct Shield {
    pub slot: String,
    pub except: Vec<i64>,
    pub window_s: f64,
    pub countdown: bool,
    pub stagger: bool,
    pub hits_from: String,
    pub trigger_health: bool,
    pub targets: String,
    pub rearm_s: f64,
}

impl Shield {
    pub fn parse(s: &J, boss: &str) -> Option<Shield> {
        Some(Shield {
            slot: s
                .get("slot")
                .and_then(J::as_str)
                .unwrap_or(boss)
                .to_uppercase(),
            except: s
                .get("except")
                .and_then(J::as_array)
                .map(|a| a.iter().filter_map(J::as_i64).collect())
                .filter(|v: &Vec<i64>| !v.is_empty())
                .unwrap_or_else(|| vec![4]),
            window_s: s.get("window_s").and_then(J::as_f64).unwrap_or(12.0),
            countdown: s.get("countdown").and_then(J::as_bool).unwrap_or(true),
            stagger: s.get("stagger").and_then(J::as_bool).unwrap_or(false),
            hits_from: s
                .get("hits_from")
                .and_then(J::as_str)
                .unwrap_or("holder")
                .into(),
            trigger_health: s.get("trigger_health").and_then(J::as_bool).unwrap_or(true),
            targets: s
                .get("targets")
                .and_then(J::as_str)
                .unwrap_or("holder")
                .into(),
            rearm_s: s.get("rearm_s").and_then(J::as_f64).unwrap_or(1.5),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CState {
    Armed,
    Spawned,
    Saved,
    Wiped,
}

#[derive(Clone, Debug)]
pub(crate) struct ClonesSt {
    pub state: CState,
    pub t: f64,
    pub placement: i64,
    pub attempt: u32,
    pub due: f64,
    pub deadline: f64,
    /// NETOPS-2 health watch: its tag, when it was asked, its status from the server, what crossed
    pub watch: Option<String>,
    pub health_t: f64,
    pub watch_status: String,
    pub crossed: Option<J>,
    pub ignored: u32,
    pub ignored_logged: u32,
    pub fallback_logged: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct ShieldSt {
    pub state: &'static str,
    pub placement: i64,
    pub t: f64,
    pub windows: u32,
    pub hits: u32,
    pub open: bool,
    pub by: J,
    pub via: &'static str,
    pub until: f64,
    pub t_immune: f64,
    pub immune: bool,
    pub holder: Option<u64>,
}

impl Raid {
    fn clones(&self) -> Option<Clones> {
        self.phase()?.clones.as_ref().and_then(Clones::parse)
    }

    fn shield(&self) -> Option<Shield> {
        let ph = self.phase()?;
        ph.shield.as_ref().and_then(|s| Shield::parse(s, &ph.boss))
    }

    /// Whether this instance's phase has a timed mechanic (the feature then ticks every second).
    pub fn has_mechanics(&self) -> bool {
        self.clones().is_some() || (self.cfg.raid_netops && self.shield().is_some())
    }

    /// The boss slot of this instance's phase (its rows give the placement).
    pub fn boss_slot(&self) -> Option<String> {
        self.phase().map(|p| p.boss.clone())
    }

    /// A row for the boss squad went out with this generation: a new one is a new placement (`_boss_placement`).
    pub fn boss_rows(&mut self, env: &dyn RaidEnv, generation: Option<i64>) {
        let Some(g) = generation else {
            return;
        };
        if self.placement.map(|p| p.0) != Some(g) {
            self.placement = Some((g, env.now()));
        }
    }

    /// The netops layer can serve the raid's NETOPS-2 forms.
    fn netops_on(&self) -> bool {
        self.cfg.raid_netops && self.cfg.netops
    }

    /// The mechanics' tick (`raid_clones_tick`, then `raid_shield_tick`).
    pub fn tick(&mut self, env: &mut dyn RaidEnv, origin: &RMember) {
        self.clones_tick(env, origin);
        self.shield_tick(env);
    }

    fn clones_tick(&mut self, env: &mut dyn RaidEnv, origin: &RMember) -> Option<&'static str> {
        let c = self.clones()?;
        let ph = self.phase()?.clone();
        if self.done.contains(&ph.id) {
            return None;
        }
        let now = env.now();
        let info = self.placement.map(|p| p.0);
        let st = self.clones_st.clone();
        let fresh = match &st {
            None => true,
            Some(s) => {
                s.state == CState::Wiped
                    && info.is_some_and(|p| p != s.placement)
                    && now - s.t >= c.wipe_delay_s
            }
        };
        let action;
        if fresh {
            let p = info?;
            let attempt = st.as_ref().map_or(0, |s| s.attempt) + 1;
            self.clones_st = Some(ClonesSt {
                state: CState::Armed,
                t: now,
                placement: p,
                attempt,
                due: now + c.after_s,
                deadline: 0.0,
                watch: None,
                health_t: now,
                watch_status: String::new(),
                crossed: None,
                ignored: 0,
                ignored_logged: 0,
                fallback_logged: false,
            });
            action = "armed";
        } else {
            let s = st?;
            if s.state == CState::Armed && self.clones_due(env, &c, now) {
                if let Some(x) = self.clones_st.as_mut() {
                    x.state = CState::Spawned;
                    x.t = now;
                    x.deadline = now + c.window_s;
                }
                action = "spawned";
            } else if s.state == CState::Spawned && now >= s.deadline {
                if let Some(x) = self.clones_st.as_mut() {
                    x.state = CState::Wiped;
                    x.t = now;
                }
                action = "wiped";
            } else if s.state == CState::Saved && c.repeat_s.is_some_and(|r| now >= s.t + r) {
                if let Some(x) = self.clones_st.as_mut() {
                    x.state = CState::Armed;
                    x.t = now;
                    x.due = now;
                }
                action = "rearmed";
            } else {
                return None;
            }
        }
        let st = self.clones_st.clone()?;
        match action {
            "armed" | "rearmed" => env.log(
                "raid_clones",
                json!({"what": action, "phase": ph.id, "attempt": st.attempt, "spawn_in_s": super::r1(st.due - now), "slot": c.slot,
                       "trigger": c.trigger_source, "wipe": c.wipe_action}),
            ),
            "spawned" => {
                let runner = env.holder(c.bubble).unwrap_or_else(|| origin.clone());
                env.log(
                    "raid_clones",
                    json!({"what": "spawn", "phase": ph.id, "attempt": st.attempt, "slot": c.slot, "units": c.units, "bubble": c.bubble,
                           "window_s": c.window_s, "runner_character_id": runner.character}),
                );
                self.members_notice(env, &c.title, &c.sub, c.window_s, c.countdown);
                self.queue_on_holder(
                    env,
                    origin.link,
                    c.bubble,
                    "spawn",
                    vec![c.bubble.to_string(), c.slot.clone(), c.units.to_string()],
                    &format!("raid:clones:{}:{}", ph.id, st.attempt),
                    "raid_clones",
                    &ph.id,
                    0,
                );
            }
            _ => self.clones_wipe(env, origin, &c, &st),
        }
        Some(action)
    }

    /// `_clones_due`: the trigger (NETOPS-2's form when raid_netops and the layer are on), then its fallback.
    fn clones_due(&mut self, env: &mut dyn RaidEnv, c: &Clones, now: f64) -> bool {
        let mut src = c.trigger_source.clone();
        if self.cfg.raid_netops {
            if let Some(t) = &c.netops_trigger {
                src = t.clone();
            }
        }
        for name in [src.as_str(), c.trigger_fallback.as_str()] {
            let r = match name {
                "timer" => self.clones_st.as_ref().map(|s| now >= s.due),
                "health" => self.trigger_health(env, c, now),
                _ => None,
            };
            if let Some(r) = r {
                return r;
            }
        }
        false
    }

    /// `_trigger_health`: the boss's health at or below health_at (the holder's netops watch). None = cannot here.
    fn trigger_health(&mut self, env: &mut dyn RaidEnv, c: &Clones, now: f64) -> Option<bool> {
        if !self.netops_on() {
            return None;
        }
        let ph = self.phase()?.clone();
        let host_id = env.host_id();
        let bubble = self.boss_bubble();
        let st = self.clones_st.as_mut()?;
        if st.watch.is_none() || st.watch_status == "ended" {
            let tag = format!("raid:health:{}:{}", ph.id, st.attempt);
            if let Some(old) = self.health_watch.take() {
                env.netops("netops_unwatch", json!({"tag": old}));
            }
            env.netops(
                "netops_watch",
                json!({"host_id": host_id, "tag": tag, "squad": ph.boss, "bubble": bubble, "thresholds": [c.health_at], "ttl_s": 3600}),
            );
            st.watch = Some(tag.clone());
            st.watch_status = "arming".into();
            st.health_t = now;
            self.health_watch = Some(tag.clone());
            let attempt = st.attempt;
            env.log(
                "raid_netops",
                json!({"what": "health_watch", "phase": ph.id, "attempt": attempt, "id": tag, "at": c.health_at, "status": "arming"}),
            );
        }
        let st = self.clones_st.as_mut()?;
        if st.ignored > st.ignored_logged {
            st.ignored_logged = st.ignored;
            let (a, n) = (st.attempt, st.ignored);
            env.log(
                "raid_netops",
                json!({"what": "health_not_local", "phase": ph.id, "attempt": a, "n": n,
                       "hint": "RAID-WF: a death report of a unit the holder does not simulate is not the boss at 50 % (no clones)"}),
            );
        }
        let st = self.clones_st.as_mut()?;
        if let Some(fraction) = st.crossed.clone() {
            if let Some(t) = st.watch.clone() {
                env.netops("netops_unwatch", json!({"tag": t}));
            }
            let a = st.attempt;
            env.log("raid_netops", json!({"what": "health_due", "phase": ph.id, "attempt": a, "fraction": fraction, "at": c.health_at}));
            return Some(true);
        }
        if matches!(st.watch_status.as_str(), "armed" | "arming" | "new") {
            return Some(false);
        }
        if now - st.health_t < c.arm_grace_s {
            return Some(false);
        }
        if !st.fallback_logged {
            st.fallback_logged = true;
            let s = st.watch_status.clone();
            env.log(
                "raid_netops",
                json!({"what": "health_fallback", "phase": ph.id, "status": s}),
            );
        }
        None
    }

    fn boss_bubble(&self) -> u8 {
        self.spec
            .clear_on_end
            .as_ref()
            .and_then(|c| c.0.first().copied())
            .unwrap_or(8)
    }

    /// Command "netops_watch_event" / "netops_watch_status" for this instance's watches.
    pub fn netops_event(&mut self, env: &mut dyn RaidEnv, ev: &J) {
        let tag = ev.get("tag").and_then(J::as_str).unwrap_or("");
        let kind = ev.get("kind").and_then(J::as_str).unwrap_or("");
        let at = self.clones().map_or(0.5, |c| c.health_at);
        if let Some(st) = self
            .clones_st
            .as_mut()
            .filter(|s| s.watch.as_deref() == Some(tag))
        {
            if let Some(s) = ev.get("status").and_then(J::as_str) {
                st.watch_status = s.to_string();
                return;
            }
            if kind == "death" && ev.get("local") == Some(&J::Bool(false)) {
                st.ignored += 1;
                return;
            }
            let crossed = ev
                .get("crossed")
                .and_then(J::as_f64)
                .is_some_and(|c| c <= at + 1e-6);
            let frac = ev
                .get("fraction")
                .and_then(J::as_f64)
                .is_some_and(|f| f <= at);
            if kind == "death" || (kind == "health" && (crossed || frac)) {
                st.crossed = Some(ev.get("fraction").cloned().unwrap_or(J::Null));
            }
            if matches!(kind, "expired") {
                st.watch_status = "ended".into();
            } else if kind == "ended" {
                st.watch_status = "refused".into();
            } else if st.watch_status == "arming" {
                st.watch_status = "armed".into();
            }
            return;
        }
        let shield = self.shield();
        if let (Some(sh), Some(st)) = (shield, self.shield_st.as_mut()) {
            if self.shield_watch.as_deref() != Some(tag) {
                return;
            }
            let now = env.now();
            if kind == "hit" {
                st.hits += 1;
                let ty = ev.get("type").and_then(J::as_i64);
                if ty.is_some_and(|t| sh.except.contains(&t)) && st.state == "immune" {
                    st.open = true;
                    st.by = ev.get("attacker_xuid").cloned().unwrap_or(J::Null);
                    st.via = "hit";
                }
            } else if kind == "health"
                && sh.trigger_health
                && st.state == "immune"
                && now - st.t_immune >= sh.rearm_s
            {
                st.open = true;
                st.via = "health";
            }
        }
    }

    /// `raid_clones_wiped`: the clone squad wiped with a claimed death inside the window -> saved.
    pub(crate) fn clones_wiped(
        &mut self,
        env: &mut dyn RaidEnv,
        text: &str,
    ) -> Option<&'static str> {
        let c = self.clones()?;
        let ph = self.phase()?.clone();
        if text != c.slot {
            return None;
        }
        let st = self
            .clones_st
            .clone()
            .filter(|s| s.state == CState::Spawned)?;
        if !self.killed(env, text, None) {
            env.log("raid_clones", json!({"what": "not_slain", "phase": ph.id, "slot": text, "hint": "X649: 0 alive without a claimed unit death"}));
            return None;
        }
        let now = env.now();
        if let Some(x) = self.clones_st.as_mut() {
            x.state = CState::Saved;
            x.t = now;
        }
        env.log("raid_clones", json!({"what": "saved", "phase": ph.id, "attempt": st.attempt, "left_s": super::r1(st.deadline - now)}));
        self.members_cancel(env, "raid_clones");
        self.members_notice(env, &c.saved_title, &c.saved_sub, 4.0, false);
        Some("saved")
    }

    /// `_clones_wipe`
    fn clones_wipe(&mut self, env: &mut dyn RaidEnv, origin: &RMember, c: &Clones, st: &ClonesSt) {
        let ph = match self.phase() {
            Some(p) => p.clone(),
            None => return,
        };
        let members = env.members();
        let mut first = c.wipe_action.clone();
        if self.cfg.raid_netops {
            if let Some(w) = &c.netops_wipe {
                first = w.clone();
            }
        }
        env.log(
            "raid_clones",
            json!({"what": "wipe", "phase": ph.id, "attempt": st.attempt, "action": first, "fallback": c.wipe_fallback,
                   "members": members.len(), "restart_in_s": c.wipe_delay_s}),
        );
        self.members_notice(
            env,
            &c.wipe_title,
            &c.wipe_sub,
            c.wipe_delay_s,
            c.wipe_countdown,
        );
        for name in [first.as_str(), c.wipe_fallback.as_str()] {
            let ok = match name {
                "log" => true,
                "restart" => {
                    self.restart(env, origin, &ph, "clones", c.wipe_delay_s, "")
                        .get("ok")
                        == Some(&J::Bool(true))
                }
                "kill_then_restart" => {
                    if !self.netops_on() {
                        false
                    } else {
                        if let Some(t) = self.clones_st.as_ref().and_then(|s| s.watch.clone()) {
                            env.netops("netops_unwatch", json!({"tag": t}));
                        }
                        self.restart(
                            env,
                            origin,
                            &ph,
                            "clones:kill_then_restart",
                            c.wipe_delay_s,
                            "",
                        );
                        let mut sent = Vec::new();
                        for m in &members {
                            env.netops(
                                "netops_kill",
                                json!({"account_id": m.account, "character_id": m.character, "why": format!("raid {} clones", ph.id)}),
                            );
                            sent.push(m.account);
                        }
                        env.log("raid_netops", json!({"what": "wipe", "phase": ph.id, "attempt": st.attempt, "sent_accounts": sent}));
                        !sent.is_empty()
                    }
                }
                _ => {
                    env.log(
                        "raid_clones",
                        json!({"what": "wipe_action_missing", "phase": ph.id, "action": name}),
                    );
                    continue;
                }
            };
            if ok {
                env.log(
                    "raid_clones",
                    json!({"what": "wipe_action", "phase": ph.id, "action": name}),
                );
                return;
            }
        }
    }

    /// `raid_shield_tick` (raid_netops only).
    fn shield_tick(&mut self, env: &mut dyn RaidEnv) -> Option<&'static str> {
        if !self.cfg.raid_netops {
            return None;
        }
        let sh = self.shield()?;
        let ph = self.phase()?.clone();
        let now = env.now();
        let info = self.placement.map(|p| p.0);
        let done = self.done.contains(&ph.id);
        let host_id = env.host_id();
        let st = self.shield_st.clone();
        match st {
            Some(s) if done || info != Some(s.placement) => {
                self.shield_st = None;
                if self.netops_on() {
                    // the Python's `N.release(old["hold"])`: the Hold ends with a restore on every console it was applied on
                    env.netops(
                        "netops_release",
                        json!({"tag": Self::hold_tag(host_id, &ph.id), "restore": true}),
                    );
                    if let Some(w) = self.shield_watch.take() {
                        env.netops("netops_unwatch", json!({"tag": w}));
                    }
                }
                self.members_cancel(env, "raid_shield");
                env.log(
                    "raid_netops",
                    json!({"what": "shield_released", "phase": ph.id, "windows": s.windows, "hits": s.hits,
                           "why": if done { "boss slain" } else { "boss gone" }}),
                );
                Some("released")
            }
            None if info.is_some() && !done => {
                if !self.netops_on() {
                    env.log(
                        "raid_netops",
                        json!({"what": "shield_off", "phase": ph.id, "why": "the netops layer is off: Crota without a shield (today's form)"}),
                    );
                    self.shield_st = Some(ShieldSt {
                        state: "off",
                        placement: info.unwrap_or(0),
                        t: now,
                        windows: 0,
                        hits: 0,
                        open: false,
                        by: J::Null,
                        via: "",
                        until: 0.0,
                        t_immune: now,
                        immune: false,
                        holder: None,
                    });
                    return None;
                }
                let tag = format!("raid:shield:{}", ph.id);
                let thr: Vec<f64> = (1..20)
                    .rev()
                    .map(|x| (x as f64 / 20.0 * 100.0).round() / 100.0)
                    .collect();
                self.shield_watch = Some(tag.clone());
                env.netops(
                    "netops_watch",
                    json!({"host_id": host_id, "tag": tag, "squad": sh.slot, "bubble": self.boss_bubble(), "thresholds": thr,
                           "ttl_s": 3600, "hits": true, "hits_from": sh.hits_from}),
                );
                self.shield_st = Some(ShieldSt {
                    state: "immune",
                    placement: info.unwrap_or(0),
                    t: now,
                    windows: 0,
                    hits: 0,
                    open: false,
                    by: J::Null,
                    via: "",
                    until: 0.0,
                    t_immune: now,
                    immune: true,
                    holder: None,
                });
                self.shield_hold(env, &sh, true, true);
                env.log(
                    "raid_netops",
                    json!({"what": "shield_armed", "phase": ph.id, "slot": sh.slot, "watch": tag, "except_types": sh.except,
                           "window_s": sh.window_s}),
                );
                Some("armed")
            }
            Some(s) if s.state == "immune" && s.open => {
                if let Some(x) = self.shield_st.as_mut() {
                    x.open = false;
                    x.state = "exposed";
                    x.t = now;
                    x.until = now + sh.window_s;
                    x.windows += 1;
                }
                self.shield_hold(env, &sh, false, false);
                if sh.stagger {
                    env.netops(
                        "netops_set",
                        json!({"host_id": host_id, "tag": "raid:shield:stagger", "squad": sh.slot,
                                                    "targets": "holder", "stagger": true}),
                    );
                }
                env.log(
                    "raid_netops",
                    json!({"what": "shield_down", "phase": ph.id, "window": s.windows + 1, "by": s.by, "via": s.via, "window_s": sh.window_s}),
                );
                if sh.countdown {
                    for m in env.members() {
                        env.notice(
                            &m,
                            "raid_shield",
                            "",
                            "",
                            Some(sh.window_s),
                            sh.window_s,
                            Some("world"),
                        );
                    }
                }
                Some("exposed")
            }
            Some(s) if s.state == "exposed" && now >= s.until => {
                if let Some(x) = self.shield_st.as_mut() {
                    x.state = "immune";
                    x.t = now;
                    x.open = false;
                    x.t_immune = now;
                }
                self.shield_hold(env, &sh, true, false);
                env.log(
                    "raid_netops",
                    json!({"what": "shield_up", "phase": ph.id, "window": s.windows}),
                );
                Some("immune")
            }
            // the holder's moves, reconnects and refusals: the Hold itself re-sends (frontier-server netops_watch route_hold)
            _ => None,
        }
    }

    /// The shield Hold's tag: one per instance and phase (netops tags are process-wide; a repeated tag is the Hold's update).
    fn hold_tag(host_id: u64, phase: &str) -> String {
        format!("raid:shield:hold:{host_id:016X}:{phase}")
    }

    /// X7-4: the shield as ONE netops Hold (netops_x360 `hold` / `Hold.update`, as the Python's raid_shield_tick: `N.hold(W, squad,
    /// immune=True, targets, except)` at the placement, `h.update(immune=False / True)` at each window): the first call creates it,
    /// later ones update `immune`; the Hold keeps it applied on the holder (or every member) as consoles move and reconnect.
    fn shield_hold(&mut self, env: &mut dyn RaidEnv, sh: &Shield, immune: bool, first: bool) {
        let host_id = env.host_id();
        let holder = env.holder(self.boss_bubble()).map(|m| m.link);
        if let Some(x) = self.shield_st.as_mut() {
            x.immune = immune;
            x.holder = holder;
        }
        let tag = self
            .phase()
            .map(|p| Self::hold_tag(host_id, &p.id))
            .unwrap_or_default();
        let f = if first {
            json!({"host_id": host_id, "tag": tag, "squad": sh.slot, "bubble": self.boss_bubble(),
                   "targets": sh.targets, "immune": immune, "except": sh.except})
        } else {
            json!({"tag": tag, "immune": immune})
        };
        env.netops("netops_hold", f);
    }

    /// A member joined: with targets "all" the Hold is routed again (an update that changes nothing re-sends it to every member).
    pub fn joined(&mut self, env: &mut dyn RaidEnv) {
        if let (Some(sh), Some(st)) = (self.shield(), self.shield_st.clone()) {
            if self.netops_on()
                && sh.targets == "all"
                && (st.state == "immune" || st.state == "exposed")
            {
                self.shield_hold(env, &sh, st.immune, false);
            }
        }
    }

    pub(crate) fn members_notice(
        &mut self,
        env: &mut dyn RaidEnv,
        title: &str,
        sub: &str,
        secs: f64,
        countdown: bool,
    ) {
        if title.is_empty() && sub.is_empty() && !countdown {
            return;
        }
        for m in env.members() {
            env.notice(
                &m,
                "raid_clones",
                title,
                sub,
                countdown.then_some(secs),
                secs,
                Some("world"),
            );
            env.log("notice", json!({"title": title, "sub": sub, "countdown_s": if countdown { J::from(secs) } else { J::Null }}));
        }
    }

    pub(crate) fn members_cancel(&mut self, env: &mut dyn RaidEnv, nid: &str) {
        for m in env.members() {
            env.cancel(&m, nid);
            env.log("notice", json!({"what": "cancel", "id": nid}));
        }
    }

    /// RAID-DZ's restart side: the clones' attempt over (counting -> its countdown cancelled), the health watch ended, the shield
    /// released. -> whether the clones window was counting
    pub(crate) fn mechanics_reset(&mut self, env: &mut dyn RaidEnv) -> (bool, Option<u32>) {
        let now = env.now();
        let mut counting = false;
        if let Some(c) = self.clones_st.as_mut() {
            counting = c.state == CState::Spawned;
            if c.state != CState::Wiped {
                c.state = CState::Wiped;
                c.t = now;
            }
        }
        if counting {
            self.members_cancel(env, "raid_clones");
        }
        if let Some(t) = self.health_watch.take() {
            env.netops("netops_unwatch", json!({"tag": t}));
        }
        let mut windows = None;
        if let Some(s) = self.shield_st.as_mut() {
            if s.state != "restarting" {
                windows = Some(s.windows);
                s.state = "restarting";
                self.members_cancel(env, "raid_shield");
            }
        }
        (counting, windows)
    }
}
