//! The decode dispatch: tables indexed by bit fields of the word, built from the
//! encodings in decode order.
//!
//! The decode tree's answer for a word is the first encoding, in depth-first order
//! with children most specific first, whose fixed bits match and whose path
//! conditions hold. The dispatch keeps that order: each bucket lists, in decode order,
//! the encodings whose fixed bits allow the bucket's field values, so the first
//! candidate that matches (fixed bits, then conditions) is the decode tree's answer.
//! An encoding with `x` bits in a field is listed in every bucket it allows.
//!
//! The shape is chosen for the processor. A decoder is limited by branches it cannot
//! predict, and the next instruction word is unpredictable, so the common path has
//! none that depend on it: bits 31:21 index the root table, whose entry gathers two
//! further fields (by rotating and masking the word, twice) into the index of a
//! second table, whose slot is almost always a list of candidates of which the first
//! is the answer. The two fields are chosen per root entry to make that so.

use std::collections::{BTreeMap, HashMap};

/// The root table is indexed by `word >> ROOT_LSB`.
pub const ROOT_LSB: u32 = 21;
/// A slot (`decoderant_a64::tables::SLOT_NODE`) that names a further node rather
/// than a candidate list.
const NODE: u32 = 1 << 31;
/// The widest single field, and the widest pair of fields, of a node.
const MAX_FIELD: u32 = 8;
const MAX_WIDTH: u32 = 12;
/// How many of the best first fields are tried with every second field.
const FIRST_FIELDS: usize = 24;
/// The cost of a table slot against a candidate tried in vain, averaged over the
/// slots that have candidates: wider tables are only used where they separate more.
const SLOT_COST: f64 = 1.0 / 8192.0;
/// Below this many tables a node still splits; a longer list is scanned.
const MAX_DEPTH: usize = 4;

pub struct Pattern {
    pub mask: u32,
    pub value: u32,
    /// Whether the encoding has path conditions: if not, a word matching the fixed
    /// bits is its answer.
    pub conditional: bool,
}

pub struct Dispatch {
    /// Node descriptors, indexed by `word >> ROOT_LSB`.
    pub root: Vec<u64>,
    /// Node descriptors below the second table.
    pub nodes: Vec<u64>,
    pub slots: Vec<u32>,
    /// Candidate lists: indices into the pattern slice `build` was given, each list
    /// ended by `None`.
    pub lists: Vec<Option<usize>>,
    /// The longest list, and the average list length and table depth over all
    /// 2^32 words.
    pub max_list: usize,
    pub mean_list: f64,
    pub mean_depth: f64,
}

/// `width` bits of the word from `lsb`.
#[derive(Clone, Copy, Default)]
struct Field {
    lsb: u32,
    width: u32,
}

impl Field {
    fn mask(self) -> u32 {
        ((1u32 << self.width) - 1) << self.lsb
    }
}

/// A node (`decoderant_a64::decoder::slot_index`): the slot of a word is
/// `base + (word.rotate_right(r1) & m1 | word.rotate_right(r2) & m2)`, packed as
/// `base << 42 | m2 << 26 | m1 << 10 | r2 << 5 | r1`.
fn descriptor(a: Field, b: Field, base: usize) -> u64 {
    assert!(base < 1 << 22 && a.width + b.width <= 16);
    let r1 = a.lsb % 32;
    // The second field lands above the first.
    let r2 = (b.lsb + 32 - a.width) % 32;
    let m1 = (1u64 << a.width) - 1;
    let m2 = ((1u64 << b.width) - 1) << a.width;
    (base as u64) << 42 | m2 << 26 | m1 << 10 | u64::from(r2) << 5 | u64::from(r1)
}

struct Builder<'a> {
    pats: &'a [Pattern],
    nodes: Vec<u64>,
    slots: Vec<u32>,
    lists: Vec<Option<usize>>,
    list_index: BTreeMap<Vec<usize>, u32>,
    /// The split of each (candidates, known bits) seen: many root entries share one.
    splits: HashMap<(Vec<usize>, u32), (Field, Field)>,
    max_list: usize,
    mean_list: f64,
    mean_depth: f64,
}

/// Calls `f` with every value of the fields `a` then `b` that the fixed bits (`m`,
/// `v`) allow.
fn for_each_value(m: u32, v: u32, a: Field, b: Field, mut f: impl FnMut(usize)) {
    let gather = |x: u32| {
        let low = (x & a.mask()) >> a.lsb;
        let high = if b.width == 0 {
            0
        } else {
            (x & b.mask()) >> b.lsb
        };
        low | high << a.width
    };
    let all = (1u32 << (a.width + b.width)) - 1;
    let free = !gather(m) & all;
    let value = gather(v & m);
    // value | s for each subset s of the free bits.
    let mut s = 0u32;
    loop {
        f((value | s) as usize);
        if s == free {
            break;
        }
        s = s.wrapping_sub(free) & free;
    }
}

impl Builder<'_> {
    /// Whether every word with the candidate's values of the `known` bits is it.
    fn certain(&self, c: usize, known: u32) -> bool {
        let p = &self.pats[c];
        !p.conditional && p.mask & !known == 0
    }

    /// `c` without the candidates after one that is certain.
    fn pruned<'c>(&self, c: &'c [usize], known: u32) -> &'c [usize] {
        let n = c.iter().position(|&i| self.certain(i, known));
        &c[..n.map_or(c.len(), |n| n + 1)]
    }

    /// The cost of splitting `cands` on two fields: the candidates beyond the first
    /// per slot that has any, plus the table size. `None` if it separates nothing.
    fn score(&self, cands: &[usize], known: u32, a: Field, b: Field) -> Option<f64> {
        let slots = 1usize << (a.width + b.width);
        let inner = known | a.mask() | if b.width == 0 { 0 } else { b.mask() };
        let mut len = vec![0u32; slots];
        let mut closed = vec![false; slots];
        for &c in cands {
            let p = &self.pats[c];
            let certain = self.certain(c, inner);
            for_each_value(p.mask, p.value, a, b, |x| {
                if !closed[x] {
                    len[x] += 1;
                    closed[x] = certain;
                }
            });
        }
        if len.iter().all(|&n| n as usize >= cands.len()) {
            return None;
        }
        let used = len.iter().filter(|&&n| n != 0).count().max(1);
        let excess: u32 = len.iter().map(|&n| n.saturating_sub(1)).sum();
        // The longest list also counts, so that splitting continues where one
        // bucket stays crowded.
        let longest = len.iter().copied().max().unwrap_or(0);
        Some(
            f64::from(excess) / used as f64 + f64::from(longest) / 256.0 + SLOT_COST * slots as f64,
        )
    }

    /// The pair of fields that best separates `cands`.
    fn split(&mut self, cands: &[usize], known: u32) -> Option<(Field, Field)> {
        let key = (cands.to_vec(), known);
        if let Some(&s) = self.splits.get(&key) {
            return Some(s);
        }
        // Bits that tell candidates apart: fixed by some, not all to one value.
        let (mut any, mut all, mut ones, mut zeros) = (0u32, u32::MAX, 0u32, 0u32);
        for &c in cands {
            let p = &self.pats[c];
            any |= p.mask;
            all &= p.mask;
            ones |= p.mask & p.value;
            zeros |= p.mask & !p.value;
        }
        let useful = any & !(all & !(ones & zeros)) & !known;
        let mut fields = Vec::new();
        for lsb in 0..32 {
            for width in 1..=MAX_FIELD.min(32 - lsb) {
                let f = Field { lsb, width };
                let ends = 1u32 << lsb | 1u32 << (lsb + width - 1);
                if f.mask() & known == 0 && useful & ends == ends {
                    fields.push(f);
                }
            }
        }
        let none = Field::default();
        let mut best: Option<(f64, Field, Field)> = None;
        let mut consider = |s: f64, a: Field, b: Field| {
            if best.is_none_or(|(t, _, _)| s < t) {
                best = Some((s, a, b));
            }
        };
        let mut first: Vec<(f64, Field)> = Vec::new();
        for &a in &fields {
            if let Some(s) = self.score(cands, known, a, none) {
                consider(s, a, none);
                first.push((s, a));
            }
        }
        first.sort_by(|x, y| x.0.total_cmp(&y.0));
        for &(_, a) in first.iter().take(FIRST_FIELDS) {
            for &b in &fields {
                if a.mask() & b.mask() == 0
                    && a.width + b.width <= MAX_WIDTH
                    && let Some(s) = self.score(cands, known, a, b)
                {
                    consider(s, a, b);
                }
            }
        }
        let (_, a, b) = best?;
        self.splits.insert(key, (a, b));
        Some((a, b))
    }

    /// A list slot reached by `share` of all words through `depth` tables.
    fn leaf(&mut self, c: &[usize], depth: usize, share: f64) -> u32 {
        self.max_list = self.max_list.max(c.len());
        self.mean_list += share * c.len() as f64;
        self.mean_depth += share * depth as f64;
        if let Some(&s) = self.list_index.get(c) {
            return s;
        }
        let s = u32::try_from(self.lists.len()).expect("lists fit a slot");
        assert!(s & NODE == 0);
        self.lists.extend(c.iter().copied().map(Some));
        self.lists.push(None);
        self.list_index.insert(c.to_vec(), s);
        s
    }

    /// A node over `cands`, with its table of slots; `a` and `b` may be empty.
    fn node(
        &mut self,
        cands: &[usize],
        known: u32,
        (a, b): (Field, Field),
        depth: usize,
        share: f64,
    ) -> u64 {
        let mut buckets = vec![Vec::new(); 1 << (a.width + b.width)];
        for &c in cands {
            let p = &self.pats[c];
            for_each_value(p.mask, p.value, a, b, |x| buckets[x].push(c));
        }
        let base = self.slots.len();
        self.slots.resize(base + buckets.len(), 0);
        let known = known | a.mask() | if b.width == 0 { 0 } else { b.mask() };
        let share = share / buckets.len() as f64;
        for (i, bucket) in buckets.iter().enumerate() {
            let s = self.slot(bucket, known, depth + 1, share);
            self.slots[base + i] = s;
        }
        descriptor(a, b, base)
    }

    /// The slot for `cands`, reached through `depth` tables.
    fn slot(&mut self, cands: &[usize], known: u32, depth: usize, share: f64) -> u32 {
        let cands = self.pruned(cands, known).to_vec();
        if cands.len() > 1
            && depth < MAX_DEPTH
            && let Some(split) = self.split(&cands, known)
        {
            let d = self.node(&cands, known, split, depth, share);
            let n = u32::try_from(self.nodes.len()).expect("nodes fit a slot");
            self.nodes.push(d);
            return NODE | n;
        }
        self.leaf(&cands, depth, share)
    }
}

/// Builds the dispatch for `pats`, given in decode order.
pub fn build(pats: &[Pattern]) -> Dispatch {
    let mut b = Builder {
        pats,
        nodes: Vec::new(),
        slots: Vec::new(),
        lists: Vec::new(),
        list_index: BTreeMap::new(),
        splits: HashMap::new(),
        max_list: 0,
        mean_list: 0.0,
        mean_depth: 0.0,
    };
    let known = u32::MAX << ROOT_LSB;
    let entries = 1u32 << (32 - ROOT_LSB);
    let mut root = Vec::new();
    for k in 0..entries {
        let word = k << ROOT_LSB;
        let cands: Vec<usize> = (0..pats.len())
            .filter(|&c| (word ^ pats[c].value) & pats[c].mask & known == 0)
            .collect();
        let cands = b.pruned(&cands, known).to_vec();
        let split = if cands.len() > 1 {
            b.split(&cands, known)
        } else {
            None
        };
        // Without a split the node has one slot, so that every word takes the same
        // path.
        let d = b.node(
            &cands,
            known,
            split.unwrap_or_default(),
            1,
            1.0 / f64::from(entries),
        );
        root.push(d);
    }
    Dispatch {
        root,
        nodes: b.nodes,
        slots: b.slots,
        lists: b.lists,
        max_list: b.max_list,
        mean_list: b.mean_list,
        mean_depth: b.mean_depth,
    }
}
