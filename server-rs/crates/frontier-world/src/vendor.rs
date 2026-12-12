//! Vendors: WorldServer 901 vendor_buy_item / 903 vendor_sell_item under prod's handler stack (X2b, wave 3).
//!
//! Python ported (the prod wrapping order, outermost first, established by tools probe of the installed stack, NOTES_X2 X2-9):
//!   items.vendor_purchase  tower_x360 weekly seed > econ_vendor (_vendor_purchase: CTX, atomic restore, the component consume)
//!                          > fr2 vendor_stage (stage "vendor", CTX.purchase) > fr2 tiered_decrypt (CTX.char) > core
//!   items.vendor_tool()    econ_vendor's _ToolProxy: vendor_table.purchase judged by econ_vendor._judge
//!   items.decrypt_reward   fr2 tiered_decrypt (pick_tier / pick_item over pools_by_tier.json) > core (the arsenal)
//!   items.vendor_sell      default_shader keep > core
//! - destiny_re/tools/vendor_table.py: rotation_seed, offers_shown (the client's f32 LCG draw), purchase.
//! - items.vendors_for / vendor_purchase / vendor_sell / decrypt_reward / take_items (instanced prices).
//! - econ_vendor_x360: row24, reserved (RF-1), claim-once rewards (AY: refusal + the flags in _vendor_answer), missive level,
//!   REL1-B prices, engram twin / encoded, VB1 catalog fill (DONE AT LOAD for every resident vendor's offer items and prices: the
//!   Python fills its process catalog at the first purchase that needs it), VB2 passthrough / component consume, VB1 full stacks.
//!
//! Notices (econ_vendor's hub messages) are logged, not shown (the notice hub is X1's).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{json, Map, Value as Json};

use crate::catalog::Catalog;
use crate::config::{int_of, truthy, WsConfig};
use crate::items::{self, Changes};
use crate::pyrandom::PyRandom;

pub const GLIMMER: i64 = 899;
pub const ROW_NOT_SOLD: i64 = 24;
pub const ROW_BOUNTIES: i64 = 8;
pub const PASS_BUCKET: i64 = 19;
pub const FIRST_SET_END: i64 = 1946;
pub const QUEST_MIN_LEVEL: i64 = 20;
const MISSIVES: [i64; 3] = [1431, 1432, 1433];
const TIER_KEYS: [&str; 5] = ["common", "uncommon", "rare", "legendary", "exotic"];

/// econ_vendor CLAIMS: (row, offer) -> (what, node, character flag position).
pub fn claim_of(row: i64, offer: i64) -> Option<(&'static str, i64, i64)> {
    match (row, offer) {
        (26, 0..=7) => Some(("Arm Yourself", 1899, 516)),
        (23, 0) => Some(("the Shipwright's Arcadia Class Jumpship", 1897, 514)),
        (23, 1) => Some(("the Shipwright's Sparrow S-10", 1898, 515)),
        (10, 0) => Some(("Titan's Field Issue Equipment", 1896, 513)),
        (11, 0) => Some(("Hunter's Cache Equipment", 1896, 513)),
        (12, 0) => Some(("Warlock's Initiation Equipment", 1896, 513)),
        _ => None,
    }
}

/// econ_vendor claim_positions.
pub fn claim_positions(row: i64, offer: i64, chain: bool) -> Vec<i64> {
    let Some((_, _, pos)) = claim_of(row, offer) else {
        return Vec::new();
    };
    let mut out = vec![pos];
    if !chain && pos == 516 {
        out.extend([514, 515]);
    }
    out
}

fn quest_component(index: i64) -> Option<(i64, &'static str)> {
    match index {
        1447 => Some((1446, "Bad Juju")),
        1438 => Some((1437, "Super Good Advice")),
        1467 => Some((1466, "Invective")),
        _ => None,
    }
}

fn cost_name(index: i64) -> Option<&'static str> {
    match index {
        899 => Some("Glimmer"),
        1641 => Some("Helium Filaments"),
        1642 => Some("Spinmetal"),
        _ => None,
    }
}

// ---- an order-keeping JSON reading (Python dicts iterate in file order; serde_json's Map here is sorted) --------------------

/// A JSON value whose objects keep the file's key order.
#[derive(Debug, Clone)]
pub enum OJson {
    Other(Json),
    Array(Vec<OJson>),
    Object(Vec<(String, OJson)>),
}

impl<'de> Deserialize<'de> for OJson {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = OJson;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_bool<E>(self, v: bool) -> Result<OJson, E> {
                Ok(OJson::Other(Json::Bool(v)))
            }
            fn visit_i64<E>(self, v: i64) -> Result<OJson, E> {
                Ok(OJson::Other(json!(v)))
            }
            fn visit_u64<E>(self, v: u64) -> Result<OJson, E> {
                Ok(OJson::Other(json!(v)))
            }
            fn visit_f64<E>(self, v: f64) -> Result<OJson, E> {
                Ok(OJson::Other(json!(v)))
            }
            fn visit_str<E>(self, v: &str) -> Result<OJson, E> {
                Ok(OJson::Other(json!(v)))
            }
            fn visit_string<E>(self, v: String) -> Result<OJson, E> {
                Ok(OJson::Other(Json::String(v)))
            }
            fn visit_unit<E>(self) -> Result<OJson, E> {
                Ok(OJson::Other(Json::Null))
            }
            fn visit_none<E>(self) -> Result<OJson, E> {
                Ok(OJson::Other(Json::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<OJson, A::Error> {
                let mut v = Vec::new();
                while let Some(x) = a.next_element()? {
                    v.push(x);
                }
                Ok(OJson::Array(v))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<OJson, A::Error> {
                let mut v: Vec<(String, OJson)> = Vec::new();
                while let Some((k, x)) = a.next_entry::<String, OJson>()? {
                    if let Some(p) = v.iter().position(|e| e.0 == k) {
                        v[p].1 = x;
                    } else {
                        v.push((k, x));
                    }
                }
                Ok(OJson::Object(v))
            }
        }
        d.deserialize_any(V)
    }
}

impl OJson {
    pub fn entries(&self) -> &[(String, OJson)] {
        match self {
            OJson::Object(v) => v,
            _ => &[],
        }
    }
    pub fn get(&self, k: &str) -> Option<&OJson> {
        self.entries().iter().find(|e| e.0 == k).map(|e| &e.1)
    }
    pub fn items(&self) -> &[OJson] {
        match self {
            OJson::Array(v) => v,
            _ => &[],
        }
    }
    pub fn to_json(&self) -> Json {
        match self {
            OJson::Other(j) => j.clone(),
            OJson::Array(v) => Json::Array(v.iter().map(OJson::to_json).collect()),
            OJson::Object(v) => {
                Json::Object(v.iter().map(|(k, x)| (k.clone(), x.to_json())).collect())
            }
        }
    }
}

fn read_ordered(p: &Path) -> Result<OJson, String> {
    let b = std::fs::read(p).map_err(|e| format!("{}: OSError: {e}", p.display()))?;
    serde_json::from_slice(&b).map_err(|e| format!("{}: ValueError: {e}", p.display()))
}

// ---- the vendor table (items.vendors_for, vendor_table.py) ---------------------------------------------------------------

/// ws_vendor_file: the resident vendors of the dump by row, and the dump's seed.
#[derive(Debug, Default)]
pub struct VendorFile {
    pub path: Option<PathBuf>,
    pub vendors: BTreeMap<i64, Json>,
    /// ws_vendor_seed ("dump" = the dump's first character's seed_override, else 0xFFFFFFFF)
    pub seed: u32,
}

impl VendorFile {
    pub fn load(cfg: &WsConfig, content_root: &Path) -> VendorFile {
        let mut v = VendorFile {
            seed: 0xFFFF_FFFF,
            ..Default::default()
        };
        let Some(raw) = cfg.str("ws_vendor_file").filter(|s| !s.is_empty()) else {
            return v;
        };
        let path = crate::rules::resolve_path(content_root, raw);
        let doc = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Json>(&b).ok());
        v.path = Some(path);
        let Some(doc) = doc else { return v };
        for x in doc
            .get("vendors")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if x.get("resident").is_some_and(truthy) {
                if let Some(i) = x.get("index").and_then(int_of) {
                    v.vendors.insert(i, x.clone());
                }
            }
        }
        v.seed = match cfg.get("ws_vendor_seed") {
            Json::String(s) if s == "dump" => doc
                .get("characters")
                .and_then(Json::as_array)
                .and_then(|a| a.first())
                .and_then(|c| c.get("seed_override"))
                .and_then(Json::as_str)
                .filter(|s| !s.is_empty())
                .and_then(|s| {
                    u32::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16)
                        .ok()
                })
                .unwrap_or(0xFFFF_FFFF),
            Json::Null => 0xFFFF_FFFF,
            other => int_of(other).map_or(0xFFFF_FFFF, |s| s as u32),
        };
        v
    }
}

fn cdiv(a: i64, b: i64) -> i64 {
    let q = a.abs() / b.abs();
    if (a >= 0) == (b >= 0) {
        q
    } else {
        -q
    }
}

/// vendor_table.rotation_seed.
pub fn rotation_seed(time_s: i64, vendor: &Json, over: u32) -> u32 {
    if over != 0xFFFF_FFFF {
        return over;
    }
    let period = vendor.get("period").and_then(int_of).unwrap_or(0);
    if period <= 0 {
        return 0;
    }
    let offset = vendor.get("offset").and_then(int_of).unwrap_or(0);
    let idx = cdiv(cdiv(time_s, 60) + offset, period);
    let hash = vendor.get("hash").and_then(int_of).unwrap_or(0) as u32;
    let mut data = Vec::with_capacity(14);
    data.extend_from_slice(&idx.to_be_bytes());
    data.extend_from_slice(&hash.to_be_bytes());
    data.extend_from_slice(&0xFFFFu16.to_be_bytes());
    let mut h: u32 = 0x811C_9DC5;
    for b in data {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    h
}

/// vendor_table.offers_shown (sub_B68BC8): the offer indices on sale for a seed.
pub fn offers_shown(vendor: &Json, seed: u32) -> BTreeSet<i64> {
    let offers = vendor
        .get("offers")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let cats = vendor
        .get("categories")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let cat_of = |o: &Json| o.get("category").and_then(int_of).unwrap_or(-1);
    let idx_of = |o: &Json| o.get("index").and_then(int_of).unwrap_or(-1);
    let mut shown: BTreeSet<i64> = offers
        .iter()
        .filter(|o| cat_of(o) == -1)
        .map(idx_of)
        .collect();
    let r16: f32 = f32::from_bits(0x3780_0080);
    let eps: f32 = f32::from_bits(0x38d1_b717);
    let mut s = seed;
    for (c, cat) in cats.iter().enumerate() {
        let mut ids = Vec::new();
        let mut ws: Vec<f32> = Vec::new();
        for o in &offers {
            let w = o.get("weight").and_then(Json::as_f64).unwrap_or(0.0);
            if !shown.contains(&idx_of(o)) && cat_of(o) == c as i64 && w > 0.0 {
                ids.push(idx_of(o));
                ws.push(w as f32);
            }
        }
        let slots = cat.get("slots").and_then(int_of).unwrap_or(0);
        if slots == 0 || ids.len() as i64 <= slots {
            shown.extend(ids);
            continue;
        }
        for _ in 0..(slots as usize).min(ws.len()) {
            let mut total = 0.0f32;
            for w in &ws {
                total += *w;
            }
            s = s.wrapping_mul(0x0019_660D).wrapping_add(0x3C6E_F35F);
            let r = ((s >> 16) as f32 * r16) * (total - eps);
            let mut pick = 0usize;
            if total > 0.0 {
                let mut acc = ws[0];
                if acc <= r {
                    loop {
                        pick += 1;
                        if pick >= ws.len() {
                            pick = ws.len() - 1;
                            break;
                        }
                        acc += ws[pick];
                        if acc > r {
                            break;
                        }
                    }
                }
            } else {
                // (pick -1: Python's ids[-1], the last candidate)
                pick = ws.len() - 1;
            }
            shown.insert(ids[pick]);
            ids.remove(pick);
            ws.remove(pick);
        }
    }
    shown
}

/// vendor_table.purchase -> {"ok", "reason", "seed", "item_index", "item_hash", "quantity", "costs"}.
pub fn table_purchase(
    vendor: &Json,
    offer_index: i64,
    time_s: i64,
    over: u32,
) -> Map<String, Json> {
    let offers = vendor
        .get("offers")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Map::new();
    let Some(o) = offers
        .iter()
        .find(|o| o.get("index").and_then(int_of) == Some(offer_index))
    else {
        out.insert("ok".into(), json!(false));
        out.insert(
            "reason".into(),
            json!(format!(
                "no offer {offer_index} (vendor has {})",
                offers.len()
            )),
        );
        return out;
    };
    let seed = rotation_seed(time_s, vendor, over);
    let on_sale = offers_shown(vendor, seed).contains(&offer_index);
    let cats = vendor
        .get("categories")
        .and_then(Json::as_array)
        .cloned()
        .unwrap_or_default();
    let c = o.get("category").and_then(int_of).unwrap_or(-1);
    let outside = if (0..cats.len() as i64).contains(&c) {
        cats[c as usize].get("outside_rotation").is_some_and(truthy)
    } else {
        false
    };
    out.insert("seed".into(), json!(seed));
    if !on_sale && !outside {
        out.insert("ok".into(), json!(false));
        out.insert(
            "reason".into(),
            json!(format!(
                "offer {offer_index} is not on sale for seed 0x{seed:08X}"
            )),
        );
        return out;
    }
    out.insert("ok".into(), json!(true));
    out.insert(
        "item_index".into(),
        o.get("item_index").cloned().unwrap_or(Json::Null),
    );
    out.insert(
        "item_hash".into(),
        o.get("item_hash").cloned().unwrap_or(Json::Null),
    );
    out.insert(
        "quantity".into(),
        o.get("quantity").cloned().unwrap_or(Json::Null),
    );
    out.insert(
        "costs".into(),
        o.get("costs").cloned().unwrap_or(Json::Null),
    );
    out
}

// ---- econ_vendor's rules -----------------------------------------------------------------------------------------------------

/// What econ_vendor_x360 installed for the purchase path (its settings, the prices file).
#[derive(Debug, Default)]
pub struct VendorRules {
    pub claim_chain: bool,
    pub reserved: BTreeSet<i64>,
    /// REL1-B: {row: {offer: entry}}
    pub prices: BTreeMap<i64, BTreeMap<i64, Json>>,
}

impl VendorRules {
    pub fn load(settings: &Map<String, Json>, xd: &Path) -> VendorRules {
        let mut r = VendorRules {
            claim_chain: settings.get("xdr_vendor_claim_chain").is_some_and(truthy),
            ..Default::default()
        };
        if let Some(Json::Object(rs)) = settings.get("xdr_vendor_reserved") {
            r.reserved = rs
                .get("items")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(int_of)
                .collect();
        }
        let file = match settings.get("xdr_vendor_prices") {
            Some(Json::Object(o)) => Some(
                o.get("file")
                    .and_then(Json::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| xd.join("design/economy/vendor_prices.json")),
            ),
            Some(v) if truthy(v) => Some(xd.join("design/economy/vendor_prices.json")),
            _ => None,
        };
        if let Some(doc) = file
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
        {
            for (row, v) in doc
                .get("vendors")
                .and_then(Json::as_object)
                .cloned()
                .unwrap_or_default()
            {
                let Ok(row) = row.parse::<i64>() else {
                    continue;
                };
                let m: BTreeMap<i64, Json> = v
                    .get("offers")
                    .and_then(Json::as_object)
                    .map(|o| {
                        o.iter()
                            .filter_map(|(k, e)| Some((k.parse::<i64>().ok()?, e.clone())))
                            .collect()
                    })
                    .unwrap_or_default();
                r.prices.insert(row, m);
            }
        }
        r
    }
}

/// econ_vendor _display_name: an item's name, or the fallback when it is not plain words.
pub fn display_name(cat: &Catalog, index: i64, fallback: &str) -> String {
    let name = cat
        .item_get(index, "name")
        .and_then(Json::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " '-.,:!()[]".contains(c));
    if ok {
        name
    } else {
        fallback.to_string()
    }
}

/// econ_vendor _disc_entry / _fill_catalog (VB1), applied at load to every item a resident vendor (not the bounty board)
/// offers or prices, and to the second-set twin of a first-set engram offer.
pub fn fill_catalog(cat: &mut Catalog, vendors: &VendorFile, xd: &Path) -> Vec<i64> {
    let mut wanted = BTreeSet::new();
    for (row, v) in &vendors.vendors {
        if *row == ROW_BOUNTIES {
            continue;
        }
        for o in v
            .get("offers")
            .and_then(Json::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(i) = o.get("item_index").and_then(int_of) {
                wanted.insert(i);
                if crate::gear::engram_of(i).is_some() && i < FIRST_SET_END {
                    wanted.insert(i + crate::content::ENGRAM_SECOND_SET);
                }
            }
            for c in o
                .get("costs")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
            {
                if let Some(i) = c.get("item_index").and_then(int_of).filter(|i| *i >= 0) {
                    wanted.insert(i);
                }
            }
        }
    }
    let Ok(text) = std::fs::read_to_string(xd.join("content/data/item_table_x360.tsv")) else {
        return Vec::new();
    };
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap_or("").split('\t').collect();
    let col = |name: &str| head.iter().position(|h| *h == name);
    let (ci, cb, cin, cn, ct, ctr, cs, cp) = (
        col("index"),
        col("bucket"),
        col("instanced"),
        col("name"),
        col("type"),
        col("tier"),
        col("equip_slot"),
        col("pattern"),
    );
    let mut rows: BTreeMap<i64, Vec<String>> = BTreeMap::new();
    for l in lines {
        let f: Vec<String> = l.split('\t').map(str::to_string).collect();
        if let Some(i) = ci
            .and_then(|c| f.get(c))
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        {
            if let Ok(i) = i.parse::<i64>() {
                rows.insert(i, f);
            }
        }
    }
    let get =
        |f: &Vec<String>, c: Option<usize>| c.and_then(|c| f.get(c)).cloned().unwrap_or_default();
    let int = |s: String| s.trim().parse::<i64>().ok();
    let mut filled = Vec::new();
    for index in wanted {
        let have = cat
            .items
            .get(&index)
            .and_then(Json::as_object)
            .cloned()
            .unwrap_or_default();
        let placeable = have.get("bucket").is_some_and(|v| !v.is_null())
            || have.get("equip_slot").is_some_and(|v| !v.is_null());
        if placeable && have.get("instanced").is_some_and(|v| !v.is_null()) {
            continue;
        }
        let Some(r) = rows.get(&index) else { continue };
        let Some(bucket) = int(get(r, cb)).filter(|b| *b >= 0 && *b != 26) else {
            continue;
        };
        let instanced = get(r, cin) == "1";
        let opt = |s: String| {
            if s.trim().is_empty() {
                Json::Null
            } else {
                json!(s.trim())
            }
        };
        let mut e = Map::new();
        e.insert("bucket".into(), json!(bucket));
        e.insert("instanced".into(), json!(instanced));
        e.insert("name".into(), opt(get(r, cn)));
        e.insert(
            "type".into(),
            if get(r, ct).is_empty() {
                Json::Null
            } else {
                json!(get(r, ct))
            },
        );
        e.insert(
            "tier".into(),
            if get(r, ctr).is_empty() {
                Json::Null
            } else {
                json!(get(r, ctr))
            },
        );
        e.insert(
            "bucket_source".into(),
            json!(
                "content/data/item_table_x360.tsv (360 item table; econ_vendor catalog fill, VB1)"
            ),
        );
        if instanced {
            if let Some(slot) = int(get(r, cs)).filter(|s| *s >= 0) {
                e.insert("equip_slot".into(), json!(slot));
                if let Some(p) = int(get(r, cp)).filter(|p| *p >= 0) {
                    e.insert("pattern".into(), json!(p));
                    e.insert("pattern_source".into(), json!("built-in table: the definition's equip block in the 360 disc's item table (item_table_x360.tsv)"));
                }
            }
        }
        for (k, v) in have {
            if !v.is_null() {
                e.insert(k, v);
            }
        }
        cat.items.insert(index, Json::Object(e));
        filled.push(index);
    }
    filled
}

/// The context one purchase carries (econ_vendor / fr2 CTX).
pub struct PurchaseCtx<'a> {
    pub rules: Option<&'a VendorRules>,
    pub cat: &'a Catalog,
    pub row: i64,
    pub offer: i64,
    pub notes: Vec<(&'static str, Json)>,
    /// set by the judge when the purchase is a quest component to use up (VB2)
    pub consume: Option<(i64, i64, &'static str)>,
    pub priced: Option<Vec<Json>>,
    pub refusal: Option<(&'static str, String)>,
}

fn refuse(
    px: &mut PurchaseCtx,
    res: &Map<String, Json>,
    kind: &'static str,
    text: String,
) -> Map<String, Json> {
    px.notes.push((
        "econ_vendor",
        json!({"refused": kind, "reason": text, "offer": px.offer}),
    ));
    px.refusal = Some((kind, text.clone()));
    let mut o = Map::new();
    o.insert("ok".into(), json!(false));
    o.insert("reason".into(), json!(text));
    o.insert(
        "seed".into(),
        res.get("seed").cloned().unwrap_or(Json::Null),
    );
    o.insert("econ_refused".into(), json!(kind));
    o
}

/// econ_vendor _stack_rooms (VB2) -> (rooms [(slot, room)], slots in the bucket) or None when the bucket is unknown.
fn stack_rooms(
    c: &Map<String, Json>,
    inv: &Map<String, Json>,
    cat: &Catalog,
    index: i64,
    per: i64,
) -> Option<(Vec<(i64, i64)>, i64)> {
    let bucket = cat.item_get(index, "bucket").and_then(int_of)?;
    let (first, count, scope) = *cat.buckets.get(&bucket)?;
    let have = if scope == 1 {
        items::account_slots(inv)
    } else {
        items::state(c).map(items::slots).unwrap_or_default()
    };
    let mut rooms: Vec<(i64, i64)> = (first..first + count)
        .filter_map(|s| {
            have.get(&s)
                .filter(|e| e.index == index && e.iid == 0)
                .map(|e| (s, (per - e.quantity).max(0)))
        })
        .filter(|r| r.1 > 0)
        .collect();
    rooms.extend(
        (first..first + count)
            .filter(|s| !have.contains_key(s))
            .map(|s| (s, per)),
    );
    Some((rooms, count))
}

/// econ_vendor _judge: the rules on one stock answer.
fn judge(
    px: &mut PurchaseCtx,
    c: &Map<String, Json>,
    inv: &Map<String, Json>,
    res: Map<String, Json>,
) -> Map<String, Json> {
    if res.get("ok") != Some(&Json::Bool(true)) {
        return res;
    }
    let Some(rules) = px.rules else { return res };
    let row = px.row;
    let item = res.get("item_index").and_then(int_of).unwrap_or(-1);
    if row == ROW_NOT_SOLD {
        return refuse(
            px,
            &res,
            "row24",
            "Not for sale on this server: this vendor's exotic weapons are not sold here.".into(),
        );
    }
    if rules.reserved.contains(&item) {
        let name = display_name(px.cat, item, "This item");
        return refuse(
            px,
            &res,
            "reserved",
            format!("{name} is not for sale. It is earned."),
        );
    }
    if let Some((_, _, pos)) = claim_of(row, px.offer) {
        let claimed = c
            .get("unlocks")
            .and_then(|u| u.get(pos.to_string()))
            .and_then(int_of)
            == Some(2);
        if claimed {
            return refuse(
                px,
                &res,
                "claimed",
                "You have already claimed this reward.".into(),
            );
        }
    }
    let level = items::character_level(c);
    for cost in res
        .get("costs")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
    {
        let ci = cost.get("item_index").and_then(int_of).unwrap_or(-1);
        if MISSIVES.contains(&ci) && level.is_some_and(|l| l < QUEST_MIN_LEVEL) {
            return refuse(
                px,
                &res,
                "missive",
                format!("Reach level {QUEST_MIN_LEVEL} to start this quest."),
            );
        }
    }
    let mut out = res.clone();
    if let Some(entry) = rules.prices.get(&row).and_then(|m| m.get(&px.offer)) {
        if entry.get("item").and_then(int_of).unwrap_or(-1) == item {
            let priced: Vec<Json> = entry
                .get("costs")
                .and_then(Json::as_array)
                .into_iter()
                .flatten()
                .filter_map(|p| {
                    let i = p.get(0).and_then(int_of)?;
                    let n = p.get(1).and_then(int_of)?;
                    Some(json!({"item_index": i, "amount": n, "name": cost_name(i)}))
                })
                .collect();
            out.insert(
                "econ_priced_from".into(),
                res.get("costs").cloned().unwrap_or(Json::Null),
            );
            out.insert("costs".into(), Json::Array(priced.clone()));
            px.notes.push(("econ_vendor", json!({"priced": priced.iter().map(|c| json!([c["item_index"], c["amount"]])).collect::<Vec<_>>(),
                                                  "row": row, "offer": px.offer})));
            px.priced = Some(priced);
        } else {
            px.notes.push((
                "econ_vendor",
                json!({"prices_mismatch": true, "row": row, "offer": px.offer, "item": item}),
            ));
        }
    }
    if let Some((kind, tier)) = crate::gear::engram_of(item) {
        if tier == "common" {
            return refuse(
                px,
                &res,
                "encoded",
                "Encoded engrams are not sold or decoded here.".into(),
            );
        }
        if item < FIRST_SET_END {
            let twin = item + crate::content::ENGRAM_SECOND_SET;
            out.insert("item_index".into(), json!(twin));
            out.insert("econ_twin_of".into(), json!(item));
            px.notes.push(("econ_vendor", json!({"twin": twin, "first_set": item, "kind": kind, "tier": tier, "row": row, "offer": px.offer})));
        }
    }
    let idx = out.get("item_index").and_then(int_of).unwrap_or(-1);
    if row != ROW_BOUNTIES {
        // (the catalog fill is done at load: fill_catalog)
        let info_bucket = px.cat.item_get(idx, "bucket").and_then(int_of);
        let reward_of = px
            .cat
            .item_get(idx, "bounty_reward")
            .filter(|v| !v.is_null());
        if info_bucket == Some(PASS_BUCKET) && reward_of.is_none() {
            match quest_component(idx) {
                None => {
                    let name = display_name(px.cat, idx, "This item");
                    return refuse(
                        px,
                        &res,
                        "passthrough",
                        format!("{name} is not available on this server yet."),
                    );
                }
                Some((step, quest)) => {
                    let has = items::state(c)
                        .is_some_and(|s| items::slots(s).values().any(|e| e.index == step));
                    if !has {
                        return refuse(px, &res, "component", format!("This is a step of the {quest} quest: buy it when the quest asks for it."));
                    }
                    let q = out.get("quantity").and_then(int_of).unwrap_or(1).max(1);
                    px.consume = Some((idx, q, quest));
                }
            }
        }
    }
    if let Some(per) = crate::econ::stack_cap(idx) {
        if let Some((rooms, count)) = stack_rooms(c, inv, px.cat, idx, per) {
            let want = out
                .get("quantity")
                .and_then(int_of)
                .filter(|q| *q != 0)
                .unwrap_or(1)
                .max(1);
            if rooms.iter().map(|r| r.1).sum::<i64>() < want {
                let name = stack_name(idx);
                let text = if count == 1 {
                    format!(
                        "You already carry {} {name}, the most you can hold.",
                        thousands(crate::gear::stack_total(c, inv, idx))
                    )
                } else {
                    format!(
                        "No room for more {name}: stacks hold {} each and there is no free slot.",
                        thousands(per)
                    )
                };
                return refuse(px, &res, "full", text);
            }
        }
    }
    out
}

fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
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

fn stack_name(index: i64) -> &'static str {
    match index {
        780 => "Heavy Ammo Synthesis",
        782 => "Ammo Synthesis",
        784 => "Special Ammo Synthesis",
        899 => "Glimmer",
        900 => "Vanguard Marks",
        901 => "Crucible Marks",
        903 => "Strange Coin",
        917 => "Glass Shards",
        1431..=1433 => "Vanguard Mentor Missive",
        1639 => "Spirit Bloom",
        1640 => "Relic Iron",
        1641 => "Helium Filaments",
        1642 => "Spinmetal",
        1649 => "Plasteel Plating",
        1650 => "Sapphire Wire",
        1651 => "Hadronic Essence",
        1652 => "Weapon Parts",
        1653 => "Ascendant Shard",
        1654 => "Ascendant Energy",
        1986 => "Faction Vote",
        1987 => "Warping Claws",
        1988 => "Ancient Recording",
        1989 => "Dead Ghost",
        1990 => "Speaker's Writ",
        1991 => "Graven Codex",
        1992 => "Blade Shards",
        1993 => "Shard of the Shrine",
        1994 => "Arms Requisition",
        1995 => "Goblin's Eye",
        1996 => "Radiolaria",
        1997 => "Archival Files",
        1998 => "Strange Trinket",
        1999 => "Martian Navcore",
        2000 => "Deployment Orders",
        2001 => "Warmind Cell",
        2002 => "Ceremonial Blade",
        2003 => "Crucible Request",
        2004 => "Vex Carapace",
        2005 => "Dark Heart Fragments",
        _ => "item",
    }
}

// ---- the decrypt (fr2 tiered_decrypt > items.decrypt_reward) -----------------------------------------------------------------

/// tier -> [(index, name, flags)] of one (slot, class) pool.
pub type PoolTiers = BTreeMap<String, Vec<(i64, String, String)>>;

/// fr2 _load_pools' by_slot + decrypt_exclude, and the arsenal entries the core decrypt picks from.
#[derive(Debug, Default)]
pub struct Decrypt {
    /// (slot, class name or None) -> tier -> [(index, name, flags)]
    pub by_slot: BTreeMap<(i64, Option<String>), PoolTiers>,
    pub info: Map<String, Json>,
    pub exclude: BTreeSet<i64>,
    /// fr2 tiered_decrypt installed
    pub tiered: bool,
    pub vendor_stage: bool,
    /// items.arsenal_entries(doc) (no DLC, no extra) in the file's order
    pub arsenal: Vec<Map<String, Json>>,
    /// x2_test_decrypt_seed (test hook: items.random_source seeded afresh per purchase)
    pub test_seed: Option<i64>,
    /// X8 (C-X6b-4): fr2 "engram_kinds" (`_install_engram_kinds` / `kinds_with_pool`): tier -> the engram kinds whose slot has a
    /// decode pool item of that tier (exotic: proven / vetted only), kept only when it is shorter than every kind (the wrapper then
    /// hands that list to items.engram_index for a kind None / "any": exotic = every kind but legs)
    pub engram_kinds: BTreeMap<String, Vec<String>>,
}

impl Decrypt {
    pub fn load(
        settings: &Map<String, Json>,
        cfg: &WsConfig,
        content_root: &Path,
        fr2: Option<&crate::econ::fr2::Fr2>,
    ) -> Decrypt {
        let mut d = Decrypt {
            test_seed: settings.get("x2_test_decrypt_seed").and_then(int_of),
            ..Default::default()
        };
        let xd = crate::econ::xd_root(content_root);
        if let Some(f) = fr2 {
            d.tiered = f.on("tiered_decrypt");
            d.vendor_stage = f.on("vendor_stage");
            // (fr2's install loads the pools for every feature; here they are read for the two that use them)
            if d.tiered || f.on("engram_kinds") {
                let p = crate::econ::fr2::resolve(
                    &xd,
                    f.cfg
                        .get("pools")
                        .and_then(Json::as_str)
                        .unwrap_or("design/economy/pools_by_tier.json"),
                );
                if let Ok(doc) = read_ordered(&p) {
                    d.info = doc
                        .get("info")
                        .map(OJson::to_json)
                        .and_then(|j| j.as_object().cloned())
                        .unwrap_or_default();
                    let row = |r: &OJson| -> Option<(i64, String, String)> {
                        let a = r.items();
                        Some((
                            int_of(&a.first()?.to_json())?,
                            a.get(1)?.to_json().as_str().unwrap_or("").to_string(),
                            a.get(2)?.to_json().as_str().unwrap_or("").to_string(),
                        ))
                    };
                    for (_typ, tiers) in doc.get("weapons").map(OJson::entries).unwrap_or(&[]) {
                        for (tier, rows) in tiers.entries() {
                            for r in rows.items() {
                                let Some(r) = row(r) else { continue };
                                let Some(slot) = d
                                    .info
                                    .get(&r.0.to_string())
                                    .and_then(|i| i.get("equip_slot"))
                                    .and_then(int_of)
                                else {
                                    continue;
                                };
                                d.by_slot
                                    .entry((slot, None))
                                    .or_default()
                                    .entry(tier.to_lowercase())
                                    .or_default()
                                    .push(r);
                            }
                        }
                    }
                    for (klass, parts) in doc.get("armour").map(OJson::entries).unwrap_or(&[]) {
                        for (sname, tiers) in parts.entries() {
                            let slot = match sname.as_str() {
                                "helmet" => 1,
                                "gauntlets" => 2,
                                "chest" => 3,
                                "legs" => 4,
                                "class" => 5,
                                _ => continue,
                            };
                            for (tier, rows) in tiers.entries() {
                                let list = d
                                    .by_slot
                                    .entry((slot, Some(klass.to_lowercase())))
                                    .or_default()
                                    .entry(tier.to_lowercase())
                                    .or_default();
                                list.extend(rows.items().iter().filter_map(row));
                            }
                        }
                    }
                }
                if let Some(ex) = f
                    .cfg
                    .get("decrypt")
                    .and_then(|x| x.get("exclude_file"))
                    .and_then(Json::as_str)
                {
                    if let Some(doc) = std::fs::read(crate::econ::fr2::resolve(&xd, ex))
                        .ok()
                        .and_then(|b| serde_json::from_slice::<Json>(&b).ok())
                    {
                        d.exclude = doc
                            .get("items")
                            .and_then(Json::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|e| e.get("index").and_then(int_of))
                            .collect();
                    }
                }
            }
        }
        if fr2.is_some_and(|f| f.on("engram_kinds")) {
            d.engram_kinds = d.kinds_with_pool();
        }
        let raw = match cfg.raw().get("ws_arsenal_file") {
            Some(Json::String(s)) if !s.is_empty() => s.clone(),
            Some(Json::String(_)) => String::new(),
            _ => "game/arsenal.json".into(),
        };
        if !raw.is_empty() {
            if let Ok(doc) = read_ordered(&crate::rules::resolve_path(content_root, &raw)) {
                d.arsenal = arsenal_entries(&doc);
            }
        }
        d
    }
}

/// items.arsenal_entries(doc) with dlc = extra = False, in the file's order.
fn arsenal_entries(doc: &OJson) -> Vec<Map<String, Json>> {
    let mut out = Vec::new();
    let mut take = |e: &OJson, extra: &[(&str, Json)]| {
        if let Json::Object(mut m) = e.to_json() {
            if m.get("index").is_some_and(Json::is_i64) && m.get("slot").is_some_and(Json::is_i64) {
                for (k, v) in extra {
                    m.insert((*k).into(), v.clone());
                }
                out.push(m);
            }
        }
    };
    for (kind, rows) in doc.get("weapons").map(OJson::entries).unwrap_or(&[]) {
        for e in rows.items() {
            take(e, &[("group", json!("weapons")), ("kind", json!(kind))]);
        }
    }
    for (klass, parts) in doc.get("armour").map(OJson::entries).unwrap_or(&[]) {
        for e in parts.get("exotic").map(OJson::items).unwrap_or(&[]) {
            take(
                e,
                &[
                    ("group", json!("armour")),
                    ("armour_class", json!(klass)),
                    ("set", json!("exotic")),
                ],
            );
        }
        for set in parts.get("sets").map(OJson::items).unwrap_or(&[]) {
            let name = set
                .get("name")
                .map(OJson::to_json)
                .and_then(|n| n.as_str().map(str::to_lowercase))
                .unwrap_or_else(|| "set".into());
            let mut pieces: Vec<(i64, &OJson)> = set
                .get("pieces")
                .map(OJson::entries)
                .unwrap_or(&[])
                .iter()
                .filter_map(|(k, v)| Some((k.parse::<i64>().ok()?, v)))
                .collect();
            pieces.sort_by_key(|p| p.0);
            for (_, e) in pieces {
                take(
                    e,
                    &[
                        ("group", json!("armour")),
                        ("armour_class", json!(klass)),
                        ("set", json!(name)),
                    ],
                );
            }
        }
    }
    out
}

impl Decrypt {
    /// fr2 `kinds_with_pool` for every tier: the tiers whose list is shorter than all the kinds.
    fn kinds_with_pool(&self) -> BTreeMap<String, Vec<String>> {
        let mut all: Vec<&str> = crate::content::ENGRAM_KINDS.iter().map(|k| k.0).collect();
        all.sort();
        let mut out = BTreeMap::new();
        for (tier, _) in crate::content::ENGRAM_TIERS {
            let ok: Vec<String> = all
                .iter()
                .filter(|kind| {
                    let slot = engram_slot(kind);
                    self.by_slot.iter().any(|((s, _), tiers)| {
                        Some(*s) == slot
                            && tiers.get(tier).is_some_and(|rows| {
                                rows.iter().any(|r| {
                                    tier != "exotic" || r.2.contains('p') || r.2.contains('v')
                                })
                            })
                    })
                })
                .map(|k| k.to_string())
                .collect();
            if !ok.is_empty() && ok.len() < all.len() {
                out.insert(tier.to_string(), ok);
            }
        }
        out
    }
}

fn engram_slot(kind: &str) -> Option<i64> {
    Some(match kind {
        "helmet" => 1,
        "gauntlets" => 2,
        "chest" => 3,
        "legs" => 4,
        "class" => 5,
        "primary" => 6,
        "special" => 7,
        "heavy" => 8,
        _ => return None,
    })
}

fn class_name(klass: Option<i64>) -> Option<&'static str> {
    match klass {
        Some(0) => Some("titan"),
        Some(1) => Some("hunter"),
        Some(2) => Some("warlock"),
        _ => None,
    }
}

/// items.decrypt_reward (core, the arsenal rule).
fn decrypt_core(
    d: &Decrypt,
    engram: i64,
    klass: Option<i64>,
    rng: &mut PyRandom,
) -> Option<Map<String, Json>> {
    let (kind, tier) = crate::gear::engram_of(engram)?;
    if d.arsenal.is_empty() {
        return None;
    }
    let slot = engram_slot(kind);
    let names = class_name(klass);
    let rows: Vec<&Map<String, Json>> = d
        .arsenal
        .iter()
        .filter(|e| {
            e.get("slot").and_then(int_of) == slot
                && matches!(
                    e.get("group").and_then(Json::as_str),
                    Some("weapons" | "armour")
                )
                && (e.get("group").and_then(Json::as_str) != Some("armour")
                    || e.get("armour_class").and_then(Json::as_str) == names)
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let first = tier.split(' ').next().unwrap_or(tier);
    let same: Vec<&Map<String, Json>> = rows
        .iter()
        .copied()
        .filter(|e| {
            e.get("tier")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_lowercase()
                == first
        })
        .collect();
    let pool = if same.is_empty() { rows } else { same };
    let i = ((rng.random() * pool.len() as f64) as usize) % pool.len();
    Some(pool[i].clone())
}

/// fr2 pick_tier.
fn pick_tier(f: &crate::econ::fr2::Fr2, etier: &str, rng: &mut PyRandom) -> Option<String> {
    let dec = f.cfg.get("decrypt")?;
    let profile = dec
        .get("profile")
        .and_then(Json::as_str)
        .unwrap_or("frontier");
    let dist = dec.get("profiles")?.get(profile)?.get(etier)?.as_object()?;
    if dist.is_empty() {
        return None;
    }
    // (the files list the tiers in TIER_KEYS order: Python's dict order)
    let mut keys: Vec<&String> = TIER_KEYS
        .iter()
        .filter_map(|t| dist.get_key_value(*t).map(|kv| kv.0))
        .collect();
    keys.extend(dist.keys().filter(|k| !TIER_KEYS.contains(&k.as_str())));
    let total: f64 = keys.iter().map(|k| dist[*k].as_f64().unwrap_or(0.0)).sum();
    let mark = rng.random() * total;
    let mut acc = 0.0;
    for k in &keys {
        acc += dist[*k].as_f64().unwrap_or(0.0);
        if mark < acc {
            return Some((*k).clone());
        }
    }
    keys.last().map(|k| (*k).clone())
}

/// fr2 pick_item.
fn pick_item(
    d: &Decrypt,
    slot: i64,
    klass: Option<&str>,
    tier: &str,
    rng: &mut PyRandom,
) -> Option<(i64, String, String, String)> {
    let start = TIER_KEYS.iter().position(|t| *t == tier)?;
    let key = (
        slot,
        if slot <= 5 {
            klass.map(str::to_string)
        } else {
            None
        },
    );
    for t in TIER_KEYS[..=start].iter().rev() {
        let mut rows: Vec<&(i64, String, String)> = d
            .by_slot
            .get(&key)
            .and_then(|m| m.get(*t))
            .map(|v| v.iter().filter(|r| !d.exclude.contains(&r.0)).collect())
            .unwrap_or_default();
        if *t == "exotic" {
            rows.retain(|r| r.2.contains('p') || r.2.contains('v'));
        }
        if !rows.is_empty() {
            let w: Vec<f64> = rows
                .iter()
                .map(|r| {
                    if r.2.contains('p') || r.2.contains('v') {
                        3.0
                    } else {
                        1.0
                    }
                })
                .collect();
            let p = rows[rng.choice_weighted(&w)];
            return Some((p.0, p.1.clone(), p.2.clone(), (*t).to_string()));
        }
    }
    None
}

/// fr2 _engram_stage: the stage the first held instance of this engram definition dropped in.
fn engram_stage(c: &Map<String, Json>, engram: i64) -> Option<String> {
    let s = items::state(c)?;
    let (_, e) = items::slots(s)
        .into_iter()
        .find(|(_, e)| e.index == engram && e.iid != 0)?;
    items::item_info(s, e.iid)?
        .get("fr2_stage")?
        .as_str()
        .map(str::to_string)
}

/// fr2 decrypt_reward > items.decrypt_reward -> (the reward, the stage the item is stamped with).
fn decrypt_reward(
    d: &Decrypt,
    f: Option<&crate::econ::fr2::Fr2>,
    c: &Map<String, Json>,
    engram: i64,
    stage: Option<String>,
    rng: &mut PyRandom,
    notes: &mut Vec<(&'static str, Json)>,
) -> (Option<Map<String, Json>>, Option<String>) {
    let klass = c.get("class").and_then(int_of);
    let (Some(f), true) = (f, d.tiered) else {
        return (decrypt_core(d, engram, klass, rng), stage);
    };
    let Some((kind, etier)) = crate::gear::engram_of(engram) else {
        return (decrypt_core(d, engram, klass, rng), stage);
    };
    let slot = engram_slot(kind);
    let tier = pick_tier(f, etier, rng);
    let got = match (&tier, slot) {
        (Some(t), Some(s)) => pick_item(d, s, class_name(klass), t, rng),
        _ => None,
    };
    let Some((index, name, flags, used)) = got else {
        notes.push((
            "fr2_decrypt",
            json!({"engram": engram, "kind": kind, "engram_tier": etier, "rolled_tier": tier,
                                          "result": "no pool entry: the arsenal rule"}),
        ));
        return (decrypt_core(d, engram, klass, rng), stage);
    };
    let pattern = d
        .info
        .get(&index.to_string())
        .and_then(|i| i.get("pattern"))
        .cloned()
        .unwrap_or(Json::Null);
    let stage = engram_stage(c, engram).or(if d.vendor_stage { stage } else { None });
    notes.push(("fr2_decrypt", json!({"engram": engram, "kind": kind, "engram_tier": etier, "rolled_tier": tier, "tier": used,
                                      "index": index, "name": name, "flags": flags, "stage": stage})));
    let mut r = Map::new();
    r.insert("index".into(), json!(index));
    r.insert("slot".into(), json!(slot));
    r.insert("name".into(), json!(name));
    let mut tc = used.clone();
    if let Some(ch) = tc.get_mut(0..1) {
        ch.make_ascii_uppercase();
    }
    r.insert("tier".into(), json!(tc));
    r.insert("pattern".into(), pattern);
    r.insert("group".into(), json!("fr2"));
    (Some(r), stage)
}

// ---- the purchase ---------------------------------------------------------------------------------------------------------

/// The item functions the purchase calls through the prod wrappers, given by the session.
pub trait PurchaseGrants {
    #[allow(clippy::too_many_arguments)]
    fn add_item(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        index: i64,
        equip_slot: Option<i64>,
        pattern: Option<i64>,
        stage: Option<String>,
        purchase: Option<(i64, i64)>,
    ) -> Result<(Changes, Map<String, Json>), String>;
    fn add_stack(
        &mut self,
        c: &mut Map<String, Json>,
        inv: &mut Map<String, Json>,
        index: i64,
        quantity: i64,
        bucket: Option<i64>,
    ) -> Result<(Changes, Map<String, Json>), String>;
}

/// The inputs of one purchase.
pub struct Purchase<'a> {
    pub vendor: &'a Json,
    pub offer: i64,
    pub time_s: i64,
    pub seed: u32,
    pub decrypt_arsenal: bool,
    pub decrypt: &'a Decrypt,
    pub fr2: Option<&'a crate::econ::fr2::Fr2>,
}

/// items.vendor_purchase through the prod wrappers (above). Works on the given character / inventory (the caller passes
/// copies: econ_vendor's atomic restore is the caller dropping them on Err). -> (Changes, note) or the refusal text.
pub fn vendor_purchase(
    p: &Purchase,
    px: &mut PurchaseCtx,
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    g: &mut dyn PurchaseGrants,
) -> Result<(Changes, Map<String, Json>), String> {
    let cat = px.cat;
    let raw = table_purchase(p.vendor, p.offer, p.time_s, p.seed);
    let res = judge(px, c, inv, raw);
    if res.get("ok") != Some(&Json::Bool(true)) {
        return Err(res
            .get("reason")
            .and_then(Json::as_str)
            .unwrap_or("not on sale")
            .to_string());
    }
    // the purchase's stage: fr2 vendor_stage / econ_vendor's judge set "vendor"
    let stage = (p.decrypt.vendor_stage || px.rules.is_some()).then(|| "vendor".to_string());
    let costs: Vec<Json> = res
        .get("costs")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter(|c| {
            c.is_object()
                && c.get("item_index").and_then(int_of).unwrap_or(-1) >= 0
                && c.get("amount").is_some_and(truthy)
        })
        .cloned()
        .collect();
    for cost in &costs {
        let ci = cost.get("item_index").and_then(int_of).unwrap_or(-1);
        let amount = cost.get("amount").and_then(int_of).unwrap_or(0);
        let have = if cat.item_get(ci, "instanced") == Some(&Json::Bool(false)) || ci == GLIMMER {
            crate::gear::stack_total(c, inv, ci)
        } else {
            items::state(c).map_or(0, |s| {
                items::slots(s)
                    .values()
                    .filter(|e| e.index == ci && e.iid != 0)
                    .count() as i64
            })
        };
        if have < amount {
            return Err(format!("price: {amount} of item {ci} needed, {have} owned"));
        }
    }
    let mut reward = Map::new();
    reward.insert(
        "index".into(),
        json!(res.get("item_index").and_then(int_of).unwrap_or(-1)),
    );
    reward.insert(
        "quantity".into(),
        json!(res
            .get("quantity")
            .and_then(int_of)
            .filter(|q| *q != 0)
            .unwrap_or(1)),
    );
    reward.insert("source".into(), json!("the offer"));
    let engram = costs
        .iter()
        .filter_map(|c| c.get("item_index").and_then(int_of))
        .find(|i| crate::gear::engram_of(*i).is_some());
    let mut stage = stage;
    if let (true, Some(e)) = (p.decrypt_arsenal, engram) {
        let mut rng = match p.decrypt.test_seed {
            Some(s) => PyRandom::new(i128::from(s)),
            None => PyRandom::unseeded(),
        };
        let (pick, st) = decrypt_reward(
            p.decrypt,
            p.fr2,
            c,
            e,
            stage.clone(),
            &mut rng,
            &mut px.notes,
        );
        if let Some(pick) = pick {
            stage = st;
            let (kind, tier) = crate::gear::engram_of(e).unwrap_or(("?", "?"));
            reward = Map::new();
            reward.insert(
                "index".into(),
                pick.get("index").cloned().unwrap_or(Json::Null),
            );
            reward.insert("quantity".into(), json!(1));
            reward.insert(
                "pattern".into(),
                pick.get("pattern").cloned().unwrap_or(Json::Null),
            );
            reward.insert(
                "name".into(),
                pick.get("name").cloned().unwrap_or(Json::Null),
            );
            reward.insert(
                "source".into(),
                json!(format!("decrypted {e} ({kind} {tier}) into the arsenal")),
            );
        }
    }
    let mut ch = Changes::default();
    for cost in &costs {
        let ci = cost.get("item_index").and_then(int_of).unwrap_or(-1);
        let amount = cost.get("amount").and_then(int_of).unwrap_or(0);
        ch.merge(crate::gear::take_items(c, inv, cat, ci, amount)?);
    }
    let ri = reward.get("index").and_then(int_of).unwrap_or(-1);
    let rq = reward.get("quantity").and_then(int_of).unwrap_or(1);
    let mut given = Vec::new();
    if cat.item_get(ri, "instanced") == Some(&Json::Bool(false)) {
        let (d, n) = g.add_stack(c, inv, ri, rq, cat.item_get(ri, "bucket").and_then(int_of))?;
        ch.merge(d);
        given.push(Json::Object(n));
    } else {
        for _ in 0..rq {
            let (d, n) = g.add_item(
                c,
                inv,
                ri,
                cat.item_get(ri, "equip_slot").and_then(int_of),
                reward.get("pattern").and_then(int_of),
                stage.clone(),
                Some((px.row, p.offer)),
            )?;
            ch.merge(d);
            given.push(Json::Object(n));
        }
    }
    let mut note = Map::new();
    note.insert(
        "vendor".into(),
        p.vendor.get("index").cloned().unwrap_or(Json::Null),
    );
    note.insert("offer".into(), json!(p.offer));
    note.insert("time".into(), json!(p.time_s));
    note.insert(
        "seed".into(),
        res.get("seed").cloned().unwrap_or(Json::Null),
    );
    note.insert("reward".into(), Json::Object(reward));
    note.insert("costs".into(), Json::Array(costs));
    note.insert("given".into(), Json::Array(given));
    if let Some((idx, qty, quest)) = px.consume {
        ch.merge(crate::gear::take_items(c, inv, cat, idx, qty)?);
        note.insert(
            "consumed".into(),
            json!({"index": idx, "quantity": qty, "quest": quest}),
        );
        px.notes.push(("econ_vendor", json!({"consumed": idx, "quantity": qty, "quest": quest, "row": px.row, "offer": p.offer})));
    }
    Ok((ch, note))
}

/// items.vendor_sell (+ default_shader's keep): the item (or that many of a stack) taken, Glimmer given.
#[allow(clippy::too_many_arguments)]
pub fn vendor_sell(
    c: &mut Map<String, Json>,
    inv: &mut Map<String, Json>,
    cat: &Catalog,
    opts: &items::ItemOptions,
    instanced: bool,
    iid: u64,
    index: i64,
    quantity: Option<i64>,
    glimmer_each: i64,
    g: &mut dyn PurchaseGrants,
) -> Result<(Changes, Map<String, Json>), String> {
    if opts
        .econ
        .default_shader
        .as_ref()
        .is_some_and(|d| d.enabled && d.keep)
    {
        let idx = if instanced {
            let s = items::state(c);
            s.and_then(|s| items::slots(s).into_values().find(|e| e.iid == iid))
                .or_else(|| {
                    items::account_slots(inv)
                        .into_values()
                        .find(|e| e.iid == iid)
                })
                .map_or(index, |e| e.index)
        } else {
            index
        };
        if idx == 3007 {
            return Err(
                "the Default Shader (3007) stays with the character (SHADER-0): it is not sold"
                    .into(),
            );
        }
    }
    let mut q = quantity.filter(|q| *q != 0).unwrap_or(1).max(1);
    let mut index = index;
    let mut ch;
    if instanced {
        items::state_mut(c, true);
        let s = items::state(c).ok_or("no state")?;
        let (slot, e) = items::slots(s)
            .into_iter()
            .find(|(_, e)| e.iid == iid)
            .ok_or_else(|| {
                format!("the character does not own an item with instance id 0x{iid:016x}")
            })?;
        if items::equipped(s).values().any(|v| *v == iid) {
            return Err("the item is worn".into());
        }
        index = e.index;
        let buckets: BTreeSet<i64> = crate::gear::bucket_of_slot(cat, slot).into_iter().collect();
        let only: BTreeSet<u64> = [iid].into_iter().collect();
        ch = crate::gear::remove_unequipped(c, cat, &buckets, Some(&only)).0;
        q = 1;
    } else {
        ch = crate::gear::take_items(c, inv, cat, index, q)?;
    }
    let gl = glimmer_each * q;
    if gl > 0 {
        let (d, _) = g.add_stack(
            c,
            inv,
            GLIMMER,
            gl,
            cat.item_get(GLIMMER, "bucket").and_then(int_of),
        )?;
        ch.merge(d);
    }
    let mut note = Map::new();
    note.insert("index".into(), json!(index));
    note.insert(
        "instance_id".into(),
        if iid != 0 {
            json!(format!("0x{iid:016X}"))
        } else {
            Json::Null
        },
    );
    note.insert("quantity".into(), json!(q));
    note.insert("glimmer".into(), json!(gl));
    Ok((ch, note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_profiles_are_in_tier_order_in_the_file() {
        // pick_tier walks a profile in TIER_KEYS order: the Python walks the file's dict order. Both must agree.
        let p =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../design/economy/economy_fr2.json");
        let doc = read_ordered(&p).expect("economy_fr2.json");
        for (_, prof) in doc
            .get("decrypt")
            .and_then(|d| d.get("profiles"))
            .map(OJson::entries)
            .unwrap_or(&[])
        {
            for (_, dist) in prof.entries() {
                let keys: Vec<usize> = dist
                    .entries()
                    .iter()
                    .filter_map(|(k, _)| TIER_KEYS.iter().position(|t| t == k))
                    .collect();
                assert!(keys.windows(2).all(|w| w[0] < w[1]), "{keys:?}");
            }
        }
    }

    #[test]
    fn rotation_seed_matches_the_dump() {
        // destiny_re/server/vendors_disc.json row 19: period_index 165851, seed 0x0BE1143F (vendor_table.dump's own numbers)
        let v = json!({"period": 180, "offset": 960, "hash": 4269570979u32});
        let idx = cdiv(cdiv(0, 60) + 960, 180);
        assert_eq!(idx, 5);
        let t = (165_851i64 * 180 - 960) * 60;
        assert_eq!(rotation_seed(t, &v, 0xFFFF_FFFF), 0x0BE1_143F);
    }
}
