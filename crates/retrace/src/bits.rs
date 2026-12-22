//! Which bits of its registers a wanted part of an instruction's result is made of.
//!
//! A register or a word of memory often holds several values: the fields of a small struct that is passed in one register, or the members of a C bitfield. An
//! instruction that puts one of them there reads all of the others, and a trace that wanted everything an instruction reads would go on to a value that only
//! lay beside the one it follows. So `needs` says for each bit of a result which bits of the registers it came from, for every word that moves, masks or
//! inserts bits, and for arithmetic, where a bit of the result depends on the bits below it as far as a carry can come.
//!
//! What the code itself fixes matters: an `and` leaves nothing of the other operand where its mask is 0, and no carry comes out of zeros. `Known` is what is
//! known of a register by the code alone, never by the value it happened to have. Where a dependence cannot be argued exactly more is wanted, never less.

#[cfg(test)]
mod tests;

/// The low `bits` bits.
pub fn low(bits: u32) -> u64 { if bits >= 64 { u64::MAX } else { (1 << bits) - 1 } }

fn up(v: u64, by: u32) -> u64 { if by >= 64 { 0 } else { v << by } }
fn down(v: u64, by: u32) -> u64 { if by >= 64 { 0 } else { v >> by } }

/// `v`, a word of `width` bits, rotated right.
fn turned(v: u64, by: u32, width: u32) -> u64 { if by == 0 { v } else { (down(v, by) | up(v, width - by)) & low(width) } }

/// The immediate of a logical word (the ARM manual's DecodeBitMasks): a run of ones, rotated, in every element of the register.
pub fn logical_immediate(word: u32) -> u64 {
    let (n, rotate, ones) = ((word >> 22) & 1, (word >> 16) & 0x3f, (word >> 10) & 0x3f);
    let size = 1u32 << (31 - (n << 6 | (!ones & 0x3f)).leading_zeros()).min(6);
    let (rotate, run) = (rotate % size, low(ones % size + 1));
    let element = if rotate == 0 { run } else { (run >> rotate | run << (size - rotate)) & low(size) };
    (0..64 / size).fold(0, |all, k| all | element << (k * size)) & low(width_of(word))
}

/// 32 for a `w` form and 64 for an `x` form.
fn width_of(word: u32) -> u32 { if word >> 31 == 1 { 64 } else { 32 } }

/// The bits of a register that the code makes 0, and those it makes 1, whatever the data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Known { pub zeros: u64, pub ones: u64 }

impl Known {
    pub fn word(v: u64) -> Known { Known { zeros: !v, ones: v } }
    /// Of a register that an instruction filled `width` bits of: the others are 0.
    pub fn within(self, width: u32) -> Known { Known { zeros: self.zeros | !low(width), ones: self.ones & low(width) } }
    fn all(self) -> u64 { self.zeros | self.ones }
    fn not(self) -> Known { Known { zeros: self.ones, ones: self.zeros } }
}

/// What a word reads and gives: an operand of an operation, as a word of the operation's width.
#[derive(Clone, Copy)]
enum Operand {
    /// The instruction's own, or the zero register's.
    Word(u64),
    /// The stack pointer.
    Stack,
    /// `len` bits of a register, from bit `from`, at bit `to` of the operand. Below them are zeros, and above them zeros, or copies of the last (`signed`).
    Field { reg: u8, from: u32, len: u32, to: u32, signed: bool },
    /// All of a register, rotated right.
    Turned { reg: u8, by: u32 },
    /// The product of the lowest `bits` bits of two registers, with or without a sign.
    Product { of: [u8; 2], bits: u32 },
}

impl Operand {
    fn field(reg: u8, from: u32, len: u32, to: u32, signed: bool) -> Operand { if reg == 31 { Operand::Word(0) } else { Operand::Field { reg, from, len, to, signed } } }
    fn all(reg: u8, width: u32) -> Operand { Operand::field(reg, 0, width, 0, false) }

    /// A register shifted by the kind and amount of a shifted-register form.
    fn shifted(reg: u8, kind: u32, by: u32, width: u32) -> Operand {
        match kind {
            _ if by == 0 => Operand::all(reg, width),
            0 => Operand::field(reg, 0, width - by, by, false),
            1 | 2 => Operand::field(reg, by, width - by, 0, kind == 2),
            _ if reg == 31 => Operand::Word(0),
            _ => Operand::Turned { reg, by },
        }
    }

    fn known(self, width: u32, of: &mut dyn FnMut(u8) -> Known) -> Known {
        let known = match self {
            Operand::Word(v) => Known::word(v),
            Operand::Stack => Known::default(),
            Operand::Field { reg, from, len, to, signed } => {
                let k = of(reg);
                let (zeros, ones) = (up(down(k.zeros, from) & low(len), to), up(down(k.ones, from) & low(len), to));
                let (above, last) = (!low(to + len), up(1, to + len - 1));
                let copies = |of: u64| if of & last != 0 { above } else { 0 };
                if signed { Known { zeros: zeros | low(to) | copies(zeros), ones: ones | copies(ones) } } else { Known { zeros: zeros | low(to) | above, ones } }
            }
            Operand::Turned { reg, by } => { let k = of(reg); Known { zeros: turned(k.zeros & low(width), by, width), ones: turned(k.ones & low(width), by, width) } }
            Operand::Product { of: [a, b], .. } if a == 31 || b == 31 => Known::word(0),
            Operand::Product { of: [a, b], .. } => Known { zeros: low(of(a).zeros.trailing_ones() + of(b).zeros.trailing_ones()), ones: 0 },
        };
        known.within(width)
    }

    /// The bits of the registers that the `wanted` bits of the operand are made of.
    fn reads(self, wanted: u64, width: u32, of: &mut dyn FnMut(u8) -> Known, out: &mut Vec<(u8, u64)>) {
        let wanted = wanted & low(width);
        if wanted == 0 { return; }
        match self {
            Operand::Word(_) | Operand::Stack => {}
            Operand::Field { reg, from, len, to, signed } => {
                let copies = signed && down(wanted, to + len) != 0;
                out.push((reg, up(down(wanted, to) & low(len) | if copies { 1 << (len - 1) } else { 0 }, from)));
            }
            Operand::Turned { reg, by } => out.push((reg, turned(wanted, (width - by) % width, width))),
            Operand::Product { of: [a, b], .. } if a == 31 || b == 31 => {}
            Operand::Product { of: [a, b], bits } => {
                let highest = 64 - wanted.leading_zeros();
                // A bit of a factor reaches the product as many places higher as the other factor has zeros at its bottom.
                for (reg, other) in [(a, b), (b, a)] { out.push((reg, low(highest.saturating_sub(of(other).zeros.trailing_ones()).min(bits)))); }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Logic { And, Or, Eor }

/// What an integer data-processing word does, as far as its bits go.
enum Op {
    /// A number of the instruction's own, or (`None`) an address by the program counter.
    Code(Option<u64>),
    /// `not`: the second operand is inverted.
    Logical { how: Logic, a: Operand, b: Operand, not: bool },
    Sum { a: Operand, b: Operand, minus: bool },
    /// The bits of `kept` stay as they were in `reg`, and the others are the operand's.
    Insert { reg: u8, kept: u64, of: Operand },
    /// The bits change places, two by two: what takes a value there takes it back.
    Swap { reg: u8, by: fn(u64) -> u64 },
    /// One operand as it is, or inverted. `by`: the bits of the register that says how far it was shifted.
    Taken { of: Operand, not: bool, by: Option<(u8, u64)> },
    /// Each bit of the lowest `bits` is taken to depend on all of these.
    Every { regs: Vec<(u8, u64)>, bits: u32 },
}

fn rev16(v: u64) -> u64 { (v & 0x00ff_00ff_00ff_00ff) << 8 | v >> 8 & 0x00ff_00ff_00ff_00ff }
fn rev32(v: u64) -> u64 { v.swap_bytes().rotate_left(32) }
fn rbit32(v: u64) -> u64 { v.reverse_bits() >> 32 }

/// `None` for a word that is no integer data processing this knows (`slice::sources` has the same). `amount` gives what a register held, for a shift by one.
fn op(word: u32, nzcv: u8, amount: &mut dyn FnMut(u8) -> Option<u64>) -> Option<Op> {
    let (rd, rn, rm, ra) = ((word & 31) as u8, ((word >> 5) & 31) as u8, ((word >> 16) & 31) as u8, ((word >> 10) & 31) as u8);
    let (width, opc, imm6) = (width_of(word), (word >> 29) & 3, (word >> 10) & 0x3f);
    let every = |regs: &[u8]| Op::Every { regs: regs.iter().map(|&r| (r, low(width))).collect(), bits: width };
    let minus = (word >> 30) & 1 == 1;
    let or_stack = |r: u8| if r == 31 { Operand::Stack } else { Operand::all(r, width) };
    Some(match (word >> 24) & 0x1f {
        0b10000 => Op::Code(None), // adr, adrp
        0b10001 => match (word >> 22) & 3 {
            shift @ 0..=1 => Op::Sum { a: or_stack(rn), b: Operand::Word(u64::from((word >> 10) & 0xfff) << (12 * shift)), minus },
            _ => every(&[rn]),
        },
        0b10010 if (word >> 23) & 1 == 0 => {
            let how = match opc { 1 => Logic::Or, 2 => Logic::Eor, _ => Logic::And };
            Op::Logical { how, a: Operand::all(rn, width), b: Operand::Word(logical_immediate(word)), not: false }
        }
        0b10010 => {
            let at = 16 * ((word >> 21) & 3);
            let imm = up(u64::from((word >> 5) & 0xffff), at) & low(width);
            match opc {
                0 => Op::Code(Some(!imm & low(width))),
                2 => Op::Code(Some(imm)),
                3 => Op::Insert { reg: rd, kept: !up(0xffff, at) & low(width), of: Operand::Word(imm) },
                _ => return None,
            }
        }
        0b10011 if (word >> 23) & 1 == 0 => {
            let (rotate, last) = ((word >> 16) & 0x3f, imm6);
            if rotate >= width || last >= width || opc == 3 { return Some(every(&[rn, rd])); }
            // A field is taken from bit `rotate` down to the bottom, or from the bottom up to where the rotation puts it.
            let (from, len, to) = if last >= rotate { (rotate, last - rotate + 1, 0) } else { (0, last + 1, width - rotate) };
            let of = Operand::field(rn, from, len, to, opc == 0);
            if opc == 1 { Op::Insert { reg: rd, kept: !up(low(len), to) & low(width), of } } else { Op::Taken { of, not: false, by: None } }
        }
        0b10011 => {
            // extr: the two registers, the first above the second, shifted right.
            if imm6 >= width { return Some(every(&[rn, rm])); }
            if rn == rm { return Some(Op::Taken { of: Operand::shifted(rn, 3, imm6, width), not: false, by: None }); }
            let above = if imm6 == 0 { Operand::Word(0) } else { Operand::field(rn, 0, imm6, width - imm6, false) };
            Op::Logical { how: Logic::Or, a: Operand::field(rm, imm6, width - imm6, 0, false), b: above, not: false }
        }
        0b01010 | 0b01011 if (word >> 24) & 1 == 0 || (word >> 21) & 1 == 0 => {
            if imm6 >= width { return Some(every(&[rn, rm])); }
            let (a, b) = (Operand::all(rn, width), Operand::shifted(rm, (word >> 22) & 3, imm6, width));
            if (word >> 24) & 1 == 1 { return Some(if (word >> 22) & 3 == 3 { every(&[rn, rm]) } else { Op::Sum { a, b, minus } }); }
            Op::Logical { how: match opc { 1 => Logic::Or, 2 => Logic::Eor, _ => Logic::And }, a, b, not: (word >> 21) & 1 == 1 }
        }
        0b01011 => {
            // An extension: the bytes it takes, by its lowest two bits, and whether it is signed.
            let (kind, to) = ((word >> 13) & 7, (word >> 10) & 7);
            if to > 4 || (word >> 22) & 3 != 0 { return Some(every(&[rn, rm])); }
            let len = (8u32 << (kind & 3)).min(width - to);
            Op::Sum { a: or_stack(rn), b: Operand::field(rm, 0, len, to, kind & 4 != 0), minus }
        }
        0b11010 => match (word >> 21) & 7 {
            // csel, csinc, csinv, csneg
            0b100 if word & 0x2000_0800 == 0 => {
                if holds((word >> 12) & 0xf, nzcv) { return Some(Op::Taken { of: Operand::all(rn, width), not: false, by: None }); }
                let other = Operand::all(rm, width);
                match (minus, (word >> 10) & 1) {
                    (invert, 0) => Op::Taken { of: other, not: invert, by: None },
                    (false, _) => Op::Sum { a: other, b: Operand::Word(1), minus: false },
                    (true, _) => Op::Sum { a: Operand::Word(0), b: other, minus: true },
                }
            }
            0b110 if minus => match (rm, imm6) {
                (0, 0) => Op::Swap { reg: rn, by: if width == 64 { u64::reverse_bits } else { rbit32 } },
                (0, 1) => Op::Swap { reg: rn, by: rev16 },
                (0, 2) => Op::Swap { reg: rn, by: rev32 },
                (0, 3) if width == 64 => Op::Swap { reg: rn, by: u64::swap_bytes },
                // clz, cls: no more than the register's width
                (0, 4 | 5) => Op::Every { regs: vec![(rn, low(width))], bits: 7 },
                // The pointer-authentication forms read the register they sign as well.
                (1, _) => every(&[rd, rn]),
                _ => every(&[rn]),
            },
            0b110 if matches!(imm6, 8..=11) => {
                if rn == 31 { return Some(Op::Code(Some(0))); }
                let bits = u64::from(width - 1);
                let Some(by) = amount(rm).map(|v| (v & bits) as u32) else { return Some(every(&[rn, rm])) };
                Op::Taken { of: Operand::shifted(rn, imm6 - 8, by, width), not: false, by: Some((rm, bits)) }
            }
            // crc32 and crc32c: the size of the data is that of the register, or less
            0b110 if imm6 >> 3 == 2 => Op::Every { regs: vec![(rn, low(32)), (rm, low(8 << (imm6 & 3)))], bits: 32 },
            0b110 => every(&[rn, rm]), // udiv, sdiv, pacga
            _ => return None,
        },
        0b11011 => {
            let minus = (word >> 15) & 1 == 1;
            let product = |bits| Op::Sum { a: Operand::all(ra, width), b: Operand::Product { of: [rn, rm], bits }, minus };
            match (word >> 21) & 7 {
                0 => product(width),
                1 | 5 => product(32), // smaddl, umaddl
                2 | 6 if rn == 31 || rm == 31 => Op::Code(Some(0)), // smulh, umulh
                _ => every(&[rn, rm, ra]),
            }
        }
        _ => return None,
    })
}

/// Whether condition code `cond` holds under flags `nzcv`.
pub fn holds(cond: u32, nzcv: u8) -> bool {
    let (n, z, c, v) = (nzcv & 8 != 0, nzcv & 4 != 0, nzcv & 2 != 0, nzcv & 1 != 0);
    let base = match cond >> 1 { 0 => z, 1 => c, 2 => n, 3 => v, 4 => c && !z, 5 => n == v, 6 => n == v && !z, _ => true };
    if cond & 1 == 1 && cond != 0xf { !base } else { base }
}

/// What the code makes of the sum, and of the carry into each bit of it. A subtraction adds the inverse, and 1.
///
/// The sum of what the two can be at the most has every carry there can be, and the sum of what they are at the least has those there must be.
fn sum(a: Known, b: Known, minus: bool) -> (Known, Known) {
    let b = if minus { b.not() } else { b };
    let (most, least) = ((!a.zeros).wrapping_add(!b.zeros).wrapping_add(minus.into()), a.ones.wrapping_add(b.ones).wrapping_add(minus.into()));
    let carries = Known { zeros: !(most ^ a.zeros ^ b.zeros), ones: least ^ a.ones ^ b.ones };
    let known = a.all() & b.all() & carries.all();
    (Known { zeros: !least & known, ones: least & known }, carries)
}

/// What the code makes of the register that `word` computes, by what it makes of the ones it reads.
pub fn known_of(word: u32, nzcv: u8, of: &mut dyn FnMut(u8) -> Known) -> Known {
    let width = width_of(word);
    // Which side a select takes is no doing of the code's.
    if word & 0x3fe0_0800 == 0x1a80_0000 { return Known::default().within(width); }
    let whole = |k: Known| (k.within(64).all() == u64::MAX).then_some(k.ones);
    let known = match op(word, nzcv, &mut |r| if r == 31 { Some(0) } else { whole(of(r)) }) {
        None | Some(Op::Code(None)) => return Known::default(),
        Some(Op::Code(Some(v))) => Known::word(v),
        Some(Op::Logical { how, a, b, not }) => {
            let (a, b) = (a.known(width, of), b.known(width, of));
            let b = if not { b.not() } else { b };
            match how {
                Logic::And => Known { zeros: a.zeros | b.zeros, ones: a.ones & b.ones },
                Logic::Or => Known { zeros: a.zeros & b.zeros, ones: a.ones | b.ones },
                Logic::Eor => Known { zeros: a.zeros & b.zeros | a.ones & b.ones, ones: a.zeros & b.ones | a.ones & b.zeros },
            }
        }
        Some(Op::Sum { a, b, minus }) => sum(a.known(width, of), b.known(width, of), minus).0,
        Some(Op::Insert { reg, kept, of: field }) => {
            let (old, new) = (Operand::all(reg, width).known(width, of), field.known(width, of));
            Known { zeros: old.zeros & kept | new.zeros & !kept, ones: old.ones & kept | new.ones & !kept }
        }
        Some(Op::Swap { reg, by }) => { let k = Operand::all(reg, width).known(width, of); Known { zeros: by(k.zeros & low(width)), ones: by(k.ones & low(width)) } }
        Some(Op::Taken { of: operand, not, .. }) => { let k = operand.known(width, of); if not { k.not() } else { k } }
        Some(Op::Every { bits, .. }) => Known { zeros: !low(bits), ones: 0 },
    };
    known.within(width)
}

/// What the wanted bits of a word's result are made of.
#[derive(Debug, PartialEq, Eq)]
pub struct Needs {
    /// The registers, and the bits of each.
    pub regs: Vec<(u8, u64)>,
    /// They are all the same bits of one register, handed on as they were.
    pub straight: bool,
    /// They are bits of one register, side by side as they were there, and nothing was computed from them: they were moved, to the same place or another.
    pub moved: bool,
    /// The instruction itself makes some of them 1, or all of them what they are, though it may read registers.
    pub fixed: bool,
    /// They were handed on into a register that others were put in beside them, as a member of a bitfield is.
    pub packed: bool,
}

/// Whether `word` computes a number, all of whose bits are one value: it adds, multiplies, divides or counts, and does not only move bits.
pub fn computes(word: u32, nzcv: u8) -> bool { matches!(op(word, nzcv, &mut |_| Some(0)), Some(Op::Sum { .. } | Op::Every { .. })) }

/// What the `wanted` bits of the register that `word` computes are made of. `x` is the registers before it, for the amount of a shift by a register, and `of`
/// what the code makes of a register. `None` for a word that is not followed.
pub fn needs(word: u32, nzcv: u8, x: &[u64; 32], wanted: u64, of: &mut dyn FnMut(u8) -> Known) -> Option<Needs> {
    let width = width_of(word);
    let bits = wanted & low(width);
    let mut regs: Vec<(u8, u64)> = Vec::new();
    let (mut straight, mut moved, mut fixed, mut packed) = (false, false, false, false);
    let op = op(word, nzcv, &mut |r| Some(if r == 31 { 0 } else { x[usize::from(r)] }))?;
    // The lowest bits of a sum are made of as many of its operands' whatever the code makes of those, and to find that out takes a look at the steps before.
    let number = matches!(op, Op::Sum { .. }) && bits & bits.wrapping_add(1) == 0;
    let mut nothing = |_| Known::default();
    let of: &mut dyn FnMut(u8) -> Known = if number { &mut nothing } else { of };
    match op {
        Op::Code(_) => return Some(Needs { regs, straight, moved, fixed, packed }),
        Op::Logical { how, a, b, not } => {
            let (ka, kb) = (a.known(width, of), b.known(width, of));
            let kb = if not { kb.not() } else { kb };
            // What an operand has to be for the other not to matter, and for itself not to.
            let ((settles_a, settles_b), (nothing_a, nothing_b)) = match how {
                Logic::And => ((ka.zeros, kb.zeros), (ka.ones, kb.ones)),
                Logic::Or => ((ka.ones, kb.ones), (ka.zeros, kb.zeros)),
                Logic::Eor => ((0, 0), (ka.zeros, kb.zeros)),
            };
            let (from_a, from_b) = (bits & !(settles_b & !settles_a), bits & !settles_a);
            let (left_a, left_b) = beside(from_a, ka, nothing_a, from_b, kb, nothing_b);
            a.reads(left_a, width, of, &mut regs);
            b.reads(left_b, width, of, &mut regs);
            fixed = how == Logic::Or && matches!(b, Operand::Word(_)) && kb.ones & bits != 0;
            let (of_a, of_b) = (handed_on(a, left_a, wanted) && left_b & !nothing_b == 0, handed_on(b, left_b, wanted) && !not && left_a & !nothing_a == 0);
            straight = of_a || of_b;
            // Of all that is wanted, and not of what is left of it: a 0 that the other operand is known to give is not this one's. A register beside itself is
            // no other operand.
            let apart = !matches!((a, b), (Operand::Field { reg: a, .. }, Operand::Field { reg: b, .. } | Operand::Turned { reg: b, .. }) if a == b);
            moved = apart && (went_through(a, bits, wanted) && bits & !nothing_b == 0 || went_through(b, bits, wanted) && !not && bits & !nothing_a == 0);
            packed = how == Logic::Or && (of_a && nothing_b != low(width) || of_b && nothing_a != low(width));
        }
        Op::Sum { a, b, minus } => {
            let (ka, kb) = (a.known(width, of), b.known(width, of));
            // A bit whose carry is not known by the code depends on the bit below it, and that one on the next.
            let mut reached = bits;
            if !number {
                let carried = !sum(ka, kb, minus).1.all();
                for i in (1..width).rev() { reached |= ((reached & carried) >> i & 1) << (i - 1); }
            }
            let (left_a, left_b) = beside(reached, ka, if minus { 0 } else { ka.zeros }, reached, kb, kb.zeros);
            a.reads(left_a, width, of, &mut regs);
            b.reads(left_b, width, of, &mut regs);
            straight = handed_on(a, left_a, wanted) && left_b & !kb.zeros == 0 || !minus && handed_on(b, left_b, wanted) && left_a & !ka.zeros == 0;
        }
        Op::Insert { reg, kept, of: field } => {
            if bits & kept != 0 { regs.push((reg, bits & kept)); }
            field.reads(bits & !kept, width, of, &mut regs);
            fixed = matches!(field, Operand::Word(v) if v & bits & !kept != 0);
            straight = bits == wanted && bits & !kept == 0 || handed_on(field, bits & !kept, wanted);
            moved = bits == wanted && bits & !kept == 0 || went_through(field, bits & !kept, wanted);
            packed = straight;
        }
        Op::Swap { reg, by } => regs.push((reg, by(bits) & low(width))),
        Op::Taken { of: operand, by, not } => {
            operand.reads(bits, width, of, &mut regs);
            moved = word >> 24 & 0x1f != 0b11010 && !not && went_through(operand, bits, wanted);
            // Which side a select takes, and how far a register shifts, is a choice: neither only hands bits on.
            straight = word >> 24 & 0x1f != 0b11010 && handed_on(operand, bits, wanted);
            // How far does not matter to the last bit of an arithmetic shift, which is the sign.
            if bits != 0 && !((word >> 10) & 0x3f == 10 && bits == 1 << (width - 1)) { regs.extend(by); }
        }
        Op::Every { regs: all, bits: made } => if bits & low(made) != 0 { regs = all; },
    }
    regs.retain(|&(r, bits)| r != 31 && bits != 0);
    let mut one: Vec<(u8, u64)> = Vec::new();
    for (r, bits) in regs { match one.iter_mut().find(|(have, _)| *have == r) { Some((_, all)) => *all |= bits, None => one.push((r, bits)) } }
    Some(Needs { fixed: fixed || one.is_empty(), straight: straight && one.len() == 1, moved: moved && one.len() == 1, packed, regs: one })
}

/// What is left to want of two operands: nothing of one that by the code adds nothing in the bits wanted of it, beside one that has data there. Of two that are
/// both the code's, both stay: the value is made of them.
fn beside(a: u64, ka: Known, nothing_a: u64, b: u64, kb: Known, nothing_b: u64) -> (u64, u64) {
    let data = |bits: u64, k: Known| bits & !k.all() != 0;
    if a & !nothing_a == 0 && data(b, kb) { (0, b) } else if b & !nothing_b == 0 && data(a, ka) { (a, 0) } else { (a, b) }
}

/// Whether the `wanted` bits of the result, all of them the operand's `bits`, are bits of its register, and none the copy of a sign.
fn went_through(of: Operand, bits: u64, wanted: u64) -> bool { bits == wanted && bits != 0 && matches!(of, Operand::Field { len, to, .. } if bits & !up(low(len), to) == 0) }

/// Whether the `wanted` bits of the result, all of them the operand's `bits`, are the same bits of its register.
fn handed_on(of: Operand, bits: u64, wanted: u64) -> bool {
    bits == wanted && bits != 0 && matches!(of, Operand::Field { from, len, to, .. } if from == to && bits & !up(low(len), to) == 0)
}
