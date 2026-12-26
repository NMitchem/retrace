//! What became of a number, as the program had it, on its way to the bits of it that the chase follows.
//!
//! The chase follows the fewest bits it can argue for. An instruction that hands those on can still have made another number: a cast drops what was above them, and
//! `x - 4096` changes nothing else of 4148. So `walk` looks at each step that only handed the bits on, and compares the number in all of the register before it
//! with the one after it.

use crate::a64::{decode, effective_address, lane_move, writes_back, Insn, Reg};
use crate::bits::{low, needs};
use crate::explain::{computes_x, laid_out, Step};
use crate::slice::{links, returns, adds_up, beside, by_the_code, calculates, destination, known_near, flags_are_read, makes_constant, memory_effect, moves_bits, put_together, loaded_with, read_into, result, sign_extended_width, signs, sources, trace_bits, turns_round, width_of, word_in, writes, Beside, Bits, Effect, End, Input, Live, Trace, WordIn};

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

/// Whether the shift at step `i` only lays out a struct that came in a register: what it left is stored right above the lowest bytes of what it read. No line of the program's took anything out there.
pub fn lays_out(steps: &[Step], i: usize) -> bool {
    let Some(run) = crate::bits::taken(steps[i].word, steps[i].nzcv, &steps[i].x).filter(|run| run.first > 0) else { return false };
    let (Some(rd), Some(left)) = (destination(steps[i].word), result(steps, i)) else { return false };
    let stored = |reg: u8, value: u64| steps[i.saturating_sub(8)..steps.len().min(i + 9)].iter().filter_map(|step| {
        let insn = decode(step.word);
        let Insn::Store { regs, .. } = &insn else { return None };
        let at = effective_address(&insn, &step.x)?;
        laid_out(regs).into_iter().find(|&(r, _, bytes)| r == Reg::X(reg) && (step.x[usize::from(reg)] ^ value) & low(8 * bytes as u32) == 0).map(|(_, up, _)| at.wrapping_add(up))
    }).collect::<Vec<u64>>();
    let (lower, upper) = (stored(run.reg, steps[i].x[usize::from(run.reg)]), stored(rd, left));
    upper.iter().any(|at| lower.iter().any(|low| low.wrapping_add(u64::from(run.first / 8)) == *at))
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

/// Whether the word is an `and`, an `orr` or an `eor` of two registers, or one of those that turn the second round, and no `mov` or `mvn`.
pub fn is_logic(w: u32) -> bool { w & 0x1f00_0000 == 0x0a00_0000 && w >> 5 & 31 != 31 && w >> 16 & 31 != 31 }

/// The same, or `|` or `^` with a number of the code's.
pub fn is_joining(w: u32) -> bool { is_logic(w) || w & 0x1f80_0000 == 0x1200_0000 && matches!(w >> 29 & 3, 1 | 2) && w >> 5 & 31 != 31 }

/// Whether the word turns every bit of a register round, and does nothing else (`mvn`).
pub fn turns_all(w: u32) -> bool { w & 0x7f20_ffe0 == 0x2a20_03e0 && w >> 16 & 31 != 31 }

/// Whether the word takes one of two registers, and changes the second where it takes that (`csinc`, `csinv`, `csneg`): `if f { b + 1 } else { b }`. One of two zeros is a flag.
pub fn selects_changed(w: u32) -> bool { w & 0x3fe0_0800 == 0x1a80_0000 && w & 0x4000_0400 != 0 && (w >> 5 & 31 != 31 || w >> 16 & 31 != 31) }

/// Whether every bit of the word's operands counts for the lowest bits of its result: a quotient (`udiv`, `sdiv`), and the upper half of a product (`umulh`, `smulh`). A number that the program had
/// cut before has been cut by an instruction then.
pub fn needs_all(w: u32) -> bool { w & 0x7fe0_f800 == 0x1ac0_0800 || w & 0xff60_0000 == 0x9b40_0000 }

/// Whether the word multiplies 4 bytes with 4 for a product of 8 (`umull`, `smull`, and those that add it).
pub fn is_a_long_product(w: u32) -> bool { w & 0xff60_0000 == 0x9b20_0000 }

/// Whether the word multiplies two registers and adds nothing (`mul`, `umull`, `smull`).
pub fn multiplies_two(w: u32) -> bool { (w & 0x7fe0_8000 == 0x1b00_0000 || is_a_long_product(w) && w & 0x8000 == 0) && w >> 10 & 31 == 31 }

/// Whether step `i` is an `and`, an `orr` or an `eor` with a number of the code's. An optimising compiler keeps only the bits of that which are needed: 0x34 of 0x1234 for a byte.
pub fn is_logic_with_the_codes(steps: &[Step], i: usize) -> bool {
    let w = steps[i].word;
    let code = |r: u32| by_the_code(&trace_bits(steps, i, (r & 31) as u8, low(8 * width_of(w) as u32)));
    w & 0x1f80_0000 == 0x1200_0000 && w >> 5 & 31 != 31 || is_logic(w) && (code(w >> 5) || code(w >> 16))
}

/// The same of a sum, a difference and a product too. Not of a product of 4 bytes with 4 that has 8, or of its upper half: the compiler divides by one, with a number that it chose.
pub fn is_with_the_codes(steps: &[Step], i: usize) -> bool {
    let w = steps[i].word;
    let divides = w & 0x1f00_0000 == 0x1b00_0000 && matches!(w >> 21 & 7, 1 | 2 | 5 | 6);
    is_logic_with_the_codes(steps, i) || !divides && matches!(w >> 24 & 0x1f, 0b1_0001 | 0b0_1011 | 0b1_1011) && !has_no_constant(steps, i)
}

/// How many steps `is_shortened` goes back over, for all that it asks about: `can_be_shorter` traces the registers of a step to the start of the window.
pub const ASKED_BACK: usize = 1 << 23;

/// Whether the word calculates with registers only, so that `can_be_shorter` has to trace them.
pub fn is_of_registers(w: u32) -> bool { is_logic(w) || matches!(w >> 24 & 0x1f, 0b0_1011 | 0b1_1011) }

/// Whether step `i` calculated with a number of the code's of which the compiler can have left out what the lowest `ends` bits of the result don't need. `digits`: a text was read for the number. A
/// digit's `- '0'` and the times 10 are of that. A mask of as many bits, or of more, would have been left out, and a cast to 1, 2 or 4 bytes has all of its own.
pub fn can_be_shorter(steps: &[Step], i: usize, ends: u32, digits: bool) -> bool {
    let (w, x) = (steps[i].word, &steps[i].x);
    let all = low(8 * width_of(w) as u32);
    let ten = |r: u32| { let r = (r & 31) as u8; r != 31 && x[usize::from(r)] & all == 10 && by_the_code(&trace_bits(steps, i, r, all)) };
    let of_text = || crate::slice::is_digit(&steps[i]) || w & 0x7fe0_8000 == 0x1b00_0000 && (ten(w >> 5) || ten(w >> 16));
    let masks = || crate::bits::taken(w, steps[i].nzcv, x).is_some_and(|run| run.first == 0 && (run.len >= ends || matches!(run.len, 8 | 16 | 32)));
    is_with_the_codes(steps, i) && !(digits && of_text()) && !masks()
}

/// Whether a later step shows that all of what step `i` left was needed: one stored it outside of a frame, where a register is put away for a while, or compared it, also after its bytes were turned
/// round. What was stored in a frame was needed where a later load read a part of that by a pointer, `t[i]` of an array: a register comes back whole, by sp or x29.
pub fn is_needed_whole(steps: &[Step], i: usize) -> bool {
    if flags_are_read(steps, i) { return true; }
    let Some(rd) = destination(steps[i].word) else { return false };
    let (width, mut has, mut lies) = (width_of(steps[i].word), vec![rd], Vec::<u64>::new());
    for (at, step) in steps.iter().enumerate().skip(i + 1) {
        let w = step.word;
        let within = |lo: u64, bytes: u64| lies.iter().any(|&at| at <= lo && lo + bytes <= at + width);
        let r = |at: u32| has.contains(&((w >> at & 31) as u8));
        // cmp and cmn with a number; with a register, of which `uxtb` and `lsl #24` read a byte of the second; cbz and cbnz
        let compared = matches!(w & 0x7f80_001f, 0x7100_001f | 0x3100_001f) && r(5) || matches!(w & 0x7f20_001f, 0x6b00_001f | 0x2b00_001f) && (r(5) || r(16) && w >> 10 & 63 == 0)
            || matches!(w & 0x7fe0_001f, 0x6b20_001f | 0x2b20_001f) && r(5) || w & 0x7e00_0000 == 0x3400_0000 && r(0);
        if compared && width_of(w) >= width { return true; }
        let copy = match decode(w) {
            Insn::Store { regs, base, .. } if !matches!(base, 29 | 31) && regs.iter().any(|&(r, bytes)| u64::from(bytes) >= width && matches!(r, Reg::X(r) if has.contains(&r))) => return true,
            Insn::Load { regs, base, .. } if !matches!(base, 29 | 31) && regs.len() == 1 && u64::from(regs[0].1) < width && effective_address(&decode(w), &step.x).is_some_and(|lo| within(lo, regs[0].1.into())) => return true,
            _ if turns_round(w) && width_of(w) >= width && r(5) => destination(w),
            Insn::Mov { rd: Reg::X(to), rm: Reg::X(from), bytes } if u64::from(bytes) >= width && has.contains(&from) => Some(to),
            _ => None,
        };
        has.retain(|&r| !writes(w, r) && !crate::slice::written_otherwise(steps, at, r));
        if let (Insn::Store { regs, .. }, Some(lo)) = (decode(w), effective_address(&decode(w), &step.x)) {
            let all: u64 = laid_out(&regs).iter().map(|&(_, _, bytes)| bytes).sum();
            lies.retain(|&at| at + width <= lo || lo + all <= at);
            lies.extend(laid_out(&regs).into_iter().filter(|(r, _, bytes)| *bytes >= width && matches!(r, Reg::X(r) if has.contains(r))).map(|(_, offset, _)| lo.wrapping_add(offset)));
        }
        has.extend(copy);
        if has.is_empty() && lies.is_empty() { return false; }
    }
    false
}

/// Whether the word turns 8 bytes round by 4: `ror x0, x0, #32`, by which each half comes to the other's place.
pub fn swaps_halves(w: u32) -> bool { w & 0xffe0_fc00 == 0x93c0_8000 && w >> 5 & 31 == w >> 16 & 31 }

/// Whether step `i` took the upper 4 bytes of a register down whole, `lsr x19, x0, #32`, and they are more than `v`, a value of `width` bits: a member of 4 bytes came out of its pair there, as the 70700 of a
/// `Result` does, and something later cut the 44 of it.
pub fn took_a_longer_half(steps: &[Step], i: usize, v: u64, width: u32) -> bool {
    let step = &steps[i];
    width < 32 && width_of(step.word) == 8 && crate::bits::taken(step.word, step.nzcv, &step.x).is_some_and(|run| (run.first, run.len) == (32, 32)) && result(steps, i).is_some_and(|left| left & low(32) != v)
}

/// Whether step `i` is an `eor` with a number of the code's, which changes the lowest `width` bits: `x ^ 7`, and `x << 1 ^ 5`, whose 5 has no immediate form.
pub fn flips(steps: &[Step], i: usize, width: u32) -> bool {
    let w = steps[i].word;
    // What was written before the window is no number of the code's that is known.
    let code = |r: u32| { let t = trace_bits(steps, i, (r & 31) as u8, low(8 * width_of(w) as u32)); t.end == End::Done && by_the_code(&t) };
    w & 0x7f80_0000 == 0x5200_0000 || w & 0x7fe0_0000 == 0x4a00_0000 && (w >> 10 & 63) < width && is_logic(w) && (code(w >> 5) || code(w >> 16))
}

/// By how many bits the word shifts a register up, with a number of the code's (`lsl w0, w8, #2`): 0 for every other one.
pub fn places_up(w: u32) -> u32 {
    let (of, first, last) = (8 * width_of(w) as u32, w >> 16 & 63, w >> 10 & 63);
    if w & 0x7f80_0000 == 0x5300_0000 && last + 1 == first && first < of { of - first } else { 0 }
}

/// Whether what step `i` reads was left there by a product, as a division by a constant has it.
pub fn is_of_a_product(steps: &[Step], i: usize) -> bool {
    let t = trace_bits(steps, i, (steps[i].word >> 5 & 31) as u8, low(8 * width_of(steps[i].word) as u32));
    t.trail.iter().copied().find(|i| !t.kept.contains(i)).is_some_and(|made| steps[made].word >> 24 & 0x1f == 0b1_1011)
}

/// Whether the number that step `i` left was not given to a function, or come back from one, before step `at`.
pub fn stays(steps: &[Step], i: usize, at: usize) -> bool { i < at && !steps[i + 1..at].iter().any(|step| links(step.word) || returns(step.word)) }

/// Whether the word is an `lsl` by a constant.
pub fn shifts_up(w: u32) -> bool {
    let (width, by, last) = (8 * width_of(w) as u32, w >> 16 & 63, w >> 10 & 63);
    w & 0x7f80_0000 == 0x5300_0000 && last != width - 1 && last + 1 == by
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

/// Whether step `i` only puts a number in several places, as a product by 0x1010101 does with a byte: each of them is that byte, and the word is no number.
fn puts_copies(steps: &[Step], i: usize) -> bool {
    let of = needs(steps[i].word, steps[i].nzcv, &steps[i].x, !0, &mut |r| known_near(steps, i, r));
    of.is_some_and(|of| of.reads.len() > 1 && of.reads.iter().all(|r| r.moved.is_some() && r.reg == of.reads[0].reg) && of.reads.iter().any(|r| r.moved != of.reads[0].moved))
}

/// Whether what `t` traces has a number several times, `[g; 4]`, and no step calculated with that since.
pub fn is_repeated(steps: &[Step], t: &Trace) -> bool {
    t.trail.iter().take_while(|i| t.kept.contains(i) || !calculates(steps[**i].word)).any(|&i| puts_copies(steps, i))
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
    if below.trail.first().is_some_and(|&i| over.trail.first() == Some(&i) && puts_copies(steps, i)) { return How::Apart; }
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

/// Whether the load took a register back that a function has to leave as it was, `ldp x20, x19, [sp, #16]`: it has 8 bytes of any number, and shows no type.
pub fn restores(step: &Step, addr: u64) -> bool {
    let insn = decode(step.word);
    let Insn::Load { ref regs, base: 31, .. } = insn else { return false };
    crate::slice::read_into(step, addr, 1).is_some_and(|(r, _)| (19..=28).contains(&r) && regs.contains(&(Reg::X(r), 8)))
}

/// Whether the word is a sum, a product or a quotient in 4 bytes, or an `eor` of two registers there. What it leaves above a number of 1 or 2 bytes needn't be of any number.
fn leaves_more(w: u32) -> bool { width_of(w) == 4 && (adds_up(w) || w & 0x7f20_0000 == 0x4a00_0000) }

/// The step of that kind that made what `t` traced, if the last one that made anything of it is one.
pub fn sum_of(steps: &[Step], t: &Trace) -> Option<usize> { t.trail.iter().copied().find(|i| !t.kept.contains(i)).filter(|&i| leaves_more(steps[i].word)) }

/// The same of `is_logic_with_the_codes`.
pub fn logic_of(steps: &[Step], t: &Trace) -> Option<usize> { t.trail.iter().copied().find(|i| !t.kept.contains(i)).filter(|&i| is_logic_with_the_codes(steps, i)) }

/// Whether the lowest `of` bits of `reg`, just before step `at`, can be more than a number of the program's: a sum left them (`leaves_more`), or the register was only restored.
pub fn may_have_more(steps: &[Step], at: usize, reg: u8, of: u32) -> bool {
    let t = trace_bits(steps, at, reg, low(of));
    sum_of(steps, &t).is_some() || t.inputs.iter().any(|input| restores(&steps[input.at], input.addr))
}

/// How many steps `result_of` goes back over, for all the calls together that it asks about: some tenths of a second.
const RESULT_STEPS: usize = 1 << 23;

/// `result_of` went back over that many, and the number was only moved all the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooMany;

/// The `ret` that came back to the function of step `j` with the lowest `of` bits of `reg`, as they are just before that step: from there on they were only moved, in registers or through memory.
/// `None` where that function calculated them after it, or read them, and where the window doesn't say.
pub fn result_of(steps: &[Step], j: usize, reg: u8, of: u32) -> Result<Option<usize>, TooMany> {
    let (mut deep, mut asked) = (0i32, 0);
    for at in (0..j).rev() {
        if returns(steps[at].word) {
            if deep == 0 {
                let t = trace_bits(&steps[at + 1..], j - at - 1, reg, low(of));
                if !t.trail.iter().all(|i| t.kept.contains(i)) || !t.others.is_empty() { return Ok(None); }
                match &t.end {
                    // An `Option<u8>` has its number in the second register.
                    End::Window(live) if t.inputs.is_empty() && matches!(live[..], [Live { reg: Reg::X(0 | 1), lo: 0, .. }]) => return Ok(Some(at)),
                    // In a register or in memory since before that call.
                    End::Window(_) => {}
                    End::Done if !t.inputs.is_empty() => {}
                    _ => return Ok(None),
                }
                asked += j - at;
                if asked > RESULT_STEPS { return Err(TooMany); }
            }
            deep += 1;
        } else if links(steps[at].word) {
            // The caller's value of x19 is in it until the function puts another one there.
            if deep == 0 { if is_the_callers(steps, at, j, reg, of) { continue; } return Ok(None); }
            deep -= 1;
        }
    }
    Ok(None)
}

/// Whether `reg` has, just before step `j`, what it had at the `bl` of step `at`, by which the function of step `j` was called, and is one that a function has to leave as it was.
fn is_the_callers(steps: &[Step], at: usize, j: usize, reg: u8, of: u32) -> bool {
    let t = trace_bits(&steps[at + 1..], j - at - 1, reg, low(of));
    (19..=28).contains(&reg) && t.inputs.is_empty() && matches!(&t.end, End::Window(live) if matches!(live[..], [Live { reg: Reg::X(r), lo: 0, .. }] if r == reg))
}

/// Where the lowest 4 bytes of a register were before the window, or since a load in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waited {
    /// The function of the step calculated them, was given them, or read them from where no register is put away.
    No,
    /// In the frame of the function, or of another one that had to leave the register as it was: the load that read them there, and the address.
    In(usize, u64),
    /// In a register, all the time.
    Before,
}

/// The same of `reg`, just before step `j`, where no `ret` in the window left them there (`result_of`).
pub fn waited(steps: &[Step], j: usize, reg: u8) -> Waited {
    let t = trace_bits(steps, j, reg, low(32));
    if !t.trail.iter().all(|i| t.kept.contains(i)) || !t.others.is_empty() || !t.bases.is_empty() { return Waited::No; }
    // The `bl` by which the function of the step was called, and a caller's: what was in another register then is a parameter.
    let (mut deep, mut called) = (0i32, None);
    for at in (0..j).rev() {
        if returns(steps[at].word) { deep += 1; } else if links(steps[at].word) {
            if deep > 0 { deep -= 1; } else if !is_the_callers(steps, at, j, reg, 32) { called = Some(at); break; }
        }
    }
    match (&t.end, t.inputs.as_slice()) {
        (End::Window(_), []) if called.is_none() => Waited::Before,
        (End::Done, [input]) if input.size == 4 && input.cut.is_none() && called.is_none_or(|at| input.at > at) => {
            if crate::slice::in_frame(&steps[input.at], input.addr) || restores(&steps[input.at], input.addr) { Waited::In(input.at, input.addr) } else { Waited::No }
        }
        _ => Waited::No,
    }
}

/// Whether the function of step `j` was given the lowest 4 bytes of `reg`, as they are just before that step, in a register of its arguments, and has only moved them.
pub fn is_given(steps: &[Step], j: usize, reg: u8) -> bool { given_in(steps, j, reg).is_some() }

/// Whether it was, and the function stored one or two bytes of that register, more than `len` bits, before it wrote it: unoptimised code stores a parameter with the bytes of its type, so what keeps
/// `len` bits of it cuts it. Four bytes can be a shorter one that was put away.
pub fn is_given_as_more(steps: &[Step], j: usize, reg: u8, len: u32) -> bool {
    given_in(steps, j, reg).is_some_and(|(begun, r, _)| {
        let kept = steps[begun..j].iter().take_while(|step| step.x[usize::from(r)] == steps[begun].x[usize::from(r)]);
        kept.into_iter().any(|step| matches!(decode(step.word), Insn::Store { ref regs, .. } if matches!(regs[..], [(Reg::X(of), bytes)] if of == r && bytes <= 2 && 8 * u32::from(bytes) > len)))
    })
}

/// A step of the function that was given it: `j`, or where `reg` is one that the function of step `j` has only to leave as it was, the `bl` by which its caller, which has the number there, called on.
pub fn given_at(steps: &[Step], j: usize, reg: u8) -> Option<usize> { given_in(steps, j, reg).map(|(.., at)| at) }

/// The first step after the `bl` of the function that was given it, the register of its arguments that `reg` has the lowest 4 bytes of, and `given_at`.
fn given_in(steps: &[Step], j: usize, reg: u8) -> Option<(usize, u8, usize)> {
    let (mut deep, mut asked) = (0, j);
    let called = (0..j).rev().find(|&at| {
        if returns(steps[at].word) { deep += 1; return false; }
        if !links(steps[at].word) { return false; }
        if deep == 0 {
            if !is_the_callers(steps, at, j, reg, 32) { return true; }
            asked = at;
            return false;
        }
        deep -= 1;
        false
    });
    let begun = called? + 1;
    let t = trace_bits(&steps[begun..], j - begun, reg, low(32));
    if !t.trail.iter().all(|i| t.kept.contains(i)) || !t.inputs.is_empty() || !t.others.is_empty() { return None; }
    match &t.end { End::Window(live) => match live[..] { [Live { reg: Reg::X(r @ 0..=7), lo: 0, .. }] => Some((begun, r, asked)), _ => None }, _ => None }
}

/// The `ret` by which the function that step `i` is in, or one that had called it, came back to the function of step `j`, where that one had waited for it: main's `and w0, w0, #0xff` after
/// the call. `low(minus(a, b))` was called later, and cuts its own parameter: `None`.
pub fn returned_to(steps: &[Step], i: usize, j: usize) -> Option<usize> {
    let (mut deep, mut least) = (0i32, (0i32, None));
    for (at, step) in steps.iter().enumerate().take(j).skip(i) {
        deep += i32::from(links(step.word)) - i32::from(returns(step.word));
        if deep < least.0 { least = (deep, Some(at)); }
    }
    least.1.filter(|_| deep == least.0)
}

/// Whether what step `i` made is what its function returned, in the register of a result.
pub fn is_returned(steps: &[Step], i: usize) -> bool { returned_by(steps, i).is_some() }

/// The `ret` that it came back with.
pub fn returned_by(steps: &[Step], i: usize) -> Option<usize> {
    let mut deep = 0i32;
    let end = (i + 1..steps.len()).find(|&j| { deep += i32::from(links(steps[j].word)) - i32::from(returns(steps[j].word)); deep < 0 });
    end.filter(|&end| held(steps, end, 0).1 == Some(i))
}

/// Whether steps `i` and `j` are of one call of one function: whatever was called between them has come back.
pub fn in_one_call(steps: &[Step], i: usize, j: usize) -> bool {
    let mut deep = 0i32;
    i < j && steps[i + 1..j].iter().all(|step| { deep += i32::from(links(step.word)) - i32::from(returns(step.word)); deep >= 0 }) && deep == 0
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

/// Whether step `i` calculated only with registers, and none of them has a constant that the code put there.
pub fn has_no_constant(steps: &[Step], i: usize) -> bool {
    let constant = |r: u8| by_the_code(&trace_bits(steps, i, r, low(8 * width_of(steps[i].word) as u32)));
    added(steps[i].word).is_none() && sources(steps[i].word, steps[i].nzcv).is_some_and(|of| of.iter().all(|&r| r == 31 || !constant(r)))
}

/// Whether all that step `i` calculated with lay in the lowest `width` of its `of` bits: what it left above those is the number's own then, and nothing was beside it.
pub fn has_nothing_above(steps: &[Step], i: usize, width: u32, of: u32) -> bool {
    let above = low(of) & !low(width);
    added(steps[i].word).is_none_or(|n| n & above == 0) && sources(steps[i].word, steps[i].nzcv).is_some_and(|regs| regs.iter().all(|&r| r == 31 || steps[i].x[usize::from(r)] & above == 0))
}

/// The number in the instruction, of an `add` or a `sub` that has one.
fn added(word: u32) -> Option<u64> { (word & 0x1f80_0000 == 0x1100_0000).then_some(u64::from(word >> 10 & 0xfff) << (12 * (word >> 22 & 1))) }

/// Whether step `i` added a number in its instruction to the bits `own` that begins there or above, and nothing below went in: `add w0, w8, #0x10, lsl #12` counts up the third byte of a struct.
/// It is the same instruction for a plain number.
pub fn counts_in_place(steps: &[Step], i: usize, own: u64) -> bool {
    let (step, first) = (&steps[i], own.trailing_zeros());
    added(step.word).is_some_and(|n| n.trailing_zeros() >= first)
        && needs(step.word, step.nzcv, &step.x, own, &mut |r| known_near(steps, i, r)).is_some_and(|of| of.regs.iter().all(|&(_, bits)| bits == 0 || bits.trailing_zeros() >= first))
}

/// Where the number of `reg`, just before step `at`, was before: each step since it was put in a register, the last first, with the register that had it there, through moves from one to
/// another. And the step that put it in the first of them, where that is known.
pub fn held(steps: &[Step], at: usize, reg: u8) -> (Vec<(usize, u8)>, Option<usize>) {
    let (mut r, mut had) = (reg, Vec::new());
    for j in (0..at).rev() {
        if writes(steps[j].word, r) {
            let Insn::Mov { rd: Reg::X(_), rm: Reg::X(from), .. } = decode(steps[j].word) else { return (had, Some(j)) };
            r = from;
        }
        had.push((j, r));
    }
    (had, None)
}

/// With how many bytes the step moved register `reg` to memory, or from it.
pub fn moved_with(step: &Step, reg: u8) -> Option<u64> {
    let (Insn::Store { regs, .. } | Insn::Load { regs, .. }) = decode(step.word) else { return None };
    regs.iter().find(|(r, _)| *r == Reg::X(reg)).map(|&(_, bytes)| u64::from(bytes))
}

/// What `are_whole` says of the numbers that a sum or a product was made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operands {
    /// Each is the number that the program had there.
    Whole,
    /// A register had more than its number, or the type is known to be short and the result is below 0.
    Cut,
    /// The same in a type that is known to have more bits than the value: the step made neither the value nor what its register has. 113 of a `u16` of 4465, and of 70001.
    Short,
    /// In optimised code: the result is below 0, and nothing shows whether the type has 4 bytes.
    Below,
    Unknown,
}

/// What was seen of the numbers on the way: whether one was moved with 1 or 2 bytes, whether one was with 4, and whether of one neither is known.
/// And whether one was with 2.
#[derive(Default)]
struct Seen { narrow: bool, two: bool, four: bool, unknown: bool }

/// Whether every number that step `i` calculated with, in 4 bytes, was whole: what its register had is the number that the program had there. Then what the step left is the sum of numbers of the
/// program's, also where that doesn't fit in its type. `ends`: the bit that the value ends at in what the step left, and whether it has a sign.
///
/// Neither code has an instruction for `a as u8`. Where it isn't optimised, `types` mostly knows the type: in 4 bytes everything is whole, and in one of fewer a number that doesn't
/// fit was cut. Where the type isn't known, a number is whole for certain only if it fits in the 8, 16 or 32 bits that the value lies in: a cast would have left it as it was. In optimised code
/// that is asked of what was read, as a running sum of bytes has more than a byte and is made of whole ones.
///
/// Of whole numbers the result can still be nobody's: 10 less 40000 in a `u16` leaves 4294927306, and a product can have more than 4 bytes. That is a number only in a type of 4 bytes.
pub fn are_whole(steps: &[Step], i: usize, types: Option<Types>, ends: (u32, bool)) -> Operands { whole_in(steps, i, types, ends, 0, &mut Seen::default()) }

/// In how many bits a step calculated, of code that isn't optimised, where that is known.
pub type Types<'a> = &'a dyn Fn(usize) -> Option<u32>;

/// What a sum or a product in 4 bytes, step `i`, is in a type of any width. A register whose highest bit is set has a number below 0, unless a sum that isn't below 0 left it: 60000 times 60000.
/// `None` for another instruction.
fn in_any_width(steps: &[Step], i: usize, deep: usize) -> Option<i128> {
    let (step, w) = (&steps[i], steps[i].word);
    let below = |v: u64, bits: u32| i128::from(v) - if v >> (bits - 1) & 1 == 1 { 1 << bits } else { 0 };
    let of = |r: u32| {
        let r = (r & 31) as u8;
        let v = if r == 31 { 0 } else { step.x[usize::from(r)] & low(32) };
        let near = i.saturating_sub(LEFT_NEAR);
        let left = || held(&steps[near..], i - near, r).1.and_then(|by| in_any_width(steps, near + by, deep + 1));
        if v >> 31 == 1 && (deep == LEFT_MAX || left().is_none_or(|n| n < 0)) { below(v, 32) } else { i128::from(v) }
    };
    if w >> 31 == 1 { return None; }
    let (to, by, less) = if let Some(n) = added(w) {
        (of(w >> 5), i128::from(n), w >> 30)
    } else if w & 0x1fe0_0000 == 0x0b00_0000 { // add w8, w9, w10, lsl #2
        (of(w >> 5), of(w >> 16) << (w >> 10 & 31), w >> 30)
    } else if w & 0x1fe0_0000 == 0x0b20_0000 { // add w8, w9, w10, sxth #1
        let bits = (8u32 << (w >> 13 & 3)).min(32);
        let v = step.x[(w >> 16 & 31) as usize] & low(bits);
        let v = if w >> 15 & 1 == 1 { below(v, bits) } else { i128::from(v) };
        (of(w >> 5), v << (w >> 10 & 7), w >> 30)
    } else if w & 0x7fe0_0000 == 0x1b00_0000 { // madd, msub
        (of(w >> 10), of(w >> 5) * of(w >> 16), w >> 15)
    } else {
        return None;
    };
    Some(if less & 1 == 1 { to - by } else { to + by })
}

/// Whether what the sum or the product of step `i` left in 4 bytes is not the number that it is in a type of any width, as 4294967295 is not 0 less 1. 300 is 200 and 100.
pub fn is_not_its_sum(steps: &[Step], i: usize) -> bool { in_any_width(steps, i, 0).zip(result(steps, i)).is_some_and(|(n, left)| n != i128::from(left & low(32))) }

/// How many sums in a row, each made of the one before, `in_any_width` goes back through for the sign of a number, and over how many steps for each.
const LEFT_MAX: usize = 4;
const LEFT_NEAR: usize = 256;

/// The same for `are_whole` in code that isn't optimised.
const SUMS_MAX: usize = 16;

fn whole_in(steps: &[Step], i: usize, types: Option<Types>, (ends, signed): (u32, bool), deep: usize, seen: &mut Seen) -> Operands {
    let (step, plain) = (&steps[i], types.is_some());
    let fits = |v: u64, n: u32| { let v = v & low(32); v <= low(n) || v | low(n - 1) == low(32) };
    let (Some(long), Some(of)) = ([8, 16, 32].into_iter().find(|&n| ends <= n), sources(step.word, step.nzcv)) else { return Operands::Unknown };
    if !plain && added(step.word).is_some_and(|own| !fits(own, long)) { return Operands::Unknown; }
    // Whether 4 bytes don't hold what the step made.
    let too_long = |j: usize| in_any_width(steps, j, 0).is_some_and(|n| n > i128::from(low(32)) || n < -(1 << 31));
    // -50 that was read with zeros above it, 65486, and is calculated with as a number below 0.
    let turned = |v: u64, bytes: u64| signed && matches!(ends, 8 | 16) && bytes == u64::from(ends / 8) && v & low(32) <= low(ends) && v >> (ends - 1) & 1 == 1;
    let known = types.and_then(|types| types(i)).filter(|&bits| bits >= ends);
    if deep == 0 && known.is_some_and(|bits| bits >= 32) { return Operands::Whole; }
    let short = known.filter(|&bits| bits < 32);
    // add w8, w9, w10, uxtb takes no more of the last one than its byte.
    let extended = (step.word & 0x1f20_0000 == 0x0b20_0000).then_some((step.word >> 16 & 31) as u8).filter(|&r| r != (step.word >> 5 & 31) as u8);
    let (mut cut, mut lost) = (false, false);
    // Each number, what its own sum was made of and in how many bits, where that is known, and whether it was turned.
    let mut numbers = Vec::new();
    for r in of.into_iter().filter(|&r| r != 31 && extended != Some(r)) {
        let v = step.x[usize::from(r)] & low(32);
        if plain {
            let (had, by) = held(steps, i, r);
            if by.is_some_and(|by| makes_constant(steps, by)) { continue; }
            let first = had.last().map_or(r, |&(_, r)| r);
            let read = by.and_then(|by| moved_with(&steps[by], first));
            let sum = by.filter(|&by| adds_up(steps[by].word) && width_of(steps[by].word) == 4 && deep < SUMS_MAX);
            match read { Some(bytes) if bytes < 4 => seen.narrow = true, Some(_) => seen.four = true, None => seen.unknown |= sum.is_none() }
            let turned = short.map(|bits| u64::from(bits / 8)).or(read).is_some_and(|bytes| turned(v, bytes));
            numbers.push((v, sum.map(|by| (whole_in(steps, by, types, (ends, signed), deep + 1, seen), types.and_then(|types| types(by)))), turned));
        } else {
            let t = trace_bits(steps, i, r, low(32));
            let done = t.end == End::Done && t.others.is_empty();
            seen.unknown |= !done;
            lost |= !done || long < 32 && t.trail.iter().any(|&j| too_long(j)) || by_the_code(&t) && !fits(v, long);
            for input in &t.inputs {
                let bytes = loaded_with(&steps[input.at], input.addr, 1).map(|(_, bytes)| bytes);
                seen.two |= bytes == Some(2);
                match bytes { Some(bytes) if bytes < 4 => seen.narrow = true, Some(_) if restores(&steps[input.at], input.addr) => {} Some(_) => seen.four = true, None => seen.unknown = true }
                // What a load left in its register, or the member that was taken out of that.
                let read = read_into(&steps[input.at], input.addr, input.size).zip(steps.get(input.at + 1)).map(|((r, up), next)| next.x[usize::from(r)] >> (8 * up));
                if input.cut.is_none() && read.zip(bytes).is_some_and(|(v, bytes)| turned(v, bytes)) { return Operands::Cut; }
                lost |= !read.is_some_and(|v| fits(input.cut.map_or(v, |cut| cut.from(v)), long));
            }
        }
    }
    let bits = short.unwrap_or(long);
    for (v, sum, turned) in numbers {
        if turned || matches!(sum, Some((Operands::Cut | Operands::Short, _))) { cut = true; continue; }
        if fits(v, bits) { continue; }
        match sum {
            // One in a longer type came in by a cast, which has no instruction: 70000 in `(a + b) as u16 + 700`.
            Some((_, Some(of))) if short.is_some_and(|bits| of > bits) => cut = true,
            // A sum of whole numbers can have more than its type holds, and goes on so in the next one of that type.
            Some((Operands::Whole, of)) if short.is_none() || of.is_some() => {}
            None if short.is_some() => cut = true,
            _ => lost = true,
        }
    }
    let no = if short.is_some_and(|bits| bits > ends) { Operands::Short } else { Operands::Cut };
    let whole = if cut { no } else if lost { Operands::Unknown } else { Operands::Whole };
    if cut || long == 32 { return whole; }
    if too_long(i) { return Operands::Unknown; }
    // Below 0 on the way to the last sum is no fault: 10 - 40 + 300.
    if deep > 0 { return whole; }
    // 210000, of a 300 and a 700 of 2 bytes, is a number only in a type of 4, and a byte of it doesn't show which type it was.
    if !plain && long == 8 && seen.two && !seen.four && !seen.unknown && result(steps, i).is_some_and(|left| left >> 31 & 1 == 0 && left & low(32) > low(16)) { return Operands::Below; }
    match in_any_width(steps, i, 0) {
        Some(n) if n < 0 && short.is_some() => no,
        Some(n) if n < 0 => if !plain && !seen.four && (seen.narrow || !seen.unknown) { Operands::Below } else { Operands::Unknown },
        None if result(steps, i).is_none_or(|left| left >> 31 & 1 == 1) => Operands::Unknown,
        _ => whole,
    }
}

/// Whether the step stored the number `n` by its `width`.
pub fn stored_of(step: &Step, n: u64, width: u32) -> bool {
    let Insn::Store { regs, .. } = decode(step.word) else { return false };
    regs.iter().any(|&(r, bytes)| matches!(r, Reg::X(r) if r != 31 && 8 * u32::from(bytes) == width && step.x[usize::from(r)] & low(width) == n & low(width)))
}

/// Whether the lowest `width` bits of `reg`, just before step `at`, are a number below 0 that a shift to the right made with zeros above the copies of its sign. A compiler takes that shift
/// for one that keeps the sign where only the lower bits go on, `((a as i64 * b as i64) >> 16) as i32`: what the whole register has is no number of the program's then. A quotient has
/// the sign's bit added after the shift, `(a / 1000) as i32`, so the shift is looked for in all that made the number, and the register must be the number, or 0, with the bit that a shift
/// by as much leaves above it: -500 / 1000 leaves 144115188075855872.
pub fn is_shifted_below_zero(steps: &[Step], at: usize, reg: u8, width: u32) -> bool {
    let all = steps[at].x[usize::from(reg)];
    if width >= 64 { return false; }
    let kept = if all >> (width - 1) & 1 == 1 { all | !low(width) } else if all & low(width) == 0 { 0 } else { return false };
    trace_bits(steps, at, reg, low(width)).trail.iter().any(|&i| {
        let w = steps[i].word;
        // lsr by a constant, in 8 bytes or in 4
        let of = match w & 0xffc0_fc00 { 0xd340_fc00 => 64, 0x5300_7c00 => 32, _ => return false };
        let by = w >> 16 & 63;
        by > 0 && by < of && of - by > width && steps[i].x[(w >> 5 & 31) as usize] >> (of - 1) & 1 == 1 && all == kept.wrapping_add(1 << (of - by))
    })
}

/// The step of a shift that is in front of a division's multiplication, where an input of `trace` lost its lowest bits to one: optimised code divides by 1000 with `lsr x8, x1, #3`
/// and `umulh`. What the shift leaves, 536870912625 of 4294967301000, is no number of the program's, and nothing here proves that the whole input was one (T5-dq): a program's own
/// `(x >> 3) / 125` is the same code. So it is for a shift by whole bytes: 1280 and 196608 have 2 to the 8th and the 16th in them. A program's own `(x >> 8) / 3`, and `p.b / 10` of a member at bit 32, name no number for it.
pub fn shifted_for_a_division(steps: &[Step], trace: &Trace) -> Option<usize> {
    trace.inputs.iter().find_map(|input| {
        let bits = input.cut.unwrap_or(Bits { first: 0, width: 8 * input.size as u32 });
        let (reg, at) = read_into(&steps[input.at], input.addr, input.size)?;
        // A shift by whole bytes is seen as a read of the upper bytes of what was loaded: `at` is the first of them.
        let first = 8 * at as u32 + bits.first;
        if first == 0 || u64::from(bits.first + bits.width) != 8 * input.size { return None; }
        // By what it holds, and not by the register: the number can have been moved to another on its way to the division.
        let word = steps.get(input.at + 1)?.x[usize::from(reg)] & low(8 * (at + input.size) as u32);
        division_shift(steps, &trace.trail, input.at + 1, word, first)
    })
}

/// Whether a step of `trail` shifted `number`, of `size` bytes, to the right by `by` with its sign, by a count in a register: `asr w1, w8, w9`. A shift by a constant also takes a
/// signed bitfield out of its storage word, `int a:5, b:27`, and that word is no number of the program's.
pub fn is_shifted_with_the_sign(steps: &[Step], trail: &[usize], (number, size): (u64, u64), by: u32) -> bool {
    trail.iter().any(|&j| {
        let (w, x) = (steps[j].word, &steps[j].x);
        // asrv
        w & 0x7fe0_fc00 == 0x1ac0_2800 && x[(w >> 16 & 31) as usize] & if w >> 31 == 1 { 63 } else { 31 } == u64::from(by) && x[(w >> 5 & 31) as usize] & low(8 * size as u32) == number
    })
}

/// The first step from `from` on, on the way to the number that is followed, that shifts `word` to the right by `by` and multiplies what that left for the upper half of the
/// product, as a division by a constant does.
fn division_shift(steps: &[Step], trail: &[usize], from: usize, word: u64, by: u32) -> Option<usize> {
    (from..steps.len()).find(|&j| {
        let w = steps[j].word;
        // lsr by a constant, in 8 bytes or in 4
        // The trail is asked last: a sum of `x >> 4` asks this of every step for every number.
        if !matches!(w & 0xffc0_fc00, 0xd340_fc00 | 0x5300_7c00) || w >> 16 & 63 != by || steps[j].x[(w >> 5 & 31) as usize] & low(if w >> 31 == 1 { 64 } else { 32 }) != word || !trail.contains(&j) { return false; }
        let left = w & 31;
        // umulh, or umull. The constant that it multiplies by is made in between, and whatever else the compiler puts there: looked for until the register is written again.
        let multiplies = |next: &Step| matches!(next.word & 0xffe0_fc00, 0x9bc0_7c00 | 0x9ba0_7c00) && (next.word >> 5 & 31 == left || next.word >> 16 & 31 == left);
        steps.iter().skip(j + 1).find(|next| multiplies(next) || writes(next.word, left as u8)).is_some_and(multiplies)
    })
}

/// Whether the bytes of a number that a step computed were turned round before these `bits` of `reg` came to be there, just before step `at`: the program has that number,
/// and not the word that the turned bytes are.
fn is_turned(steps: &[Step], at: usize, reg: u8, bits: u64) -> bool {
    let t = trace_bits(steps, at, reg, bits);
    let i = t.trail.iter().copied().find(|i| !t.kept.contains(i)).filter(|&i| turns_round(steps[i].word));
    i.is_some_and(|i| maker(steps, i, (steps[i].word >> 5 & 31) as u8, 8 * width_of(steps[i].word) as u32).is_some())
}

/// Whether step `j` is the shift after a `rev` that puts a number of fewer bytes than the register back in its place: `ldrh w8, [x0]; rev w8, w8; lsr w8, w8, #16`. It leaves out only what the
/// load had put above those bytes. The same shift takes the upper half out of a number of 4 bytes, whatever its lower half is.
pub fn ends_a_turn(steps: &[Step], j: usize) -> bool {
    let Some(run) = crate::bits::taken(steps[j].word, steps[j].nzcv, &steps[j].x).filter(|run| run.first > 0) else { return false };
    let Some(k) = wrote(steps, j, run.reg).filter(|&k| turns_round(steps[k].word)) else { return false };
    // Of what came from elsewhere, as a parameter of which `to_be_bytes` is taken, it took out only zeros, where it did not take one of several bytes.
    let nothing_else = steps[j].x[usize::from(run.reg)] & low(8 * width_of(steps[k].word) as u32) & !(low(run.len) << run.first) == 0;
    turns_a_load(steps, k).map_or(nothing_else, |(_, bits)| bits == run.len && bits + run.first == 8 * width_of(steps[k].word) as u32)
}

/// Whether step `j` is the shift that puts a port's two bytes back in their place after a `rev` of 4 bytes, also where the register held more than the port above them. Any other shift after a `rev`
/// is the program's own: `u32::from_be(c) >> 24`.
pub fn is_of_a_turn(steps: &[Step], j: usize) -> bool {
    crate::bits::taken(steps[j].word, steps[j].nzcv, &steps[j].x).filter(|run| run.first == 16 && run.len == 16).and_then(|run| wrote(steps, j, run.reg)).is_some_and(|k| turns_round(steps[k].word))
}

/// How many bits the load at step `k` read into `reg`, if it did.
fn read_bits(steps: &[Step], k: usize, reg: u8) -> Option<u32> {
    match decode(steps[k].word) {
        Insn::Load { regs, .. } => laid_out(&regs).into_iter().find(|&(r, ..)| r == Reg::X(reg)).map(|(.., bytes)| 8 * bytes as u32),
        _ => None,
    }
}

/// The nearest step before `at` that wrote `reg`.
fn wrote(steps: &[Step], at: usize, reg: u8) -> Option<usize> { (0..at).rev().find(|&k| destination(steps[k].word) == Some(reg) || read_bits(steps, k, reg).is_some()) }

/// The load right behind which step `i` turned the bytes of a number round, and how many bits that read, where it turned all of them as one number: `u16::from_be(x)` and `u32::from_be(x)`. What
/// it left is the program's number then. After `to_be` it is none, and nothing tells the two apart once it is stored.
pub fn turns_a_load(steps: &[Step], i: usize) -> Option<(usize, u32)> {
    let word = steps[i].word;
    if !turns_round(word) { return None; }
    let from = (word >> 5 & 31) as u8;
    let load = wrote(steps, i, from)?;
    let bits = read_bits(steps, load, from)?;
    // rev16 turns each two bytes by themselves, and rev32 each four.
    let as_one = match (word >> 10 & 63, width_of(word)) { (1, _) => bits == 16, (2, 8) => bits == 32, (2, _) => matches!(bits, 16 | 32), _ => matches!(bits, 16 | 32 | 64) };
    as_one.then_some((load, bits))
}

/// Whether the bytes of what `t` traced lie the other way round than those of the program's number (T5-dp 2): an instruction turned them, not right behind their load. `stored`: they are in memory, where a turn
/// after the last calculation counts whatever it was behind.
pub fn is_round(steps: &[Step], t: &Trace, stored: bool) -> bool {
    let made = t.trail.iter().position(|&i| calculates(steps[i].word)).unwrap_or(t.trail.len());
    t.trail.iter().enumerate().any(|(n, &i)| turns_round(steps[i].word) && (stored && n < made || turns_a_load(steps, i).is_none()))
}

/// Whether `v`, which `t` traced, is what a turn of fewer bytes than its register has left, but not where a shift has put them in their place: 293928960 of the two bytes of 4485.
pub fn is_half_turned(steps: &[Step], t: &Trace, v: u64) -> bool {
    let turn = t.trail.iter().copied().take_while(|&i| !calculates(steps[i].word)).find(|&i| turns_round(steps[i].word));
    let Some((i, (load, bits))) = turn.and_then(|i| Some((i, turns_a_load(steps, i)?))) else { return false };
    if bits >= 8 * width_of(steps[i].word) as u32 { return false; }
    let read = destination(steps[load].word).and_then(|rd| Some(steps.get(load + 1)?.x[usize::from(rd)] & low(bits)));
    read.is_some_and(|read| v != 0 && v == result(steps, i).unwrap_or(0) && v != read.swap_bytes() >> (64 - bits))
}

/// Whether the bytes of what `t` traced were turned round after a mask had taken some bits of them, and nothing calculated before that: `(x & 0xff03)` and a `rev16`, for `from_be(x) & 0x3ff`.
pub fn is_masked_before_a_turn(steps: &[Step], t: &Trace) -> bool {
    let turn = t.trail.iter().rposition(|&i| turns_round(steps[i].word));
    turn.is_some_and(|n| turns_a_load(steps, t.trail[n]).is_none() && !t.trail[n..].iter().any(|&i| calculates(steps[i].word)) && t.trail[n + 1..].iter().any(|&i| takes_bits(&steps[i])))
}

/// Whether the step takes other bits out of a register than whole pairs of bytes: a mask of the code's, or a field.
fn takes_bits(step: &Step) -> bool {
    if step.word & 0x7f80_0000 == 0x1200_0000 { return low(16) & !crate::bits::logical_immediate(step.word) != 0; }
    crate::bits::taken(step.word, step.nzcv, &step.x).is_some_and(|run| run.len % 16 != 0 || run.first % 16 != 0)
}

/// The calculation whose bytes were only turned round after it, if `t` traced such a value. Not where another turn put them back: what was cut out of the number after that was not made there.
pub fn turned_after(steps: &[Step], t: &Trace) -> Option<usize> {
    let made = t.trail.iter().position(|&i| calculates(steps[i].word))?;
    let after = &t.trail[..made];
    (after.iter().filter(|&&i| turns_round(steps[i].word)).count() % 2 == 1 && after.iter().all(|&i| turns_round(steps[i].word) || moves_bits(steps[i].word))).then(|| t.trail[made])
}

/// Whether what the load at step `load` read was turned round as one number on the way that `t` traced.
pub fn is_a_turned_load(steps: &[Step], t: &Trace, load: usize) -> bool { t.trail.iter().any(|&i| turns_a_load(steps, i).is_some_and(|(of, _)| of == load)) }

/// Whether the lowest `width` bits of `reg`, just before step `at`, are bytes that had been turned round, but not where whole bytes have them: `ntohs(x) * 8` is a shift by 13 of a
/// `rev`, and what that leaves above two bytes is no number of the program's.
pub fn is_shifted_turn(steps: &[Step], at: usize, reg: u8, width: u32) -> bool {
    let t = trace_bits(steps, at, reg, low(width));
    let Some((i, &bits)) = t.trail.iter().copied().find(|&i| turns_round(steps[i].word) || !moves_bits(steps[i].word)).filter(|&i| turns_round(steps[i].word)).and_then(|i| Some((i, t.parts.get(&i)?))) else { return false };
    result(steps, i).is_some_and(|turned| (turned & bits) >> (bits.trailing_zeros() / 8 * 8) != steps[at].x[usize::from(reg)] & low(width))
}

/// How many of its bits `met` is said to be from bit `first` on: no more than the instruction took, and none of those above the number that a load of fewer bytes left 0. `ldrh` and
/// `lsr w0, w8, #8` left bits 8 to 15.
pub fn told(steps: &[Step], met: &Met) -> u32 {
    if met.first == 0 { return met.kept; }
    let took = match met.at { At::Step(i) => crate::bits::taken(steps[i].word, steps[i].nzcv, &steps[i].x).filter(|run| run.first == met.first), _ => None };
    let there = loaded_bits(steps, met.from, met.reg, met.bits).checked_sub(met.first).filter(|&n| n > 0);
    let told = took.map_or(met.kept, |run| run.len.min(met.kept)).min(there.unwrap_or(met.kept));
    // All that is followed is among those.
    if (met.word >> met.first & low(met.kept)) & !low(told) == 0 { told } else { met.kept }
}

/// How many of the lowest `of` bits of `reg`, just before step `at`, came from memory, where a load of fewer bytes left the others 0. `of` where that is not known.
fn loaded_bits(steps: &[Step], at: usize, reg: u8, of: u32) -> u32 {
    let zeros = |&n: &u32| n < of && {
        let t = trace_bits(steps, at, reg, low(of) & !low(n));
        t.end == End::Done && t.inputs.is_empty() && t.trail.is_empty() && !t.cleared.is_empty() && t.cleared.iter().all(|&i| matches!(decode(steps[i].word), Insn::Load { .. }))
    };
    [8, 16, 32].into_iter().find(zeros).unwrap_or(of)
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
/// computed the number, or where one is met that this does not follow; and with it, how many bits the number can have as the last load read it. `positive`: the number is known not to be
/// below 0, so that ones above it which a sum left are no copies of its sign.
#[cfg(test)]
pub fn walk(steps: &[Step], end: usize, from: From, v: u64, bits: Bits, most: u32, positive: bool) -> (Option<Met>, Option<(usize, u32)>) { walk_on(steps, end, from, v, bits, most, positive, &mut None) }

/// The same, with the step in `waits` that took some higher bits out of a register, where these steps don't prove that the register had one number: it was loaded and not stored in them, was made
/// before them, or what they show of it can be more than one member. The caller has to ask what made it (`is_made_in_place`, `is_one`) before it says a line for that.
#[allow(clippy::too_many_arguments)]
pub fn walk_on(steps: &[Step], end: usize, from: From, v: u64, bits: Bits, mut most: u32, positive: bool, waits: &mut Option<Met>) -> (Option<Met>, Option<(usize, u32)>) {
    *waits = None;
    let Bits { first, mut width } = bits;
    let v = v & low(width);
    // 221 of the -35 that a sum left. After an extension with its sign, a shorter number can have been below 0.
    let of_others = |i: usize, reg: u8, all: u64, width: u32, of: u32| {
        positive && of > width && v.checked_shr(width).unwrap_or(0) == 0 && all.checked_shr(width).unwrap_or(0) & low(of - width) != 0 && maker(steps, i, reg, of).is_some_and(|j| adds_up(steps[j].word))
    };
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
                                // What the store wrote as well it didn't cut.
                                let others = of_others(i, reg, word, if of == stored { width } else { width.max(stored) }, of);
                                let nothing = if of == stored { whole } else { !others && same(all & low(stored), stored, all, register) };
                                if same(v, width, word, of) && !others || nothing { continue; }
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
                            if first == 0 && same(v, width, result, 64) && (!same(v, width, word, 64) || of_others(i, rm, word, width, 64)) {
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
                            // Between two turns, `to_be` and `from_be`, the bytes are those of no number (T5-dp 2). The one before the first has them.
                            if is_turned(steps, i, read.reg, low(of_step)) {
                                if matches!(below, Below::None) { return (None, None); }
                                (most, place) = (width, Place::Register { reg: read.reg, first: at });
                                continue;
                            }
                            // The turn itself took nothing out.
                            let at_step = match below { Below::Dropped(at) => at, _ => At::Nowhere };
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
                        let nothing = same(v, wide, word >> at, of_step - at) && !(at == 0 && of_others(i, read.reg, word, wide, of_step)) || member > wide && !same(v, wide, word, member);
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
                        // `n.to_be_bytes()` of two bytes is a `rev` and an `lsr` that only puts them in their place.
                        if at == 0 { (below, *waits) = (Below::None, None); }
                        else if ends_a_turn(steps, i) {}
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
                                (How::Apart, _) => { *waits = None; Below::Apart }
                                (how, of) => { if at_step == At::Step(i) { *waits = taken(how, at_step, of, wide); } Below::Dropped(at_step) }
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
    use crate::cast::checked_in;

    /// `are_whole` in code that isn't optimised, where step `i` has a type of so many bits (`None`: not known) and each other one the type that it is checked in.
    fn typed(steps: &[Step], i: usize, bits: Option<u32>, ends: (u32, bool)) -> Operands {
        let types = |j: usize| checked_in(steps, j).or(bits.filter(|_| j == i));
        are_whole(steps, i, Some(&types), ends)
    }

    /// The same without that type, and in optimised code.
    fn whole(steps: &[Step], i: usize, plain: bool, ends: (u32, bool)) -> Operands { if plain { typed(steps, i, None, ends) } else { are_whole(steps, i, None, ends) } }

    /// `super::walk` for the lowest `width` bits.
    fn walk(steps: &[Step], end: usize, from: From, v: u64, width: u32, most: u32) -> (Option<Met>, Option<(usize, u32)>) { super::walk(steps, end, from, v, Bits { first: 0, width }, most, false) }

    const NOP: u32 = 0xd503_201f;

    /// subs w0, w0, w1 and add w0, w0, w1, and sub x0, x0, x1, which this says nothing of.
    #[test]
    fn a_register_with_less_than_0_is_not_the_sum() {
        let left = |word: u32, a: u64, b: u64, left: u64| {
            let step = |word: u32, x0: u64| { let mut x = [0u64; 32]; (x[0], x[1]) = (x0, b); Step { pc: 0, word, x, nzcv: 0 } };
            is_not_its_sum(&[step(word, a), step(NOP, left)], 0)
        };
        assert!(left(0x6b01_0000, 0, 1, 0xffff_ffff) && left(0x6b01_0000, 10, 40_000, 4_294_927_306));
        assert!(!left(0x6b01_0000, 3, 1, 2) && !left(0x0b01_0000, 200, 100, 300) && !left(0xcb01_0000, 0, 1, u64::MAX));
    }

    #[test]
    fn what_was_called_after_a_function_returned_did_not_wait_for_it() {
        // sub w0, w0, w1; ret; and w8, w0, #0xff, and the same after a bl in between, and after a call that returned, retab; and with no return at all
        let of = |words: &[u32]| returned_to(&win(&words.iter().map(|&word| (word, None)).collect::<Vec<_>>()), OPERANDS.len(), OPERANDS.len() + words.len() - 1).map(|at| at - OPERANDS.len());
        const RET: u32 = 0xd65f_03c0;
        const CALL: u32 = 0x9400_0004;
        assert_eq!([&[0x4b01_0000, RET, 0x1200_1c08][..], &[0x4b01_0000, RET, CALL, 0x1200_1c00], &[0x4b01_0000, RET, CALL, 0xd65f_0fff, 0x1200_1c08], &[0x4b01_0000, RET, RET, 0x1200_1c08], &[0x4b01_0000, 0x1200_1c08],
                    &[0x4b01_0000, CALL, 0x1200_1c08]].map(of), [Some(1), None, Some(1), Some(2), None, None]);
    }

    #[test]
    fn what_a_sum_or_a_saved_register_has_can_be_more_than_a_number() {
        let of = |words: &[(u32, Option<(u8, u64)>)], reg| {
            let mut w = win(words);
            for step in &mut w { step.x[31] = 0xb000; }
            may_have_more(&w, w.len() - 1, reg, 32)
        };
        // sub w0, w8, w9; eor w0, w8, w9; and, for what is one: sub x0, x8, x9; ldr w0, [x6, #16]; mov w0, #4669; ldr x8, [x6, #8]
        assert!(of(&[(0x4b09_0100, Some((0, 0xffff_ffff)))], 0) && of(&[(0x4a09_0100, Some((0, 821)))], 0));
        assert!([(0xcb09_0100, 0), (0xb940_10c0, 0), (0x5282_47a0, 0), (0xf940_04c8, 8)].iter().all(|&(word, reg)| !of(&[(word, Some((reg, 4669)))], reg)));
        // ldr x19, [sp, #8]; mov w0, w19, and stp's other half: ldp x20, x19, [sp, #16]
        assert!(of(&[(0xf940_07f3, Some((19, 4669))), (0x2a13_03e0, Some((0, 4669)))], 0) && of(&[(0xa941_4ff4, Some((19, 4669)))], 19));
    }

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
    fn no_more_bits_are_said_than_were_taken_or_loaded() {
        // ldr or ldrh w8, [x6]; lsr w9, w8, #8 or ubfx w9, w8, #8, #8, of which bits 8 up are followed.
        let told = |load: u32, cut: u32, word: u64| {
            let w = win(&[(load, Some((8, word))), (cut, Some((9, word >> 8)))]);
            let n = w.len() - 2;
            let met = Met { at: At::Step(n), from: n, reg: 8, word, size: 4, bits: 32, first: 8, kept: 24, signed: false, round: None, did: Did::Cut(How::Unknown) };
            super::told(&w, &met)
        };
        let (ldr, ldrh, lsr, ubfx) = (0xb940_00c8, 0x7940_00c8, 0x5308_7d09, 0x5308_3d09);
        assert_eq!([told(ldr, lsr, 34_065), told(ldrh, lsr, 34_065), told(ldr, ubfx, 34_065), told(ldrh, ubfx, 34_065)], [24, 8, 8, 8]);
        // The whole 276 of 70700 is followed: it is said whole.
        assert_eq!(told(ldr, ubfx, 70_700), 24);
    }

    #[test]
    fn a_member_that_came_out_of_its_pair_whole_was_cut_later() {
        // lsr x9, x8, #32 and lsr x9, x8, #40 of {0, 70700}, and lsr w9, w8, #16.
        let took = |cut: u32, word: u64, left: u64, v: u64, width: u32| { let w = win(&[(LOAD, Some((8, word))), (cut, Some((9, left)))]); took_a_longer_half(&w, w.len() - 2, v, width) };
        let pair = 70_700 << 32;
        assert!(took(0xd360_fd09, pair, 70_700, 44, 8) && took(0xd360_fd09, pair, 70_700, 5164, 16));
        assert!(!took(0xd360_fd09, pair, 70_700, 70_700, 32) && !took(0xd360_fd09, 44 << 32, 44, 44, 8));
        assert!(!took(0xd368_fd09, pair, 276, 20, 8) && !took(0x5310_7d09, 49_000_700, 747, 235, 8));
    }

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
        // rev w8, w8; lsr w9, w8, #16 of two bytes puts them back, and of four it takes the upper two, also where the lower two are 0. An `lsr` after another step is no turn.
        let back = |load: u32, had: u64, turned: u64| win(&[(load, Some((8, had))), (0x5ac0_0908, Some((8, turned))), (0x5310_7d09, Some((9, turned >> 16)))]);
        let shift = |w: &[Step]| w.iter().rposition(|s| s.word == 0x5310_7d09).unwrap();
        for (load, had, turned, ends) in [(0x7940_00e8, 0x8511, 0x1185_0000, true), (0xb940_00e8, 0x5334_0300, 0x0003_3453, false), (0xb940_00e8, 0x8511, 0x1185_0000, false)] {
            let w = back(load, had, turned);
            assert_eq!(ends_a_turn(&w, shift(&w)), ends, "{load:#x} {had:#x}");
        }
        let plain = win(&[(0xb940_00e8, Some((8, 0x1185_0000))), (0x5310_7d09, Some((9, 0x1185)))]);
        assert!(!ends_a_turn(&plain, shift(&plain)));
        // rev w8, w1 of a parameter: the shift puts the two bytes in their place. What a turn left is a number only right behind a load of all that it turned as one, and nowhere once it is stored.
        let of_a_parameter = win(&[(0x5ac0_0828, Some((8, 0x1250_0000))), (0x5310_7d09, Some((9, 0x1250)))]);
        assert!(ends_a_turn(&of_a_parameter, shift(&of_a_parameter)));
        let of_four = win(&[(0x5ac0_0828, Some((8, 0x5334_0300))), (0x5310_7d09, Some((9, 0x5334)))]);
        assert!(!ends_a_turn(&of_four, shift(&of_four)));
        // What it takes there lay in turned bytes all the same: 70021, handed over as a port, has a 1 above the port's two bytes.
        assert!(is_of_a_turn(&of_four, shift(&of_four)) && !is_of_a_turn(&plain, shift(&plain)));
        // rev w8, w1; lsr w9, w8, #24: the highest byte of a number of four, which the program took.
        let highest = win(&[(0x5ac0_0828, Some((8, 0x5334_0300))), (0x5318_7d09, Some((9, 0x53)))]);
        assert!(!is_of_a_turn(&highest, highest.iter().position(|s| s.word == 0x5318_7d09).unwrap()));
        let round = |w: &[Step], stored| is_round(w, &trace_bits(w, w.len() - 1, 9, 0xffff), stored);
        let (loaded, calculated) = (back(0x7940_00e8, 0x8511, 0x1185_0000), win(&[(0x7940_00e8, Some((8, 0x8511))), (0x5ac0_0908, Some((8, 0x1185_0000))), (0x5310_7d08, Some((8, 0x1185))), (0x1100_0509, Some((9, 0x1186)))]));
        assert_eq!([round(&of_a_parameter, false), round(&loaded, false), round(&loaded, true), round(&calculated, true)], [true, false, true, false]);
        // rev16 w8, w8 of 4 bytes turns two numbers.
        let two = |load: u32| win(&[(load, Some((8, 0x8511))), (0x5ac0_0508, Some((8, 0x1185)))]);
        assert_eq!([0x7940_00e8, 0xb940_00e8].map(|load| turns_a_load(&two(load), two(load).iter().rposition(|s| s.word == 0x5ac0_0508).unwrap()).map(|(_, bits)| bits)), [Some(16), None]);
        // ldrh w8, [x7]; rev w8, w8: the two bytes are the upper ones of w8, and with the shift by 16 they are the number.
        let half = |end: usize| { let w = &loaded[..=end]; is_half_turned(w, &trace_bits(w, end, 8, low(32)), w[end].x[8] & low(32)) };
        let rev = loaded.iter().rposition(|s| s.word == 0x5ac0_0908).unwrap();
        assert!(half(rev + 1));
        assert!(!is_half_turned(&loaded, &trace_bits(&loaded, loaded.len() - 1, 9, 0xffff), 0x1185));
        // ldrh w0, [x7]; and w8, w0, #0xffffff03; rev16 w9, w8: the mask took its bits of the bytes as they lay there. A mask of both bytes took none.
        let masked = |mask: u32, kept: u64| { let w = win(&[(0x7940_00e0, Some((0, 0x8511))), (mask, Some((8, kept))), (0x5ac0_0509, Some((9, kept.swap_bytes() >> 48)))]); is_masked_before_a_turn(&w, &trace_bits(&w, w.len() - 1, 9, 0xffff)) };
        assert_eq!([masked(0x1218_6408, 0x8501), masked(0x1200_3c08, 0x8511)], [true, false]);
        // add w8, w1, w0; rev w8, w8; lsr w9, w8, #16: the sum made the two bytes.
        let sum = win(&[(0x0b00_0028, Some((8, 0x1_1185))), (0x5ac0_0908, Some((8, 0x8511_0100))), (0x5310_7d09, Some((9, 0x8511)))]);
        assert_eq!(turned_after(&sum, &trace_bits(&sum, sum.len() - 1, 9, 0xffff)).map(|i| sum[i].word), Some(0x0b00_0028));
        assert_eq!(turned_after(&loaded, &trace_bits(&loaded, loaded.len() - 1, 9, 0xffff)), None);
        // add w8, w1, w0; rev w8, w8; rev w9, w8 of 210000021, of which 149 is followed: `from_be` put the number back.
        let back = win(&[(0x0b00_0028, Some((8, 210_000_021))), (0x5ac0_0908, Some((8, 0x9558_840c))), (0x5ac0_0909, Some((9, 210_000_021)))]);
        assert_eq!(turned_after(&back, &trace_bits(&back, back.len() - 1, 9, 0xff)), None);
        // rev w8, w8 twice, and with a store and a load between them, and lsr w9, w8, #24 of 210000021: the word between the two is no number, and the byte is the last of the one before them. After a third
        // turn it is the first one. and w9, w8, #0xff takes the lowest byte out of what the second one left.
        let (first, second, high) = ((0x5ac0_0908, Some((8, 0x9558_840c))), (0x5ac0_0908, Some((8, 210_000_021))), (0x5318_7d09, Some((9, 12))));
        let turns = |words: &[(u32, Option<(u8, u64)>)], v: u64| { let w = after(How::One, 210_000_021, words); walk(&w, w.len() - 1, From::Register(9), v, 8, 8).0.map(|m| (m.at, m.word, m.first)) };
        assert_eq!(turns(&[first, second, high], 12), Some((At::Step(5), 210_000_021, 24)));
        assert_eq!(turns(&[first, (0xb900_00e8, None), (0xb940_00e8, Some((8, 0x9558_840c))), second, high], 12), Some((At::Step(7), 210_000_021, 24)));
        assert_eq!(turns(&[first, second, first, (0x5318_7d09, Some((9, 0x95)))], 0x95), Some((At::Step(6), 210_000_021, 0)));
        assert_eq!(turns(&[first, second, (0x1200_1d09, Some((9, 0x95)))], 0x95), Some((At::Step(5), 210_000_021, 0)));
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
    fn ones_above_a_number_that_is_not_below_0_are_of_the_one_that_a_sum_made() {
        let byte = Bits { first: 0, width: 8 };
        let of = |w: &[Step], from, bits: Bits, v, positive| super::walk(w, w.len() - 1, from, v, bits, bits.width, positive).0.map(|m| (m.at, m.word, m.kept));
        // ldr w4; ldr w8; sub w9, w8, w4; strb w9, [x7]: 221 of 10 less 45
        let stored = |sum| win(&[(0xb940_10c4, Some((4, 45))), (0xb940_14c8, Some((8, 10))), (sum, Some((9, 0xffff_ffdd))), (0x3900_00e9, None)]);
        let memory = From::Memory { addr: 0xa000, narrow: true };
        let w = stored(0x4b04_0109);
        assert_eq!([true, false].map(|positive| of(&w, memory, byte, 221, positive)), [Some((At::Step(5), 0xffff_ffdd, 8)), None]);
        // str w9, [x7]: all of it was written, and what cut it came later
        let whole = win(&[(0xb940_10c4, Some((4, 45))), (0xb940_14c8, Some((8, 10))), (0x4b04_0109, Some((9, 0xffff_ffdd))), (0xb900_00e9, None)]);
        assert_eq!([true, false].map(|narrow| of(&whole, From::Memory { addr: 0xa000, narrow }, byte, 221, true)), [Some((At::LaterLoad, 0xffff_ffdd, 8)), None]);
        // ldrsb w9: a byte that was only loaded with its sign
        assert_eq!(of(&stored(0x39c0_40c9), memory, byte, 221, true), None);
        // and w9, w9, #0xff; mov w9, w9 of a difference in 8 bytes
        let w = win(&[(0xb940_10c4, Some((4, 45))), (0xb940_14c8, Some((8, 10))), (0x4b04_0109, Some((9, 0xffff_ffdd))), (0x1200_1d29, Some((9, 0xdd))), (NOP, None)]);
        assert_eq!(of(&w, From::Register(9), Bits { first: 0, width: 32 }, 221, true).map(|(_, word, _)| word), Some(0xffff_ffdd));
        let w = win(&[(0xf940_10c4, Some((4, 45))), (0xf940_14c8, Some((8, 10))), (0xcb04_0109, Some((9, u64::MAX - 34))), (0x2a09_03e9, Some((9, 0xffff_ffdd))), (NOP, None)]);
        assert_eq!(of(&w, From::Register(9), Bits { first: 0, width: 32 }, 0xffff_ffdd, true).map(|(_, word, kept)| (word, kept)), Some((u64::MAX - 34, 32)));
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
        // Nor is the word one. It is with 1 added, add w0, w0, #1, and so is what the byte was before; 1000 * 257, of which the copies overlap; and 7 * 3: ldr w8, [x6]; mov w9, #0x101 or #3; mul w0, w8, w9
        let repeated = |spec: &[(u32, Option<(u8, u64)>)], reg: u8| { let w = win(spec); is_repeated(&w, &trace_bits(&w, w.len() - 1, reg, low(32))) };
        let product = |n: u64, mov: u32, by: u64| [(0xb940_00c8, Some((8, n))), (mov, Some((9, by))), (0x1b09_7d00, Some((0, n * by)))];
        assert!(repeated(&gray, 0) && !repeated(&[&gray[..], &[(0x1100_0400, Some((0, 0x0707_0708)))]].concat(), 0) && !repeated(&gray[..3], 8));
        assert!(!repeated(&product(1000, 0x5280_2029, 257), 0) && !repeated(&product(7, 0x5280_0069, 3), 0));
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
        let taken = |w: &[Step], from, v, first, width| super::walk(w, w.len() - 1, from, v, Bits { first, width }, width, false).0.map(|m| (m.at, m.word, m.first, m.kept, m.did));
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
            super::walk(&w, 4, From::Register(9), 0xffff_c83b, Bits { first: 0, width: 32 }, 32, false).0.map(|m| (m.word, m.size, m.first, m.signed))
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
    fn a_sum_in_code_that_is_not_optimised_has_the_type_that_it_is_checked_in_or_that_the_debug_information_says() {
        use Operands::{Cut, Short, Unknown, Whole};
        // x1 has 70001, x2 has 3. The value ends at bit 8. The sum is the last of `words`.
        let made = |word: u32| match word { 0x5280_0648 => Some((8, 50)), 0x5280_0069 => Some((9, 3)), _ => None };
        let of = |words: &[u32], bits: Option<u32>| { let steps = win(&words.iter().map(|&w| (w, made(w))).collect::<Vec<_>>()); typed(&steps, steps.len() - 2, bits, (8, false)) };
        // add w8, w1, w2: a.wrapping_add(b) of two bytes, where the register has 70001 of a 113, of two numbers of 2 bytes and of 4, and where nothing says it. 3 and 3 are whole anyway.
        assert_eq!([Some(8), Some(16), Some(32), None].map(|bits| of(&[0x0b02_0028], bits)), [Cut, Short, Whole, Unknown]);
        assert_eq!(of(&[0x0b02_0048], None), Whole);
        // What was stored just before says nothing: strh w1, [sp]; strh w2, [sp, #4] are the parameters of x as u8 + y as u8 too.
        assert_eq!(of(&[0x7900_03e1, 0x7900_0be2, 0x0b02_0028], None), Unknown);
        // mov w8, #50; add w8, w1, #50. And mov w9, #3; mul w8, w1, w9.
        assert_eq!([of(&[0x5280_0648, 0x1100_c828], Some(8)), of(&[0x5280_0069, 0x1b09_7c28], Some(16))], [Cut, Short], "a number of the code's");
        // The look for an overflow comes first. add w8, w9, #700; str w8, [sp, #4]; and w8, w8, #0xffff; subs w8, w8, w9, uxth; b.lo: *n as u16 + 700.
        let lower = win(&[(0x2a01_03e9, Some((9, 70_000))), (0xb900_03e9, None), (0x110a_f128, Some((8, 70_700))), (0xb900_07e8, None), (0x1200_3d08, Some((8, 5164))), (0x6b29_2108, Some((8, 700))), (0x5400_0163, None)]);
        assert_eq!([(16, false), (8, false)].map(|ends| whole(&lower, OPERANDS.len() + 2, true, ends)), [Cut, Short], "all of the 5164, and its lowest byte");
        // subs w8, w1, w2; b.hs; add w9, w8, #700; and w10, w9, #0xffff; subs w10, w10, w8, uxth; b.lo: (a - b) as u16 + 700, whose 69998 went in with 2 bytes.
        let cast = win(&[(0x6b02_0028, Some((8, 69_998))), (0x5400_0162, None), (0x110a_f109, Some((9, 70_698))), (0x1200_3d2a, Some((10, 5162))), (0x6b28_214a, Some((10, 700))), (0x5400_0163, None)]);
        assert_eq!(whole(&cast, OPERANDS.len() + 2, true, (16, false)), Cut);
        // str w1, [sp]; strh w1, [x7]; subs w8, w1, #456; b.lo: to.a = a as u16; a - 456.
        let fill = win(&[(0xb900_03e1, None), (0x7900_00e1, None), (0x7107_2028, Some((8, 69_545))), (0x5400_0163, None)]);
        assert_eq!(whole(&fill, OPERANDS.len() + 2, true, (16, false)), Whole);
        // strh w10, [sp]; umull x8, w9, w10; lsr x8, x8, #32; mul w9, w9, w10: n * u32::from(*w), where w went in the frame with the bytes of its own type.
        let wide = win(&[(0x2a01_03e9, Some((9, 70_000))), (0x7940_00ea, Some((10, 3))), (0x7900_03ea, None), (0x9baa_7d28, Some((8, 210_000))), (0xd360_fd08, Some((8, 0))), (0x1b0a_7d29, Some((9, 210_000)))]);
        assert_eq!(whole(&wide, OPERANDS.len() + 5, true, (16, false)), Whole);
        // ldrh w8, [x6]; ldrh w9, [x6, #2]; mul w8, w8, w9, optimised: 300 * 700 in a u16 or in 4 bytes. 300 * 200 fits in both, and of two bytes 4464 was cut on the caller's line.
        let two = |b: u64| win(&[(0x7940_00c8, Some((8, 300))), (0x7940_04c9, Some((9, b))), (0x1b09_7d08, Some((8, 300 * b)))]);
        assert_eq!([(700, 8), (200, 8), (700, 16)].map(|(b, ends)| whole(&two(b), OPERANDS.len() + 2, false, (ends, false))), [Operands::Below, Operands::Unknown, Operands::Whole]);
    }

    #[test]
    fn what_a_register_has_is_the_result_of_the_call_it_came_from() {
        // `bl; ldr w0, [x0]; ret` and then main's part, with 4 bytes at [sp, #8]
        let after = |words: &[u32]| {
            let spec: Vec<(u32, Option<(u8, u64)>)> = [0x9400_0010, 0xb940_0000, 0xd65f_03c0].iter().chain(words).map(|&word| (word, None)).collect();
            let mut w = win(&spec);
            for step in &mut w { step.x[31] = 0xb000; }
            result_of(&w, w.len() - 1, 8, 32).unwrap().map(|at| at - OPERANDS.len())
        };
        // mov w8, w0; str w0, [sp, #8] and ldr w8, [sp, #8]; the same with another call between them, bl; ret
        assert_eq!([&[0x2a00_03e8, NOP][..], &[0xb900_0be0, 0xb940_0be8, NOP], &[0xb900_0be0, 0x9400_0010, 0xd65f_03c0, 0xb940_0be8, NOP]].map(after), [Some(2); 3]);
        // mov w8, w1: the number of an `Option<u8>`
        assert_eq!(after(&[0x2a01_03e8, NOP]), Some(2));
        // add w8, w0, #1; ldr w8, [x6]; mov w8, w2
        assert_eq!([&[0x1100_0408, NOP][..], &[0xb940_00c8, NOP], &[0x2a02_03e8, NOP]].map(after), [None; 3]);
        // A parameter: mov w8, w0 right after the call into the function.
        let w = win(&[(0x9400_0010, None), (0x2a00_03e8, None), (NOP, None)]);
        assert_eq!(result_of(&w, w.len() - 1, 8, 32), Ok(None));
        // bl; ret; mov x19, x0; 20 times bl, ret; and w8, w19, #0xff: more calls than the 8 that it went back over once. And 5000 of them.
        let waits = |calls: usize| {
            let spec: Vec<(u32, Option<(u8, u64)>)> = [0x9400_0010, 0xd65f_03c0, 0xaa00_03f3].into_iter().chain([0x9400_0010, 0xd65f_03c0].repeat(calls)).chain([NOP]).map(|word| (word, None)).collect();
            let w = win(&spec);
            result_of(&w, w.len() - 1, 19, 32)
        };
        assert_eq!([waits(20), waits(5000)], [Ok(Some(OPERANDS.len() + 1)), Err(TooMany)]);
    }

    #[test]
    fn logic_with_a_number_of_the_code_is_told_from_that_of_two_registers() {
        // mov w8, #0x34; eor w8, w1, w8; and eor w8, w1, #0xff; orr w8, w1, #0x1; eor w8, w1, w2; mov w8, w1; add w8, w1, #0x34
        let of = |spec: &[(u32, Option<(u8, u64)>)]| is_logic_with_the_codes(&win(spec), OPERANDS.len() + spec.len() - 1);
        assert!(of(&[(0x5280_0688, Some((8, 0x34))), (0x4a08_0028, Some((8, 988)))]));
        assert_eq!([0x5200_1c28, 0x3200_0028, 0x4a02_0028, 0x2a01_03e8, 0x1100_d028].map(|word| of(&[(word, None)])), [true, true, false, false, false]);
        // mvn w8, w1; mvn x8, x1; orn w8, w2, w1; mov w8, w1; mvn w8, w1, lsl #1; mov w8, #-1
        assert_eq!([0x2a21_03e8, 0xaa21_03e8, 0x2a21_0048, 0x2a01_03e8, 0x2a21_07e8, 0x2a3f_03e8].map(turns_all), [true, true, false, false, false, false]);
    }

    #[test]
    fn a_sum_of_two_bytes_had_nothing_above_them() {
        // add w8, w3, w2; add w8, w3, #0x34; add w8, w3, #0x100; add w8, w1, w2, with x1 = 70001, x2 = 3 and x3 = 6
        let of = |word: u32, width: u32| has_nothing_above(&win(&[(word, None)]), OPERANDS.len(), width, 32);
        assert_eq!([(0x0b02_0068, 8), (0x1100_d068, 8), (0x1104_0068, 8), (0x0b02_0028, 8), (0x0b02_0028, 16), (0x0b02_0028, 24)].map(|(word, width)| of(word, width)), [true, true, false, false, false, true]);
    }

    #[test]
    fn a_result_that_waited_is_found_where_its_register_was_put_away() {
        let of = |spec: &[(u32, Option<(u8, u64)>)]| { let mut w = win(spec); for step in &mut w { (step.x[31], step.x[29]) = (0xb000, 0xb100); } w };
        // bl f; ret; mov x19, x0; bl print; stp x20, x19, [sp, #16]: x19 is main's there, and came from f. Not what was given in w1: str w1, [sp].
        let saved = of(&[(0x9400_0010, None), (0xd65f_03c0, None), (0xaa00_03f3, Some((19, 300))), (0x9400_0010, None), (0xa901_4ff4, None)]);
        assert_eq!((result_of(&saved, saved.len() - 2, 19, 32), result_of(&saved, saved.len() - 2, 1, 32)), (Ok(Some(OPERANDS.len() + 1)), Ok(None)));
        // ldp x20, x19, [sp, #16]; ret; and w0, w19, #0xff, and the same without the load; ldr w8, [sp, #8] and ldr w8, [x6]
        let ask = |spec: &[(u32, Option<(u8, u64)>)], reg: u8| { let w = of(spec); waited(&w, w.len() - 1, reg) };
        assert_eq!(ask(&[(0xa941_4ff4, Some((19, 300))), (0xd65f_03c0, None)], 19), Waited::In(OPERANDS.len(), 0xb018));
        assert_eq!(ask(&[(0xd65f_03c0, None)], 19), Waited::Before);
        assert_eq!([0xb940_0be8, 0xb940_00c8].map(|word| ask(&[(word, Some((8, 300)))], 8)), [Waited::In(OPERANDS.len(), 0xb008), Waited::No]);
        // add w8, w1, #1; and a parameter: bl; mov w8, w1
        assert_eq!([ask(&[(0x1100_0428, Some((8, 301)))], 8), ask(&[(0x9400_0010, None), (0x2a01_03e8, Some((8, 3)))], 8)], [Waited::No; 2]);
        // A function was given what it has from w1, also over a call of its own, and not what it calculated of that, had in w9 or was called with before.
        let given = |spec: &[(u32, Option<(u8, u64)>)]| { let w = of(spec); is_given(&w, w.len() - 1, 8) };
        let (call, back, moved) = ((0x9400_0010, None), (0xd65f_03c0, None), (0x2a01_03e8, Some((8, 3))));
        // strh w1, [sp, #14] is of a parameter of two bytes; str w1, [sp, #12] of one of four, or of any that was put away.
        let two = |store: u32| { let w = of(&[call, (store, None), moved]); is_given_as_more(&w, w.len() - 1, 1, 8) };
        assert_eq!([0x7900_1fe1, 0xb900_0fe1, 0x3900_3fe1].map(two), [true, false, false]);
        // bl f; mov x19, x1; bl print; stp x20, x19, [sp, #16]: print put away what f was given in x1, and f is asked at its `bl`. Not where f had x19 from the one that called it.
        let away = of(&[call, (0xaa01_03f3, Some((19, 3))), call, (0xa901_4ff4, None)]);
        let main = of(&[call, call, (0xa901_4ff4, None)]);
        assert_eq!((given_at(&away, away.len() - 2, 19), given_at(&main, main.len() - 2, 19)), (Some(OPERANDS.len() + 2), None));
        assert_eq!([given(&[call, moved]), given(&[call, moved, call, back]), given(&[call, moved, (0x1100_0508, Some((8, 4)))]), given(&[call, (0x2a09_03e8, Some((8, 3)))]), given(&[moved]), given(&[moved, call, back])],
            [true, true, false, false, false, false]);
    }

    #[test]
    fn all_of_a_sum_with_a_number_of_the_code_is_needed_where_it_is_stored_or_compared() {
        // add w8, w1, #1; mul w8, w1, w9 with a mov w9, #3; and add w8, w1, w2; umull x8, w1, w9
        let with = |spec: &[(u32, Option<(u8, u64)>)]| is_with_the_codes(&win(spec), OPERANDS.len() + spec.len() - 1);
        let three = (0x5280_0069, Some((9, 3)));
        assert_eq!([with(&[(0x1100_0428, None)]), with(&[three, (0x1b09_7c28, None)]), with(&[(0x0b02_0028, None)]), with(&[three, (0x9ba9_7c28, None)])], [true, true, false, false]);
        // mov w9, #10 and, of a text: madd w8, w1, w9, w2; sub w8, w1, #48 of a '1'; add w8, w1, #1; and w8, w1, #0xffff; and w8, w1, #0xf
        let short = |spec: &[(u32, Option<(u8, u64)>)], digits| { let mut w = win(spec); let i = OPERANDS.len() + spec.len() - 1; w[i].x[1] = 0x31; can_be_shorter(&w, i, 8, digits) };
        let ten = &[(0x5280_0149, Some((9, 10))), (0x1b09_0828, None)];
        assert_eq!([short(ten, true), short(ten, false), short(&[(0x5100_c028, None)], true), short(&[(0x1100_0428, None)], true)], [false, true, false, true]);
        assert_eq!([0x1200_3c28, 0x1200_0c28].map(|word| short(&[(word, None)], false)), [false, true]);
        // eor w8, w1, w2; add w8, w1, w2; add w8, w1, w2, uxtb; mul w8, w1, w9; and those with a number: eor w8, w1, #0xff; add w8, w1, #1; and w8, w1, #0xffff
        assert_eq!([0x4a02_0028, 0x0b02_0028, 0x0b22_0028, 0x1b09_7c28, 0x5200_1c28, 0x1100_0428, 0x1200_3c28].map(is_of_registers), [true, true, true, true, false, false, false]);
        let of = |words: &[u32]| {
            let spec: Vec<(u32, Option<(u8, u64)>)> = std::iter::once((0x1100_0428, Some((8, 70002)))).chain(words.iter().map(|&word| (word, None))).collect();
            is_needed_whole(&win(&spec), OPERANDS.len())
        };
        // str w8, [x7]; mov w9, w8; str w9, [x7]; cmp w8, #256; cmp w1, w8; cbz w8, .
        assert_eq!([&[0xb900_00e8][..], &[0x2a08_03e9, 0xb900_00e9], &[0x7104_011f], &[0x6b08_003f], &[0x3400_0008]].map(of), [true; 5]);
        // rev w8, w8; str w8, [x7]: turned round for memory, and nothing was left out.
        assert!(of(&[0x5ac0_0908, 0xb900_00e8]));
        // stur w8, [sp, #8]; ldrb w9, [x6]: of an array in the frame, where x6 points to it, and to something else; and ldrb w9, [sp, #8].
        let array = |x6: u64, load: u32| {
            let mut w = win(&[(0x1100_0428, Some((8, 70002))), (0xb900_0be8, None), (load, None)]);
            let sp = w[OPERANDS.len() + 1].x[31];
            for step in &mut w { step.x[6] = sp + x6; }
            is_needed_whole(&w, OPERANDS.len())
        };
        assert_eq!([array(9, 0x3940_00c9), array(16, 0x3940_00c9), array(9, 0x3940_23e9)], [true, false, false]);
        // lsl w0, w8, #2; lsl x0, x8, #8; lsr w0, w8, #8; ubfx w0, w8, #4, #8; and w0, w8, #0xff
        assert_eq!([0x531e_7500, 0xd378_dd00, 0x5308_7d00, 0x5304_2d00, 0x1200_1d00].map(places_up), [2, 8, 0, 0, 0]);
        // eor w0, w8, #7; eor x0, x8, #0xff; and w0, w8, #0xff; and mov w8, #5 before eor w9, w8, w0, lsl #1, for the lowest byte and for the lowest bit, which has nothing of x0; eor w9, w8, w0 of two numbers
        let flip = |word: u32, width: u32| { let w = win(&[(0x5280_00a8, Some((8, 5))), (word, Some((9, 0)))]); flips(&w, w.len() - 2, width) };
        assert_eq!([flip(0x5200_0900, 8), flip(0xd240_1d00, 8), flip(0x1200_1d00, 8), flip(0x4a00_0509, 8), flip(0x4a00_0509, 1)], [true, true, false, true, false]);
        let two = win(&[(0xb940_00e8, Some((8, 5))), (0x4a00_0109, Some((9, 0)))]);
        assert!(!flips(&two, two.len() - 2, 8));
        // add w8, w1, #1; bl; mov x9, x1; ret; strb w8, [x7]; ret: the store is of the call that made the sum, and the `mov` is not.
        let called = win(&[(0x1100_0428, Some((8, 70002))), (0x9400_0001, None), (0xaa01_03e9, Some((9, 1))), (0xd65f_03c0, None), (0x3900_00e8, None), (0xd65f_03c0, None)]);
        let n = OPERANDS.len();
        assert_eq!([(n, n + 4), (n, n + 2), (n + 2, n + 4), (n + 4, n)].map(|(i, j)| in_one_call(&called, i, j)), [true, false, false, false]);
        // ror x0, x0, #32; ror x0, x0, #8; extr x0, x1, x0, #32
        assert_eq!([0x93c0_8000, 0x93c0_2000, 0x93c0_8020].map(swaps_halves), [true, false, false]);
        // umull x8, w1, w9; lsr x9, x8, #35 of a division by 10; and lsr w9, w1, #8
        let shifted = |spec: &[(u32, Option<(u8, u64)>)]| is_of_a_product(&win(spec), OPERANDS.len() + spec.len() - 1);
        assert_eq!([shifted(&[(0x9ba9_7c28, Some((8, 700_000))), (0xd363_fd09, None)]), shifted(&[(0x5308_7c29, None)])], [true, false]);
        // strb w8, [x7]; str w8, [sp, #8]; mov w8, #3 and str w8, [x7]; cmp w1, w8, uxtb; cmp w1, w8, lsl #24; tst w8, #0xff
        assert_eq!([&[0x3900_00e8][..], &[0xb900_0be8], &[0x5280_0068, 0xb900_00e8], &[0x6b28_003f], &[0x6b08_603f], &[0x7200_1d1f]].map(of), [false; 6]);
    }

    #[test]
    fn a_mov_is_no_logic_of_two_registers() {
        // eor w0, w0, w1; orr w8, w9, w10; ands w8, w9, w10; bic w8, w9, w10; mov w8, w9; mvn w8, w9; add w0, w0, w1; and w0, w0, #0xff
        assert_eq!([0x4a01_0000, 0x2a0a_0128, 0x6a0a_0128, 0x0a2a_0128, 0x2a09_03e8, 0x2a29_03e8, 0x0b01_0000, 0x1200_1c00].map(is_logic), [true, true, true, true, false, false, false, false]);
        // eor w0, w8, w9; ret, and in another register: eor w8, w8, w9; mov w0, w8; ret; and one that wasn't returned: eor w8, w8, w9; mov w0, #1; ret
        let of = |spec: &[(u32, Option<(u8, u64)>)]| is_returned(&win(spec), OPERANDS.len());
        let ret = (0xd65f_03c0, None);
        assert_eq!([&[(0x4a09_0100, Some((0, 821))), ret][..], &[(0x4a09_0108, Some((8, 821))), (0x2a08_03e0, Some((0, 821))), ret], &[(0x4a09_0108, Some((8, 821))), (0x5280_0020, Some((0, 1))), ret]].map(of), [true, true, false]);
    }

    #[test]
    fn a_shift_up_is_told_from_the_others_of_its_kind() {
        // lsl x8, x8, #12; lsl w0, w8, #12; lsr x8, x8, #12; and-like ubfx x0, x0, #32, #8; uxtb w0, w8; ubfiz x8, x8, #4, #8
        assert_eq!([0xd374_cd08, 0x5314_4d00, 0xd34c_fd08, 0xd360_9c00, 0x5300_1d00, 0xd37c_1d08].map(shifts_up), [true, true, false, false, false, false]);
    }

    #[test]
    fn a_register_that_was_saved_shows_no_type() {
        // ldr x19, [sp, #8] or ldr x8, [x6, #8] of a 5; mov w0, w19 or w8; sub w0, w0, #56; and w8, w0, #0xff
        let of = |load, from: u32| {
            let mut w = win(&[(load, Some((from as u8, 5))), (0x2a00_03e0 | from << 16, Some((0, 5))), (0x5100_e000, Some((0, 0xffff_ffcd))), (0x1200_1c08, Some((8, 205)))]);
            for step in &mut w { step.x[31] = 0xb000; }
            whole(&w, OPERANDS.len() + 2, false, (8, false))
        };
        assert_eq!((of(0xf940_07f3, 19), of(0xf940_04c8, 8)), (Operands::Below, Operands::Unknown));
    }

    #[test]
    fn a_number_in_optimised_code_is_whole_if_it_fits_in_the_bits_that_the_value_ends_in() {
        // add w8, w2, w2 of 3; add w8, w1, w2 of 70001 and 3, for a value that ends at bit 8, 16 and 24.
        let of = |word: u32, ends: u32| { let steps = win(&[(word, None)]); whole(&steps, steps.len() - 2, false, (ends, false)) };
        assert_eq!([of(0x0b02_0048, 8), of(0x0b02_0028, 8), of(0x0b02_0028, 16), of(0x0b02_0028, 24)], [Operands::Whole, Operands::Unknown, Operands::Unknown, Operands::Whole]);
    }

    #[test]
    fn what_a_short_type_leaves_below_0_or_above_4_bytes_is_no_number() {
        use Operands::{Below, Cut, Unknown, Whole};
        let of = |words: &[(u32, Option<(u8, u64)>)], ends: (u32, bool)| { let steps = win(words); [true, false].map(|plain| whole(&steps, steps.len() - 2, plain, ends)) };
        let known = |words: &[(u32, Option<(u8, u64)>)], bits: u32| { let steps = win(words); typed(&steps, steps.len() - 2, Some(bits), (16, false)) };
        let (less, times) = ((0x4b09_0108, Some((8, 4_294_927_306))), (0x1b09_7d08, Some((8, 3_600_000_000)))); // sub w8, w8, w9; mul w8, w8, w9
        let two = |loads: [u32; 2], a: u64, b: u64| [(loads[0], Some((8, a))), (loads[1], Some((9, b)))];
        let (halves, words, constants) = ([0x7940_00e8, 0x7940_08e9], [0xb940_00e8, 0xb940_04e9], [0x5280_0148, 0x5293_8809]); // ldrh w8, [x7]; ldrh w9, [x7, #4]; the same with ldr; mov w8, #10; mov w9, #40000
        let all = |loads, a, b, then: &[_]| of(&[&two(loads, a, b)[..], then].concat(), (16, false));
        assert_eq!(all(halves, 10, 40_000, &[less]), [Unknown, Below], "a u16, or an int of C");
        assert_eq!(known(&[&two(halves, 10, 40_000)[..], &[less]].concat(), 16), Cut, "known to be a u16");
        assert_eq!(all(constants, 10, 40_000, &[less]), [Unknown, Below], "nothing shows 4 bytes");
        assert_eq!(all(words, 10, 40_000, &[less]), [Unknown; 2], "a number of 4 bytes, or a u16 of one");
        assert_eq!(known(&[&two(words, 10, 40_000)[..], &[less]].concat(), 32), Whole, "known to have 4 bytes");
        // One sum further on: add w8, w8, #5. And with mvn w9, w9; add w8, w8, w9 for 10 - 40000 - 1.
        assert_eq!(all(halves, 10, 40_000, &[less, (0x1100_1508, Some((8, 4_294_927_311)))]), [Unknown, Below]);
        assert_eq!(all(halves, 10, 40_000, &[(0x2a29_03e9, Some((9, 4_294_927_295))), (0x0b09_0108, Some((8, 4_294_927_305)))]), [Unknown, Below]);
        assert_eq!(all(halves, 60_000, 60_000, &[times]), [Whole; 2], "all of the product");
        assert_eq!(all(halves, 60_000, 60_000, &[times, (0x1100_1508, Some((8, 3_600_000_005)))]), [Whole; 2], "and 5 more");
        let again = (0x1b09_7d08, Some((8, 216_000_000_000_000 & 0xffff_ffff)));
        assert_eq!(all(halves, 60_000, 60_000, &[times, again]), [Unknown; 2], "the 4 bytes don't hold it");
        assert_eq!(all(halves, 60_000, 60_000, &[times, again, (0x1100_0508, Some((8, (216_000_000_000_000 & 0xffff_ffff) + 1)))]), [Unknown; 2], "nor before the last sum"); // add w8, w8, #1
        // -50 and 10 as an i16, and 5 more: ldrh gives 65486, and 65501 is nobody's number.
        let turned = [&two(halves, 65_486, 10)[..], &[(0x0b09_0108, Some((8, 65_496))), (0x1100_1508, Some((8, 65_501)))]].concat();
        assert_eq!([of(&turned, (16, true)), of(&turned, (16, false))], [[Cut; 2], [Whole; 2]]);
        // lsr w8, w1, #16; sub w8, w8, #1: 65408 of (c >> 16) as u8 - 1.
        let shifted = [(0x5310_7c28, Some((8, 65_409))), (0x5100_0508, Some((8, 65_408)))];
        assert_eq!([of(&shifted, (8, false))[0], of(&shifted, (16, false))[0]], [Unknown, Whole]);
    }

    #[test]
    fn a_member_is_counted_up_in_its_place_by_a_number_that_begins_there() {
        // add w0, w2, #0x10, lsl #12, for the third byte and the second; add w0, w2, #448 and #449, for bits 6 to 8.
        let of = |word: u32, own: u64| { let steps = win(&[(word, Some((0, 0)))]); counts_in_place(&steps, steps.len() - 2, own) };
        assert_eq!([of(0x1140_4040, 0xff_0000), of(0x1140_4040, 0xff00), of(0x1107_0040, 0x1c0), of(0x1107_0440, 0x1c0)], [true, true, true, false]);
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
    fn a_quotient_needs_all_of_its_numbers_and_a_select_can_change_one() {
        // udiv w0, w1, w2; sdiv w0, w1, w2; udiv x0, x1, x2; umulh x0, x1, x2; smulh x0, x1, x2
        for w in [0x1ac2_0820, 0x1ac2_0c20, 0x9ac2_0820, 0x9bc2_7c20, 0x9b42_7c20] { assert!(needs_all(w) && !is_a_long_product(w), "{w:#x}"); }
        // umull x0, w1, w2; smull x0, w1, w2; smaddl x0, w1, w2, x3
        for w in [0x9ba2_7c20, 0x9b22_7c20, 0x9b22_0c20] { assert!(is_a_long_product(w) && !needs_all(w), "{w:#x}"); }
        // mul w0, w1, w2; madd x0, x1, x2, x3; lsl w0, w1, w2; add w0, w1, w2
        for w in [0x1b02_7c20, 0x9b02_0c20, 0x1ac2_2020, 0x0b02_0020] { assert!(!needs_all(w) && !is_a_long_product(w), "{w:#x}"); }
        // csinc w0, w1, w2, ne; csinv; csneg; and then csel, cset w0, eq, and add w0, w1, w2
        for w in [0x1a82_1420, 0x5a82_1020, 0x5a82_1420] { assert!(selects_changed(w), "{w:#x}"); }
        for w in [0x1a82_1020, 0x1a9f_17e0, 0x0b02_0020] { assert!(!selects_changed(w), "{w:#x}"); }
    }

    #[test]
    fn a_shift_in_front_of_a_multiplication_for_the_upper_half_is_a_divisions() {
        // lsr x8, x1, #3; umulh x8, x8, x9; and lsr x8, x8, #4 in the place of the umulh.
        let is = |next: u32, word: u64, by: u32| division_shift(&win(&[(0xd343_fc28, None), (next, None)]), &[2], 0, word, by).is_some();
        assert_eq!([is(0x9bc9_7d08, 70001, 3), is(0x9bc9_7d08, 3, 3), is(0x9bc9_7d08, 70001, 4), is(0xd344_fd08, 70001, 3)], [true, false, false, false]);
        // The dividend in a second register, x4, from which it is shifted: it is known by what it holds.
        assert!(division_shift(&win(&[(NOP, Some((4, 70001))), (0xd343_fc88, None), (0x9bc9_7d08, None)]), &[3], 0, 70001, 3).is_some());
    }

    #[test]
    fn a_number_that_a_shift_by_a_register_read_is_whole_and_a_signed_bitfields_word_is_not() {
        // asr w10, w8, w9 with 5 in w9; and asr w8, w8, #5, which takes the -2 of `int a:5, b:27` with 3 in `a` out of its word, -61.
        let is = |word: u32| { let w = win(&[(NOP, Some((9, 5))), (NOP, Some((8, 0xffff_ffc3))), (word, None)]); is_shifted_with_the_sign(&w, &[w.len() - 2], (0xffff_ffc3, 4), 5) };
        assert_eq!([is(0x1ac9_290a), is(0x1305_7d08)], [true, false]);
    }

    #[test]
    fn half_of_a_number_below_zero_has_zeros_above_its_sign() {
        // lsr x0, x8, #1 of -20 and of 20; asr x0, x8, #1; and lsr w0, w8, #8 of -196608, of which 2 bytes go on.
        let is = |word: u32, x: i64, left: u64, width: u32| { let w = win(&[(NOP, Some((8, x as u64))), (word, Some((0, left)))]); is_shifted_below_zero(&w, w.len() - 1, 0, width) };
        assert_eq!([is(0xd341_fd00, -20, 0x7fff_ffff_ffff_fff6, 32), is(0xd341_fd00, 20, 10, 32), is(0x9341_fd00, -20, -10i64 as u64, 32), is(0x5308_7d00, 0xfffd_0000, 0xff_fd00, 16)], [true, false, false, true]);
        // Of -20 less 2 to the 33rd the lower half is not all of what a shift with the sign leaves.
        assert!(!is(0xd341_fd00, -20 - (1 << 33), 0x7fff_fffe_ffff_fff6, 32));
    }

    #[test]
    fn a_quotient_of_a_number_below_zero_has_zeros_above_its_sign() {
        // x8 is what smulh left of -5000 / 1000. lsr x9, x8, #7, or asr; add x0, x9, x8, lsr #63, of which 4 bytes go on, or all 8.
        let x8 = (-5000 * 128 / 1000 - 1) as u64;
        let is = |shift: u32, by_7: u64, width: u32| { let w = win(&[(NOP, Some((8, x8))), (shift, Some((9, by_7))), (0x8b48_fd20, Some((0, by_7.wrapping_add(1))))]); is_shifted_below_zero(&w, w.len() - 1, 0, width) };
        assert_eq!([is(0xd347_fd09, x8 >> 7, 32), is(0xd347_fd09, x8 >> 7, 16), is(0xd347_fd09, x8 >> 7, 64), is(0x9347_fd09, (x8 as i64 >> 7) as u64, 32)], [true, true, false, false]);
        // lsr w0, w8, #16 of 2654435761, of which 2 bytes go on: they are all that the shift left, and there is no longer number.
        let is = |word: u32, x: u64, left: u64, width: u32| { let w = win(&[(NOP, Some((8, x))), (word, Some((0, left)))]); is_shifted_below_zero(&w, w.len() - 1, 0, width) };
        assert!(!is(0x5310_7d00, 2_654_435_761, 40_503, 16));
        // lsr x9, x8, #7; add x0, x9, x8, lsr #63 of a product of -640, shifted as a division does it. And of 640. With a 5 for the 1 it is still a number below 0, and with 2 to the 40th none.
        let divided = |x: i64, more: u64| { let q = (x as u64 >> 7).wrapping_add(more); let w = win(&[(NOP, Some((8, x as u64))), (0xd347_fd09, Some((9, x as u64 >> 7))), (0x8b48_fd20, Some((0, q)))]); is_shifted_below_zero(&w, w.len() - 1, 0, 32) };
        assert_eq!([divided(-640, 1), divided(640, 0), divided(-6400, 5), divided(-640, 1 << 40)], [true, false, true, false]);
        // The neighbour: the bit of a shift by one more is above the number. `explain`'s net is silent for what this function says yes to, and for this it is not.
        assert!(!divided(-640, 1u64.wrapping_sub(1 << 56)));
        // -500 / 1000 is 0, with the bit of the shift above it.
        assert!(divided(-65, 1));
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
