//! Whether the constants that a trace found are all the numbers of the code that a value was made of.
//!
//! A value that is made of nothing but the code's own numbers is said to be `computed from` those only where the list has each of them. The number that an
//! instruction has in itself (the 1 of `x + 1`) is not in a trace, and where it was used once the line shows it; in a loop it was used as often as that ran, and a
//! list without it (`4 was computed from 0`) is wrong. What this does not know is not whole. It judges code that isn't optimised: an optimising compiler works some of the
//! program's numbers out, and has others in their place, so no list of its constants is given at all.

use std::collections::{HashMap, HashSet};

use crate::bits::{self, low};
use crate::explain::Step;
use crate::parsed::read_by;
use crate::slice::{arithmetic, by_the_code, constants, known_near, makes_constant, result, trace_bits, Constant, Trace};

/// What an instruction does with numbers that no trace lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Own {
    /// It has none: what it computes is made of its registers.
    None,
    /// It has a number of its own: an amount to add, to shift by or to mask with.
    Number,
    /// It multiplies, divides or shifts by a register, whose number a trace leaves out where the code has it and it is a power of two.
    Factor,
    Unknown,
}

/// Whether `listed`, the constants that `trace` found, are all the numbers of the code that the value was made of, but for those that an instruction which ran once has
/// in itself. `zero`: a list of zeros is an answer, as the value is 0 or one of them is a part of another number.
pub fn is_whole(steps: &[Step], trace: &Trace, listed: &[u64], zero: bool) -> bool {
    // An address went into it, or it is made of zeros alone, and what an instruction added to them is all there is to say.
    if !trace.bases.is_empty() || !zero && listed.iter().all(|&v| v == 0) { return false; }
    let mut ran: HashMap<u64, usize> = HashMap::new();
    for i in arithmetic(steps, trace) {
        let word = steps[i].word;
        let own = match own(word) {
            Own::Unknown if !trace.kept.contains(&i) => return false,
            // Four equal bytes are made by one multiplication, by 0x01010101, and each is the byte as it was.
            Own::Factor if trace.kept.contains(&i) && !shifts_by(word) => Own::None,
            Own::Factor if shifts_by(word) && by_a_number(steps, trace, i) => Own::None,
            Own::Factor if shifts_by(word) => if amount(steps, i).is_none_or(|of| is_listed(steps, &of, listed)) { Own::None } else { return false },
            Own::Factor if left_out(steps, trace, i).is_some_and(|out| out.iter().all(|&(r, v)| v == 0 && (listed.contains(&0) || !is_the_codes(steps, i, r)) || v != 0 && listed.contains(&v))) => Own::None,
            Own::Factor => return false,
            own => own,
        };
        if is_a_character(steps, trace, i, listed) { return false; }
        if own == Own::Number && changed(steps, trace, i) {
            let times = ran.entry(steps[i].pc).or_default();
            *times += 1;
            if *times > 1 { return false; }
        }
    }
    true
}

/// Whether a step that computes ran more than once on the way, as in a loop: how often it did is a number too, and what decided that is not known.
pub fn counts(steps: &[Step], trace: &Trace) -> bool {
    let mut ran = HashSet::new();
    arithmetic(steps, trace).into_iter().any(|i| !ran.insert(steps[i].pc))
}

/// The class of `word`, an instruction of integer arithmetic.
fn own(word: u32) -> Own {
    let number = |is: bool| if is { Own::Number } else { Own::None };
    let (amount, extended) = (word >> 10 & 0x3f, word >> 21 & 1 == 1);
    match word >> 24 & 0x1f {
        0b1_0001 => number(word >> 10 & 0xfff != 0),
        0b1_0010 | 0b1_0011 => Own::Number,
        0b0_1010 => number(amount != 0),
        0b0_1011 => number(if extended { word >> 10 & 7 != 0 } else { amount != 0 }),
        // adc and csel; csinc adds 1.
        0b1_1010 => match word >> 21 & 7 {
            0b100 => number(word >> 30 & 1 == 0 && word >> 10 & 1 == 1),
            0b110 if word >> 30 & 1 == 1 => if word >> 16 & 0x1f == 0 { Own::None } else { Own::Unknown },
            0b110 => match amount { 0b00_0010 | 0b00_0011 | 0b00_1000..=0b00_1011 => Own::Factor, _ => Own::Unknown },
            _ => Own::Unknown,
        },
        0b1_1011 => match word >> 21 & 7 { 0b000 | 0b001 | 0b101 => Own::Factor, _ => Own::Unknown },
        _ => Own::Unknown,
    }
}

/// Whether the word shifts or turns a register by as many bits as another one says.
fn shifts_by(word: u32) -> bool { word >> 24 & 0x1f == 0b1_1010 && word >> 21 & 7 == 0b110 && word >> 30 & 1 == 0 && word >> 10 & 0x3f >= 0b00_1000 }

/// What the number that step `i` shifts by was made of; `None` where it shifts by nothing.
fn amount(steps: &[Step], i: usize) -> Option<Trace> {
    let (word, rm) = (steps[i].word, (steps[i].word >> 16 & 31) as u8);
    (rm != 31 && steps[i].x[usize::from(rm)] & u64::from(bits_of(word) - 1) != 0).then(|| trace_bits(steps, i, rm, low(bits_of(word))))
}

/// Whether step `i` shifts by a number of a text that the trace ended at, which is one of the value's inputs.
fn by_a_number(steps: &[Step], trace: &Trace, i: usize) -> bool {
    let has = steps[i].x[(steps[i].word >> 16 & 31) as usize];
    amount(steps, i).is_some_and(|of| trace.numbers.iter().any(|n| of.trail.contains(&n.at) && result(steps, n.at).is_some_and(|n| (n ^ has) & low(bits_of(steps[i].word)) == 0)))
}

/// The constants that a number of bits to shift by was made of. The 0 of 0 - 3, which is how the code turns to the left by 3, is none.
fn amounts(steps: &[Step], trace: &Trace) -> Vec<Constant> { constants(steps, trace).into_iter().filter(|c| c.value != 0).collect() }

/// Whether such a number is made of constants that are `listed`, and of nothing that an instruction has in itself but a mask, which can have left it as it was.
fn is_listed(steps: &[Step], trace: &Trace, listed: &[u64]) -> bool {
    let (found, own_of) = (amounts(steps, trace), |i: usize| own(steps[i].word));
    by_the_code(trace) && !found.is_empty() && found.iter().all(|c| listed.contains(&c.value))
        && arithmetic(steps, trace).into_iter().all(|i| own_of(i) == Own::None || own_of(i) == Own::Number && !changed(steps, trace, i))
}

/// The numbers that a product, a quotient or a shift has of the code and that `trace` leaves out: what is multiplied by a power of two is traced as if it were shifted.
pub fn factors(steps: &[Step], trace: &Trace) -> Vec<Constant> {
    let shifts = trace.trail.iter().filter(|&&i| shifts_by(steps[i].word)).filter_map(|&i| amount(steps, i)).filter_map(|of| match amounts(steps, &of).as_slice() { &[one] => Some(one), _ => None });
    let products = trace.trail.iter().filter(|&&i| !trace.kept.contains(&i) && !shifts_by(steps[i].word) && own(steps[i].word) == Own::Factor);
    let of = |&i: &usize| left_out(steps, trace, i).into_iter().flatten().filter(|&(r, v)| v != 0 && r != 31).map(move |(r, _)| (i, r));
    let found = |(i, r): (usize, u8)| constants(steps, &trace_bits(steps, i, r, low(bits_of(steps[i].word))));
    let mut all: Vec<Constant> = products.flat_map(of).filter_map(|of| match found(of).as_slice() { &[one] => Some(one), _ => None }).collect();
    // One that a loop shifted by each time is one number of the code's, and one that was calculated with too is in the trace.
    for c in shifts { if all.iter().chain(&constants(steps, trace)).all(|had| had.at != c.at) { all.push(c); } }
    all
}

/// Whether the 0 in a register was put there by the code, and no step computed it.
fn is_the_codes(steps: &[Step], i: usize, r: u8) -> bool {
    let t = trace_bits(steps, i, r, low(bits_of(steps[i].word)));
    r == 31 || by_the_code(&t) && arithmetic(steps, &t).is_empty()
}

fn bits_of(word: u32) -> u32 { if word >> 31 == 1 { 64 } else { 32 } }

/// The registers of a product, a quotient or a shift by a register whose numbers it used and that are not in the trace, or are 0, each with its number. `None` for
/// an instruction that is not followed.
fn left_out(steps: &[Step], trace: &Trace, i: usize) -> Option<Vec<(u8, u64)>> {
    let (word, x) = (steps[i].word, &steps[i].x);
    let width = bits_of(word);
    let part = trace.parts.get(&i).copied().unwrap_or(low(width));
    let (rn, rm) = ((word >> 5 & 31) as u8, (word >> 16 & 31) as u8);
    let shift = word >> 24 & 0x1f == 0b1_1010 && word >> 10 & 0x3f >= 0b00_1000;
    let needs = bits::needs(word, steps[i].nzcv, x, part, &mut |r| known_near(steps, i, r))?;
    Some([rn, rm].into_iter().filter_map(|r| {
        let v = if r == 31 { 0 } else { x[usize::from(r)] & low(width) };
        let read = needs.regs.iter().any(|(reg, _)| *reg == r);
        // Nothing is shifted, and nothing is multiplied by 1.
        let nothing = if shift && r == rm { v & u64::from(width - 1) == 0 } else { v == 1 };
        (!nothing && (v == 0 || !read)).then_some((r, v))
    }).collect())
}

/// Whether the step made its number of a character of a text, as `'7' - '0'`, and as 10 of the `a` of a hex number and 0 of that of an alphabet: a list with 55 in it
/// says neither what the text was nor that it was one. Either operand can be the character: a build without optimisation adds 208 to a byte from a register. It is one of a text
/// where it was read from there: the `'y'` that a function was given is a number like the others, and so are the 50 and the 48 of `50 - 48`. A digit is one as well where the
/// instruction itself has the 48.
fn is_a_character(steps: &[Step], trace: &Trace, i: usize, listed: &[u64]) -> bool {
    let Some(made) = result(steps, i).map(|n| n as u8) else { return false };
    [5, 16].iter().map(|at| (steps[i].word >> at & 31) as usize).filter(|&r| r != 31).any(|r| {
        let c = steps[i].x[r] as u8;
        let from: &[u8] = match c { b'0'..=b'9' => b"0", b'a'..=b'z' => &[b'a', b'a' - 10], b'A'..=b'Z' => &[b'A', b'A' - 10], _ => &[] };
        let read = || c.is_ascii_digit() && steps[i].word >> 24 & 0x1f == 0b1_0001 || trace.inputs.iter().any(|i| i.size == 1 && read_by(steps, i) == Some(c.into()));
        listed.contains(&c.into()) && from.iter().any(|from| c - from == made) && read()
    })
}

/// Whether the instruction's own number did something to the number that the value was made of. A mask can have left it as it was, and a shift can have put it in a word
/// beside others or taken it out of there: it is the same number in another place.
fn changed(steps: &[Step], trace: &Trace, i: usize) -> bool {
    let word = steps[i].word;
    let part = trace.parts.get(&i).copied().unwrap_or(u64::MAX);
    if trace.packed.contains(&i) { return false; }
    let source = (word >> 5 & 31) as u8;
    match shift(word) {
        // Up in its word, and down again later. Where nothing takes it down it is a product with a power of two, or the upper half of a longer number.
        Some(Shift::Up(by)) => part.trailing_zeros() < by || !trace.trail.iter().any(|&j| j > i && matches!(shift(steps[j].word), Some(Shift::Down(down)) if down >= by)),
        Some(Shift::Down(0)) => word >> 29 & 3 == 2 && differs(steps, i, part),
        Some(Shift::Down(by)) => {
            let t = trace_bits(steps, i, source, part.checked_shl(by).unwrap_or(0));
            // What was cut off a number that was read, or that the code has, is said with it.
            let Some(&j) = t.trail.iter().find(|&&j| !makes_constant(steps, j) && (!t.kept.contains(&j) || matches!(shift(steps[j].word), Some(Shift::Up(1..))))) else { return false };
            if t.kept.contains(&j) { return false; }
            // Of a number that was calculated, the lowest bits went. A member that was calculated with in its place has others below it, which the step left as they were.
            let below = low(t.parts.get(&j).map_or(0, |bits| bits.trailing_zeros()));
            below != 0 && !leaves(steps, j, below)
        }
        None if word & 0x1f80_0000 == 0x1200_0000 => differs(steps, i, part),
        None => true,
    }
}

/// Whether step `i`, a sum or the like, left the bits `below` as they were in one operand: the other has zeros there by the code, whatever the data. An even number that was
/// calculated has a zero there too, and is no reason.
fn leaves(steps: &[Step], i: usize, below: u64) -> bool {
    let word = steps[i].word;
    let zeros = |r: u32| r == 31 || known_near(steps, i, r as u8).zeros & below == below && {
        let t = trace_bits(steps, i, r as u8, !below);
        t.trail.iter().all(|&j| t.kept.contains(&j) || makes_constant(steps, j))
    };
    match word >> 24 & 0x1f {
        0b1_0001 => (u64::from(word >> 10 & 0xfff) << (12 * (word >> 22 & 1))) & below == 0,
        0b0_1010 | 0b0_1011 => zeros(word >> 5 & 31) || word >> 10 & 0x3f == 0 && zeros(word >> 16 & 31) || word >> 21 & 7 == 0 && below & !low(word >> 10 & 0x3f) == 0,
        _ => false,
    }
}

/// Whether the wanted bits of a register are others after step `i` than they were in the one that it read.
fn differs(steps: &[Step], i: usize, part: u64) -> bool {
    let before = steps[i].x[(steps[i].word >> 5 & 31) as usize] & low(bits_of(steps[i].word));
    result(steps, i).is_none_or(|after| (after ^ before) & part != 0)
}

/// A shift by a number of the instruction's own, and how far: an insertion and an extraction are shifts, and `orr` can shift what it puts beside the other.
#[derive(Clone, Copy)]
enum Shift { Up(u32), Down(u32) }

fn shift(word: u32) -> Option<Shift> {
    let (width, immr, imms) = (bits_of(word), word >> 16 & 0x3f, word >> 10 & 0x3f);
    match word >> 23 & 0x3f {
        0b10_0110 if imms < immr => Some(Shift::Up(width - immr)),
        0b10_0110 => Some(Shift::Down(immr)),
        _ if word >> 24 & 0x1f == 0b0_1010 && imms != 0 => match word >> 22 & 3 { 0 => Some(Shift::Up(imms)), 1 | 2 => Some(Shift::Down(imms)), _ => None },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a64::Reg;
    use crate::slice::{trace_back, Live};

    /// A register and what an instruction left in it.
    type Set = Option<(usize, u64)>;

    /// The steps of `words`, each with what it leaves in a register, and w0 of the end traced back.
    fn traced(words: &[(u64, u32, Set)]) -> (Vec<Step>, Trace) {
        let mut x = [0u64; 32];
        x[31] = 0x8000;
        let mut steps = Vec::new();
        for &(pc, word, set) in words {
            steps.push(Step { pc, word, x, nzcv: 0 });
            if let Some((r, v)) = set { x[r] = v; }
        }
        steps.push(Step { pc: 0x5000, word: 0xb900_0020, x, nzcv: 0 }); // str w0, [x1]
        let t = trace_back(&steps, steps.len() - 1, &[Live { reg: Reg::X(0), lo: 0, hi: 4 }]);
        (steps, t)
    }

    /// The constants found, and whether they are all.
    fn whole(words: &[(u64, u32, Set)]) -> (Vec<u64>, bool) {
        let (steps, t) = traced(words);
        let listed: Vec<u64> = constants(&steps, &t).iter().chain(&factors(&steps, &t)).map(|c| c.value).collect();
        let is = is_whole(&steps, &t, &listed, steps[steps.len() - 1].x[0] & low(32) == 0);
        (listed, is)
    }

    fn mov(rd: u32, n: u32) -> u32 { 0x5280_0000 | n << 5 | rd }

    #[test]
    fn a_number_that_an_instruction_added_once_is_not_missing() {
        // mov w8, #5; add w0, w8, #1
        assert_eq!(whole(&[(0, mov(8, 5), Some((8, 5))), (4, 0x1100_0500, Some((0, 6)))]), (vec![5], true));
        // mov w8, #30; mov w9, #41; add w0, w8, w9
        assert_eq!(whole(&[(0, mov(8, 30), Some((8, 30))), (4, mov(9, 41), Some((9, 41))), (8, 0x0b09_0100, Some((0, 71)))]), (vec![30, 41], true));
    }

    #[test]
    fn a_loop_counts_and_a_select_chooses() {
        // mov w0, #5; add w0, w0, #1, twice by one instruction, and once by each of two; the same of add w0, w0, w9; cinc w0, w0, ne
        let of = |more: &[(u64, u32, Set)]| { let (steps, t) = traced(&[&[(0, mov(0, 5), Some((0, 5)))][..], more].concat()); (counts(&steps, &t), t.chosen) };
        let add = |pc, v| (pc, 0x1100_0400, Some((0, v)));
        assert_eq!(of(&[add(4, 6), add(4, 7)]), (true, false));
        assert_eq!(of(&[add(4, 6), add(8, 7)]), (false, false));
        let (one, sum) = ((4, mov(9, 1), Some((9, 1))), |pc, v| (pc, 0x0b09_0000, Some((0, v))));
        assert_eq!(of(&[one, sum(8, 6), sum(8, 7)]), (true, false));
        assert_eq!(of(&[one, sum(8, 6), sum(12, 7)]), (false, false));
        assert_eq!(of(&[(4, 0x1a80_0400, Some((0, 6)))]), (false, true));
    }

    #[test]
    fn a_number_that_an_instruction_added_again_is_missing() {
        // mov w0, #5; add w0, w0, #1, twice by one instruction, and once by each of two
        let add = |pc, v| (pc, 0x1100_0400, Some((0, v)));
        assert_eq!(whole(&[(0, mov(0, 5), Some((0, 5))), add(4, 6), add(4, 7)]), (vec![5], false));
        assert_eq!(whole(&[(0, mov(0, 5), Some((0, 5))), add(4, 6), add(8, 7)]), (vec![5], true));
        // lsl w0, w0, #1, which is `* 2`; cinc w0, w0, ne
        for (word, one, two) in [(0x531f_7800, 10, 20), (0x1a80_0400, 6, 7)] {
            assert_eq!(whole(&[(0, mov(0, 5), Some((0, 5))), (4, word, Some((0, one))), (4, word, Some((0, two)))]), (vec![5], false), "{word:#x}");
        }
        // and w0, w0, #0xff, which did nothing: mov w8, #7; add w0, w0, w8, twice
        let (mask, sum) = (|v| (4, 0x1200_1c00, Some((0, v))), |v| (8, 0x0b08_0000, Some((0, v))));
        assert_eq!(whole(&[(0, mov(0, 5), Some((0, 5))), (1, mov(8, 7), Some((8, 7))), mask(5), sum(12), mask(12), sum(19)]), (vec![5, 7], true));
        // lsr w0, w0, #1, twice: 20 / 2 / 2 is said to be bits 2 to 31 of 20
        assert_eq!(whole(&[(0, mov(0, 20), Some((0, 20))), (4, 0x5301_7c00, Some((0, 10))), (4, 0x5301_7c00, Some((0, 5)))]), (vec![5], true));
    }

    #[test]
    fn a_member_that_was_put_in_a_word_twice_is_as_it_was() {
        // mov w0, #5; mov w9, #9; and twice, by the same instructions: lsl w8, w0, #8; orr w8, w8, w9; lsr w0, w8, #8
        let around = |v: u64| [(8, 0x5318_5c08, Some((8, v << 8))), (12, 0x2a09_0108, Some((8, v << 8 | 9))), (16, 0x5308_7d00, Some((0, v)))];
        let start = [(0, mov(0, 5), Some((0, 5))), (4, mov(9, 9), Some((9, 9)))];
        assert_eq!(whole(&[&start[..], &around(5), &around(5)].concat()), (vec![5], true));
        // add w0, w0, #1 before each
        let add = |v| [(6, 0x1100_0400, Some((0, v)))];
        assert_eq!(whole(&[&start[..], &add(6), &around(6), &add(7), &around(7)].concat()), (vec![5], false));
        // mov w10, #256; and twice: add w8, w8, w10, which counts up the member in its place, after the first and before the last of those
        let up = |v: u64| [around(v)[0], around(v)[1], (13, 0x0b0a_0108, Some((8, (v + 1) << 8 | 9))), (16, 0x5308_7d00, Some((0, v + 1)))];
        assert!(whole(&[&start[..], &[(5, mov(10, 256), Some((10, 256)))], &up(5), &up(6)].concat()).1);
        // mov w9, #7; and twice: add w0, w0, w9; lsr w0, w0, #1, the half of a sum
        let half = |a: u64| [(8, 0x0b09_0000, Some((0, a + 7))), (12, 0x5301_7c00, Some((0, (a + 7) / 2)))];
        assert!(!whole(&[&[(0, mov(0, 5), Some((0, 5))), (4, mov(9, 7), Some((9, 7)))][..], &half(5), &half(6)].concat()).1);
    }

    #[test]
    fn a_character_of_a_number_is_none() {
        // mov w8, #55; sub w0, w8, #48: '7' - '0'; and of 58, which is no digit
        assert_eq!([55, 58].map(|c| whole(&[(0, mov(8, c), Some((8, c.into()))), (4, 0x5100_c100, Some((0, u64::from(c) - 48)))]).1), [false, true]);
        // mov w8, #50; mov w9, #48; sub w0, w8, w9: two numbers; and mov w8, #121; sub w0, w8, #97, of a letter that is in no text
        assert_eq!(whole(&[(0, mov(8, 50), Some((8, 50))), (4, mov(9, 48), Some((9, 48))), (8, 0x4b09_0100, Some((0, 2)))]), (vec![50, 48], true));
        assert_eq!(whole(&[(0, mov(8, 121), Some((8, 121))), (4, 0x5101_8500, Some((0, 24)))]), (vec![121], true));
    }

    #[test]
    fn a_list_of_zeros_says_nothing_of_a_number() {
        // mov w0, #0; add w0, w0, #1
        assert_eq!(whole(&[(0, mov(0, 0), Some((0, 0))), (4, 0x1100_0400, Some((0, 1)))]), (vec![0], false));
    }

    #[test]
    fn a_factor_that_no_trace_lists_is_listed_or_missing() {
        // mov w8, #640; mov w9, #480; mul w8, w8, w9; mov w9, #4; mul w0, w8, w9: by a power of two, it is traced as a shift
        let of = |m: u64| whole(&[(0, mov(8, 640), Some((8, 640))), (4, mov(9, 480), Some((9, 480))), (8, 0x1b09_7d08, Some((8, 307200))), (12, mov(9, m as u32), Some((9, m))), (16, 0x1b09_7d00, Some((0, 307200 * m)))]);
        assert_eq!([of(3), of(4), of(1)], [(vec![640, 480, 3], true), (vec![640, 480, 4], true), (vec![640, 480], true)]);
        // mov w8, #5; str wzr, [sp]; ldr w9, [sp]; mul w0, w8, w9: 0 was not computed from 5
        assert_eq!(whole(&[(0, mov(8, 5), Some((8, 5))), (4, 0xb900_03ff, None), (8, 0xb940_03e9, Some((9, 0))), (12, 0x1b09_7d00, Some((0, 0)))]), (vec![5], false));
        // mov w8, #5; mov w9, #3; lsl w0, w8, w9
        assert_eq!(whole(&[(0, mov(8, 5), Some((8, 5))), (4, mov(9, 3), Some((9, 3))), (8, 0x1ac9_2100, Some((0, 40)))]), (vec![5, 3], true));
    }

    #[test]
    fn what_is_not_known_is_not_whole() {
        assert_eq!([0x1a08_0108, 0x9bc9_7d08, 0x1ac9_4108, 0xf840_8420].map(own), [Own::Unknown; 4], "adc, umulh, crc32b, ldr with a new base");
        assert_eq!([0x0b09_0108, 0x4b09_0108, 0x5ac0_1108, 0x1a89_1108].map(own), [Own::None; 4], "add, sub, clz, csel");
        assert_eq!([0x0b08_0508, 0x0b29_4108, 0x0b29_4508, 0x1a89_1508].map(own), [Own::Number, Own::None, Own::Number, Own::Number], "add of w8 * 2, add of w9, of w9 * 2, csinc");
        assert_eq!([0x1b09_2908, 0x1b09_a908, 0x1ac9_0908, 0x1ac9_2508].map(own), [Own::Factor; 4], "madd, msub, udiv, lsr");
    }
}
