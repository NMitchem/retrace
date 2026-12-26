//! A sentence of `explain` names a step of the recording, and says what that step had and what it made of it. Right before one is printed it is held against that
//! step here. One that the step does not bear out is not printed, and the chase does not go on with what it named: the ways that lead to a sentence are many, and
//! a trace that followed the right bits can still have it name the wrong step.
//!
//! Numbers are compared in the width of the bits that are followed and without a sign: -86 is 0xaa in a byte and 0xffffffaa in a word. `None` is said of a step that
//! has no general register to look in, as one that computes in a SIMD&FP register: nothing is known of it here, and the sentence stands. That a number was written as text
//! or parsed from it is only asked of the digits, and the word of a part that no step is known to have taken out only of its bits.

use crate::a64::{decode, Insn, Reg};
use crate::bits::low;
use crate::explain::Step;
use crate::cuts;
use crate::slice::{own_number, read_into, result, sources, trace_bits, width_of, Input, Trace};

/// A number, as its lowest `width` bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Number { word: u64, width: u32 }

impl Number {
    pub fn new(word: u64, width: u32) -> Number { let width = width.clamp(1, 64); Number { word: word & low(width), width } }

    /// So many of its bits, from `first` on.
    fn part(self, first: u32, width: u32) -> Number { Number::new(self.word.checked_shr(first).unwrap_or(0), width) }

    /// Whether the bits from `first` on of `reg` are it.
    fn is_at(self, reg: u64, first: u32) -> bool { first + self.width <= 64 && reg >> first & low(self.width) == self.word }

    /// Whether some bits of `reg` side by side are it.
    fn lies_in(self, reg: u64) -> bool { (0..=64 - self.width).any(|first| self.is_at(reg, first)) }

    /// Whether `left` is it and no more: with zeros above it, or copies of its last bit in 4 bytes or in 8.
    pub(crate) fn is_alone(self, left: u64) -> bool {
        let below = self.word >> (self.width - 1) & 1 == 1;
        left == self.word || below && [32, 64].iter().any(|&of| self.width < of && left == (self.word | !low(self.width)) & low(of))
    }

    /// Whether `left` is it in more bits, of which `part` are followed: with zeros above it, or, of a number that is known to be below 0, with copies of its sign. A division asks for all
    /// 8 bytes of a number of which 4 go on.
    fn is_all_of(self, left: u64, part: u64, below: bool) -> bool {
        let above = part & !low(self.width);
        let sign = below && self.word >> (self.width - 1) & 1 == 1;
        above != 0 && part & low(self.width) != 0 && self.is_at(left, 0) && left & above == if sign { above } else { 0 }
    }

    /// Whether the number of fewer bits that lies at `first` in `reg`, with nothing above it, was made longer with its sign to be it. The bits `part` of the register are
    /// all that is of it.
    fn is_longer(self, reg: u64, first: u32, part: u64) -> bool {
        [8, 16, 32].into_iter().filter(|&n| n < self.width && part >> first <= low(n)).any(|n| {
            let short = reg >> first & low(self.width.min(64 - first));
            short <= low(n) && short >> (n - 1) & 1 == 1 && self.word == (short | !low(n)) & low(self.width)
        })
    }
}

/// Whether step `i` made `n`: what it left in its register is that, in the bits `part` of it that are followed, wherever those are.
pub fn made(steps: &[Step], i: usize, n: Number, part: Option<u64>) -> Option<bool> {
    let left = result(steps, i)?;
    let Some(part) = part.filter(|part| *part != 0) else { return Some(n.lies_in(left) || n.is_longer(left, 0, left)) };
    // The lowest bits of a number can be ones that nothing asked for: they are 0 by the code.
    // The upper half of a register has room for 4 bytes of a number that a later step reads in 8: 7 of 0x7000000c9.
    let fits = |first: u32| Number::new(n.word, if n.word <= low(64 - first) { n.width.min(64 - first) } else { n.width });
    // An insert cuts it out of a longer one and puts it in its member in one: what lies above it there is of other members. A shift by itself does not cut what goes on above its bits.
    let put_in = cuts::inserts(steps[i].word) && lies_beside(left, n, part);
    Some(put_in || n.is_all_of(left, part, false) && is_new(steps, i, n) || (0..=part.trailing_zeros()).filter(|&first| part >> first <= low(n.width)).any(|first| fits(first).is_at(left, first) || n.is_longer(left, first, part)))
}

/// Whether step `i` made `n`, which is known to be below 0, in more bits than it has: -12 of 8 bytes, of which 4 go on.
pub fn made_below(steps: &[Step], i: usize, n: Number, part: Option<u64>) -> bool { result(steps, i).zip(part).is_some_and(|(left, part)| n.is_all_of(left, part, true) && is_new(steps, i, n)) }

/// Whether a register that step `i` read had `n` and nothing above it: a mask that found 4485 so took nothing out of it.
pub fn had_alone(steps: &[Step], i: usize, n: Number) -> bool {
    let step = &steps[i];
    // sxtb and sxth of what has the sign above it already
    let signed = matches!(step.word & 0x7fbf_fc00, 0x1300_1c00 | 0x1300_3c00) && result(steps, i).is_some_and(|left| (left ^ step.x[(step.word >> 5 & 31) as usize]) & low(32) == 0);
    // A mask, a shift or an extension of 4 bytes doesn't see what lies above them. One that keeps all 32 bits is `n as u32`.
    let seen = if width_of(step.word) == 4 && crate::bits::taken(step.word, step.nzcv, &step.x).is_some_and(|run| run.len < 32) { low(32) } else { u64::MAX };
    signed || sources(step.word, step.nzcv).is_some_and(|of| of.iter().any(|&r| r != 31 && step.x[usize::from(r)] & seen == n.word))
}

/// The same of `n` with copies of its sign above it, up to 4 bytes, where step `i` stored it: `n as i8` of the -5 that an `i32` has. Only where the value is known to have a sign: 251 is a part of 4294967291.
pub fn had_signed(steps: &[Step], i: usize, n: Number) -> bool {
    let all = if n.width < 32 && n.word >> (n.width - 1) & 1 == 1 { n.word | low(32) & !low(n.width) } else { n.word };
    matches!(decode(steps[i].word), Insn::Store { ref regs, .. } if matches!(regs[..], [(Reg::X(r), _)] if r != 31 && steps[i].x[usize::from(r)] & low(32) == all))
}

/// Whether none of the registers that step `i` read had `n` as its lowest bits, where the step can have left it as it was: 12 less 0, or the 1 above a 12 that was counted down. What is
/// taken away is none of those, nor what is divided by or the places of a shift: 24 less 12 made a 12.
pub fn is_new(steps: &[Step], i: usize, n: Number) -> bool {
    let (step, word) = (&steps[i], steps[i].word);
    let read = low(8 * width_of(word) as u32);
    let (rn, ra) = ((word >> 5 & 31) as u8, (word >> 10 & 31) as u8);
    let only = match word >> 24 & 0x1f {
        0b01011 if word >> 30 & 1 == 1 => Some(rn),
        0b11011 if word >> 15 & 1 == 1 && ra != 31 => Some(ra),
        0b11010 if word >> 21 & 7 == 0b110 => Some(rn),
        _ => None,
    };
    sources(word, step.nzcv).is_some_and(|of| of.iter().filter(|&&r| only.is_none_or(|only| only == r)).all(|&r| r == 31 || !n.is_at(step.x[usize::from(r)] & read, 0)))
}

/// Whether the bits `part` of `left` are `n`, whatever lies above them.
fn lies_beside(left: u64, n: Number, part: u64) -> bool { Number::new((left & part) >> part.trailing_zeros(), n.width) == n }

/// Whether step `i` left `n` in the bits `part` of its register, which are not the lowest and can have others above them: a member of a word that was made there. Where the number
/// had more bits than those, it did not (`slice::was_longer`).
pub fn made_member(steps: &[Step], i: usize, n: Number, part: Option<u64>) -> bool {
    result(steps, i).zip(part.filter(|part| *part != 0 && part & 1 == 0)).is_some_and(|(left, part)| lies_beside(left, n, part))
}

/// Whether step `i` had `n` in one of the registers that it read, or in itself.
pub fn had(steps: &[Step], i: usize, n: Number) -> Option<bool> {
    let step = steps.get(i)?;
    let n = Number::new(n.word, n.width.min(8 * width_of(step.word) as u32));
    let read = sources(step.word, step.nzcv)?;
    Some(read.iter().any(|&r| r != 31 && n.lies_in(step.x[usize::from(r)])) || own_number(step.word).is_some_and(|own| n.lies_in(own)))
}

/// Whether a step before `i` that `t` found made `n` or loaded it, by itself in its register.
fn put_there(steps: &[Step], i: usize, t: &Trace, n: Number) -> bool {
    let left = |j: usize| loaded(steps, j).or_else(|| Some(vec![result(steps, j)?])).unwrap_or_default();
    let mut from = t.trail.iter().chain(&t.kept).copied().chain(t.inputs.iter().map(|input| input.at));
    from.any(|j| j < i && left(j).into_iter().any(|left| n.is_alone(left)))
}

/// What the load at step `i` put in the registers that it filled, which are not the one that it updates with its address. `None` where one of them is no general register, and of
/// any other step.
fn loaded(steps: &[Step], i: usize) -> Option<Vec<u64>> {
    let Insn::Load { regs, .. } = decode(steps.get(i)?.word) else { return None };
    let after = steps.get(i + 1)?;
    regs.iter().map(|(r, _)| match r { Reg::X(31) => Some(0), Reg::X(r) => Some(after.x[usize::from(*r)]), Reg::V(_) => None }).collect()
}

/// Whether the load of `input` put `n` where those bits belong in its register. `None` where no one general register has all of them, as of a number that was read byte by byte.
pub fn read(steps: &[Step], input: &Input, n: Number) -> Option<bool> {
    let (reg, lo) = read_into(steps.get(input.at)?, input.addr, input.size)?;
    Some(n.is_at(steps.get(input.at + 1)?.x[usize::from(reg)], 8 * lo as u32 + input.cut.map_or(0, |cut| cut.first)))
}

/// Whether step `i` left another number than `n`, or gave it another sign: a mask leaves 205 of -51, which has the same bits.
pub fn changed(steps: &[Step], i: usize, n: Number) -> Option<bool> {
    let step = steps.get(i)?;
    let width = 8 * width_of(step.word) as u32;
    let left = result(steps, i)? & low(width);
    let signed = || sources(step.word, step.nzcv).unwrap_or_default().into_iter().filter(|r| *r != 31).map(|r| step.x[usize::from(r)] & low(width)).any(|x| x != left && n.is_alone(x));
    Some(left != Number::new(n.word, n.width.min(width)).word || signed())
}

/// Whether `n` was at step `at`, which made it or loaded it: in the register that it wrote, or in the instruction.
pub fn gave(steps: &[Step], at: usize, n: Number) -> Option<bool> {
    let word = steps.get(at)?.word;
    if matches!(decode(word), Insn::Load { .. }) { return loaded(steps, at).map(|of| of.into_iter().any(|left| n.lies_in(left))); }
    let left = result(steps, at)?;
    // A constant of 8 bytes that a step made in 4 has no more than those.
    let short = Number::new(n.word, n.width.min(8 * width_of(word) as u32));
    let own = || own_number(word).is_some_and(|own| short.lies_in(own));
    Some(n.lies_in(left) || short.lies_in(left) || own() || had(steps, at, n) == Some(true))
}

/// Whether the bits of `word` from bit `first` on are `n`, which is less than all of it.
pub fn part_of(n: Number, word: Number, first: u32) -> bool { first + n.width <= word.width && word.part(first, n.width) == n }

/// Whether `word` lies above other bits in `reg`, just before step `i`, and a step before that made it or loaded it by itself. What of it goes beyond the register, or
/// beyond the 1, 2 or 4 bytes of a member that has another one above it, was left out when it was put there, as the upper half of -720 is where that is a member of two bytes: its lowest
/// `least` bits have to be there, or all that are not 0.
fn lies_there(steps: &[Step], i: usize, reg: u8, word: Number, least: u32) -> bool {
    let (x, of) = (steps[i].x[usize::from(reg)], 8 * width_of(steps[i].word) as u32);
    let room = |first: u32| word.width.min(of - first);
    let fits = |first: u32| [64, 32, 16, 8].into_iter().filter(move |&n| n == 64 || n < room(first)).map(move |n| (first, Number::new(word.word, room(first).min(n))));
    let places = (1..of).map(|first| fits(first).filter(|(first, n)| n.word != 0 && (n.width >= least || n.word == word.word) && n.is_at(x, *first)).collect::<Vec<_>>()).filter(|at| !at.is_empty());
    places.take(PLACES_MAX).flatten().any(|(first, n)| put_there(steps, i, &trace_bits(steps, i, reg, low(n.width) << first), word))
}

/// Those bits of `word` that go with `n`, which is from its bit `first` on: the ones below it, or those above it up to the lowest 1. A member of two bytes has no more of a number that
/// fits them.
fn with(word: Number, n: Number, first: u32) -> Number {
    let member = [8, 16, 32].into_iter().find(|&of| of > first && word.word <= low(of)).unwrap_or(word.width);
    let above = if first == 0 { word.word.checked_shr(n.width).filter(|above| *above != 0).map_or(1, |above| above.trailing_zeros() + 1) } else { 0 };
    Number::new(word.word, (first + n.width + above).min(word.width).min(member))
}

/// The registers that step `i` read.
fn had_in(steps: &[Step], i: usize) -> Vec<u64> { sources(steps[i].word, steps[i].nzcv).unwrap_or_default().into_iter().filter(|&r| r != 31).map(|r| steps[i].x[usize::from(r)]).collect() }

/// Whether step `i` left more of `word` than its lowest bits `n`, at any place, as `lsl x8, x9, #32` and `lsr x19, x8, #32` do of the upper of two numbers.
pub fn left_whole(steps: &[Step], i: usize, word: Number, n: Number) -> bool {
    let of = with(word, n, 0);
    of.width > n.width && result(steps, i).is_some_and(|left| (0..=64 - of.width).any(|at| of.is_at(left, at)))
}

/// Whether step `i` left all of `word`, at any place.
pub fn left_all(steps: &[Step], i: usize, word: Number) -> bool { result(steps, i).is_some_and(|left| word.lies_in(left)) }

/// Whether step `i` left `word` in the place where it had read it, so that it took `n`, which is from its bit `first` on, out of nothing.
pub fn left_there(steps: &[Step], i: usize, word: Number, n: Number, first: u32) -> bool {
    let of = with(word, n, first);
    result(steps, i).is_some_and(|left| (0..=64 - of.width).any(|at| of.is_at(left, at) && had_in(steps, i).into_iter().any(|x| of.is_at(x, at))))
}

/// Whether step `i` had `word` and left `n` of it alone, or with what lies above the word: `ubfx x0, x0, #24, #24` of a member of two bytes from bit 16 on.
pub fn took(steps: &[Step], i: usize, word: Number, n: Number, first: u32) -> bool {
    let of = with(word, n, first);
    let n = Number::new(n.word, n.width.min(of.width - first));
    result(steps, i).is_some_and(|left| n.is_at(left, 0) && !of.is_at(left, 0)) && had_in(steps, i).into_iter().any(|x| of.lies_in(x))
}

/// How many places of a small number in a register are looked at.
const PLACES_MAX: usize = 8;

/// Whether step `i` had all of `word` in a register that it read, or loaded all of it, or `n` of it, which is from its bit `first` on: what is then of the memory was asked where
/// the word was found. Another number can lie above it there or below it. One that goes on above its own bits is another number than `word`: 25650 is none where a colour of
/// 13132850 is. A line that takes some bits out in two steps, `w >> 4 & 0xff`, had it before the first of them.
pub fn had_whole(steps: &[Step], i: usize, word: Number, n: Number, first: u32) -> Option<bool> {
    let step = steps.get(i)?;
    let lowest = |r: u8| step.x[usize::from(r)] & low(word.width) == word.word && cuts::is_all(steps, i, r, word.width) != Some(false);
    let is = |r: u8| r != 31 && (lowest(r) || lies_there(steps, i, r, word, first + n.width) || had_more(steps, i, r, word, n, first));
    match decode(step.word) {
        Insn::Load { .. } => loaded(steps, i).map(|of| of.into_iter().any(|left| n.lies_in(left))),
        Insn::Store { regs, .. } => Some(regs.iter().any(|(r, _)| match r { Reg::X(r) => is(*r), Reg::V(_) => true })),
        Insn::Mov { rm: Reg::X(r), .. } => Some(is(r)),
        Insn::Mov { .. } => None,
        _ => Some(sources(step.word, step.nzcv)?.into_iter().any(is)),
    }
}

/// Whether `reg` had more bits of `word` than `n`, just before step `i`, of which an earlier step had all when it took them out. Where it had `n` alone, that step was the one that made it.
fn had_more(steps: &[Step], i: usize, reg: u8, word: Number, n: Number, first: u32) -> bool {
    let x = steps[i].x[usize::from(reg)];
    let more = |lo: u32| {
        let least = first - lo;
        // How many bits of the word are there: all that it has from there on, or a byte of it or two.
        let have = [word.width.saturating_sub(least), 32, 16, 8].into_iter().find(|&have| have < word.width && have >= lo + n.width && word.part(least, have).is_at(x, 0))?;
        let part = word.part(least, have);
        let t = trace_bits(steps, i, reg, low(have));
        let by = t.trail.iter().copied().chain(t.inputs.iter().map(|input| input.at)).filter(|&by| by < i).max()?;
        (part.word != n.word << lo && had_whole(steps, by, word, part, least) == Some(true)).then_some(())
    };
    n.word != 0 && (0..=first.min(63)).any(|lo| n.is_at(x, lo) && more(lo).is_some())
}

/// Whether the number that `shown` starts with is `n`. `None` for a character and a float.
pub fn shows(shown: &str, n: Number) -> Option<bool> {
    let number = shown.split(" (").next()?;
    let (below, digits) = number.strip_prefix('-').map_or((false, number), |digits| (true, digits));
    let abs: u64 = Some(digits).filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))?.parse().ok()?;
    let whole = if below { abs.wrapping_neg() } else { abs };
    // What was cut off above it is no part of what is shown.
    Some(whole & low(n.width) == n.word && (below || abs <= low(n.width)))
}

/// Whether a sentence stands: `held` is what was found of it. One that does not has a fault in what led to it, and the tests ask for those by `RETRACE_DEBUG_SENTENCES`, in a
/// build of retrace for tests: each is said on stderr then, by the words that `what` gives.
pub fn stands(held: Option<bool>, what: impl FnOnce() -> String) -> bool {
    // What was found with no more steps to go back is no answer.
    if crate::slice::gone_back() { return false; }
    let stands = held != Some(false);
    #[cfg(debug_assertions)]
    if !stands && std::env::var_os("RETRACE_DEBUG_SENTENCES").is_some() { eprintln!("retrace: a sentence that its step does not bear out: {}", what()); }
    #[cfg(not(debug_assertions))]
    let _ = what;
    stands
}

/// Whether the tests ask which sentences do not stand, which only a build of retrace for tests says.
pub fn asked_for() -> bool { cfg!(debug_assertions) && std::env::var_os("RETRACE_DEBUG_SENTENCES").is_some() }

/// Say on stderr that a sentence names more of a word than went on, and that nothing says that the word was one number. The sentence is out by then.
pub fn names_more(said: &str) { eprintln!("retrace: a sentence that names more than went on: {said}"); }

/// Say on stderr that the step of a sentence left more than the value that it is said to have computed.
pub fn left_more(said: &str) { eprintln!("retrace: a sentence that its step left more than: {said}"); }

/// Whether `step` stored `n`, a value of `width` bits, in fewer bytes that hold all of it, by its sign where it is below 0. Where only the value says how wide it is, it is followed in all
/// the bytes that the assert's function stored (`Exec::as_stored`), and the member that the line cut it for has fewer. Whether the stored register is the one that the value came by is not
/// asked: another of the same number on the same line passes too.
pub fn stores_in_member(step: &Step, n: u64, width: u32) -> bool {
    let holds = |member: u32| n <= low(member) || n >> (member - 1) & 1 == 1 && n == (n | !low(member)) & low(width);
    [8, 16, 32].into_iter().any(|member| member < width && holds(member) && cuts::stored_of(step, n, member))
}

/// Whether the net says `LEFT_MORE` of a step that left more than the value. `left`: what it left, and the bits of that which the value is. Not where the sentence itself says that its line
/// cut: the sum was made inside one of `words`, the numbers that its inputs are named as parts of, so that all beside the value is still that number's; or a later step of the same line,
/// one of `same_line`, stored the value in a member that holds it.
pub fn net_speaks((left, part): (u64, u64), words: &[u64], n: u64, width: u32, same_line: &[&Step]) -> bool {
    !words.iter().any(|word| (left ^ word) & !part == 0) && !same_line.iter().any(|step| stores_in_member(step, n, width))
}

/// Whether both hold, where both are known.
pub fn both(a: Option<bool>, b: Option<bool>) -> Option<bool> { if a == Some(false) || b == Some(false) { Some(false) } else { a.or(b) } }

/// Step `i`, for the words of `stands`: what it read and what it left.
pub fn at(steps: &[Step], i: usize) -> String {
    let left = result(steps, i).map_or("nothing".into(), |left| format!("{left:#x}"));
    let read = steps.get(i).and_then(|s| sources(s.word, s.nzcv).map(|of| of.iter().map(|&r| format!("x{r} {:#x}", s.x[usize::from(r)])).collect::<Vec<_>>().join(", "))).unwrap_or_default();
    format!("pc {:#x}, word {:#010x}, read {read}, left {left}", steps.get(i).map_or(0, |s| s.pc), steps.get(i).map_or(0, |s| s.word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slice::Bits;

    /// The steps of `words`, each with what it leaves in a register, after x1 to x4 had `start`.
    fn steps(start: [u64; 4], words: &[(u32, usize, u64)]) -> Vec<Step> {
        let mut x = [0u64; 32];
        x[1..5].copy_from_slice(&start);
        let mut steps = Vec::new();
        for (i, &(word, r, left)) in words.iter().enumerate() {
            steps.push(Step { pc: 4 * i as u64, word, x, nzcv: 0 });
            x[r] = left;
        }
        steps.push(Step { pc: 0x100, word: 0xd503_201f, x, nzcv: 0 });
        steps
    }

    const ADD: u32 = 0x8b02_0020; // add x0, x1, x2

    #[test]
    fn a_step_made_a_number_that_it_left_in_the_bits_that_are_followed() {
        let s = steps([0xd2, 3, 0, 0], &[(ADD, 0, 0xd507)]);
        // 213 was computed from 210, and lies above another number: from bit 8 on, and not from bit 0.
        assert_eq!([0xff00, 0xff].map(|part| made(&s, 0, Number::new(213, 8), Some(part))), [Some(true), Some(false)]);
        assert_eq!(made(&s, 0, Number::new(213, 8), None), Some(true));
        // The upper half of a number is not all of it, and neither is the lower.
        let s = steps([7, 0, 0, 0], &[(0xd360_7c20, 0, 7 << 32), (0xaa02_0000, 0, 7 << 32 | 9)]); // lsl x0, x1, #32; orr x0, x0, x2
        let all = Number::new(7 << 32 | 9, 64);
        assert_eq!([made(&s, 0, all, Some(!0 << 32)), made(&s, 1, all, Some(!0))], [Some(false), Some(true)]);
        // Zeros that nothing asked for, below it.
        assert_eq!(made(&s, 0, Number::new(7 << 32, 64), Some(7 << 32)), Some(true));
        // add x0, x1, x2 of a struct of 201 and 6, whose second member is read in 8 bytes later. Of 4 bytes and one bit more that is not all.
        let s = steps([0x6_0000_00c9, 1 << 32, 0, 0], &[(ADD, 0, 0x7_0000_00c9)]);
        assert_eq!([7, 1 << 32 | 7].map(|n| made(&s, 0, Number::new(n, 64), Some(0xffff_ffff << 32))), [Some(true), Some(false)]);
    }

    #[test]
    fn a_step_that_only_moved_a_number_left_it_whole() {
        // lsl x0, x1, #32 and lsr x0, x1, #32 of a 300, of which seven bits are followed; uxtb w0, w1 of it, which leaves 44; and bfi x0, x1, #32, #7, which puts those seven bits above a 1.
        let (n, word) = (Number::new(44, 7), Number::new(300, 32));
        let of = |x1: u64, asm: u32, left: u64| left_whole(&steps([x1, 0, 0, 0], &[(asm, 0, left)]), 0, word, n);
        assert_eq!([of(300, 0xd360_7c20, 300 << 32), of(300 << 32 | 1, 0xd360_fc20, 300), of(300, 0x5300_1c20, 44), of(300, 0xb360_1820, 44 << 32 | 1)], [true, true, false, false]);
        // The same of all 4 bytes, for which lsl x0, x1, #8 of a 70700 is one more, and uxth w0, w1 of it left only 5164, more than its lowest byte.
        let all = |x1: u64, asm: u32, left: u64| left_all(&steps([x1, 0, 0, 0], &[(asm, 0, left)]), 0, Number::new(70700, 32));
        assert_eq!([all(70700, 0xd360_7c20, 70700 << 32), all(70700, 0xd378_dc20, 70700 << 8), all(70700, 0x5300_3c20, 5164)], [true, true, false]);
    }

    #[test]
    fn a_number_that_was_too_long_was_cut_by_the_step_that_put_it_in_its_member() {
        // bfi w0, w1, #3, #5 of 456, which leaves 8 below another member, and lsl w0, w1, #3 of the same, above which the rest of the 456 is.
        let s = steps([456, 0, 0, 0], &[(0x331d_1020, 0, 1 << 20 | 8 << 3), (0x531d_7020, 0, 456 << 3)]);
        assert_eq!([0, 1].map(|i| made(&s, i, Number::new(8, 32), Some(0xf8))), [Some(true), Some(false)]);
        assert_eq!(made(&s, 0, Number::new(9, 32), Some(0xf8)), Some(false));
    }

    #[test]
    fn a_mask_that_found_the_number_by_itself_took_nothing_out() {
        // and w0, w1, #0xff of 13132850, which leaves its lowest byte; and w0, w1, #0x1fff of 4485, and of a number of 8 bytes that has it below a 1; and of 21000.
        let of = |x1: u64, asm: u32, n: u64, width: u32| had_alone(&steps([x1, 0, 0, 0], &[(asm, 0, n)]), 0, Number::new(n, width));
        assert_eq!([of(13_132_850, 0x1200_1c20, 50, 8), of(4485, 0x1200_3020, 4485, 13), of(1 << 32 | 4485, 0x1200_3020, 4485, 13), of(21_000, 0x1200_3020, 4616, 13)], [false, true, true, false]);
        // The same mask of 8 bytes sees the 1.
        assert!(!of(1 << 32 | 4485, 0x9240_3020, 4485, 13));
        // sxtb w0, w1 of -5 in an `i32`, and of 1019, which has other bits above that byte; and strb w1, [x2] of both, of a value with a sign.
        let below = |x1: u64| [had_alone(&steps([x1, 0, 0, 0], &[(0x1300_1c20, 0, 0xffff_fffb)]), 0, Number::new(0xfb, 8)), had_signed(&steps([x1, 0x9000, 0, 0], &[(0x3900_0041, 0, 0)]), 0, Number::new(0xfb, 8))];
        assert_eq!([below(0xffff_fffb), below(0x3fb)], [[true; 2], [false; 2]]);
        // mov w0, w1 of 12885125583, `n as u32`, which leaves out the upper half, and of 223695.
        assert_eq!([of(12_885_125_583, 0x2a01_03e0, 223_695, 32), of(223_695, 0x2a01_03e0, 223_695, 32)], [false, true]);
    }

    #[test]
    fn a_number_is_the_same_in_more_bits_with_its_sign() {
        // -86 as an `i8` is 0xaa where it was made, and 0xffffffaa where an `i32` has it.
        let s = steps([0xa0, 10, 0, 0], &[(0x0b02_0020, 0, 0xaa)]);
        let below = Number::new(-86i32 as u32 as u64, 32);
        assert_eq!(made(&s, 0, below, Some(0xff)), Some(true));
        // 170 of 32 bits is not -86, and neither is 426, whose lowest byte is.
        assert_eq!(made(&s, 0, below, Some(0xffff_ffff)), Some(false));
        assert_eq!(made(&steps([0xa0, 266, 0, 0], &[(0x0b02_0020, 0, 0x1aa)]), 0, below, Some(0xff)), Some(false));
        // 3 - 8 in 4 bytes is the -5 of an `i64`, and 40000 the -25536 that an `i16` has of it; but 200 of 4 bytes is not the 456 that it is the lowest byte of.
        let sub = steps([3, 8, 0, 0], &[(0x4b02_0020, 0, 0xffff_fffb)]);
        assert_eq!([-5i64, -6].map(|n| made(&sub, 0, Number::new(n as u64, 64), None)), [Some(true), Some(false)]);
        let mul = steps([200, 200, 0, 0], &[(0x1b02_7c20, 0, 40_000)]);
        assert_eq!([-25_536i32, 40_001].map(|n| made(&mul, 0, Number::new(n as u32 as u64, 32), None)), [Some(true), Some(false)]);
    }

    #[test]
    fn a_number_was_made_in_more_bits_than_go_on_of_it() {
        // add x0, x1, x2 of 11 and 1, of which a division asks for all 8 bytes; of -13 and 1; and of a 12 with a 1 above it.
        let of = |a: i64, left: i64| { let s = steps([a as u64, 1, 0, 0], &[(ADD, 0, left as u64)]); let n = Number::new(left as u64, 32); [made(&s, 0, n, Some(!0)) == Some(true), made_below(&s, 0, n, Some(!0))] };
        assert_eq!([of(11, 12), of(-13, -12), of(1 << 32 | 11, 1 << 32 | 12)], [[true, true], [false, true], [false, false]]);
        // Of a member above it, which is 0, it made nothing.
        assert_eq!(made(&steps([11, 1, 0, 0], &[(ADD, 0, 12)]), 0, Number::new(12, 32), Some(!low(32))), Some(false));
        // Of 15 by a mask that leaves 8, it made 15.
        assert_eq!(made(&steps([14, 1, 0, 0], &[(ADD, 0, 15)]), 0, Number::new(8, 32), Some(!7)), Some(false));
        // subs x0, x1, x2 of 12 and 0 had the 12, and so had the same of a struct whose member above it, a 1, was counted down. That of 24 and 12 made one, as the `orr` of the two halves of a
        // turned number did.
        let less = |a: u64, b: u64| { let s = steps([a, b, 0, 0], &[(0xeb02_0020, 0, a - b)]); [is_new(&s, 0, Number::new(12, 32)), made(&s, 0, Number::new(12, 32), Some(!0)) == Some(true)] };
        assert_eq!([less(12, 0), less(1 << 32 | 12, 1 << 32), less(24, 12), less(25, 13)], [[false; 2], [false; 2], [true; 2], [true; 2]]);
        // msub x0, x1, x2, x3 of 0 times 1000 off 12, and of 1 times 12 off 24; udiv x0, x1, x2 of 144 by 12, and of 12 by 1.
        let by = |word: u32, x: [u64; 4]| is_new(&steps(x, &[(word, 0, 12)]), 0, Number::new(12, 32));
        assert_eq!([by(0x9b02_8c20, [0, 1000, 12, 0]), by(0x9b02_8c20, [1, 12, 24, 0]), by(0x9ac2_0820, [144, 12, 0, 0]), by(0x9ac2_0820, [12, 1, 0, 0])], [false, true, true, false]);
        // orr x0, x1, x2 of 12 and the 0 above it.
        assert_eq!(made(&steps([12, 0, 0, 0], &[(0xaa02_0020, 0, 12)]), 0, Number::new(12, 32), Some(!0)), Some(false));
        assert!(is_new(&steps([0x2_0000, 5, 0, 0], &[(0x2a02_0020, 0, 0x2_0005)]), 0, Number::new(0x2_0005, 32)));
    }

    #[test]
    fn a_member_was_made_in_its_place_with_others_above_it() {
        // add w0, w1, #32 of a date: its month, from bit 5 on, goes from 11 to 12, and the year lies above that. Of the lowest bits nothing says so.
        let s = steps([1_037_687, 0, 0, 0], &[(0x1100_8020, 0, 1_037_719)]);
        assert_eq!([(12, 0x1e0), (11, 0x1e0), (23, 0x1f)].map(|(n, part)| made_member(&s, 0, Number::new(n, 32), Some(part))), [true, false, false]);
        assert_eq!(made(&s, 0, Number::new(12, 32), Some(0x1e0)), Some(false));
    }

    #[test]
    fn a_step_had_what_it_read_and_what_is_in_it() {
        let s = steps([70, 5, 0, 0], &[(ADD, 0, 75), (0x9100_1400, 0, 80), (0x9140_0400, 0, 4176)]); // add x0, x0, #5; add x0, x0, #1, lsl #12
        assert_eq!([70, 5, 75].map(|n| had(&s, 0, Number::new(n, 32))), [Some(true), Some(true), Some(false)]);
        assert_eq!([75, 5, 6].map(|n| had(&s, 1, Number::new(n, 32))), [Some(true), Some(true), Some(false)]);
        assert_eq!([4096, 7].map(|n| had(&s, 2, Number::new(n, 32))), [Some(true), Some(false)], "with its shift");
        assert_eq!([changed(&s, 0, Number::new(70, 32)), changed(&s, 0, Number::new(75, 32))], [Some(true), Some(false)]);
        // and w0, w1, #0xff of -51 and of 205.
        assert_eq!([0xffff_ffcd, 205].map(|x| changed(&steps([x, 0, 0, 0], &[(0x1200_1c20, 0, 205)]), 0, Number::new(205, 8))), [Some(true), Some(false)]);
        // A step of 4 bytes had no more than those of -40 in 8.
        let s = steps([0xffff_ffd8, 5, 0, 0], &[(0x0b02_0020, 0, 0xffff_ffdd)]);
        assert_eq!(had(&s, 0, Number::new(-40i64 as u64, 64)), Some(true));
        // fadd d0, d1, d2 has no register to look in.
        assert_eq!(had(&steps([0; 4], &[(0x1e62_2820, 0, 0)]), 0, Number::new(1, 8)), None);
    }

    #[test]
    fn a_number_was_read_where_its_bits_belong() {
        let input = |addr: u64, size: u64, cut| Input { addr, size, at: 0, float: false, cut };
        // ldr x0, [x1], #8 leaves an address in x1.
        let next = steps([0x9000, 0, 0, 0], &[(0xf840_8420, 0, 30)]);
        assert_eq!([30, 31].map(|n| read(&next, &input(0x9000, 8, None), Number::new(n, 64))), [Some(true), Some(false)]);
        assert_eq!([30, 0x9000].map(|n| gave(&next, 0, Number::new(n, 64))), [Some(true), Some(false)]);
        // ldr w0, [x1] of 300 and 2: each is there, and the 2 in the upper half alone; and bit 5 of the first.
        let two = steps([0x9000, 0, 0, 0], &[(0xb940_0020, 0, 2 << 16 | 300)]);
        assert_eq!([(0x9000, 300), (0x9002, 2), (0x9000, 2)].map(|(addr, n)| read(&two, &input(addr, 2, None), Number::new(n, 16))), [Some(true), Some(true), Some(false)]);
        assert_eq!([1, 0].map(|n| read(&two, &input(0x9000, 2, Some(Bits { first: 5, width: 1 })), Number::new(n, 1))), [Some(true), Some(false)]);
        // ldrb w0, [x1], the first of four that read 300.
        assert_eq!(read(&steps([0x9000, 0, 0, 0], &[(0x3940_0020, 0, 44)]), &input(0x9000, 4, None), Number::new(300, 32)), None);
    }

    #[test]
    fn a_part_is_of_a_number_that_the_step_had_all_of() {
        let (part, word) = (Number::new(17, 8), Number::new(70000, 32));
        assert!(part_of(part, word, 8) && !part_of(part, word, 0) && !part_of(part, Number::new(70000, 8), 8));
        // lsr w0, w1, #8 of all of it, and of its lower half alone.
        assert_eq!([70000, 70000 & 0xffff].map(|n| had_whole(&steps([n, 0, 0, 0], &[(0x5308_7c20, 0, 17)]), 0, word, part, 8)), [Some(true), Some(false)]);
        // ldrb w0, [x1, #1] loads the part of it that is in memory; strb w1, [x2] stores the lowest byte of what it has.
        assert_eq!([17, 18].map(|n| had_whole(&steps([0x9000, 0, 0, 0], &[(0x3940_0420, 0, n)]), 0, word, part, 8)), [Some(true), Some(false)]);
        assert_eq!([70000, 112].map(|n| had_whole(&steps([n, 0x9000, 0, 0], &[(0x3900_0041, 9, 0)]), 0, word, Number::new(112, 8), 0)), [Some(true), Some(false)]);
    }

    #[test]
    fn a_line_that_took_a_part_out_in_two_steps_had_the_number_before_the_first() {
        // lsr w0, w1, #4; and w0, w0, #0xff, of a colour with 255 above it; and once more, where the step before it had made the 67 already.
        let two = steps([0xffc8_6432, 0, 0, 0], &[(0x5304_7c20, 0, 0x0ffc_8643), (0x1200_1c00, 0, 0x43), (0x1200_1c00, 0, 0x43)]);
        let had = |i: usize, word: u64| had_whole(&two, i, Number::new(word, 24), Number::new(0x43, 8), 4);
        assert_eq!([had(1, 0xc8_6432), had(2, 0xc8_6432), had(1, 0xc8_6532)], [Some(true), Some(false), Some(false)]);
        // ldrb w0, [x1, #2] of 112000000; lsr w0, w0, #4
        let byte = steps([0x9000, 0, 0, 0], &[(0x3940_0820, 0, 0xac), (0x5304_7c00, 0, 0xa)]);
        assert_eq!([112_000_000, 112_000_000 ^ 1 << 16].map(|word| had_whole(&byte, 1, Number::new(word, 32), Number::new(0xa, 4), 20)), [Some(true), Some(false)]);
    }

    #[test]
    fn a_number_can_lie_in_a_register_with_another_one() {
        // ldr w2, [x1, #4]; ldr w3, [x1, #8]; ldr w1, [x1]; mul w0, w1, w2; and w0, w0, #0xffffff; orr w0, w0, w3, lsl #24; and w0, w0, #0xff
        let colour = steps([0x9000, 0, 0, 0], &[(0xb940_0422, 2, 1), (0xb940_0823, 3, 6), (0xb940_0021, 1, 0x12c8_6432), (0x1b02_7c20, 0, 0x12c8_6432), (0x1200_5c00, 0, 0xc8_6432), (0x2a03_6000, 0, 0x06c8_6432), (0x1200_1c00, 0, 0x32)]);
        assert_eq!([(13_132_850, 24), (25_650, 16)].map(|(n, width)| had_whole(&colour, 6, Number::new(n, width), Number::new(50, 8), 0)), [Some(true), Some(false)]);
        // mul w0, w1, w2; orr w0, w4, w0, lsl #16; ubfx w0, w0, #16, #8
        let above = steps([720, 1, 0, 9], &[(0x1b02_7c20, 0, 720), (0x2a00_4080, 0, 720 << 16 | 9), (0x5310_5c00, 0, 208)]);
        assert_eq!([720, 721].map(|n| had_whole(&above, 2, Number::new(n, 16), Number::new(208, 8), 0)), [Some(true), Some(false)]);
        // sub w0, w1, w2; bfi w4, w0, #16, #16; ubfx w3, w4, #24, #8: -720 as a member of two bytes, which has lost its upper half.
        let minus = -720i32 as u32 as u64;
        let member = steps([0, 720, 0, 9], &[(0x4b02_0020, 0, minus), (0x3310_3c04, 4, 0xfd30_0009), (0x5318_7c83, 3, 0xfd)]);
        assert_eq!([minus, minus + 1].map(|n| had_whole(&member, 2, Number::new(n, 32), Number::new(0xfd, 8), 8)), [Some(true), Some(false)]);
        // add w0, w1, w2; lsl w0, w0, #16; orr x0, x0, x3; ubfx x0, x0, #24, #24: of 74565 a member of two bytes has the lowest two, with another member above them. The shift left 591724544,
        // which is not in the register.
        let sum = steps([34_565, 40_000, 4 << 32 | 9, 0], &[(0x0b02_0020, 0, 74_565), (0x5310_3c00, 0, 0x2345_0000), (0xaa03_0000, 0, 0x4_2345_0009), (0xd358_bc00, 0, 0x423)]);
        assert_eq!([(74_565, 8), (74_566, 8), (0x2345_0000, 24)].map(|(n, first)| had_whole(&sum, 3, Number::new(n, 32), Number::new(35, 8), first)), [Some(true), Some(false), Some(false)]);
    }

    #[test]
    fn a_mask_of_what_lies_above_a_struct_took_no_member_out() {
        // and x0, x1, #0xffffffffffff; ubfx x0, x0, #24, #24 of three members of two bytes, 9, 9029 and 4: the upper byte of the second, with the third above it.
        let all = 4 << 32 | 9029 << 16 | 9;
        let s = steps([all, 0, 0, 0], &[(0x9240_bc20, 0, all), (0xd358_bc00, 0, 4 << 8 | 35)]);
        let (word, n) = (Number::new(9029, 32), Number::new(35, 8));
        assert_eq!([0, 1].map(|i| (left_there(&s, i, word, n, 8), took(&s, i, word, n, 8))), [(true, false), (false, true)]);
        // And where the 35 is a number of 4 bytes.
        let n = Number::new(35, 24);
        assert_eq!([0, 1].map(|i| (left_there(&s, i, word, n, 8), took(&s, i, word, n, 8))), [(true, false), (false, true)]);
        // and w0, w1, #0xff of 300.
        let s = steps([300, 0, 0, 0], &[(0x1200_1c20, 0, 44)]);
        assert!(!left_there(&s, 0, Number::new(300, 32), Number::new(44, 8), 0) && took(&s, 0, Number::new(300, 32), Number::new(44, 8), 0));
        // The next bit above the 44 of a 1068 is a 0, and the mask cut it all the same.
        let s = steps([1068, 0, 0, 0], &[(0x1200_1c20, 0, 44)]);
        assert!(!left_there(&s, 0, Number::new(1068, 32), Number::new(44, 8), 0) && took(&s, 0, Number::new(1068, 32), Number::new(44, 8), 0));
    }

    #[test]
    fn the_net_is_silent_where_the_sentence_says_that_its_line_cut() {
        const STRB: u32 = 0x3900_1808; // strb w8, [x0, #6]
        const STRH: u32 = 0x7900_0808; // strh w8, [x0, #4]
        const STR: u32 = 0xb900_0008; // str w8, [x0]
        let store = |word: u32, left: u64| { let mut x = [0; 32]; x[8] = left; Step { pc: 0, word, x, nzcv: 0 } };
        let speaks = |n: u64, width: u32, step: &Step| net_speaks((u64::MAX, low(width)), &[], n, width, &[step]);
        // `addh`, `lenh` and `text`: a value that is followed in 4 bytes, of which the line stored 2 or 1.
        assert!(!speaks(35_464, 32, &store(STRH, 0xffff_8a88)));
        assert!(!speaks(4484, 32, &store(STRH, 70_020)));
        assert!(!speaks(208, 32, &store(STRB, 976)));
        // -300 as an `i16` that is followed in 4 bytes. 0xfed4 of 4 bytes is no number below 0, and is held as it is.
        assert!(!speaks(0xffff_fed4, 32, &store(STRH, 0xfed4)) && !speaks(0xfed4, 32, &store(STRH, 0xfed4)));
        // `due`, a year counted up in its date's word, and `monthup`, a month: all beside the value is still the word's.
        assert!(!net_speaks((0x1904_07ea, 0xffff), &[0x1904_07e9], 2026, 16, &[]));
        assert!(!net_speaks((0xf_d397, 0x1e0), &[0xf_d377], 12, 32, &[]));
        // A line that stored all 70700, and 5164 is said to be computed there from 70000: another line cut it.
        assert!(speaks(5164, 16, &store(STR, 70_700)));
        assert!(speaks(5164, 32, &store(STR, 70_700)));
        // The same where 4000 of the two that were added is a part of its word, `id` in bits 4 to 15 of it: the sum was not made in that word.
        assert!(net_speaks((70_700, 0xffff), &[4000 << 4 | 7], 5164, 16, &[&store(STR, 70_700)]));
        // Nor is a member that got another number, or one too short for it, or no member at all.
        assert!(speaks(5164, 32, &store(STRH, 70_701)));
        assert!(speaks(5164, 32, &store(STRB, 70_700)));
        assert!(net_speaks((70_700, 0xffff), &[], 5164, 16, &[]));
    }

    #[test]
    fn what_is_shown_is_the_number() {
        let of = |shown, word, width| shows(shown, Number::new(word, width));
        assert_eq!([of("191", 191, 8), of("-65", 191, 8), of("4294967291 (-5 as i32)", 0xffff_fffb, 32), of("4294967240", 200, 8), of("192", 191, 8)], [Some(true), Some(true), Some(true), Some(false), Some(false)]);
        assert_eq!([of("'a'", 97, 8), of("2.5", 1, 32), of("", 0, 8)], [None; 3]);
    }
}
