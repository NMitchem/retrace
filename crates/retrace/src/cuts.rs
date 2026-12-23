//! What became of a number, as the program had it, on its way to the bits of it that the chase follows.
//!
//! The chase follows the fewest bits it can argue for. An instruction that hands those on can still have made another number: a cast drops what was above them, and
//! `x - 4096` changes nothing else of 4148. So `walk` looks at each step that only handed the bits on, and compares the number in all of the register before it
//! with the one after it.

use crate::a64::{decode, effective_address, lane_move, writes_back, Insn, Reg};
use crate::bits::{low, needs};
use crate::explain::{computes_x, laid_out, Step};
use crate::slice::{adds_up, beside, by_the_code, destination, known_near, makes_constant, memory_effect, trace_bits, turns_round, width_of, word_in, Beside, Bits, Effect, End, Live, Trace, WordIn};

/// How the bits beside a number, above it or below it, came to be in its register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// With it, by one instruction: they were one number.
    One,
    /// Apart from it: they were another number, or can have been, in a constant of the code's.
    Apart,
    /// Read from memory with it, by the load at this step. How that was written says more.
    Loaded(usize),
    /// By a sum in 8 bytes of the word that this load read at `addr`, which left what is above as it was there. They were one number if they were written as one.
    Counted { load: usize, addr: u64 },
    Unknown,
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
}

/// A step that made another number: the number that it was before is the lowest `size` bytes of `reg`, `word`, just before step `from`. A cut kept `kept` bits from bit
/// `first` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Met { pub at: At, pub from: usize, pub reg: u8, pub word: u64, pub size: u64, pub first: u32, pub kept: u32, pub did: Did }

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

/// Whether the word puts bits in the place of others and leaves the rest of its register: `bfm`, `movk`.
fn puts_in(w: u32) -> bool { matches!(w & 0x7f80_0000, 0x3300_0000 | 0x7280_0000) }

/// How the bits `others` of `reg`, just before step `at`, came to be there with the bits `own` of a number, all below them or all above.
pub fn made(steps: &[Step], at: usize, reg: u8, own: u64, others: u64) -> How {
    let (lower, upper) = if others < own { (others, own) } else { (own, others) };
    let over = trace_bits(steps, at, reg, upper);
    // A step that computed what is above of nothing below it computed a member of a struct.
    if over.trail.iter().any(|i| over.aside.contains(i) && !over.kept.contains(i) && !makes_constant(steps, *i)) { return How::Apart; }
    let is = beside(steps, at, reg, own, others);
    if is == Beside::Another { return How::Apart; }
    let below = trace_bits(steps, at, reg, lower);
    // A product by 0x1010101 only puts a byte in four places: each of them is that byte, and the word is no number.
    let puts_copies = |i: usize| {
        let of = needs(steps[i].word, steps[i].nzcv, &steps[i].x, !0, &mut |r| known_near(steps, i, r));
        of.is_some_and(|of| of.reads.len() > 1 && of.reads.iter().all(|r| r.moved.is_some() && r.reg == of.reads[0].reg) && of.reads.iter().any(|r| r.moved != of.reads[0].moved))
    };
    if below.trail.first().is_some_and(|&i| over.trail.first() == Some(&i) && puts_copies(i)) { return How::Apart; }
    // Zeros below it, which a mask or a shift made of a number: they are of what that step made. A number that a step only put up there was asked about above.
    if others < own && is == Beside::Unknown && steps[at].x[usize::from(reg)] & lower == 0 && below.end == End::Done && by_the_code(&below) {
        let by = below.trail.first().copied().filter(|i| over.trail.contains(i) || over.kept.contains(i) || over.stays.contains(i));
        let of = by.and_then(|i| Some((i, needs(steps[i].word, steps[i].nzcv, &steps[i].x, over.parts.get(&i).copied().unwrap_or(own), &mut |r| known_near(steps, i, r))?)));
        if let Some((i, [read])) = of.as_ref().map(|(i, of)| (*i, of.reads.as_slice())) {
            return match read.moved {
                // A mask left the rest where it was: whether that was one with what the mask cleared.
                Some(0) => match made(steps, i, read.reg, read.bits, low(read.bits.trailing_zeros())) {
                    How::Loaded(load) => trace_bits(steps, i, read.reg, read.bits).inputs.first().map_or(How::Unknown, |input| How::Counted { load, addr: input.addr }),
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
    // All of what is above went through it, and not only the rest of the number.
    let all_of = |i: usize| destination(steps[i].word).is_some_and(|rd| {
        let there = trace_bits(steps, i + 1, rd, over.parts.get(&i).copied().unwrap_or(upper));
        over.inputs.iter().all(|a| there.inputs.iter().any(|b| (a.at, a.addr) == (b.at, b.addr))) && over.trail.iter().all(|j| *j >= i || there.trail.contains(j))
    });
    let by_one = of_below.first().filter(|&&i| of_over.first() == Some(&i) && adds_up(steps[i].word) && all_of(i));
    if let (Beside::Same | Beside::Read, Some(&i)) = (is, by_one) {
        return match over.inputs.as_slice() {
            _ if !as_it_was(i) => How::One,
            // In 4 bytes the compiler counts up a shorter number too, whatever lies above it. What lies below a number can carry into it.
            _ if steps[i].word >> 31 == 0 => if others < own { How::One } else { How::Unknown },
            [read] => How::Counted { load: read.at, addr: read.addr },
            _ => How::One,
        };
    }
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

/// The step that made the lowest `of` bits of `reg`, just before step `at`, where one computed them last.
pub fn maker(steps: &[Step], at: usize, reg: u8, of: u32) -> Option<usize> {
    let t = trace_bits(steps, at, reg, low(of));
    t.trail.iter().copied().find(|i| !t.kept.contains(i))
}

/// The same of all that lies beside the `width` bits from bit `first` of the lowest `of` bits of `reg`, below them and above them. And how many of the lowest bits are the
/// number's, where another lies above it or can.
fn both(steps: &[Step], at: usize, reg: u8, (first, width): (u32, u32), of: u32) -> (How, u32) {
    let own = low(width) << first;
    // Turned round, the word is no number: the part is at its other end before that.
    let t = trace_bits(steps, at, reg, low(of));
    if t.trail.iter().chain(&t.kept).any(|&i| turns_round(steps[i].word)) { return (How::Unknown, of); }
    let below = made(steps, at, reg, own, low(first));
    if first + width >= of { return (below, of); }
    let zeros = steps[at].x[usize::from(reg)] & low(of) & !low(first + width) == 0;
    match (below, made(steps, at, reg, own, low(of) & !low(first + width))) {
        (below, above) if below == above || matches!((below, above), (How::Counted { .. }, How::One)) => (below, of),
        (How::One | How::Counted { .. }, above) if above == How::Apart || zeros => (below, first + width),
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
    // The number that some bits were taken out of from bit `first` up, the lowest `of` of `reg`.
    let taken = |how, at, i, reg, first, width, word: u64, of: u32| {
        let size = u64::from(of.div_ceil(8)).next_power_of_two();
        let word = word & low(of);
        Some(Met { at, from: i, reg, word, size, first, kept: if word >> first == v { of - first } else { width }, did: Did::Cut(how) })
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
                        // What a load of fewer bytes left out, and then what the store did.
                        if first == 0 {
                            for (at, word, of) in [(read.map_or(At::LaterLoad, |(i, _)| At::Step(i)), all & low(stored), stored), (At::Step(i), all, 64)] {
                                let whole = match (read, from) { (Some((_, bits)), _) => bits >= stored, (None, From::Memory { narrow, .. }) => !narrow, _ => false };
                                if same(v, width, word, of) || of == stored && whole { continue; }
                                let kept = if most > width { most.min(stored) } else { width };
                                match made(steps, i, reg, low(width), low(of) & !low(width)) {
                                    How::Apart => {}
                                    how => return (Some(Met { at, from: i, reg, word, size: u64::from(of) / 8, first: 0, kept, did: Did::Cut(how) }), loaded),
                                }
                                most = width;
                            }
                        } else {
                            most = width;
                            if !matches!(below, Below::Apart) {
                                // A step after the load took them out, or the load read no more.
                                let at = match below { Below::Dropped(at) => at, _ => read.map_or(At::LaterLoad, |(i, _)| At::Step(i)) };
                                let word = all & low(stored);
                                below = match both(steps, i, reg, (first, width), stored) {
                                    (how @ (How::One | How::Counted { .. }), of) => return (taken(how, at, i, reg, first, width, word, of), loaded),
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
                            // Of a longer number the load left the lower part, and the zeros above it.
                            if first == 0 && width > 8 * b as u32 && result & !low(8 * b as u32) == 0 { width = 8 * b as u32; }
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
                                match made(steps, i, rm, low(width), !low(width)) {
                                    How::Apart => {}
                                    how => return (Some(Met { at: At::Step(i), from: i, reg: rm, word, size: 8, first: 0, kept: if most > width { 32 } else { width }, did: Did::Cut(how) }), None),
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
                        if divides(w) && first == 0 && by.is_power_of_two() && by > 1 && dividend != 31 && same(v, width, result, of_step) && maker(steps, i, dividend, of_step).is_some() {
                            return (Some(Met { at: At::Step(i), from: i, reg: dividend, word: had(dividend) & low(of_step), size: u64::from(of_step) / 8, first: 0, kept: 0, did: Did::Changed }), None);
                        }
                        let mut known = |r| known_near(steps, i, r);
                        let Some(of) = needs(w, step.nzcv, &step.x, low(width) << first, &mut known) else { return (None, None) };
                        let (Some(up), Some(read)) = (of.handed(low(width) << first), of.reads.first()) else { return (None, None) };
                        let (word, at, wide) = (had(read.reg) & low(of_step), read.bits.trailing_zeros(), read.bits.count_ones());
                        if at as i32 + up != first as i32 { return (None, None); }
                        // What is above the number, in the register that was read and in the result.
                        let (was, is) = ((word >> at).checked_shr(wide).unwrap_or(0), (result >> first).checked_shr(wide).unwrap_or(0));
                        let nothing = same(v, wide, word >> at, of_step - at);
                        if at == 0 && !nothing && is != was {
                            // An instruction that has none of it in its result, but its own zeros or another register's bits, kept the lowest bits. They can be more than
                            // those that hold the number.
                            let mut dropped = |kept: u32| {
                                let above = low(of_step) & !low(first + kept);
                                above == 0 || needs(w, step.nzcv, &step.x, above, &mut known).is_some_and(|of| of.regs.iter().all(|&(r, bits)| r != read.reg || bits & !low(kept) == 0))
                            };
                            let mut more = wide..if first == 0 { (most + 1).min(of_step) } else { wide + 1 };
                            let kept = more.find(|&kept| same(v, wide, result >> first, kept) && dropped(kept)).or((of.packed && puts_in(w)).then_some(wide));
                            if let Some(kept) = kept {
                                match made(steps, i, read.reg, low(kept), low(of_step) & !low(kept)) {
                                    How::Apart => most = wide,
                                    how => return (Some(Met { at: At::Step(i), from: i, reg: read.reg, word, size: u64::from(of_step) / 8, first: 0, kept, did: Did::Cut(how) }), None),
                                }
                            } else if first == 0 && most > wide && same(v, wide, result, most) {
                                return (Some(Met { at: At::Step(i), from: i, reg: read.reg, word: word & low(most), size: u64::from(most.min(of_step).div_ceil(8).next_power_of_two()), first: 0, kept: 0, did: Did::Changed }), None);
                            } else { most = wide; }
                        } else if !same(v, wide, result >> first, most.min(64 - first)) { most = wide; }
                        if at == 0 { below = Below::None; }
                        // What was below them is not there any more, or is another number there.
                        else if !matches!(below, Below::Apart) && (at != first || (word ^ result) & low(at) != 0) {
                            let at_step = match below { Below::Dropped(at) => at, _ => At::Step(i) };
                            below = match both(steps, i, read.reg, (at, wide), of_step) {
                                (how @ (How::One | How::Counted { .. }), of) => return (taken(how, at_step, i, read.reg, at, wide, word, of), None),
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
        assert_eq!(made(&[&[(0xb940_10c8, Some((8, 0x0b04_07e9)))], &added[..]].concat(), 9, 0xffff, 0xffff_0000), How::Apart);
        // A member of a bitfield that the code sets in its place, and the word shifted down to it: ldr w8, [x6, #16]; and w8, w8, #0xfffff00f; mov w9, #0x50; orr w8, w8, w9; lsr w9, w8, #4
        assert_eq!(made(&[(0xb940_10c8, Some((8, 0x2_a330))), (0x1214_5d08, Some((8, 0x2_a000))), (0x5280_0a09, Some((9, 0x50))), (0x2a09_0108, Some((8, 0x2_a050))), (0x5304_7d09, Some((9, 0x2a05)))], 9, 0xff, 0xff00), How::Apart);
        // A word of which an instruction changed the lowest bits alone is one number, or two: orr w9, w8, #1; with ldr x8, [x6, #16], add x9, x8, #1; and add w9, w8, #1
        assert_eq!(made(&[(0xb940_10c8, Some((8, 0x0b04_07ea))), (0x3200_0109, Some((9, 0x0b04_07eb)))], 9, 0xffff, 0xffff_0000), How::Unknown);
        assert_eq!(made(&[(0xf940_08c8, Some((8, 5 << 32 | 7))), (0x9100_0509, Some((9, 5 << 32 | 8)))], 9, 0xffff_ffff, 0xffff_ffff_0000_0000), How::Counted { load: 2, addr: 0x9010 });
        assert_eq!(made(&[(0xb940_10c8, Some((8, 0x0b04_07ea))), (0x1100_0509, Some((9, 0x0b04_07eb)))], 9, 0xffff, 0xffff_0000), How::Unknown);
        // A product of two words, mul w8, w1, w2, with zeros in the upper half of the register: of what the register had above a byte, and of the word alone.
        for upper in [!0xff, 0xffff_ff00] { assert_eq!(made(&[(0x1b02_7c28, Some((8, 210_003)))], 8, 0xff, upper), How::One, "{upper:#x}"); }
        // Of the operands loaded as a pair, ldp w1, w2, [x6]
        for upper in [!0xff, 0xffff_ff00] { assert_eq!(made(&[(0x2940_08c1, Some((1, 700))), (0x1b02_7c28, Some((8, 2100)))], 8, 0xff, upper), How::One, "a pair, {upper:#x}"); }
        // Asked of the bits below, a sum of 4 bytes is one number: it can carry into those above. ldrh w8, [x6, #16]; add w9, w8, #1: 10, of which the bits from bit 2 on are 2
        assert_eq!(made(&[(0x7940_20c8, Some((8, 9))), (0x1100_0509, Some((9, 10)))], 9, 0xfffc, 3), How::One);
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
        assert_eq!(made(&[(0xf940_08c8, Some((8, 5 << 32 | 0xffff_ffff))), (0x9100_0509, Some((9, 6 << 32)))], 9, 0xffff_ffff, 0xffff_ffff_0000_0000), How::One);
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

    #[test]
    fn a_step_that_takes_the_upper_bits_cut_the_number_by_how_that_was_made() {
        let taken = |w: &[Step], from, v, first, width| super::walk(w, w.len() - 1, from, v, Bits { first, width }, width).0.map(|m| (m.at, m.word, m.first, m.kept, m.did));
        // lsr x9, x8, #8 of a product, of two sums side by side with #32, and of a word that was read
        let (one, two) = (Some((At::Step(3), 210_003, 8, 56, Did::Cut(How::One))), 5 << 32 | 223_695);
        assert_eq!(taken(&after(How::One, 210_003, &[(0xd348_fd09, Some((9, 820)))]), From::Register(9), 820, 0, 16), one);
        assert_eq!(taken(&after(How::Apart, two, &[(0xd360_fd09, Some((9, 5)))]), From::Register(9), 5, 0, 8), None, "a second member");
        assert_eq!(taken(&after(How::Loaded(2), two, &[(0xd360_fd09, Some((9, 5)))]), From::Register(9), 5, 0, 8), None, "nothing says yet");
        // Zeros below it that a mask left, and x8, x8, #0xffffffffffff0000; lsr x9, x8, #16, are of the number that the mask made, where what it was given was one.
        let masked = |how, word: u64, and: u32, zeros: u32, lsr: u32| after(how, word, &[(and, Some((8, word >> zeros << zeros))), (lsr, Some((9, word >> zeros)))]);
        assert_eq!(taken(&masked(How::One, 332_340, 0x9270_bd08, 16, 0xd350_fd09), From::Register(9), 5, 0, 8), Some((At::Step(4), 327_680, 16, 48, Did::Cut(How::One))));
        assert_eq!(taken(&masked(How::Apart, two, 0x9260_7d08, 32, 0xd360_fd09), From::Register(9), 5, 0, 8), None, "a second member");
        // A number that was read and counted up before the mask was one if it was written as one: ldr x8, [x6, #16]; add x8, x8, #1; and ...
        let counted = after(How::Loaded(2), 332_339, &[(0x9100_0508, Some((8, 332_340))), (0x9270_bd08, Some((8, 327_680))), (0xd350_fd09, Some((9, 5)))]);
        assert_eq!(taken(&counted, From::Register(9), 5, 0, 8), Some((At::Step(5), 327_680, 16, 48, Did::Cut(How::Counted { load: 2, addr: 0x9010 }))));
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
