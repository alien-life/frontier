//! What the server knows of item content (items.py `Catalog`): the level curve now; buckets, equipment slots and single
//! items as the inventory work needs them. Built once per settings (an immutable snapshot).

use std::collections::BTreeMap;

use serde_json::Value as Json;

use crate::config::{int_of, WsConfig};

/// items.BUILTIN_XP_PROGRESSION / _STEPS (progression 109's own steps in the 1.00 content, read live in H28b).
pub const BUILTIN_XP_PROGRESSION: i64 = 109;
pub const BUILTIN_XP_STEPS: [i64; 20] = [
    0, 900, 4000, 7000, 9000, 10000, 11000, 12000, 13000, 14000, 15000, 15000, 15000, 15000, 15000,
    30000, 30000, 30000, 30000, 30000,
];
pub const BUILTIN_LEVEL_PROGRESSION: i64 = 108;
pub const BUILTIN_LEVEL_STEP: i64 = 100000;

/// items.BUILTIN_BUCKETS: bucket -> (first slot, count, scope 0 character / 1 account).
pub const BUILTIN_BUCKETS: [(i64, (i64, i64, i64)); 30] = [
    (5, (0, 15, 0)),
    (1, (15, 15, 0)),
    (6, (30, 3, 0)),
    (7, (33, 10, 0)),
    (8, (43, 10, 0)),
    (9, (53, 10, 0)),
    (10, (63, 10, 0)),
    (11, (73, 10, 0)),
    (2, (83, 10, 0)),
    (3, (93, 10, 0)),
    (4, (103, 10, 0)),
    (12, (113, 10, 0)),
    (15, (123, 10, 0)),
    (13, (133, 10, 0)),
    (14, (143, 10, 0)),
    (17, (153, 5, 0)),
    (18, (158, 1, 0)),
    (16, (159, 20, 0)),
    (20, (179, 20, 0)),
    (19, (199, 1, 0)),
    (25, (200, 10, 0)),
    (27, (210, 10, 0)),
    (26, (220, 5, 0)),
    (29, (225, 1, 0)),
    (30, (226, 1, 0)),
    (21, (0, 20, 1)),
    (22, (20, 20, 1)),
    (23, (40, 20, 1)),
    (24, (60, 20, 1)),
    (28, (80, 1, 1)),
];

/// items.BUILTIN_EQUIP_BUCKET: equipment slot -> bucket.
pub const BUILTIN_EQUIP_BUCKET: [(i64, i64); 14] = [
    (0, 6),
    (1, 7),
    (2, 8),
    (3, 9),
    (4, 10),
    (5, 11),
    (6, 2),
    (7, 3),
    (8, 4),
    (9, 12),
    (10, 13),
    (11, 14),
    (12, 25),
    (13, 27),
];

#[derive(Clone, Debug)]
pub struct Catalog {
    pub buckets: BTreeMap<i64, (i64, i64, i64)>,
    pub equip_bucket: BTreeMap<i64, i64>,
    /// item definition index -> what is known (items.py's dicts: bucket, equip_slot, instanced, pattern, tier, name, ...)
    pub items: BTreeMap<i64, Json>,
    pub level_progression: i64,
    pub level_step: i64,
    pub xp_progression: i64,
    pub xp_steps: Vec<i64>,
    pub xp_repeat: bool,
    pub source: String,
    /// public perk hash -> 1.00 perk index (ws_perk_index_file; R116)
    pub perk_index: BTreeMap<i64, i64>,
    /// 1.00 talent-grid row -> grid (talent_grids.json rows: nodes by index)
    pub grids: BTreeMap<i64, Json>,
    /// talent-grid hash -> 1.00 row (row_hashes, F514)
    pub grid_rows: BTreeMap<i64, i64>,
    /// XeniaDestiny G3: grid_info, progressions, weapon_builds of talent_grids.json
    pub grid_info: BTreeMap<i64, Json>,
    pub grid_progressions: BTreeMap<i64, Json>,
    pub weapon_builds: BTreeMap<i64, Json>,
    /// game/weapon_grids.json: row -> grid entry; item index -> 1.00 row
    pub weapon_grids: BTreeMap<i64, Json>,
    pub item_grid_rows: BTreeMap<i64, i64>,
    /// research's item table row of an index (research_item)
    pub research: BTreeMap<i64, Json>,
}

impl Default for Catalog {
    fn default() -> Self {
        Catalog {
            buckets: BUILTIN_BUCKETS.iter().copied().collect(),
            equip_bucket: BUILTIN_EQUIP_BUCKET.iter().copied().collect(),
            items: BTreeMap::new(),
            level_progression: BUILTIN_LEVEL_PROGRESSION,
            level_step: BUILTIN_LEVEL_STEP,
            xp_progression: BUILTIN_XP_PROGRESSION,
            xp_steps: BUILTIN_XP_STEPS.to_vec(),
            xp_repeat: false,
            source: "built-in tables (read live in runs H23 / H23b, game/ITEMS.md section 7)"
                .into(),
            perk_index: BTreeMap::new(),
            grids: BTreeMap::new(),
            grid_rows: BTreeMap::new(),
            grid_info: BTreeMap::new(),
            grid_progressions: BTreeMap::new(),
            weapon_builds: BTreeMap::new(),
            weapon_grids: BTreeMap::new(),
            item_grid_rows: BTreeMap::new(),
            research: BTreeMap::new(),
        }
    }
}

/// An own level curve (ws_xp_curve_file): its steps, and whether the client's progression values must be mapped onto
/// the content's curve (items.OPTIONS["xp_curve"] differs from CLIENT_XP_STEPS).
#[derive(Clone, Debug, PartialEq)]
pub struct XpCurve {
    pub steps: Vec<i64>,
    pub repeat: bool,
    pub progression: i64,
    pub mirrors: Vec<i64>,
    pub mapped: bool,
}

impl Catalog {
    /// worldserver `_catalog` for the level part: ws_level_progression (an int names the progression), ws_level_steps
    /// or the curve file's steps.
    pub fn for_config(cfg: &WsConfig, curve: Option<&XpCurve>) -> Catalog {
        let mut cat = Catalog::default();
        let index = cfg.get("ws_level_progression");
        if let Some(i) = index.as_i64() {
            cat.xp_progression = i;
        }
        let steps: Option<(Vec<i64>, bool)> = match curve {
            Some(c) => Some((c.steps.clone(), c.repeat)),
            None => cfg
                .get("ws_level_steps")
                .as_array()
                .filter(|a| !a.is_empty())
                .map(|a| {
                    (
                        a.iter().filter_map(int_of).collect(),
                        cfg.flag("ws_level_repeat"),
                    )
                }),
        };
        if let Some((s, r)) = steps {
            cat.xp_steps = s;
            cat.xp_repeat = r;
        }
        cat
    }

    pub fn item(&self, index: i64) -> Option<&Json> {
        self.items.get(&index)
    }

    /// A member of what is known of an item (Python `catalog.item(index).get(key)`).
    pub fn item_get(&self, index: i64, key: &str) -> Option<&Json> {
        self.items
            .get(&index)
            .and_then(|i| i.get(key))
            .filter(|v| !v.is_null())
    }

    /// Catalog.level: every step the value covers adds a level (the client's own arithmetic, sub_B599A0).
    pub fn level(&self, xp: i64) -> i64 {
        let (mut level, mut left) = (0i64, xp);
        let mut steps: std::collections::VecDeque<i64> = self.xp_steps.iter().copied().collect();
        let last = self.xp_steps.last().copied().unwrap_or(0);
        while !steps.is_empty() || self.xp_repeat {
            let step = steps.pop_front().unwrap_or(last);
            if left < step || (steps.is_empty() && self.xp_repeat && step <= 0) {
                break;
            }
            left -= step;
            level += 1;
            if steps.is_empty() && !self.xp_repeat {
                break;
            }
        }
        level
    }

    /// Catalog.level_fraction: how far into its level, 0..1.
    pub fn level_fraction(&self, xp: i64) -> f64 {
        let mut left = xp;
        let mut steps: std::collections::VecDeque<i64> = self.xp_steps.iter().copied().collect();
        let last = self.xp_steps.last().copied().unwrap_or(0);
        while !steps.is_empty() || self.xp_repeat {
            let step = steps.pop_front().unwrap_or(last);
            if step <= 0 {
                if steps.is_empty() && self.xp_repeat {
                    return 1.0; // (an endless run of zero steps; the Python would loop for ever)
                }
                continue;
            }
            if left < step {
                return (left as f64 / step as f64).clamp(0.0, 1.0);
            }
            left -= step;
            if steps.is_empty() && !self.xp_repeat {
                return 1.0;
            }
        }
        1.0
    }

    pub fn xp_for_level(&self, level: i64) -> i64 {
        self.xp_steps.iter().take(level.max(0) as usize).sum()
    }
}

/// items._curve_point: (level, fraction) of a value on a step table.
pub fn curve_point(steps: &[i64], repeat: bool, xp: i64) -> (i64, f64) {
    let (mut level, mut left) = (0i64, xp);
    let mut seq: std::collections::VecDeque<i64> = steps.iter().copied().collect();
    let last = steps.last().copied().unwrap_or(0);
    let mut guard = 0u32;
    while !seq.is_empty() || repeat {
        guard += 1;
        if guard > 1_000_000 {
            break;
        }
        let step = seq.pop_front().unwrap_or(last);
        if step <= 0 {
            level += 1;
            continue;
        }
        if left < step {
            return (level, left as f64 / step as f64);
        }
        left -= step;
        level += 1;
        if seq.is_empty() && !repeat {
            return (level, 1.0);
        }
    }
    (level, 1.0)
}

/// items.client_xp_value: a value on the server's own curve -> the value of 109 / 110 that puts the client at the same
/// level and fraction on the content's curve.
pub fn client_xp_value(curve: Option<&XpCurve>, value: i64) -> i64 {
    let Some(c) = curve.filter(|c| c.mapped) else {
        return value;
    };
    let (level, frac) = curve_point(&c.steps, c.repeat, value);
    let steps = &BUILTIN_XP_STEPS;
    if level as usize >= steps.len() {
        return steps.iter().sum();
    }
    let base: i64 = steps[..level as usize].iter().sum();
    (base as f64 + frac * steps[level as usize] as f64) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_levels() {
        let c = Catalog::default();
        assert_eq!(c.level(0), 1);
        assert_eq!(c.level_fraction(0), 0.0);
        assert_eq!(c.level(900), 2);
        assert_eq!(c.level(899), 1);
        assert_eq!(c.level(10_000_000), 20);
        assert_eq!(c.level_fraction(10_000_000), 1.0);
        assert_eq!(c.xp_for_level(2), 900);
        assert_eq!(c.buckets.len(), 30);
    }
}
