//! The A64 decoder: classifies a word with the generated decode dispatch, then
//! decodes its operands.

use crate::cond::{Ctx, holds};
use crate::desc::{CLEARED_SLOTS, OpsFn, always_decodes, has_suffix, no_ops, operand_count};
use crate::feature_set::FeatureSet;
use crate::generated::tables::{
    CANDIDATES, DECODE_OPS, DISPATCH, DISPATCH_NODES, DISPATCH_ROOT, ENCODINGS,
};
use crate::generated::{CODE_COUNT, Code};
use crate::instruction::{Instruction, MAX_OPERANDS};
use crate::operand::Operand;
use crate::tables::{NO_COND, ROOT_LSB, SLOT_NODE};

/// Decoder options.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DecoderOptions {
    /// Encodings of features outside the set decode as if removed from the decode
    /// tree: the word decodes as whatever remains (`HINT` for the hint-space
    /// instructions of a missing feature), or as `Code::Invalid`. Default: every
    /// feature in the pinned release.
    pub features: FeatureSet,
}

impl DecoderOptions {
    pub fn with_features(features: FeatureSet) -> Self {
        DecoderOptions { features }
    }
}

/// The slot a node (`gen/src/dispatch.rs`) gives `word`: two fields of the word,
/// each brought down by a rotation, over the node's base.
#[inline(always)]
fn slot(node: u64, word: u32) -> u32 {
    let (r1, r2) = (node as u32, (node >> 5) as u32);
    let (m1, m2) = ((node >> 10) as u32 & 0xffff, (node >> 26) as u32 & 0xffff);
    let index = (word.rotate_right(r1) & m1) | (word.rotate_right(r2) & m2);
    DISPATCH[(node >> 42) as usize + index as usize]
}

/// The encoding `word` belongs to, without decoding operands: the first encoding,
/// in decode-tree order, whose fixed bits match and whose path conditions hold. The
/// dispatch narrows the encodings down to those whose fixed bits allow the word's
/// value of a few fields (see `gen/src/dispatch.rs`).
#[inline(always)]
pub(crate) fn classify(word: u32, features: &FeatureSet) -> Code {
    let mut s = slot(DISPATCH_ROOT[(word >> ROOT_LSB) as usize], word);
    while s & SLOT_NODE != 0 {
        s = slot(DISPATCH_NODES[(s ^ SLOT_NODE) as usize], word);
    }
    let mut i = s as usize;
    loop {
        let c = &CANDIDATES[i];
        if word & c.mask == c.value && (c.cond == NO_COND || holds(c.cond, &Ctx { word, features }))
        {
            return c.code;
        }
        i += 1;
    }
}

/// The decode tree walk the dispatch replaces: the reference for the tests.
#[cfg(test)]
pub(crate) fn classify_by_tree(word: u32, features: &FeatureSet) -> Code {
    use crate::generated::tables::{CHILDREN, NODES, ROOT};

    fn node_matches(i: usize, cx: &Ctx<'_>) -> bool {
        let n = &NODES[i];
        cx.word & n.mask == n.value && (n.cond == NO_COND || holds(n.cond, cx))
    }

    fn walk(i: usize, cx: &Ctx<'_>) -> Code {
        let n = &NODES[i];
        if n.code != Code::Invalid {
            return n.code;
        }
        let first = n.first as usize;
        for &c in &CHILDREN[first..first + n.count as usize] {
            let c = c as usize;
            if node_matches(c, cx) {
                let r = walk(c, cx);
                if r != Code::Invalid {
                    return r;
                }
            }
        }
        Code::Invalid
    }

    let cx = Ctx { word, features };
    if !node_matches(ROOT, &cx) {
        return Code::Invalid;
    }
    walk(ROOT, &cx)
}

// Every operand list of the tables fits an `Instruction`.
const _: () = {
    let mut i = 0;
    while i < ENCODINGS.len() {
        let d = &ENCODINGS[i];
        if let Some(ops) = d.ops {
            assert!(operand_count(ops) <= MAX_OPERANDS);
        }
        let mut k = 0;
        while k < d.aliases.len() {
            if let Some(ops) = d.aliases[k].ops {
                assert!(operand_count(ops) <= MAX_OPERANDS);
            }
            k += 1;
        }
        i += 1;
    }
};

/// Encodings whose operands reproduce every variable bit of any word, so that
/// decoding has no don't-care bits to look for.
#[cfg(feature = "encoder")]
static NO_DONT_CARE: [bool; CODE_COUNT - 1] = {
    let mut t = [false; CODE_COUNT - 1];
    let mut i = 0;
    while i < t.len() {
        let d = &ENCODINGS[i];
        if let Some(ops) = d.ops
            && let Some(c) = crate::cover::cover(ops, None)
        {
            t[i] = d.mask | d.sb_mask | crate::undefined::pinned_at(i).0 | c == u32::MAX;
        }
        i += 1;
    }
    t
};

/// What decoding needs of an encoding, gathered so that the common case is one entry
/// and a few well-predicted branches. [`ENCODINGS`] has the rest.
#[derive(Clone, Copy)]
struct Hot {
    /// The operand decoder (`DECODE_OPS`).
    ops: OpsFn,
    sb_mask: u32,
    /// A word is UNDEFINED unless `word & mask == value`.
    mask: u32,
    value: u32,
    flags: u8,
}

/// Flags of [`Hot`].
const HAS_OPERANDS: u8 = 1;
/// The UNDEFINED rule needs [`crate::undefined::undefined_at`].
const RULE: u8 = 2;
/// The encoding has a mnemonic suffix.
const SUFFIX: u8 = 4;
/// Some words may have don't-care bits.
const DONT_CARE: u8 = 8;
/// Some operand field may have reserved values.
const RESERVED: u8 = 16;

static HOT: [Hot; CODE_COUNT - 1] = {
    let mut t = [Hot {
        ops: no_ops as OpsFn,
        sb_mask: 0,
        mask: 0,
        value: 0,
        flags: 0,
    }; CODE_COUNT - 1];
    let mut i = 0;
    while i < t.len() {
        let d = &ENCODINGS[i];
        let mut flags = 0;
        let (mask, value) = match crate::undefined::comparison_at(i) {
            Some(c) => c,
            None => {
                flags |= RULE;
                (0, 0)
            }
        };
        if let Some(ops) = d.ops {
            flags |= HAS_OPERANDS;
            if has_suffix(ops) {
                flags |= SUFFIX;
            }
            if !always_decodes(ops) {
                flags |= RESERVED;
            }
        }
        #[cfg(feature = "encoder")]
        if d.ops.is_some() && !NO_DONT_CARE[i] {
            flags |= DONT_CARE;
        }
        t[i] = Hot {
            ops: DECODE_OPS[i],
            sb_mask: d.sb_mask,
            mask,
            value,
            flags,
        };
        i += 1;
    }
    t
};

/// The encoding of `word`, without decoding its operands: the same as
/// `decode_word(word, pc, options).code()`, several times as fast. For callers that
/// only classify words, or that need the operands of few of them.
///
/// ```
/// use decoderant_a64::{Code, DecoderOptions, decode_code};
///
/// let options = DecoderOptions::default();
/// assert_eq!(decode_code(0xd65f_03c0, &options), Code::Ret_64R_branch_reg);
/// assert_eq!(decode_code(0xffff_ffff, &options), Code::Invalid);
/// ```
pub fn decode_code(word: u32, options: &DecoderOptions) -> Code {
    let code = classify(word, &options.features);
    let Some(i) = (code as usize).checked_sub(1) else {
        return code;
    };
    let h = &HOT[i];
    if word & h.mask != h.value
        || (h.flags & RULE != 0 && crate::undefined::undefined_at(i, word))
        || (h.flags & RESERVED != 0 && reserved(h.ops, word))
    {
        return Code::Invalid;
    }
    code
}

/// Whether an operand field of `word` holds a reserved value: the operand decoder
/// says, into slots that are thrown away.
#[inline(never)]
fn reserved(ops: OpsFn, word: u32) -> bool {
    ops(word, 0, &mut [Operand::NONE; MAX_OPERANDS]).is_none()
}

/// Decodes one word.
pub fn decode_word(word: u32, pc: u64, options: &DecoderOptions) -> Instruction {
    let mut insn = Instruction::EMPTY;
    let code = classify(word, &options.features);
    let ops = match (code as usize).checked_sub(1) {
        Some(i) => HOT[i].ops,
        None => no_ops,
    };
    decode_reusing(&mut insn, word, code, ops, pc, options);
    insn
}

/// Decodes `word`, which [`classify`] gives `code`, into `insn`, which is any instruction whose operand slots from
/// `op_count` on are `Operand::NONE`. Only the fields decoding sets are rewritten,
/// and only the operand slots that were or are in use, rather than all of the few
/// hundred bytes of an `Instruction` each time.
///
/// Apart from the operand decoder's call, no branch here depends much on the word.
#[inline(always)]
fn decode_reusing(
    insn: &mut Instruction,
    word: u32,
    code: Code,
    ops: OpsFn,
    pc: u64,
    options: &DecoderOptions,
) {
    let prev = insn.op_count as usize;
    insn.pc = pc;
    insn.word = word;
    insn.extra = 0;
    insn.suffix = 0;
    insn.features = options.features;

    if code == Code::Invalid {
        return invalid(insn, prev);
    }
    let i = code as usize - 1;
    let h = &HOT[i];
    if word & h.mask != h.value || (h.flags & RULE != 0 && crate::undefined::undefined_at(i, word))
    {
        return invalid(insn, prev);
    }
    // A reserved operand value: UNALLOCATED (without the operands decoded so far).
    let Some(n) = ops(word, pc, &mut insn.ops) else {
        return invalid(insn, MAX_OPERANDS);
    };
    // The operand decoder cleared the other slots below `CLEARED_SLOTS`.
    if prev > CLEARED_SLOTS {
        clear(insn, (n as usize).max(CLEARED_SLOTS), prev);
    }
    insn.code = code;
    insn.op_count = n;
    insn.has_operands = h.flags & HAS_OPERANDS != 0;
    insn.sb = word & h.sb_mask;
    if h.flags & (SUFFIX | DONT_CARE) != 0 {
        suffix_and_dont_care(insn, i);
    }
}

/// Clears the operand slots from `from` up to `to`.
fn clear(insn: &mut Instruction, from: usize, to: usize) {
    if from < to {
        insn.ops[from..to].fill(Operand::NONE);
    }
}

/// Makes `insn` invalid, its first `used` operand slots being the ones to clear.
#[inline(never)]
fn invalid(insn: &mut Instruction, used: usize) {
    clear(insn, 0, used);
    insn.code = Code::Invalid;
    insn.op_count = 0;
    insn.has_operands = false;
    insn.sb = 0;
}

/// The rest of decoding for the encodings that have a mnemonic suffix or may have
/// don't-care bits.
#[inline(never)]
fn suffix_and_dont_care(insn: &mut Instruction, i: usize) {
    insn.suffix = crate::desc::suffix_code_at(i, insn.word);
    #[cfg(feature = "encoder")]
    if HOT[i].flags & DONT_CARE != 0 {
        let d = &ENCODINGS[i];
        let Some(ops) = d.ops else { return };
        // Bits the operands do not reproduce are don't-care bits. Re-encoding finds
        // them; where the operands certainly reproduce every variable bit there are
        // none.
        let word = insn.word;
        let (pm, pv) = crate::undefined::pinned_at(i);
        let fixed = d.mask | d.sb_mask | pm;
        if crate::cover::cover(ops, Some(word)).is_none_or(|c| fixed | c != u32::MAX)
            && let Ok(w) = crate::encoder::encode_ops(
                ops,
                insn.operands(),
                insn.suffix,
                insn.pc,
                d.value | insn.sb | pv,
                fixed,
            )
        {
            insn.extra = (word ^ w) & !fixed;
        }
    }
}

/// Decodes little-endian A64 code from a byte slice, in the manner of
/// `iced_x86::Decoder`.
#[derive(Debug, Clone)]
pub struct Decoder<'a> {
    data: &'a [u8],
    pos: usize,
    pc: u64,
    options: DecoderOptions,
    /// A position and the encoding of the word there, found a call early.
    ///
    /// The processor cannot predict which operand decoder a word needs, and can
    /// only recover once it knows. With the word already classified that takes two
    /// loads rather than the whole of [`classify`], whose work for the following
    /// word meanwhile overlaps the current one's.
    ahead: (usize, Code, OpsFn),
}

impl<'a> Decoder<'a> {
    /// `pc` is the address of `data[0]`.
    pub fn new(data: &'a [u8], pc: u64, options: DecoderOptions) -> Self {
        Decoder {
            data,
            pos: 0,
            pc,
            options,
            ahead: (usize::MAX, Code::Invalid, no_ops),
        }
    }

    /// The address of the next instruction.
    pub fn pc(&self) -> u64 {
        self.pc
    }

    pub fn set_pc(&mut self, pc: u64) {
        self.pc = pc;
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    /// Sets the byte position; the PC is not changed.
    pub fn set_position(&mut self, pos: usize) {
        self.pos = pos.min(self.data.len());
    }

    /// Whether a whole word remains.
    pub fn can_decode(&self) -> bool {
        self.data.len() - self.pos >= 4
    }

    pub fn options(&self) -> &DecoderOptions {
        &self.options
    }

    /// Decodes the next word. Past the end (or on a partial word) returns an
    /// invalid instruction and does not advance.
    pub fn decode(&mut self) -> Instruction {
        let mut insn = Instruction::EMPTY;
        self.decode_out(&mut insn);
        insn
    }

    /// [`decode`](Self::decode) into an existing instruction.
    pub fn decode_out(&mut self, insn: &mut Instruction) {
        let Some(word) = self.word_at(self.pos) else {
            *insn = Instruction::EMPTY;
            insn.pc = self.pc;
            insn.features = self.options.features;
            return;
        };
        let (pos, features) = (self.pos, &self.options.features);
        let look = |w| {
            let c = classify(w, features);
            (
                c,
                match (c as usize).checked_sub(1) {
                    Some(i) => HOT[i].ops,
                    None => no_ops,
                },
            )
        };
        let (code, ops) = if self.ahead.0 == pos {
            (self.ahead.1, self.ahead.2)
        } else {
            look(word)
        };
        if let Some(next) = self.word_at(pos + 4) {
            let (c, o) = look(next);
            self.ahead = (pos + 4, c, o);
        }
        decode_reusing(insn, word, code, ops, self.pc, &self.options);
        self.pos += 4;
        self.pc = self.pc.wrapping_add(4);
    }

    /// The word at byte position `pos`, if all of it is there.
    #[inline]
    fn word_at(&self, pos: usize) -> Option<u32> {
        let b = self.data.get(pos..)?.first_chunk::<4>()?;
        Some(u32::from_le_bytes(*b))
    }
}

impl Iterator for Decoder<'_> {
    type Item = Instruction;

    fn next(&mut self) -> Option<Instruction> {
        self.can_decode().then(|| self.decode())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bits::xorshift;
    use crate::generated::Feature;

    /// The dispatch classifies like the decode tree: on random words, on words
    /// built from every encoding's fixed bits, with all features, none, and a
    /// subset.
    #[test]
    fn dispatch_matches_the_decode_tree() {
        let mut next = xorshift(0x2545_f491_4f6c_dd1d);
        let some = FeatureSet::ALL
            .without(Feature::PAuth)
            .without(Feature::SVE)
            .without(Feature::SME);
        for features in [FeatureSet::ALL, FeatureSet::EMPTY, some] {
            let check = |w: u32| {
                assert_eq!(
                    classify(w, &features),
                    classify_by_tree(w, &features),
                    "{w:#010x}"
                );
            };
            for _ in 0..200_000 {
                check(next() as u32);
            }
            for d in &ENCODINGS {
                for _ in 0..64 {
                    check(d.value | next() as u32 & !d.mask);
                }
            }
        }
    }

    /// Each encoding's generated operand decoder decodes like the descriptor
    /// interpreter, on words built from its fixed bits.
    #[test]
    fn generated_operand_decoders_match_the_descriptors() {
        use crate::desc::decode_ops;
        use crate::instruction::MAX_OPERANDS;
        use crate::operand::Operand;

        let mut next = xorshift(0x5851_f42d_4c95_7f2d);
        for (i, d) in ENCODINGS.iter().enumerate() {
            let Some(ops) = d.ops else { continue };
            for _ in 0..256 {
                let w = d.value | next() as u32 & !d.mask;
                let pc = next() & !3;
                let mut a = [Operand::NONE; MAX_OPERANDS];
                let mut b = [Operand::NONE; MAX_OPERANDS];
                let ra = DECODE_OPS[i](w, pc, &mut a);
                let rb = decode_ops(ops, w, pc, &mut b);
                assert_eq!(ra, rb, "{} {w:#010x}", d.name);
                if let Some(n) = ra {
                    let n = n as usize;
                    assert_eq!(a[..n], b[..n], "{} {w:#010x}", d.name);
                }
            }
        }
    }

    /// `decode_code` gives the code `decode_word` does, and the lists it takes to
    /// decode every word do.
    #[test]
    fn decode_code_matches_decode_word() {
        let mut next = xorshift(0x2127_599b_f432_5c37);
        let some = FeatureSet::ALL
            .without(Feature::PAuth)
            .without(Feature::SVE);
        for features in [FeatureSet::ALL, FeatureSet::EMPTY, some] {
            let options = DecoderOptions::with_features(features);
            let check = |w: u32| {
                assert_eq!(
                    decode_code(w, &options),
                    decode_word(w, 0, &options).code(),
                    "{w:#010x}"
                );
            };
            for _ in 0..200_000 {
                check(next() as u32);
            }
            for d in &ENCODINGS {
                for _ in 0..64 {
                    check(d.value | next() as u32 & !d.mask);
                }
            }
        }
        for d in &ENCODINGS {
            let Some(ops) = d.ops else { continue };
            if !crate::desc::always_decodes(ops) {
                continue;
            }
            for _ in 0..512 {
                let w = d.value | next() as u32 & !d.mask;
                let mut out = [Operand::NONE; MAX_OPERANDS];
                let decoded = crate::desc::decode_ops(ops, w, 0, &mut out);
                assert!(decoded.is_some(), "{} {w:#010x}", d.name);
            }
        }
    }

    /// A `Decoder` gives what `decode_word` does, also after it is moved: the word it
    /// classified ahead is only used at its own position.
    #[test]
    fn decoder_matches_decode_word() {
        let mut next = xorshift(0x6a09_e667_f3bc_c909);
        let mut data = [0u8; 1024];
        for b in data.as_chunks_mut::<4>().0 {
            let d = &ENCODINGS[next() as usize % ENCODINGS.len()];
            b.copy_from_slice(&(d.value | next() as u32 & !d.mask).to_le_bytes());
        }
        let options = DecoderOptions::default();
        let mut d = Decoder::new(&data, 0, options);
        let mut insn = Instruction::default();
        for _ in 0..20_000 {
            // Mostly onwards; sometimes elsewhere, also to a position between words.
            if !d.can_decode() || next().is_multiple_of(8) {
                d.set_position(next() as usize % data.len());
            }
            if !d.can_decode() {
                continue;
            }
            let (pos, pc) = (d.position(), d.pc());
            let word = u32::from_le_bytes(*data[pos..].first_chunk().unwrap());
            d.decode_out(&mut insn);
            assert_eq!(insn, decode_word(word, pc, &options), "{word:#010x}");
        }
    }

    /// Past the end the decoder returns an invalid instruction, with its options.
    #[test]
    fn past_the_end() {
        let features = FeatureSet::EMPTY.with(Feature::SVE);
        let mut d = Decoder::new(
            &[0x20, 0x00, 0x02],
            0x40,
            DecoderOptions::with_features(features),
        );
        assert!(!d.can_decode());
        let i = d.decode();
        assert!(i.is_invalid());
        assert_eq!((i.pc(), i.features, d.position()), (0x40, features, 0));
    }
}

#[cfg(all(test, feature = "encoder"))]
mod dont_care_tests {
    use super::*;
    use crate::bits::xorshift;

    /// The constant cover is a lower bound of the cover of sample words.
    #[test]
    fn static_cover_matches_word_cover() {
        let mut next = xorshift(0x1234_5678_9abc_def1);
        for d in &ENCODINGS {
            let Some(ops) = d.ops else { continue };
            let Some(c) = crate::cover::cover(ops, None) else {
                continue;
            };
            for _ in 0..256 {
                let w = d.value | next() as u32 & !d.mask;
                if let Some(cw) = crate::cover::cover(ops, Some(w)) {
                    assert_eq!(cw & c, c, "{} {w:#010x}", d.name);
                }
            }
        }
    }
}
