//! Item and character stats as the client works them out (XeniaDestiny G6, ws_stat_totals "client"): server/stat_tables.json
//! (the item definitions' stat keys, the stat curves, the talent grids' stat records) and the client's single-precision
//! arithmetic (sub_B60770, sub_F09738, sub_B646B0), ported from destiny_re/server/sre_server/items.py (stat_tables, _f32,
//! _trunc, _curve, _stat_value, _roll, grid_steps_active, item_stat_values, instance_grid_state, _character_stats).

use std::collections::BTreeMap;

use serde_json::{Map, Value as Json};

use crate::config::int_of;
use crate::items::{self, ItemOptions};

/// items._f32: rounded to single precision (the client's fadds / fmuls / frsp).
pub fn f32r(v: f64) -> f64 {
    if v.is_nan() || v.is_infinite() {
        return v;
    }
    (v as f32) as f64
}

/// items._trunc: fctiwz, toward zero, saturated to s32.
pub fn trunc(v: f64) -> i64 {
    if v.is_nan() || v >= 2147483647.0 {
        return 2147483647;
    }
    if v <= -2147483648.0 {
        return -2147483648;
    }
    v.trunc() as i64
}

fn num(v: &Json) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// items._curve: piecewise linear over [x, y] points, clamped to the first and the last point.
pub fn curve(points: &[Json], x: f64) -> f64 {
    let pts: Vec<(f64, f64)> = points
        .iter()
        .filter_map(|p| Some((num(p.get(0)?), num(p.get(1)?))))
        .collect();
    if pts.is_empty() {
        return 0.0;
    }
    let x0 = f32r(pts[0].0);
    let xn = f32r(pts[pts.len() - 1].0);
    let mut x = if x >= x0 { x } else { x0 };
    if x - xn >= 0.0 {
        x = xn;
    }
    if x.partial_cmp(&x0) != Some(std::cmp::Ordering::Greater) {
        return f32r(pts[0].1);
    }
    if x.partial_cmp(&xn) != Some(std::cmp::Ordering::Less) {
        return f32r(pts[pts.len() - 1].1);
    }
    let mut out = 0.0;
    for w in pts.windows(2) {
        let ((xa, ya), (xb, yb)) = (w[0], w[1]);
        let (fa, fb) = (f32r(xa), f32r(xb));
        if x < fa || x >= fb {
            continue;
        }
        let t = f32r(f32r(x - fa) / f32r(xb - xa));
        let (ya, yb) = (f32r(ya), f32r(yb));
        out = f32r(f32r(yb - ya) * t + ya);
    }
    out
}

/// items._stat_value (sub_B60770): one stat entry's contribution.
#[allow(clippy::too_many_arguments)]
pub fn stat_value(
    t: &Json,
    stat: i64,
    key: Option<i64>,
    q: i64,
    scale: i64,
    base: f64,
    f: f64,
    x18: i64,
) -> i64 {
    if base != 0.0 {
        return trunc(f32r(f32r(base) * f));
    }
    let row = t.get("stats").and_then(|s| s.get(stat.to_string()));
    let Some(b) = row
        .and_then(|r| r.get("b"))
        .and_then(Json::as_array)
        .filter(|b| !b.is_empty())
    else {
        return 0;
    };
    let a = row
        .and_then(|r| r.get("a"))
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let x = f32r((q + scale) as f64);
    let v = curve(b, f32r(curve(&a, x) + f32r(x18 as f64)));
    let weights: Vec<(i64, f64)> = row
        .and_then(|r| r.get("weights"))
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|w| Some((int_of(w.get(0)?)?, num(w.get(1)?))))
                .collect()
        })
        .unwrap_or_default();
    let w = match key {
        None => {
            if weights.is_empty() {
                1.0
            } else {
                0.0
            }
        }
        Some(key) => {
            let mut total = 0.0;
            let mut found = None;
            for (k, wv) in &weights {
                total = f32r(total + wv);
                if *k == key {
                    found = Some(*wv);
                }
            }
            if weights.is_empty() || total == 0.0 {
                1.0
            } else {
                found.map_or(0.0, |fv| f32r(fv / total))
            }
        }
    };
    trunc(f32r(f32r(v * w) * f))
}

/// items._roll (sub_B646B0): min + (max - min) * seed / 255.
pub fn roll(lo: f64, hi: f64, seed: i64) -> f64 {
    let lo = f32r(lo);
    let t = f32r(seed as f64 * f32r(1.0 / 255.0));
    f32r(f32r(f32r(hi) - lo) * t + lo)
}

/// One active step: (grid level, stat records [value, lo, hi, stat, seed index]).
pub type Step = (i64, Vec<[f64; 5]>);

fn step_of(v: &Json) -> Step {
    let level = v.get(0).and_then(int_of).unwrap_or(0);
    let recs = v
        .get(1)
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .map(|r| {
                    let g = |i: usize| r.get(i).map_or(0.0, num);
                    [g(0), g(1), g(2), g(3), g(4)]
                })
                .collect()
        })
        .unwrap_or_default();
    (level, recs)
}

/// items.grid_steps_active: the steps of grid `row` the client counts for node states `states` (a random node: seed mod
/// steps, or state - 1 for seed index -1; else the first `state` steps).
pub fn grid_steps_active(
    t: &Json,
    row: Option<i64>,
    states: &BTreeMap<i64, i64>,
    seeds: Option<&[i64]>,
) -> Vec<Step> {
    let Some(nodes) = row.and_then(|r| t.get("grids").and_then(|g| g.get(r.to_string()))) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (n, st) in states {
        let Some(nd) = nodes.get(n.to_string()) else {
            continue;
        };
        if *st <= 0 {
            continue;
        }
        let steps: Vec<Json> = nd
            .get("steps")
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default();
        if nd.get("random").is_some_and(crate::config::truthy) {
            let seed_idx = nd.get("seed").and_then(int_of).unwrap_or(-1);
            let k = if seed_idx >= 0 {
                let b = seeds
                    .and_then(|s| s.get(seed_idx as usize))
                    .copied()
                    .unwrap_or(0);
                if steps.is_empty() {
                    -1
                } else {
                    b.rem_euclid(steps.len() as i64)
                }
            } else {
                st - 1
            };
            if k >= 0 && (k as usize) < steps.len() {
                out.push(step_of(&steps[k as usize]));
            }
        } else {
            out.extend(steps.iter().take(*st as usize).map(step_of));
        }
    }
    out
}

/// items.instance_grid_state through fr2 raid_light (the hidden Light node at state 0 for a piece whose Light is off).
pub fn instance_grid_state(
    s: &Map<String, Json>,
    iid: u64,
    index: i64,
    opts: &ItemOptions,
) -> (Option<i64>, BTreeMap<i64, i64>) {
    let (row, mut flags) = core_instance_grid_state(s, iid, index, opts);
    crate::econ::fr2::light_grid_state(s, iid, index, &mut flags, opts);
    (row, flags)
}

/// items.instance_grid_state: (row, {node: state}) as item_values sends them (+0x20, +0x22).
pub fn core_instance_grid_state(
    s: &Map<String, Json>,
    iid: u64,
    index: i64,
    opts: &ItemOptions,
) -> (Option<i64>, BTreeMap<i64, i64>) {
    let info = items::item_info(s, iid);
    if items::subclass(index).is_some() {
        let Some(inst) = items::subclass_instance(index, opts) else {
            return (None, BTreeMap::new());
        };
        let row = match inst.get(&0x20) {
            Some(frontier_codec::Value::Int(r)) => Some(*r as i64),
            _ => None,
        };
        let flags = match info.and_then(|i| i.get("nodes")).filter(|n| !n.is_null()) {
            Some(n) => items::node_flags(&crate::nodes::int_list(Some(n))),
            None => match inst.get(&0x22) {
                Some(frontier_codec::Value::Struct(m)) => {
                    m.keys().map(|k| (i64::from(*k), 1)).collect()
                }
                _ => BTreeMap::new(),
            },
        };
        return (row, flags);
    }
    let Some(build) = info
        .and_then(|i| i.get("build"))
        .filter(|b| crate::config::truthy(b))
    else {
        return (None, BTreeMap::new());
    };
    let Some(row) = build.get("grid_row").and_then(int_of) else {
        return (None, BTreeMap::new());
    };
    let chosen = info.and_then(|i| i.get("nodes")).filter(|n| !n.is_null());
    let mut flags = items::node_flags(&crate::nodes::int_list(
        chosen.or_else(|| build.get("nodes")),
    ));
    for (n, have) in crate::nodes::node_steps(info) {
        if let Some(f) = flags.get_mut(&n) {
            *f = have;
        }
    }
    (Some(row), flags)
}

/// The seeds of an item (item_info "seeds", fr2 rolls) as bytes.
pub fn seeds_of(info: Option<&Map<String, Json>>) -> Option<Vec<i64>> {
    info.and_then(|i| i.get("seeds"))
        .and_then(Json::as_array)
        .map(|a| a.iter().filter_map(int_of).collect())
}

/// s16 wrap of the summed grid levels (sub_B64640).
pub fn s16(v: i64) -> i64 {
    ((v + 0x8000) & 0xFFFF) - 0x8000
}

/// items.item_stat_values (core) or, with FR2's ilvl installed, fr2_economy_x360.item_stat_values (the item's seed bytes and its
/// levels above the curve's end): {stat: value} of one owned item as the client works it out (sub_B57F50).
pub fn item_stat_values(
    s: &Map<String, Json>,
    iid: u64,
    index: i64,
    wanted: &[i64],
    opts: &ItemOptions,
) -> BTreeMap<i64, i64> {
    let Some(t) = opts.stat_tables.as_deref() else {
        return BTreeMap::new();
    };
    let fr2 = opts.econ.fr2_on("ilvl");
    let d = t.get("items").and_then(|m| m.get(index.to_string()));
    let key = d.and_then(|d| d.get("key")).and_then(int_of);
    let (row, states) = instance_grid_state(s, iid, index, opts);
    let info = items::item_info(s, iid);
    let seeds = if fr2 { seeds_of(info) } else { None };
    let steps = grid_steps_active(t, row, &states, seeds.as_deref());
    let scale = s16(steps.iter().map(|st| st.0).sum());
    let q = crate::econ::item_level_of(s, iid, Some(index), opts);
    let x18 = if fr2 {
        crate::econ::fr2::x18(s, info, opts)
    } else {
        0
    };
    let mult = f32r(t.get("multiplier").map_or(1.0, num));
    let mut out = BTreeMap::new();
    for stat in wanted {
        let mut v = 0;
        for r in steps.iter().flat_map(|st| st.1.iter()) {
            let [rec_value, lo, hi, rstat, seed] = *r;
            if rstat as i64 == *stat {
                let f = if seed as i64 == -1 {
                    f32r(lo)
                } else if fr2 {
                    let b = seeds
                        .as_ref()
                        .filter(|sd| (seed as i64) < sd.len() as i64)
                        .map_or(0, |sd| sd[seed as usize]);
                    roll(lo, hi, b)
                } else {
                    roll(lo, hi, 0)
                };
                v += stat_value(t, *stat, key, q, scale, rec_value, f, x18);
            }
        }
        for pair in d
            .and_then(|d| d.get("stats"))
            .and_then(Json::as_array)
            .cloned()
            .unwrap_or_default()
        {
            if pair.get(0).and_then(int_of) == Some(*stat) {
                let base = pair.get(1).map_or(0.0, num);
                v += stat_value(t, *stat, key, q, scale, base, mult, x18);
            }
        }
        if v != 0 {
            out.insert(*stat, v);
        }
    }
    crate::econ::fr2::light_stat_values(s, iid, index, &mut out, opts);
    out
}

/// items.STAT_ROLES "light".
pub const LIGHT_STAT: i64 = 0;

/// items.character_stat_indices (no custom items roles): light, defense and the six character stats.
pub fn character_stat_indices() -> Vec<i64> {
    (0..8).collect()
}

/// items._character_stats in "client" mode (G6): every worn item's stats as the client works them out, Light left out.
pub fn client_totals(s: &Map<String, Json>, opts: &ItemOptions) -> BTreeMap<i64, i64> {
    let wanted: Vec<i64> = character_stat_indices()
        .into_iter()
        .filter(|v| *v != LIGHT_STAT)
        .collect();
    let index_of: BTreeMap<u64, i64> = items::slots(s)
        .values()
        .filter(|e| e.iid != 0)
        .map(|e| (e.iid, e.index))
        .collect();
    let mut totals: BTreeMap<i64, i64> = BTreeMap::new();
    for iid in items::equipped(s).values() {
        if let Some(&index) = index_of.get(iid) {
            for (stat, v) in item_stat_values(s, *iid, index, &wanted, opts) {
                *totals.entry(stat).or_insert(0) += v;
            }
        }
    }
    totals.into_iter().take(16).collect()
}

/// Loads server/stat_tables.json (or ws_stat_tables_file). None when it cannot be read.
pub fn load(cfg: &crate::config::WsConfig, root: &std::path::Path) -> Option<std::sync::Arc<Json>> {
    let path = match cfg.str("ws_stat_tables_file").filter(|s| !s.is_empty()) {
        Some(p) => crate::rules::resolve_path(root, p),
        None => root.join("server").join("stat_tables.json"),
    };
    let doc: Json = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(std::sync::Arc::new(doc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32_and_trunc_match_python() {
        // struct.unpack(">f", struct.pack(">f", 1.2)) = 1.2000000476837158
        assert_eq!(f32r(1.2), 1.2000000476837158);
        assert_eq!(trunc(-3.7), -3);
        assert_eq!(trunc(1e12), 2147483647);
        assert_eq!(s16(0x8000), -0x8000);
    }

    #[test]
    fn curve_clamps_and_interpolates() {
        let pts: Vec<Json> = serde_json::from_str("[[1, 0], [20, 1], [21, 20]]").unwrap();
        assert_eq!(curve(&pts, 0.0), 0.0);
        assert_eq!(curve(&pts, 30.0), 20.0);
        assert_eq!(curve(&pts, 20.5), 10.5);
    }
}
