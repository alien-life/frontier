//! Shader dyes (R184 / G2 / FR22-8: ws_shader_dyes, ws_dye_override, ws_dye_slots, ws_dye_shader_slots): the six dye pairs of each
//! worn gear entry in the family-0 gear block, as the character screen's own code computes them. Ported from worldserver
//! `_dye_options` and items.gear_dyes / dye_pairs_value.

use std::collections::BTreeMap;

use frontier_codec::Value;
use serde_json::{Map, Value as Json};

use crate::config::{int_of, WsConfig};
use crate::items::ItemOptions;

/// gear entry 0x8080183C +0xE: six {s8 channel, s16 dye index} (F615, F695).
pub const GEAR_DYE_PAIRS: u32 = 0xE;
pub const DYE_PAIR_COUNT: usize = 6;

#[derive(Debug, Clone, Default)]
pub struct DyeRecord {
    pub default: Vec<(i64, i64)>,
    pub locked: Vec<(i64, i64)>,
    pub cond: Vec<i64>,
}

/// items.OPTIONS["dyes"].
#[derive(Debug, Clone, Default)]
pub struct DyeOptions {
    pub shaders: BTreeMap<i64, Vec<(i64, i64)>>,
    pub armour: BTreeMap<i64, DyeRecord>,
    pub nodes: BTreeMap<i64, i64>,
    pub over: BTreeMap<String, Vec<(i64, i64)>>,
    pub slots: Vec<i64>,
    pub none: (i64, i64),
    pub shader_slots: Vec<i64>,
}

fn pairs(v: Option<&Json>) -> Vec<(i64, i64)> {
    v.and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|p| Some((int_of(p.get(0)?)?, int_of(p.get(1)?)?)))
                .collect()
        })
        .unwrap_or_default()
}

impl DyeOptions {
    /// worldserver `_dye_options`. `nodes` = the universe nodes the client is sent.
    pub fn from_config(
        cfg: &WsConfig,
        root: &std::path::Path,
        nodes: &[(i64, i64)],
    ) -> Option<DyeOptions> {
        let over = cfg.get("ws_dye_override").as_object().cloned();
        if !cfg.flag("ws_shader_dyes") && over.is_none() {
            return None;
        }
        let mut d = DyeOptions::default();
        if cfg.flag("ws_shader_dyes") {
            if let Some(p) = cfg
                .str("ws_shader_dyes_file")
                .filter(|s| !s.is_empty())
                .or(Some("server/shader_dyes.json"))
            {
                let path = crate::rules::resolve_path(root, p);
                if let Some(doc) = std::fs::read(path)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
                {
                    for (k, v) in doc
                        .get("shaders")
                        .and_then(Json::as_object)
                        .cloned()
                        .unwrap_or_default()
                    {
                        if let Ok(i) = k.parse::<i64>() {
                            d.shaders.insert(i, pairs(v.get("dyes")));
                        }
                    }
                    let mut recs: Vec<(String, Json)> = doc
                        .get("gear")
                        .and_then(Json::as_object)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                    recs.extend(
                        doc.get("armour")
                            .and_then(Json::as_object)
                            .cloned()
                            .unwrap_or_default(),
                    );
                    for (k, v) in recs {
                        if let Ok(i) = k.parse::<i64>() {
                            d.armour.insert(
                                i,
                                DyeRecord {
                                    default: pairs(v.get("default")),
                                    locked: pairs(v.get("locked")),
                                    cond: crate::nodes::int_list(v.get("cond")),
                                },
                            );
                        }
                    }
                }
            }
        }
        d.nodes = nodes.iter().copied().collect();
        for (k, v) in over.unwrap_or_default() {
            let mut p: Vec<(i64, i64)> = v
                .as_object()
                .map(|m| {
                    m.iter()
                        .filter_map(|(c, dye)| Some((c.parse().ok()?, int_of(dye)?)))
                        .collect()
                })
                .unwrap_or_default();
            p.sort();
            d.over.insert(k, p);
        }
        let list = |key: &str| -> Vec<i64> {
            match cfg.get(key).as_array().filter(|a| !a.is_empty()) {
                Some(a) => a.iter().filter_map(int_of).collect(),
                None => vec![1, 2, 3, 4, 5],
            }
        };
        d.slots = list("ws_dye_slots");
        d.shader_slots = list("ws_dye_shader_slots");
        let none = pairs(Some(&serde_json::json!([cfg.get("ws_dye_none")])));
        d.none = none.first().copied().unwrap_or((-1, -1));
        Some(d)
    }
}

/// items.gear_dyes: {equipment slot: [(channel, dye)]} for the worn entries of the dye slots.
pub fn gear_dyes(c: &Map<String, Json>, opts: &ItemOptions) -> BTreeMap<i64, Vec<(i64, i64)>> {
    let Some(d) = opts.dyes.as_deref() else {
        return BTreeMap::new();
    };
    let peer = crate::items::peer_equipped(c);
    let shader = peer
        .get(&13)
        .filter(|w| w.1 >= 0)
        .and_then(|w| d.shaders.get(&w.1));
    let mut out = BTreeMap::new();
    for slot in &d.slots {
        let Some(item) = peer.get(slot).filter(|i| i.1 >= 0) else {
            continue;
        };
        let shaded = d.shader_slots.contains(slot);
        let mut p: BTreeMap<i64, i64> = BTreeMap::new();
        if shaded {
            for (c_, dye) in shader.cloned().unwrap_or_default() {
                p.insert(c_, dye);
            }
        }
        if let Some(rec) = d.armour.get(&item.1) {
            if !rec.cond.is_empty() && !rec.cond.iter().all(|f| d.nodes.get(f) == Some(&2)) {
                for (c_, dye) in &rec.locked {
                    p.insert(*c_, *dye);
                }
            }
            for (c_, dye) in &rec.default {
                p.insert(*c_, *dye);
            }
        }
        let keys: Vec<String> = if shaded {
            vec!["*".into(), slot.to_string()]
        } else {
            vec![slot.to_string()]
        };
        for k in keys {
            for (c_, dye) in d.over.get(&k).cloned().unwrap_or_default() {
                p.insert(c_, dye);
            }
        }
        out.insert(*slot, p.into_iter().take(DYE_PAIR_COUNT).collect());
    }
    out
}

/// items.dye_pairs_value: six pairs, the unused ones `none`.
pub fn dye_pairs_value(p: &[(i64, i64)], none: (i64, i64)) -> Value {
    Value::st((0..DYE_PAIR_COUNT).map(|k| {
        let (c, d) = p.get(k).copied().unwrap_or(none);
        (
            (4 * k) as u32,
            Value::st([(0, Value::int(c)), (2, Value::int(d))]),
        )
    }))
}
