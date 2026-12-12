//! Entity indices: the 12,288-bit mask the client and server exchange (kinds 0, 19, 20, 23-26, 32), and the instance's index
//! pool (PF4, `ah_entity_index_scheme="pool"`, XeniaDestiny research/playtest/pt_20261018/fix/NOTES_PF4.md).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::types::{LinkId, Millis};

/// Entity indices 0..12288.
pub const ENTITY_INDICES: u16 = 12288;
const WORDS: usize = 384;

/// A set of entity indices as the client's mask holds it: index n = bit (n & 31) of u32 word (n >> 5), the words big-endian
/// on the wire (`Engine._mask_indices`, the client's 0x7DCD7C). Indices >= 12288 are ignored.
#[derive(Clone, PartialEq, Eq)]
pub struct EntityMask(Box<[u32; WORDS]>);

impl Default for EntityMask {
    fn default() -> Self {
        EntityMask(Box::new([0; WORDS]))
    }
}

impl fmt::Debug for EntityMask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EntityMask({} indices: {})", self.count(), self.ranges())
    }
}

impl EntityMask {
    pub fn new() -> EntityMask {
        EntityMask::default()
    }

    pub fn from_indices<I: IntoIterator<Item = u16>>(it: I) -> EntityMask {
        let mut m = EntityMask::new();
        for n in it {
            m.insert(n);
        }
        m
    }

    pub fn range(lo: u16, hi: u16) -> EntityMask {
        EntityMask::from_indices(lo..hi.min(ENTITY_INDICES))
    }

    /// From the 0x600 wire bytes (big-endian words); a short slice leaves the rest empty.
    pub fn from_bytes(b: &[u8]) -> EntityMask {
        let mut m = EntityMask::new();
        for (w, chunk) in b.chunks_exact(4).take(WORDS).enumerate() {
            m.0[w] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        m
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    pub fn insert(&mut self, n: u16) {
        if n < ENTITY_INDICES {
            self.0[(n >> 5) as usize] |= 1 << (n & 31);
        }
    }

    pub fn remove(&mut self, n: u16) {
        if n < ENTITY_INDICES {
            self.0[(n >> 5) as usize] &= !(1 << (n & 31));
        }
    }

    pub fn contains(&self, n: u16) -> bool {
        n < ENTITY_INDICES && self.0[(n >> 5) as usize] & (1 << (n & 31)) != 0
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|w| *w == 0)
    }

    pub fn count(&self) -> u32 {
        self.0.iter().map(|w| w.count_ones()).sum()
    }

    pub fn union_with(&mut self, other: &EntityMask) {
        for (a, b) in self.0.iter_mut().zip(other.0.iter()) {
            *a |= *b;
        }
    }

    pub fn subtract(&mut self, other: &EntityMask) {
        for (a, b) in self.0.iter_mut().zip(other.0.iter()) {
            *a &= !*b;
        }
    }

    pub fn intersect(&self, other: &EntityMask) -> EntityMask {
        let mut m = self.clone();
        for (a, b) in m.0.iter_mut().zip(other.0.iter()) {
            *a &= *b;
        }
        m
    }

    /// Ascending indices.
    pub fn iter(&self) -> impl Iterator<Item = u16> + '_ {
        self.0.iter().enumerate().flat_map(|(w, word)| {
            let mut x = *word;
            std::iter::from_fn(move || {
                if x == 0 {
                    return None;
                }
                let low = x.trailing_zeros();
                x &= x - 1;
                Some((w as u16) * 32 + low as u16)
            })
        })
    }

    /// "0-4095" / "40-59,70" (`Engine._ranges`, what the log lines show).
    pub fn ranges(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        let mut start: Option<(u16, u16)> = None;
        for n in self.iter() {
            start = match start {
                Some((s, p)) if n == p + 1 => Some((s, n)),
                Some((s, p)) => {
                    out.push(if s == p {
                        s.to_string()
                    } else {
                        format!("{s}-{p}")
                    });
                    Some((n, n))
                }
                None => Some((n, n)),
            };
        }
        if let Some((s, p)) = start {
            out.push(if s == p {
                s.to_string()
            } else {
                format!("{s}-{p}")
            });
        }
        out.join(",")
    }
}

/// Where the indices of one `take` came from (the Python's `source` dict).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TakeSources {
    pub fresh: u32,
    pub returned: u32,
    /// indices handed out before their due time ("early_<why>"), by why
    pub early: BTreeMap<&'static str, u32>,
}

/// PF4: the 12,288 entity indices of one shared instance (`activityhost.EntityPool`). An index names the same entity on every
/// console (a handoff purges the peers by the leaver's mask), so no index is held by two members at once. `take` serves, in
/// order: indices never granted (lowest first), indices given back with kind 20, indices whose due time passed (purged, or
/// held by a member that left), and as a last resort not-yet-due ones (oldest first).
#[derive(Clone, Debug, Default)]
pub struct EntityPool {
    next_fresh: u16,
    ready: Vec<u16>,
    /// (due, indices, why), in due order (stable for equal dues)
    later: Vec<(Millis, Vec<u16>, &'static str)>,
    held: BTreeMap<LinkId, BTreeSet<u16>>,
}

impl EntityPool {
    fn promote(&mut self, now: Millis) {
        while self.later.first().is_some_and(|e| e.0 <= now) {
            let (_, idx, _) = self.later.remove(0);
            self.ready.extend(idx);
        }
    }

    /// -> (sorted indices granted to `owner`, sources)
    pub fn take(&mut self, owner: LinkId, n: u32, now: Millis) -> (Vec<u16>, TakeSources) {
        self.promote(now);
        let n = n as usize;
        let mut out: Vec<u16> = Vec::with_capacity(n);
        let mut src = TakeSources::default();
        let k = n.min((ENTITY_INDICES - self.next_fresh) as usize);
        if k > 0 {
            out.extend(self.next_fresh..self.next_fresh + k as u16);
            self.next_fresh += k as u16;
            src.fresh = k as u32;
        }
        if out.len() < n && !self.ready.is_empty() {
            let k = (n - out.len()).min(self.ready.len());
            out.extend(self.ready.drain(..k));
            src.returned = k as u32;
        }
        while out.len() < n && !self.later.is_empty() {
            let k = (n - out.len()).min(self.later[0].1.len());
            let why = self.later[0].2;
            out.extend(self.later[0].1.drain(..k));
            *src.early.entry(why).or_insert(0) += k as u32;
            if self.later[0].1.is_empty() {
                self.later.remove(0);
            }
        }
        self.held
            .entry(owner)
            .or_default()
            .extend(out.iter().copied());
        out.sort_unstable();
        (out, src)
    }

    /// kind 20: the console frees indices it holds -> grantable at once. -> how many were the owner's
    pub fn give_back(&mut self, owner: LinkId, indices: &EntityMask) -> u32 {
        let mine = self.held.entry(owner).or_default();
        let back: Vec<u16> = indices.iter().filter(|i| mine.contains(i)).collect();
        for i in &back {
            mine.remove(i);
        }
        let n = back.len() as u32;
        self.ready.extend(back);
        n
    }

    /// The owner's indices may be granted again from `due` on (a purge, a leave).
    pub fn defer(
        &mut self,
        owner: LinkId,
        indices: impl IntoIterator<Item = u16>,
        due: Millis,
        why: &'static str,
    ) -> u32 {
        let mine = self.held.entry(owner).or_default();
        let mut idx: Vec<u16> = indices.into_iter().filter(|i| mine.contains(i)).collect();
        idx.sort_unstable();
        idx.dedup();
        for i in &idx {
            mine.remove(i);
        }
        let n = idx.len() as u32;
        if !idx.is_empty() {
            let pos = self
                .later
                .iter()
                .position(|e| e.0 > due)
                .unwrap_or(self.later.len());
            self.later.insert(pos, (due, idx, why));
        }
        n
    }

    /// The owner left: everything it held comes back at `due`. -> count
    pub fn release(&mut self, owner: LinkId, due: Millis) -> u32 {
        let all: Vec<u16> = self
            .held
            .get(&owner)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        let n = self.defer(owner, all, due, "leaver");
        self.held.remove(&owner);
        n
    }

    pub fn held_by(&self, owner: LinkId) -> EntityMask {
        EntityMask::from_indices(self.held.get(&owner).into_iter().flatten().copied())
    }

    /// CRASH-P2: indices a leaver claim named that the console's 26 did not are that console's now (INFERRED): they leave
    /// the grantable lists and join its holding.
    pub fn adopt(&mut self, owner: LinkId, kept: &EntityMask) {
        self.ready.retain(|i| !kept.contains(*i));
        for e in self.later.iter_mut() {
            e.1.retain(|i| !kept.contains(*i));
        }
        self.later.retain(|e| !e.1.is_empty());
        self.held.entry(owner).or_default().extend(kept.iter());
    }

    pub fn fresh_left(&self) -> u32 {
        (ENTITY_INDICES - self.next_fresh) as u32
    }

    pub fn ready_count(&self) -> u32 {
        self.ready.len() as u32
    }

    pub fn later_count(&self) -> u32 {
        self.later.iter().map(|e| e.1.len() as u32).sum()
    }

    /// Not yet grantable (due later) or ready: everything the pool can still hand out besides fresh indices.
    pub fn pending_indices(&self) -> EntityMask {
        EntityMask::from_indices(
            self.ready
                .iter()
                .copied()
                .chain(self.later.iter().flat_map(|e| e.1.iter().copied())),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_bytes_round_trip_and_ranges() {
        let m = EntityMask::from_indices([0, 1, 2, 40, 12287]);
        assert_eq!(EntityMask::from_bytes(&m.to_bytes()), m);
        assert_eq!(m.ranges(), "0-2,40,12287");
        assert_eq!(m.count(), 5);
        // index 0 is bit 0 of the first big-endian word: the last wire byte of that word
        assert_eq!(m.to_bytes()[3], 0b111);
    }

    #[test]
    fn pool_serves_fresh_then_returned_then_due() {
        let (a, b) = (LinkId(1), LinkId(2));
        let mut p = EntityPool::default();
        let (got, src) = p.take(a, 500, 0);
        assert_eq!(got.len(), 500);
        assert_eq!(src.fresh, 500);
        assert_eq!(p.give_back(a, &EntityMask::range(0, 10)), 10);
        assert_eq!(p.defer(a, 10..20, 1000, "purged"), 10);
        p.next_fresh = ENTITY_INDICES; // (exhausted)
        let (got, src) = p.take(b, 15, 500);
        assert_eq!(src.returned, 10);
        assert_eq!(src.early.get("purged"), Some(&5));
        assert_eq!(got, (0..15).collect::<Vec<_>>());
    }
}
