//! The differential (NOTES_V3 V3-5): two recordings of the same sessions (server A, server B), every server message compared per
//! kind. Replies are matched by (session, connection, request id); everything else by its order among the messages of the same
//! key on the same connection; the lobby's raw bytes as one stream per connection (TCP chunking is not a difference).
//!
//! Normalisation (what differs between two runs of the SAME server, found by the Python-vs-Python self-check):
//! - host / session ids: each run's 0x07 host ids are replaced by a placeholder in every message of that session;
//! - a volatility profile: per key, the byte offsets that differed between two Python runs (times, random keys, ...) and keys whose
//!   every byte is random (the sign-on ticket); built by `profile`, applied by `compare`.

use crate::client::{unhex, Ev};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeyProfile {
    /// byte offsets that are not compared
    pub offsets: BTreeSet<usize>,
    /// the length itself varies between runs of one server
    pub len_varies: bool,
    /// nothing of it is comparable (e.g. random keys)
    pub opaque: bool,
    /// the count per connection varies (timer-driven messages)
    pub count_varies: bool,
    /// kind 5: sensor slots whose row payload is not compared (wall-clock rows such as time of day)
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub slots: BTreeSet<String>,
    /// kind 5: clock rows (the day-cycle Lifetime delta). A message made only of rows on these slots (no authority, no snapshot)
    /// goes to the key `ah:5.clock`: the reference sends one per poll of a wall-clock timer, so their number and their place
    /// among the other kind-5 messages follow wall time (G1, NOTES_G1). Compared like the idle ticks.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub clock_slots: BTreeSet<String>,
    /// kind 5: slots whose INDEX the reference picks by timing (a squad placed on the first free slot of a pool): a row on any
    /// of them matches a row on any other of them at the same place in the row list; the payload is not compared.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub free_slots: BTreeSet<String>,
    /// kind 5: exact rows `<slot>=<bits>:<payload hex>` (`ah5 --slot-hex` prints them as slot=bits:hash:hex) that one server sends and the other need
    /// not: a message made only of such rows goes to the key `ah:5.noop`, its count not compared (an accepted exception; `reason`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub noop_rows: BTreeSet<String>,
    /// the messages are matched as a multiset per connection (an equal message anywhere in the other run), then the rest by
    /// order: for a key whose ORDER differs by an accepted cause (see `reason`) while every message still compares
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unordered: bool,
    /// queuez pushes: a push of root R, version v, that only ONE run has on a connection, and whose previous push of R on that
    /// connection in that run was the EMPTY snapshot (no objects, 25 bytes), is not compared: it fills a peer's empty object
    /// with content where the other server left it empty (E14, G1-13). Pushes both runs have are still compared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fill_empty: bool,
    /// why this key is masked (written by the profile's maintainer; not used by the comparison)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Profile {
    pub keys: BTreeMap<String, KeyProfile>,
    /// server messages that are not replies, sent after this run time (s) are not compared: the replay's window has ended and it
    /// closes every link, so what the servers push while links go away follows the teardown's timing (G1-12)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail_after_s: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FirstDiff {
    pub sess: String,
    pub conn: String,
    pub index: usize,
    pub offset: Option<usize>,
    pub len_a: usize,
    pub len_b: usize,
    pub a: String,
    pub b: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeyReport {
    pub a: usize,
    pub b: usize,
    pub equal: usize,
    pub differs: usize,
    pub missing: usize,
    pub extra: usize,
    pub first: Option<FirstDiff>,
    /// offsets that differed (profile building), capped
    #[serde(skip_serializing_if = "BTreeSet::is_empty", default)]
    pub diff_offsets: BTreeSet<usize>,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub len_differs: bool,
    /// kind 5: slots whose row payload differed
    #[serde(skip_serializing_if = "BTreeSet::is_empty", default)]
    pub diff_slots: BTreeSet<String>,
    #[serde(skip)]
    pub is_ah5: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub count_differs: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffReport {
    pub keys: BTreeMap<String, KeyReport>,
    pub sessions_a: usize,
    pub sessions_b: usize,
}

/// kind-5 idle ticks: compared one by one while both runs have them, their count is not a difference
pub const TICK_KEY: &str = "ah:5.tick";
/// kind-5 messages made only of the profile's `clock_slots` rows: compared like the ticks (G1)
pub const CLOCK_KEY: &str = "ah:5.clock";
/// kind-5 messages made only of the profile's `noop_rows`: their count is not compared (G1)
pub const NOOP_KEY: &str = "ah:5.noop";
type Slot = (String, String, String); // (sess, conn, key)
type Replies = BTreeMap<(String, String, u32), (String, Item)>; // (sess, conn, request id) -> (key, reply)

struct Item {
    bytes: Vec<u8>,
}

/// Every server message of a recording, grouped and normalised.
fn collect(
    evs: &[Ev],
    p5: Option<&KeyProfile>,
    tail_after_s: Option<f64>,
) -> (BTreeMap<Slot, Vec<Item>>, Replies) {
    // the run's host ids per session
    let mut hosts: HashMap<&str, Vec<[u8; 8]>> = HashMap::new();
    for e in evs.iter().filter(|e| e.dir == "s2c" && e.key == "bap:0x07") {
        let b = unhex(&e.hex);
        if b.len() >= 9 {
            let mut h = [0u8; 8];
            h.copy_from_slice(&b[1..9]);
            hosts.entry(&e.sess).or_default().push(h);
        }
    }
    let mut seq: BTreeMap<Slot, Vec<Item>> = BTreeMap::new();
    let mut replies: Replies = BTreeMap::new();
    let mut raw: BTreeMap<Slot, Vec<u8>> = BTreeMap::new();
    for e in evs.iter().filter(|e| e.dir == "s2c") {
        let mut b = normalise(&e.key, unhex(&e.hex));
        if let Some(hs) = hosts.get(e.sess.as_str()) {
            mask_hosts(&mut b, hs);
        }
        if e.key == "raw" {
            raw.entry((e.sess.clone(), e.conn.clone(), e.key.clone()))
                .or_default()
                .extend(b);
        } else if let (Some(id), Some(_)) = (e.id, e.status) {
            replies.insert(
                (e.sess.clone(), e.conn.clone(), id),
                (e.key.clone(), Item { bytes: b }),
            );
        } else if tail_after_s.is_some_and(|t| e.t > t) {
            continue;
        } else {
            // the instance clock's idle ticks (epoch + time only): their number depends on wall time, not on the logic
            let parsed = if e.key == "ah:5" { ah5(&b) } else { None };
            let clock = |x: &Ah5| {
                x.0 == [x.0[0], 0]
                    && !x.1.is_empty()
                    && p5.is_some_and(|p| x.1.iter().all(|r| p.clock_slots.contains(&r.0)))
            };
            let noop = |x: &Ah5| {
                !x.1.is_empty()
                    && p5.is_some_and(|p| {
                        !p.noop_rows.is_empty()
                            && x.1.iter().all(|r| p.noop_rows.contains(&row_text(r)))
                    })
            };
            let key = match &parsed {
                Some(x) if x.0.len() == 2 && x.1.is_empty() => TICK_KEY.to_string(),
                Some(x) if x.0 == [x.0[0], 0] && noop(x) => NOOP_KEY.to_string(),
                Some(x) if clock(x) => CLOCK_KEY.to_string(),
                _ => push_family_key(&e.key, &b),
            };
            seq.entry((e.sess.clone(), e.conn.clone(), key))
                .or_default()
                .push(Item { bytes: b });
        }
    }
    for (k, b) in raw {
        seq.insert(k, vec![Item { bytes: b }]);
    }
    (seq, replies)
}

/// The server's queuez pushes (bap:0x7B) keyed by family: `bap:0x7B/f<family>`, family = the push's u32 at +4. Pushes of
/// different families are timed by different ticks in the Python and interleave differently from run to run (X2's self-check,
/// replay_runs/selfcheck8): matched by order within one family they line up; matched within one key they did not.
pub fn push_family_key(key: &str, b: &[u8]) -> String {
    if key == "bap:0x7B" && b.len() >= 8 {
        format!("bap:0x7B/f{}", u32::from_be_bytes([b[4], b[5], b[6], b[7]]))
    } else {
        key.to_string()
    }
}

/// Values that are the clock, not the server's logic (VERIFIED by the Python-vs-Python self-check, NOTES_V3 V3-5):
/// - kind 5 (sensor_auth_update): `activity_time` (ms of the instance's clock) is zeroed: the body is parsed with frontier-ah and
///   re-encoded with time 0, so the rest of the update (epoch, authority, rows) still compares bit for bit.
/// - the sign-on reply: a random ticket (keys, token) and the expiry time; only its length is compared.
pub fn normalise(key: &str, mut b: Vec<u8>) -> Vec<u8> {
    use frontier_ah::envelope::{build_host_notification, parse_host_notification, HOST_HEADER};
    match key {
        "ah:5" => {
            let Ok(schema) = frontier_codec::Schema::embedded() else {
                return b;
            };
            let Ok(n) = parse_host_notification(&b) else {
                return b;
            };
            let Ok(mut u) = frontier_ah::sensor::parse_sensor_auth_update(schema, n.body) else {
                return b;
            };
            u.activity_time = 0;
            match u
                .encode(schema)
                .and_then(|body| build_host_notification(n.session, n.kind, &body))
            {
                Ok(v) if v.len() >= HOST_HEADER => v,
                _ => b,
            }
        }
        k if k.starts_with("http:/SignOn") => {
            b.iter_mut().for_each(|x| *x = 0);
            b
        }
        _ => b,
    }
}

/// The placeholder for a host id: 8 bytes "HOSTIDnn" (nn = which host of the session).
fn mask_hosts(b: &mut [u8], hosts: &[[u8; 8]]) {
    if b.len() < 8 {
        return;
    }
    let mut i = 0;
    while i + 8 <= b.len() {
        if let Some(k) = hosts.iter().position(|h| b[i..i + 8] == h[..]) {
            b[i..i + 8].copy_from_slice(&[
                b'H',
                b'O',
                b'S',
                b'T',
                b'I',
                b'D',
                b'0' + (k / 10 % 10) as u8,
                b'0' + (k % 10) as u8,
            ]);
            i += 8;
        } else {
            i += 1;
        }
    }
}

fn snippet(b: &[u8], at: usize) -> String {
    let lo = at.saturating_sub(4);
    let hi = (at + 12).min(b.len());
    crate::client::hex(&b[lo.min(hi)..hi])
}

fn ah5_of(kr: &KeyReport, b: &[u8]) -> Option<Ah5> {
    if kr.is_ah5 {
        ah5(b)
    } else {
        None
    }
}

/// kind 5 compared as a structure: epoch, authority part, snapshot flag, the row list (slots in order), each row's payload bits
/// unless its slot is volatile. -> None when a body does not parse (then bytes are compared).
type Ah5 = (Vec<u8>, Vec<(String, Vec<u8>)>);

/// A row as `<slot>=<bits>:<payload hex>` (the form of `ah5 --slot-hex` and of the profile's `noop_rows`).
fn row_text(r: &(String, Vec<u8>)) -> String {
    let bits =
        r.1.get(..4)
            .map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    format!(
        "{}={}:{}",
        r.0,
        bits,
        crate::client::hex(r.1.get(4..).unwrap_or(&[]))
    )
}
fn ah5(b: &[u8]) -> Option<Ah5> {
    let schema = frontier_codec::Schema::embedded().ok()?;
    let n = frontier_ah::envelope::parse_host_notification(b).ok()?;
    let u = frontier_ah::sensor::parse_sensor_auth_update(schema, n.body).ok()?;
    let mut head = vec![u.epoch, u.snapshot as u8];
    if let Some(a) = &u.authority {
        head.extend(a.promote.to_be_bytes());
        if let Some(t) = &a.table {
            head.extend(&t.bytes);
        }
    }
    let rows = u
        .rows
        .iter()
        .map(|r| {
            let mut v = (r.payload.bit_len() as u32).to_be_bytes().to_vec();
            v.extend(r.payload.to_bytes());
            (
                format!(
                    "{:08X}/{}/{}",
                    r.slot.bundle, r.slot.slot_type, r.slot.index
                ),
                v,
            )
        })
        .collect();
    Some((head, rows))
}

/// One line per kind-5 message of a recording (G1's diagnostic for ah:5 differences): run time, session, connection, epoch,
/// activity time, snapshot flag, then each row as `slot=<bits>:<fnv32 of the payload>`; idle ticks are left out.
pub fn ah5_dump(
    evs: &[Ev],
    sess: Option<&str>,
    conn: Option<&str>,
    slot_hex: Option<&str>,
) -> Vec<String> {
    let Ok(schema) = frontier_codec::Schema::embedded() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in evs.iter().filter(|e| e.dir == "s2c" && e.key == "ah:5") {
        if sess.is_some_and(|s| s != e.sess) || conn.is_some_and(|c| c != e.conn) {
            continue;
        }
        let b = unhex(&e.hex);
        let Ok(n) = frontier_ah::envelope::parse_host_notification(&b) else {
            out.push(format!(
                "{:.3} {} {} unparsed len {}",
                e.t,
                e.sess,
                e.conn,
                b.len()
            ));
            continue;
        };
        let Ok(u) = frontier_ah::sensor::parse_sensor_auth_update(schema, n.body) else {
            out.push(format!(
                "{:.3} {} {} unparsed body len {}",
                e.t,
                e.sess,
                e.conn,
                b.len()
            ));
            continue;
        };
        if u.rows.is_empty() && u.authority.is_none() && !u.snapshot {
            continue;
        }
        let rows: Vec<String> = u
            .rows
            .iter()
            .map(|r| {
                let bytes = r.payload.to_bytes();
                let h = bytes.iter().fold(0x811C9DC5u32, |h, x| {
                    (h ^ *x as u32).wrapping_mul(0x0100_0193)
                });
                let name = format!(
                    "{:08X}/{}/{}",
                    r.slot.bundle, r.slot.slot_type, r.slot.index
                );
                let hex = if slot_hex == Some(name.as_str()) {
                    format!(":{}", crate::client::hex(&bytes))
                } else {
                    String::new()
                };
                format!("{name}={}:{h:08x}{hex}", r.payload.bit_len())
            })
            .collect();
        out.push(format!(
            "{:.3} {} {} e{} t{} snap{} auth{} rows{} {}",
            e.t,
            e.sess,
            e.conn,
            u.epoch,
            u.activity_time,
            u.snapshot as u8,
            u.authority.is_some() as u8,
            u.rows.len(),
            rows.join(" ")
        ));
    }
    out
}

fn compare_ah5(
    kr: &mut KeyReport,
    p: Option<&KeyProfile>,
    a: &Ah5,
    b: &Ah5,
    at: (&str, &str, usize),
) {
    let mut why: Option<String> = None;
    let free = |s: &String| p.is_some_and(|p| p.free_slots.contains(s));
    let same_slot = |x: &String, y: &String| x == y || (free(x) && free(y));
    if a.0 != b.0 {
        why = Some("epoch / authority / snapshot".into());
    } else if a.1.len() != b.1.len() || a.1.iter().zip(&b.1).any(|(x, y)| !same_slot(&x.0, &y.0)) {
        let at =
            a.1.iter()
                .zip(&b.1)
                .position(|(x, y)| !same_slot(&x.0, &y.0));
        why = Some(match at {
            Some(i) => format!(
                "row slots {} / {}: #{i} {} / {}",
                a.1.len(),
                b.1.len(),
                a.1[i].0,
                b.1[i].0
            ),
            None => format!("row slots {} / {}", a.1.len(), b.1.len()),
        });
    } else {
        for (x, y) in a.1.iter().zip(&b.1) {
            if x.1 != y.1 && !p.is_some_and(|p| p.slots.contains(&x.0)) && !free(&x.0) {
                if kr.diff_slots.len() < 256 {
                    kr.diff_slots.insert(x.0.clone());
                }
                why.get_or_insert(format!("row {}", x.0));
            }
        }
    }
    match why {
        None => kr.equal += 1,
        Some(w) => {
            kr.differs += 1;
            if kr.first.is_none() {
                kr.first = Some(FirstDiff {
                    sess: at.0.into(),
                    conn: at.1.into(),
                    index: at.2,
                    offset: None,
                    len_a: a.1.len(),
                    len_b: b.1.len(),
                    a: w,
                    b: String::new(),
                });
            }
        }
    }
}

fn compare_one(
    kr: &mut KeyReport,
    p: Option<&KeyProfile>,
    a: &[u8],
    b: &[u8],
    at: (&str, &str, usize),
) {
    if let (Some(x), Some(y)) = (ah5_of(kr, a), ah5_of(kr, b)) {
        return compare_ah5(kr, p, &x, &y, at);
    }
    if p.is_some_and(|p| p.opaque) {
        kr.equal += 1;
        return;
    }
    let ignore = |i: usize| p.is_some_and(|p| p.offsets.contains(&i));
    let mut first = None;
    for i in 0..a.len().min(b.len()) {
        if a[i] != b[i] && !ignore(i) {
            if kr.diff_offsets.len() < 4096 {
                kr.diff_offsets.insert(i);
            }
            first.get_or_insert(i);
        }
    }
    let len_bad = a.len() != b.len() && !p.is_some_and(|p| p.len_varies);
    if a.len() != b.len() {
        kr.len_differs = true;
    }
    if first.is_none() && !len_bad {
        kr.equal += 1;
        return;
    }
    kr.differs += 1;
    if kr.first.is_none() {
        let off = first.unwrap_or(a.len().min(b.len()));
        kr.first = Some(FirstDiff {
            sess: at.0.into(),
            conn: at.1.into(),
            index: at.2,
            offset: Some(off),
            len_a: a.len(),
            len_b: b.len(),
            a: snippet(a, off),
            b: snippet(b, off),
        });
    }
}

pub fn compare(a: &[Ev], b: &[Ev], profile: &Profile) -> DiffReport {
    let p5 = profile.keys.get("ah:5");
    let (sa, ra) = collect(a, p5, profile.tail_after_s);
    let (sb, rb) = collect(b, p5, profile.tail_after_s);
    let mut rep = DiffReport {
        sessions_a: a.iter().map(|e| &e.sess).collect::<BTreeSet<_>>().len(),
        sessions_b: b.iter().map(|e| &e.sess).collect::<BTreeSet<_>>().len(),
        ..DiffReport::default()
    };
    for (k, (key, ia)) in &ra {
        let p = profile.keys.get(key);
        let kr = rep.keys.entry(key.clone()).or_default();
        kr.a += 1;
        match rb.get(k) {
            Some((_, ib)) => {
                kr.b += 1;
                compare_one(kr, p, &ia.bytes, &ib.bytes, (&k.0, &k.1, k.2 as usize));
            }
            None => kr.missing += 1,
        }
    }
    for (k, (key, _)) in &rb {
        if !ra.contains_key(k) {
            let kr = rep.keys.entry(key.clone()).or_default();
            kr.b += 1;
            kr.extra += 1;
        }
    }
    let slots: BTreeSet<&Slot> = sa.keys().chain(sb.keys()).collect();
    for slot in slots {
        // the clock messages are kind-5 rows: compared as a structure under ah:5's profile
        let p = if slot.2 == CLOCK_KEY || slot.2 == NOOP_KEY {
            p5
        } else {
            profile.keys.get(&slot.2)
        };
        let kr = rep.keys.entry(slot.2.clone()).or_default();
        kr.is_ah5 = slot.2 == "ah:5" || slot.2 == CLOCK_KEY || slot.2 == NOOP_KEY;
        let va = sa.get(slot).map(Vec::as_slice).unwrap_or(&[]);
        let vb = sb.get(slot).map(Vec::as_slice).unwrap_or(&[]);
        let fill = p.is_some_and(|p| p.fill_empty);
        let (oa, ob) = if fill {
            fill_ins(va, vb)
        } else {
            (Vec::new(), Vec::new())
        };
        let (va, vb): (Vec<&Item>, Vec<&Item>) = if fill {
            (oa.iter().collect(), ob.iter().collect())
        } else {
            (va.iter().collect(), vb.iter().collect())
        };
        kr.a += va.len();
        kr.b += vb.len();
        if va.len() != vb.len() {
            kr.count_differs = true;
        }
        let both = va.len().min(vb.len());
        if p.is_some_and(|p| p.unordered) {
            // equal pairs first (wherever they are), then what is left by order
            let mut used = vec![false; vb.len()];
            let mut rest_a = Vec::new();
            for (i, x) in va.iter().enumerate() {
                let hit = (0..vb.len()).find(|&j| {
                    !used[j] && {
                        let mut t = KeyReport::default();
                        compare_one(&mut t, p, &x.bytes, &vb[j].bytes, (&slot.0, &slot.1, i));
                        t.equal == 1
                    }
                });
                match hit {
                    Some(j) => {
                        used[j] = true;
                        compare_one(kr, p, &x.bytes, &vb[j].bytes, (&slot.0, &slot.1, i));
                    }
                    None => rest_a.push(i),
                }
            }
            let rest_b: Vec<usize> = (0..vb.len()).filter(|j| !used[*j]).collect();
            for (i, j) in rest_a.iter().zip(&rest_b) {
                compare_one(kr, p, &va[*i].bytes, &vb[*j].bytes, (&slot.0, &slot.1, *i));
            }
        } else {
            for i in 0..both {
                compare_one(kr, p, &va[i].bytes, &vb[i].bytes, (&slot.0, &slot.1, i));
            }
        }
        if !p.is_some_and(|p| p.count_varies)
            && slot.2 != TICK_KEY
            && slot.2 != CLOCK_KEY
            && slot.2 != NOOP_KEY
        {
            kr.missing += va.len() - both;
            kr.extra += vb.len() - both;
        }
    }
    rep
}

/// (root, version) of a queuez push: `+8` u64 root, `+16` u32 version; `empty` = a snapshot without objects (25 bytes).
fn push_root_version(b: &[u8]) -> Option<([u8; 8], u32, bool)> {
    let root: [u8; 8] = b.get(8..16)?.try_into().ok()?;
    let v = u32::from_be_bytes(b.get(16..20)?.try_into().ok()?);
    Some((root, v, b.len() == 25))
}

/// `fill_empty` (E14): each run's pushes on one connection with the fill-ins of an EMPTY peer object normalised away:
/// - an empty snapshot (R, v) directly followed (among R's pushes) by a content push (R, v + 1) whose body equals the other run's
///   content push (R, v) counts as that one push (version v): one server sent the content at once, the other a moment later;
/// - after an empty snapshot of R, a push of R that the other run does not have (same version) is left out, until a push of R
///   that both runs have.
fn fill_ins(a: &[Item], b: &[Item]) -> (Vec<Item>, Vec<Item>) {
    // (root, snapshot epoch, version): a snapshot (flag byte +20 = 1) restarts a root's versions, so the epoch keeps them apart
    type Key = ([u8; 8], u32, u32);
    let keyed = |v: &[Item]| -> Vec<Option<(Key, bool)>> {
        let mut epoch: HashMap<[u8; 8], u32> = HashMap::new();
        v.iter()
            .map(|i| {
                let (r, n, empty) = push_root_version(&i.bytes)?;
                let e = epoch.entry(r).or_default();
                if i.bytes.get(20) == Some(&1) {
                    *e += 1;
                }
                Some(((r, *e, n), empty))
            })
            .collect()
    };
    type Seen = HashMap<Key, (bool, Vec<u8>, Vec<u8>)>; // (empty, body, the push)
    let index = |v: &[Item], ks: &[Option<(Key, bool)>]| -> Seen {
        v.iter()
            .zip(ks)
            .filter_map(|(i, k)| k.map(|(k, e)| (k, (e, body_of(&i.bytes), i.bytes.clone()))))
            .collect()
    };
    let (ka, kb) = (keyed(a), keyed(b));
    let (ia, ib) = (index(a, &ka), index(b, &kb));
    let norm = |v: &[Item], ks: &[Option<(Key, bool)>], other: &Seen| -> Vec<Item> {
        let mut out = Vec::new();
        let mut tainted: HashMap<[u8; 8], bool> = HashMap::new();
        let mut skip = vec![false; v.len()];
        for (k, it) in v.iter().enumerate() {
            if skip[k] {
                continue;
            }
            let Some((key, empty)) = ks[k] else {
                out.push(Item {
                    bytes: it.bytes.clone(),
                });
                continue;
            };
            let r = key.0;
            if empty {
                let next = (k + 1..v.len()).find(|&j| ks[j].is_some_and(|x| x.0 .0 == r));
                let fill = next.filter(|&j| {
                    ks[j].is_some_and(|x| x.0 == (r, key.1, key.2 + 1) && !x.1)
                        && other
                            .get(&key)
                            .is_some_and(|(oe, ob, _)| !oe && *ob == body_of(&v[j].bytes))
                });
                if let Some(j) = fill {
                    // stands for the other run's push (R, v), which it equals apart from version / flag
                    let f = other.get(&key).map(|x| x.2.clone()).unwrap_or_default();
                    out.push(Item { bytes: f });
                    skip[j] = true;
                    tainted.insert(r, false);
                    continue;
                }
                tainted.insert(r, true);
                out.push(Item {
                    bytes: it.bytes.clone(),
                });
                continue;
            }
            let shared = other.contains_key(&key);
            if tainted.get(&r).copied().unwrap_or(false) && !shared {
                continue;
            }
            if shared {
                tainted.insert(r, false);
            }
            out.push(Item {
                bytes: it.bytes.clone(),
            });
        }
        out
    };
    (norm(a, &ka, &ib), norm(b, &kb, &ia))
}

/// A queuez push without its version (bytes 16..20) and its snapshot / delta flag (byte 20): the late content may come as a delta.
fn body_of(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    if v.len() >= 21 {
        v[16..21].fill(0);
    }
    v
}

/// A volatility profile from a self-check (two runs of one server): every offset that differed is volatile; a key whose
/// differences cover more than half its bytes is opaque.
pub fn profile_from(rep: &DiffReport, a: &[Ev]) -> Profile {
    let mut max_len: HashMap<String, usize> = HashMap::new();
    for e in a.iter().filter(|e| e.dir == "s2c") {
        let k = if e.key == "bap:0x7B" {
            push_family_key(&e.key, &unhex(&e.hex))
        } else {
            e.key.clone()
        };
        let m = max_len.entry(k).or_default();
        *m = (*m).max(e.len);
    }
    let mut p = Profile::default();
    for (k, kr) in &rep.keys {
        let len = max_len.get(k.as_str()).copied().unwrap_or(0).max(1);
        let kp = KeyProfile {
            offsets: kr.diff_offsets.clone(),
            len_varies: kr.len_differs,
            opaque: kr.diff_offsets.len() * 2 > len,
            count_varies: kr.count_differs,
            slots: kr.diff_slots.clone(),
            clock_slots: BTreeSet::new(),
            free_slots: BTreeSet::new(),
            noop_rows: BTreeSet::new(),
            unordered: false,
            fill_empty: false,
            reason: None,
        };
        if !kp.offsets.is_empty() || kp.len_varies || kp.count_varies || !kp.slots.is_empty() {
            p.keys.insert(k.clone(), kp);
        }
    }
    p
}

/// Merges another self-check's profile into this one.
pub fn merge_profile(p: &mut Profile, q: &Profile) {
    for (k, v) in &q.keys {
        let e = p.keys.entry(k.clone()).or_default();
        e.offsets.extend(v.offsets.iter().copied());
        e.len_varies |= v.len_varies;
        e.opaque |= v.opaque;
        e.count_varies |= v.count_varies;
        e.slots.extend(v.slots.iter().cloned());
        e.clock_slots.extend(v.clock_slots.iter().cloned());
        e.free_slots.extend(v.free_slots.iter().cloned());
        e.noop_rows.extend(v.noop_rows.iter().cloned());
    }
}

pub fn summary_text(rep: &DiffReport, a_name: &str, b_name: &str) -> String {
    let mut s = format!(
        "differential {a_name} vs {b_name}: sessions {} / {}\n{:<14} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}  first difference\n",
        rep.sessions_a, rep.sessions_b, "key", "A", "B", "equal", "differs", "missing", "extra"
    );
    let mut clean = 0;
    for (k, r) in &rep.keys {
        if r.differs == 0 && r.missing == 0 && r.extra == 0 {
            clean += 1;
        }
        let first = r
            .first
            .as_ref()
            .map(|f| {
                format!(
                    "{} {} #{} @{} len {}/{} {} | {}",
                    f.sess,
                    f.conn,
                    f.index,
                    f.offset.unwrap_or(0),
                    f.len_a,
                    f.len_b,
                    f.a,
                    f.b
                )
            })
            .unwrap_or_default();
        s += &format!(
            "{:<14} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}  {}{}\n",
            k,
            r.a,
            r.b,
            r.equal,
            r.differs,
            r.missing,
            r.extra,
            if r.count_differs {
                "[count differs] "
            } else {
                ""
            },
            first
        );
    }
    s += &format!("keys clean: {clean} / {}\n", rep.keys.len());
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(sess: &str, conn: &str, key: &str, id: Option<u32>, hex: &str) -> Ev {
        Ev {
            t: 0.0,
            wall_us: 0,
            sess: sess.into(),
            conn: conn.into(),
            port: 1,
            dir: "s2c".into(),
            key: key.into(),
            id,
            n: None,
            status: id.map(|_| 200),
            len: hex.len() / 2,
            hex: hex.into(),
            lat_ms: None,
            note: None,
        }
    }

    #[test]
    fn queuez_pushes_are_keyed_by_family() {
        // two runs: the same family-4 and family-2 pushes in a different interleave compare equal per family
        let mk = |sess: &str, fam: u8, tail: u8| {
            ev(
                sess,
                "c",
                "bap:0x7B",
                None,
                &format!("000000010000000{fam}00{tail:02x}"),
            )
        };
        let a = vec![mk("s", 4, 1), mk("s", 2, 7), mk("s", 4, 2)];
        let b = vec![mk("s", 2, 7), mk("s", 4, 1), mk("s", 4, 2)];
        let r = compare(&a, &b, &Profile::default());
        assert_eq!(r.keys["bap:0x7B/f4"].equal, 2);
        assert_eq!(r.keys["bap:0x7B/f2"].equal, 1);
        assert!(!r.keys.contains_key("bap:0x7B"));
        assert_eq!(push_family_key("bap:0x7B", &[0, 0, 0]), "bap:0x7B");
    }

    #[test]
    fn equal_differs_missing_extra() {
        let a = vec![
            ev("s", "c", "ws:503", Some(3), "01f70001"),
            ev("s", "c", "ah:5", None, "aa"),
            ev("s", "c", "ah:5", None, "bb"),
            ev("s", "c", "bap:0x13", Some(4), "08011001"),
        ];
        let b = vec![
            ev("s", "c", "ws:503", Some(3), "01f70002"),
            ev("s", "c", "ah:5", None, "aa"),
            ev("s", "c", "push", None, "00"),
        ];
        let r = compare(&a, &b, &Profile::default());
        let w = &r.keys["ws:503"];
        assert_eq!((w.equal, w.differs), (0, 1));
        assert_eq!(w.first.as_ref().unwrap().offset, Some(3));
        let k5 = &r.keys["ah:5"];
        assert_eq!((k5.equal, k5.missing, k5.count_differs), (1, 1, true));
        assert_eq!(r.keys["bap:0x13"].missing, 1);
        assert_eq!(r.keys["push"].extra, 1);
        // the profile from this pair masks offset 3 of ws:503 and the count of ah:5
        let p = profile_from(&r, &a);
        let r2 = compare(&a, &b, &p);
        assert_eq!(r2.keys["ws:503"].equal, 1);
        assert_eq!(r2.keys["ah:5"].missing, 0);
        assert!(summary_text(&r2, "A", "B").contains("ws:503"));
    }

    fn tick(epoch: u8, time: u32) -> String {
        let schema = frontier_codec::Schema::embedded().unwrap();
        let body = frontier_ah::sensor::SensorAuthUpdate::idle(epoch, time)
            .encode(schema)
            .unwrap();
        crate::client::hex(&frontier_ah::envelope::build_host_notification(7, 5, &body).unwrap())
    }

    #[test]
    fn kind5_clock_and_tick_counts_are_not_differences() {
        let a = vec![
            ev("s", "c", "ah:5", None, &tick(1, 100)),
            ev("s", "c", "ah:5", None, &tick(1, 200)),
        ];
        let b = vec![ev("s", "c", "ah:5", None, &tick(1, 999))];
        let r = compare(&a, &b, &Profile::default());
        let t = &r.keys[TICK_KEY];
        assert_eq!((t.equal, t.differs, t.missing), (1, 0, 0));
        let c = vec![ev("s", "c", "ah:5", None, &tick(2, 100))];
        assert_eq!(
            compare(&a[..1], &c, &Profile::default()).keys[TICK_KEY].differs,
            1,
            "the epoch is compared"
        );
    }

    fn rows(time: u32, rows: &[(i16, u64)]) -> String {
        let schema = frontier_codec::Schema::embedded().unwrap();
        let mut u = frontier_ah::sensor::SensorAuthUpdate::idle(1, time);
        for (i, v) in rows {
            let mut w = frontier_codec::BitWriter::new();
            w.write(*v, 16).unwrap();
            u.rows.push(frontier_ah::sensor::SensorRow {
                slot: frontier_ah::bodies::SlotRef::new(0xD7F6_8DA0, 1, *i),
                payload: w,
            });
        }
        let body = u.encode(schema).unwrap();
        crate::client::hex(&frontier_ah::envelope::build_host_notification(7, 5, &body).unwrap())
    }

    #[test]
    fn kind5_clock_messages_and_free_slots() {
        // A: beat (slots 29, 45), clock, clock, squad 17 / B: clock, beat (slots 29, 31), squad 17
        let a = vec![
            ev("s", "c", "ah:5", None, &rows(10, &[(29, 1), (45, 2)])),
            ev("s", "c", "ah:5", None, &rows(11, &[(113, 5)])),
            ev("s", "c", "ah:5", None, &rows(12, &[(113, 6)])),
            ev("s", "c", "ah:5", None, &rows(13, &[(17, 9)])),
        ];
        let b = vec![
            ev("s", "c", "ah:5", None, &rows(10, &[(113, 7)])),
            ev("s", "c", "ah:5", None, &rows(11, &[(29, 1), (31, 3)])),
            ev("s", "c", "ah:5", None, &rows(12, &[(17, 9)])),
        ];
        // without the profile the clock rows break the order: every message differs
        let r = compare(&a, &b, &Profile::default());
        assert_eq!(r.keys["ah:5"].equal, 0);
        let mut p = Profile::default();
        let k = p.keys.entry("ah:5".into()).or_default();
        k.clock_slots.insert("D7F68DA0/1/113".into());
        let r = compare(&a, &b, &p);
        let c = &r.keys[CLOCK_KEY];
        assert_eq!(
            (c.a, c.b, c.differs, c.missing, c.extra),
            (2, 1, 1, 0, 0),
            "values differ, the count does not count"
        );
        assert_eq!(
            (r.keys["ah:5"].equal, r.keys["ah:5"].differs),
            (1, 1),
            "squad 17 equal, the beat's slot 45 / 31 not"
        );
        let k = p.keys.get_mut("ah:5").unwrap();
        k.slots.insert("D7F68DA0/1/113".into());
        k.free_slots
            .extend(["D7F68DA0/1/31".to_string(), "D7F68DA0/1/45".to_string()]);
        let r = compare(&a, &b, &p);
        assert_eq!(r.keys[CLOCK_KEY].differs, 0);
        assert_eq!(r.keys["ah:5"].equal, 2);
        // noop rows: A's extra squad-17 message (exact payload) is not a difference when listed
        let mut a2 = a.clone();
        a2.push(ev("s", "c", "ah:5", None, &rows(14, &[(17, 4)])));
        assert_eq!(compare(&a2, &b, &p).keys["ah:5"].missing, 1);
        p.keys
            .get_mut("ah:5")
            .unwrap()
            .noop_rows
            .insert("D7F68DA0/1/17=16:0004".into());
        let r = compare(&a2, &b, &p);
        assert_eq!((r.keys["ah:5"].missing, r.keys[NOOP_KEY].a), (0, 1));
        // a free slot never matches a slot outside the pool
        let c = vec![ev("s", "c", "ah:5", None, &rows(10, &[(29, 1), (33, 2)]))];
        assert_eq!(compare(&a[..1], &c, &p).keys["ah:5"].differs, 1);
    }

    #[test]
    fn fill_ins_of_an_empty_peer_object() {
        // root 0x..AA: empty snapshot (25 bytes) then, in B only, version 2 with content
        let push =
            |v: u8, body: &str| format!("000000010000000200000000000000AA000000{v:02x}{body}");
        let empty = push(1, "0100000000");
        let full = push(2, "00000000013e3ace7401000000000000");
        let a = vec![ev("s", "c", "bap:0x7B", None, &empty)];
        let b = vec![
            ev("s", "c", "bap:0x7B", None, &empty),
            ev("s", "c", "bap:0x7B", None, &full),
        ];
        assert_eq!(empty.len() / 2, 25);
        let r = compare(&a, &b, &Profile::default());
        assert_eq!(r.keys["bap:0x7B/f2"].extra, 1);
        let mut p = Profile::default();
        p.keys.entry("bap:0x7B/f2".into()).or_default().fill_empty = true;
        let r = compare(&a, &b, &p);
        assert_eq!(
            (r.keys["bap:0x7B/f2"].equal, r.keys["bap:0x7B/f2"].extra),
            (1, 0)
        );
        // one run: content at once (v1); the other: empty v1 then the same content as v2 -> equal
        let c1 = push(1, "01000000013e3ace7401000000000000");
        let r = compare(
            &[ev("s", "c", "bap:0x7B", None, &c1)],
            &[
                ev("s", "c", "bap:0x7B", None, &empty),
                ev("s", "c", "bap:0x7B", None, &full),
            ],
            &p,
        );
        assert_eq!(
            (
                r.keys["bap:0x7B/f2"].equal,
                r.keys["bap:0x7B/f2"].a,
                r.keys["bap:0x7B/f2"].b
            ),
            (1, 1, 1)
        );
        // after a fill-in, the filler's later one-sided versions are left out too
        let full3 = push(3, "00000000013e3ace7401000000000009");
        let b3 = vec![
            ev("s", "c", "bap:0x7B", None, &empty),
            ev("s", "c", "bap:0x7B", None, &full),
            ev("s", "c", "bap:0x7B", None, &full3),
        ];
        let r = compare(&a, &b3, &p);
        assert_eq!(
            (r.keys["bap:0x7B/f2"].equal, r.keys["bap:0x7B/f2"].extra),
            (1, 0)
        );
        // a push both runs have is still compared
        let b2 = vec![
            ev("s", "c", "bap:0x7B", None, &empty),
            ev(
                "s",
                "c",
                "bap:0x7B",
                None,
                &push(2, "00000000013e3ace7401000000000001"),
            ),
        ];
        let a2 = vec![
            ev("s", "c", "bap:0x7B", None, &empty),
            ev("s", "c", "bap:0x7B", None, &full),
        ];
        assert_eq!(compare(&a2, &b2, &p).keys["bap:0x7B/f2"].differs, 1);
    }

    #[test]
    fn pushes_after_the_window_are_not_compared() {
        let mut late = ev("s", "c", "ah:11", None, "01");
        late.t = 301.0;
        let a = vec![ev("s", "c", "ah:11", None, "00")];
        let b = vec![ev("s", "c", "ah:11", None, "00"), late];
        assert_eq!(compare(&a, &b, &Profile::default()).keys["ah:11"].extra, 1);
        let p = Profile {
            tail_after_s: Some(300.0),
            ..Profile::default()
        };
        let r = compare(&a, &b, &p);
        assert_eq!((r.keys["ah:11"].equal, r.keys["ah:11"].extra), (1, 0));
    }

    #[test]
    fn host_ids_and_raw_chunks_are_normalised() {
        let a = vec![
            ev("s", "c", "bap:0x07", Some(1), "020300000000000001aa"),
            ev("s", "c", "ah:4", None, "000300000000000001ff"),
            ev("s", "l", "raw", None, "0102"),
            ev("s", "l", "raw", None, "03"),
        ];
        let b = vec![
            ev("s", "c", "bap:0x07", Some(1), "020300000000000002aa"),
            ev("s", "c", "ah:4", None, "000300000000000002ff"),
            ev("s", "l", "raw", None, "01"),
            ev("s", "l", "raw", None, "0203"),
        ];
        let r = compare(&a, &b, &Profile::default());
        assert!(
            r.keys
                .values()
                .all(|k| k.differs == 0 && k.missing == 0 && k.extra == 0),
            "{r:?}"
        );
    }
}

#[cfg(test)]
mod probe {
    /// `REPLIES=<replies.jsonl> cargo test -p frontier-replay probe_ah5 -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn probe_ah5() {
        let path = std::env::var("REPLIES").unwrap_or_default();
        let evs = crate::metrics::read_events(std::path::Path::new(&path)).unwrap_or_default();
        for e in evs
            .iter()
            .filter(|e| e.key == "ah:5" && e.len > 100)
            .take(3)
        {
            let b = crate::client::unhex(&e.hex);
            let schema = frontier_codec::Schema::embedded().unwrap();
            let n = frontier_ah::envelope::parse_host_notification(&b);
            println!("{} {:?}", b.len(), n.as_ref().map(|n| n.body.len()));
            if let Ok(n) = n {
                println!(
                    "{:?}",
                    frontier_ah::sensor::parse_sensor_auth_update(schema, n.body)
                        .map(|u| u.rows.len())
                        .map_err(|e| e.to_string())
                );
            }
        }
    }
}
