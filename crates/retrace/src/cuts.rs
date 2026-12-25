//! What became of a number, as the program had it, on its way to the bits of it that the chase follows.
//!
//! The chase follows the fewest bits it can argue for. An instruction that hands those on can still have made another number: a cast drops what was above them, and
//! `x - 4096` changes nothing else of 4148. So `walk` looks at each step that only handed the bits on, and compares the number in all of the register before it
//! with the one after it.

use crate::a64::{decode, effective_address, lane_move, writes_back, Insn, Reg};
use crate::bits::{low, needs};
use crate::explain::{computes_x, laid_out, Step};
use crate::slice::{adds_up, beside, by_the_code, calculates, destination, known_near, flags_are_read, makes_constant, memory_effect, moves_bits, put_together, loaded_with, result, sign_extended_width, signs, trace_bits, turns_round, width_of, word_in, Beside, Bits, Effect, End, Input, Live, Trace, WordIn};

/// How the bits beside a number, above it or below it, came to be in its register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// With it, by one instruction: they were one number.
    One,
    /// Apart from it: they were another number, or can have been, in a constant of the code's.
    Apart,
    /// Read from memory with it, by the load at this step. How that was written says more.
    Loaded(usize),
    /// By an instruction that calculated with the word that this load read at `addr`. How that was written says more.
    Counted { load: usize, addr: u64, by: By },
    Unknown,
}

/// What an instruction did with a word that was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    /// It made another number of all of it: they are one, unless they were written apart.
    All,
    /// A sum in 8 bytes that left what is above as it was. They were one number if they were written as one.
    Sum,
    /// It made each bit by itself, as it does those of two members of a struct.
    Bits,
}

/// What a step did to the number that it handed the lowest bits of on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Did {
    /// It dropped what was above them, which were neither zeros nor copies of the number's sign, or what was below them.
    Cut(How),
    /// It calculated, and made another number of it.
    Changed,
}

/// Which instruction a cut is said to be at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    Step(usize),
    /// The load that came after the window, and read fewer bytes than were stored.
    LaterLoad,
    /// None that is known: it came apart in several steps.
    Nowhere,
}

/// A step that made another number: the number that it was before is `word`, the lowest `bits` of `reg` in `size` bytes, just before step `from`. A cut kept `kept` bits
/// from bit `first` on. `signed`: the step took the sign of the number from the last of its bits. `round`: the number's bytes were stored in the other order, so many of them,
/// and the part lies that many bytes from the first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Met { pub at: At, pub from: usize, pub reg: u8, pub word: u64, pub size: u64, pub bits: u32, pub first: u32, pub kept: u32, pub signed: bool, pub did: Did, pub round: Option<(u64, u64)> }

/// Where the bits are: from bit `first` of a general register, or from bit `bit` of the byte at an address, which the load at this step read, that many bits from there on
/// (`None`: one after the window).
#[derive(Clone, Copy, Debug)]
enum Place { Register { reg: u8, first: u32 }, Memory { addr: u64, bit: u32, read: Option<(usize, u32)> } }

/// What is known of the bits that lay below the number in a register or in memory.
#[derive(Clone, Copy, Debug)]
enum Below {
    /// Nothing did, or a step put the number there.
    None,
    /// This left them out, and it is not known yet whether they were of the number.
    Dropped(At),
    /// They were another number.
    Apart,
}

/// Where a walk starts.
#[derive(Clone, Copy, Debug)]
pub enum From {
    Register(u8),
    /// `narrow`: a load after the window can have read fewer bytes of what the store wrote.
    Memory { addr: u64, narrow: bool },
}

/// Whether the word is an unsigned division (`udiv`).
pub fn divides(word: u32) -> bool { word & 0x7fe0_fc00 == 0x1ac0_0800 }

/// Whether the lowest `of` bits of `all` are the number `v` of `width` bits, with zeros or copies of its sign above it.
fn same(v: u64, width: u32, all: u64, of: u32) -> bool {
    if of <= width { return true; }
    let above = all.checked_shr(width).unwrap_or(0) & low(of - width);
    above == 0 || above == low(of - width) && v >> (width - 1) & 1 == 1
}

/// The same of a number that ends at bit `of` because something else begins there, or a mask ended it. Only where that is the end of a type can ones above `v` be copies of its
/// sign: 1000 in a field of 10 bits is 232 with two ones above it, and no -24.
fn all_of_it(v: u64, width: u32, all: u64, of: u32) -> bool {
    same(v, width, all, of) && (of <= width || matches!(of, 8 | 16 | 32 | 64) || all.checked_shr(width).unwrap_or(0) & low(of - width) == 0)
}

/// Whether the word puts bits of another register in the place of its own (`bfm`), and leaves the rest of them.
pub fn inserts(w: u32) -> bool { w & 0x7f80_0000 == 0x3300_0000 }

/// Whether step `at` puts the lowest bits of `reg` in the word that `reg` was calculated of: `s->id *= 3` multiplies all of a word where the compiler optimises, and puts the bits of
/// the member back. What the others of the product are is of no number. The word, as it was read. A member that was taken out of it by itself is calculated with alone: nothing that stays
/// in the word is in the product then.
pub fn goes_back(steps: &[Step], at: usize, reg: u8) -> Option<Input> {
    let w = steps[at].word;
    if !inserts(w) || (w >> 5 & 31) as u8 != reg { return None; }
    let (of, first, last) = (8 * width_of(w) as u32, w >> 16 & 63, w >> 10 & 63);
    let put = if last >= first { low(last - first + 1) } else { low(last + 1) << (of - first) };
    // Below the member and above it: an input is one run of bits.
    let below = low(put.trailing_zeros());
    let stays: Vec<Input> = [below, low(of) & !put & !below].into_iter().filter(|bits| *bits != 0).flat_map(|bits| trace_bits(steps, at, (w & 31) as u8, bits).inputs).collect();
    // Another member can have been added to it, `s->id * 5 + s->kind`: the one that goes back lay in that place of the word.
    let place = |input: &Input| loaded_with(&steps[input.at], input.addr, 1).map(|(lo, _)| 8 * (input.addr - lo) as u32 + input.cut.map_or(0, |cut| cut.first));
    trace_bits(steps, at, reg, low(of)).inputs.into_iter().filter(|input| stays.iter().any(|other| input.at == other.at && input.meets(other)))
        .max_by_key(|input| (place(input) == Some(put.trailing_zeros()), input.width()))
}

/// The same, or with a constant (`movk`).
fn puts_in(w: u32) -> bool { inserts(w) || w & 0x7f80_0000 == 0x7280_0000 }

/// How the bits `own` and `others` of what step `i` made were made, where it made each of the upper ones by itself: `n ^ m`, or `n ^ 0x1000`, which left
/// the lower ones as they were. They were one number if they were one in a register that it read, and are not known to be where the upper ones were empty there: then
/// it can have put a member of its own above another.
fn bit_by_bit(steps: &[Step], i: usize, own: u64, others: u64) -> How {
    let step = &steps[i];
    let Some(rd) = destination(step.word) else { return How::Apart };
    let of = |bits| needs(step.word, step.nzcv, &step.x, bits, &mut |r| known_near(steps, i, r));
    let (Some(of_own), Some(of_others)) = (of(own), of(others)) else { return How::Apart };
    let upper = own.max(others);
    // A sum reads what is below a bit too, where that can carry.
    let sum = adds_up(step.word);
    let has_both = |r: u8| {
        let reads = |of: &[(u8, u64)], bits: u64| of.iter().any(|&(reg, read)| reg == r && read & bits != 0 && (sum || read & !bits == 0));
        reads(&of_own.regs, own) && reads(&of_others.regs, others)
    };
    let mut regs: Vec<u8> = of_own.regs.iter().map(|&(r, _)| r).filter(|&r| has_both(r)).collect();
    regs.dedup();
    // A part that is 0 can be of either.
    if upper == own && !regs.is_empty() && steps[i + 1].x[usize::from(rd)] & own == 0 { return How::Unknown; }
    regs.retain(|&r| step.x[usize::from(r)] & upper != 0);
    let hows: Vec<How> = regs.into_iter().map(|r| match made(steps, i, r, own, others) {
        How::Loaded(load) => trace_bits(steps, i, r, own).inputs.first().map_or(How::Unknown, |input| How::Counted { load, addr: input.addr, by: By::Bits }),
        how => how,
    }).collect();
    let find = |is: fn(&How) -> bool| hows.iter().copied().find(is);
    if hows.is_empty() { return How::Apart; }
    find(|how| *how == How::Apart).or_else(|| find(|how| *how == How::One)).or_else(|| find(|how| matches!(how, How::Counted { .. }))).unwrap_or(if own < others { How::Apart } else { How::Unknown })
}

/// Whether the bits `above` that step `i` made are copies of one of those that it made the bits `below` of: `sxth` and `asr` leave the sign of a number there.
fn copies_the_last(steps: &[Step], i: usize, below: u64, above: u64) -> bool {
    let of = |bits| needs(steps[i].word, steps[i].nzcv, &steps[i].x, bits, &mut |r| known_near(steps, i, r)).map(|of| of.regs);
    steps[i].word & 0x7f80_0000 == 0x1300_0000 && match (of(above).as_deref(), of(below).as_deref()) {
        (Some(&[(r, sign)]), Some(&[(from, read)])) => r == from && sign.count_ones() == 1 && read & sign != 0,
        _ => false,
    }
}

/// Whether the bits `all` of `reg`, just before step `at`, are the number that one digit of a text spells: a byte less 48, and nothing else.
pub fn is_a_digit(steps: &[Step], at: usize, reg: u8, all: u64) -> bool {
    let t = trace_bits(steps, at, reg, all);
    let mut made = t.trail.iter().filter(|i| !t.kept.contains(i));
    let less = made.next().is_some_and(|&i| steps[i].word & 0x7fff_fc00 == 0x5100_c000);
    less && made.next().is_none() && t.end == End::Done && matches!(t.inputs.as_slice(), [byte] if byte.size == 1 && byte.cut.is_none())
}

/// How the bits `own` and `others` that the sum at step `i` made were made in a register that it read, where one had both: a word of members that a mask and an insert
/// put together stays that when the compiler counts up two of them at once. `None` for another step, and where only the code's constants had both.
fn summed(steps: &[Step], i: usize, own: u64, others: u64) -> Option<How> {
    let (step, w) = (&steps[i], steps[i].word);
    let (rn, rm) = ((w >> 5 & 31) as u8, (w >> 16 & 31) as u8);
    let regs = match (w >> 24 & 0x1f, w >> 21 & 1, w >> 22 & 3) {
        (0b1_0001, ..) => vec![(rn, 0)],
        (0b0_1011, 0, 0) => vec![(rn, 0), (rm, (w >> 10 & 63) as i32)],
        (0b0_1011, 0, _) => vec![(rn, 0), (rm, -((w >> 10 & 63) as i32))],
        (0b0_1011, 1, _) => vec![(rn, 0), (rm, (w >> 10 & 7) as i32)],
        _ => return None,
    };
    let width = 8 * width_of(w) as u32;
    let read = |bits: u64, up: i32| if up < 0 { bits << -up & low(width) } else { bits >> up };
    let regs = regs.into_iter().map(|(r, up)| (r, read(own, up), read(others, up))).filter(|&(r, own, others)| r != 31 && own != 0 && others != 0);
    let (code, regs): (Vec<_>, Vec<_>) = regs.map(|(r, own, others)| (r, own, others, trace_bits(steps, i, r, own | others))).partition(|(.., t)| by_the_code(t));
    if code.iter().any(|(r, own, others, t)| t.kept.iter().any(|&i| inserts(steps[i].word)) && [own, others].iter().all(|bits| step.x[usize::from(*r)] & **bits != 0)) { return Some(How::Apart); }
    let mut regs: Vec<_> = regs.into_iter().map(|(r, own, others, _)| (r, own, others)).collect();
    // One that has nothing above the others, as a digit has not, says nothing of a number that it was added to.
    let below = |&(r, own, others): &(u8, u64, u64)| others < own && step.x[usize::from(r)] & own == 0;
    if !regs.iter().all(below) { regs.retain(|r| !below(r)); }
    let hows: Vec<How> = regs.iter().map(|&(r, own, others)| match made(steps, i, r, own, others) {
        How::Loaded(load) => trace_bits(steps, i, r, own).inputs.first().map_or(How::Unknown, |input| How::Counted { load, addr: input.addr, by: By::All }),
        how => how,
    }).collect();
    if hows.contains(&How::Apart) { return Some(How::Apart); }
    // What lies below the number, and comes from a constant alone, can be a member that was put there with it.
    let made_of = destination(w).map_or(0, |rd| steps[i + 1].x[usize::from(rd)]);
    let empty = |&(r, _, others): &(u8, u64, u64)| step.x[usize::from(r)] & others == 0;
    if others < own && made_of & others != 0 && !regs.is_empty() && regs.iter().all(|r| empty(r) && by_the_code(&trace_bits(steps, i, r.0, r.2))) { return Some(How::Unknown); }
    hows.iter().copied().find(|how| *how == How::One).or_else(|| regs.iter().position(|r| !empty(r)).map(|i| hows[i])).or_else(|| hows.first().copied())
}

/// How the bits `own` of `reg`, just before step `at`, came to be there with the `others`, where they are across the edge of two numbers that a step put together: they are
/// of the one that it made, and so are the others, unless they were put there after that. `None` for other bits, and where one of the two is 0 in them: a member can have
/// fewer bits than are asked about.
fn of_two(steps: &[Step], at: usize, reg: u8, own: u64, others: u64) -> Option<How> {
    let t = trace_bits(steps, at, reg, own);
    // Where one of them can have bits in the place of the other, for all that the code says, an `orr` of the two calculates.
    let or = |i: &usize| steps[*i].word >> 24 & 0x1f == 0b0_1010;
    let i = put_together(steps, &t).or_else(|| t.trail.iter().copied().find(|i| !t.kept.contains(i)).filter(or)).filter(|_| t.end == End::Done)?;
    let (step, part) = (&steps[i], *t.parts.get(&i)?);
    let read = |bits: u64| {
        let of = needs(step.word, step.nzcv, &step.x, bits, &mut |r| known_near(steps, i, r))?;
        Some(of.regs.into_iter().filter(|&(r, bits)| r != 31 && step.x[usize::from(r)] & bits != 0).map(|(r, _)| r).collect::<Vec<u8>>())
    };
    // One register alone has some of the bits, whatever the numbers are, and another one has some of the rest.
    let alone = |bit: u64| needs(step.word, step.nzcv, &step.x, bit, &mut |r| known_near(steps, i, r)).filter(|of| of.regs.len() == 1).map(|of| of.regs[0].0);
    let both = read(part)?;
    if both.len() < 2 || !(0..64).map(|b| 1 << b).filter(|bit| part & bit != 0).any(|bit| alone(bit).is_some_and(|r| both.contains(&r))) { return None; }
    // It can have been shifted down since.
    let down = part.trailing_zeros().checked_sub(own.trailing_zeros());
    let made = steps[i + 1].x[usize::from(destination(steps[i].word)?)];
    Some(if down.is_some_and(|down| part == own << down && (steps[at].x[usize::from(reg)] ^ made >> down) & (own | others) == 0) { How::One } else { How::Apart })
}

/// `made` of the bits `own` that are followed, which are of one number.
pub fn came(steps: &[Step], at: usize, reg: u8, own: u64, others: u64) -> How { of_two(steps, at, reg, own, others).unwrap_or_else(|| made(steps, at, reg, own, others)) }

/// The same of all of the lowest `of` bits that are not `own`, below those and above them.
pub fn came_with(steps: &[Step], at: usize, reg: u8, own: u64, of: u32) -> How { came_in(steps, at, reg, own, low(of)) }

/// The same of all of the bits `all` that are not `own`.
pub fn came_in(steps: &[Step], at: usize, reg: u8, own: u64, all: u64) -> How {
    let below = low(own.trailing_zeros()) & all;
    let hows = [below, all & !own & !below].into_iter().filter(|others| *others != 0).map(|others| came(steps, at, reg, own, others)).collect::<Vec<_>>();
    match hows.as_slice() {
        [] => How::One,
        [how] => *how,
        both if both.contains(&How::Apart) => How::Apart,
        [a, b] if a == b => *a,
        [How::One, how @ How::Counted { .. }] | [how @ How::Counted { .. }, How::One] => *how,
        _ => How::Unknown,
    }
}

/// How the bits `others` of `reg`, just before step `at`, came to be there with the bits `own` of a number, all below them or all above.
fn made(steps: &[Step], at: usize, reg: u8, own: u64, others: u64) -> How {
    let (lower, upper) = if others < own { (others, own) } else { (own, others) };
    if others < own && own & 1 == 0 {
        // Copies of its sign above a number are of it. What is asked then is how the number came to be, of its last bit and those below.
        let top = 1 << (own.trailing_zeros() - 1);
        if others & top != 0 && signs(steps, at, reg, own, top) { return if others == top { How::One } else { made(steps, at, reg, top, others & !top) }; }
    }
    let over = trace_bits(steps, at, reg, upper);
    // A step that computed what is above of nothing below it computed a member of a struct, or every bit of a number by itself.
    let last_of = over.trail.iter().copied().find(|i| !over.kept.contains(i) && !makes_constant(steps, *i));
    if let Some(i) = last_of.filter(|i| over.aside.contains(i)) {
        let below = trace_bits(steps, at, reg, lower);
        let bits = match below.parts.get(&i) {
            Some(&bits) => bits,
            // It had nothing to do with the lower ones, which are where it left them.
            None => {
                let there = destination(steps[i].word).map(|rd| trace_bits(steps, i + 1, rd, lower));
                if there.is_none_or(|there| there.end != End::Done || (there.trail, there.memory) != (below.trail, below.memory)) { return How::Apart; }
                lower
            }
        };
        let made = over.parts.get(&i).copied().unwrap_or(upper);
        // The same bits of what it made are in both: n | n << 16 has the number twice.
        if made & bits != 0 { return How::Apart; }
        if own < others && copies_the_last(steps, i, bits, made) { return How::One; }
        return if others < own { bit_by_bit(steps, i, made, bits) } else { bit_by_bit(steps, i, bits, made) };
    }
    let is = match beside(steps, at, reg, own, others) {
        // The 0 that the code put above other bits is a number like another constant.
        Beside::Same if others < own && steps[at].x[usize::from(reg)] & own == 0 && over.end == End::Done && by_the_code(&over) => Beside::Read,
        // Below the upper part of a member are the rest of it and then another one. The lowest bit there is that says whose they are.
        is @ (Beside::Same | Beside::Read) if others < own => {
            let last = steps[at].x[usize::from(reg)] & others;
            let last = last & last.wrapping_neg();
            let of = trace_bits(steps, at, reg, last);
            // A constant there is another member, or what the number was counted up by.
            let counted = |i: &usize| over.trail.contains(i) && !over.kept.contains(i) && !of.kept.contains(i) && adds_up(steps[*i].word);
            // One step that calculated all of both is asked below what it had. The lowest bit of a product by 10 and a digit is the digit's alone.
            let part = |i: &usize| trace_bits(steps, at, reg, lower).parts.get(i).map(|bits| bits.count_ones());
            let one = last_of.is_some_and(|i| adds_up(steps[i].word) && part(&i) == Some(lower.count_ones()));
            match last == 0 || by_the_code(&of) {
                _ if one => is,
                true if last == 0 || by_the_code(&over) || of.trail.iter().any(counted) => is,
                true => Beside::Unknown,
                false => is.max(beside(steps, at, reg, own, last)),
            }
        }
        is => is,
    };
    if is == Beside::Another { return How::Apart; }
    let below = trace_bits(steps, at, reg, lower);
    // A product by 0x1010101 only puts a byte in four places: each of them is that byte, and the word is no number.
    let puts_copies = |i: usize| {
        let of = needs(steps[i].word, steps[i].nzcv, &steps[i].x, !0, &mut |r| known_near(steps, i, r));
        of.is_some_and(|of| of.reads.len() > 1 && of.reads.iter().all(|r| r.moved.is_some() && r.reg == of.reads[0].reg) && of.reads.iter().any(|r| r.moved != of.reads[0].moved))
    };
    if below.trail.first().is_some_and(|&i| over.trail.first() == Some(&i) && puts_copies(i)) { return How::Apart; }
    // So does an insert of a word above itself: the same bits of memory are in both, and nothing calculated.
    let bits_of = |t: &Trace| t.inputs.iter().map(|i| (i.at, crate::slice::bits_of(i))).collect::<Vec<_>>();
    let twice = bits_of(&below).iter().any(|(at, a)| bits_of(&over).iter().any(|(by, b)| at == by && a.start < b.end && b.start < a.end));
    if twice && [&below, &over].iter().all(|t| t.end == End::Done && t.trail.iter().all(|i| t.kept.contains(i))) { return How::Apart; }
    // Zeros below it, which a mask or a shift made of a number: they are of what that step made. A number that a step only put up there was asked about above.
    if others < own && is == Beside::Unknown && steps[at].x[usize::from(reg)] & lower == 0 && below.end == End::Done && by_the_code(&below) {
        let by = below.trail.first().copied().filter(|i| over.trail.contains(i) || over.kept.contains(i) || over.stays.contains(i));
        let of = by.and_then(|i| Some((i, needs(steps[i].word, steps[i].nzcv, &steps[i].x, over.parts.get(&i).copied().unwrap_or(own), &mut |r| known_near(steps, i, r))?)));
        if let Some((i, [read])) = of.as_ref().map(|(i, of)| (*i, of.reads.as_slice())) {
            return match read.moved {
                // A mask left the rest where it was: whether that was one with what the mask cleared.
                Some(0) => match made(steps, i, read.reg, read.bits, low(read.bits.trailing_zeros())) {
                    How::Loaded(load) => trace_bits(steps, i, read.reg, read.bits).inputs.first().map_or(How::Unknown, |input| How::Counted { load, addr: input.addr, by: By::Bits }),
                    how => how,
                },
                Some(1..) => How::One,
                _ => How::Unknown,
            };
        }
    }
    let computed = |t: &Trace| t.trail.iter().filter(|&&i| !t.kept.contains(&i) && !makes_constant(steps, i)).copied().collect::<Vec<_>>();
    let (of_below, of_over) = (computed(&below), computed(&over));
    // One instruction calculated all of it. A sum that left what is above as it was in an operand says nothing: the first of two members is counted up like that too.
    let as_it_was = |i: usize| {
        if !matches!(steps[i].word >> 24 & 0x1f, 0b1_0001 | 0b0_1011) { return false; }
        let bits = over.parts.get(&i).copied().unwrap_or(upper);
        let of = needs(steps[i].word, steps[i].nzcv, &steps[i].x, bits, &mut |r| known_near(steps, i, r));
        let left = destination(steps[i].word).map(|rd| steps[i + 1].x[usize::from(rd)]);
        of.zip(left).is_none_or(|(of, left)| left & bits != 0 && of.regs.iter().any(|&(r, _)| (steps[i].x[usize::from(r)] ^ left) & bits == 0))
    };
    // All of the others went through it, and not only the rest of the number.
    let (beside_it, bits) = if others < own { (&below, lower) } else { (&over, upper) };
    let all_of = |i: usize| destination(steps[i].word).is_some_and(|rd| {
        let there = trace_bits(steps, i + 1, rd, beside_it.parts.get(&i).copied().unwrap_or(bits));
        beside_it.inputs.iter().all(|a| there.inputs.iter().any(|b| (a.at, a.addr) == (b.at, b.addr))) && beside_it.trail.iter().all(|j| *j >= i || there.trail.contains(j))
    });
    let by_one = of_below.first().filter(|&&i| of_over.first() == Some(&i) && adds_up(steps[i].word) && all_of(i));
    if let (Beside::Same | Beside::Read, Some(&i)) = (is, by_one) {
        let part = |t: &Trace, bits: u64| t.parts.get(&i).copied().unwrap_or(bits);
        let (low_part, high_part) = (part(&below, lower), part(&over, upper));
        if others < own || !as_it_was(i) {
            match (if others < own { summed(steps, i, high_part, low_part) } else { summed(steps, i, low_part, high_part) }, over.inputs.as_slice()) {
                (Some(how @ (How::Apart | How::Unknown)), _) => return how,
                // Two words that were read were added up: the one that has both says it.
                (Some(how @ How::Counted { .. }), [_, _, ..]) if !as_it_was(i) => return how,
                _ => {}
            }
        }
        return match over.inputs.as_slice() {
            // Whether all of a word that was read and calculated with was one number is asked of who wrote it.
            [read] if !as_it_was(i) && below.inputs.iter().any(|b| b.at == read.at) => How::Counted { load: read.at, addr: read.addr, by: By::All },
            _ if !as_it_was(i) => How::One,
            // In 4 bytes the compiler counts up a shorter number too, whatever lies above it, unless the code asked whether the sum fits in them. What lies below a number can
            // carry into it. What it added to can have been one number, as what a loop made of the digits before is.
            _ if steps[i].word >> 31 == 0 => if others < own || flags_are_read(steps, i) || summed(steps, i, low_part, high_part) == Some(How::One) { How::One } else { How::Unknown },
            [read] => How::Counted { load: read.at, addr: read.addr, by: By::Sum },
            _ => How::One,
        };
    }
    // Above a number can be the rest of it and then another one.
    let value = steps[at].x[usize::from(reg)];
    let above = |is: Beside| (0..8).map(|b| 0xff << (8 * b) & others).filter(|bits| value & bits != 0).map(|bits| beside(steps, at, reg, own, bits)).fold(is, Beside::max);
    let is = if is == Beside::Same && own < others { above(is) } else { is };
    if is == Beside::Another { return How::Apart; }
    if is == Beside::Same { return How::One; }
    // What was computed by itself, of what was read with the other or not, was put beside it.
    let passed = |t: &Trace, i: &usize| t.trail.contains(i) || t.kept.contains(i);
    let together = of_below.is_empty() && of_over.is_empty() || of_below.iter().any(|i| passed(&over, i)) || of_over.iter().any(|i| passed(&below, i));
    if !together && below.end == End::Done && over.end == End::Done { return How::Apart; }
    if is == Beside::Unknown {
        // One byte above it that came from elsewhere is enough, whatever the rest of them are.
        let live = Live { reg: Reg::X(reg), lo: 0, hi: u64::from((64 - upper.leading_zeros()).div_ceil(8)) };
        return if own < others && word_in(steps, at, live, own, others) == WordIn::Apart { How::Apart } else { How::Unknown };
    }
    match below.inputs.iter().find(|a| over.inputs.iter().any(|b| a.at == b.at)) {
        // The code's own: nothing says whether that is one number, and it is named with the number that is a part of it.
        None => How::Apart,
        // One of them was changed in the word that was read, `n | 1` or a member of a struct.
        Some(_) if !of_below.is_empty() || !of_over.is_empty() => How::Unknown,
        Some(load) if below.trail.is_empty() && over.trail.is_empty() => How::Loaded(load.at),
        // Shifted down, the word that was read is no number yet, and the part is said to be some bits of that word.
        Some(_) => How::Apart,
    }
}

/// How the lowest `of` bits of `reg`, just before step `at`, came to be, where one sum in 4 bytes made them that left the bits above the lowest `width` as they were: as what it
/// added to had both.
pub fn added_to(steps: &[Step], at: usize, reg: u8, width: u32, of: u32) -> Option<How> {
    let t = trace_bits(steps, at, reg, low(of));
    let i = t.trail.iter().copied().find(|i| !t.kept.contains(i)).filter(|&i| steps[i].word >> 31 == 0 && t.parts.get(&i) == Some(&low(of)))?;
    summed(steps, i, low(width), low(of) & !low(width))
}

/// What the lowest `of` bits of `reg`, just before step `at`, were calculated of, where none of that was put together of several, and whether nothing lay below any of it where it was
/// read: a product by 1000 has no use for the upper bits of a number, and a register that was saved has more bytes. The upper half of 8 bytes is a number too, as in a `Result`. A
/// member of a word can be calculated with in the word, and only how that was written tells the two apart.
pub fn calculated_of(steps: &[Step], at: usize, reg: u8, of: u32) -> Option<(Vec<Input>, bool)> {
    let t = trace_bits(steps, at, reg, low(of));
    let whole = |input: &Input| input.cut.is_none_or(|cut| cut.first == 0) && t.cut.iter().all(|part| part.input != *input || part.addr == input.addr || (part.size, input.size) == (8, 4));
    let made = t.trail.iter().copied().find(|i| !t.kept.contains(i)).is_some_and(|i| calculates(steps[i].word));
    let whole = t.inputs.iter().all(whole);
    (made && t.end == End::Done && !t.inputs.is_empty() && t.joins.is_empty() && t.packed.is_empty()).then_some((t.inputs, whole))
}

/// Whether the bits `own` of `reg`, just before step `at`, which are not its lowest, were made by a calculation that used nothing below them: `state + (n << 8)` from bit 8 on. Whether
/// the word is one number or has several members, those bits were made there of what lies above that place in each operand.
pub fn is_made_in_place(steps: &[Step], at: usize, reg: u8, own: u64) -> bool {
    let first = own.trailing_zeros();
    let t = trace_bits(steps, at, reg, own);
    // An `and`, `or` or `xor` of two registers too, which had bits of both there.
    let does = |w: u32| calculates(w) || w & 0x1f00_0000 == 0x0a00_0000;
    let Some(i) = t.trail.iter().copied().find(|i| !t.kept.contains(i)).filter(|&i| does(steps[i].word) && t.parts.get(&i) == Some(&own)) else { return false };
    let w = steps[i].word;
    let Some(read) = needs(w, steps[i].nzcv, &steps[i].x, own, &mut |r| known_near(steps, i, r)) else { return false };
    // Of an operand that the calculation shifts itself, what comes to lie below that place is of no use.
    let shift = |r: u8| if matches!(w & 0x1fe0_0000, 0x0b00_0000 | 0x0a00_0000) && (w >> 16 & 31) as u8 == r && (w >> 5 & 31) as u8 != r { w >> 10 & 63 } else { 0 };
    let multiplied = crate::slice::adds_product_at(w, first, &mut |r| known_near(steps, i, r));
    let above = |&(r, bits): &(u8, u64)| r == 31 || bits.trailing_zeros() + shift(r) >= first || multiplied && crate::slice::is_factor(w, r);
    first > 0 && read.regs.iter().filter(|(_, bits)| *bits != 0).count() > 1 && read.regs.iter().filter(|(_, bits)| *bits != 0).all(above)
}

/// The step that made the lowest `of` bits of `reg`, just before step `at`, where one computed them last.
pub fn maker(steps: &[Step], at: usize, reg: u8, of: u32) -> Option<usize> {
    let t = trace_bits(steps, at, reg, low(of));
    t.trail.iter().copied().find(|i| !t.kept.contains(i))
}

/// The same of all that lies beside the `width` bits from bit `first` of the lowest `of` bits of `reg`, below them and above them. And how many of the lowest bits are the
/// number's, where another lies above it or can.
fn both(steps: &[Step], at: usize, reg: u8, (first, width): (u32, u32), of: u32) -> (How, Whole) {
    let own = low(width) << first;
    let (how, bits) = in_word(steps, at, reg, (first, width), of);
    let word = Whole { at, reg, first, of: bits, by: None };
    if matches!(how, How::One | How::Counted { .. }) { return (how, word); }
    // Beside others in the word, it can be the upper part of a number that a step made by itself: the 6 in a member of 13 that was put above another one.
    let t = trace_bits(steps, at, reg, own);
    let made_at = t.trail.iter().copied().find(|i| !t.kept.contains(i) && !makes_constant(steps, *i)).filter(|_| t.end == End::Done);
    let part = made_at.and_then(|i| Some((i, destination(steps[i].word)?, Bits::of(*t.parts.get(&i)?)))).filter(|(i, _, bits)| adds_up(steps[*i].word) && bits.first > 0 && bits.width <= width);
    // It is what is followed only where all of that came from there: the bits across the middle of two numbers that lie side by side came from both.
    let all = |(i, rd, bits): &(usize, u8, Bits)| steps.get(i + 1).is_some_and(|made| {
        // As many as that number has: the ones of another number above it are no copies of its sign.
        let n = width.min((8 * width_of(steps[*i].word) as u32).saturating_sub(bits.first));
        let (v, there) = (steps[at].x[usize::from(reg)] >> first & low(width), made.x[usize::from(*rd)] >> bits.first & low(n));
        v & low(n) == there && same(there, n, v, width)
    });
    if let Some((i, rd, bits)) = part.filter(all) {
        let of = 8 * width_of(steps[i].word) as u32;
        if let (how @ (How::One | How::Counted { .. }), of) = in_word(steps, i + 1, rd, (bits.first, bits.width), of) { 
            // The first that took it out of that: what came after can have had it beside another member.
            let by = t.taken.iter().map(|take| take.at).filter(|&at| at > i).min();
            return (how, Whole { at: i + 1, reg: rd, first: bits.first, of, by });
        }
    }
    (how, word)
}

/// Where a number is of which some bits were taken: just before step `at`, in the lowest `of` bits of `reg`, with those from its bit `first` on. `by`: the step that took
/// them out, where that was before they were put in the word that was asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Whole { at: usize, reg: u8, first: u32, of: u32, by: Option<usize> }

/// How many of the lowest bits of `reg`, just before step `at`, are a number of which some bits are those from bit `first` on: as many as it had where a step on their way made
/// or loaded it by itself, and how those above the bits came to be there. `None` where none had them with just those below them.
fn reaches(steps: &[Step], at: usize, reg: u8, (first, width): (u32, u32)) -> Option<(How, u32)> {
    let (word, t) = (steps[at].x[usize::from(reg)], trace_bits(steps, at, reg, low(width) << first));
    let steps_of = t.trail.iter().filter(|&i| t.parts.get(i).is_some_and(|part| part.trailing_zeros() == first)).filter_map(|&i| Some((i, destination(steps[i].word)?, 8 * width_of(steps[i].word) as u32)));
    let loaded = t.inputs.iter().filter_map(|input| {
        let Insn::Load { regs, .. } = decode(steps[input.at].word) else { return None };
        let (lo, bytes) = loaded_with(&steps[input.at], input.addr, 1)?;
        let rd = laid_out(&regs).into_iter().find_map(|(r, _, b)| match r { Reg::X(r) if b == bytes => Some(r), _ => None })?;
        (8 * (input.addr - lo) as u32 + input.cut.map_or(0, |cut| cut.first) == first).then_some((input.at, rd, 8 * bytes as u32))
    });
    steps_of.chain(loaded).find_map(|(i, rd, size)| {
        let number = steps[i + 1].x[usize::from(rd)] & low(size);
        let of = (64 - number.leading_zeros()).max(first + width);
        // An insert has the others in its register too.
        let above = number & !low(first + width);
        if word & low(of) != number { return None; }
        let how = if above == 0 { How::One } else { came(steps, i + 1, rd, low(width) << first, above) };
        matches!(how, How::One | How::Counted { .. }).then_some((how, of))
    })
}

/// Whether a number whose bits `own` are in the lowest `of` bits of `reg`, just before step `at`, can be the lowest `n` of them: there is nothing above those, or the highest 1 is
/// another number's.
fn ends_at(steps: &[Step], at: usize, reg: u8, own: u64, n: u32, of: u32) -> bool {
    let word = steps[at].x[usize::from(reg)] & low(of);
    word & !low(n) == 0 || came(steps, at, reg, own, 1 << word.ilog2()) == How::Apart
}

/// How many of the lowest `of` bits of `reg`, just before step `at`, are a number of which some bits are those from bit `first` on, where another one lies above it, and how
/// the rest of it came to be there. All bits of the number are below those of the other: it has as many as came there with the bits that are followed, up to the lowest
/// one that did not. Its width is that of a type where the zeros above it leave room for one. `None` where that is not known.
fn member(steps: &[Step], at: usize, reg: u8, (first, width): (u32, u32), of: u32) -> Option<(How, u32)> {
    let word = steps[at].x[usize::from(reg)] & low(of);
    let how = |end: u32| came(steps, at, reg, low(width) << first, low(end) & !low(first + width));
    // Of the rest of the number and the other one together nothing is known: each bit is asked about by itself.
    let is_other = |bit: u32| came(steps, at, reg, low(width) << first, 1 << bit) == How::Apart;
    let set: Vec<u32> = (first + width..of).filter(|b| word >> b & 1 == 1).collect();
    let (mut own, mut other) = (0, set.len());
    while own < other {
        let mid = (own + other) / 2;
        if is_other(set[mid]) { other = mid; } else { own = mid + 1; }
    }
    // The lowest that is the other's; where none of that is a 1, as of a version 0.7, how far the number goes is asked of the zeros.
    let end = set.get(own).copied().unwrap_or(of);
    if own == 0 { return if first == 0 { Some((How::One, width)) } else { reaches(steps, at, reg, (first, width)) }; }
    let top = set[own - 1] + 1;
    let one = |n: u32| Some((how(n), n)).filter(|(how, _)| matches!(how, How::One | How::Counted { .. }));
    [32, 16, 8].into_iter().filter(|&n| top <= n && n <= end).chain([top]).find_map(one).or_else(|| reaches(steps, at, reg, (first, width)))
}

/// How the others of the lowest `of` bits of `reg`, just before step `at`, came to be there with the lowest `width`, which are followed; and of how many bits the number is
/// that those are the lowest of, where another one lies above it.
fn above(steps: &[Step], at: usize, reg: u8, width: u32, of: u32) -> (How, u32) {
    match came(steps, at, reg, low(width), low(of) & !low(width)) {
        how @ (How::One | How::Counted { .. }) => (how, of),
        how => member(steps, at, reg, (0, width), of).filter(|(_, n)| how == How::Apart || ends_at(steps, at, reg, low(width), *n, of)).unwrap_or((how, of)),
    }
}

/// The same number where a step shifted it down, with another one above it, and what was left of it was no number of the program's: `w >> 4 & 0xff` of a colour of 24 bits that lies
/// below another number.
fn shifted_down(steps: &[Step], at: usize, reg: u8, width: u32) -> Option<(How, Whole)> {
    let t = trace_bits(steps, at, reg, low(width));
    let take = t.passed.first().filter(|take| take.bits & 1 == 0 && t.parts.get(&take.at) == Some(&low(width)))?;
    Some(both(steps, take.at, take.reg, (take.bits.trailing_zeros(), width), 8 * width_of(steps[take.at].word) as u32)).filter(|(how, _)| matches!(how, How::One | How::Counted { .. }))
}

/// Whether the lowest `width` bits of `reg`, just before step `at`, are all of a number: there is nothing above them, or copies of its sign, or what came there apart from it.
/// `None` where that is not known.
pub fn is_all(steps: &[Step], at: usize, reg: u8, width: u32) -> Option<bool> {
    let of = 8 * width_of(steps[at].word) as u32;
    let word = steps[at].x[usize::from(reg)] & low(of);
    if same(word & low(width), width, word, of) { return Some(true); }
    let next = word & !low(width);
    match came(steps, at, reg, low(width), next & next.wrapping_neg()) { How::Apart => Some(true), How::One | How::Counted { .. } => Some(false), _ => None }
}

/// The number that a step calculated, of which the `width` bits from bit `first` of `reg`, just before step `at`, are only some, and the first step after it that had another
/// one of it, if any had: for what `walk` can't follow, as bytes that were loaded one by one and put together again. `v`: what those bits are. No instruction is known to have taken
/// them out.
pub fn more_of(steps: &[Step], at: usize, reg: u8, (first, width): (u32, u32), v: u64) -> Option<(Met, Option<usize>)> {
    if first + width > 64 { return None; }
    let t = trace_bits(steps, at, reg, low(width) << first);
    // What turned its bytes round only put them in another order.
    let i = t.trail.iter().copied().find(|i| !t.kept.contains(i) && !turns_round(steps[*i].word)).filter(|&i| calculates(steps[i].word))?;
    let (part, rd, of) = (*t.parts.get(&i).filter(|part| **part != 0)?, destination(steps[i].word)?, 8 * width_of(steps[i].word) as u32);
    let (bits, all) = (Bits::of(part), result(steps, i)? & low(of));
    // It is what is followed by all of its bits, and those came from there in their order.
    if part != bits.mask() || bits.width != width || bits.from(all) != v & low(width) { return None; }
    let (how, n) = if bits.first == 0 { above(steps, i + 1, rd, width, of) } else {
        let (how, whole) = both(steps, i + 1, rd, (bits.first, width), of);
        if (whole.at, whole.reg, whole.first) != (i + 1, rd, bits.first) { return None; }
        (how, whole.of)
    };
    let word = all & low(n);
    if !matches!(how, How::One | How::Counted { .. }) || bits.first == 0 && all_of_it(v & low(width), width, word, n) { return None; }
    let cut = t.trail.iter().chain(&t.kept).copied().filter(|&j| j > i && result(steps, j).is_some_and(|left| left & low(of) != all)).min();
    let kept = if word >> bits.first == v & low(width) { n - bits.first } else { width };
    Some((Met { at: At::Nowhere, from: i + 1, reg: rd, word, size: u64::from(n.div_ceil(8)).next_power_of_two(), bits: n, first: bits.first, kept, signed: false, round: None, did: Did::Cut(how) }, cut))
}

/// Whether the bytes of a number that a step computed were turned round before these `bits` of `reg` came to be there, just before step `at`: the program has that number,
/// and not the word that the turned bytes are.
fn is_turned(steps: &[Step], at: usize, reg: u8, bits: u64) -> bool {
    let t = trace_bits(steps, at, reg, bits);
    let i = t.trail.iter().copied().find(|i| !t.kept.contains(i)).filter(|&i| turns_round(steps[i].word));
    i.is_some_and(|i| maker(steps, i, (steps[i].word >> 5 & 31) as u8, 8 * width_of(steps[i].word) as u32).is_some())
}

/// Whether the lowest `width` bits of `reg`, just before step `at`, are bytes that had been turned round, but not where whole bytes have them: `ntohs(x) * 8` is a shift by 13 of a
/// `rev`, and what that leaves above two bytes is no number of the program's.
pub fn is_shifted_turn(steps: &[Step], at: usize, reg: u8, width: u32) -> bool {
    let t = trace_bits(steps, at, reg, low(width));
    let Some((i, &bits)) = t.trail.iter().copied().find(|&i| turns_round(steps[i].word) || !moves_bits(steps[i].word)).filter(|&i| turns_round(steps[i].word)).and_then(|i| Some((i, t.parts.get(&i)?))) else { return false };
    result(steps, i).is_some_and(|turned| (turned & bits) >> (bits.trailing_zeros() / 8 * 8) != steps[at].x[usize::from(reg)] & low(width))
}

/// `both` for the word that the bits are in.
fn in_word(steps: &[Step], at: usize, reg: u8, (first, width): (u32, u32), of: u32) -> (How, u32) {
    let own = low(width) << first;
    // Turned round, the word is no number: the part is at its other end before that.
    let t = trace_bits(steps, at, reg, low(of));
    if t.trail.iter().chain(&t.kept).any(|&i| turns_round(steps[i].word)) { return (How::Unknown, of); }
    let below = came(steps, at, reg, own, low(first));
    if first + width >= of { return (below, of); }
    let zeros = steps[at].x[usize::from(reg)] & low(of) & !low(first + width) == 0;
    match (below, came(steps, at, reg, own, low(of) & !low(first + width))) {
        (below, above) if below == above || matches!((below, above), (How::Counted { .. }, How::One | How::Counted { .. })) => (below, of),
        (How::One | How::Counted { .. }, _) if zeros => (below, first + width),
        // Another member lies above it. What comes right after the bits can still be the rest of the number.
        (How::One | How::Counted { .. }, above) => match member(steps, at, reg, (first, width), of).filter(|(_, n)| above == How::Apart || ends_at(steps, at, reg, own, *n, of)) {
            Some((_, of)) => (below, of),
            None if above != How::Apart => (How::Unknown, of),
            None => {
                let rest = |of: u32| Some(low(of) & !low(first + width)).filter(|rest| steps[at].x[usize::from(reg)] & rest != 0);
                let next = [8, 16, 32].into_iter().filter(|&bits| bits > first + width && bits < of).find_map(rest);
                (if matches!(next.map(|rest| came(steps, at, reg, own, rest)), Some(How::Unknown | How::Loaded(_))) { How::Unknown } else { How::Apart }, of)
            }
        },
        _ => (How::Unknown, of),
    }
}

/// Go back from step `end` with a number of some `bits`, whose value is `v`, through the steps that only handed it on, to the first that made it of another. `most`
/// is how many bits it can have: `width` where that is known, and more where they are the fewest that hold it. `None` where no step did before the one that
/// computed the number, or where one is met that this does not follow; and with it, how many bits the number can have as the last load read it.
pub fn walk(steps: &[Step], end: usize, from: From, v: u64, bits: Bits, mut most: u32) -> (Option<Met>, Option<(usize, u32)>) {
    let Bits { first, mut width } = bits;
    let v = v & low(width);
    let mut place = match from { From::Register(reg) => Place::Register { reg, first }, From::Memory { addr, .. } => Place::Memory { addr: addr + u64::from(first / 8), bit: first % 8, read: None } };
    let mut below = if first == 0 { Below::None } else { Below::Dropped(At::LaterLoad) };
    // Where the byte lies in what the last store wrote, and how many bytes that were.
    let mut stored_at = None;
    // The number that some bits were taken out of from bit `first` up, the lowest `of` of `reg`.
    let taken = |how, at, Whole { at: i, reg, first, of, by }: Whole, width| {
        let at = by.map_or(at, At::Step);
        let word = steps[i].x[usize::from(reg)];
        let size = u64::from(of.div_ceil(8)).next_power_of_two();
        let word = word & low(of);
        Some(Met { at, from: i, reg, word, size, bits: of, first, kept: if word >> first == v { of - first } else { width }, signed: false, round: None, did: Did::Cut(how) })
    };
    for i in (0..end.min(steps.len())).rev() {
        let (step, w) = (&steps[i], steps[i].word);
        let insn = decode(w);
        match place {
            Place::Memory { addr, bit, read } => {
                let loaded = read.map(|(i, _)| (i, most));
                match &insn {
                    Insn::Store { regs, .. } => {
                        let Some(ea) = effective_address(&insn, &step.x) else { return (None, loaded) };
                        let size = u64::from((bit + width).div_ceil(8));
                        let Some((reg, lo, bytes)) = laid_out(regs).into_iter().map(|(r, o, b)| (r, ea.wrapping_add(o), b)).find(|&(_, lo, b)| lo < addr + size && addr < lo.saturating_add(b)) else { continue };
                        let Reg::X(reg) = reg else { return (None, loaded) };
                        if reg == 31 || addr < lo || addr + size > lo + bytes { return (None, loaded); }
                        let (first, stored) = (8 * (addr - lo) as u32 + bit, 8 * bytes as u32);
                        let all = step.x[usize::from(reg)];
                        stored_at = Some((addr - lo, bytes));
                        let round = first % 8 + width <= 8 && is_turned(steps, i, reg, low(width) << first);
                        // What a load of fewer bytes left out, and then what the store did.
                        if first == 0 && round {
                            // Of the number, it is the other end: what the load after this left out, or the store itself.
                            below = if matches!(below, Below::Dropped(_)) { below } else if !same(v, width, all & low(stored), stored) { Below::Dropped(read.map_or(At::LaterLoad, |(i, _)| At::Step(i))) }
                                else if !same(v, width, all, 64) { Below::Dropped(At::Step(i)) } else { Below::None };
                            most = width;
                        } else if first == 0 {
                            // A `w` register has zeros above it.
                            let register = if all >> 32 == 0 && stored < 32 { 32 } else { 64 };
                            for (at, word, of) in [(read.map_or(At::LaterLoad, |(i, _)| At::Step(i)), all & low(stored), stored), (At::Step(i), all, register)] {
                                let whole = match (read, from) { (Some((_, bits)), _) => bits >= stored, (None, From::Memory { narrow, .. }) => !narrow, _ => false };
                                let nothing = if of == stored { whole } else { same(all & low(stored), stored, all, register) };
                                if same(v, width, word, of) || nothing { continue; }
                                let kept = if most > width { most.min(stored) } else { width };
                                match above(steps, i, reg, width, of) {
                                    (How::Apart, _) => {}
                                    // All of the member is followed.
                                    (_, n) if n < of && all_of_it(v, width, word, n) => {}
                                    (_, n) if n < of && shifted_down(steps, i, reg, width).is_some() => return (shifted_down(steps, i, reg, width).and_then(|(how, whole)| taken(how, at, whole, width)), loaded),
                                    (how, n) => return (Some(Met { at, from: i, reg, word: word & low(n), size: u64::from(n.div_ceil(8)).next_power_of_two(), bits: n, first: 0, kept: kept.min(n), signed: false, round: None, did: Did::Cut(how) }), loaded),
                                }
                                most = width;
                            }
                            // This store put it there by itself.
                            below = Below::None;
                        } else {
                            most = width;
                            if !matches!(below, Below::Apart) {
                                // A step after the load took them out, or the load read no more.
                                let at = match below { Below::Dropped(at) => at, _ => read.map_or(At::LaterLoad, |(i, _)| At::Step(i)) };
                                below = match both(steps, i, reg, (first, width), stored) {
                                    (how @ (How::One | How::Counted { .. }), of) => return (taken(how, at, of, width), loaded),
                                    (How::Apart, _) => Below::Apart,
                                    _ => Below::Dropped(at),
                                };
                            }
                        }
                        most = most.min(stored - first);
                        place = Place::Register { reg, first };
                    }
                    Insn::Other => match memory_effect(step, steps.get(i + 1)) {
                        Effect::Nothing => {}
                        Effect::Wrote(lo, hi) | Effect::MayHave(lo, hi) if hi <= addr || addr + u64::from((bit + width).div_ceil(8)) <= lo => {}
                        _ => return (None, loaded),
                    },
                    _ => {}
                }
            }
            Place::Register { reg, first } => {
                let had = |r: u8| step.x[usize::from(r)];
                let Some(result) = steps.get(i + 1).map(|next| next.x[usize::from(reg)]) else { continue };
                match &insn {
                    Insn::Load { regs, base, .. } => {
                        if let Some((_, o, b)) = laid_out(regs).into_iter().find(|&(r, ..)| r == Reg::X(reg)) {
                            let Some(ea) = effective_address(&insn, &step.x) else { return (None, None) };
                            // Of a longer number the load left the lower part, and the zeros above it or the copies of its sign: -56 of 456 that was stored in a byte.
                            let (own, filled) = (8 * b as u32, sign_extended_width(w).map_or(0, |bytes| 8 * bytes as u32));
                            let signed = first == 0 && width <= filled && same(v, own, result, width);
                            if first < own && first + width > own && (signed || result & !low(own) == 0) { width = own - first; }
                            if first + width > 8 * b as u32 { return (None, None); }
                            most = most.min(8 * b as u32 - first);
                            place = Place::Memory { addr: ea.wrapping_add(o) + u64::from(first / 8), bit: first % 8, read: Some((i, 8 * b as u32 - first)) };
                        } else if *base == reg && writes_back(&insn) { return (None, None); }
                    }
                    Insn::Store { base, .. } => if *base == reg && writes_back(&insn) { return (None, None); },
                    Insn::Mov { rd: Reg::X(rd), rm, bytes } if *rd == reg => {
                        let Reg::X(rm) = *rm else { return (None, None) };
                        if rm == 31 { return (None, None); }
                        let word = had(rm);
                        if *bytes == 4 {
                            if first == 0 { width = width.min(32); }
                            if first + width > 32 { return (None, None); }
                            // The number alone was left of what the register had.
                            if first == 0 && same(v, width, result, 64) && !same(v, width, word, 64) {
                                match came(steps, i, rm, low(width), !low(width)) {
                                    How::Apart => {}
                                    how => return (Some(Met { at: At::Step(i), from: i, reg: rm, word, size: 8, bits: 64, first: 0, kept: if most > width { 32 } else { width }, signed: false, round: None, did: Did::Cut(how) }), None),
                                }
                                most = width;
                            }
                            most = most.min(32 - first);
                        }
                        place = Place::Register { reg: rm, first };
                    }
                    Insn::Other if lane_move(w).is_some_and(|m| m.rd == Reg::X(reg)) => return (None, None),
                    Insn::Other if computes_x(w, reg) => {
                        let of_step = 8 * width_of(w) as u32;
                        // A quotient by a power of two, which a trace takes for a shift, of a number that another step here made.
                        let (dividend, by) = ((w >> 5 & 31) as u8, had((w >> 16 & 31) as u8) & low(of_step));
                        if divides(w) && first == 0 && v <= low(width) && by.is_power_of_two() && by > 1 && dividend != 31 && same(v, width, result, of_step) && maker(steps, i, dividend, of_step).is_some() {
                            return (Some(Met { at: At::Step(i), from: i, reg: dividend, word: had(dividend) & low(of_step), size: u64::from(of_step) / 8, bits: of_step, first: 0, kept: 0, signed: false, round: None, did: Did::Changed }), None);
                        }
                        if turns_round(w) {
                            // Each byte is as it was, wherever it is.
                            let of = needs(w, step.nzcv, &step.x, low(width) << first, &mut |r| known_near(steps, i, r)).filter(|_| first % 8 + width <= 8);
                            let (Below::None | Below::Dropped(_), Some(of)) = (below, of) else { return (None, None) };
                            let [read] = of.reads.as_slice() else { return (None, None) };
                            let (at, all) = (read.bits.trailing_zeros(), had(read.reg) & low(of_step));
                            if at % 8 != first % 8 || read.bits != low(width) << at || maker(steps, i, read.reg, of_step).is_none() { return (None, None); }
                            let at_step = match below { Below::Dropped(at) => at, _ => At::Step(i) };
                            // All of the number is in the byte, whatever lies above it.
                            let (how, n) = if at > 0 || same(v, width, all, of_step) { (How::One, of_step) } else { above(steps, i, read.reg, width, of_step) };
                            if at == 0 && all_of_it(v, width, all & low(n), n) { below = Below::None; }
                            else {
                                // A load that is said to have left the others out has to be known.
                                if at == 0 && at_step == At::LaterLoad && matches!(from, From::Memory { narrow: false, .. }) { return (None, None); }
                                let (how, whole) = if at > 0 { both(steps, i, read.reg, (at, width), of_step) }
                                    else { (how, Whole { at: i, reg: read.reg, first: 0, of: n, by: None }) };
                                if !matches!(how, How::One | How::Counted { .. }) { return (None, None); }
                                return (taken(how, at_step, whole, width).map(|met| Met { round: stored_at.filter(|_| at_step == At::LaterLoad), kept: width, ..met }), None);
                            }
                            place = Place::Register { reg: read.reg, first: 0 };
                            continue;
                        }
                        let mut known = |r| known_near(steps, i, r);
                        let Some(of) = needs(w, step.nzcv, &step.x, low(width) << first, &mut known) else { return (None, None) };
                        let (Some(up), Some(read)) = (of.handed(low(width) << first), of.reads.first()) else { return (None, None) };
                        let (word, at, wide) = (had(read.reg) & low(of_step), read.bits.trailing_zeros(), read.bits.count_ones());
                        if at as i32 + up != first as i32 { return (None, None); }
                        // What is above the number, in the register that was read and in the result.
                        let (was, is) = ((word >> at).checked_shr(wide).unwrap_or(0), (result >> first).checked_shr(wide).unwrap_or(0));
                        // An insert of a member that has more bits than are followed cut nothing off: they were taken out of the member after that.
                        let member = if inserts(w) && at == 0 && read.reg != reg { (w >> 10 & 63) + 1 } else { wide };
                        let nothing = same(v, wide, word >> at, of_step - at) || member > wide && !same(v, wide, word, member);
                        if at == 0 && !nothing && is != was {
                            // An instruction that has none of it in its result, but its own zeros or another register's bits, kept the lowest bits. They can be more than
                            // those that hold the number.
                            let mut dropped = |kept: u32| {
                                let above = low(of_step) & !low(first + kept);
                                above == 0 || needs(w, step.nzcv, &step.x, above, &mut known).is_some_and(|of| of.regs.iter().all(|&(r, bits)| r != read.reg || bits & !low(kept) == 0))
                            };
                            let mut more = wide..if first == 0 { (most + 1).min(of_step) } else { wide + 1 };
                            let kept = more.find(|&kept| all_of_it(v, wide, result >> first, kept) && dropped(kept)).or((of.packed && puts_in(w)).then_some(wide));
                            if let Some(kept) = kept {
                                match above(steps, i, read.reg, kept, of_step) {
                                    (How::Apart, _) => most = wide,
                                    (_, n) if n < of_step && all_of_it(v, wide, word, n) => most = wide,
                                    (_, n) if n < of_step && shifted_down(steps, i, read.reg, wide).is_some() => return (shifted_down(steps, i, read.reg, wide).and_then(|(how, whole)| taken(how, At::Step(i), whole, wide)), None),
                                    // Another member can lie above it, and it can have more bits than were kept: s.0 & 15 of a struct in one register.
                                    (how, n) => return (Some(Met { at: At::Step(i), from: i, reg: read.reg, word: word & low(n), size: u64::from(n.div_ceil(8)).next_power_of_two(), bits: n, first: 0, kept: kept.min(n), signed: false, round: None, did: Did::Cut(how) }), None),
                                }
                            } else if first == 0 && most > wide && all_of_it(v, wide, result, most) {
                                return (Some(Met { at: At::Step(i), from: i, reg: read.reg, word: word & low(most), size: u64::from(most.min(of_step).div_ceil(8).next_power_of_two()), bits: most.min(of_step), first: 0, kept: 0, signed: false, round: None, did: Did::Changed }), None);
                            } else { most = wide; }
                        } else if !all_of_it(v, wide, result >> first, most.min(64 - first)) { most = wide; }
                        if at == 0 { below = Below::None; }
                        // What was below them is not there any more, or is another number there.
                        else if !matches!(below, Below::Apart) && (at != first || (word ^ result) & low(at) != 0) {
                            let at_step = match below { Below::Dropped(at) => at, _ => At::Step(i) };
                            below = match both(steps, i, read.reg, (at, wide), of_step) {
                                (how @ (How::One | How::Counted { .. }), of) => {
                                    let met = taken(how, at_step, of, wide);
                                    // `sbfx w0, w8, #1, #15` took the sign from bit 15: the number has 16 bits, and one.
                                    let top = w >> 10 & 63;
                                    let signed = |met: &Met| w & 0x7f80_0000 == 0x1300_0000 && at_step == At::Step(i) && met.from == i && matches!(top, 7 | 15 | 31) && met.bits > top + 1
                                        && same(met.word & low(top + 1), top + 1, met.word, met.bits) && met.first < top;
                                    return (met.map(|met| if signed(&met) { Met { word: met.word & low(top + 1), size: u64::from(top + 1) / 8, bits: top + 1, signed: true, ..met } } else { met }), None);
                                }
                                (How::Apart, _) => Below::Apart,
                                _ => Below::Dropped(at_step),
                            };
                        }
                        most = most.min(of_step - at);
                        width = wide;
                        place = Place::Register { reg: read.reg, first: at };
                    }
                    // A system call's answer, or an instruction there is no rule for.
                    _ => if had(reg) != result { return (None, None); },
                }
            }
        }
    }
    (None, match place { Place::Memory { read: Some((i, _)), .. } => Some((i, most)), _ => None })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `super::walk` for the lowest `width` bits.
    fn walk(steps: &[Step], end: usize, from: From, v: u64, width: u32, most: u32) -> (Option<Met>, Option<(usize, u32)>) { super::walk(steps, end, from, v, Bits { first: 0, width }, most) }

    const NOP: u32 = 0xd503_201f;
    /// A quotient by 256 of a product is computed from the product at its own step: mul x8, x1, x2; mov w10, #0x100; udiv x9, x8, x10. Of a number that was read, the
    /// arithmetic says it.
    #[test]
    fn a_quotient_of_a_number_that_was_made_here_is_computed_from_that() {
        let met = |how| { let w = after(how, 210_003, &[(0x5280_200a, Some((10, 256))), (0x9aca_0909, Some((9, 820)))]); walk(&w, w.len() - 1, From::Register(9), 820, 64, 64).0.map(|m| (m.at, m.word, m.did)) };
        assert_eq!(met(How::One), Some((At::Step(4), 210_003, Did::Changed)));
        assert_eq!(met(How::Loaded(2)), None);
    }

    /// A number of 8 bytes that was cut to 4 of them on the way: `n as u32 as u64`, by a move and by a load, whose upper half is zeros and is of the number.
    #[test]
    fn a_number_that_was_cut_to_half_of_its_own_width_is_said_to_be() {
        let word = 12_885_125_583;
        let cut = |size| Some((size, word, 32, Did::Cut(How::One)));
        let met = |w: &[Step], from| walk(w, w.len() - 1, from, 223_695, 64, 64).0.map(|m| (m.at, m.word, m.kept, m.did));
        // mov w9, w8; and str x8, [x7]; ldr w9, [x7]
        assert_eq!(met(&after(How::One, word, &[(0x2a08_03e9, Some((9, 223_695)))]), From::Register(9)), cut(At::Step(3)));
        assert_eq!(met(&after(How::One, word, &[(0xf900_00e8, None), (0xb940_00e9, Some((9, 223_695)))]), From::Register(9)), cut(At::Step(4)));
        assert_eq!(met(&after(How::Apart, 3 << 32 | 223_695, &[(0x2a08_03e9, Some((9, 223_695)))]), From::Register(9)), None, "the first of two members");
    }

    /// strb w8, [x7]; ldrsb w9, [x7], and strh w8, [x7]; ldrsh x9, [x7]: -56 is the low byte of 456, and -31072 the low two of 100000, and the store cut them. It cut nothing of a -56.
    /// In 8 bytes a register of 4 has another number.
    #[test]
    fn a_number_that_a_store_cut_and_a_load_gave_its_sign_is_said_to_be_a_part() {
        let met = |word: u64, [store, load]: [u32; 2], v: u64, width: u32| {
            let w = after(How::One, word, &[(store, None), (load, Some((9, v)))]);
            walk(&w, w.len() - 1, From::Register(9), v, width, width).0.map(|m| (m.at, m.word, m.kept, m.did))
        };
        let (byte, two) = ([0x3900_00e8, 0x39c0_00e9], [0x7900_00e8, 0x7980_00e9]);
        assert_eq!(met(456, byte, 0xffff_ffc8, 32), Some((At::Step(3), 456, 8, Did::Cut(How::One))));
        assert_eq!(met(100_000, two, -31_072i64 as u64, 64), Some((At::Step(3), 100_000, 16, Did::Cut(How::One))));
        assert_eq!([met(0xffff_ffc8, byte, 0xffff_ffc8, 32), met(456, byte, 0xffff_ffc8, 64)], [None; 2]);
    }

    /// lsr x9, x8, #16; str w3, [x7]; strh w9, [x7, #4]; ldr x10, [x7]; str x10, [x7, #8]; ldrh w11, [x7, #12]: the shift took it out of the number, and the load only
    /// left out the member that it was put beside.
    #[test]
    fn a_part_that_was_stored_beside_another_member_was_taken_out_before_that() {
        let all = 3 << 32 | 6;
        let w = after(How::One, 208_991, &[(0xd350_fd09, Some((9, 3))), (0xb900_00e3, None), (0x7900_08e9, None), (0xf940_00ea, Some((10, all))), (0xf900_04ea, None), (0x7940_18eb, Some((11, 3)))]);
        assert_eq!(walk(&w, w.len() - 1, From::Register(11), 3, 16, 64).0.map(|m| (m.at, m.word, m.first)), Some((At::Step(3), 208_991, 16)));
    }

    /// ldr x1, [x6]; ldr x2, [x6, #8]; and then mul x8, x1, x2; or two sums side by side, add w4, w1, #1; add w5, w2, #1; orr x8, x4, x5, lsl #32; or ldr x8, [x6, #16].
    const OPERANDS: [(u32, Option<(u8, u64)>); 2] = [(0xf940_00c1, Some((1, 70001))), (0xf940_04c2, Some((2, 3)))];
    const MUL: u32 = 0x9b02_7c28;
    const APART: [u32; 3] = [0x1100_0424, 0x1100_0445, 0xaa05_8088];
    const LOAD: u32 = 0xf940_08c8;

    /// A window of `words`, the last of which is followed by what `wrote` says: for each word the register it writes and the value.
    fn win(words: &[(u32, Option<(u8, u64)>)]) -> Vec<Step> {
        let mut x = [0u64; 32];
        for (r, v) in [(3, 6), (6, 0x9000), (7, 0xa000)] { x[r] = v; }
        let mut steps = Vec::new();
        for &(word, wrote) in OPERANDS.iter().chain(words).chain([&(NOP, None)]) {
            steps.push(Step { pc: 0x4000 + 4 * steps.len() as u64, word, x, nzcv: 0 });
            if let Some((r, v)) = wrote { x[usize::from(r)] = v; }
        }
        steps
    }

    /// `word`, 4148 or 210003 or what is given, made in x8 as `how` says, and then `more`.
    fn after(how: How, word: u64, more: &[(u32, Option<(u8, u64)>)]) -> Vec<Step> {
        let mut spec = match how {
            How::One => vec![(MUL, Some((8, word)))],
            How::Apart => vec![(APART[0], Some((4, word & 0xffff_ffff))), (APART[1], Some((5, word >> 32))), (APART[2], Some((8, word)))],
            _ => vec![(LOAD, Some((8, word)))],
        };
        spec.extend(more);
        win(&spec)
    }

    /// What the walk from x9 at the end of the window meets, for `v` in `width` bits of `most`.
    fn met(steps: &[Step], v: u64, width: u32, most: u32) -> Option<(At, Did, u64)> { walk(steps, steps.len() - 1, From::Register(9), v, width, most).0.map(|m| (m.at, m.did, m.word)) }

    #[test]
    fn a_byte_of_a_number_that_was_turned_round_is_one_of_the_number() {
        // rev w8, w8; lsr w9, w8, #24: the last byte of 210003, which is 0x33453. With a number that was read, nothing says which of the two words is the program's.
        let bytes = [(0x5ac0_0908, Some((8, 0x5334_0300))), (0x5318_7d09, Some((9, 0x53)))];
        assert_eq!(met(&after(How::One, 210_003, &bytes), 0x53, 8, 8), Some((At::Step(4), Did::Cut(How::One), 210_003)));
        assert_eq!(met(&after(How::Loaded(2), 210_003, &bytes), 0x53, 8, 8), None);
        // ubfx w9, w8, #16, #8, and and w9, w8, #0xff, which is the first byte of all: they are bits of the number too, at the step that took them out.
        for (word, v, first) in [(0x5310_5d09, 0x34, 8), (0x1200_1d09, 0, 24)] {
            let w = after(How::One, 210_003, &[bytes[0], (word, Some((9, v)))]);
            let met = walk(&w, w.len() - 1, From::Register(9), v, 8, 8).0.map(|m| (m.at, m.word, m.first, m.kept));
            assert_eq!(met, if first == 8 { Some((At::Step(4), 210_003, first, 8)) } else { Some((At::Step(4), 0x5334_0300, 0, 8)) }, "{word:#x}");
        }
        // lsr w9, w8, #28: the upper four bits of that byte are bits 4 to 7 of the number.
        let upper = after(How::One, 210_003, &[bytes[0], (0x531c_7d09, Some((9, 5)))]);
        assert_eq!(walk(&upper, upper.len() - 1, From::Register(9), 5, 4, 4).0.map(|m| (m.at, m.word, m.first, m.kept)), Some((At::Step(4), 210_003, 4, 4)));
        // str w8, [x7]; ldrb w4, [x7, #2]; ldrb w5, [x7, #3]; orr w9, w5, w4, lsl #8: two bytes, read one by one. They are bits of the number, and no step is known to have
        // taken them out; the `rev` is the first that had another one.
        let two = after(How::One, 210_003, &[bytes[0], (0xb900_00e8, None), (0x3940_08e4, Some((4, 0x34))), (0x3940_0ce5, Some((5, 0x53))), (0x2a04_20a9, Some((9, 0x3453)))]);
        assert_eq!(met(&two, 0x3453, 16, 16), None);
        assert_eq!(more_of(&two, two.len() - 1, 9, (0, 16), 0x3453).map(|(m, by)| (m.at, m.from, m.word, m.first, by)), Some((At::Nowhere, 3, 210_003, 0, Some(3))));
        assert_eq!(more_of(&two, two.len() - 1, 9, (0, 16), 0x3452), None, "another value");
        // The byte 7 of a number that has no more than that is all of it.
        assert_eq!(met(&after(How::One, 7, &[(0x5ac0_0908, Some((8, 0x0700_0000))), (0x5318_7d09, Some((9, 7)))]), 7, 8, 8), None);
    }

    #[test]
    fn a_step_that_keeps_the_low_bits_cut_the_number_by_how_that_was_made() {
        let word = 5 << 32 | 223_695;
        // and x9, x8, #0xffff; bfxil x9, x8, #0, #32; mov w9, w8
        for (cut, value, v, width) in [(0x9240_3d09, 13_395, 13_395, 16), (0xb340_7d09, 9 << 32 | 223_695, 223_695, 32), (0x2a08_03e9, 223_695, 223_695, 32)] {
            let word = if width == 16 { 210_003 } else { word };
            assert_eq!(met(&after(How::One, word, &[(cut, Some((9, value)))]), v, width, width), Some((At::Step(3), Did::Cut(How::One), word)), "{cut:#x}");
            assert_eq!(met(&after(How::Loaded(2), word, &[(cut, Some((9, value)))]), v, width, width), Some((At::Step(3), Did::Cut(How::Loaded(2)), word)), "{cut:#x}");
            if width == 32 { assert_eq!(met(&after(How::Apart, word, &[(cut, Some((9, value)))]), v, width, width), None, "{cut:#x}: a neighbour is left behind"); }
        }
        // bfi x8, x3, #32, #32, and movk x8, #9, lsl #16, in the number's own register, and then mov x9, x8.
        let own = |how, word, over, to, v, width| met(&after(how, word, &[(over, Some((8, to))), (0xaa08_03e9, Some((9, to)))]), v, width, width);
        assert_eq!(own(How::One, word, 0xb360_7c68, 6 << 32 | 223_695, 223_695, 32), Some((At::Step(3), Did::Cut(How::One), word)));
        assert_eq!(own(How::Apart, word, 0xb360_7c68, 6 << 32 | 223_695, 223_695, 32), None);
        assert_eq!(own(How::One, 210_003, 0xf2a0_0128, 9 << 16 | 13_395, 13_395, 16), Some((At::Step(3), Did::Cut(How::One), 210_003)));
    }

    #[test]
    fn what_a_calculation_in_32_bits_left_above_a_shorter_number_was_in_its_register() {
        // ldr w8, [x6, #16]; lsr w8, w8, #16; sub w9, w8, #1; strb w9, [x7]: a byte of a word less one, with what was above it in the word
        let load = |load, word: u64| [(load, Some((8, word))), (0x5310_7d08, Some((8, word >> 16))), (0x5100_0509, Some((9, (word >> 16) - 1))), (0x3900_00e9, None)];
        let w = win(&load(0xb940_10c8, 0xff81_8000));
        assert_eq!(walk(&w, 6, From::Memory { addr: 0xa000, narrow: true }, 128, 8, 8).0.map(|m| (m.at, m.word)), Some((At::Step(5), 65408)));
        // ldrb w8; ldrb w4; add w9, w8, w4: 300, of two bytes and nothing else
        let w = win(&[(0x3940_40c8, Some((8, 200))), (0x3940_44c4, Some((4, 100))), (0x0b04_0109, Some((9, 300))), (0x3900_00e9, None)]);
        assert_eq!(walk(&w, 6, From::Memory { addr: 0xa000, narrow: true }, 44, 8, 8).0.map(|m| (m.at, m.did, m.word)), Some((At::Step(5), Did::Cut(How::One), 300)));
    }

    #[test]
    fn the_copies_of_a_sign_were_made_with_the_number() {
        // ldr w8, [x6, #16]; asr w9, w8, #16: all bits but the last, and the last. The same of orr w9, w8, w8, lsl #16, which has a word twice.
        let made = |word: u32, left: u64, lower, upper| { let w = win(&[(0xb940_10c8, Some((8, 0x8f8f_9da1))), (word, Some((9, left)))]); made(&w, w.len() - 1, 9, lower, upper) };
        assert_eq!(made(0x1310_7d09, 0xffff_8f8f, 0x7fff_ffff, 1 << 31), How::One);
        assert_ne!(made(0x2a08_4109, 0x9fff_9da1, 0xffff, 0xffff_0000), How::One);
    }

    #[test]
    fn a_member_that_was_computed_and_then_put_beside_the_others_was_made_apart_from_them() {
        let made = |words: &[(u32, Option<(u8, u64)>)], reg, lower, upper| { let w = win(words); made(&w, w.len() - 1, reg, lower, upper) };
        // A date in one word, of which the year is counted up and the rest is stored beside it: ldr w8, [x6, #16]; add w9, w8, #1; strh w9, [x7]; lsr w4, w8, #16;
        // strh w4, [x7, #2]; ldr w0, [x7]
        let date = |change, changed| [(0xb940_10c8, Some((8, 0x0b04_07e9))), (change, Some((9, changed))), (0x7900_00e9, None), (0x5310_7d04, Some((4, 0x0b04))), (0x7900_04e4, None), (0xb940_00e0, Some((0, 0x0b04_07ea)))];
        assert_eq!(made(&date(0x1100_0509, 0x0b04_07ea), 0, 0xffff, 0xffff_0000), How::Apart);
        // Three sums side by side, as the compiler has them: and w8, w0, #0xff0000; lsr w9, w1, #8; ubfx w10, w1, #16, #8; add w11, w1, w0; add w9, w9, w0, lsr #8;
        // add w8, w10, w8, lsr #16; ubfiz w9, w9, #8, #8; orr w0, w9, w8, lsl #16; bfxil w0, w11, #0, #8
        let sums = |first: [(u32, Option<(u8, u64)>); 2]| [first[0], first[1], (0x1210_1c08, Some((8, 0xf_0000))), (0x5308_7c29, Some((9, 0x202))), (0x5310_5c2a, Some((10, 2))), (0x0b00_002b, Some((11, 0x11_0d05))),
            (0x0b40_2129, Some((9, 0x110d))), (0x0b48_4148, Some((8, 0x11))), (0x5318_1d29, Some((9, 0x0d00))), (0x2a08_4120, Some((0, 0x11_0d00))), (0x3300_1d60, Some((0, 0x11_0d05)))];
        // The operands from memory, and as constants: ldr w0, [x6, #16]; ldr w1, [x6, #20]; and movz w0, #0xb04; movz w1, #0x201.
        assert_eq!(made(&sums([(0xb940_10c0, Some((0, 0xf_0b04))), (0xb940_14c1, Some((1, 0x2_0201)))]), 0, 0xff, 0xff00), How::Apart);
        assert_eq!(made(&sums([(0x5281_6080, Some((0, 0xb04))), (0x5280_4021, Some((1, 0x201)))]), 0, 0xff, 0xff00), How::Apart);
        // The day of a date that is a constant, movz w8, #2025; movk w8, #0xb04, lsl #16, or was read, ldr w8, [x6, #16], is added to: movz w4, #0xe00, lsl #16; add w9, w8, w4
        let added = [(0x52a1_c004, Some((4, 14 << 24))), (0x0b04_0109, Some((9, 0x1904_07e9)))];
        assert_eq!(made(&[&[(0x5280_fd28, Some((8, 2025))), (0x72a1_6088, Some((8, 0x0b04_07e9)))], &added[..]].concat(), 9, 0xffff, 0xffff_0000), How::Apart);
        assert_eq!(made(&[&[(0xb940_10c8, Some((8, 0x0b04_07e9)))], &added[..]].concat(), 9, 0xffff, 0xffff_0000), How::Counted { load: 2, addr: 0x9010, by: By::Bits });
        // A member of a bitfield that the code sets in its place, and the word shifted down to it: ldr w8, [x6, #16]; and w8, w8, #0xfffff00f; mov w9, #0x50; orr w8, w8, w9; lsr w9, w8, #4
        assert_eq!(made(&[(0xb940_10c8, Some((8, 0x2_a330))), (0x1214_5d08, Some((8, 0x2_a000))), (0x5280_0a09, Some((9, 0x50))), (0x2a09_0108, Some((8, 0x2_a050))), (0x5304_7d09, Some((9, 0x2a05)))], 9, 0xff, 0xff00), How::Apart);
        // A word of which an instruction changed the lowest bits alone is one number, or two: orr w9, w8, #1; with ldr x8, [x6, #16], add x9, x8, #1; and add w9, w8, #1
        assert_eq!(made(&[(0xb940_10c8, Some((8, 0x0b04_07ea))), (0x3200_0109, Some((9, 0x0b04_07eb)))], 9, 0xffff, 0xffff_0000), How::Unknown);
        assert_eq!(made(&[(0xf940_08c8, Some((8, 5 << 32 | 7))), (0x9100_0509, Some((9, 5 << 32 | 8)))], 9, 0xffff_ffff, 0xffff_ffff_0000_0000), How::Counted { load: 2, addr: 0x9010, by: By::Sum });
        assert_eq!(made(&[(0xb940_10c8, Some((8, 0x0b04_07ea))), (0x1100_0509, Some((9, 0x0b04_07eb)))], 9, 0xffff, 0xffff_0000), How::Unknown);
        // What it added to says it: ldp w1, w2, [x6]; add w8, w2, w1, of 300 and 156. A product, mul w1, w1, w2, is one: 300, and add w8, w1, w2 of it.
        let of_sum = |s: &[(u32, Option<(u8, u64)>)]| { let w = win(s); super::added_to(&w, w.len() - 1, 8, 8, 32) };
        assert_eq!(of_sum(&[(0x2940_08c1, Some((1, 300))), (0x0b01_0048, Some((8, 456)))]), Some(How::Counted { load: 2, addr: 0x9000, by: By::All }));
        assert_eq!(of_sum(&[(0x1b02_7c21, Some((1, 300))), (0x0b02_0028, Some((8, 456)))]), Some(How::One));
        assert_eq!(of_sum(&[(0xb940_10c8, Some((8, 456)))]), None);
        // A digit that a number was made of has its own bits, and those are not what lies above the number: ldrb w9, [x6]; sub w9, w9, #0x30; ldrb w11, [x6, #1]; sub w11, w11, #0x30;
        // mov w12, #10; madd w9, w9, w12, w11, of '3', '0' and then of 30 and '0'; lsl x8, x9, #32; lsr x8, x8, #32
        let parsed = [(0x3940_00c9, Some((9, 0x33))), (0x5100_c129, Some((9, 3))), (0x3940_04cb, Some((11, 0x30))), (0x5100_c16b, Some((11, 0))), (0x5280_014c, Some((12, 10))), (0x1b0c_2d29, Some((9, 30))),
                      (0x3940_08cb, Some((11, 0x30))), (0x5100_c16b, Some((11, 0))), (0x1b0c_2d29, Some((9, 300))), (0xd360_7d28, Some((8, 300 << 32))), (0xd360_fd08, Some((8, 300)))];
        assert_eq!(made(&parsed, 8, 0xff, 0xffff_ff00), How::One);
        // Nor are the lower bits another number's, though the lowest is the last digit's alone.
        let odd = parsed.map(|(word, wrote)| (word, wrote.map(|(r, v)| (r, match v { 300 => 301, _ if v == 300 << 32 => 301 << 32, _ => v }))));
        let odd = [&odd[..6], &[(0x3940_08cb, Some((11, 0x31))), (0x5100_c16b, Some((11, 1)))], &odd[8..]].concat();
        assert_eq!(made(&odd, 8, 0xffff_ff00, 0xff), How::One);
        // Where it was shifted up, the zeros below it are none of it.
        let up = [&odd[..8], &[(0x1b0c_7d29, Some((9, 300))), (0x0b0b_0129, Some((9, 301))), (0xd360_7d28, Some((8, 301 << 32)))]].concat();
        assert_eq!([made(&up[..10], 9, 0xff, 0xffff_ff00), made(&up[..10], 9, 0xffff_ff00, 0xff), made(&up, 8, 0xffff_ff00 << 32, 0xff << 32)], [How::One; 3]);
        assert_ne!(made(&up, 8, 0xffff_ff00 << 32, 0xff_ffff_ffff), How::One);
        // The same with mul w9, w9, w12 and add w9, w9, w11 for the last two
        let parsed = [&parsed[..8], &[(0x1b0c_7d29, Some((9, 300))), (0x0b0b_0129, Some((9, 300)))]].concat();
        assert_eq!(made(&parsed, 9, 0xff, 0xffff_ff00), How::One);
        // The same sum, where the code asks whether it was too big for 4 bytes: adds w9, w8, #1; str w9, [x7]; cset w10, hs. Not where a compare has set the flags since: cmp w8, #1
        let asked = |more: &[(u32, Option<(u8, u64)>)]| made(&[&[(0xb940_10c8, Some((8, 0x0b04_07ea))), (0x3100_0509, Some((9, 0x0b04_07eb)))][..], more].concat(), 9, 0xffff, 0xffff_0000);
        let cset = (0x1a9f_37ea, Some((10, 0)));
        assert_eq!([asked(&[(0xb900_00e9, None), cset]), asked(&[(0x7100_051f, None), cset]), asked(&[])], [How::One, How::Unknown, How::Unknown]);
        // A debug build compares the sum with what it added to: add w9, w8, #1; str w9, [x7]; cmp w9, w8; b.lo. With the lowest byte of that, cmp w9, w8, uxtb, it is one of a byte.
        let compared = |by: u32| made(&[(0xb940_10c8, Some((8, 0x0b04_07ea))), (0x1100_0509, Some((9, 0x0b04_07eb))), (0xb900_00e9, None), (by, None), (0x5400_0003, None)], 9, 0xffff, 0xffff_0000);
        assert_eq!([compared(0x6b08_013f), compared(0x6b28_013f)], [How::One, How::Unknown]);
        // A product of two words, mul w8, w1, w2, with zeros in the upper half of the register: of what the register had above a byte, and of the word alone.
        for upper in [!0xff, 0xffff_ff00] { assert_eq!(made(&[(0x1b02_7c28, Some((8, 210_003)))], 8, 0xff, upper), How::One, "{upper:#x}"); }
        // Of the operands loaded as a pair, ldp w1, w2, [x6]
        for upper in [!0xff, 0xffff_ff00] { assert_eq!(made(&[(0x2940_08c1, Some((1, 700))), (0x1b02_7c28, Some((8, 2100)))], 8, 0xff, upper), How::One, "a pair, {upper:#x}"); }
        // Asked of the bits below, a sum of 4 bytes is one number: it can carry into those above. ldrh w8, [x6, #16]; add w9, w8, #1: 10, of which the bits from bit 2 on are 2
        assert_eq!(made(&[(0x7940_20c8, Some((8, 9))), (0x1100_0509, Some((9, 10)))], 9, 0xfffc, 3), How::One);
        // A number that was put in a register twice, and the second of them counted up: ldrh w8, [x6, #16]; orr w0, w8, w8, lsl #16; add w0, w0, #0xd0, lsl #12
        let twice = [(0x7940_20c8, Some((8, 26_820))), (0x2a08_4100, Some((0, 26_820 << 16 | 26_820))), (0x1143_4000, Some((0, 26_833 << 16 | 26_820)))];
        assert_eq!([made(&twice, 0, 0xffff_0000, 0xffff), made(&twice, 0, 0xfffe_0000, 0x1_ffff)], [How::Apart; 2]);
        // A byte that one was taken from, as a debug build has it, beside other members: nothing says that its lowest six bits are a number. ldr w8, [x6, #16]; subs w10, w8, #1; ldr w8, [x7];
        // and w10, w10, #0xff; and w8, w8, #0xffffff00; orr w8, w8, w10
        let less = [(0xb940_10c8, Some((8, 0xffff_ffa2))), (0x7100_050a, Some((10, 0xffff_ffa1))), (0xb940_00e8, Some((8, 0x500))), (0x1200_1d4a, Some((10, 0xa1))), (0x1218_5d08, Some((8, 0x500))), (0x2a0a_0108, Some((8, 0x5a1)))];
        assert_eq!(super::both(&win(&less), 8, 8, (2, 4), 32).0, How::Unknown);
        // One that was only put there twice: ldr w8, [x6, #16]; orr x0, x8, x8, lsl #32
        assert_eq!(made(&[(0xb940_10c8, Some((8, 7))), (0xaa08_8100, Some((0, 7 << 32 | 7)))], 0, 0xffff_ffff, 0xffff_ffff_0000_0000), How::Apart);
        // Two members that an insert put side by side, both counted up by one sum: ldrh w8, [x6, #16]; ldr w1, [x6, #20]; bfi w8, w1, #16, #16; mov w9, #0x3b;
        // movk w9, #0xd00, lsl #16; add w8, w8, w9. The first by itself, with nothing below it: lsl w8, w8, #16; and the same sum.
        let k = [(0x5280_0769, Some((9, 0x3b))), (0x72a1_a009, Some((9, 0xd00_003b)))];
        let members = [&[(0x7940_20c8, Some((8, 201))), (0xb940_14c1, Some((1, 7))), (0x3310_3c28, Some((8, 7 << 16 | 201)))], &k[..], &[(0x0b09_0108, Some((8, 0xd07_0104)))]].concat();
        assert_eq!([made(&members, 8, 0xffff_0000, 0xffff), made(&members, 8, 0xffff, 0xffff_0000)], [How::Apart; 2]);
        let above = [&[(0x7940_20c8, Some((8, 201))), (0x5310_3d08, Some((8, 201 << 16)))], &k[..], &[(0x0b09_0108, Some((8, 0xdc9_003b)))]].concat();
        assert_ne!(made(&above, 8, 0xffff_0000, 0xffff), How::One);
        // Three members in memory: one that was read, a constant, and one that a step made which nothing here follows: ldrh w8, [x6, #16]; strh w8, [x7]; mov w9, #2;
        // strb w9, [x7, #2]; pacia1716; str w17, [x7, #4]; ldr x0, [x7]. And the last two by themselves.
        let three = [(0x7940_20c8, Some((8, 201))), (0x7900_00e8, None), (0x5280_0049, Some((9, 2))), (0x3900_08e9, None), (0xd503_211f, Some((17, 1))), (0xb900_04f1, None), (0xf940_00e0, Some((0, 1 << 32 | 2 << 16 | 201)))];
        assert_eq!(made(&three, 0, 0xffff, !0xffff), How::Apart);
        assert_eq!(made(&[&three[..2], &three[4..]].concat(), 0, 0xffff, 0xffff_ffff_0000_0000), How::Unknown);
        // A byte that a product put in a word four times is no part of a number, wherever it is: ldrb w8, [x6, #16]; add w8, w8, #1; and w8, w8, #0xff;
        // mov w9, #0x1010101; mul w0, w8, w9
        let gray = [(0x3940_40c8, Some((8, 6))), (0x1100_0508, Some((8, 7))), (0x1200_1d08, Some((8, 7))), (0x3200_c3e9, Some((9, 0x0101_0101))), (0x1b09_7d00, Some((0, 0x0707_0707)))];
        let all = [(0xff, 0xffff_ff00), (0xff_0000, 0xffff), (0xff_0000, 0xff00_0000), (0xff00_0000, 0xff_ffff)];
        assert_eq!(all.map(|(own, others)| made(&gray, 0, own, others)), [How::Apart; 4]);
        // Two members in memory, of which the first was a sum: ldr w8, [x6, #16]; add w8, w8, #1; str w8, [x7]; ldr w8, [x6, #20]; str w8, [x7, #4]; ldr x9, [x7]
        let pair = [(0xb940_10c8, Some((8, 200))), (0x1100_0508, Some((8, 201))), (0xb900_00e8, None), (0xb940_14c8, Some((8, 6))), (0xb900_04e8, None), (0xf940_00e9, Some((9, 6 << 32 | 201)))];
        assert_ne!(made(&pair, 9, 0xff, !0xff), How::One);
        // One of which the sum carried into what is above is one: 5 << 32 | 0xffffffff
        assert_eq!(made(&[(0xf940_08c8, Some((8, 5 << 32 | 0xffff_ffff))), (0x9100_0509, Some((9, 6 << 32)))], 9, 0xffff_ffff, 0xffff_ffff_0000_0000), How::Counted { load: 2, addr: 0x9010, by: By::All });
    }

    #[test]
    fn a_step_that_changes_what_is_above_the_bits_made_another_number_where_that_is_the_number() {
        // eor x9, x8, #0x1000; sub x9, x8, #1, lsl #12; and x9, x8, #0xffffffffffffefff
        for change in [0xd274_0109, 0xd140_0509, 0x9273_f909] {
            let w = after(How::One, 4148, &[(change, Some((9, 52)))]);
            assert_eq!(met(&w, 52, 8, 64), Some((At::Step(3), Did::Changed, 4148)), "{change:#x}");
            assert_eq!(met(&w, 52, 8, 8), None, "{change:#x}: a byte whose neighbour was changed");
            // And with something above it afterwards, the byte is no number by itself.
            let w = after(How::One, 0x2_1034, &[(change, Some((9, 0x2_0034)))]);
            assert_eq!(met(&w, 0x34, 8, 64), None, "{change:#x}");
        }
        // orr x9, x8, #0x10000 puts a bit beside a field, and drops none.
        assert_eq!(met(&after(How::One, 0x2_1034, &[(0xb270_0109, Some((9, 0x3_1034)))]), 0x1034, 16, 16), None);
        // and x9, x8, #0xfff of 0x1034 keeps more bits than the number needs.
        let w = after(How::One, 4148, &[(0x9240_2d09, Some((9, 52)))]);
        assert_eq!(walk(&w, 4, From::Register(9), 52, 8, 64).0.map(|m| (m.did, m.word, m.kept)), Some((Did::Cut(How::One), 4148, 12)));
    }

    /// ldr w9, [x6, #16]; ldr w10, [x6, #20]; sub w8, w9, w10; sxtw x8, w8: the upper half is made as the last bit of the 28 is, or of the -12. Without the `sxtw` it is not asked so.
    #[test]
    fn the_upper_half_of_a_number_that_was_made_longer_with_its_sign_is_of_that_number() {
        for (less, n) in [(12, 28i32), (52, -12)] {
            let short = [(0xb940_10c9, Some((9, 40))), (0xb940_14ca, Some((10, less))), (0x4b0a_0128, Some((8, u64::from(n as u32))))];
            let long = [&short[..], &[(0x9340_7d08, Some((8, i64::from(n) as u64)))]].concat();
            let made = |words: &[(u32, Option<(u8, u64)>)], own, others| { let w = win(words); made(&w, w.len() - 1, 8, own, others) };
            assert_eq!(made(&long, !low(32), low(32)), made(&short, 1 << 31, low(31)), "{n}");
            let signs = |words: &[(u32, Option<(u8, u64)>)]| { let w = win(words); signs(&w, w.len() - 1, 8, !low(32), 1 << 31) };
            assert_eq!([signs(&long), signs(&short)], [true, false], "{n}");
        }
    }

    #[test]
    fn a_step_that_takes_the_upper_bits_cut_the_number_by_how_that_was_made() {
        let taken = |w: &[Step], from, v, first, width| super::walk(w, w.len() - 1, from, v, Bits { first, width }, width).0.map(|m| (m.at, m.word, m.first, m.kept, m.did));
        // lsr x9, x8, #8 of a product, of two sums side by side with #32, and of a word that was read
        let (one, two) = (Some((At::Step(3), 210_003, 8, 56, Did::Cut(How::One))), 5 << 32 | 223_695);
        assert_eq!(taken(&after(How::One, 210_003, &[(0xd348_fd09, Some((9, 820)))]), From::Register(9), 820, 0, 16), one);
        assert_eq!(taken(&after(How::Apart, two, &[(0xd360_fd09, Some((9, 5)))]), From::Register(9), 5, 0, 8), None, "a second member");
        assert_eq!(taken(&after(How::Loaded(2), two, &[(0xd360_fd09, Some((9, 5)))]), From::Register(9), 5, 0, 8), None, "nothing says yet");
        // Of a number of which every bit was made by itself, ldr x9, [x7]; eor x8, x8, x9; lsr x9, x8, #16, one operand says whether it was one; and so does the operand of a
        // constant that changed bits above the part, eor w8, w8, #0x1000; and w9, w8, #0x3f.
        let xored = |how, word: u64, more: &[(u32, Option<(u8, u64)>)]| after(how, word, &[&[(0xf940_00e9, Some((9, 38))), (0xca09_0108, Some((8, word ^ 38)))][..], more].concat());
        let down = [(0xd350_fd09, Some((9, 5)))];
        assert_eq!(taken(&xored(How::One, 332_340, &down), From::Register(9), 5, 0, 8), Some((At::Step(5), 332_340 ^ 38, 16, 8, Did::Cut(How::One))));
        assert_eq!(taken(&xored(How::Loaded(2), 332_340, &down), From::Register(9), 5, 0, 8), Some((At::Step(5), 332_340 ^ 38, 16, 8, Did::Cut(How::Counted { load: 2, addr: 0x9012, by: By::Bits }))));
        assert_eq!(taken(&xored(How::Apart, two, &[(0xd360_fd09, Some((9, 5)))]), From::Register(9), 5, 0, 8), None, "a second member");
        let flipped = |how, word: u64, change: u32, to: u64| after(how, word, &[(change, Some((8, to))), (0x1200_1509, Some((9, to & 63)))]);
        assert_eq!(taken(&flipped(How::One, 17_178, 0x5214_0108, 21_274), From::Register(9), 26, 0, 8), Some((At::Step(4), 21_274, 0, 6, Did::Cut(How::One))));
        assert_eq!(taken(&flipped(How::One, 26, 0x3210_0108, 65_562), From::Register(9), 26, 0, 8), None, "26, and a second member that is 1");
        // eor x8, x8, #0x100000000 changed the second member, and w9, w8, #0x3f read the first, and x9, x8, #0x3f both: the number is the first one
        let second = |and: u32| after(How::Apart, two, &[(0xd260_0108, Some((8, two ^ 1 << 32))), (and, Some((9, 15)))]);
        for and in [0x1200_1509, 0x9240_1509] {
            assert_eq!(taken(&second(and), From::Register(9), 15, 0, 8), Some((At::Step(6), 223_695, 0, 6, Did::Cut(How::Counted { load: 0, addr: 0x9000, by: By::All }))), "{and:#x}");
        }
        // sbfx w9, w8, #1, #15 took the sign of -28554 from its bit 15, and not of 36982 with another number above it.
        let halved = |word: u64| {
            let w = after(How::One, word, &[(0x1301_3d09, Some((9, 0xffff_c83b)))]);
            super::walk(&w, 4, From::Register(9), 0xffff_c83b, Bits { first: 0, width: 32 }, 32).0.map(|m| (m.word, m.size, m.first, m.signed))
        };
        assert_eq!([halved(36_982), halved(0x3_9076)], [Some((36_982, 2, 1, true)), Some((0x3_9076, 4, 1, false))]);
        // strh w8, [x7] of -717 that was calculated in a `w` register: what it left out are copies of the sign, and none of 40004 in 374840388.
        let half = |word| taken(&after(How::One, word, &[(0x7900_00e8, None)]), From::Memory { addr: 0xa000, narrow: false }, word & 0xffff, 0, 16);
        assert_eq!((half(4_294_966_579), half(374_840_388)), (None, Some((At::Step(3), 374_840_388, 0, 16, Did::Cut(How::One)))));
        // The upper bits of a field, which are 0, in a word that has another number below it: mov w9, #92; bfi w8, w9, #22, #10; lsr w9, w8, #30
        let field = after(How::Loaded(2), 0x7e_1c84, &[(0x5280_0b89, Some((9, 92))), (0x330a_2528, Some((8, 0x173e_1c84))), (0x531e_7d09, Some((9, 0)))]);
        assert_eq!(taken(&field, From::Register(9), 0, 0, 8), None);
        // The upper bits of a member of 13 above another one: ldr w1, [x6, #28]; sub w1, w1, #1; bfi w8, w1, #8, #24; lsr w9, w8, #9
        let member = after(How::Loaded(2), 174, &[(0xb940_1cc1, Some((1, 14))), (0x5100_0421, Some((1, 13))), (0x3318_5c28, Some((8, 13 << 8 | 174))), (0x5309_7d09, Some((9, 6)))]);
        assert_eq!(taken(&member, From::Register(9), 6, 0, 8), Some((At::Step(6), 13, 1, 31, Did::Cut(How::Counted { load: 3, addr: 0x901c, by: By::All }))));
        // Shifted down and stored as a byte, strb w9, [x7]: the bits were elsewhere when they were made.
        let byte = xored(How::One, 332_340, &[(0xd348_fd09, Some((9, 1298))), (0x3900_00e9, None)]);
        assert_eq!(taken(&byte, From::Memory { addr: 0xa000, narrow: false }, 18, 0, 6), Some((At::Step(6), 1298, 0, 6, Did::Cut(How::One))));
        // Where the part is 0, and the operands are too, nothing says whether it was put there by itself.
        assert_eq!(taken(&xored(How::Loaded(2), 0x5_0032, &[(0xd348_fd09, Some((9, 0x500)))]), From::Register(9), 0, 0, 8), None);
        assert_eq!(super::both(&xored(How::Loaded(2), 0x5_0032, &[(0xd348_fd09, Some((9, 0x500)))]), 5, 8, (8, 8), 64).0, How::Unknown);
        // The same through a member of 2 bytes: strh w8, [x7]; ldrh w8, [x7]; and w9, w8, #0x3f
        let member = after(How::One, 17_178, &[(0x5214_0108, Some((8, 21_274))), (0x7900_00e8, None), (0x7940_00e8, Some((8, 21_274))), (0x1200_1509, Some((9, 26)))]);
        assert_eq!(taken(&member, From::Register(9), 26, 0, 8), Some((At::Step(6), 21_274, 0, 6, Did::Cut(How::One))));
        // str w8, [x7] left nothing out of the word: what took some bits of it did so later.
        assert_eq!(taken(&after(How::One, 17_178, &[(0xb900_00e8, None)]), From::Memory { addr: 0xa000, narrow: false }, 26, 0, 6), None);
        // Zeros below it that a mask left, and x8, x8, #0xffffffffffff0000; lsr x9, x8, #16, are of the number that the mask made, where what it was given was one.
        let masked = |how, word: u64, and: u32, zeros: u32, lsr: u32| after(how, word, &[(and, Some((8, word >> zeros << zeros))), (lsr, Some((9, word >> zeros)))]);
        assert_eq!(taken(&masked(How::One, 332_340, 0x9270_bd08, 16, 0xd350_fd09), From::Register(9), 5, 0, 8), Some((At::Step(4), 327_680, 16, 48, Did::Cut(How::One))));
        assert_eq!(taken(&masked(How::Apart, two, 0x9260_7d08, 32, 0xd360_fd09), From::Register(9), 5, 0, 8), None, "a second member");
        // A number that was read and counted up before the mask was one if it was written as one: ldr x8, [x6, #16]; add x8, x8, #1; and ...
        let counted = after(How::Loaded(2), 332_339, &[(0x9100_0508, Some((8, 332_340))), (0x9270_bd08, Some((8, 327_680))), (0xd350_fd09, Some((9, 5)))]);
        assert_eq!(taken(&counted, From::Register(9), 5, 0, 8), Some((At::Step(5), 327_680, 16, 48, Did::Cut(How::Counted { load: 2, addr: 0x9010, by: By::Sum }))));
        // lsl x8, x8, #16; lsr x9, x8, #8, and with #16, which has the number as it was.
        let up = |lsr, n: u64| after(How::One, 332_340, &[(0xd370_bd08, Some((8, 332_340 << 16))), (lsr, Some((9, n)))]);
        assert_eq!(taken(&up(0xd348_fd09, 332_340 << 8), From::Register(9), 332_340 << 8, 0, 32), Some((At::Step(4), 332_340 << 16, 8, 56, Did::Cut(How::One))));
        assert_eq!(taken(&up(0xd350_fd09, 332_340), From::Register(9), 332_340, 0, 32), None);
        // str x8, [x7]; ldrb w9, [x7, #1]: the load read the second byte
        let read = |how, word: u64| after(how, word, &[(0xf900_00e8, None), (0x3940_04e9, Some((9, word >> 8 & 0xff)))]);
        assert_eq!(taken(&read(How::One, 2100), From::Register(9), 8, 0, 8), Some((At::Step(4), 2100, 8, 56, Did::Cut(How::One))));
        assert_eq!(taken(&read(How::One, 210_003), From::Register(9), 52, 0, 8), Some((At::Step(4), 210_003, 8, 8, Did::Cut(How::One))), "of three bytes the second");
        // The bits from bit 2 on of the word that was stored, which a later step took out.
        let stored = after(How::One, 2100, &[(0xf900_00e8, None)]);
        assert_eq!(taken(&stored, From::Memory { addr: 0xa000, narrow: true }, 525, 2, 62), Some((At::LaterLoad, 2100, 2, 62, Did::Cut(How::One))));
        assert_eq!(taken(&stored, From::Memory { addr: 0xa001, narrow: true }, 8, 0, 8), Some((At::LaterLoad, 2100, 8, 56, Did::Cut(How::One))));
        // rev x8, x8; str x8, [x7]; and the last byte of that: all of the number was there, at the other end.
        let turned = after(How::One, 5, &[(0xdac0_0d08, Some((8, 5 << 56))), (0xf900_00e8, None)]);
        assert_eq!(taken(&turned, From::Memory { addr: 0xa007, narrow: true }, 5, 0, 8), None);
        // Of a product of two bytes, with another number above those, the upper byte: lsl x9, x5, #16 of ldrb w5 beside it, orr x9, x8, x9; str x9, [x7]
        let beside = after(How::One, 2100, &[(0x3940_80c5, Some((5, 6))), (0xd370_bca9, Some((9, 6 << 16))), (0x9240_3d08, Some((8, 2100))), (0xaa09_0109, Some((9, 6 << 16 | 2100))), (0xf900_00e9, None)]);
        assert_eq!(taken(&beside, From::Memory { addr: 0xa001, narrow: true }, 8, 0, 8), Some((At::LaterLoad, 2100, 8, 8, Did::Cut(How::One))));
        // lsl x9, x8, #8; lsr x9, x9, #8: it was put up there and taken down.
        let up = after(How::One, 2100, &[(0xd378_dd09, Some((9, 2100 << 8))), (0xd348_fd29, Some((9, 2100)))]);
        assert_eq!(taken(&up, From::Register(9), 2100, 0, 16), None);
    }

    /// 13 and 720 side by side, and the bits from the 4th up: they are of the number that the two were put together to, whether the code says that they have no bit in
    /// common or not. With a third above them after that, the number has as many bits as it had by itself, however few of them are asked about.
    #[test]
    fn bits_across_the_edge_of_two_numbers_are_of_the_one_that_was_made_of_them() {
        let all = 13 << 16 | 720;
        // ldp w1, w2, [x6]; add w3, w1, #3; add w4, w2, #700; and w4, w4, #0xffff; orr w8, w4, w3, lsl #16
        let halves = [(0x2940_08c1, Some((2, 20))), (0x1100_0c23, Some((3, 13))), (0x110a_f044, Some((4, 720))), (0x1200_3c84, Some((4, 720))), (0x2a03_4088, Some((8, all)))];
        let is = |w: &[Step], width| both(w, w.len() - 1, 8, (4, width), 32);
        for halves in [&halves[..], &[&halves[..3], &halves[4..]].concat()] {
            let w = win(halves);
            assert_eq!(is(&w, 16), (How::One, Whole { at: w.len() - 1, reg: 8, first: 4, of: 32, by: None }));
            // orr w8, w8, w2, lsl #24
            let more = win(&[halves, &[(0x2a02_6108, Some((8, 20 << 24 | all)))]].concat());
            assert_eq!([13, 16].map(|width| is(&more, width)), [(How::One, Whole { at: more.len() - 1, reg: 8, first: 4, of: 20, by: None }); 2]);
        }
        // The lower one alone is a number of its own, and its lowest byte is one of that, by whichever way it was taken: and w9, w8, #0xff; str w8, [x7]; ldrb w9, [x7]; and
        // rev w8, w8; lsr w9, w8, #24
        for how in [&[(0x1200_1d09, Some((9, 208)))][..], &[(0xb900_00e8, None), (0x3940_00e9, Some((9, 208)))], &[(0x5ac0_0908, Some((8, 0xd002_0d00))), (0x5318_7d09, Some((9, 208)))]] {
            let w = win(&[&halves[..], how].concat());
            assert_eq!(walk(&w, w.len() - 1, From::Register(9), 208, 8, 8).0.map(|m| (m.word, m.bits, m.first)), Some((720, 16, 0)), "{how:x?}");
        }
        // 65535 above 65411, whose lowest bits were set after that: mov w9, #5; and w8, w8, #0xfffffff8; orr w8, w8, w9. The 28 bits above those are not of the 65411, though they
        // go on with ones as that would if it were below 0.
        let ones = win(&[(0x2940_08c1, Some((2, 64_711))), (0x1100_0c23, Some((3, 65_535))), (0x110a_f044, Some((4, 65_411))), (0x1200_3c84, Some((4, 65_411))), (0x2a03_4088, Some((8, 0xffff_ff83))),
                         (0x5280_00a9, Some((9, 5))), (0x121d_7108, Some((8, 0xffff_ff80))), (0x2a09_0108, Some((8, 0xffff_ff85)))]);
        assert_eq!(both(&ones, ones.len() - 1, 8, (4, 28), 32).0, How::Apart);
        // Of a member that a step counted up in its place and an insert put back into the struct, neither has the number: ldr x0, [x6, #16]; add x9, x0, x3; lsr x8, x9, #40; bfi x0, x8, #40, #8
        let (all, sum) = (0x16_0d16_0000_0016u64, 0xfc00_0000_0000);
        let w = win(&[(0xd2df_8003, Some((3, sum))), (0xf940_08c0, Some((0, all))), (0x8b03_0009, Some((9, all + sum))), (0xd368_fd28, Some((8, (all + sum) >> 40))), (0xb358_1d00, Some((0, 0x16_0916_0000_0016)))]);
        assert_eq!(both(&w, w.len() - 1, 0, (40, 8), 64).0, How::Counted { load: 3, addr: 0x9015, by: By::Bits });
    }

    #[test]
    fn a_byte_less_48_is_the_number_of_a_digit() {
        // ldrb w8, [x7]; sub w8, w8, #48, and by 40.
        let digit = |less: u32, n: u64| win(&[(0x3940_00e8, Some((8, 55))), (less, Some((8, n)))]);
        assert_eq!([(0x5100_c108, 7), (0x5100_a108, 15)].map(|(less, n)| { let w = digit(less, n); is_a_digit(&w, w.len() - 1, 8, !0) }), [true, false]);
    }

    #[test]
    fn a_product_that_goes_back_in_the_word_it_was_made_of_is_no_number() {
        // ldr w8, [x7]; add w9, w8, w8, lsl #1; bfxil w8, w9, #0, #12: three times a 300 in 12 bits below another member. And of a number that another load read, w10.
        let w = |of: u32| win(&[(0xb940_00e8, Some((8, 4_096_012_588))), (0xb940_04ea, Some((10, 300))), (of, Some((9, 3_698_103_172))), (0x3300_2d28, Some((8, 4_096_000_900)))]);
        assert_eq!([0x0b08_0509, 0x0b0a_0549].map(|of| goes_back(&w(of), OPERANDS.len() + 3, 9).map(|word| word.at)), [Some(OPERANDS.len()), None]);
        // ldr w8, [x7]; lsr w9, w8, #11, or ubfx w9, w8, #11, #9; add w9, w9, w9, lsl #1; bfi w8, w9, #11, #9: the 300 lies above two other members and below one, which is in the first product alone.
        let word = 1234u64 << 20 | 300 << 11 | 295;
        let w = |take: u32, had: u64| win(&[(0xb940_00e8, Some((8, word))), (take, Some((9, had))), (0x0b09_0529, Some((9, 3 * had))), (0x3315_2128, Some((8, word & !(511 << 11) | (900 & 511) << 11)))]);
        assert_eq!([w(0x530b_7d09, word >> 11), w(0x530b_4d09, 300)].map(|w| goes_back(&w, OPERANDS.len() + 3, 9).is_some()), [true, false]);
        // ldr w8, [x7]; lsr w9, w8, #18; add w9, w9, w9, lsl #2; and w10, w8, #0xffff; add w9, w9, w10; bfi w8, w9, #18, #8: five times a 60 and a 100 that has more bits than there are from
        // the 60 on. The one that goes back is the 60, by its place.
        let word = 5u64 << 26 | 60 << 18 | 100;
        let w = win(&[(0xb940_00e8, Some((8, word))), (0x5312_7d09, Some((9, word >> 18))), (0x0b09_0929, Some((9, 5 * (word >> 18)))), (0x1200_3d0a, Some((10, 100))),
                      (0x0b0a_0129, Some((9, 5 * (word >> 18) + 100))), (0x330e_1d28, Some((8, word & !(255 << 18) | (400 & 255) << 18)))]);
        assert_eq!(goes_back(&w, OPERANDS.len() + 5, 9).map(|word| word.width()), Some(14));
    }

    #[test]
    fn a_member_is_made_in_its_place_where_nothing_below_it_had_a_part() {
        // ldr w9, [x7]; ldr w10, [x7, #4]; add w8, w9, w10, lsl #8 of 1027 and 7, and orr. The lowest 8 bits of 7 << 8 are 0, so no carry comes from there; it does from `add w8, w9, w10`.
        let w = |op: u32, all: u64| win(&[(0xb940_00e9, Some((9, 1027))), (0xb940_04ea, Some((10, 7))), (op, Some((8, all)))]);
        let is = |w: &[Step], own| is_made_in_place(w, w.len() - 1, 8, own);
        assert!(is(&w(0x0b0a_2128, 2819), 0xffff_ff00) && is(&w(0x2a0a_2128, 1795), 0xff00));
        assert!(!is(&w(0x0b0a_0128, 1034), 0xffff_ff00) && !is(&w(0x0b0a_2128, 2819), 0xffff_ffff));
    }

    #[test]
    fn a_calculation_of_whole_numbers_made_the_number_that_a_mask_cuts() {
        // ldrh w9, [x7]; ldrh w10, [x7, #2]; add w8, w9, w10, of 20848 and 21. And of a word put together, and of nothing that was read.
        let w = |first: u32, sum: u32| win(&[(first, Some((9, 20_848))), (0x7940_04ea, Some((10, 21))), (sum, Some((8, 20_869)))]);
        let is = |w: &[Step]| calculated_of(w, w.len() - 1, 8, 32).is_some_and(|(_, whole)| whole);
        assert!(is(&w(0x7940_00e9, 0x0b0a_0128)));
        assert!(!is(&w(0x7940_00e9, 0x2a0a_4128)) && !is(&w(0x5284_6e09, 0x2a0a_0128)));
        // The lowest byte of the first, by and w9, w9, #0xff, is a number like it. The one above it, by lsr w9, w9, #8, has another below it in what was read.
        let part = |take: u32, n: u64| win(&[(0x7940_00e9, Some((9, 20_848))), (take, Some((9, n))), (0x7940_04ea, Some((10, 21))), (0x0b0a_0128, Some((8, n + 21)))]);
        assert_eq!([(0x1200_1d29, 0x70), (0x5308_7d29, 0x51)].map(|(take, n)| is(&part(take, n))), [true, false]);
    }

    #[test]
    fn what_was_shifted_out_of_a_turned_word_by_no_whole_bytes_is_no_number() {
        // ldrh w8, [x7]; rev w8, w8; lsr w9, w8, #13, and lsr w9, w8, #16: of 8377 the first is eight times it, and the other is it.
        // and w9, w9, #0xfffffff8 after the first is the same, and and w9, w9, #0x1fff after the second a part of it: 185.
        let w = |shift: u32, left: u64| win(&[(0x7940_00e8, Some((8, 0xb920))), (0x5ac0_0908, Some((8, 0x20b9_0000))), (shift, Some((9, left)))]);
        let cut = |shift: u32, all: u64, mask: u32, left: u64| win(&[(0x7940_00e8, Some((8, 0xb920))), (0x5ac0_0908, Some((8, 0x20b9_0000))), (shift, Some((9, all))), (mask, Some((9, left)))]);
        let of = [w(0x530d_7d09, 67_016), cut(0x530d_7d09, 67_016, 0x121d_7129, 67_016), w(0x5310_7d09, 8377), cut(0x5310_7d09, 8377, 0x1200_3129, 185)];
        assert_eq!(of.map(|w| is_shifted_turn(&w, w.len() - 1, 9, 32)), [true, true, false, false]);
    }

    #[test]
    fn ones_above_a_byte_are_its_sign_only_up_to_the_end_of_a_type() {
        // 1000 in a member of 10 bits has 232 in its low byte and two ones above that. In 16 bits 0xffe8 is the -24 that the byte is.
        assert!(same(0xe8, 8, 1000, 10) && !all_of_it(0xe8, 8, 1000, 10) && !all_of_it(0xa0, 8, 4000, 12) && !all_of_it(0xf4, 8, 500, 9));
        assert!([(0xffe8, 16), (0xffff_ffe8, 32), (0xe8, 10), (0xe8, 8)].iter().all(|&(all, of)| all_of_it(0xe8, 8, all, of)));
    }

    /// A colour of 24 bits under another number, of which a byte is followed: it is one of the colour, and not of its lowest two bytes, which are no number of the program's.
    #[test]
    fn a_number_under_another_one_has_all_of_its_bits() {
        let (x, colour) = (0x12c8_6432u64, 0xc8_6432u64);
        // ldr w3, [x6, #8]; and w8, w8, #0xffffff; orr w8, w8, w3, lsl #24; and with bfi w8, w3, #24, #8 for the last two, after which no step has had the colour by itself
        let load = (0xb940_08c3, Some((3, 6)));
        let masked = [load, (0x1200_5d08, Some((8, colour))), (0x2a03_6108, Some((8, 6 << 24 | colour)))];
        for made in [&masked[..], &[load, (0x3308_1c68, Some((8, 6 << 24 | colour)))]] {
            // and w9, w8, #0xff; ubfx w9, w8, #4, #8; and ubfx w9, w8, #8, #8
            for (cut, first) in [(0x1200_1d09, 0), (0x5304_2d09, 4), (0x5308_3d09, 8)] {
                let v = colour >> first & 0xff;
                let w = after(How::One, x, &[made, &[(cut, Some((9, v)))]].concat());
                assert_eq!(walk(&w, w.len() - 1, From::Register(9), v, 8, 8).0.map(|m| (m.word, m.bits, m.first, m.kept)), Some((colour, 24, first, 8)), "{cut:#x} of {made:x?}");
                assert_eq!([8, 16, 24].map(|width| is_all(&w, w.len() - 2, 8, width)), [Some(false), Some(false), Some(true)], "{made:x?}");
                // lsr w9, w8, #4; and w9, w9, #0xff: what the shift left has the other number in it and lacks some bits of the colour, so that is no number of the program's.
                let all = 6 << 24 | colour;
                let w4 = after(How::One, x, &[made, &[(0x5304_7d09, Some((9, all >> 4))), (0x1200_1d29, Some((9, colour >> 4 & 0xff)))]].concat());
                assert_eq!(walk(&w4, w4.len() - 1, From::Register(9), colour >> 4 & 0xff, 8, 8).0.map(|m| (m.word, m.bits, m.first, m.kept)), Some((colour, 24, 4, 8)), "shifted down, {made:x?}");
            }
        }
        // A number of 12 bits, 2748, and four of them: and w8, w8, #0xfff; orr w8, w8, w3, lsl #12; and w9, w8, #0xf
        let w = after(How::One, 15 << 12 | 2748, &[load, (0x1200_2d08, Some((8, 2748))), (0x2a03_3108, Some((8, 6 << 12 | 2748))), (0x1200_0d09, Some((9, 12)))]);
        assert_eq!(met(&w, 12, 4, 4).map(|(_, _, word)| word), Some(2748));
        // One of 16 bits that has no more than 7 is one of 16, as a type has it: and w8, w8, #0xffff; orr w8, w8, w3, lsl #16; and w9, w8, #0xf
        let w = after(How::One, 0x73, &[load, (0x1200_3d08, Some((8, 0x73))), (0x2a03_4108, Some((8, 6 << 16 | 0x73))), (0x1200_0d09, Some((9, 3)))]);
        assert_eq!(walk(&w, w.len() - 1, From::Register(9), 3, 4, 4).0.map(|m| (m.word, m.bits)), Some((0x73, 16)));
        // The number above it can be 0. ldr w3, [x6]; and w8, w8, #0xffff; orr w8, w8, w3, lsl #16; and w9, w8, #0xff
        let w = after(How::One, 720, &[(0xb940_00c3, Some((3, 0))), (0x1200_3d08, Some((8, 720))), (0x2a03_4108, Some((8, 720))), (0x1200_1d09, Some((9, 208)))]);
        assert_eq!(walk(&w, w.len() - 1, From::Register(9), 208, 8, 8).0.map(|m| (m.at, m.word, m.bits, m.first)), Some((At::Step(6), 720, 16, 0)));
    }

    /// rev w8, w8; str w8, [x7]: a byte of a number in network order that nothing loads, as an assert reads it where it was put.
    #[test]
    fn a_byte_of_a_turned_number_that_stays_in_memory_is_one_of_the_number() {
        let w = after(How::One, 210_003, &[(0x5ac0_0908, Some((8, 0x5334_0300))), (0xb900_00e8, None)]);
        assert_eq!(more_of(&w, 4, 8, (24, 8), 0x53).map(|(m, by)| (m.at, m.from, m.word, m.bits, m.first, by)), Some((At::Nowhere, 3, 210_003, 64, 0, Some(3))));
        assert_eq!(more_of(&w, 4, 8, (16, 8), 0x34).map(|(m, _)| (m.word, m.first)), Some((210_003, 8)));
        assert_eq!(more_of(&w, 4, 8, (16, 16), 0x5334), None, "two bytes in the wrong order");
    }

    /// ldr w12, [x6]; add w12, w12, #1; ldr w9, [x6, #8]; ldr w10, [x6, #16]; add w9, w9, w12; add w10, w10, w12; lsl w9, w9, #3; str w9, [x7]; ldr w9, [x7];
    /// add w8, w9, w10, of 1, 7 and 3: nothing says that another number lies
    /// above the lowest three bits of the 77, though a step had the 5 by itself.
    #[test]
    fn what_a_sum_was_made_of_is_no_other_number_above_it() {
        let w = win(&[(0xb940_00cc, Some((12, 1))), (0x1100_058c, Some((12, 2))), (0xb940_08c9, Some((9, 7))), (0xb940_10ca, Some((10, 3))), (0x0b0c_0129, Some((9, 9))), (0x0b0c_014a, Some((10, 5))),
                      (0x531d_7129, Some((9, 72))), (0xb900_00e9, None), (0xb940_00e9, Some((9, 72))), (0x0b0a_0128, Some((8, 77)))]);
        assert_eq!((above(&w, w.len() - 1, 8, 3, 32), in_word(&w, w.len() - 1, 8, (1, 2), 32)), ((How::Unknown, 32), (How::Unknown, 32)));
    }

    /// rev w8, w8; str w8, [x7]; ldrb w10, [x7, #1]; lsr w9, w10, #4: the upper half of a byte that a load read alone. What the shift left has zeros above it.
    #[test]
    fn the_upper_half_of_a_byte_that_was_loaded_is_some_bits_of_the_number() {
        let w = after(How::One, 112_000_000, &[(0x5ac0_0908, Some((8, 0x00fc_ac06))), (0xb900_00e8, None), (0x3940_04ea, Some((10, 0xac))), (0x5304_7d49, Some((9, 10)))]);
        assert_eq!(walk(&w, w.len() - 1, From::Register(9), 10, 8, 8).0.map(|m| (m.word, m.first)), Some((112_000_000, 20)));
    }

    #[test]
    fn a_store_or_a_load_of_fewer_bytes_cut_the_number() {
        // strb w8, [x7]; ldrb w9, [x7]
        let w = after(How::One, 2100, &[(0x3900_00e8, None), (0x3940_00e9, Some((9, 52)))]);
        assert_eq!(met(&w, 52, 8, 8), Some((At::Step(3), Did::Cut(How::One), 2100)));
        // str x8, [x7]; ldrb w9, [x7]
        let w = after(How::One, 2100, &[(0xf900_00e8, None), (0x3940_00e9, Some((9, 52)))]);
        assert_eq!(met(&w, 52, 8, 8), Some((At::Step(4), Did::Cut(How::One), 2100)));
        let stored = |how, word| walk(&after(how, word, &[(0xf900_00e8, None)]), 4 + 2 * usize::from(how == How::Apart), From::Memory { addr: 0xa000, narrow: true }, word & 0xffff_ffff, 32, 32).0.map(|m| (m.at, m.did));
        assert_eq!(stored(How::One, 5 << 32 | 7), Some((At::LaterLoad, Did::Cut(How::One))));
        assert_eq!(stored(How::Apart, 5 << 32 | 7), None);
        assert_eq!(stored(How::Loaded(2), 5 << 32 | 7), Some((At::LaterLoad, Did::Cut(How::Loaded(2)))));
        // Where no load after the window read fewer bytes, nothing was dropped.
        assert_eq!(walk(&after(How::One, 5 << 32 | 7, &[(0xf900_00e8, None)]), 4, From::Memory { addr: 0xa000, narrow: false }, 7, 32, 32).0, None);
        // str x8, [x7]; ldr x9, [x7]; of which a byte is followed: all of the number was read, and one that is there apart from it is not dropped by either.
        let w = after(How::One, 2100, &[(0xf900_00e8, None), (0xf940_00e9, Some((9, 2100)))]);
        assert_eq!(met(&w, 52, 8, 8), None);
        // mov w4, w3; orr x0, x4, x8, lsl #32; str x0, [x7], and the upper half is followed
        let w = after(How::One, 5 << 32 | 7, &[(0x2a03_03e4, Some((4, 6))), (0xaa08_8080, Some((0, 7 << 32 | 6))), (0xf900_00e0, None)]);
        assert_eq!(walk(&w, 6, From::Memory { addr: 0xa004, narrow: true }, 7, 32, 32).0.map(|m| (m.at, m.did, m.word)), Some((At::Step(4), Did::Cut(How::One), 5 << 32 | 7)));
    }

    #[test]
    fn a_number_that_is_the_same_afterwards_was_copied() {
        // mov x9, x8; mov w9, w8; and x9, x8, #0xffff of numbers that have nothing above; and a sign that was dropped (mov w9, w8 of -7).
        for (step, word, to, width) in [(0xaa08_03e9, 210_003, 210_003, 16), (0x2a08_03e9, 210_003, 210_003, 32), (0x9240_3d09, 13_395, 13_395, 16), (0x2a08_03e9, -7i64 as u64, 0xffff_fff9, 32)] {
            assert_eq!(met(&after(How::One, word, &[(step, Some((9, to)))]), to, width, width), None, "{step:#x} of {word}");
        }
        // Read back from where it was put as it was: str x8, [x7]; ldr x9, [x7]. And how many bits it can have, by the load it came from before the window.
        assert_eq!(met(&after(How::One, 2100, &[(0xf900_00e8, None), (0xf940_00e9, Some((9, 2100)))]), 2100, 16, 64), None);
        let w = after(How::Loaded(2), 52, &[(0xaa08_03e9, Some((9, 52)))]);
        assert_eq!(walk(&w, 4, From::Register(9), 52, 8, 64), (None, Some((2, 64))));
        // sub x8, x1, x2: what computed the number itself is no step of these.
        assert_eq!(met(&win(&[(0xcb02_0028, Some((8, 69_998))), (0xaa08_03e9, Some((9, 69_998)))]), 69_998, 32, 64), None);
    }
}
