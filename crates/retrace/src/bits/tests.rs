//! The test that decides whether a trace follows a value by its bits. Windows are made up of the instructions that move, mask and compute, and run on this
//! machine's own processor, so what an instruction does is not this file's to say. Then what a window starts with is changed:
//!
//! - all that is not wanted, at once and bit by bit, must leave the wanted part of the result as it was: nothing is missed;
//! - a bit that is wanted must be able to change that part, for some values of the others: nothing foreign is wanted. `MORE_THAN_NEEDED` lists the words where
//!   more is wanted, with the reason.
//!
//! Which side a select took is no part of what its result is made of, so a change that makes one take the other side says nothing.
//!
//! `SEED=<n>` in the environment tries other windows. Of a hundred seeds about twelve report a wanted bit that can matter and was not seen to: it takes two
//! long carries at once, and the search aims at one.
use crate::explain::Step;
use crate::a64::{decode, Insn, Reg};
use crate::explain::{computes_x, Loc};
use crate::slice::{constants, moved, trace_bits, wanted_at_start, Moved};

/// What a window starts with and leaves: registers x0 to x7, and 64 bytes of memory at x9.
#[derive(Clone, PartialEq, Debug)]
#[repr(C)]
struct State { x: [u64; 8], nzcv: u64, mem: [u64; 8] }

/// A page of words that the processor runs.
struct Cpu { page: *mut u32 }

extern "C" {
    fn pthread_jit_write_protect_np(on: libc::c_int);
    fn sys_icache_invalidate(at: *mut libc::c_void, len: usize);
}

const RET: u32 = 0xd65f_03c0;
/// The most words of a window, and how many words apart its copies are, each a word shorter than the next.
const LONGEST: usize = 7;

impl Cpu {
    fn new() -> Cpu {
        // SAFETY: a new anonymous mapping, which nothing else has.
        let page = unsafe { libc::mmap(std::ptr::null_mut(), 0x4000, libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC, libc::MAP_PRIVATE | libc::MAP_ANON | libc::MAP_JIT, -1, 0) };
        assert_ne!(page, libc::MAP_FAILED, "a page to run words from");
        Cpu { page: page.cast() }
    }

    /// Put the first `n` words of the window where `run(n, ..)` finds them, for every `n`.
    fn load(&mut self, words: &[u32]) {
        assert!(words.len() <= LONGEST);
        // SAFETY: the page is this thread's to write between the two calls, and `LONGEST + 1` copies of as many words fit it.
        unsafe {
            pthread_jit_write_protect_np(0);
            for n in 0..=words.len() {
                let at = self.page.add(n * (LONGEST + 1));
                for (i, &w) in words[..n].iter().chain(&[RET]).enumerate() { at.add(i).write(w); }
            }
            pthread_jit_write_protect_np(1);
            sys_icache_invalidate(self.page.cast(), 4 * (LONGEST + 1) * (LONGEST + 1));
        }
    }

    /// What the first `n` words leave of `s`.
    fn run(&self, n: usize, s: &mut State) {
        let base = s.mem.as_mut_ptr();
        // SAFETY: the words are `window`'s: they write x0 to x7, v0 to v3, the flags and the 64 bytes at x9, and end in `ret`.
        unsafe {
            std::arch::asm!(
                "ldr x12, [x10, #64]", "msr nzcv, x12", "movi v0.2d, #0", "movi v1.2d, #0", "movi v2.2d, #0", "movi v3.2d, #0",
                "ldp x0, x1, [x10]", "ldp x2, x3, [x10, #16]", "ldp x4, x5, [x10, #32]", "ldp x6, x7, [x10, #48]",
                "blr x11",
                "stp x0, x1, [x10]", "stp x2, x3, [x10, #16]", "stp x4, x5, [x10, #32]", "stp x6, x7, [x10, #48]", "mrs x12, nzcv", "str x12, [x10, #64]",
                inout("x10") std::ptr::from_mut(s) => _, inout("x11") self.page.add(n * (LONGEST + 1)) => _, inout("x9") base => _, clobber_abi("C"),
            );
        }
    }
}

impl Drop for Cpu {
    // SAFETY: the mapping `new` made.
    fn drop(&mut self) { unsafe { libc::munmap(self.page.cast(), 0x4000); } }
}

fn seed(n: u64) -> u64 { n + std::env::var("SEED").map_or(0, |s| 100 * s.parse::<u64>().unwrap()) }

/// splitmix64.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u32) -> u32 { (self.next() % u64::from(n)) as u32 }
    fn one_of<T: Copy>(&mut self, of: &[T]) -> T { of[self.below(of.len() as u32) as usize] }
}

/// A word of a window: its kind, the registers it reads and the one it writes (31 for none).
#[derive(Clone, Copy, Debug)]
struct Word { word: u32, kind: &'static str }

/// Kinds of words, each with how to make one of it: from the dice, `sf`, and the registers `d`, `n`, `m` and `a`.
type Make = fn(&mut Dice, u32, [u32; 4]) -> u32;
const KINDS: &[(&str, Make)] = &[
    ("ubfm", |g, sf, r| 0x5300_0000 | (sf * 0x8040_0000) | field(g, sf) | r[1] << 5 | r[0]),
    ("sbfm", |g, sf, r| 0x1300_0000 | (sf * 0x8040_0000) | field(g, sf) | r[1] << 5 | r[0]),
    ("bfm", |g, sf, r| 0x3300_0000 | (sf * 0x8040_0000) | field(g, sf) | r[1] << 5 | r[0]),
    ("extr", |g, sf, r| 0x1380_0000 | (sf * 0x8040_0000) | r[2] << 16 | g.below(32 << sf) << 10 | r[1] << 5 | r[0]),
    ("rotate", |g, sf, r| 0x1380_0000 | (sf * 0x8040_0000) | r[1] << 16 | g.below(32 << sf) << 10 | r[1] << 5 | r[0]),
    ("logical immediate", |g, sf, r| g.one_of(&[0x1200_0000, 0x3200_0000, 0x5200_0000, 0x7200_0000]) | sf << 31 | bitmask(g, sf) | r[1] << 5 | r[0]),
    ("logical", |g, sf, r| g.one_of(&[0x0a00_0000, 0x2a00_0000, 0x4a00_0000, 0x6a00_0000]) | sf << 31 | g.below(4) << 22 | g.below(2) << 21 | r[2] << 16 | amount(g, sf) << 10 | r[1] << 5 | r[0]),
    ("movz", |g, sf, r| g.one_of(&[0x1280_0000, 0x5280_0000]) | sf << 31 | g.below(2 << sf) << 21 | g.below(0x1_0000) << 5 | r[0]),
    ("movk", |g, sf, r| 0x7280_0000 | sf << 31 | g.below(2 << sf) << 21 | g.below(0x1_0000) << 5 | r[0]),
    ("add immediate", |g, sf, r| g.one_of(&[0x1100_0000, 0x5100_0000, 0x3100_0000, 0x7100_0000]) | sf << 31 | g.below(2) << 22 | number(g) << 10 | r[1].min(7) << 5 | r[0]),
    ("add", |g, sf, r| g.one_of(&[0x0b00_0000, 0x4b00_0000, 0x2b00_0000, 0x6b00_0000]) | sf << 31 | g.below(3) << 22 | r[2] << 16 | amount(g, sf) << 10 | r[1] << 5 | r[0]),
    ("add extended", |g, sf, r| g.one_of(&[0x0b20_0000, 0x4b20_0000, 0x2b20_0000, 0x6b20_0000]) | sf << 31 | r[2] << 16 | g.below(8) << 13 | g.below(5) << 10 | r[1].min(7) << 5 | r[0]),
    ("select", |g, sf, r| g.one_of(&[0x1a80_0000, 0x1a80_0400, 0x5a80_0000, 0x5a80_0400]) | sf << 31 | r[2] << 16 | g.below(16) << 12 | r[1] << 5 | r[0]),
    ("reverse", |g, sf, r| (if sf == 1 { g.one_of(&[0xdac0_0000, 0xdac0_0400, 0xdac0_0800, 0xdac0_0c00]) } else { g.one_of(&[0x5ac0_0000, 0x5ac0_0400, 0x5ac0_0800]) }) | r[1] << 5 | r[0]),
    ("count", |g, sf, r| g.one_of(&[0x5ac0_1000, 0x5ac0_1400]) | sf << 31 | r[1] << 5 | r[0]),
    ("divide", |g, sf, r| g.one_of(&[0x1ac0_0800, 0x1ac0_0c00]) | sf << 31 | r[2] << 16 | r[1] << 5 | r[0]),
    ("shift", |g, sf, r| g.one_of(&[0x1ac0_2000, 0x1ac0_2400, 0x1ac0_2800, 0x1ac0_2c00]) | sf << 31 | r[2] << 16 | r[1] << 5 | r[0]),
    ("crc", |g, _, r| (match g.below(4) { 3 => 0x9ac0_4c00, size => 0x1ac0_4000 | size << 10 }) | g.below(2) << 12 | r[2] << 16 | r[1] << 5 | r[0]),
    ("multiply", |g, sf, r| 0x1b00_0000 | sf << 31 | g.below(2) << 15 | r[2] << 16 | r[3] << 10 | r[1] << 5 | r[0]),
    ("multiply long", |g, _, r| g.one_of(&[0x9b20_0000, 0x9ba0_0000]) | g.below(2) << 15 | r[2] << 16 | r[3] << 10 | r[1] << 5 | r[0]),
    ("multiply high", |g, _, r| g.one_of(&[0x9b40_7c00, 0x9bc0_7c00]) | r[2] << 16 | r[1] << 5 | r[0]),
    ("load", |g, _, r| { let (word, size) = g.one_of(&LOADS); word | place(g, size) | 9 << 5 | r[0] }),
    ("store", |g, _, r| { let (word, size) = g.one_of(&[(0x3800_0000, 1), (0x7800_0000, 2), (0xb800_0000, 4), (0xf800_0000, 8)]); word | place(g, size) | 9 << 5 | r[1] }),
    // The forms with an offset that is a multiple of the size.
    ("load", |g, _, r| { let (word, size) = g.one_of(&LOADS); word | 1 << 24 | g.below(32 / size) << 10 | 9 << 5 | r[0] }),
    ("store", |g, _, r| { let (word, size) = g.one_of(&[(0x3900_0000, 1), (0x7900_0000, 2), (0xb900_0000, 4), (0xf900_0000, 8)]); word | g.below(32 / size) << 10 | 9 << 5 | r[1] }),
    ("load pair", |g, _, r| 0x6940_0000 | g.below(7) << 15 | (if r[1] % 8 == r[0] { r[0] ^ 1 } else { r[1] % 8 }) << 10 | 9 << 5 | r[0]),
    ("load pair", |g, sf, r| 0x2940_0000 | sf << 31 | g.below(4) << 15 | (if r[1] % 8 == r[0] { r[0] ^ 1 } else { r[1] % 8 }) << 10 | 9 << 5 | r[0]),
    ("store pair", |g, sf, r| 0x2900_0000 | sf << 31 | g.below(4) << 15 | r[2] << 10 | 9 << 5 | r[1]),
    ("to a vector", |g, sf, r| (if sf == 1 { g.one_of(&[0x9e67_0000, 0x4e08_1c00, 0x4e18_1c00]) } else { g.one_of(&[0x1e27_0000, 0x4e0c_1c00, 0x4e02_1c00, 0x4e07_1c00]) }) | r[1] << 5 | (r[0] % 4)),
    ("from a vector", |g, sf, r| (if sf == 1 { g.one_of(&[0x9e66_0000, 0x4e18_3c00, 0x4e0c_2c00]) } else { g.one_of(&[0x1e26_0000, 0x0e0c_3c00, 0x0e02_3c00, 0x0e07_2c00]) }) | ((r[1] % 4) << 5) | r[0]),
    ("vector load", |g, _, r| { let (word, size) = g.one_of(&[(0x3c40_0000, 1), (0xbc40_0000, 4), (0xfc40_0000, 8), (0x3cc0_0000, 16)]); word | place(g, size) | 9 << 5 | (r[0] % 4) }),
    ("vector store", |g, _, r| { let (word, size) = g.one_of(&[(0x3c00_0000, 1), (0xbc00_0000, 4), (0xfc00_0000, 8), (0x3c80_0000, 16)]); word | place(g, size) | 9 << 5 | (r[1] % 4) }),
];

/// `ldur` and its family, and how many bytes each reads.
const LOADS: [(u32, u32); 9] = [(0x3840_0000, 1), (0x7840_0000, 2), (0xb840_0000, 4), (0xf840_0000, 8), (0x3880_0000, 1), (0x38c0_0000, 1), (0x7880_0000, 2), (0x78c0_0000, 2), (0xb880_0000, 4)];

/// The two numbers of a bit field, both below the register's width.
fn field(g: &mut Dice, sf: u32) -> u32 {
    let (rotate, last) = (g.below(32 << sf), g.below(32 << sf));
    // Half of them are of whole bytes, as an extension, or a member of a struct.
    if g.below(2) == 0 { (rotate & !7) << 16 | (last | 7) << 10 } else { rotate << 16 | last << 10 }
}
/// An immediate of a logical instruction that has a meaning.
fn bitmask(g: &mut Dice, sf: u32) -> u32 {
    loop {
        let (n, rotate, ones) = (if sf == 1 { g.below(2) } else { 0 }, g.below(64), g.below(64));
        let len = 31 - (n << 6 | !ones & 0x3f).leading_zeros().min(31);
        let levels = (1 << len) - 1;
        if n << 6 | !ones & 0x3f != 0 && len >= 1 && ones & levels != levels { return n << 22 | rotate << 16 | ones << 10; }
    }
}
fn amount(g: &mut Dice, sf: u32) -> u32 { match g.below(3) { 0 => 0, 1 => 8 * g.below(4 << sf), _ => g.below(32 << sf) } }
fn number(g: &mut Dice) -> u32 { match g.below(3) { 0 => g.below(8), 1 => 1 << g.below(12), _ => g.below(4096) } }
/// The offset of `size` bytes in the 32 that loads and stores use, half of them where a store of a value may have put it.
fn place(g: &mut Dice, size: u32) -> u32 { (if g.below(2) == 0 { g.below(32 / size) * size } else { g.below(33 - size) }) << 12 }

/// A window of `len` words. `apart`: no word reads a register twice, where the two can cancel out.
fn window(g: &mut Dice, len: usize, kinds: &[(&'static str, Make)], apart: bool) -> Vec<Word> {
    (0..len).map(|_| {
        let (kind, make) = kinds[g.below(kinds.len() as u32) as usize];
        let sf = g.below(2);
        let mut source = || if g.below(12) == 0 { 31 } else { g.below(8) };
        let (mut n, mut m, mut a, mut d) = (source(), source(), source(), g.below(8));
        // Some words read x7 where the zero register is asked for.
        while apart && (n.min(7) == m.min(7) || m.min(7) == a.min(7) || n.min(7) == a.min(7) || [n.min(7), m.min(7), a.min(7)].contains(&d)) { (n, m, a, d) = (g.below(8), g.below(8), g.below(8), g.below(8)); }
        Word { word: make(g, sf, [d, n, m, a]), kind }
    }).collect()
}

/// A window that ends in the register given, and in which each value is read once, so that no two ways it reaches the result by can cancel out: every word but
/// the first reads the one before it, and otherwise only what the window starts with, or a number that the code puts in a register for it: with `constants` in
/// so many of four, and with four there is nothing else. The words are of `kinds`.
fn chain(g: &mut Dice, len: usize, kinds: &[(&'static str, Make)], constants: u32) -> (Vec<Word>, usize) {
    // x0 to x7, each to be read once or written once.
    let mut left: Vec<u32> = (0..8).collect();
    let mut take = |g: &mut Dice| left.swap_remove(g.below(left.len() as u32) as usize);
    let mut last = take(g);
    let mut words = Vec::new();
    let of_code = |g: &mut Dice, d: u32| Word { word: constant(g, d), kind: "constant" };
    if constants == 4 { words.push(of_code(g, last)); }
    for at in 0..len {
        let (kind, make) = kinds[g.below(kinds.len() as u32) as usize];
        // The value goes on in either operand, and in the register it is written to where a word keeps part of that.
        let (beside, sf) = (take(g), g.below(2));
        let regs = match (kind, g.below(2)) {
            ("bfm" | "movk", 0) => [last, beside, 31, 31],
            ("bfm", _) => [beside, last, 31, 31],
            (_, 0) => [last, last, beside, 31],
            _ => [last, beside, last, 31],
        };
        let word = make(g, sf, regs);
        // Not where the word writes the register over: there it would be all that is left.
        if (constants == 4 || regs[1..].contains(&beside) && words.len() + 2 * (len - at) <= LONGEST) && g.below(4) < constants { words.push(of_code(g, beside)); }
        words.push(Word { word, kind });
        last = regs[0];
    }
    (words, last as usize)
}

/// `movz`, `movn` or `orr` from the zero register: numbers as the fields of a struct have them, and as a mask or a sign has.
fn constant(g: &mut Dice, d: u32) -> u32 {
    let sf = g.below(2);
    match g.below(4) {
        0 => 0x1280_0000 | sf << 31 | g.below(2 << sf) << 21 | g.below(0x1_0000) << 5 | d,
        1 => 0x3200_03e0 | sf << 31 | bitmask(g, sf) | d,
        _ => 0x5280_0000 | sf << 31 | g.below(2 << sf) << 21 | (if g.below(2) == 0 { g.below(256) << (8 * g.below(2)) } else { g.below(0x1_0000) }) << 5 | d,
    }
}

const PATTERNS: [u64; 6] = [0, !0, 0x5555_5555_5555_5555, 0xff, 0xffff_ffff, 1 << 63];
fn value(g: &mut Dice) -> u64 {
    match g.below(4) {
        0 => g.one_of(&PATTERNS),
        1 => { let v = u64::from(g.below(300)); if g.below(4) == 0 { v.wrapping_neg() } else { v } }
        2 => { let k = g.below(64); let v = g.one_of(&[u64::MAX << k, !(u64::MAX << k), 1 << k]); if g.below(4) == 0 { v ^ 1 << g.below(64) } else { v } }
        _ => g.next(),
    }
}
fn state(g: &mut Dice) -> State { State { x: std::array::from_fn(|_| value(g)), nzcv: u64::from(g.below(16)) << 28, mem: std::array::from_fn(|_| value(g)) } }

/// A bit of what a window starts with: of register 0 to 7, or of the memory's word 8 to 15.
type Bit = (usize, u32);
fn flip(s: &mut State, (at, bit): Bit) { if at < 8 { s.x[at] ^= 1 << bit } else { s.mem[at - 8] ^= 1 << bit } }

/// The window's steps as the recording would have them.
fn steps(cpu: &Cpu, words: &[Word], from: &State) -> Vec<Step> {
    (0..=words.len()).map(|n| {
        let mut s = from.clone();
        // The addresses in the steps are of `from`, which the caller keeps.
        cpu.run(n, &mut s);
        let mut x = [0; 32];
        x[..8].copy_from_slice(&s.x);
        x[9] = from.mem.as_ptr() as u64;
        Step { pc: 0x4000 + 4 * n as u64, word: words.get(n).map_or(0xd503_201f, |w| w.word), x, nzcv: (s.nzcv >> 28) as u8 }
    }).collect()
}

/// What a trace wants of what the window starts with, for the bits `wanted` of register `reg` after it. `None` when it stopped.
fn traced(steps: &[Step], from: &State, reg: u8, wanted: u64) -> Option<Vec<Bit>> {
    let (registers, memory) = wanted_at_start(steps, steps.len() - 1, reg, wanted)?;
    let mut bits: Vec<Bit> = Vec::new();
    for (r, of) in registers { bits.extend((0..64).filter(|b| of >> b & 1 == 1).map(|b| (usize::from(r), b))); }
    for (byte, of) in memory {
        let at = (byte - from.mem.as_ptr() as u64) as usize;
        bits.extend((0..8).filter(|b| of >> b & 1 == 1).map(|b| (8 + at / 8, 8 * (at % 8) as u32 + b)));
    }
    bits.sort_unstable();
    bits.dedup();
    Some(bits)
}

/// The wanted part of what the window leaves.
fn part(cpu: &Cpu, n: usize, s: &State, reg: usize, wanted: u64) -> u64 { let mut s = s.clone(); cpu.run(n, &mut s); s.x[reg] & wanted }

/// The bits of `from` that change the wanted part of what the window made of it, each alone.
fn matter(cpu: &Cpu, n: usize, from: &State, reg: usize, wanted: u64) -> Vec<Bit> {
    let is = part(cpu, n, from, reg, wanted);
    (0..16).flat_map(|at| (0..64).map(move |b| (at, b))).filter(|&bit| { let mut s = from.clone(); flip(&mut s, bit); part(cpu, n, &s, reg, wanted) != is }).collect()
}

fn shown(words: &[Word], reg: usize, wanted: u64) -> String {
    let of: Vec<String> = words.iter().map(|w| format!("{:#010x} {}", w.word, w.kind)).collect();
    format!("{}; bits {wanted:#x} of x{reg}", of.join("; "))
}

/// A part of a register: whole bytes, as what a store wrote is asked about.
fn some_bytes(g: &mut Dice) -> u64 { let size = g.one_of(&[1, 2, 4, 8]); (u64::MAX >> (64 - 8 * size)) << (8 * size * g.below(8 / size)) }

/// A run of bits, as a member of a C bitfield.
fn some_bits(g: &mut Dice) -> u64 { let at = g.below(64); (u64::MAX >> (63 - g.below(64 - at))) << at }

/// Which side each select of a window took.
fn sides(cpu: &Cpu, words: &[Word], from: &State) -> Vec<bool> {
    let selects = (0..words.len()).filter(|&i| words[i].kind == "select");
    selects.map(|i| { let mut s = from.clone(); cpu.run(i, &mut s); super::holds(words[i].word >> 12 & 15, (s.nzcv >> 28) as u8) }).collect()
}

/// Windows of every length: nothing that matters is missed. Of a wanted part that is made of what is wanted alone, all the rest can be anything.
#[test]
fn what_is_not_wanted_does_not_change_the_wanted_part() {
    let (mut cpu, mut g) = (Cpu::new(), Dice(seed(1)));
    let (mut followed, mut stopped, mut changed) = (0, 0, 0);
    for round in 0..60_000 {
        let words = window(&mut g, 1 + round % LONGEST, KINDS, false);
        cpu.load(&words.iter().map(|w| w.word).collect::<Vec<_>>());
        let (reg, wanted) = (g.below(8) as usize, if round % 2 == 0 { some_bytes(&mut g) } else { some_bits(&mut g) });
        let from = state(&mut g);
        let Some(found) = traced(&steps(&cpu, &words, &from), &from, reg as u8, wanted) else { stopped += 1; continue };
        followed += 1;
        let (is, took) = (part(&cpu, words.len(), &from, reg, wanted), sides(&cpu, &words, &from));
        let keep: Vec<u64> = (0..16).map(|at| found.iter().filter(|b| b.0 == at).fold(0, |all, b| all | 1 << b.1)).collect();
        for _ in 0..6 {
            let mut s = state(&mut g);
            for (at, keep) in keep.iter().enumerate() {
                let (now, was) = if at < 8 { (&mut s.x[at], from.x[at]) } else { (&mut s.mem[at - 8], from.mem[at - 8]) };
                *now = *now & !keep | was & keep;
            }
            // Flags that a select reads are more often the recording's when nothing else is asked of them.
            if g.below(2) == 0 { s.nzcv = from.nzcv; }
            if !took.is_empty() && sides(&cpu, &words, &s) != took { continue; }
            changed += 1;
            assert_eq!(part(&cpu, words.len(), &s, reg, wanted), is, "{}: wanted {found:?}, from {from:?} and {s:?}", shown(&words, reg, wanted));
        }
        // Where a word sets the flags that a select reads, all at once seldom leaves them as they were.
        if round % 10 == 0 || !took.is_empty() && round % 3 == 0 {
            let missed: Vec<Bit> = matter(&cpu, words.len(), &from, reg, wanted).into_iter().filter(|b| !found.contains(b))
                .filter(|&b| { let mut s = from.clone(); flip(&mut s, b); sides(&cpu, &words, &s) == took }).collect();
            assert!(missed.is_empty(), "{}: missed {missed:?} from {from:?}", shown(&words, reg, wanted));
        }
    }
    assert!(stopped * 20 < followed, "{stopped} of {} traces stopped", followed + stopped);
    assert!(changed > 4 * followed, "only {changed} changes of {followed} windows left every select as it was");
}

/// The words where more is wanted than needed, and why.
const MORE_THAN_NEEDED: &[(&str, &str)] = &[
    ("divide", "a bit of a quotient depends on the bits of the dividend above it and on all of the divisor, and all of both is wanted"),
    ("crc", "a remainder's bits each depend on some of the bits, and all are wanted"),
    ("count", "a leading bit decides alone, and all are wanted"),
    ("a sum of a sign", "the copies of a sign bit are one bit, and a sum takes them for as many that can differ"),
    ("a sum of a sum", "two numbers of the code that are added one after the other are one number, and which carries that one leaves is not seen in either"),
];

/// Whether a window has one of those: a shift or an extension with a sign, and a sum of it.
fn sums_a_sign(words: &[Word]) -> bool {
    let signed = |w: &Word| w.kind == "sbfm" || ["add", "logical"].contains(&w.kind) && w.word >> 22 & 3 == 2;
    words.iter().position(signed).is_some_and(|i| words[i..].iter().any(|w| w.kind == "add"))
}

/// Whether a window has the last of those: a sum of what has bits of the code's in it, and a sum of that with more of them.
fn sums_twice(words: &[Word]) -> bool {
    let sums: Vec<usize> = (0..words.len()).filter(|&i| words[i].kind == "add").collect();
    let code = |of: &[Word]| of.iter().any(|w| ["constant", "logical immediate", "movk"].contains(&w.kind));
    sums.windows(2).any(|w| code(&words[..w[0]]) && code(&words[w[0]..w[1]]))
}

/// Give the registers values that make what one of the words leaves a power of two, or one less, as near as they can. A bit reaches one far above it only by
/// a carry through all of those between, and there random values seldom have one.
fn aim(cpu: &Cpu, g: &mut Dice, words: &[Word], s: &mut State) {
    let n = 1 + g.below(words.len() as u32) as usize;
    let reg = (words[n - 1].word & 7) as usize;
    let target = [0u64, 1 << g.below(64)][g.below(2) as usize].wrapping_sub(u64::from(g.below(2)));
    // From the lowest bit up, as a flip in a sum leaves the bits below it alone.
    let off = |s: &State| (part(cpu, n, s, reg, !0) ^ target).reverse_bits();
    let mut least = off(s);
    let first = g.below(8);
    for bit in (0..1 + g.below(3)).flat_map(|k| (0..64).map(move |b| (((first + k) % 8) as usize, b))) {
        flip(s, bit);
        let now = off(s);
        if now < least { least = now } else { flip(s, bit) }
    }
}

/// How many bits differ of all that the words leave, one after the other, from `s` on `cpu` and from `t` on `other`.
fn apart(words: &[Word], (cpu, s): (&Cpu, &State), (other, t): (&Cpu, &State)) -> u32 {
    (1..=words.len()).map(|n| { let reg = (words[n - 1].word & 7) as usize; (part(cpu, n, s, reg, !0) ^ part(other, n, t, reg, !0)).count_ones() }).sum()
}

/// Change `s` so that a difference reaches as far as it can (`reach`), each bit but those of `not` from the lowest up: a carry that the difference starts goes on by one
/// more place with each. That is how it gets to a bit far above it, which random values seldom let it.
fn climb(g: &mut Dice, s: &mut State, not: &dyn Fn(Bit) -> bool, reach: &dyn Fn(&State) -> u32) {
    let (mut most, first) = (reach(s), g.below(8));
    for _ in 0..6 {
        let was = most;
        for other in (0..64).flat_map(|b| (0..8).map(move |k| (((first + k) % 8) as usize, b))).filter(|&other| !not(other)) {
            flip(s, other);
            let now = reach(s);
            // One that makes no difference by itself can with the next, as the two operands of a mask.
            if now >= most { most = now } else { flip(s, other) }
        }
        if most == was { break; }
    }
}

/// The wanted bits that no values of the others make matter, of as many as were tried.
fn idle(cpu: &Cpu, g: &mut Dice, words: &[Word], from: &State, (reg, wanted): (usize, u64), mut left: Vec<Bit>, tries: usize) -> Vec<Bit> {
    for round in 0..tries {
        let Some(&bit) = left.first() else { break };
        let mut s = State { nzcv: from.nzcv, ..state(g) };
        if g.below(4) == 0 { aim(cpu, g, words, &mut s); }
        if round > 300 && round % 10 == 0 { climb(g, &mut s, &|other| other == bit, &|s| { let mut with = s.clone(); flip(&mut with, bit); apart(words, (cpu, s), (cpu, &with)) }); }
        let is = part(cpu, words.len(), &s, reg, wanted);
        left.retain(|&bit| { let mut s = s.clone(); flip(&mut s, bit); part(cpu, words.len(), &s, reg, wanted) == is });
    }
    left
}

fn assert_none_idle(foreign: &std::collections::BTreeMap<String, (usize, String)>) { assert!(foreign.is_empty(), "wanted and cannot matter: {foreign:#?}"); }

/// One word at a time, no register read twice: nothing is wanted that cannot matter.
#[test]
fn a_bit_that_is_wanted_can_change_the_wanted_part() {
    let (mut cpu, mut g) = (Cpu::new(), Dice(seed(2)));
    let exact: Vec<(&str, Make)> = KINDS.iter().filter(|(kind, _)| !MORE_THAN_NEEDED.iter().any(|(more, _)| more == kind)).copied().collect();
    let mut foreign = std::collections::BTreeMap::new();
    for round in 0..40_000 {
        let words = window(&mut g, 1, &exact, true);
        if sums_a_sign(&words) { continue; }
        cpu.load(&[words[0].word]);
        let reg = (words[0].word & 7) as usize;
        let (wanted, from) = (if round % 2 == 0 { some_bytes(&mut g) } else { some_bits(&mut g) }, state(&mut g));
        let Some(found) = traced(&steps(&cpu, &words, &from), &from, reg as u8, wanted) else { continue };
        let left = idle(&cpu, &mut g, &words, &from, (reg, wanted), found, 30_000);
        if !left.is_empty() { foreign.entry(words[0].kind.to_string()).or_insert_with(|| (0, format!("{}: {left:?}", shown(&words, reg, wanted)))).0 += 1; }
    }
    assert_none_idle(&foreign);
}

/// The words that put fields in a register and take them out.
const PACKING: [&str; 9] = ["ubfm", "sbfm", "bfm", "extr", "logical immediate", "logical", "movk", "add", "reverse"];

/// The same over several of them in a row, as a struct in a register is put together and taken apart, of fields that are read and of fields that the code has.
#[test]
fn a_bit_that_is_wanted_through_several_words_can_change_the_wanted_part() {
    let (mut cpu, mut g) = (Cpu::new(), Dice(seed(3)));
    let packing: Vec<(&str, Make)> = KINDS.iter().filter(|(kind, _)| PACKING.contains(kind)).copied().collect();
    let mut foreign = std::collections::BTreeMap::new();
    for round in 0..40_000 {
        let (words, reg) = chain(&mut g, 2 + round % 3, &packing, if round % 4 == 0 { 0 } else { 2 });
        if sums_a_sign(&words) || sums_twice(&words) { continue; }
        cpu.load(&words.iter().map(|w| w.word).collect::<Vec<_>>());
        let (wanted, from) = (if round % 2 == 0 { some_bytes(&mut g) } else { some_bits(&mut g) }, state(&mut g));
        let Some(found) = traced(&steps(&cpu, &words, &from), &from, reg as u8, wanted) else { continue };
        let left = idle(&cpu, &mut g, &words, &from, (reg, wanted), found, 4_000);
        if !left.is_empty() { foreign.entry(words.iter().map(|w| w.kind).collect::<Vec<_>>().join(", ")).or_insert_with(|| (0, format!("{}: {left:?}", shown(&words, reg, wanted)))).0 += 1; }
    }
    assert_none_idle(&foreign);
}

/// What `moved` says of the last word of a window: the bytes were in the other register, and are the same whatever the window starts with; and where they are
/// fewer than were asked about, they are the same number.
#[test]
fn what_a_word_only_moved_is_what_was_there() {
    let (mut cpu, mut g) = (Cpu::new(), Dice(seed(4)));
    let (mut same, mut above, mut fewer) = (0, 0, 0);
    // Numbers of fewer bytes, below zero and not, which are what is widened.
    let numbers = |g: &mut Dice| {
        let mut s = state(g);
        for x in &mut s.x { let by = g.one_of(&[0, 32, 48, 56]); *x = if g.below(2) == 0 { *x << by >> by } else { ((*x << by) as i64 >> by) as u64 } }
        s
    };
    for round in 0..20_000 {
        let words = window(&mut g, 1 + round % 3, KINDS, false);
        let last = words.len() - 1;
        let word = words[last].word;
        // The words that write the register: neither a load nor a store, nor one that writes a vector register of the number.
        if !(matches!(decode(word), Insn::Mov { rd: Reg::X(_), .. }) || decode(word) == Insn::Other && computes_x(word, (word & 7) as u8)) { continue; }
        cpu.load(&words.iter().map(|w| w.word).collect::<Vec<_>>());
        let (r, size) = ((word & 7) as usize, g.one_of(&[1u64, 2, 4, 8]));
        let to = Loc { reg: Reg::X(r as u8), off: u64::from(g.below((9 - size) as u32)) };
        let mut from = numbers(&mut g);
        let ran = steps(&cpu, &words, &from);
        let Moved::From(Loc { reg: Reg::X(source), off }, n) = moved(&ran, last, to, size, false) else { continue };
        let (source, bytes) = (usize::from(source), |v: u64, off: u64, n: u64| v >> (8 * off) & (u64::MAX >> (64 - 8 * n)));
        let (before, after) = (ran[last].x[source], ran[last + 1].x[r]);
        let said = format!("{}: {n} bytes from byte {off} of x{source}, for {size} from byte {}, from {from:?}", shown(&words, r, 0), to.off);
        assert_eq!(bytes(before, off, n), bytes(after, to.off, n), "{said}");
        for _ in 0..20 {
            from.x = numbers(&mut g).x;
            let ran = steps(&cpu, &words, &from);
            assert_eq!(bytes(ran[last].x[source], off, n), bytes(ran[last + 1].x[r], to.off, n), "and from {from:?}: {said}");
        }
        if n == size { same += 1; if off != to.off { above += 1; } continue; }
        fewer += 1;
        let signed = |v: u64, size: u64| ((v << (64 - 8 * size)) as i64) >> (64 - 8 * size);
        let (whole, part) = (bytes(after, to.off, size), bytes(before, off, n));
        // What the register had above them, which the word left behind, is of the number too.
        let (rest, below_zero) = (before >> (8 * off), before as i64 >> (8 * off));
        assert!(whole == part && rest == part || signed(whole, size) == signed(part, n) && (rest == part || below_zero == signed(part, n)), "another number: {said}");
    }
    assert!(same > 300 && above > 30 && fewer > 30, "{same} moved, {above} of them up, and {fewer} widened");
}

/// The same of a value that is made of numbers of the code alone: each that a trace lists has a 1 in the bits it is listed for that can change the wanted part, for
/// some values of the others. One that has none there is not listed where an `orr` or `eor` puts it beside another number.
#[test]
fn a_constant_that_is_listed_can_change_the_wanted_part() {
    let (mut cpu, mut without, mut g, mut listed) = (Cpu::new(), Cpu::new(), Dice(seed(4)), 0);
    let packing: Vec<(&str, Make)> = KINDS.iter().filter(|(kind, _)| PACKING.contains(kind) && !["movk", "sbfm"].contains(kind)).copied().collect();
    let mut foreign = std::collections::BTreeMap::new();
    for round in 0..40_000 {
        let (words, reg) = chain(&mut g, 1 + round % 3, &packing, 4);
        // Bits that a word itself makes what they are, whatever the number has there: by an immediate, by a 0 that it turns around, and by the zeros of a shift in a mask.
        let (how, amount) = (|w: &Word| w.word >> 29 & 3, |w: &Word| w.word >> 10 & 63);
        if words.iter().any(|w| match w.kind { "logical immediate" => [1, 2].contains(&how(w)), "logical" => w.word >> 21 & 1 == 1 || [0, 3].contains(&how(w)) && amount(w) != 0, _ => false }) { continue; }
        // Copies of a sign, and carries: `MORE_THAN_NEEDED` and the test above.
        if words.iter().any(|w| ["logical", "add"].contains(&w.kind) && w.word >> 22 & 3 == 2) { continue; }
        let sum = words.iter().any(|w| w.kind == "add");
        cpu.load(&words.iter().map(|w| w.word).collect::<Vec<_>>());
        // The same words without the numbers, which are in the registers from the start.
        without.load(&words.iter().map(|w| if w.kind == "constant" { 0xd503_201f } else { w.word }).collect::<Vec<_>>());
        let (wanted, from) = (if round % 2 == 0 { some_bytes(&mut g) } else { some_bits(&mut g) }, state(&mut g));
        let steps = steps(&cpu, &words, &from);
        let trace = trace_bits(&steps, words.len(), reg as u8, wanted);
        for c in constants(&steps, &trace).into_iter().filter(|c| words[c.at].kind == "constant") {
            let d = (words[c.at].word & 31) as usize;
            let number = steps[c.at + 1].x[d];
            let ones: Vec<Bit> = (0..64).filter(|b| number & trace.parts.get(&c.at).copied().unwrap_or(!0) & 1 << b != 0).map(|b| (d, b)).collect();
            listed += 1;
            // The word that reads it: the first number is that of the first word that computes, after the one beside it.
            let at = if c.at == 0 { 2 } else { c.at + 1 };
            let (w, of) = (words[at].word, trace.parts.get(&c.at).copied().unwrap_or(!0));
            let puts = words[at].kind == "logical" && [1, 2].contains(&(w >> 29 & 3));
            // Of two that are both 0 there, either can be the one: the bits where the word puts the part.
            let by = w >> 10 & 63;
            let there = if (w >> 5 & 31) as usize == d { of } else { match (w >> 22 & 3, w >> 31) { (0, _) => of << by, (1 | 2, _) => of >> by, (_, 1) => of.rotate_right(by), _ => u64::from((of as u32).rotate_right(by)) } };
            let put = steps[at + 1].x[(w & 31) as usize] & there;
            let matters = if ones.is_empty() { number == 0 || put == 0 || !puts } else { sum ||
                (0..500).any(|round| {
                    let mut s = State { nzcv: from.nzcv, ..state(&mut g) };
                    s.x[d] = number;
                    let bit = g.one_of(&ones);
                    if round > 20 && round % 5 == 0 { climb(&mut g, &mut s, &|other| other.0 == d, &|s| { let mut with = s.clone(); flip(&mut with, bit); apart(&words, (&without, s), (&without, &with)) }); }
                    let is = part(&without, words.len(), &s, reg, wanted);
                    ones.iter().any(|&bit| { let mut s = s.clone(); flip(&mut s, bit); part(&without, words.len(), &s, reg, wanted) != is })
                })
            };
            if !matters { foreign.entry(words.iter().map(|w| w.kind).collect::<Vec<_>>().join(", ")).or_insert_with(|| (0, format!("{}: word {} for {:#x}, which has {number:#x} there", shown(&words, reg, wanted), c.at, trace.parts.get(&c.at).copied().unwrap_or(!0)))).0 += 1; }
        }
    }
    assert_none_idle(&foreign);
    assert!(listed > 5_000, "only {listed} constants were listed");
}

/// How far a sign is shifted does not matter to it: `asr x0, x1, x2` and `asr w0, w1, w2`, of which the last bit is wanted, or that and the one below it.
#[test]
fn the_sign_of_an_arithmetic_shift_does_not_need_its_amount() {
    let mut x = [0; 32];
    (x[1], x[2]) = (0x8000_0000_8000_0000, 4);
    let regs = |word, wanted| super::needs(word, 0, &x, wanted, &mut |_| super::Known::default()).unwrap().regs;
    assert_eq!([regs(0x9ac2_2820, 1 << 63), regs(0x1ac2_2820, 1 << 31)], [vec![(1, 1 << 63)], vec![(1, 1 << 31)]]);
    assert_eq!(regs(0x9ac2_2820, 3 << 62), [(1, 1 << 63), (2, 63)]);
}

/// Bits that a word hands on are those of its result, as many places higher as it says: with one of them flipped the result has that one flipped and no
/// other. Where the word computes, its operands are numbers of their own, and their bits have no place in the result.
#[test]
fn bits_that_are_handed_on_are_where_they_are_said_to_be_in_the_result() {
    let (mut cpu, mut g) = (Cpu::new(), Dice(seed(4)));
    let kinds: Vec<(&str, Make)> = KINDS.iter().filter(|(kind, _)| !kind.contains("load") && !kind.contains("store") && !kind.contains("vector")).copied().collect();
    let mut handed = std::collections::BTreeMap::new();
    for round in 0..20_000 {
        let words = window(&mut g, 1, &kinds, true);
        cpu.load(&[words[0].word]);
        let (from, to) = (state(&mut g), (words[0].word & 7) as usize);
        let wanted = if round % 2 == 0 { some_bytes(&mut g) } else { some_bits(&mut g) };
        let step = &steps(&cpu, &words, &from)[0];
        let Some(made) = super::needs(step.word, step.nzcv, &step.x, wanted, &mut |_| super::Known::default()) else { continue };
        for (read, by) in made.reads.iter().filter_map(|r| r.moved.map(|by| (r, by))) {
            let is = part(&cpu, 1, &from, to, wanted);
            for b in (0..64).filter(|b| read.bits >> b & 1 == 1) {
                let mut s = from.clone();
                flip(&mut s, (usize::from(read.reg), b));
                let (changed, at) = (part(&cpu, 1, &s, to, wanted) ^ is, b as i32 + by);
                // The last bit of a sign that is extended is in all of the places above it as well.
                assert!(changed != 0 && (at > 63 || changed & (1u64 << at).wrapping_sub(1) == 0) && (at > 63 || changed >> at & 1 == 1 || wanted >> at & 1 == 0),
                        "{}: bit {b} of x{} is said to be bit {at} and changes {changed:#x}", shown(&words, to, wanted), read.reg);
                *handed.entry(words[0].kind).or_insert(0) += 1;
            }
        }
    }
    let kinds: Vec<&str> = handed.keys().copied().collect();
    assert_eq!(kinds, ["add", "add extended", "add immediate", "bfm", "extr", "logical", "logical immediate", "movk", "multiply", "multiply long", "rotate", "sbfm", "select", "shift", "ubfm"]);
}

/// Two members of a struct that lie in one register are two operands of a sum of them, and one number that was read in two halves is one.
#[test]
fn an_operand_is_what_a_word_computes_with_and_not_what_it_puts_together() {
    let reads = |word: u32, wanted: u64, known: &dyn Fn(u8) -> super::Known| -> Vec<(u8, u64, Option<i32>)> {
        super::needs(word, 0, &[0; 32], wanted, &mut |r| known(r)).unwrap().reads.iter().map(|r| (r.reg, r.bits, r.moved)).collect()
    };
    let nothing = |_| super::Known::default();
    let bytes = |_| super::Known::default().within(8);
    assert_eq!(reads(0x0b48_2100, 0xff, &nothing), [(8, 0xff, None), (8, 0xff00, None)], "add w0, w8, w8, lsr #8");
    assert_eq!(reads(0x2a09_2100, 0xffff, &bytes), [(8, 0xff, Some(0)), (9, 0xff, Some(8))].map(|(r, _, m)| (r, if m == Some(0) { 0xffff } else { 0xff }, m)), "orr w0, w8, w9, lsl #8, of two bytes");
    assert_eq!(reads(0x0b09_2100, 0xff00, &bytes), [(9, 0xff, Some(8))], "add w0, w8, w9, lsl #8 puts the byte there where nothing carries");
    assert_eq!(reads(0x2a09_0100, 0xffff, &nothing), [(8, 0xffff, None), (9, 0xffff, None)], "orr w0, w8, w9, of two numbers");
    assert_eq!(reads(0x5210_0500, 0xffff_ffff, &nothing), [(8, 0xffff_ffff, None)], "eor w0, w8, #0x30000");
    // add w0, w8, #0x300, by the byte below what is added to, and by that byte
    assert_eq!([reads(0x110c_0100, 0xff, &nothing), reads(0x110c_0100, 0xff00, &nothing)], [[(8, 0xff, Some(0))], [(8, 0xff00, None)]]);
    // add w0, w8, w9 with 14 << 24 in w9: the low half of the sum is all w8's, and the last byte has both
    let day = |r| if r == 9 { super::Known { zeros: !0xe00_0000, ones: 0xe00_0000 } } else { super::Known::default() };
    assert_eq!([reads(0x0b09_0100, 0xffff, &day), reads(0x0b09_0100, 0xff00_0000, &day)], [vec![(8, 0xffff, Some(0))], vec![(8, 0xff00_0000, None), (9, 0xff00_0000, None)]]);
    // and with the 0 that the code put in w9
    let zero = |r| if r == 9 { super::Known { zeros: !0, ones: 0 } } else { super::Known::default() };
    assert_eq!(reads(0x0b09_0100, 0xff, &zero), [(8, 0xff, Some(0)), (9, 0xff, None)]);
    // mul w0, w8, w9 of a byte and 0x01010101 is four copies of the byte, and of a number that is no byte a product
    let copies = |r| if r == 9 { super::Known { zeros: !0x0101_0101, ones: 0x0101_0101 } } else { super::Known::default().within(8) };
    assert_eq!(reads(0x1b09_7d00, 0xff_0000, &copies), [(8, 0xff, Some(16))]);
    let longer = |r| if r == 9 { copies(r) } else { super::Known::default().within(9) };
    assert_eq!(reads(0x1b09_7d00, 0xff_0000, &longer), [(8, 0xff_ffff, None), (9, 0xff_ffff, None)]);
    // orr w0, w8, w9 of a 5 and of a 0 that the code put beside it, where the 5 is; and two zeros, of which either can be the one
    let five = |r| super::Known::word(if r == 9 { 5 } else { 0x700 });
    assert_eq!(reads(0x2a09_0100, 0xff, &five), [(9, 0xff, Some(0))]);
    assert_eq!(reads(0x2a09_0100, 0xff_0000, &five), [(8, 0xff_0000, Some(0)), (9, 0xff_0000, Some(0))]);
    // and w0, w8, #1 of a byte: that the bits above the first are 0 is the mask's doing
    assert_eq!(reads(0x1200_0100, 0xffff_ffff, &bytes), [(8, 1, Some(0))]);
}

/// Bits that the code cleared and then set are its own, by an `eor` as by an `orr`; and an `eor` of a number of the program's is a computation.
#[test]
fn an_instruction_that_sets_bits_in_a_cleared_place_has_them() {
    let cleared = |_| super::Known { zeros: 0x7f_8000, ones: 0 };
    let fixed = |known: &dyn Fn(u8) -> super::Known| super::needs(0x520d_0908, 0, &[0; 32], 0x7f_8000, &mut |r| known(r)).unwrap().fixed;
    let set = |_| super::Known { zeros: 0x7f_0000, ones: 0x8000 };
    assert_eq!([fixed(&cleared), fixed(&set), fixed(&|_| super::Known::default())], [true, true, false], "eor w8, w8, #0x380000");
}

/// What a select takes is no doing of the code's, whatever it takes: the 0 that `csel w0, w8, w9, ne` took is there by the comparison.
#[test]
fn what_a_select_took_is_not_known_by_the_code() {
    let zero = &mut |_: u8| super::Known::word(0);
    for nzcv in [0, 4] { assert_eq!(super::known_of(0x1a89_1100, nzcv, zero).all(), super::Known::default().within(32).all()); }
    // orr w0, w8, w9
    assert_eq!(super::known_of(0x2a09_0100, 0, zero).all(), !0);
}

/// The first of the copies of a sign is one like the others.
#[test]
fn a_copy_of_a_sign_is_made_of_the_sign() {
    // sxtb w0, w1
    for wanted in [1 << 7, 1 << 8, 1 << 31, 3 << 8] {
        let made = super::needs(0x1300_1c20, 0, &[0; 32], wanted, &mut |_| super::Known::default()).unwrap();
        assert_eq!(made.reads.iter().map(|r| (r.reg, r.bits)).collect::<Vec<_>>(), [(1, 0x80)], "{wanted:#x}");
    }
}

/// The bits that a step took out of a register, down to the lowest of its result: and w9, w0, #0xff; lsr w8, w0, #4; ubfx w8, w0, #8, #8; sxtb w8, w0; and udiv w8, w0, w9 of a w9 of 16. A mask
/// of the upper bits leaves the number where it lies, asr of a number below 0 is no quotient, and a division by 10 takes no bits.
#[test]
fn the_bits_that_a_step_took_out() {
    let mut x = [0u64; 32];
    (x[0], x[9]) = (300, 16);
    let run = |first, len, signed| Some(super::Run { reg: 0, first, len, signed });
    assert_eq!([0x1200_1c09, 0x5304_7c08, 0x5308_3c08, 0x1300_1c08, 0x1ac9_0808].map(|w| super::taken(w, 0, &x)), [run(0, 8, false), run(4, 28, false), run(8, 8, false), run(0, 8, true), run(4, 28, false)]);
    x[9] = 10;
    assert_eq!([0x121c_6c08, 0x1ac9_0808].map(|w| super::taken(w, 0, &x)), [None, None]);
    // sdiv w8, w0, w9 by 16: of 300, and of -300, which it does not round down.
    x[9] = 16;
    assert_eq!(super::taken(0x1ac9_0c08, 0, &x), run(4, 28, false));
    x[0] = 0xffff_fed4;
    assert_eq!(super::taken(0x1ac9_0c08, 0, &x), None);
}
