//! Presence flags of an image (ws_codec's `flags` set).
//!
//! The Python keeps one set of ints per message image plus, for the body of a polymorphic (type 34) member, tuples
//! `("p", absolute member offset, index)` in the same set (ws_codec._nested_flags / _store_nested). Here that is
//! `top` and `poly[member offset]`. `all = true` is the Python's `flags=None`: every optional member present, which is
//! what the client does when it SENDS (sub_25CB80 fills the set with ones).

use std::collections::BTreeMap;

/// A growable set of small unsigned integers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    pub fn new() -> BitSet {
        BitSet::default()
    }

    pub fn insert(&mut self, i: u32) {
        let w = (i / 64) as usize;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
        }
        self.words[w] |= 1 << (i % 64);
    }

    pub fn remove(&mut self, i: u32) {
        if let Some(w) = self.words.get_mut((i / 64) as usize) {
            *w &= !(1 << (i % 64));
        }
    }

    pub fn contains(&self, i: u32) -> bool {
        self.words
            .get((i / 64) as usize)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }

    pub fn len(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn clear(&mut self) {
        self.words.clear();
    }

    /// The members in ascending order.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.words.iter().enumerate().flat_map(|(wi, &w)| {
            (0..64u32)
                .filter(move |b| w & (1 << b) != 0)
                .map(move |b| wi as u32 * 64 + b)
        })
    }

    /// Equality of the members (trailing zero words ignored).
    pub fn same(&self, other: &BitSet) -> bool {
        let n = self.words.len().max(other.words.len());
        (0..n).all(|i| {
            self.words.get(i).copied().unwrap_or(0) == other.words.get(i).copied().unwrap_or(0)
        })
    }
}

impl FromIterator<u32> for BitSet {
    fn from_iter<I: IntoIterator<Item = u32>>(iter: I) -> BitSet {
        let mut s = BitSet::new();
        for i in iter {
            s.insert(i);
        }
        s
    }
}

/// The presence flags of one image.
#[derive(Clone, Debug, Default)]
pub struct Presence {
    /// Every optional member is present (the Python's `flags=None`); `top` and `poly` are then ignored.
    pub all: bool,
    /// Flag indices of the image's own definition (nested structs included: running base + the field's flag index).
    pub top: BitSet,
    /// Per polymorphic member (by its ABSOLUTE offset in the image): the flag set of its body.
    pub poly: BTreeMap<u32, BitSet>,
}

impl PartialEq for Presence {
    fn eq(&self, other: &Presence) -> bool {
        if self.all || other.all {
            return self.all == other.all;
        }
        let poly_same = |a: &BTreeMap<u32, BitSet>, b: &BTreeMap<u32, BitSet>| {
            a.iter()
                .all(|(k, v)| v.is_empty() || b.get(k).is_some_and(|w| w.same(v)))
        };
        self.top.same(&other.top)
            && poly_same(&self.poly, &other.poly)
            && poly_same(&other.poly, &self.poly)
    }
}

impl Eq for Presence {}

impl Presence {
    /// Every optional member present (what the client sends).
    pub fn all() -> Presence {
        Presence {
            all: true,
            ..Presence::default()
        }
    }

    /// No optional member present.
    pub fn none() -> Presence {
        Presence::default()
    }

    /// Presence with these top-level flags on.
    pub fn from_flags<I: IntoIterator<Item = u32>>(flags: I) -> Presence {
        Presence {
            all: false,
            top: flags.into_iter().collect(),
            poly: BTreeMap::new(),
        }
    }

    pub fn is_on(&self, flag: u32) -> bool {
        self.all || self.top.contains(flag)
    }

    pub fn set(&mut self, flag: u32) {
        self.top.insert(flag);
    }

    /// The presence of the body of the polymorphic member at `member_offset` (ws_codec._nested_flags): `all` stays
    /// `all`; else the body's own set, with every polymorphic set carried along (they are keyed by absolute offset).
    pub fn nested(&self, member_offset: u32) -> Presence {
        if self.all {
            return Presence::all();
        }
        let mut poly = self.poly.clone();
        let top = poly.remove(&member_offset).unwrap_or_default();
        Presence {
            all: false,
            top,
            poly,
        }
    }

    /// Store a body's presence under its member (ws_codec._store_nested).
    pub fn store_nested(&mut self, member_offset: u32, sub: Presence) {
        let entry = self.poly.entry(member_offset).or_default();
        for i in sub.top.iter() {
            entry.insert(i);
        }
        for (k, v) in sub.poly {
            let e = self.poly.entry(k).or_default();
            for i in v.iter() {
                e.insert(i);
            }
        }
    }
}
