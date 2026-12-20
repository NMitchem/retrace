//! A backward trace over the instructions of a replayed window: which memory a value was computed from.
//!
//! `explain` follows a value through copies. Where an instruction computed it, the value has no single source, and this
//! module goes on from there: it walks the window backwards from the value, keeping for each register the bytes whose
//! origin is still wanted, and ends when every one of them is accounted for. A byte comes from a constant in the code
//! (a `movz`, a store of the zero register), from memory a load read that nothing earlier in the window wrote (an
//! input), or is still wanted when the window begins. A spill and its reload are the same value, so a store inside the
//! window explains a later load; a load's address is not an input, it is traced on its own with `address_seed`.
//!
//! What it cannot follow it says so. An instruction that writes a wanted register, or bytes of memory the trace is
//! following, and that neither `decode` nor `sources` has a rule for ends the trace at that step: skipping it would
//! pass the value on to an older writer and name a line the value did not come from. One that writes memory the trace
//! does not follow (a lock word in `malloc`, say) is stepped past.

// Task 5 of M67 reads all of this; until it does, the binary calls only what the tests do.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::a64::{decode, effective_address, writes_back, Addr, Insn, Reg};
use crate::explain::{computes_v, computes_x, laid_out, loads_v, loads_x, Step};

/// Bytes `lo..hi` of `reg`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Live { pub reg: Reg, pub lo: u64, pub hi: u64 }

/// Memory the value was computed from: loaded at step `at`, written by nothing earlier in the window. `float`: into a
/// SIMD&FP register of 4 or 8 bytes that arithmetic read as a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input { pub addr: u64, pub size: u64, pub at: usize, pub float: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Every register is accounted for.
    Done,
    /// Still wanted at the window's start. The inputs found so far were not written inside the window, but something
    /// before it may have: to go further, trace again over a longer window from the same seed.
    Window(Vec<Live>),
    /// The instruction at this step writes a wanted register in a way this has no rule for, so the value cannot be
    /// followed past it.
    Unfollowed { at: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    /// Last loaded first; one entry for memory loaded twice with nothing written between.
    pub inputs: Vec<Input>,
    /// The steps of arithmetic the value passed through, last to first. A copy is not arithmetic; a load or store that
    /// updates its base register is.
    pub trail: Vec<usize>,
    /// `adr` and `adrp` steps reached, last to first: the address came from a constant in the code. They are not in
    /// `trail`.
    pub bases: Vec<usize>,
    pub end: End,
}

/// The general registers (0..=30) an integer data-processing word reads; `None` when the word is not one this follows.
/// The stack pointer and the zero register are no value to follow and are left out. A conditional select reads the
/// source its condition takes, by `nzcv` (N, Z, C, V as bits 3 to 0). Add and subtract with carry read a flag whose own
/// operands are not followed, so they are not followed either.
pub fn sources(word: u32, nzcv: u8) -> Option<Vec<u8>> {
    let (rd, rn, rm, ra) = ((word & 31) as u8, ((word >> 5) & 31) as u8, ((word >> 16) & 31) as u8, ((word >> 10) & 31) as u8);
    let v = match (word >> 24) & 0x1f {
        0b10000 => vec![], // adr, adrp
        0b10001 => vec![rn], // add, sub, adds, subs (immediate)
        0b10010 => match (word >> 23) & 1 {
            0 => vec![rn], // and, orr, eor, ands (immediate)
            _ => match (word >> 29) & 3 {
                0 | 2 => vec![], // movn, movz
                3 => vec![rd], // movk keeps the other 48 bits
                _ => return None,
            },
        },
        0b10011 => match (word >> 23) & 1 {
            0 => if (word >> 29) & 3 == 1 { vec![rn, rd] } else { vec![rn] }, // bfm keeps the bits it does not insert; sbfm, ubfm
            _ => vec![rn, rm], // extr
        },
        0b01010 | 0b01011 => vec![rn, rm], // logical, add and subtract (shifted or extended register)
        0b11010 => match (word >> 21) & 7 {
            // csel, csinc, csinv, csneg
            0b100 if word & 0x2000_0000 == 0 && word & 0x800 == 0 => vec![if holds((word >> 12) & 0xf, nzcv) { rn } else { rm }],
            // one source: rbit, rev, clz; the pointer-authentication forms read the register they sign as well
            0b110 if word & 0x4000_0000 != 0 => if rm == 1 { vec![rd, rn] } else { vec![rn] },
            0b110 => vec![rn, rm], // udiv, sdiv, shifts, crc32, pacga
            _ => return None,
        },
        0b11011 => vec![rn, rm, ra], // madd, msub, smaddl, umulh, ...; the unused ra field is the zero register
        _ => return None,
    };
    let mut out: Vec<u8> = Vec::with_capacity(v.len());
    for r in v { if r != 31 && !out.contains(&r) { out.push(r); } }
    Some(out)
}

/// Whether condition code `cond` holds under flags `nzcv`.
fn holds(cond: u32, nzcv: u8) -> bool {
    let (n, z, c, v) = (nzcv & 8 != 0, nzcv & 4 != 0, nzcv & 2 != 0, nzcv & 1 != 0);
    let base = match cond >> 1 { 0 => z, 1 => c, 2 => n, 3 => v, 4 => c && !z, 5 => n == v, 6 => n == v && !z, _ => true };
    if cond & 1 == 1 && cond != 0xf { !base } else { base }
}

/// The address registers of the load at `step`: its base and, for a register offset, its index. Not the stack pointer.
pub fn address_seed(step: &Step) -> Vec<Live> {
    let Insn::Load { base, addr, .. } = decode(step.word) else { return Vec::new() };
    let mut out = Vec::new();
    if base != 31 { out.push(Live { reg: Reg::X(base), lo: 0, hi: 8 }); }
    if let Addr::Reg { rm, extend, .. } = addr {
        // A 32-bit index (uxtw, sxtw) is the low half of its register.
        if rm != 31 { out.push(Live { reg: Reg::X(rm), lo: 0, hi: if extend == 2 || extend == 6 { 4 } else { 8 } }); }
    }
    out
}

/// What step `i` left in the register it wrote: the destination of an arithmetic word, a move or a single-register load;
/// the base register of a load or store that updates it. `None` when the step has no such register, or no step follows it.
pub fn result(steps: &[Step], i: usize) -> Option<u64> {
    let word = steps.get(i)?.word;
    let next = steps.get(i + 1)?;
    let insn = decode(word);
    let rd = match &insn {
        Insn::Load { base, .. } | Insn::Store { base, .. } if writes_back(&insn) => *base,
        Insn::Load { regs, .. } => match regs.as_slice() { [(Reg::X(r), _)] => *r, _ => return None },
        Insn::Mov { rd: Reg::X(r), .. } => *r,
        Insn::Other if computes_x(word, (word & 31) as u8) => (word & 31) as u8,
        _ => return None,
    };
    (rd != 31).then(|| next.x[rd as usize])
}

/// The first step of `trail`, in the order they ran, whose result is not `expected`. `None` when every result is, and
/// when a result that cannot be read comes before any that differs: which step changed the value is then not known.
pub fn first_change(steps: &[Step], trail: &[usize], expected: u64) -> Option<usize> {
    for &i in trail.iter().rev() {
        match result(steps, i) {
            Some(v) if v == expected => {}
            Some(_) => return Some(i),
            None => return None,
        }
    }
    None
}

/// Inputs whose memory is one run, joined: address, length. Ordered by address; touching or overlapping inputs are one.
pub fn joined(inputs: &[Input]) -> Vec<(u64, u64)> {
    let mut runs: Vec<(u64, u64)> = inputs.iter().map(|i| (i.addr, i.size)).collect();
    runs.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (addr, size) in runs {
        match out.last_mut() {
            Some((a, n)) if addr <= a.saturating_add(*n) => *n = (*n).max(addr.saturating_add(size) - *a),
            _ => out.push((addr, size)),
        }
    }
    out
}

/// Trace `seed` back from just before step `end`: the registers hold what they held after step `end - 1`. To trace the
/// value an instruction at step `i` computed, pass `i + 1` and the register it wrote, so that step `i` is in the trail.
pub fn trace_back(steps: &[Step], end: usize, seed: &[Live]) -> Trace {
    let mut s = Slice::default();
    for l in seed { s.want(key(l.reg), l.lo, l.hi); }
    let mut stopped = None;
    for i in (0..end.min(steps.len())).rev() {
        // Nothing wanted and no memory left to explain: the rest of the window cannot change the answer.
        if s.live.is_empty() && s.mem.is_empty() { break; }
        if s.step(steps, i).is_err() { stopped = Some(i); break; }
    }
    let how = match stopped {
        Some(at) => End::Unfollowed { at },
        None if s.live.is_empty() => End::Done,
        None => End::Window(s.live.iter().map(|(&k, &(lo, hi))| Live { reg: reg(k), lo, hi }).collect()),
    };
    s.finish(how)
}

/// Registers share one map: 0..=30 for X, 32..=63 for V. 31 is the stack pointer or the zero register and is never wanted.
fn key(r: Reg) -> u8 { match r { Reg::X(n) => n, Reg::V(n) => 32 + n } }
fn reg(k: u8) -> Reg { if k < 32 { Reg::X(k) } else { Reg::V(k - 32) } }

/// Memory a load read and nothing seen so far explains. `number`: it went into a SIMD&FP register that arithmetic read as a
/// number, which a store of that register passes on to the register that was stored.
#[derive(Clone, Copy)]
struct Pend { input: Input, number: bool }

/// The instruction cannot be followed.
struct Stop;

#[derive(Default)]
struct Slice {
    /// Register key to the bytes of it that are wanted.
    live: BTreeMap<u8, (u64, u64)>,
    /// SIMD&FP registers whose wanted bytes were moved into a general register as a number.
    number: BTreeSet<u8>,
    mem: Vec<Pend>,
    /// Memory a system call may have written after the load that read it: it stays an input, and no older store
    /// explains it.
    settled: Vec<Input>,
    trail: Vec<usize>,
    bases: Vec<usize>,
}

impl Slice {
    fn want(&mut self, k: u8, lo: u64, hi: u64) {
        let hi = hi.min(if k < 32 { 8 } else { 16 });
        if k == 31 || lo >= hi { return; }
        let e = self.live.entry(k).or_insert((lo, hi));
        *e = (e.0.min(lo), e.1.max(hi));
    }

    /// A store wrote `lo..hi` from `reg`: it explains the wanted memory it covers, and what it wrote is now wanted of `reg`.
    fn explain(&mut self, lo: u64, hi: u64, reg: Reg) {
        for m in std::mem::take(&mut self.mem) {
            let (a, b) = (m.input.addr, m.input.addr.saturating_add(m.input.size));
            if b <= lo || a >= hi { self.mem.push(m); continue; }
            let (l, h) = (a.max(lo), b.min(hi));
            // The zero register wrote zeros, a constant: `want` takes no interest in register 31.
            self.want(key(reg), l - lo, h - lo);
            if m.number && matches!(reg, Reg::V(_)) { self.number.insert(key(reg)); }
            self.keep_outside(m, l, h);
        }
    }

    /// The kernel may have written any of the memory the pending loads read: they stay inputs, and no older store explains them.
    fn settle_all(&mut self) {
        self.settled.extend(self.mem.drain(..).map(|m| m.input));
    }

    /// Whether any pending load read memory in `lo..hi`.
    fn follows(&self, lo: u64, hi: u64) -> bool {
        self.mem.iter().any(|m| m.input.addr < hi && m.input.addr.saturating_add(m.input.size) > lo)
    }

    /// What of `m` lies outside `l..h` stays wanted.
    fn keep_outside(&mut self, m: Pend, l: u64, h: u64) {
        let (a, b) = (m.input.addr, m.input.addr.saturating_add(m.input.size));
        if a < l { self.mem.push(Pend { input: Input { size: l - a, ..m.input }, ..m }); }
        if h < b { self.mem.push(Pend { input: Input { addr: h, size: b - h, ..m.input }, ..m }); }
    }

    /// A load or store that updates its base register computes it, from itself.
    fn base_updated(&mut self, insn: &Insn, base: u8, i: usize) {
        if writes_back(insn) && base != 31 && self.live.contains_key(&base) {
            self.trail.push(i);
            self.want(base, 0, 8);
        }
    }

    fn step(&mut self, steps: &[Step], i: usize) -> Result<(), Stop> {
        let step = &steps[i];
        let w = step.word;
        let insn = decode(w);
        match &insn {
            Insn::Load { regs, base, .. } => {
                let laid = laid_out(regs);
                if laid.iter().any(|&(r, _, _)| self.live.contains_key(&key(r))) {
                    let ea = effective_address(&insn, &step.x).ok_or(Stop)?;
                    let signed = sign_extends(w);
                    for (r, o, b) in laid {
                        let Some((lo, hi)) = self.live.remove(&key(r)) else { continue };
                        let number = self.number.remove(&key(r)) && matches!(r, Reg::V(_));
                        // Bytes above those the load fills are zero, or for a sign-extending load the sign: then the
                        // whole value is read.
                        let (lo, hi) = if hi > b && signed { (0, b) } else { (lo, hi.min(b)) };
                        if lo >= hi { continue; }
                        let input = Input { addr: ea.wrapping_add(o + lo), size: hi - lo, at: i, float: number && (b == 4 || b == 8) };
                        self.mem.push(Pend { input, number });
                    }
                }
                self.base_updated(&insn, *base, i);
            }
            Insn::Store { regs, base, .. } => {
                if !self.mem.is_empty() {
                    let ea = effective_address(&insn, &step.x).ok_or(Stop)?;
                    for (r, o, b) in laid_out(regs) {
                        let lo = ea.wrapping_add(o);
                        self.explain(lo, lo.saturating_add(b), r);
                    }
                }
                self.base_updated(&insn, *base, i);
            }
            Insn::Mov { rd, rm } => {
                if let Some((lo, hi)) = self.live.remove(&key(*rd)) {
                    let number = self.number.remove(&key(*rd));
                    // Bytes of `rd` above the ones the move copies are zero.
                    self.want(key(*rm), lo, hi.min(moved_bytes(w)));
                    // Moving a float register into an integer one reads it as a number, and so does a copy of one that was.
                    if matches!(rm, Reg::V(_)) && (number || matches!(rd, Reg::X(_))) && self.live.contains_key(&key(*rm)) {
                        self.number.insert(key(*rm));
                    }
                }
            }
            Insn::Other => {
                // A word that writes memory the trace is following cannot be stepped past: the bytes it wrote may be
                // the ones a later load read. Memory the trace is not following is none of its business.
                match memory_effect(w, &step.x) {
                    Effect::Nothing => {}
                    Effect::Kernel => self.settle_all(),
                    Effect::Range(lo, hi) => if self.follows(lo, hi) { return Err(Stop); },
                    Effect::Anywhere => if !self.mem.is_empty() { return Err(Stop); },
                }
                // The kernel answers in x0 and x1; nothing else of the registers is its to change.
                let call = w & 0xffe0_001f == 0xd400_0001;
                let next = steps.get(i + 1);
                for k in self.live.keys().copied().collect::<Vec<_>>() {
                    if k >= 32 {
                        if vector_constant(w) && w & 31 == u32::from(k - 32) {
                            // A literal or a zero has no source: it is a constant in the code, like a `movz`.
                            self.live.remove(&k);
                            self.number.remove(&k);
                            self.trail.push(i);
                        } else if computes_v(w, k - 32) || loads_v(w, k - 32) {
                            return Err(Stop);
                        }
                    } else if computes_x(w, k) {
                        let src = sources(w, step.nzcv).ok_or(Stop)?;
                        self.live.remove(&k);
                        // An address built from a constant in the code is not arithmetic on a value.
                        if w & 0x1f00_0000 == 0x1000_0000 { self.bases.push(i); } else { self.trail.push(i); }
                        let width = if w >> 31 == 1 { 8 } else { 4 };
                        for r in src { self.want(r, 0, width); }
                    } else if loads_x(w, k) || (call && k < 2) || (k == 30 && links(w)) || next.is_some_and(|n| n.x[k as usize] != step.x[k as usize]) {
                        // It wrote the register in a way this has no rule for; if its value changed, something did.
                        return Err(Stop);
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(self, end: End) -> Trace {
        let mut inputs = self.settled;
        inputs.extend(self.mem.iter().map(|m| m.input));
        let mut seen = HashSet::new();
        inputs.retain(|i| seen.insert((i.addr, i.size)));
        Trace { inputs, trail: self.trail, bases: self.bases, end }
    }
}

/// Whether a load writes the register's bytes above those it reads as the sign of the value: `ldrsb`, `ldrsh`, `ldrsw`,
/// `ldpsw`.
fn sign_extends(word: u32) -> bool {
    let simd = (word >> 26) & 1 == 1;
    match (word >> 27) & 7 {
        0b111 => !simd && (word >> 22) & 3 >= 2,
        0b101 => !simd && word >> 30 == 1,
        _ => false,
    }
}

/// How many bytes of its source a register move copies; the rest of the destination is zero.
fn moved_bytes(word: u32) -> u64 {
    if word & 0xbfe0_fc00 == 0x0ea0_1c00 { return if word & 0x4000_0000 != 0 { 16 } else { 8 }; } // mov v.16b and v.8b
    if word & 0xffff_fc00 == 0x1e60_4000 { return 8; } // fmov d, d
    if word & 0xffff_fc00 == 0x1e20_4000 { return 4; } // fmov s, s
    // orr, add, and fmov between a general and a SIMD&FP register: as wide as the general register.
    if word >> 31 == 1 { 8 } else { 4 }
}

/// Whether the word fills a SIMD&FP register from nothing but the instruction: `fmov` of a float literal, `movi` and
/// `mvni` of a vector immediate (and the vector `fmov` literal), and `eor` of a register with itself, which is zero.
/// `orr` and `bic` of an immediate are not: they combine it with what the register held.
fn vector_constant(word: u32) -> bool {
    let float_literal = word & 0xff20_1fe0 == 0x1e20_1000;
    let cmode = (word >> 12) & 0xf;
    let immediate = word & 0x9ff8_0400 == 0x0f00_0400 && !(cmode & 1 == 1 && cmode < 0b1100);
    let zeroed = word & 0xbfe0_fc00 == 0x2e20_1c00 && (word >> 16) & 31 == (word >> 5) & 31;
    float_literal || immediate || zeroed
}

/// Whether the word is a branch with link, which writes the link register.
fn links(word: u32) -> bool {
    word & 0xfc00_0000 == 0x9400_0000 || word & 0xffff_fc1f == 0xd63f_0000 || word & 0xfeff_f800 == 0xd63f_0800
}

/// What an instruction `decode` does not know may write to memory.
enum Effect {
    Nothing,
    /// The kernel: any memory.
    Kernel,
    /// These bytes, known from the registers before the instruction.
    Range(u64, u64),
    /// Some memory, and where is not known.
    Anywhere,
}

fn memory_effect(w: u32, x: &[u64; 32]) -> Effect {
    if w & 0xffe0_001f == 0xd400_0001 { return Effect::Kernel; } // svc
    let rn = x[((w >> 5) & 31) as usize];
    let at = |a: u64, len: u64| Effect::Range(a, a.saturating_add(len));
    // dc zva, xt zeroes the 64-byte block that holds the address in xt.
    if w & 0xffff_ffe0 == 0xd50b_7420 { return at(x[(w & 31) as usize] & !63, 64); }
    if (w >> 25) & 5 != 4 { return Effect::Nothing; } // not a load or a store
    let load = (w >> 22) & 1 == 1;
    if w & 0x3b00_0000 == 0x1800_0000 { return Effect::Nothing; } // a literal load
    if w & 0x3f00_0000 == 0x0800_0000 {
        // Exclusive and ordered accesses, and compare-and-swap (a load that is also a store: o2 and o1 both set). A
        // pair (`stxp`, `casp`) writes two registers' worth; otherwise the size field gives the bytes.
        let (o2, o1) = ((w >> 23) & 1, (w >> 21) & 1);
        if load && !(o2 == 1 && o1 == 1) { return Effect::Nothing; }
        return at(rn, if o1 == 1 && o2 == 0 { 8 << ((w >> 30) & 1) } else { 1 << (w >> 30) });
    }
    // Atomic memory operations write memory; `ldapr` alone is a load.
    if w & 0x3f20_0c00 == 0x3820_0000 { return if w & 0x3fe0_fc00 == 0x38a0_c000 { Effect::Nothing } else { at(rn, 1 << (w >> 30)) }; }
    if w & 0xbe00_0000 == 0x0c00_0000 { return if load { Effect::Nothing } else { at(rn, 64) }; } // st1 to st4
    if w >> 30 == 3 && (w >> 27) & 7 == 7 && (w >> 26) & 1 == 0 && (w >> 22) & 3 == 2 { return Effect::Nothing; } // prfm
    if w & 0xff20_0400 == 0xf820_0400 { return Effect::Nothing; } // ldraa, ldrab
    if w & 0x3f20_0c00 == 0x3800_0800 && (w >> 22) & 3 != 0 { return Effect::Nothing; } // ldtr
    if w & 0x3f20_0c00 == 0x1900_0000 && (w >> 22) & 3 != 0 { return Effect::Nothing; } // ldapur's signed forms
    Effect::Anywhere
}

#[cfg(test)]
mod tests {
    use super::*;
    use Reg::X;

    const SP: u64 = 0x2_0000;

    /// A window from words and, per step, the registers set before it. A register keeps its value until a later step
    /// sets it again; every register starts at 0 but the stack pointer.
    fn win(spec: &[(u32, &[(u8, u64)])]) -> Vec<Step> {
        let mut x = [0u64; 32];
        x[31] = SP;
        spec.iter().enumerate().map(|(i, (word, set))| {
            for &(r, v) in *set { x[r as usize] = v; }
            Step { pc: 0x4000 + 4 * i as u64, word: *word, x, nzcv: 0 }
        }).collect()
    }

    /// All 8 bytes of general register `r`.
    fn live(r: u8) -> Live { Live { reg: X(r), lo: 0, hi: 8 } }

    fn input(addr: u64, size: u64, at: usize) -> Input { Input { addr, size, at, float: false } }

    #[test]
    fn sources_of_each_class() {
        // Each word beside the assembly that clang produced it from.
        assert_eq!(sources(0x8b020020, 0), Some(vec![1, 2])); // add x0, x1, x2
        assert_eq!(sources(0x91000420, 0), Some(vec![1])); // add x0, x1, #1
        assert_eq!(sources(0xd2800020, 0), Some(vec![])); // movz x0, #1
        assert_eq!(sources(0xf2a00040, 0), Some(vec![0])); // movk x0, #2, lsl #16
        assert_eq!(sources(0xb3781c20, 0), Some(vec![1, 0])); // bfi x0, x1, #8, #8
        assert_eq!(sources(0xd3483c20, 0), Some(vec![1])); // ubfx x0, x1, #8, #8
        assert_eq!(sources(0x9b020c20, 0), Some(vec![1, 2, 3])); // madd x0, x1, x2, x3
        assert_eq!(sources(0x9bc27c20, 0), Some(vec![1, 2])); // umulh x0, x1, x2
        assert_eq!(sources(0x9ac20820, 0), Some(vec![1, 2])); // udiv x0, x1, x2
        assert_eq!(sources(0xcb0103e0, 0), Some(vec![1])); // neg x0, x1
        assert_eq!(sources(0xb2401c20, 0), Some(vec![1])); // orr x0, x1, #0xff
        assert_eq!(sources(0x1e622820, 0), None); // fadd d0, d1, d2
    }

    #[test]
    fn sources_of_the_rest_of_the_integer_class() {
        assert_eq!(sources(0x8a020020, 0), Some(vec![1, 2])); // and x0, x1, x2
        assert_eq!(sources(0x8a220020, 0), Some(vec![1, 2])); // bic x0, x1, x2
        assert_eq!(sources(0xab020020, 0), Some(vec![1, 2])); // adds x0, x1, x2
        assert_eq!(sources(0xaa2103e0, 0), Some(vec![1])); // mvn x0, x1
        assert_eq!(sources(0x9ac22020, 0), Some(vec![1, 2])); // lsl x0, x1, x2
        assert_eq!(sources(0xd343fc20, 0), Some(vec![1])); // lsr x0, x1, #3
        assert_eq!(sources(0x13037c20, 0), Some(vec![1])); // asr w0, w1, #3
        assert_eq!(sources(0x93407c20, 0), Some(vec![1])); // sxtw x0, w1
        assert_eq!(sources(0x93c22020, 0), Some(vec![1, 2])); // extr x0, x1, x2, #8
        assert_eq!(sources(0x93c12020, 0), Some(vec![1])); // ror x0, x1, #8: the same register twice is one source
        assert_eq!(sources(0x9b028c20, 0), Some(vec![1, 2, 3])); // msub x0, x1, x2, x3
        assert_eq!(sources(0x9b027c20, 0), Some(vec![1, 2])); // mul x0, x1, x2
        assert_eq!(sources(0x9b220c20, 0), Some(vec![1, 2, 3])); // smaddl x0, w1, w2, x3
        assert_eq!(sources(0x1ac20c20, 0), Some(vec![1, 2])); // sdiv w0, w1, w2
        assert_eq!(sources(0xdac00020, 0), Some(vec![1])); // rbit x0, x1
        assert_eq!(sources(0xdac01020, 0), Some(vec![1])); // clz x0, x1
        assert_eq!(sources(0x92800020, 0), Some(vec![])); // movn x0, #1
        assert_eq!(sources(0xaa1f03e0, 0), Some(vec![])); // mov x0, xzr
        assert_eq!(sources(0x910043e0, 0), Some(vec![])); // add x0, sp, #16: the stack pointer is no value to follow
        assert_eq!(sources(0x90000028, 0), Some(vec![])); // adrp x8, 0x4000
        assert_eq!(sources(0x10000049, 0), Some(vec![])); // adr x9, 0xdc
        // Pointer signing reads the register it signs as well as its modifier; a zero modifier is no register.
        assert_eq!(sources(0xdac10230, 0), Some(vec![16, 17])); // pacia x16, x17
        assert_eq!(sources(0xdac11230, 0), Some(vec![16, 17])); // autia x16, x17
        assert_eq!(sources(0xdac123e0, 0), Some(vec![0])); // paciza x0
        assert_eq!(sources(0xdac143e0, 0), Some(vec![0])); // xpaci x0
        assert_eq!(sources(0xdac10e11, 0), Some(vec![17, 16])); // pacdb x17, x16
        assert_eq!(sources(0xdac11e30, 0), Some(vec![16, 17])); // autdb x16, x17
        assert_eq!(sources(0xdac123f0, 0), Some(vec![16])); // paciza x16
        assert_eq!(sources(0xdac143e8, 0), Some(vec![8])); // xpaci x8
        assert_eq!(sources(0xdac147f1, 0), Some(vec![17])); // xpacd x17
    }

    #[test]
    fn words_that_also_read_a_flag_or_write_none_are_not_followed() {
        // adc and sbc add the carry, whose own operands this does not follow; ccmp writes flags only.
        assert_eq!(sources(0x9a020020, 0b0010), None); // adc x0, x1, x2
        assert_eq!(sources(0xda020020, 0b0010), None); // sbc x0, x1, x2
        assert_eq!(sources(0xfa421020, 0), None); // ccmp x1, x2, #0, ne
        assert_eq!(sources(0xf9400028, 0), None); // ldr x8, [x1]
        assert_eq!(sources(0xd4001001, 0), None); // svc #0x80
    }

    #[test]
    fn a_select_follows_the_side_taken() {
        let (z, no_z) = (0b0100, 0b0000);
        for (word, name) in [(0x9a820020, "csel"), (0x9a820420, "csinc"), (0xda820420, "csneg"), (0xda820020, "csinv")] {
            // <name> x0, x1, x2, eq
            assert_eq!(sources(word, z), Some(vec![1]), "{name} with Z set takes its first source");
            assert_eq!(sources(word, no_z), Some(vec![2]), "{name} with Z clear takes its second");
        }
        // cset x0, eq is csinc x0, xzr, xzr, ne: a constant on either side.
        assert_eq!(sources(0x9a9f17e0, z), Some(vec![]));
        assert_eq!(sources(0x9a9f17e0, no_z), Some(vec![]));
        // csel x0, x1, x2, lt (N != V) and hi (C set, Z clear): the other conditions read their own flags.
        assert_eq!(sources(0x9a82b020, 0b1000), Some(vec![1]), "lt with N set and V clear");
        assert_eq!(sources(0x9a82b020, 0b1001), Some(vec![2]), "lt with N and V both set");
        assert_eq!(sources(0x9a828020, 0b0010), Some(vec![1]), "hi with C set and Z clear");
        assert_eq!(sources(0x9a828020, 0b0110), Some(vec![2]), "hi with Z set");
    }

    #[test]
    fn a_select_in_a_trace_reads_only_the_side_taken() {
        // ldr x1, [x3]; ldr x2, [x4]; csel x0, x1, x2, eq
        let mut w = win(&[(0xf9400061, &[(3, 0x9000), (4, 0xa000)]), (0xf9400082, &[]), (0x9a820020, &[])]);
        w[2].nzcv = 0b0100;
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((t.inputs, t.end), (vec![input(0x9000, 8, 0)], End::Done), "Z set: x1's memory only");
        w[2].nzcv = 0;
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((t.inputs, t.end), (vec![input(0xa000, 8, 1)], End::Done), "Z clear: x2's memory only");
    }

    #[test]
    fn one_input_through_a_spill() {
        // ldr w8, [x1]; add w8, w8, #1; str w8, [sp, #12]; ldr w9, [sp, #12]; ubfx w10, w9, #0, #8
        let w = win(&[(0xb9400028, &[(1, 0x9000)]), (0x11000508, &[]), (0xb9000fe8, &[]), (0xb9400fe9, &[]), (0x53001d2a, &[])]);
        let t = trace_back(&w, 5, &[live(10)]);
        assert_eq!(t.inputs, vec![input(0x9000, 4, 0)]);
        assert_eq!(t.trail, vec![4, 1], "the extract and the add, last to first; the spill is not arithmetic");
        assert_eq!(t.end, End::Done);
    }

    #[test]
    fn two_inputs() {
        // ldr x8, [x1]; ldr x9, [x2]; sub x8, x8, x9
        let w = win(&[(0xf9400028, &[(1, 0x9000), (2, 0xa000)]), (0xf9400049, &[]), (0xcb090108, &[])]);
        let t = trace_back(&w, 3, &[live(8)]);
        assert_eq!(t.inputs, vec![input(0xa000, 8, 1), input(0x9000, 8, 0)], "last loaded first");
        assert_eq!((t.trail, t.end), (vec![2], End::Done));
    }

    #[test]
    fn the_same_memory_loaded_twice_is_one_input() {
        // ldr x1, [x2]; ldr x3, [x2]; add x0, x1, x3: nothing wrote [x2] between the loads, so it is one value
        let w = win(&[(0xf9400041, &[(2, 0x9000)]), (0xf9400043, &[]), (0x8b030020, &[])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!(t.inputs, vec![input(0x9000, 8, 1)]);
        // ldr x1, [x2]; str x5, [x2]; ldr x3, [x2]; add x0, x1, x3: the store between them makes the second load another
        // value, and the store's register is still wanted when the window begins
        let w = win(&[(0xf9400041, &[(2, 0x9000)]), (0xf9000045, &[]), (0xf9400043, &[]), (0x8b030020, &[])]);
        let t = trace_back(&w, 4, &[live(0)]);
        assert_eq!(t.inputs, vec![input(0x9000, 8, 0)]);
        assert_eq!(t.end, End::Window(vec![live(5)]));
    }

    #[test]
    fn a_constant_has_no_inputs() {
        // movz x0, #1; movk x0, #2, lsl #16
        let w = win(&[(0xd2800020, &[]), (0xf2a00040, &[])]);
        let t = trace_back(&w, 2, &[live(0)]);
        assert_eq!((t.inputs, t.trail, t.bases, t.end), (vec![], vec![1, 0], vec![], End::Done));
    }

    #[test]
    fn an_address_is_not_an_input() {
        // ldr x9, [x2]; ldr x8, [x9]
        let w = win(&[(0xf9400049, &[(2, 0x9000)]), (0xf9400128, &[(9, 0xb000)])]);
        let t = trace_back(&w, 2, &[live(8)]);
        assert_eq!(t.inputs, vec![input(0xb000, 8, 1)], "x8's memory, not the pointer that led to it");
        assert_eq!(t.end, End::Done);
        // The pointer is followed on its own, from just before the load.
        let seed = address_seed(&w[1]);
        assert_eq!(seed, vec![live(9)]);
        let t = trace_back(&w, 1, &seed);
        assert_eq!((t.inputs, t.end), (vec![input(0x9000, 8, 0)], End::Done));
    }

    #[test]
    fn the_address_registers_of_a_load() {
        let w = win(&[(0xf8617900, &[]), (0xf8625820, &[]), (0xf862c820, &[]), (0xf9400fe9, &[]), (0xf9400028, &[])]);
        // ldr x0, [x8, x1, lsl #3]: the base and the index
        assert_eq!(address_seed(&w[0]), vec![live(8), live(1)]);
        // ldr x0, [x1, w2, uxtw #3] and [x1, w2, sxtw]: the index is 32 bits wide
        let narrow = Live { reg: X(2), lo: 0, hi: 4 };
        assert_eq!(address_seed(&w[1]), vec![live(1), narrow]);
        assert_eq!(address_seed(&w[2]), vec![live(1), narrow]);
        // ldr x9, [sp, #24]: the stack pointer is not a value to follow
        assert_eq!(address_seed(&w[3]), vec![]);
        assert_eq!(address_seed(&w[4]), vec![live(1)]);
        // not a load
        assert_eq!(address_seed(&win(&[(0x8b020020, &[])])[0]), vec![]);
    }

    #[test]
    fn a_value_in_a_vector_register_keeps_its_bytes() {
        // ldp q0, q1, [x1]; stp q0, q1, [x0, #32]; ldrh w2, [x0, #40]: the 2 bytes at +40 are q0's bytes 8 and 9
        let w = win(&[(0xad400420, &[(0, 0x7000), (1, 0x5000)]), (0xad010400, &[]), (0x79405002, &[])]);
        let t = trace_back(&w, 3, &[live(2)]);
        assert_eq!(t.inputs, vec![input(0x5000 + 8, 2, 0)]);
        assert_eq!((t.trail, t.end), (vec![], End::Done));
    }

    #[test]
    fn a_partial_store_splits_the_input() {
        // ldr w0, [x3]; str w0, [x1]; ldr x8, [x1]: the low 4 bytes of x8 are w0's, the high 4 were never written here
        let w = win(&[(0xb9400060, &[(3, 0xc000), (1, 0x9000)]), (0xb9000020, &[]), (0xf9400028, &[])]);
        let t = trace_back(&w, 3, &[live(8)]);
        assert_eq!(t.inputs, vec![input(0x9004, 4, 2), input(0xc000, 4, 0)]);
        assert_eq!(t.end, End::Done);
        // Without the first load, w0 is still wanted when the window begins.
        let t = trace_back(&w[1..], 2, &[live(8)]);
        assert_eq!(t.inputs, vec![input(0x9004, 4, 1)]);
        assert_eq!(t.end, End::Window(vec![Live { reg: X(0), lo: 0, hi: 4 }]));
    }

    #[test]
    fn a_store_of_the_zero_register_is_a_constant() {
        // str xzr, [x1]; ldr x0, [x1]
        let w = win(&[(0xf900003f, &[(1, 0x9000)]), (0xf9400020, &[])]);
        let t = trace_back(&w, 2, &[live(0)]);
        assert_eq!((t.inputs, t.end), (vec![], End::Done));
    }

    #[test]
    fn an_instruction_not_followed_ends_the_trace() {
        // fmul d0, d1, d2; fmov x0, d0
        let w = win(&[(0x1e620820, &[]), (0x9e660000, &[])]);
        let t = trace_back(&w, 2, &[live(0)]);
        assert_eq!(t.end, End::Unfollowed { at: 0 });
        // It is not skipped when it writes a register that is followed through a copy either.
        // ldr x1, [x2]; fmul d0, d1, d2; fmov x0, d0; add x0, x0, x1
        let w = win(&[(0xf9400041, &[(2, 0x9000)]), (0x1e620820, &[]), (0x9e660000, &[]), (0x8b010000, &[])]);
        assert_eq!(trace_back(&w, 4, &[live(0)]).end, End::Unfollowed { at: 1 });
    }

    #[test]
    fn a_word_nobody_knows_that_writes_a_followed_register_ends_the_trace() {
        // Each of these writes x0, which is followed; none is a load or an arithmetic word the trace has a rule for.
        for (word, name) in [
            (0xc85ffc20u32, "ldaxr x0, [x1]"), (0xc85f7c20, "ldxr x0, [x1]"), (0xf8200420, "ldraa x0, [x1]"),
            (0xf8400820, "ldtr x0, [x1]"), (0x99800020, "ldapursw x0, [x1]"), (0x58000400, "ldr x0, <literal>"),
            (0xf8200041, "ldadd x0, x1, [x2] (writes x1)"), (0xd53bd060, "mrs x0, tpidrro_el0"), (0x9e780000, "fcvtzs x0, d0"),
            (0x4e083c20, "umov x0, v1.d[0]"), (0x9eae0020, "fmov x0, v1.d[1]"),
        ] {
            let reg = if name.contains("writes x1") { 1 } else { 0 };
            let w = win(&[(word, &[]), (0x91000400 | (reg << 5) | reg, &[])]); // add x<reg>, x<reg>, #1
            assert_eq!(trace_back(&w, 2, &[live(reg as u8)]).end, End::Unfollowed { at: 0 }, "{name}");
        }
        // A value that is the same before and after is not enough to skip a word that writes it: bl writes x30.
        let w = win(&[(0x94000002, &[(30, 0x4008)]), (0xaa1e03e0, &[])]); // bl; mov x0, x30
        assert_eq!(trace_back(&w, 2, &[live(0)]).end, End::Unfollowed { at: 0 }, "a call writes the link register");
    }

    #[test]
    fn a_register_that_changes_under_a_word_nothing_names_ends_the_trace() {
        // pacia1716 signs x17 in place; no rule names it, but x17 is not what it was. add x17, x17, #1 follows it.
        let mut w = win(&[(0xd503211f, &[(17, 0x1000)]), (0x91000631, &[])]);
        w[1].x[17] = 0x6000_0000_1000;
        assert_eq!(trace_back(&w, 2, &[live(17)]).end, End::Unfollowed { at: 0 });
        // Another register passes through it.
        assert_eq!(trace_back(&w, 2, &[live(17)]).trail, vec![1]);
        let mut w = win(&[(0xd503211f, &[(17, 0x1000), (4, 9)]), (0x91001484, &[])]);
        w[1].x[17] = 0x6000_0000_1000;
        assert_eq!(trace_back(&w, 2, &[live(4)]).end, End::Window(vec![live(4)]));
    }

    #[test]
    fn a_value_survives_a_call_in_a_callee_saved_register() {
        // ldr x19, [x1]; bl f; f: stp x19, x20, [sp, #-16]!; movz x19, #0; ldp x19, x20, [sp], #16; ret; add x0, x19, #1
        let w = win(&[
            (0xf9400033, &[(1, 0x9000)]), (0x94000002, &[]), (0xa9bf53f3, &[]), (0xd2800013, &[(31, SP - 16)]),
            (0xa8c153f3, &[]), (0xd65f03c0, &[(31, SP)]), (0x91000660, &[]),
        ]);
        let t = trace_back(&w, 7, &[live(0)]);
        assert_eq!(t.inputs, vec![input(0x9000, 8, 0)]);
        assert_eq!((t.trail, t.end), (vec![6], End::Done), "the callee's own movz of x19 is not in the value's history");
    }

    #[test]
    fn a_system_call_ends_a_trace_that_wants_its_results_and_settles_what_it_may_have_written() {
        // str xzr, [x1]; svc #0x80; ldr x0, [x1]: the kernel may have written [x1], so the load stays the input
        let w = win(&[(0xf900003f, &[(1, 0x9000)]), (0xd4001001, &[]), (0xf9400020, &[])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((t.inputs, t.end), (vec![input(0x9000, 8, 2)], End::Done));
        // The result registers are the kernel's: x0 and x1.
        let w = win(&[(0xd4001001, &[]), (0x91000400, &[])]); // svc #0x80; add x0, x0, #1
        assert_eq!(trace_back(&w, 2, &[live(0)]).end, End::Unfollowed { at: 0 });
        let w = win(&[(0xd4001001, &[]), (0x91000421, &[])]); // svc #0x80; add x1, x1, #1
        assert_eq!(trace_back(&w, 2, &[live(1)]).end, End::Unfollowed { at: 0 });
        // Another register passes through it.
        let w = win(&[(0xd4001001, &[]), (0x91001484, &[])]); // svc #0x80; add x4, x4, #5
        assert_eq!(trace_back(&w, 2, &[live(4)]).end, End::Window(vec![live(4)]));
    }

    #[test]
    fn a_write_the_trace_cannot_decode_ends_it_when_it_may_touch_what_is_followed() {
        // str x5, [x1]; stxr w2, x0, [x1]; ldr x8, [x1]: stxr wrote [x1], which the load read
        let w = win(&[(0xf9000025, &[(1, 0x9000), (5, 7)]), (0xc8027c20, &[]), (0xf9400028, &[])]);
        let t = trace_back(&w, 3, &[live(8)]);
        assert_eq!(t.end, End::Unfollowed { at: 1 });
        // The same with the stxr to another address: it is stepped past, and the older store explains the load.
        let mut w = w;
        w[1].x[1] = 0x9100;
        w[2].x[1] = 0x9000;
        let t = trace_back(&w, 3, &[live(8)]);
        assert_eq!((t.inputs, t.end), (vec![], End::Window(vec![live(5)])));
    }

    #[test]
    fn what_a_write_covers_is_the_size_it_writes() {
        // str x5, [x1]; cas w0, w1, [x2]; ldr x8, [x1]: a compare-and-swap of a word at x2 covers 4 bytes
        let run = |cas: u32, x2: u64| {
            let w = win(&[(0xf9000025, &[(1, 0x9004), (5, 7), (2, x2)]), (cas, &[]), (0xf9400028, &[])]);
            trace_back(&w, 3, &[live(8)]).end
        };
        assert_eq!(run(0x88a07c41, 0x9000), End::Window(vec![live(5)]), "cas w0, w1, [0x9000] ends before 0x9004");
        assert_eq!(run(0x88a07c41, 0x9001), End::Unfollowed { at: 1 }, "from 0x9001 it reaches 0x9004");
        assert_eq!(run(0xc8a07c41, 0x9000), End::Unfollowed { at: 1 }, "cas x0, x1, [0x9000] is 8 bytes");
        assert_eq!(run(0xc8a07c41, 0x8ffc), End::Window(vec![live(5)]), "and from 0x8ffc ends at 0x9004");
        // swp, ldadd and ldaddb are atomics of their own size: a word at 0x9000 ends before the load, a doubleword reaches it
        assert_eq!(run(0xb8200041, 0x9000), End::Window(vec![live(5)]), "ldadd w0, w1, [x2]");
        assert_eq!(run(0xf8208041, 0x9000), End::Unfollowed { at: 1 }, "swp x0, x1, [x2]");
        assert_eq!(run(0x38200041, 0x9003), End::Window(vec![live(5)]), "ldaddb w0, w1, [x2] is one byte");
        assert_eq!(run(0x38200041, 0x9004), End::Unfollowed { at: 1 });
        // a pair: casp x0, x1, x2, x3, [x4] writes 16 bytes at x4, which is the base register of the instruction
        let w = win(&[(0xf9000025, &[(1, 0x9008), (5, 7), (4, 0x9000)]), (0x48207c82, &[]), (0xf9400028, &[])]);
        assert_eq!(trace_back(&w, 3, &[live(8)]).end, End::Unfollowed { at: 1 });
        // st1 {v0.16b}, [x2] takes 64 bytes
        let w = |x2: u64| win(&[(0xf9000025, &[(1, 0x9000), (5, 7), (2, x2)]), (0x4c007040, &[]), (0xf9400028, &[])]);
        assert_eq!(trace_back(&w(0x8fc0), 3, &[live(8)]).end, End::Window(vec![live(5)]), "ends at 0x9000");
        assert_eq!(trace_back(&w(0x8fc1), 3, &[live(8)]).end, End::Unfollowed { at: 1 });
        assert_eq!(trace_back(&w(0x9008), 3, &[live(8)]).end, End::Window(vec![live(5)]), "starts at 0x9008");
        // dc zva, x1 zeroes the 64-byte block that holds x1: str x5, [x4]; dc zva, x1; ldr x8, [x4]
        let w = |x1: u64| win(&[(0xf9000085, &[(4, 0x9000), (5, 7), (1, x1)]), (0xd50b7421, &[]), (0xf9400088, &[])]);
        assert_eq!(trace_back(&w(0x9040), 3, &[live(8)]).end, End::Window(vec![live(5)]), "the next block");
        assert_eq!(trace_back(&w(0x903f), 3, &[live(8)]).end, End::Unfollowed { at: 1 }, "the block that holds 0x9000");
    }

    #[test]
    fn a_write_whose_address_is_unknown_ends_the_trace_only_when_memory_is_followed() {
        // sttr x0, [x1] is not decoded and its address is not placed: str x5, [x1]; sttr; ldr x8, [x1]
        let w = win(&[(0xf9000025, &[(1, 0x9000), (5, 7)]), (0xf8000820, &[(1, 0x9100)]), (0xf9400028, &[(1, 0x9000)])]);
        assert_eq!(trace_back(&w, 3, &[live(8)]).end, End::Unfollowed { at: 1 });
        // With no memory followed (x8 is arithmetic on a register) it is stepped past: sttr; add x8, x8, #1
        let w = win(&[(0xf8000820, &[]), (0x91000508, &[])]);
        assert_eq!(trace_back(&w, 2, &[live(8)]).end, End::Window(vec![live(8)]));
    }

    #[test]
    fn acquire_and_release_words_are_ordinary_loads_and_stores() {
        // str x5, [x1]; stlr x6, [x1]; ldr x8, [x1]: the release store is the one the load read
        let w = win(&[(0xf9000025, &[(1, 0x9000), (5, 7), (6, 9)]), (0xc89ffc26, &[]), (0xf9400028, &[])]);
        assert_eq!(trace_back(&w, 3, &[live(8)]).end, End::Window(vec![live(6)]));
        // stlur x10, [x8, #8]; ldr x9, [x1]: with x8 = 0x8ff8 it wrote [0x9000]
        let w = win(&[(0xd900810a, &[(8, 0x8ff8), (1, 0x9000)]), (0xf9400029, &[])]);
        assert_eq!(trace_back(&w, 2, &[live(9)]).end, End::Window(vec![live(10)]));
        // ldar x8, [x1]; ldapr x9, [x1]; ldapur x10, [x1, #16] are loads: inputs
        let w = win(&[(0xc8dffc28, &[(1, 0x9000)]), (0xf8bfc029, &[]), (0xd941002a, &[])]);
        let t = trace_back(&w, 3, &[live(8), live(9), live(10)]);
        assert_eq!(t.inputs, vec![input(0x9010, 8, 2), input(0x9000, 8, 1)], "ldar and ldapr read the same word: one input");
        assert_eq!(t.end, End::Done);
        // a release store of the zero register is a constant: stlr xzr, [x1]; ldr x0, [x1]
        let w = win(&[(0xc89ffc3f, &[(1, 0x9000)]), (0xf9400020, &[])]);
        assert_eq!(trace_back(&w, 2, &[live(0)]).end, End::Done);
    }

    #[test]
    fn a_system_call_settles_the_loads_after_it_and_not_those_before_it() {
        // ldr x9, [x2]; svc #0x80; ldr x8, [x1]; add x0, x8, x9
        let w = win(&[(0xf9400049, &[(2, 0xa000)]), (0xd4001001, &[(1, 0x9000)]), (0xf9400028, &[]), (0x8b090100, &[])]);
        let t = trace_back(&w, 4, &[live(0)]);
        assert_eq!(t.inputs, vec![input(0x9000, 8, 2), input(0xa000, 8, 0)], "last loaded first");
        assert_eq!(t.end, End::Done);
    }

    #[test]
    fn the_window_start_is_reported() {
        // add x0, x1, x2: neither source is set in the window
        let w = win(&[(0x8b020020, &[])]);
        let t = trace_back(&w, 1, &[live(0)]);
        assert_eq!(t.end, End::Window(vec![live(1), live(2)]));
        assert_eq!(t.trail, vec![0]);
        // Nothing to scan: the seed is what is live at the start.
        assert_eq!(trace_back(&w, 0, &[live(3)]).end, End::Window(vec![live(3)]));
        // And nothing wanted is done at once.
        assert_eq!(trace_back(&w, 1, &[]).end, End::Done);
    }

    #[test]
    fn a_writeback_is_arithmetic() {
        // ldr x0, [x1], #8 with x1 wanted: x1 stays wanted and the step is arithmetic
        let w = win(&[(0xf8408420, &[(1, 0x9000)])]);
        let t = trace_back(&w, 1, &[live(1)]);
        assert_eq!((t.inputs, t.trail), (vec![], vec![0]));
        assert_eq!(t.end, End::Window(vec![live(1)]));
        // The loaded register is the memory read, and the pointer's own bytes are not.
        let t = trace_back(&w, 1, &[live(0)]);
        assert_eq!((t.inputs, t.trail), (vec![input(0x9000, 8, 0)], vec![]));
        // A store with writeback is the same: str x0, [x1], #8
        let w = win(&[(0xf8008420, &[(1, 0x9000)])]);
        let t = trace_back(&w, 1, &[live(1)]);
        assert_eq!((t.trail, t.end), (vec![0], End::Window(vec![live(1)])));
    }

    #[test]
    fn the_extent_of_a_load_decides_what_is_memory() {
        // ldr w1, [x2]; the high half of x1 is zero, so wanting only it needs no memory
        let w = win(&[(0xb9400041, &[(2, 0x9000)])]);
        let t = trace_back(&w, 1, &[Live { reg: X(1), lo: 4, hi: 8 }]);
        assert_eq!((t.inputs, t.end), (vec![], End::Done));
        // wanting all 8 bytes needs the 4 that were read
        assert_eq!(trace_back(&w, 1, &[live(1)]).inputs, vec![input(0x9000, 4, 0)]);
        // ldrsw x0, [x1]: the high half is the sign of the word, so it needs the whole word
        let w = win(&[(0xb9800020, &[(1, 0x9000)])]);
        let t = trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]);
        assert_eq!(t.inputs, vec![input(0x9000, 4, 0)]);
        // ldrsb x0, [x1] likewise, and the one byte is all there is
        let w = win(&[(0x39800020, &[(1, 0x9000)])]);
        assert_eq!(trace_back(&w, 1, &[live(0)]).inputs, vec![input(0x9000, 1, 0)]);
        // ldp x0, x1, [x2] with only x1 wanted: the second 8 bytes
        let w = win(&[(0xa9400440, &[(2, 0x9000)])]);
        assert_eq!(trace_back(&w, 1, &[live(1)]).inputs, vec![input(0x9008, 8, 0)]);
    }

    #[test]
    fn a_move_copies_only_the_bytes_it_moves() {
        // ldr x1, [x2]; mov w0, w1: the high half of x0 is zero, the low half is x1's
        let w = win(&[(0xf9400041, &[(2, 0x9000)]), (0x2a0103e0, &[])]);
        let t = trace_back(&w, 2, &[live(0)]);
        assert_eq!((t.inputs, t.trail, t.end), (vec![input(0x9000, 4, 0)], vec![], End::Done), "only x1's low half is copied");
        let t = trace_back(&w, 2, &[Live { reg: X(0), lo: 4, hi: 8 }]);
        assert_eq!((t.inputs, t.end), (vec![], End::Done), "mov w0 zeroes the high half");
        // ldr x1, [x2]; mov x0, x1: all of it, as a copy and not as arithmetic
        let w = win(&[(0xf9400041, &[(2, 0x9000)]), (0xaa0103e0, &[])]);
        let t = trace_back(&w, 2, &[Live { reg: X(0), lo: 2, hi: 4 }]);
        assert_eq!((t.inputs, t.trail), (vec![input(0x9002, 2, 0)], vec![]));
    }

    #[test]
    fn a_number_in_a_float_register_is_marked() {
        // ldr d0, [x1]; fmov x0, d0; add x0, x0, #1
        let w = win(&[(0xfd400020, &[(1, 0x9000)]), (0x9e660000, &[]), (0x91000400, &[])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!(t.inputs, vec![Input { addr: 0x9000, size: 8, at: 0, float: true }]);
        assert_eq!((t.trail, t.end), (vec![2], End::Done));
        // The same bytes through an integer register are not marked.
        let w = win(&[(0xf9400028, &[(1, 0x9000)]), (0x91000508, &[])]);
        assert!(!trace_back(&w, 2, &[live(8)]).inputs[0].float);
        // A 16-byte register is not a float, though its low half was moved: ldr q0, [x1]; fmov x0, d0
        let w = win(&[(0x3dc00020, &[(1, 0x9000)]), (0x9e660000, &[])]);
        assert_eq!(trace_back(&w, 2, &[live(0)]).inputs, vec![input(0x9000, 8, 0)]);
        // A float spilled and read back is still marked: ldr d0, [x1]; str d0, [sp, #8]; ldr d1, [sp, #8]; fmov x0, d1
        let w = win(&[(0xfd400020, &[(1, 0x9000)]), (0xfd0007e0, &[]), (0xfd4007e1, &[]), (0x9e660020, &[])]);
        let t = trace_back(&w, 4, &[live(0)]);
        assert_eq!(t.inputs, vec![Input { addr: 0x9000, size: 8, at: 0, float: true }]);
    }

    #[test]
    fn a_float_literal_is_a_constant() {
        // fmov d0, #7.0; str d0, [sp, #8]; ldr d1, [sp, #8]; fmov x8, d1: the float's bits come from the code
        let w = win(&[(0x1e639000, &[]), (0xfd0007e0, &[]), (0xfd4007e1, &[]), (0x9e660028, &[])]);
        let t = trace_back(&w, 4, &[live(8)]);
        assert_eq!((t.inputs, t.trail, t.end), (vec![], vec![0], End::Done));
        // fmov d0, #7.0 does not write d1
        let w = win(&[(0x1e639000, &[]), (0x9e660028, &[])]);
        let t = trace_back(&w, 2, &[live(8)]);
        assert_eq!((t.trail, t.end), (vec![], End::Window(vec![Live { reg: Reg::V(1), lo: 0, hi: 8 }])));
    }

    #[test]
    fn a_vector_literal_or_zero_is_a_constant_and_a_combination_is_not() {
        let v = |n: u8, hi: u64| Live { reg: Reg::V(n), lo: 0, hi };
        // fmov d0, #7.0; movi v9.8b, #0x1a; mvni v0.4s, #1; movi v0.4s, #1; fmov v0.2d, #1.0; movi v0.2d, #0;
        // eor v0.16b, v0.16b, v0.16b; eor v1.8b, v1.8b, v1.8b
        for (word, reg, name) in [
            (0x1e639000u32, 0, "fmov d0, #7.0"), (0x0f00e749, 9, "movi v9.8b, #0x1a"), (0x6f000420, 0, "mvni v0.4s, #1"),
            (0x4f000420, 0, "movi v0.4s, #1"), (0x6f03f600, 0, "fmov v0.2d, #1.0"), (0x6f00e400, 0, "movi v0.2d, #0"),
            (0x6e201c00, 0, "eor v0.16b, v0.16b, v0.16b"), (0x2e211c21, 1, "eor v1.8b, v1.8b, v1.8b"),
        ] {
            let w = win(&[(word, &[])]);
            let t = trace_back(&w, 1, &[v(reg, 16)]);
            assert_eq!((t.inputs, t.trail, t.end), (vec![], vec![0], End::Done), "{name}");
        }
        // orr and bic of an immediate keep the old bits, and eor of two registers is their difference.
        for (word, name) in [(0x4f001420u32, "orr v0.4s, #1"), (0x6f001420, "bic v0.4s, #1"), (0x6e221c20, "eor v0.16b, v1.16b, v2.16b")] {
            let w = win(&[(word, &[])]);
            assert_eq!(trace_back(&w, 1, &[v(0, 16)]).end, End::Unfollowed { at: 0 }, "{name}");
        }
        // A constant for another register is no constant for this one.
        let w = win(&[(0x0f00e749, &[])]);
        assert_eq!(trace_back(&w, 1, &[v(0, 16)]).end, End::Window(vec![v(0, 16)]));
        // movi v0.2d, #0; stp q0, q0, [x1]; ldr x8, [x1, #8]: a buffer zeroed by vector stores reads as zero
        let w = win(&[(0x6f00e400, &[(1, 0x9000)]), (0xad000020, &[]), (0xf9400428, &[])]);
        let t = trace_back(&w, 3, &[live(8)]);
        assert_eq!((t.inputs, t.trail, t.end), (vec![], vec![0], End::Done));
    }

    #[test]
    fn pc_relative_bases_are_reported_and_are_not_arithmetic() {
        // adrp x8, 0x4000; add x8, x8, #0x10; ldr x0, [x8, x1, lsl #3]: the address of a table
        let w = win(&[(0x90000028, &[(1, 5)]), (0x91004108, &[]), (0xf8617900, &[])]);
        let t = trace_back(&w, 2, &address_seed(&w[2]));
        assert_eq!(t.bases, vec![0]);
        assert_eq!(t.trail, vec![1]);
        assert_eq!(t.end, End::Window(vec![live(1)]), "the index is not set in the window");
    }

    #[test]
    fn a_pointer_that_is_loaded_leaves_an_input() {
        // ldr x8, [x1]; ldr x0, [x8, #8]: the address is a value read from memory
        let w = win(&[(0xf9400028, &[(1, 0x9000)]), (0xf9400500, &[(8, 0xb000)])]);
        let t = trace_back(&w, 1, &address_seed(&w[1]));
        assert_eq!((t.inputs, t.bases, t.end), (vec![input(0x9000, 8, 0)], vec![], End::Done));
    }

    #[test]
    fn a_result_is_what_the_next_step_sees() {
        // add x0, x0, #1 with x0 = 7 after it; ldr x1, [x2], #8 leaves x2 advanced; mov x3, x4; nop; add x0, x0, #1
        let mut w = win(&[(0x91000400, &[]), (0xf8408441, &[]), (0xaa0403e3, &[]), (0xd503201f, &[]), (0x91000400, &[])]);
        w[1].x[0] = 7;
        w[2].x[2] = 0x9008;
        w[3].x[3] = 99;
        assert_eq!(result(&w, 0), Some(7));
        assert_eq!(result(&w, 1), Some(0x9008), "a writeback leaves the base");
        assert_eq!(result(&w, 2), Some(99));
        assert_eq!(result(&w, 3), None, "a nop has no destination");
        assert_eq!(result(&w, 4), None, "no step follows the last");
        assert_eq!(result(&w, 5), None, "and there is no step 5");
        // str x0, [x1], #8 is a writeback too, and a plain load's value is the register it filled
        let mut w = win(&[(0xf8008420, &[]), (0xf9400028, &[]), (0xd503201f, &[])]);
        w[1].x[1] = 0x9008;
        w[2].x[8] = 0x55;
        assert_eq!((result(&w, 0), result(&w, 1)), (Some(0x9008), Some(0x55)));
    }

    #[test]
    fn first_change_is_the_first_wrong_result() {
        // Three adds of x0: after each, x0 holds 200, 201, 101.
        let mut w = win(&[(0x91000400, &[]), (0x91000400, &[]), (0x91000400, &[]), (0xd503201f, &[])]);
        for (i, v) in [200, 201, 101].into_iter().enumerate() { w[i + 1].x[0] = v; }
        let trail = [2, 1, 0]; // last to first, as trace_back gives it
        assert_eq!(first_change(&w, &trail, 200), Some(1));
        for s in &mut w { s.x[0] = 200; }
        assert_eq!(first_change(&w, &trail, 200), None);
        // A result that cannot be read (nothing follows the last step) decides nothing, whatever comes after it.
        let mut w = win(&[(0x91000400, &[]), (0x91000400, &[])]);
        w[1].x[0] = 200;
        assert_eq!(first_change(&w, &[1, 0], 200), None);
        assert_eq!(first_change(&w, &[1, 0], 5), Some(0), "the first step's result is known and is not 5");
        assert_eq!(first_change(&w, &[1], 5), None, "the only step's result is unknown");
        // An unreadable result before a changed one is not skipped over: the first change may be that step.
        let mut w = win(&[(0xd503201f, &[]), (0x91000400, &[]), (0xd503201f, &[])]); // nop; add x0, x0, #1; nop
        w[2].x[0] = 7;
        assert_eq!(first_change(&w, &[1, 0], 5), None);
        assert_eq!(first_change(&w, &[1], 5), Some(1));
    }

    #[test]
    fn contiguous_inputs_join() {
        let a = 0x9000;
        let one = |addr, at| input(addr, 1, at);
        assert_eq!(joined(&[one(a + 2, 0), one(a + 1, 1), one(a, 2)]), vec![(a, 3)]);
        // a gap keeps two runs; an overlap is one; the order is by address
        assert_eq!(joined(&[one(a + 5, 0), input(a, 4, 1), input(a + 2, 4, 2)]), vec![(a, 6)]);
        assert_eq!(joined(&[one(a + 9, 0), one(a, 1)]), vec![(a, 1), (a + 9, 1)]);
        assert_eq!(joined(&[]), vec![]);
    }

    #[test]
    fn a_simd_load_of_other_registers_does_not_disturb_the_trace() {
        // ldr q1, [x1]; ldr x0, [x2]: q1 is not wanted
        let w = win(&[(0x3dc00021, &[(1, 0x9000), (2, 0xa000)]), (0xf9400040, &[])]);
        let t = trace_back(&w, 2, &[live(0)]);
        assert_eq!((t.inputs, t.end), (vec![input(0xa000, 8, 1)], End::Done));
    }
}
