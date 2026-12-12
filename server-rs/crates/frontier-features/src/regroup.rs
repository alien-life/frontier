//! ST-6 the shared instance's regroup when its matchmaking host leaves (`activityhost.Engine._mm_regroup`, settings `ah_mm_regroup`
//! + `ah_mm_host`), with the two wrappers prod runs around it:
//!
//! * instance_fireteam_x360 `_install_regroup_filter` (PF2-4 `ah_mm_regroup_rows`: the rows where a regroup acts, "pvp" = the PvP
//!   rows; BEACON_FT-14: members the fireteam module chained in the last `regroup_skip_s` are left out; PF2-4: a leaver that left on
//!   purpose (kind 14) takes its fireteam's followers with it, they are left out too), its log note `fireteam_instance`
//!   (what = regroup_kept / regroup_filter);
//! * regroup_notice_x360 (RG-1, `xdr_regroup_notice`): when the regroup acted, every member still in the instance (the UNFILTERED
//!   remaining: the notice wrapper is the outer one, installed late) gets the world notice "regroup" with the countdown to the
//!   Lifetime 8; log note `regroup_notice`.
//!
//! What the Python did with `control.queue_character("chain")` goes out as world events, since the WorldServer owns the character:
//! the new matchmaking host (the lowest remaining member) gets `ContentEvent::Chain {activity, seconds: delay, noend: false, beat:
//! "mm_regroup"}` (its record now, the instance's Lifetime 8 after `delay` through chain_end); every other member gets the world event
//! "mm_regroup_record" {character_id, account_id, activity, after_s: delay + stagger, left_at_ms} - the Python's threading.Timer
//! `record_only` (`chain <X> noend orbit`, PF3: skipped when the character started an activity after the leave). That timer outlives
//! the instance (the Lifetime 8 empties it), so the WorldServer runs it (REQUEST X2).
//!
//! The fireteam facts the filter reads are X1's (instance_fireteam CHAINED, leader_of): they come in as commands
//! `regroup_chained [account_id]` (chained now) and `regroup_leader [account_id, leader_account_id]` (the member's fireteam leader;
//! no second argument = none).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use frontier_instance::{
    ContentEvent, Feature, InstanceApi, InstanceEvent, LeaveReason, LogNote, Millis, Notice,
    WorldEvent,
};
use serde_json::{json, Map, Value};

use crate::cosmo::custom_event;
use crate::json as js;

pub const NOTICE_ID: &str = "regroup";

/// regroup_notice_x360.DEFAULTS merged with `xdr_regroup_notice` (None while absent or not enabled).
#[derive(Clone, Debug, PartialEq)]
pub struct NoticeCfg {
    pub title: String,
    pub sub: String,
    pub titles: BTreeMap<String, (String, String)>,
    pub extra_ttl_s: f64,
}

impl NoticeCfg {
    pub fn from_settings(settings: &Map<String, Value>) -> Option<NoticeCfg> {
        let raw = settings.get("xdr_regroup_notice")?.as_object()?;
        if !js::truthy(raw.get("enabled")) {
            return None;
        }
        let text = |k: &str, d: &str| {
            raw.get(k)
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_else(|| d.to_string())
        };
        let mut titles = BTreeMap::new();
        titles.insert(
            "0".to_string(),
            (
                "THE TOWER IS REGROUPING".to_string(),
                "The Tower's host left. Back in the Tower in a moment.".to_string(),
            ),
        );
        if let Some(t) = raw.get("titles").filter(|v| !v.is_null()) {
            // `c.update(...)`: a given "titles" replaces the default dict whole
            titles.clear();
            for (row, pair) in t.as_object().into_iter().flatten() {
                if let Some([a, b]) = pair.as_array().map(Vec::as_slice) {
                    let s = |v: &Value| {
                        v.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| v.to_string())
                    };
                    titles.insert(row.clone(), (s(a), s(b)));
                }
            }
        }
        Some(NoticeCfg {
            title: text("title", "THE PATROL IS REGROUPING"),
            sub: text(
                "sub",
                "The patrol's host left. Back in the patrol in a moment.",
            ),
            titles,
            extra_ttl_s: raw
                .get("extra_ttl_s")
                .filter(|v| !v.is_null())
                .and_then(js::float)
                .unwrap_or(3.0),
        })
    }

    /// `words(c, row)`
    pub fn words(&self, row: i64) -> (String, String) {
        match self.titles.get(&row.to_string()) {
            Some((a, b)) => (a.clone(), b.clone()),
            None => (self.title.clone(), self.sub.clone()),
        }
    }
}

/// The regroup's settings (None = the regroup is off: `ah_mm_regroup` and `ah_mm_host` both truthy turn it on).
#[derive(Clone, Debug, PartialEq)]
pub struct RegroupCfg {
    pub delay: f64,
    pub stagger: f64,
    /// `ah_mm_regroup_rows` (None = every row)
    pub rows: Option<BTreeSet<i64>>,
    /// instance_fireteam `regroup_skip_s` (0 = off)
    pub skip_s: f64,
    /// instance_fireteam `regroup_skip_followers`
    pub skip_followers: bool,
    pub notice: Option<NoticeCfg>,
}

/// `activityhost._truthy`: True, a non-zero number, or "1" / "true" / "on" / "yes" (any case).
fn on(settings: &Map<String, Value>, k: &str) -> bool {
    match settings.get(k) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => {
            matches!(s.to_ascii_lowercase().as_str(), "1" | "true" | "on" | "yes")
        }
        _ => false,
    }
}

impl RegroupCfg {
    /// `pvp_rows`: the PvP activity rows ("pvp" in `ah_mm_regroup_rows`; ContentStore::pvp_rows)
    pub fn from_settings(
        settings: &Map<String, Value>,
        pvp_rows: Option<&BTreeSet<i64>>,
    ) -> Option<RegroupCfg> {
        if !(on(settings, "ah_mm_regroup") && on(settings, "ah_mm_host")) {
            return None;
        }
        let num = |k: &str, d: f64| settings.get(k).and_then(js::float).unwrap_or(d);
        let rows = settings
            .get("ah_mm_regroup_rows")
            .filter(|v| !v.is_null())
            .map(|raw| {
                let mut out = BTreeSet::new();
                for x in js::one_or_many(Some(raw)) {
                    if x.as_str()
                        .is_some_and(|s| s.trim().eq_ignore_ascii_case("pvp"))
                    {
                        out.extend(pvp_rows.into_iter().flatten().copied());
                    } else if let Some(i) = js::int(x) {
                        out.insert(i);
                    }
                }
                out
            });
        let ft = settings
            .get("xdr_instance_fireteam")
            .and_then(Value::as_object);
        Some(RegroupCfg {
            delay: num("ah_mm_regroup_delay", 15.0),
            stagger: num("ah_mm_regroup_stagger", 60.0),
            rows,
            skip_s: ft
                .and_then(|c| c.get("regroup_skip_s"))
                .filter(|v| !v.is_null())
                .and_then(js::float)
                .unwrap_or(120.0),
            skip_followers: ft
                .and_then(|c| c.get("regroup_skip_followers"))
                .map(|v| js::truthy(Some(v)))
                .unwrap_or(true),
            notice: NoticeCfg::from_settings(settings),
        })
    }
}

/// One remaining member as the regroup sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rem {
    pub index: u8,
    pub account_id: i64,
    pub character_id: i64,
}

/// What one leave does (pure: the Rust test compares it with the Python's trace).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// fireteam_instance lines: (what, fields)
    pub filter_logs: Vec<(&'static str, Value)>,
    /// the new matchmaking host's chain (record now, Lifetime 8 after delay)
    pub first: Option<Rem>,
    /// the others' record-only chains after delay + stagger
    pub later: Vec<Rem>,
    /// ah_mm_regroup skipped (no activity index)
    pub skipped: Option<String>,
    /// notice receivers (the unfiltered remaining), with (title, sub, countdown, ttl)
    pub notice: Option<(Vec<Rem>, String, String, f64, f64)>,
}

/// `_mm_regroup` under its two wrappers for one leave. `chained(account)` = BEACON_FT-14's recent chain; `leader(account)` =
/// leader_of (None = itself / unknown).
pub fn plan(
    cfg: &RegroupCfg,
    row: i64,
    leaver: Rem,
    reason: LeaveReason,
    remaining: &[Rem],
    chained: &dyn Fn(i64) -> bool,
    leader: &dyn Fn(i64) -> Option<i64>,
) -> Plan {
    let mut p = Plan::default();
    let mut live: Vec<Rem> = remaining.to_vec();
    live.sort_by_key(|m| m.index);
    let ids = |l: &[Rem]| json!(l.iter().map(|m| m.account_id).collect::<Vec<_>>());
    // the filter (inner wrapper)
    if let Some(rows) = &cfg.rows {
        if !rows.contains(&row) {
            if live.len() >= 2 && leaver.index < live[0].index {
                p.filter_logs.push((
                    "regroup_kept",
                    json!({"row": row, "rows": rows.iter().collect::<Vec<_>>(), "leaver": leaver.account_id, "remaining": ids(&live)}),
                ));
            }
            return p;
        }
    }
    let mut kept: Vec<Rem> = live.clone();
    let leaving: Vec<Rem> = kept
        .iter()
        .copied()
        .filter(|m| chained(m.account_id))
        .collect();
    if !leaving.is_empty() {
        kept.retain(|m| !leaving.contains(m));
        p.filter_logs.push((
            "regroup_filter",
            json!({"left_out": ids(&leaving), "remaining": ids(&kept)}),
        ));
    }
    if cfg.skip_followers && reason == LeaveReason::LeaveRequest {
        let followers: Vec<Rem> = kept
            .iter()
            .copied()
            .filter(|m| {
                m.account_id != leaver.account_id && leader(m.account_id) == Some(leaver.account_id)
            })
            .collect();
        if !followers.is_empty() {
            kept.retain(|m| !followers.contains(m));
            p.filter_logs.push((
                "regroup_filter",
                json!({"left_out": ids(&followers), "remaining": ids(&kept), "leader": leaver.account_id}),
            ));
        }
    }
    // _mm_regroup
    if kept.len() < 2 || leaver.index > kept[0].index {
        return p;
    }
    if row < 0 {
        p.skipped = Some("no activity index in the instance key".into());
        return p;
    }
    p.first = Some(kept[0]);
    p.later = kept[1..].to_vec();
    // the notice (outer wrapper): the regroup acted
    if let Some(n) = &cfg.notice {
        let (title, sub) = n.words(row);
        let to: Vec<Rem> = live
            .iter()
            .copied()
            .filter(|m| m.account_id != leaver.account_id)
            .collect();
        p.notice = Some((to, title, sub, cfg.delay, cfg.delay + n.extra_ttl_s));
    }
    p
}

pub struct Regroup {
    cfg: RegroupCfg,
    row: i64,
    chained_at: BTreeMap<i64, Millis>,
    leaders: BTreeMap<i64, i64>,
}

impl Regroup {
    pub fn new(cfg: RegroupCfg, row: i64) -> Regroup {
        Regroup {
            cfg,
            row,
            chained_at: BTreeMap::new(),
            leaders: BTreeMap::new(),
        }
    }

    fn fmt_g(x: f64) -> String {
        // Python "%g" for the delays the settings use (integers or short decimals)
        if x.fract() == 0.0 && x.abs() < 1e15 {
            format!("{}", x as i64)
        } else {
            format!("{x}")
        }
    }

    fn apply(&mut self, p: Plan, leaver: Rem, api: &mut InstanceApi<'_>) {
        for (what, f) in &p.filter_logs {
            let mut n = LogNote::new("fireteam_instance").s("what", *what);
            for k in ["left_out", "remaining", "rows"] {
                if let Some(v) = f.get(k).and_then(Value::as_array) {
                    n = n.l(
                        match k {
                            "left_out" => "left_out",
                            "remaining" => "remaining",
                            _ => "rows",
                        },
                        v.iter().filter_map(Value::as_i64).collect(),
                    );
                }
            }
            for k in ["leader", "leaver", "row"] {
                if let Some(v) = f.get(k).and_then(Value::as_i64) {
                    n = n.i(
                        match k {
                            "leader" => "leader",
                            "leaver" => "leaver",
                            _ => "row",
                        },
                        v,
                    );
                }
            }
            api.log(n);
        }
        if let Some(why) = p.skipped {
            api.log(LogNote::new("ah_mm_regroup").s("skipped", why));
            return;
        }
        let Some(first) = p.first else { return };
        let wall = api.view().wall_ms();
        let delay = self.cfg.delay;
        api.log(
            LogNote::new("ah_mm_regroup")
                .i("member_index", first.index as i64)
                .i("character_id", first.character_id)
                .i("activity", self.row)
                .s("args", format!("{} {}", self.row, Self::fmt_g(delay)))
                .s(
                    "why",
                    format!(
                        "the new matchmaking host: record now, Lifetime 8 (everyone leaves) in {} s",
                        Self::fmt_g(delay)
                    ),
                )
                .s("serial", format!("mm_regroup:{}:{}", first.index, wall)),
        );
        api.publish(WorldEvent::Content(ContentEvent::Chain {
            character_id: first.character_id,
            activity: self.row,
            seconds: delay as f32,
            noend: false,
            beat: "mm_regroup".into(),
        }));
        let after = delay + self.cfg.stagger;
        for m in &p.later {
            api.publish(custom_event(
                "mm_regroup_record",
                json!({"character_id": m.character_id, "account_id": m.account_id, "member_index": m.index,
                       "activity": self.row, "args": [self.row.to_string(), "noend", "orbit"], "after_s": after,
                       "left_at_ms": wall,
                       "why": format!("record only, in orbit, {} s after the leave", Self::fmt_g(after))}),
            ));
        }
        if let Some((to, title, sub, countdown, ttl)) = p.notice {
            let mut reached = Vec::new();
            for m in &to {
                api.publish(WorldEvent::notice(Notice {
                    account_id: m.account_id,
                    nid: NOTICE_ID.into(),
                    title: title.clone(),
                    sub: sub.clone(),
                    countdown_s: Some(countdown),
                    ttl_s: ttl,
                    cls: Some("world".into()),
                    cancel: false,
                }));
                reached.push(m.character_id);
            }
            api.log(
                LogNote::new("regroup_notice")
                    .b("shown", true)
                    .s("countdown_s", Self::fmt_g(countdown))
                    .l("reached", reached)
                    .i("leaver", leaver.character_id),
            );
        }
    }
}

/// The feature, when the settings turn the regroup on.
pub fn feature(
    settings: &Map<String, Value>,
    pvp_rows: Option<Arc<BTreeSet<i64>>>,
    activity_index: i32,
) -> Option<Regroup> {
    RegroupCfg::from_settings(settings, pvp_rows.as_deref())
        .map(|c| Regroup::new(c, activity_index as i64))
}

impl Feature for Regroup {
    fn name(&self) -> &'static str {
        "mm_regroup"
    }

    fn on_event(&mut self, ev: &InstanceEvent, api: &mut InstanceApi<'_>) {
        match ev {
            InstanceEvent::Command { name, args } if name == "regroup_chained" => {
                if let Some(a) = args.first().and_then(|s| js::int_text(s)) {
                    let now = api.now();
                    self.chained_at.insert(a, now);
                }
            }
            InstanceEvent::Command { name, args } if name == "regroup_leader" => {
                if let Some(a) = args.first().and_then(|s| js::int_text(s)) {
                    match args.get(1).and_then(|s| js::int_text(s)) {
                        Some(l) => self.leaders.insert(a, l),
                        None => self.leaders.remove(&a),
                    };
                }
            }
            InstanceEvent::MemberLeft {
                link,
                index,
                identity,
                reason,
                ..
            } => {
                let leaver = Rem {
                    index: *index,
                    account_id: identity.account_id,
                    character_id: identity.character_id,
                };
                let remaining: Vec<Rem> = api
                    .view()
                    .members()
                    .into_iter()
                    .filter(|m| m.link != *link)
                    .map(|m| Rem {
                        index: m.index,
                        account_id: m.identity.account_id,
                        character_id: m.identity.character_id,
                    })
                    .collect();
                if remaining.is_empty() {
                    return;
                }
                let now = api.now();
                let win = js::ms(self.cfg.skip_s);
                let chained_at = &self.chained_at;
                let chained = |a: i64| {
                    win > 0
                        && chained_at
                            .get(&a)
                            .is_some_and(|t| now.saturating_sub(*t) <= win)
                };
                let leaders = &self.leaders;
                let leader = |a: i64| leaders.get(&a).copied();
                let p = plan(
                    &self.cfg, self.row, leaver, *reason, &remaining, &chained, &leader,
                );
                self.apply(p, leaver, api);
            }
            _ => {}
        }
    }
}
