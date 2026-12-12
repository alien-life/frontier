//! The map of a Crucible playlist launch, drawn per launch from the playlist's pool (XeniaDestiny/server/handlers/pvp_rotation_x360.py,
//! research/map/NOTES_M1.md section 4; overlay feature "rotation" of `xdr_pvp_overlay`). Ported here: `enabled`, `pool_of` and the
//! bags (`_refill` / `next_map`: two copies per map and weight, shuffled with CPython's `random.Random(seed)`, a new bag never starting
//! with the last map). The launch side - `_decide` (one draw per launch kept on the link's 0x06 manager, shared by the members of
//! one instance) and the variants table rewrite inside `scenarios.choose` - is the activity host's (frontier-host, X1): it keeps one
//! [`Rotation`] per process and calls [`Rotation::next_map`]. Parity: tests/pvp_rotation.rs (fixtures/pvp_rotation_reference.json).

use std::collections::BTreeMap;

use serde_json::Value;

use crate::json as js;
use crate::rng::PyRandom;

pub const FEATURE: &str = "rotation";

/// `enabled`: `xdr_pvp_overlay` is a list holding "rotation".
pub fn enabled(settings: &serde_json::Map<String, Value>) -> bool {
    settings
        .get("xdr_pvp_overlay")
        .and_then(Value::as_array)
        .is_some_and(|l| l.iter().any(|x| x.as_str() == Some(FEATURE)))
}

/// `_seed`: `xdr_pvp_rotation.seed`
pub fn seed_of(settings: &serde_json::Map<String, Value>) -> Option<u64> {
    settings
        .get("xdr_pvp_rotation")
        .and_then(|v| v.get("seed"))
        .and_then(js::int)
        .map(|s| s as u64)
}

/// `pool_of`: (maps, weights) of a variants entry whose "pool" holds two or more maps with a weight above 0.
pub fn pool_of(var: &Value) -> Option<(Vec<String>, BTreeMap<String, f64>)> {
    let pool = var.get("pool")?.as_array()?;
    let weights = var.get("weights").and_then(Value::as_object);
    let (mut maps, mut w) = (Vec::<String>::new(), BTreeMap::new());
    for name in pool {
        let Some(name) = name.as_str() else { continue };
        if maps.iter().any(|m| m == name) {
            continue;
        }
        let weight = weights
            .and_then(|o| o.get(name))
            .and_then(js::float)
            .unwrap_or(1.0);
        if weight > 0.0 {
            maps.push(name.to_string());
            w.insert(name.to_string(), weight);
        }
    }
    (maps.len() >= 2).then_some((maps, w))
}

#[derive(Clone, Debug, Default)]
struct Bag {
    bag: Vec<String>,
    last: Option<String>,
    picks: u64,
}

/// The process's bags (`STATE["bags"]`, `STATE["rng"]`): one per playlist row.
pub struct Rotation {
    rng: PyRandom,
    seed: u64,
    bags: BTreeMap<String, Bag>,
}

impl Rotation {
    /// `seed`: the setting's fixed seed, else the caller's entropy (the Python: an unseeded generator per process).
    pub fn new(seed: u64) -> Rotation {
        Rotation {
            rng: PyRandom::new(seed),
            seed,
            bags: BTreeMap::new(),
        }
    }

    /// `_rng`: a different seed restarts the generator (the bags stay).
    pub fn reseed(&mut self, seed: u64) {
        if seed != self.seed {
            self.rng = PyRandom::new(seed);
            self.seed = seed;
        }
    }

    /// `_refill`
    fn refill(
        &mut self,
        maps: &[String],
        weights: &BTreeMap<String, f64>,
        last: Option<&str>,
    ) -> Vec<String> {
        let mut copies = Vec::new();
        for name in maps {
            let w = weights.get(name).copied().unwrap_or(1.0);
            let n = ((2.0 * w).round_ties_even() as i64).max(1);
            copies.extend(std::iter::repeat_n(name.clone(), n as usize));
        }
        self.rng.shuffle(&mut copies);
        if let Some(last) = last {
            let distinct = copies.iter().any(|c| c != &copies[0]);
            if copies.first().map(String::as_str) == Some(last) && distinct {
                if let Some(j) = (1..copies.len()).find(|i| copies[*i] != last) {
                    copies.swap(0, j);
                }
            }
        }
        copies
    }

    /// `next_map`: the next map of row `index` from its bag.
    pub fn next_map(
        &mut self,
        index: i64,
        maps: &[String],
        weights: &BTreeMap<String, f64>,
    ) -> String {
        let key = index.to_string();
        let mut bag = self.bags.remove(&key).unwrap_or_default();
        bag.bag.retain(|m| maps.contains(m));
        if bag.bag.is_empty() {
            bag.bag = self.refill(maps, weights, bag.last.as_deref());
        }
        let name = if bag.bag.is_empty() {
            String::new()
        } else {
            bag.bag.remove(0)
        };
        bag.last = Some(name.clone());
        bag.picks += 1;
        self.bags.insert(key, bag);
        name
    }

    /// the picks of a row so far (the variant's `rotation.picks`)
    pub fn picks(&self, index: i64) -> u64 {
        self.bags.get(&index.to_string()).map_or(0, |b| b.picks)
    }
}
