//! Game content on frontier-instance's Feature API (ARCHITECTURE.md section 9; owner V5): the mission script / beat
//! interpreter with the sandbox placements built on it ([`script`]), the Sense monitors ([`monitors`]), combat - kill credit,
//! squad rows, squad_kill / squad_wiped, respawns ([`combat`]), the extra rows - player sensors, `ah_rows`, armed triggers
//! ([`extra`]) - and the encounters ([`encounter`]). Reference: `destiny_re/server/sre_server/{activityhost,sandbox,monitors,
//! encounters,loot}.py`; mapping and parity in `server-rs/notes/NOTES_V5.md`.
//!
//! The factory the activity host calls once per instance: [`for_instance`]. Content (scripts, sandbox documents, rows files)
//! is loaded once into a [`ContentStore`] and shared as an `Arc` snapshot; nothing reads a file inside an instance.

use std::sync::Arc;

use frontier_instance::{Feature, InstanceView, LinkId, TimeOfDay};
use serde_json::{Map, Value};

pub mod bounty_post;
pub mod bus;
pub mod cave;
pub mod combat;
pub mod content;
pub mod cosmo;
pub mod crucible;
pub mod darkness;
pub mod daycycle;
pub mod defend;
pub mod defend_feature;
pub mod encounter;
pub mod extra;
pub mod ghost;
pub mod hooks;
pub mod incident;
pub mod infiltrate;
pub mod json;
pub mod m5_images;
pub mod monitors;
pub mod moon_loot;
pub mod nightfall;
pub mod portal_guard;
pub mod pvp;
pub mod pvp_engine;
pub mod pvp_rotation;
pub mod regroup;
pub mod rng;
pub mod rows;
pub mod sandbox;
pub mod script;
pub mod settings;
pub mod slots;
pub mod spire_gaze;
pub mod thralls;
pub mod vault_atheon;
pub mod vault_enc;
pub mod vault_spine;
pub mod vault_well;
pub mod walk_in;
pub mod wall;

pub use content::{ContentStore, SandboxDoc};
pub use settings::ContentSettings;
pub use slots::{SlotInfo, SlotList};

/// What the activity host knows about a new instance (agreed on the board with V2).
#[derive(Clone, Debug)]
pub struct FeatureCtx {
    /// the sandbox section key: the scenario's name, "<scenario>@<activity index>" or the variant's "sandbox"
    /// (`sandbox.section_key`)
    pub scenario: String,
    pub activity_index: i32,
    pub host_id: u64,
    /// the seed of the sandbox's random draws ("pick", groups)
    pub seed: u64,
    /// the activity host's composed settings (Python key names: ah_script_file, ah_sandbox_file, ah_beat_delay, ...)
    pub settings: Arc<Map<String, Value>>,
    /// the scenario's sensor slots (base dump + per-bubble files)
    pub slots: Arc<SlotList>,
    pub content: Arc<ContentStore>,
}

/// What every content feature of one instance reads (immutable after creation).
#[derive(Debug)]
pub struct Shared {
    pub settings: ContentSettings,
    pub slots: Arc<SlotList>,
    pub sandbox: Option<Arc<SandboxDoc>>,
    pub words: Arc<incident::Words>,
    pub scenario: String,
    pub activity_index: i32,
    pub host_id: u64,
    pub seed: u64,
    pub rows_file: Option<Arc<Vec<Value>>>,
    /// content the settings name that is not loaded (path, why) - logged once by the script feature
    pub problems: Vec<(String, String)>,
    /// `xdr_cosmo` (cosmo_roam_x360), when set
    pub cosmo: Option<Arc<cosmo::CosmoCfg>>,
    /// pvp_match_x360 piece 1: the team faction base when `xdr_pvp_match` applies to this activity row
    pub pvp_base: Option<i64>,
    /// squads whose falls roll no loot (cosmo_roam SP7: actor-form bosses roll at their actor's death flag)
    pub loot_held: std::collections::BTreeSet<frontier_instance::SlotKey>,
    /// m5_objectives: this scenario's objective images (X5-5) and xdr_m5_marker_kind
    pub m5_images: Option<Arc<Value>>,
    pub m5_kind: Option<Value>,
    /// `xdr_vault_v3` (vault_atheon_x360): the labyrinth / atheon encounter types and the EC9 clears
    pub vault_v3: Option<Map<String, Value>>,
    /// `xdr_vault_well.start_phase` (a test / skip switch of vault_well_x360)
    pub well_start_phase: Option<String>,
    /// vault_spine_x360 is installed (xdr_vault / xdr_vault_checkpoints): the script's only_in_bubble guard
    pub vault_spine_on: bool,
}

impl Shared {
    pub fn new(ctx: &FeatureCtx) -> Shared {
        let mut settings = ContentSettings::from_map(&ctx.settings);
        let mut problems = Vec::new();
        let mut get = |p: &Option<String>| -> Option<String> {
            let p = p.clone()?;
            if let Some(why) = ctx.content.problems.get(&p) {
                problems.push((p.clone(), why.clone()));
            }
            Some(p)
        };
        let sandbox_path = get(&settings.sandbox_file);
        let rows_path = get(&settings.rows_file);
        let words_path = get(&settings.incidents_file);
        let sandbox = sandbox_path.as_deref().and_then(|p| ctx.content.sandbox(p));
        if sandbox.is_none() {
            if let Some(p) = &sandbox_path {
                if !problems.iter().any(|(q, _)| q == p) {
                    problems.push((p.clone(), "not loaded in the content store".into()));
                }
            }
        }
        // LAIR-4: activityhost._cfg laid sandbox.ah_overrides over the scenario's settings; the section's trigger arming
        // (cosmo_portal_1 bubbles 2 / 19 / 20 / 21, cosmo_portal_2, venus_raid_1) replaces ah_arm_triggers here, its time of
        // day goes to the instance's config through `sandbox_overrides` (frontier-host)
        if let Some(arm) = sandbox
            .as_deref()
            .and_then(|d| sandbox::ah_overrides(&d.doc, &ctx.scenario).1)
        {
            settings.arm_triggers = arm;
        }
        let cosmo = cosmo::CosmoCfg::from_settings(&ctx.settings).map(Arc::new);
        let pvp_base = pvp::config(&ctx.settings).and_then(|(base, rows)| {
            let set = ctx.content.pvp_rows();
            pvp::applies(&rows, set.as_deref(), ctx.activity_index as i64).then_some(base)
        });
        let m5_images = m5_images::enabled(&ctx.settings)
            .then(|| match m5_images::single_file(&ctx.settings) {
                Some(p) => ctx.content.json(&p),
                None => ctx
                    .content
                    .json(&m5_images::store_key(m5_images::dir_name(&ctx.scenario))),
            })
            .flatten();
        Shared {
            m5_images,
            m5_kind: ctx.settings.get("xdr_m5_marker_kind").cloned(),
            vault_v3: ctx
                .settings
                .get("xdr_vault_v3")
                .and_then(Value::as_object)
                .cloned(),
            vault_spine_on: vault_spine::enabled(&ctx.settings),
            well_start_phase: ctx
                .settings
                .get("xdr_vault_well")
                .and_then(|c| c.get("start_phase"))
                .and_then(Value::as_str)
                .map(str::to_string),
            pvp_base,
            loot_held: cosmo.as_ref().map(|c| c.loot_held()).unwrap_or_default(),
            cosmo,
            sandbox,
            words: words_path
                .as_deref()
                .and_then(|p| ctx.content.words(p))
                .unwrap_or_default(),
            rows_file: rows_path.as_deref().and_then(|p| ctx.content.rows_file(p)),
            settings,
            slots: ctx.slots.clone(),
            scenario: ctx.scenario.clone(),
            activity_index: ctx.activity_index,
            host_id: ctx.host_id,
            seed: ctx.seed,
            problems,
        }
    }

    /// `_facts` for one member (`link`) and bubble, without "time".
    pub fn base_facts(
        &self,
        view: &InstanceView<'_>,
        link: Option<LinkId>,
        bubble: Option<u8>,
    ) -> rows::Facts {
        let mut f = rows::Facts::default();
        if let Some(m) = link.and_then(|l| view.member(l)) {
            let id = m.identity;
            f.set("player_id", id.character_id);
            f.set("character_id", id.character_id);
            f.set("account_id", id.account_id);
            f.set("identity_8", i64::from_be_bytes(id.second));
            f.set("machine_id", i64::from_be_bytes(id.machine.0));
            f.set("member_index", m.index as i64);
        }
        f.set("bubble", bubble.map_or(-1, i64::from));
        f.set("epoch", view.config().epoch as i64);
        f.set("host_id", view.host_id() as i64);
        f.set("activity_index", self.activity_index as i64);
        if let Some(b) = self.pvp_base {
            f.set(pvp::FACT, b);
        }
        f
    }
}

/// `sandbox.ah_overrides` of this launch (activityhost._cfg, when ah_sandbox_file is set): the time of day and the trigger arming
/// the sandbox document sets for the section `ctx.scenario`, each None where it sets none. The host gives the time of day to the
/// instance's config (`ah_time_of_day`); [`Shared::new`] applies the arming (`ah_arm_triggers`) itself.
pub fn sandbox_overrides(ctx: &FeatureCtx) -> (Option<TimeOfDay>, Option<Value>) {
    content::sandbox_key(&ctx.settings)
        .and_then(|k| ctx.content.sandbox(&k))
        .map_or((None, None), |d| {
            sandbox::ah_overrides(&d.doc, &ctx.scenario)
        })
}

/// The content features of one instance, in dispatch order: combat (squad rows first, as `_squad_changes` ran before
/// `_sense_changes`), monitors, extra rows (their snapshot rows lie under the script's), encounters, the script, and the day
/// cycle when the settings turn it on.
pub fn for_instance(ctx: &FeatureCtx) -> Vec<Box<dyn Feature>> {
    let sh = Arc::new(Shared::new(ctx));
    let mut beats: Vec<Arc<script::Beat>> = sh
        .settings
        .script
        .iter()
        .filter(|b| b.get("name").and_then(Value::as_str).is_some())
        .map(|b| Arc::new(script::Beat::from_json(b)))
        .collect();
    let mut problems = sh.problems.clone();
    if let Some(p) = &sh.settings.script_file {
        match ctx.content.script(p) {
            Some(list) => beats.extend(list.iter().cloned()),
            None => {
                if !problems.iter().any(|(q, _)| q == p) {
                    let why = ctx
                        .content
                        .problems
                        .get(p)
                        .cloned()
                        .unwrap_or_else(|| "not loaded in the content store".into());
                    problems.push((p.clone(), why));
                }
            }
        }
    }
    let sh = if problems.len() != sh.problems.len() {
        let mut s = Shared::new(ctx);
        s.problems = problems;
        Arc::new(s)
    } else {
        sh
    };
    let day = daycycle::DayCycle::from_settings(&ctx.settings, &ctx.scenario);
    let sh = match &day {
        Err(e) => {
            let mut s = Shared::new(ctx);
            s.problems = sh.problems.clone();
            s.problems.push(("xdr_cosmo.day_cycle".into(), e.clone()));
            Arc::new(s)
        }
        Ok(_) => sh,
    };
    let mut rng = rng::Rng::new(ctx.seed ^ 0x5A4D_B0C5);
    let (mut sandbox_beats, placed) = script::compile_sandbox(&sh, &mut rng);
    // cosmo_defend's `_sandbox_file_beats` wrapper: the scenario's own pe_* beats are off while the event runs here
    let defend = defend_feature::defend_configs(&ctx.settings, &ctx.scenario);
    for (_, c) in &defend {
        sandbox_beats.retain(|b| !defend_feature::beat_disabled(c, &b.name));
    }
    beats.extend(sandbox_beats);
    let cosmo_cfg = sh.cosmo.clone();
    let cosmo_sh = sh.clone();
    let mut out: Vec<Box<dyn Feature>> = vec![
        Box::new(combat::Combat::new(sh.clone())),
        Box::new(monitors::Monitors::new(sh.slots.clone())),
        Box::new(extra::ExtraRows::new(sh.clone())),
        Box::new(encounter::Encounters::new(sh.clone())),
        Box::new(script::Script::new(sh, beats, placed)),
    ];
    if let Ok(Some(d)) = day {
        out.push(Box::new(d));
    }
    if let Some(f) = infiltrate::feature(cosmo_sh.clone(), &ctx.settings, &ctx.scenario, &|p| {
        ctx.content.json(p)
    }) {
        out.push(Box::new(f));
    }
    if let Some(p) = darkness::file_path(&ctx.settings) {
        if let Some(f) = darkness::DarknessFeature::from_ctx(
            cosmo_sh.clone(),
            &ctx.settings,
            ctx.content.json(&p),
        ) {
            out.push(Box::new(f));
        }
    }
    if let Some(doc) = ghost::data_path(&ctx.settings).and_then(|p| ctx.content.json(&p)) {
        out.push(Box::new(ghost::GhostLight::new(
            doc,
            ctx.scenario.clone(),
            &ctx.settings,
        )));
    }
    if let Some(p) = thralls::part_for(&ctx.settings, &ctx.scenario, ctx.activity_index as i64) {
        out.push(Box::new(thralls::Thralls::new(cosmo_sh.clone(), p)));
    }
    let stream = cave::Stream::from_settings(&ctx.settings, &ctx.scenario);
    if !defend.is_empty() || stream.is_some() {
        out.push(Box::new(defend_feature::DefendFeature::new(
            cosmo_sh.clone(),
            defend,
            stream,
        )));
    }
    if let Some(c) = cosmo_cfg.filter(|c| c.has("boss_events") || c.has("gold_chests")) {
        out.push(Box::new(cosmo::CosmoRoam::new(cosmo_sh.clone(), c)));
    }
    // X5: activityhost._mm_regroup (ah_mm_regroup_rows) + the regroup notice
    if let Some(f) = regroup::feature(&ctx.settings, ctx.content.pvp_rows(), ctx.activity_index) {
        out.push(Box::new(f));
    }
    // X5: wall_x360's completion (only in the Wall's own section, act_cosmo_m0_highway@wall)
    if let Some(f) = wall::feature(&ctx.settings, &ctx.scenario) {
        out.push(Box::new(f));
    }
    // X5: moon_loot_x360's instance half (nodes, chests, golden chests, elite kills)
    if let Some((d, e)) = moon_loot::paths(&ctx.settings) {
        if let Some(f) = moon_loot::feature(
            &ctx.settings,
            &ctx.scenario,
            ctx.content.json(&d),
            ctx.content.json(&e),
            ctx.seed,
        ) {
            out.push(Box::new(f));
        }
    }
    // X5: nightfall_loot_x360's instance half (the completion event)
    if let Some(f) = nightfall::feature(&ctx.settings, ctx.activity_index, &ctx.scenario) {
        out.push(Box::new(f));
    }
    // X5: vault_spine_x360 (the raid's checkpoint ledger: record / restore)
    if let Some(f) = vault_spine::feature(&ctx.settings, &ctx.scenario) {
        out.push(Box::new(f));
    }
    // LAST: pvp_match_x360's gametype engine was the outermost Engine wrapper in the Python
    let ratings = crucible::P8::ratings_path(&ctx.settings).and_then(|p| ctx.content.json(&p));
    if let Some(f) = pvp_engine::feature(cosmo_sh, &ctx.settings, ratings) {
        out.push(Box::new(f));
    }
    out
}
