//! In how many bits code that is not optimised calculated. A copy of a part of Task 5o's `cast.rs` (cd6b0b74), word for word, which takes its place when that is joined.

use crate::a64::{decode, Insn};
use crate::bits::{low, taken};
use crate::explain::Step;
use crate::slice::{flags_are_read, result};

/// How many bits the type has that step `i` calculated in, in registers of 4 bytes: by what rustc has right after it in code that is not optimised, to find an overflow, which compares so many bits of
/// the result, or of the two numbers of a subtraction. A number of a shorter type can have anything above it there, and so can the result. `None` where nothing asks.
pub fn checked_in(steps: &[Step], i: usize) -> Option<u32> {
    if flags_are_read(steps, i) { return Some(32); }
    let (step, made) = (&steps[i], result(steps, i)?);
    let word = step.word;
    // umull x8, w9, w10 or smull before mul w9, w9, w10: the upper half says whether 4 bytes hold the product.
    let long = |j: usize| steps[j].word & 0xff60_fc00 == 0x9b20_7c00 && result(steps, j).is_some_and(|all| (all ^ made) & low(32) == 0);
    if word & 0x7fe0_fc00 == 0x1b00_7c00 && (i.saturating_sub(3)..i).any(long) { return Some(32); }
    // The result is put away before that: str w8, [sp, #20].
    let mut at = i + 1;
    while at < i + 3 && matches!(decode(steps.get(at)?.word), Insn::Store { .. }) { at += 1; }
    // and w8, w8, #0xffff
    let mut bits = 32;
    if let Some(run) = steps.get(at).and_then(|s| taken(s.word, s.nzcv, &s.x)).filter(|run| run.first == 0 && matches!(run.len, 8 | 16)) { (bits, at) = (run.len, at + 1); }
    let (compare, then) = (steps.get(at)?, steps.get(at + 1)?);
    let register = |s: &Step, by: u32| match s.word >> by & 31 { 31 => 0, r => s.x[r as usize] };
    let constant = |w: u32| u64::from((w >> 10 & 0xfff) << (12 * (w >> 22 & 1)));
    let (second, width) = match compare.word {
        // subs w8, w8, w9; subs w8, w8, w9, uxth and its like for a byte and with a sign; subs w8, w8, #2
        w if w & 0xffe0_fc00 == 0x6b00_0000 => (register(compare, 16), 32),
        w if w & 0xffe0_5c00 == 0x6b20_0000 => (register(compare, 16), 8 << (w >> 13 & 1)),
        w if w & 0xff80_0000 == 0x7100_0000 => (constant(w), 32),
        _ => return None,
    };
    if then.word & 0xff00_0010 != 0x5400_0000 { return None; }
    let bits = bits.min(width);
    let by_constant = word >> 24 & 0x1f == 0b1_0001;
    let of = if by_constant { constant(word) } else { register(step, 16) };
    let [a, b, made, first, second] = [register(step, 5), of, made, register(compare, 5), second].map(|v| v & low(bits));
    let subtracts = word >> 30 & 1 == 1 && (by_constant || word >> 24 & 0x1f == 0b0_1011);
    let of_result = [first, second].contains(&made) && [first, second].iter().all(|v| [a, b, made].contains(v));
    (of_result || subtracts && [(a, b), (b, a)].contains(&(first, second))).then_some(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOP: u32 = 0xd503_201f;

    /// A window from words and, per step, the registers set before it, with the stack pointer at 0x7000 and the frame pointer 0x100 above it.
    fn win(spec: &[(u32, &[(usize, u64)])]) -> Vec<Step> {
        let mut x = [0u64; 32];
        (x[31], x[29]) = (0x7000, 0x7100);
        spec.iter().enumerate().map(|(i, (word, set))| {
            for &(r, v) in *set { x[r] = v; }
            Step { pc: 0x4000 + 4 * i as u64, word: *word, x, nzcv: 0 }
        }).collect()
    }

    /// `*n as u16 + *k` with 70700 and 1 has 70701 in its register, `low += *n as u16` the other way round, and `*n as u8 - *k` 298 of 300 and 2. rustc compares the bits that the type has.
    #[test]
    fn a_look_for_an_overflow_says_in_how_many_bits_the_sum_was() {
        // add w8, w8, w10, uxth; str w8, [sp, #20]; and w8, w8, #0xffff; subs w8, w8, w9, uxth; b.lo
        let sum = [(0x0b2a_2108u32, &[(8usize, 70_700u64), (9, 70_700), (10, 1)][..]), (0xb900_17e8, &[(8, 70_701)]), (0x1200_3d08, &[]), (0x6b29_2108, &[(8, 5165)]),
                   (0x5400_0163, &[]), (NOP, &[])];
        assert_eq!(checked_in(&win(&sum), 0), Some(16));
        // Another number is compared, or nothing is asked of it.
        assert_eq!(checked_in(&win(&[sum[0], sum[1], sum[2], (0x6b29_2108, &[(8, 5165), (9, 7)]), sum[4], sum[5]]), 0), None);
        assert_eq!(checked_in(&win(&[sum[0], sum[1], sum[2], sum[3], (NOP, &[]), sum[5]]), 0), None);
        // add w9, w9, w8, uxth; str w9, [sp, #16]; uxth w8, w8; subs w8, w8, w9, uxth; b.hi
        let to = [(0x0b28_2129u32, &[(8usize, 1u64), (9, 70_700)][..]), (0xb900_13e9, &[(9, 70_701)]), (0x5300_3d08, &[]), (0x6b29_2108, &[]), (0x5400_0168, &[]), (NOP, &[])];
        assert_eq!(checked_in(&win(&to), 0), Some(16));
        // subs w10, w10, w8, uxtb; str w10, [sp, #20]; uxtb w8, w8; subs w8, w8, w9, uxtb; b.hi
        let less = [(0x6b28_014au32, &[(8usize, 2u64), (9, 300), (10, 300)][..]), (0xb900_17ea, &[(10, 298)]), (0x5300_1d08, &[]), (0x6b29_0108, &[]), (0x5400_0168, &[]), (NOP, &[])];
        assert_eq!(checked_in(&win(&less), 0), Some(8));
        // add w8, w8, w9, sxth; str w8, [sp, #20]; subs w8, w8, w8, sxth; b.ne
        let signed = [(0x0b29_a108u32, &[(8usize, 1u64), (9, 5164)][..]), (0xb900_17e8, &[(8, 5165)]), (0x6b28_a108, &[]), (0x5400_0161, &[]), (NOP, &[])];
        assert_eq!(checked_in(&win(&signed), 0), Some(16));
    }

    /// Of a number of 4 bytes all of them are: `subs w8, w8, w9` of a sum, and of the two numbers of a difference; and `umull` beside a product.
    #[test]
    fn a_look_for_an_overflow_in_4_bytes_is_one_at_all_of_the_register() {
        // add w8, w9, w8; str w8, [sp, #20]; subs w8, w8, w9; b.lo
        let sum = [(0x0b08_0128u32, &[(8usize, 1u64), (9, 70_700)][..]), (0xb900_17e8, &[(8, 70_701)]), (0x6b09_0108, &[]), (0x5400_0163, &[]), (NOP, &[])];
        assert_eq!(checked_in(&win(&sum), 0), Some(32));
        // subs w10, w8, w9; str w10, [sp, #20]; subs w8, w8, w9; b.lo
        let less = [(0x6b09_010au32, &[(8usize, 70_700u64), (9, 1)][..]), (0xb900_17ea, &[(10, 70_699)]), (0x6b09_0108, &[]), (0x5400_0163, &[]), (NOP, &[])];
        assert_eq!(checked_in(&win(&less), 0), Some(32));
        // umull x8, w0, w8; lsr x8, x8, #32; mul w9, w0, w9; str w9, [sp, #4]; cbnz w8
        let product = [(0x9ba8_7c08u32, &[(0usize, 70_700u64), (8, 2), (9, 2)][..]), (0xd360_fd08, &[(8, 141_400)]), (0x1b09_7c09, &[(8, 0)]), (0xb900_07e9, &[(9, 141_400)]),
                       (0x3500_00c8, &[]), (NOP, &[])];
        assert_eq!(checked_in(&win(&product), 2), Some(32));
        assert_eq!(checked_in(&win(&product[2..]), 0), None);
    }
}
