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
//! does not follow (a lock word in `malloc`, say) is stepped past. A system call may write any memory, so it ends the trace
//! while some is followed.

// `explain` will read all of this; until it does, the binary calls only what the tests do.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::a64::{decode, effective_address, writes_back, Addr, Insn, Reg};
use crate::explain::{computes_v, computes_x, laid_out, loads_v, loads_x, Step};
use crate::made::Num;

/// Bytes `lo..hi` of `reg`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Live { pub reg: Reg, pub lo: u64, pub hi: u64 }

/// Memory the value was computed from: loaded at step `at`. When the trace ends in `Done` or `Window`, no step before `at`
/// in the window wrote it; when it ends in `Unfollowed`, the step named there may have. `float`: into a SIMD&FP register of
/// 4 or 8 bytes that arithmetic read as a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input { pub addr: u64, pub size: u64, pub at: usize, pub float: bool }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// Every register is accounted for. No input is a constant in the code only when `Trace::others` is empty as well: the
    /// value may have come from the stack pointer or from a comparison. An input's memory may have been written before the
    /// window began.
    Done,
    /// Still wanted at the window's start. The inputs found so far were not written inside the window, but something
    /// before it may have: to go further, trace again over a longer window from the same seed.
    Window(Vec<Live>),
    /// The instruction at this step writes a wanted register, or memory the trace is following, in a way this has no rule
    /// for, so the value cannot be followed past it. The inputs found so far are memory it may have written.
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
    /// Steps reached, last to first, that took a value this does not follow: the stack pointer (`add x0, sp, #16`,
    /// `mov x29, sp`), or a select of two zero registers, whose 0, 1 or -1 comes from a comparison (`cset`). A step that is
    /// arithmetic is in `trail` too. A select of one zero register is not listed: where it takes the zero side the value is
    /// a constant in the code, and where it takes the other side it is a copy of that register, which is followed.
    pub others: Vec<usize>,
    /// The steps of `others` that are a select of two zero registers (`cset`): their 0, 1 or -1 is a comparison's answer, where
    /// the other steps of `others` are the stack pointer. Last to first.
    pub compared: Vec<usize>,
    /// The trace ended `Unfollowed` at a scalar floating-point instruction: arithmetic, a conversion or a compare, and not a move.
    pub float: bool,
    /// What the trace was asked about, and the step whose operands those were: `trace_back`'s `seed` and `end`. `held` starts from them.
    pub seed: Vec<Live>,
    pub from: usize,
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

/// The general register a word writes that `result` reads: the destination of an arithmetic word, a move or a single-register
/// load; the base register of a load or store that updates it. `None` when it has no such register.
fn destination(word: u32) -> Option<u8> {
    let insn = decode(word);
    let rd = match &insn {
        Insn::Load { base, .. } | Insn::Store { base, .. } if writes_back(&insn) => *base,
        Insn::Load { regs, .. } => match regs.as_slice() { [(Reg::X(r), _)] => *r, _ => return None },
        Insn::Mov { rd: Reg::X(r), .. } => *r,
        Insn::Other if computes_x(word, (word & 31) as u8) => (word & 31) as u8,
        _ => return None,
    };
    (rd != 31).then_some(rd)
}

/// What step `i` left in the register it wrote (`destination`). `None` when the step has no such register, or no step
/// follows it.
pub fn result(steps: &[Step], i: usize) -> Option<u64> {
    let rd = destination(steps.get(i)?.word)?;
    Some(steps.get(i + 1)?.x[rd as usize])
}

/// The step that turned `expected` into `followed`, in the trace of a value made from one memory input, or from one constant and no
/// input (`one_source`): going through `trail` in the order it ran, up to the first step whose result is `followed`, the one after the
/// last whose result is `expected` (the first step when none is). Only the low `size` bytes of a result count, so a value that a
/// register holds sign-extended or with other bits above it is still found. `None` when no step's result is `followed`.
///
/// With a memory input, only a step that depends on it is considered, for the value it held and for the change: a number added or a
/// table's address built beside the value (`movz`, `movk`, `adrp`) may belong to another line, and naming it would be a wrong line.
/// A step depends on the input when tracing its own result back finds it; one that does not is passed over whatever its result is, so a
/// constant equal to `followed` is not named either, and a trail of constants alone gives `None`. With `one_source` the one constant
/// is the source, every step depends on it, and every step is considered.
///
/// The last step of a window has no step after it to show its result, so it is not tested, and nothing is lost by that:
/// no step of the trail runs after it.
pub fn changed_at(steps: &[Step], trail: &[usize], expected: u64, followed: u64, size: u64, one_source: bool) -> Option<usize> {
    debug_assert!(size > 0, "changed_at: size is the width of the value in bytes");
    let mask = if size >= 8 { u64::MAX } else { (1u64 << (8 * size)) - 1 };
    let (expected, followed) = (expected & mask, followed & mask);
    // One trace of the step's own result back; asked only where the answer can change, since each one reads the window.
    let depends = |i: usize, rd: u8| {
        let seed = [Live { reg: Reg::X(rd), lo: 0, hi: size.min(8) }];
        one_source || !trace_back(steps, i + 1, &seed).inputs.is_empty()
    };
    // The step after the last one that depends on an input and held the expected value, or the first that depends on one.
    let mut changer = None;
    let mut after_holder = false;
    for &i in trail.iter().rev() {
        // A step with no general register to write, a vector constant, has no input.
        let Some(rd) = destination(steps.get(i)?.word) else { continue };
        let Some(value) = result(steps, i).map(|v| v & mask) else { continue };
        if value != followed && value != expected && changer.is_some() && !after_holder { continue; }
        if !depends(i, rd) { continue; }
        if after_holder || changer.is_none() { changer = Some(i); }
        if value == followed { return changer; }
        after_holder = value == expected;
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
    let float = stopped.is_some_and(|at| scalar_float(steps[at].word));
    Trace { float, seed: seed.to_vec(), from: end.min(steps.len()), ..s.finish(how) }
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
    trail: Vec<usize>,
    bases: Vec<usize>,
    others: Vec<usize>,
    compared: Vec<usize>,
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
                    let signed = sign_extended_width(w);
                    for (r, o, b) in laid {
                        let Some((lo, hi)) = self.live.remove(&key(r)) else { continue };
                        let number = self.number.remove(&key(r)) && matches!(r, Reg::V(_));
                        // Bytes above those the load fills are zero, or for a sign-extending load the sign up to the
                        // width of the register it fills (a `w` register is 4 bytes, and its upper half is zero): then
                        // the whole value is read.
                        let hi = signed.map_or(hi, |width| hi.min(width));
                        let (lo, hi) = if hi > b && lo < hi && signed.is_some() { (0, b) } else { (lo, hi.min(b)) };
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
                    // The only move from register 31 that `decode` makes is `add Rd, sp, #0`: the stack pointer.
                    if *rm == Reg::X(31) { self.others.push(i); }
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
                    // Any memory: the bytes a load read may be what the call wrote, and no older store explains them.
                    Effect::Kernel => if !self.mem.is_empty() { return Err(Stop); },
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
                        if reads_stack_pointer(w) || select_of_flag(w) { self.others.push(i); }
                        if select_of_flag(w) { self.compared.push(i); }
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
        // Memory loaded twice with nothing written between is one input, named by the later load: a store between would
        // have explained the later one, and a system call between ends the trace.
        let mut inputs: Vec<Input> = self.mem.iter().map(|m| m.input).collect();
        let mut seen = HashSet::new();
        inputs.retain(|i| seen.insert((i.addr, i.size)));
        Trace { inputs, trail: self.trail, bases: self.bases, others: self.others, compared: self.compared, float: false, seed: Vec::new(), from: 0, end }
    }
}

/// For a load that fills the bytes above those it reads with the sign of the value (`ldrsb`, `ldrsh`, `ldrsw`, `ldpsw`),
/// how many bytes the register it fills has: 4 for a `w` register, whose upper half is zero, and 8 for an `x` register.
fn sign_extended_width(word: u32) -> Option<u64> {
    let simd = (word >> 26) & 1 == 1;
    let opc = (word >> 22) & 3;
    match (word >> 27) & 7 {
        0b111 if !simd && opc >= 2 => Some(if opc == 3 { 4 } else { 8 }),
        0b101 if !simd && word >> 30 == 1 => Some(8),
        _ => None,
    }
}

/// Whether the word is add or subtract that reads the stack pointer as `Rn`: the immediate form and the extended-register
/// form. In the shifted-register and the logical forms register 31 is the zero register.
fn reads_stack_pointer(word: u32) -> bool {
    let add_sub = (word >> 24) & 0x1f;
    (word >> 5) & 31 == 31 && (add_sub == 0b10001 || (add_sub == 0b01011 && (word >> 21) & 1 == 1))
}

/// Whether the word is a conditional select of two zero registers, whose 0, 1 or -1 is the flag and no register (`cset`,
/// `csetm`, `cneg x0, xzr`).
fn select_of_flag(word: u32) -> bool {
    word & 0x1fe0_0000 == 0x1a80_0000 && word & 0x2000_0000 == 0 && word & 0x800 == 0 && (word >> 5) & 31 == 31 && (word >> 16) & 31 == 31
}

/// Whether the word is scalar floating-point arithmetic, a conversion or a compare. `fmov` of a lane to or from a general register
/// moves bits and computes nothing, so it is not.
fn scalar_float(word: u32) -> bool {
    let lane_move = word & 0xffff_fc00 == 0x9eae_0000 || word & 0xffff_fc00 == 0x9eaf_0000;
    matches!((word >> 24) & 0x7f, 0x1e | 0x1f) && !lane_move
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
    // dc zva, xt zeroes the block that holds the address in xt: 64 bytes on every Apple Silicon core (DCZID_EL0 is 4).
    if w & 0xffff_ffe0 == 0xd50b_7420 { return at(x[(w & 31) as usize] & !63, 64); }
    if (w >> 25) & 5 != 4 { return Effect::Nothing; } // not a load or a store
    let load = (w >> 22) & 1 == 1;
    if w & 0x3b00_0000 == 0x1800_0000 { return Effect::Nothing; } // a literal load
    if w & 0x3f00_0000 == 0x0800_0000 {
        // Exclusive and ordered accesses, and compare-and-swap: `cas` and `casp` read memory and write it, and for them
        // bit 22 is the acquire flag, not the load bit. `casp` is the pair form with bit 31 clear; `ldxp` and `stxp` have
        // it set. A pair (`stxp`, `casp`) writes two registers' worth; otherwise the size field gives the bytes.
        let (o2, o1) = ((w >> 23) & 1, (w >> 21) & 1);
        let compare_and_swap = o1 == 1 && (o2 == 1 || w >> 31 == 0);
        if load && !compare_and_swap { return Effect::Nothing; }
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

/// A constant the trace reached: the last word that makes it (`movz` and its `movk`s are one), and its value in the `size` bytes
/// of the register it was made in. `float`: a scalar `fmov` of a literal, whose `value` is the float's bits (4 bytes for `s`, 8
/// for `d`). The value comes from the window, so the step after `at` must be in it, as it is in a window that ends at the step
/// that reads the value: the last step of a window is never in a trail, and so is never a constant here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Constant { pub at: usize, pub value: u64, pub size: u64, pub float: bool }

/// The constants `trace` reached, in the order they ran. A `movz` with `movk`s that fill the rest of the register is one constant
/// and is named by the last `movk`, which counts only when everything before it in that register is the same constant (a `movk` over a
/// loaded value is arithmetic). An address built by `adrp`, the stack pointer, a flag's 0 or 1 (`cset`) and the result of arithmetic
/// are not constants; nor is a vector literal other than a scalar `fmov`, which has no value in a general register to name.
///
/// A `movk` is taken to continue the `movz` before it. The compiler writes the pair as one constant and does not use the half that is
/// built, so the `movz` is not another constant of the trace.
pub fn constants(steps: &[Step], trace: &Trace) -> Vec<Constant> {
    let chains: Vec<(Constant, Vec<usize>)> =
        trace.trail.iter().filter(|i| !trace.others.contains(i)).filter_map(|&i| constant_chain(steps, i)).collect();
    let consumed: HashSet<usize> = chains.iter().flat_map(|(_, made)| made.iter().copied()).collect();
    let mut out: Vec<Constant> = chains.into_iter().map(|(c, _)| c).filter(|c| !consumed.contains(&c.at)).collect();
    out.sort_by_key(|c| c.at);
    out
}

/// Whether the word makes a value from the code alone: it reads no register but the zero register. Not an address from `adr` or
/// `adrp`, the stack pointer, or a flag's 0, 1 or -1.
fn constant_word(word: u32, nzcv: u8) -> bool {
    sources(word, nzcv).is_some_and(|v| v.is_empty()) && word & 0x1f00_0000 != 0x1000_0000 && !reads_stack_pointer(word) && !select_of_flag(word)
}

fn is_movk(word: u32) -> bool { (word >> 24) & 0x1f == 0b10010 && (word >> 23) & 1 == 1 && (word >> 29) & 3 == 3 }

/// The bits of the float `fmov` takes from its 8-bit immediate (the ARM manual's VFPExpandImm).
fn vfp_expand(imm8: u32, double: bool) -> u64 {
    let (sign, b6, mid, frac) = (u64::from(imm8 >> 7), u64::from((imm8 >> 6) & 1), u64::from((imm8 >> 4) & 3), u64::from(imm8 & 0xf));
    if double {
        (sign << 63) | ((((b6 ^ 1) << 10) | (if b6 == 1 { 0xff << 2 } else { 0 }) | mid) << 52) | (frac << 48)
    } else {
        (sign << 31) | ((((b6 ^ 1) << 7) | (if b6 == 1 { 0x1f << 2 } else { 0 }) | mid) << 23) | (frac << 19)
    }
}

/// The constant that step `i` makes and the earlier steps it is made of (a `movk`'s `movz` and `movk`s), when it is the last word
/// of one.
fn constant_chain(steps: &[Step], i: usize) -> Option<(Constant, Vec<usize>)> {
    let step = steps.get(i)?;
    let w = step.word;
    if w & 0xff20_1fe0 == 0x1e20_1000 {
        // fmov s, #imm and fmov d, #imm
        let double = match (w >> 22) & 3 { 0 => false, 1 => true, _ => return None };
        let value = vfp_expand((w >> 13) & 0xff, double);
        return Some((Constant { at: i, value, size: if double { 8 } else { 4 }, float: true }, Vec::new()));
    }
    let rd = destination(w)?;
    let size = width_of(w);
    let value = result(steps, i)? & byte_mask(size);
    let made = Constant { at: i, value, size, float: false };
    if constant_word(w, step.nzcv) { return Some((made, Vec::new())); }
    if !is_movk(w) { return None; }
    let before = trace_back(steps, i, &[Live { reg: Reg::X(rd), lo: 0, hi: size }]);
    let pure = before.end == End::Done && before.inputs.is_empty() && before.others.is_empty() && before.bases.is_empty()
        && !before.trail.is_empty() && before.trail.iter().all(|&j| constant_word(steps[j].word, steps[j].nzcv) || is_movk(steps[j].word));
    pure.then_some((made, before.trail))
}

/// 4 for a `w` form and 8 for an `x` form.
fn width_of(word: u32) -> u64 { if word >> 31 == 1 { 8 } else { 4 } }

fn byte_mask(size: u64) -> u64 { if size >= 8 { u64::MAX } else { (1u64 << (8 * size)) - 1 } }

/// How many bytes of its register operands the word reads: all of an `x` form, the low half of a `w` form, and the field that an
/// extension takes (`sxtb`, `uxth`, `sxtw`).
fn read_width(word: u32) -> u64 {
    let natural = width_of(word);
    if (word >> 24) & 0x1f == 0b10011 && (word >> 23) & 1 == 0 && (word >> 16) & 0x3f == 0 && matches!((word >> 29) & 3, 0 | 2) {
        return natural.min((u64::from((word >> 10) & 0x3f) + 1).div_ceil(8));
    }
    natural
}

/// Where a trace held a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held { Step(usize), Input(Input), Constant(Constant) }

/// The most registers `held` traces before it gives up. A formatter's chain from a digit to its number is a few per digit.
const HELD_LOOKS: usize = 4096;

/// The deepest the walk recurses, from one side to the sides behind it. A debug build's test thread has 2 MiB of stack, and a chain of two
/// thousand adds overflowed it; a number that was made by more steps than this behind the digit is not known. The search for divisions
/// recurses beside it, and has the same bound (`nested`).
const HELD_DEPTH: usize = 256;

/// Where `trace` held the number `n`: the step that made it, the input it was read from, or the constant it is. `None` is "not known" and
/// is the answer wherever the walk cannot tell, because a place named wrongly sends the user to a line the number never passed.
///
/// Equal values prove nothing: the divisor 10 equals the number 10, the product `10 * 10` the number 100, the digit `'5'` the number 53.
/// So the walk goes by what each instruction does with its operands. `text` is the byte the trace was seeded with, when it was a byte of
/// the text; it is `None` when the seed was a table entry's address (the trace's `seed` is then its base and its index).
///
/// 1. **Where it goes.** What the seed holds was made *from* the number. A character is never the number, even when it equals it: not the step
///    that made it, and not what `kept` hands it to while the value is unchanged. An index or a byte offset into a table that equals the
///    number may be the very register the number was in (`"0123456789"[n % 10]` below ten), or equal it by chance (`2 * 99 + 1` is 199): that
///    is a doubt, and the whole answer is `None`. The walk goes on behind the seed, from an instruction to the operands that can carry the
///    number, each resolved by `trace_back` from that step with that register as the seed: the one register operand of an immediate form, a
///    shift, an extension or a bit-field extract; the first operand of `sub` and `subs`, never what is taken away (for a negative number,
///    `neg` passes to the operand it negates); the minuend of `msub`; the dividend of `udiv` and `sdiv`; what a shift by a register shifts;
///    the side a select takes; each operand of `add`, `orr`, `and`, `mul`, `madd`, their long forms and `umulh`, where a side made of
///    constants is passed over when another side is not. A side that is an address (an `adrp` base, the stack pointer, a flag) or a value
///    read from memory that is not the number ends there with nothing. Any other instruction, a register the window does not account for,
///    one the trace does not follow, or one not whole in a register (written in two halves) makes the whole answer `None`.
/// 2. **What it finds.** On each side, the first result, input or constant whose value is the number, compared in its own width, and for a
///    negative number as its two's complement. It looks no further back by value: from there it goes on only through `kept`, to what made
///    the number. `Step` where `kept` names no operand, else the `Input` or `Constant` reached. `kept` holds only where the code makes it
///    hold: the 1 of a multiplication, the 0 of an addition or of a product, beside the operand it hands on, is a constant or was made from
///    that operand. A 1 or a 0 read from memory is data, and `x * 10` with `x` loaded as 1 is a product, not the constant 10. That is said of
///    a register that holds the number; behind the seed, whose value is a character, or an offset that is not the number, a step hands its
///    operand on by the values (`'5' | 0` is the `'5'` whether the 0 was loaded or not).
/// 3. **More than one.** Sides that lead to one origin are one answer. Two origins are `None`.
/// 4. **A flag, the stack pointer, a table.** A byte of text that has a comparison's answer or the stack pointer in what made it is not
///    known: the add that put the answer in is the step that made the number, and the walk cannot tell it from the operand beside it. The
///    same goes for a table's address when its index has one in it. An index scaled by the size of the access (`ldrh w0, [x8, x9, lsl #1]`)
///    is the entry number, and is looked at as any operand is.
/// 5. **How deep.** The walk goes at most `HELD_DEPTH` sides down from one to the next, and looks at most `HELD_LOOKS` registers, for the
///    two runs of 6 together; a number made further back than that is not known. Nor is one where the search for the divisions of 6 goes
///    deeper than `HELD_DEPTH` calls.
/// 6. **Agreement.** Decimal digits come from a number only by a division by a power of ten, so at a step that combines a digit with anything
///    else the number is behind the digit, and a digit or-ed with data that equals the number by chance (`3 | 0x20` is the number 35) is no
///    place the number was made. The walk is run again with that rule: a side that has such a division behind it answers alone, and the
///    step's own result is not compared. Where it names a different place the answer is `None`; where it names the same one, or none (no
///    such division, two places, a side that cannot be followed), the first run's answer stands. So the second run can only take an
///    answer away: it is wrong where a division by a power of ten makes the number (a page count, `b / 10 + 1` of b = 1, is a place the
///    rule would name wrongly), and must never name a place by itself.
pub fn held(steps: &[Step], trace: &Trace, n: &Num, text: Option<u8>) -> Option<Held> { held_by(steps, trace, n, text, true) }

/// `held`, with `agree` saying whether the walk is run a second time under the rule that decimal digits come from a number only by a division by
/// a power of ten (6 above). Without it the answer is the walk's own, which `held`'s is always one of, or `None`.
fn held_by(steps: &[Step], trace: &Trace, n: &Num, text: Option<u8>, agree: bool) -> Option<Held> {
    if trace.end != End::Done { return None; }
    if text.is_some() && !matches!(trace.seed.as_slice(), [one] if one.hi == one.lo + 1) { return None; }
    let mut walk = Walk {
        steps, n, looks: 0, depth: 0, searching: 0, too_deep: false, made: HashMap::new(), done: HashMap::new(), neutral: HashMap::new(),
        divides: HashMap::new(), decimal: false,
    };
    let Out::Found(first) = walk.run(trace, text) else { return None };
    if !agree { return Some(first); }
    // The same traces answer again (`made` is the code's and the values', and the looks are counted once for both runs); what a side found is not
    // kept, since it was found by the other rule.
    (walk.decimal, walk.done) = (true, HashMap::new());
    match walk.run(trace, text) {
        _ if walk.too_deep => None,
        Out::Found(other) if !same_place(&first, &other) => None,
        _ => Some(first),
    }
}

/// The index register of a load whose offset is scaled by the size of the access: `ldrh w0, [x8, x9, lsl #1]` is the register x9.
fn scaled_index(step: &Step) -> Option<Reg> {
    let Insn::Load { addr: Addr::Reg { rm, shift, .. }, .. } = decode(step.word) else { return None };
    (shift != 0).then_some(Reg::X(rm))
}

/// How many bytes of its operand `reg` the word reads as an index: the low ones where it adds an extended register (`add x8, x8, w9, uxtw #1`
/// reads w9), else `natural`.
fn index_width(word: u32, reg: u8, natural: u64) -> u64 {
    let extended = (word >> 24) & 0x1f == 0b01011 && (word >> 21) & 1 == 1 && (word >> 16) & 31 == u32::from(reg);
    if extended { 1 << ((word >> 13) & 3) } else { natural }
}

/// The bytes of the register a seed names, as the step that reads it sees them.
fn seed_value(step: &Step, seed: Live) -> Option<u64> {
    let Reg::X(r) = seed.reg else { return None };
    Some((step.x[r as usize] >> (8 * seed.lo)) & byte_mask(seed.hi - seed.lo))
}

/// What the walk found along one or more sides.
#[derive(Clone, Copy, Debug)]
enum Out { Found(Held), Nothing, Abort }

/// Two sides: both found it in one place, or one found it, or neither; and any doubt is a doubt.
fn join(a: Out, b: Out) -> Out {
    match (a, b) {
        (Out::Abort, _) | (_, Out::Abort) => Out::Abort,
        (Out::Nothing, x) | (x, Out::Nothing) => x,
        (Out::Found(x), Out::Found(y)) if same_place(&x, &y) => Out::Found(x),
        (Out::Found(_), Out::Found(_)) => Out::Abort,
    }
}

/// Memory loaded twice with nothing written between is one place, however many loads read it.
fn same_place(a: &Held, b: &Held) -> bool {
    match (a, b) {
        (Held::Step(x), Held::Step(y)) => x == y,
        (Held::Constant(x), Held::Constant(y)) => x.at == y.at,
        (Held::Input(x), Held::Input(y)) => x.addr == y.addr && x.size == y.size,
        _ => false,
    }
}

/// What made a register just before a step.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Arithmetic: the newest step of the register's trail.
    Step(usize),
    Constant(Constant),
    /// Memory that nothing in the window wrote, with the register the load filled.
    Input(Input, u64),
    /// The zero register, or a store of it.
    Zero,
    /// Not known: the window ends, an instruction is not followed, or the value is not whole in a register.
    Abort,
}

/// `address`: an address from the code, the stack pointer or a flag went into it, so it is no number (but a table's address is where the
/// walk starts). `flagged`: the stack pointer or a comparison's answer did, which no table is. `plain`: made of the code alone, with no
/// memory, address or flag in it.
#[derive(Clone, Copy, Debug)]
struct Made { kind: Kind, plain: bool, address: bool, flagged: bool }

/// Whether `v` is a power of ten above 1: the divisor of a decimal digit.
fn is_decimal_base(v: u64) -> bool {
    v >= 10 && std::iter::successors(Some(v), |&v| (v % 10 == 0).then_some(v / 10)).last() == Some(1)
}

/// Whether `word` is `umull`, `smull`, `umulh` or `smulh`, the multiplications a division by a constant is made of.
fn is_product_by_reciprocal(word: u32) -> bool {
    (word >> 24) & 0x1f == 0b11011 && match ((word >> 21) & 7, (word >> 15) & 1) { (1 | 5, 0) => (word >> 10) & 31 == 31, (2 | 6, 0) => true, _ => false }
}

/// Whether `m` is the multiplier a division by a power of ten is made of: `m * 10^j` is a power of two and a little more (`0xcccccccd * 10` is
/// 2^35 + 2). A multiplier below 2^28 is no reciprocal of a divisor a word can have, and `x * 2` is not a division.
fn is_decimal_reciprocal(m: u64) -> bool {
    m >= 1 << 28 && (1..=19u32).any(|j| {
        let d = 10u128.pow(j);
        u128::from(m).checked_mul(d).is_some_and(|p| p - (1u128 << (127 - p.leading_zeros())) < d)
    })
}

struct Walk<'a> {
    steps: &'a [Step],
    n: &'a Num,
    looks: usize,
    /// How many sides deep the walk is.
    depth: usize,
    /// How many calls deep the search for divisions is (`nested`), and whether it ever gave up at the bound.
    searching: usize,
    too_deep: bool,
    made: HashMap<(usize, u8, u64, u64), Made>,
    /// Keyed by the step, the register, the bytes read, and whether the side may be a digit (`side_with`).
    done: HashMap<(usize, u8, u64, bool), Out>,
    /// Whether the identity `kept` found at a step holds by the code: the step, the register it kept and the neutral register.
    neutral: HashMap<(usize, u8, u8), bool>,
    /// The first division the makers of a register meet going back from a step, by the step, the register and the bytes read.
    divides: HashMap<(usize, u8, u64), Option<usize>>,
    /// Whether this run goes by the rule that the number is behind a digit (6 of `held`).
    decimal: bool,
}

/// The most steps `division_behind` goes back through, one operand to its maker, to find a division.
const DIVISION_HOPS: usize = 4;

impl Walk<'_> {
    /// What the walk finds from the seeds of `trace`, and `Out::Abort` where `held` gives no answer without one.
    fn run(&mut self, trace: &Trace, text: Option<u8>) -> Out {
        let Some(from) = self.steps.get(trace.from) else { return Out::Abort };
        let mut found = Out::Nothing;
        let scaled = scaled_index(from);
        for seed in &trace.seed {
            let made = self.made(trace.from, *seed);
            // The entry number of a table is where the number may be, like any operand; the offset it scales to is no register.
            if scaled == Some(seed.reg) {
                found = join(found, self.side(trace.from, *seed));
                continue;
            }
            let start = match made.kind {
                Kind::Step(j) => j,
                Kind::Abort => return Out::Abort,
                // The seed is a constant, an input, an address or zero: nothing behind it was made into it by arithmetic.
                _ => continue,
            };
            // A caller that says the seed is this byte must be right about it.
            let Some(own) = seed_value(from, *seed) else { return Out::Abort };
            if text.is_some_and(|b| u64::from(b) != own) { return Out::Abort; }
            // A character is passed over whatever it equals. An index or an offset that equals the number may be the register the number was in, and
            // what is behind that is what the number was made from.
            if text.is_none() && self.n.holds(own, seed.hi - seed.lo) { return Out::Abort; }
            found = join(found, if made.address {
                // A byte of text was made by arithmetic, never read at an address, and a comparison's answer or the stack pointer in a table's
                // address is no base from the code.
                if text.is_some() || made.flagged { return Out::Abort; }
                // A table's address is a base from the code and an index made from the number; the index is passed like a character is.
                self.behind_address(start)
            } else {
                self.behind_seed(start)
            });
        }
        found
    }

    /// What made the bytes `live` just before step `at`, by tracing that register alone.
    fn made(&mut self, at: usize, live: Live) -> Made {
        let abort = Made { kind: Kind::Abort, plain: false, address: false, flagged: false };
        let Reg::X(r) = live.reg else { return abort };
        let key = (at, r, live.lo, live.hi);
        if let Some(m) = self.made.get(&key) { return *m; }
        self.looks += 1;
        let m = if self.looks > HELD_LOOKS { abort } else { self.look(at, r, live) };
        self.made.insert(key, m);
        m
    }

    fn look(&self, at: usize, r: u8, live: Live) -> Made {
        let abort = Made { kind: Kind::Abort, plain: false, address: false, flagged: false };
        let Some(here) = self.steps.get(at).map(|s| s.x[r as usize]) else { return abort };
        let t = trace_back(self.steps, at, &[live]);
        if t.end != End::Done { return abort; }
        let flagged = !t.others.is_empty();
        let address = flagged || !t.bases.is_empty();
        let plain = t.inputs.is_empty() && !address;
        // What the trace says made it must be the whole of it: a register read from two stores is made by neither.
        let bytes = byte_mask(live.hi) & !byte_mask(live.lo);
        let whole = |v: u64| (v ^ here) & bytes == 0;
        match (t.trail.first(), t.inputs.as_slice()) {
            (Some(&j), _) if !result(self.steps, j).is_some_and(whole) => abort,
            (Some(&j), _) => match constant_chain(self.steps, j) {
                Some((c, _)) => Made { kind: Kind::Constant(c), plain, address, flagged },
                None => Made { kind: Kind::Step(j), plain, address, flagged },
            },
            (None, [one]) => match input_register(self.steps, one) {
                Some(v) if whole(v) => Made { kind: Kind::Input(*one, v), plain, address, flagged },
                _ => abort,
            },
            (None, []) => Made { kind: Kind::Zero, plain, address, flagged },
            _ => abort,
        }
    }

    /// The number's place on the side that reads `live` at step `at`.
    fn side(&mut self, at: usize, live: Live) -> Out { self.side_with(at, live, true) }

    /// The same, where `digit` says the register may be a digit made from the number. It may not be where it is the number a division reads: what
    /// made that is judged as the making of the number, whatever a division behind it says.
    fn side_with(&mut self, at: usize, live: Live, digit: bool) -> Out {
        let Reg::X(r) = live.reg else { return Out::Abort };
        let key = (at, r, live.hi, digit);
        if let Some(o) = self.done.get(&key) { return *o; }
        if self.depth >= HELD_DEPTH { return Out::Abort; }
        self.depth += 1;
        let made = self.made(at, live);
        let o = match made.kind {
            Kind::Abort => Out::Abort,
            _ if made.address => Out::Nothing,
            // Zero is a number nobody can name.
            Kind::Zero => if self.n.abs == 0 { Out::Abort } else { Out::Nothing },
            Kind::Constant(c) => if self.n.holds(c.value, c.size) { Out::Found(Held::Constant(c)) } else { Out::Nothing },
            Kind::Input(i, v) => if self.n.holds(v, live.hi) { Out::Found(Held::Input(i)) } else { Out::Nothing },
            Kind::Step(j) => match result(self.steps, j) {
                // A step that has a digit on one of its sides is not compared with the number, whatever it returned: a digit or-ed with a bit
                // is the number 35 by chance, as the digit is no more the number than it. A division itself is: a quotient or a remainder that
                // is the number was made by it.
                _ if digit && self.division_edges(j).is_none() && self.divided(j) => self.behind(j, None),
                // What multiplies by the reciprocal returned neither the number nor a digit of it (0 times the reciprocal is the number 0).
                _ if digit && self.decimal && is_product_by_reciprocal(self.steps[j].word) => self.behind(j, None),
                Some(v) if self.n.holds(v, width_of(self.steps[j].word)) => self.origin(j),
                _ => self.behind(j, None),
            },
        };
        self.depth -= 1;
        self.done.insert(key, o);
        o
    }

    /// The registers a division by a power of ten at step `k` takes its number from, with the bytes of each, or `None` when `k` is none. Decimal
    /// digits come from a number only by that division: the dividend of `udiv` and `sdiv`, the minuend of `msub`, the minuend of a `sub` that takes
    /// away a multiple of a quotient of that same number (the form `n - n / 10 * 10` has unoptimised), and the operand that `umull`, `smull`,
    /// `umulh` and `smulh` multiply by the reciprocal a division by a constant is made of. A division by another number (`b / 4096` of a page count)
    /// makes numbers, and the one that is the number is where it was made.
    fn division_edges(&mut self, k: usize) -> Option<Vec<(u8, u64)>> {
        if !self.decimal { return None; }
        let w = self.steps[k].word;
        let (rn, rm, ra) = (((w >> 5) & 31) as u8, ((w >> 16) & 31) as u8, ((w >> 10) & 31) as u8);
        let natural = width_of(w);
        // The operand of a multiplication by the reciprocal of a power of ten that is not the reciprocal: the number. Either may be, when both are.
        let by_a_reciprocal = |bytes: u64| {
            let (n, m) = (self.steps[k].x[rn as usize] & byte_mask(bytes), self.steps[k].x[rm as usize] & byte_mask(bytes));
            let mut edges = Vec::new();
            if is_decimal_reciprocal(m) { edges.push((rn, bytes)); }
            if is_decimal_reciprocal(n) { edges.push((rm, bytes)); }
            (!edges.is_empty()).then_some(edges)
        };
        let divisor = |r: u8| is_decimal_base(self.steps[k].x[r as usize] & byte_mask(natural));
        match (w >> 24) & 0x1f {
            // udiv, sdiv
            0b11010 if (w >> 21) & 7 == 0b110 && w & 0x6000_0000 == 0 && matches!((w >> 10) & 0x3f, 2 | 3) => divisor(rm).then(|| vec![(rn, natural)]),
            0b11011 => match ((w >> 21) & 7, (w >> 15) & 1) {
                // msub: the quotient times the divisor taken from the number, and either may be the divisor
                (0, 1) => (divisor(rn) || divisor(rm)).then(|| vec![(ra, natural)]),
                // smull, umull (smaddl and umaddl with the zero register added)
                (1 | 5, 0) if ra == 31 => by_a_reciprocal(4),
                // smulh, umulh
                (2 | 6, 0) => by_a_reciprocal(8),
                _ => None,
            },
            // sub, subs of a shifted register
            0b01011 if (w >> 30) & 1 == 1 && (w >> 21) & 1 == 0 && rm != 31 && rn != 31 => {
                self.nested(|walk| walk.takes_away_a_multiple(k, rn, rm, natural).then(|| vec![(rn, natural)]))
            }
            _ => None,
        }
    }

    /// Whether the `sub` at step `k` takes away from `rn` a multiple of a quotient of `rn`: `rm` is made by something and not the quotient itself
    /// (`n - n / 10` is no digit), and that something has a division behind it, of the number the sub reads.
    fn takes_away_a_multiple(&mut self, k: usize, rn: u8, rm: u8, natural: u64) -> bool {
        let Kind::Step(taken) = self.made(k, Live { reg: Reg::X(rm), lo: 0, hi: natural }).kind else { return false };
        if self.division_edges(taken).is_some() { return false; }
        let Some(carry) = carriers(&self.steps[taken], self.n.neg) else { return false };
        let mask = byte_mask(natural);
        carry.regs.into_iter().filter(|&(r, _)| r != 31).any(|(r, hi)| {
            let Some(d) = self.division_behind(taken, Live { reg: Reg::X(r), lo: 0, hi }, 0) else { return false };
            let Some(edges) = self.division_edges(d) else { return false };
            edges.iter().any(|&(e, _)| self.steps[d].x[e as usize] & mask == self.steps[k].x[rn as usize] & mask)
        })
    }

    /// The first division among the makers of `live` as step `at` reads it, going back through at most `DIVISION_HOPS` steps from one operand to
    /// its maker.
    fn division_behind(&mut self, at: usize, live: Live, hops: usize) -> Option<usize> {
        if !self.decimal { return None; }
        let Reg::X(r) = live.reg else { return None };
        let key = (at, r, live.hi);
        if hops == 0 && self.divides.contains_key(&key) { return self.divides[&key]; }
        let Kind::Step(k) = self.made(at, live).kind else { return None };
        let found = if self.division_edges(k).is_some() {
            Some(k)
        } else if hops >= DIVISION_HOPS {
            None
        } else {
            let carry = carriers(&self.steps[k], self.n.neg);
            carry.and_then(|c| self.nested(|walk| {
                c.regs.into_iter().filter(|&(r, _)| r != 31).find_map(|(r, hi)| walk.division_behind(k, Live { reg: Reg::X(r), lo: 0, hi }, hops + 1))
            }))
        };
        if hops == 0 { self.divides.insert(key, found); }
        found
    }

    /// What `look` finds, one call deeper into the search for divisions. What a `sub` takes away may be made by a `sub` too, and what that one takes
    /// away, so the search goes as deep as the code is long; past `HELD_DEPTH` calls it gives up (`too_deep`), and the number is not known.
    fn nested<T>(&mut self, look: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        if self.searching >= HELD_DEPTH {
            self.too_deep = true;
            return None;
        }
        self.searching += 1;
        let found = look(self);
        self.searching -= 1;
        found
    }

    /// Whether an operand of step `j` has a division among its makers: a digit on one of its sides, and so the number behind it.
    fn divided(&mut self, j: usize) -> bool {
        let Some(carry) = carriers(&self.steps[j], self.n.neg) else { return false };
        carry.regs.into_iter().any(|(r, hi)| r != 31 && self.division_behind(j, Live { reg: Reg::X(r), lo: 0, hi }, 0).is_some())
    }

    /// The number's place through a division, when a side of step `j` has one. Decimal digits come from a number only by division, so a step
    /// that combines a digit with anything else has the number behind the digit, and the side that reaches it so answers alone: what else the
    /// step reads is not looked at, and what it returned is not compared with the number. A step that is a division answers by the registers it
    /// divides. `None` when no side of the step has one, and the walk goes by its other rules.
    fn through_division(&mut self, j: usize) -> Option<Out> {
        let mut out = None;
        if let Some(edges) = self.division_edges(j) {
            for (r, hi) in edges {
                out = Some(join(out.unwrap_or(Out::Nothing), self.side_with(j, Live { reg: Reg::X(r), lo: 0, hi }, false)));
            }
        } else {
            for (r, hi) in carriers(&self.steps[j], self.n.neg)?.regs.into_iter().filter(|&(r, _)| r != 31) {
                let live = Live { reg: Reg::X(r), lo: 0, hi };
                if self.division_behind(j, live, 0).is_some() { out = Some(join(out.unwrap_or(Out::Nothing), self.side(j, live))); }
            }
        }
        out
    }

    /// Whether the operand `r` of step `j` is, or has behind it, a division.
    fn reaches_division(&mut self, j: usize, r: u8) -> bool {
        if self.division_edges(j).is_some_and(|edges| edges.iter().any(|&(e, _)| e == r)) { return true; }
        let Some(carry) = carriers(&self.steps[j], self.n.neg) else { return false };
        carry.regs.into_iter().any(|(c, hi)| c == r && self.division_behind(j, Live { reg: Reg::X(c), lo: 0, hi }, 0).is_some())
    }

    /// The register `step j` hands on unchanged (`kept`), when it does by the code: the operand beside it that made it so (the 1 of a
    /// multiplication, the 0 of an addition or of a product) is a constant or was made from what the kept register was made from. A 1 or 0
    /// read from memory is data, and the number the step returned is then made by it: `x * 10` with `x` loaded as 1 is a product. This is
    /// for a register that holds the number (`origin`); behind the seed the walk is on the text's own value and `kept` is by the values.
    fn kept_by_code(&mut self, j: usize) -> Option<u8> {
        let step = &self.steps[j];
        let reg = result(self.steps, j).and_then(|v| kept(step, v))?;
        let beside = neutral(step, reg)?;
        beside.into_iter().all(|other| self.is_neutral_by_code(j, reg, other)).then_some(reg)
    }

    /// Whether `other`, read by step `j` beside the kept register `reg`, is a constant or was made from `reg` (and nothing else but the code):
    /// the quotient `n / 10` beside the `n` that `n - q * 10` keeps when `n` is below 10. A 1 or 0 that `reg` was made from, or that was
    /// read from memory `reg` was not, is data, and the step made its result from it.
    fn is_neutral_by_code(&mut self, j: usize, reg: u8, other: u8) -> bool {
        if let Some(known) = self.neutral.get(&(j, reg, other)) { return *known; }
        let width = width_of(self.steps[j].word);
        let (theirs, ours) = (self.made(j, Live { reg: Reg::X(other), lo: 0, hi: width }), self.made(j, Live { reg: Reg::X(reg), lo: 0, hi: width }));
        // The walk is in a lineage with no address, flag or stack pointer in it (those end a side), so neither operand has one.
        let ok = match theirs.kind {
            Kind::Abort => false,
            _ if theirs.plain => true,
            _ => {
                // Made from memory, so from the memory `reg` was made from and no other, by way of the step that made `reg`.
                let overlap = |a: &Input, b: &Input| a.addr < b.addr + b.size && b.addr < a.addr + a.size;
                let (a, b) = (trace_back(self.steps, j, &[Live { reg: Reg::X(other), lo: 0, hi: width }]), trace_back(self.steps, j, &[Live { reg: Reg::X(reg), lo: 0, hi: width }]));
                let through = match ours.kind {
                    Kind::Step(k) => a.trail.contains(&k),
                    _ => true,
                };
                through && a.inputs.iter().all(|i| b.inputs.iter().any(|k| overlap(i, k)))
            }
        };
        self.neutral.insert((j, reg, other), ok);
        ok
    }

    /// From step `start`, whose result is the number, to what made it: through every operand `kept` says came back unchanged.
    fn origin(&mut self, start: usize) -> Out {
        let (mut j, mut width) = (start, width_of(self.steps[start].word));
        loop {
            let Some(reg) = self.kept_by_code(j) else { return Out::Found(Held::Step(j)) };
            // The operand is read in the width of the instruction, or of the field an extension takes.
            width = width.min(read_width(self.steps[j].word));
            let made = self.made(j, Live { reg: Reg::X(reg), lo: 0, hi: width });
            match made.kind {
                _ if made.address => return Out::Abort,
                Kind::Step(next) if result(self.steps, next).is_some_and(|v| self.n.holds(v, width_of(self.steps[next].word))) => j = next,
                Kind::Constant(c) if self.n.holds(c.value, c.size) => return Out::Found(Held::Constant(c)),
                Kind::Input(i, v) if self.n.holds(v, width) => return Out::Found(Held::Input(i)),
                _ => return Out::Abort,
            }
        }
    }

    /// The number's place behind the step that made a seed: past it, and past each step that hands the seed's value on. What those steps read
    /// besides the operand they hand on can still carry the number (`2 * r` is the operand 2 when `r` is 1), so it is looked at.
    ///
    /// What this walks is the seed's own value: a character, which is never the number, or a table's index or byte offset that does not equal it
    /// (one that does is a doubt before the walk gets here, in `run` and `behind_address`). So the operand that holds it is the seed handed on
    /// and is never compared with the number, whatever sits beside it or whichever step it is: a 0 read from memory and or-ed in,
    /// `'5' | 0x20`, an add of the zero register. That operand is the one `kept` names (by the values here, not by the code, which `origin`
    /// asks), or else the one operand that holds the value; two that do are in doubt, since neither is the one the seed came from. The place
    /// of the operand is never named here; once the walk reaches a register that holds the number, `side` and `origin` judge it, and `origin`
    /// asks the code.
    fn behind_seed(&mut self, start: usize) -> Out {
        let (mut j, mut width, mut out) = (start, width_of(self.steps[start].word), Out::Nothing);
        loop {
            let (step, value) = (&self.steps[j], result(self.steps, j));
            let reg = match value.and_then(|v| kept(step, v)) {
                Some(reg) => reg,
                None => {
                    // A register 31 is the zero register, and reads 0 (where the encoding means the stack pointer, a seed made from it ends the walk
                    // before it starts, in `held`, so it holds nothing here).
                    let read = |r: u8| if r == 31 { 0 } else { step.x[r as usize] };
                    let holders: Vec<u8> = carriers(step, self.n.neg).map_or_else(Vec::new, |c| {
                        c.regs.iter().filter(|&&(r, bytes)| Some(read(r) & byte_mask(bytes)) == value.map(|v| v & byte_mask(bytes))).map(|r| r.0).collect()
                    });
                    // A seed of 0 is the exception for a number that is not 0: no operand that holds it can hold the number, and the walk must
                    // go on behind them (the 0 of `2 * (100 % 100)` plus a 0 from memory was made from the 100).
                    match holders.as_slice() {
                        _ if value == Some(0) && self.n.abs != 0 => return join(out, self.behind(j, None)),
                        [] => return join(out, self.behind(j, None)),
                        [31] => return Out::Abort,
                        &[reg] => reg,
                        _ => return Out::Abort,
                    }
                }
            };
            // A seed handed on from an operand that has a division behind it has the number there, and nothing beside it is looked at.
            if !self.reaches_division(j, reg) { out = join(out, self.behind(j, Some(reg))); }
            width = width.min(read_width(self.steps[j].word));
            match self.made(j, Live { reg: Reg::X(reg), lo: 0, hi: width }).kind {
                Kind::Step(next) => j = next,
                Kind::Abort => return Out::Abort,
                _ => return out,
            }
        }
    }

    /// The number's place behind the step `j` that made an address: its base from the code ends with nothing, and what is added to it is an
    /// index that was made from the number, so it is passed over. One that equals the number is in doubt, as it is where the load reads it
    /// (`run`): the entry 57 of a table of pairs is the register the number 57 was in, and the offset `2 * 99 + 1` is 199 by chance.
    fn behind_address(&mut self, j: usize) -> Out {
        let step = &self.steps[j];
        let Some(carry) = carriers(step, self.n.neg) else { return Out::Abort };
        if self.depth >= HELD_DEPTH { return Out::Abort; }
        self.depth += 1;
        let mut out = Out::Nothing;
        for (reg, hi) in carry.regs {
            if reg == 31 { continue; }
            let made = self.made(j, Live { reg: Reg::X(reg), lo: 0, hi });
            out = join(out, match made.kind {
                Kind::Abort => Out::Abort,
                Kind::Step(_) if self.n.holds(step.x[reg as usize], index_width(step.word, reg, hi)) => Out::Abort,
                Kind::Step(k) if made.address => self.behind_address(k),
                Kind::Step(k) => self.behind_seed(k),
                // A constant, memory or zero is an index or a pointer with nothing made of the number behind it.
                _ => Out::Nothing,
            });
        }
        self.depth -= 1;
        out
    }

    /// The number's place behind step `j`, which did not make it: through the operands of that instruction that can carry it, but not
    /// `except`, which the caller has already followed.
    fn behind(&mut self, j: usize, except: Option<u8>) -> Out {
        if let Some(o) = self.through_division(j) { return o; }
        let step = &self.steps[j];
        let Some(carry) = carriers(step, self.n.neg) else { return Out::Abort };
        let mut sides = Vec::new();
        for (reg, hi) in carry.regs {
            if reg == 31 { continue; }
            let live = Live { reg: Reg::X(reg), lo: 0, hi };
            let made = self.made(j, live);
            // An address ends its side with nothing, and is not a side that makes the others constants.
            if !made.address { sides.push((reg, live, made.plain)); }
        }
        // A side made of constants is passed over when another side is not made of them; when all are, all are looked at.
        let skip = carry.each && sides.iter().any(|s| !s.2);
        let mut out = Out::Nothing;
        for (reg, live, plain) in sides {
            if !(skip && plain) && except != Some(reg) { out = join(out, self.side(j, live)); }
        }
        out
    }
}

/// The register operands of an integer word that can carry a number to its result, with the bytes of each it reads, and whether every one
/// of them may (`each`) or the list is the one operand there is. `None` for a word the walk has no rule for.
struct Carry { regs: Vec<(u8, u64)>, each: bool }

fn carriers(step: &Step, negative: bool) -> Option<Carry> {
    let (w, nzcv) = (step.word, step.nzcv);
    let (rn, rm, ra) = (((w >> 5) & 31) as u8, ((w >> 16) & 31) as u8, ((w >> 10) & 31) as u8);
    let natural = width_of(w);
    let one = |r: u8, bytes: u64| Some(Carry { regs: vec![(r, bytes)], each: false });
    let each = |regs: &[(u8, u64)]| Some(Carry { regs: regs.to_vec(), each: true });
    match (w >> 24) & 0x1f {
        // add, sub, adds, subs and and, orr, eor, ands of an immediate
        0b10001 => one(rn, natural),
        0b10010 if (w >> 23) & 1 == 0 => one(rn, natural),
        // shifts, extensions and extracts (ubfm, sbfm); bfm reads the register it inserts into as well, and extr two registers
        0b10011 if (w >> 23) & 1 == 0 && matches!((w >> 29) & 3, 0 | 2) => one(rn, read_width(w)),
        // add and adds of registers: each; sub and subs: the first, never what is taken away; but a negative number's digits spell its
        // magnitude, which `0 - x` made, so there it is the negated operand that holds the number
        0b01011 if (w >> 30) & 1 == 0 => each(&[(rn, natural), (rm, natural)]),
        0b01011 if negative && (if rn == 31 { (w >> 21) & 1 == 0 } else { step.x[rn as usize] & byte_mask(natural) == 0 }) => one(rm, natural),
        0b01011 => one(rn, natural),
        // and, orr, ands of registers; the others (eor and the inverted forms) are no rule
        0b01010 if (w >> 21) & 1 == 0 && matches!((w >> 29) & 3, 0 | 1 | 3) => each(&[(rn, natural), (rm, natural)]),
        0b11010 => match (w >> 21) & 7 {
            // csel, csinc, csinv, csneg: the side taken
            0b100 if w & 0x2000_0000 == 0 && w & 0x800 == 0 => {
                Some(Carry { regs: sources(w, nzcv)?.into_iter().map(|r| (r, natural)).collect(), each: false })
            }
            // udiv and sdiv: the dividend; lslv, lsrv, asrv and rorv: what is shifted
            0b110 if w & 0x6000_0000 == 0 && matches!((w >> 10) & 0x3f, 2 | 3 | 8..=11) => one(rn, natural),
            _ => None,
        },
        0b11011 => match ((w >> 21) & 7, (w >> 15) & 1) {
            // madd and msub: each of three, and the minuend alone; smaddl and umaddl, smsubl and umsubl: likewise, the products read as words
            (0, 0) => each(&[(rn, natural), (rm, natural), (ra, natural)]),
            (1 | 5, 0) => each(&[(rn, 4), (rm, 4), (ra, 8)]),
            (0, 1) | (1 | 5, 1) => one(ra, natural),
            // smulh and umulh
            (2 | 6, 0) => each(&[(rn, 8), (rm, 8)]),
            _ => None,
        },
        _ => None,
    }
}

/// The whole register the load of `input` filled, when the input starts at the register's first byte.
fn input_register(steps: &[Step], input: &Input) -> Option<u64> {
    if input.float || input.size == 0 || input.size > 8 { return None; }
    let load = steps.get(input.at)?;
    let insn = decode(load.word);
    let Insn::Load { regs, .. } = &insn else { return None };
    let ea = effective_address(&insn, &load.x)?;
    let after = steps.get(input.at + 1)?;
    laid_out(regs).into_iter().find_map(|(r, offset, bytes)| match r {
        Reg::X(r) if r != 31 && ea.wrapping_add(offset) == input.addr && bytes >= input.size => Some(after.x[r as usize]),
        _ => None,
    })
}

/// The register operand that `step` returned unchanged, with nothing of the result coming from the others. `result` is the
/// register it wrote. `None` when no operand comes back unchanged, or when two do, and for an operand that is the zero register or
/// the stack pointer. It is as wide as the instruction: a `w` form compares the low 4 bytes. The words:
/// `and`, `ands` and `ubfm`/`sbfm` from bit 0 (an extension or a low mask) with a mask that clears nothing; `add`, `sub`, `orr` (with
/// zero) and `adds`/`subs` of the register or of an immediate of 0; `mul` by 1 and `udiv` by 1; `msub` whose product is 0 (the
/// minuend); and a select's side: either side of `csel`, the first of `csinc`, `csinv` and `csneg`, and the second of `csneg` where
/// its negation is itself.
///
/// Equal is not enough, and each rule says what else it needs: `sub(2, 1)` is 1, which is its second operand, and keeps nothing
/// because the second operand of a subtraction is taken away, not returned. This is what the values allow; whether the operand beside the
/// kept one is a constant of the code or data is `neutral`'s question, and the walk's.
fn kept(step: &Step, result: u64) -> Option<u8> {
    let w = step.word;
    let (rn, rm, ra) = (((w >> 5) & 31) as u8, ((w >> 16) & 31) as u8, ((w >> 10) & 31) as u8);
    let wide = w >> 31 == 1;
    let mask = if wide { u64::MAX } else { 0xffff_ffff };
    let result = result & mask;
    // A register as the word reads it. Register 31 is 0 here, and is never the one returned, so the stack pointer's value is no concern.
    let zr = |r: u8| if r == 31 { 0 } else { step.x[r as usize] & mask };
    // The one distinct register among those that came back; `None` for none, two, or the zero register.
    let one = |candidates: &[(u8, bool)]| {
        let mut back = candidates.iter().filter(|c| c.1).map(|c| c.0).collect::<Vec<u8>>();
        back.dedup();
        match back.as_slice() { [r] if *r != 31 => Some(*r), _ => None }
    };
    match (w >> 24) & 0x1f {
        // and, ands (immediate): the mask clears nothing
        0b10010 if (w >> 23) & 1 == 0 => if matches!((w >> 29) & 3, 0 | 3) { one(&[(rn, result == zr(rn))]) } else { None },
        // sbfm and ubfm from bit 0: sign and zero extensions, and a low mask. A sign extension of a register that holds only its field
        // (`sxtw x8, w8` of a negative word) returns the number it was given in more bits.
        0b10011 if (w >> 23) & 1 == 0 => if (w >> 16) & 0x3f == 0 && matches!((w >> 29) & 3, 0 | 2) {
            let field = u64::from((w >> 10) & 0x3f) + 1;
            let fits = field < 64 && zr(rn) >> field == 0;
            let widened = (w >> 29) & 3 == 0 && fits && result == (((zr(rn) << (64 - field)) as i64 >> (64 - field)) as u64 & mask);
            one(&[(rn, result == zr(rn) || widened)])
        } else {
            None
        },
        // add, sub, adds, subs of an immediate: of 0
        0b10001 => one(&[(rn, (w >> 10) & 0xfff == 0 && result == zr(rn))]),
        // and, ands, orr, shifted register; the inverted forms (bic, orn, eon) are not
        0b01010 if (w >> 21) & 1 == 0 => {
            let (vn, vm, unshifted) = (zr(rn), zr(rm), (w >> 10) & 0x3f == 0);
            match (w >> 29) & 3 {
                0 | 3 => one(&[(rn, result == vn), (rm, unshifted && result == vm)]),
                1 => one(&[(rn, result == vn && vm == 0), (rm, unshifted && result == vm && vn == 0)]),
                _ => None,
            }
        }
        // add and sub, shifted or extended register: what is added or taken is 0, so the result is the first operand (or, for an
        // add, the second, when it is added unshifted and unextended, and for a `sub` from 0 whose negation is itself)
        0b01011 => {
            let extended = (w >> 21) & 1 == 1;
            let plain = if extended { (w >> 10) & 7 == 0 && (w >> 13) & 7 == if wide { 3 } else { 2 } } else { (w >> 10) & 0x3f == 0 };
            let vn = zr(rn);
            // A subtraction from 0 returns what is taken away where its negation is itself: the most negative number (for 0 the first
            // operand is the one that comes back).
            let negated = (w >> 30) & 1 == 1 && !extended && vn == 0 && zr(rm) != 0;
            one(&[(rn, result == vn), (rm, ((w >> 30) & 1 == 0 || negated) && plain && result == zr(rm))])
        }
        // mul (madd with the zero register) by 1; msub and madd whose product is 0, which is when the addend comes back
        0b11011 if (w >> 21) & 7 == 0 => if (w >> 15) & 1 == 1 || ra != 31 {
            one(&[(ra, result == zr(ra))])
        } else {
            one(&[(rn, zr(rm) == 1 && result == zr(rn)), (rm, zr(rn) == 1 && result == zr(rm))])
        },
        0b11010 => match (w >> 21) & 7 {
            // csel keeps the side taken; csinc, csinv and csneg keep the first source, and the second only where the increment, inversion or
            // negation leaves it as it was (the most negative number, for a negation, and 0)
            0b100 if w & 0x2000_0000 == 0 && w & 0x800 == 0 => {
                let taken = if holds((w >> 12) & 0xf, step.nzcv) { rn } else { rm };
                one(&[(taken, result == zr(taken))])
            }
            // udiv by 1
            0b110 if w & 0x6000_0000 == 0 && (w >> 10) & 0x3f == 0b00_0010 => one(&[(rn, zr(rm) == 1 && result == zr(rn))]),
            _ => None,
        },
        _ => None,
    }
}

/// The registers read beside `kept` that made `step` hand it on unchanged: the other operand of an `add`, `sub`, `orr`, `and` or `mul` (the 0,
/// 0, 0, all ones and 1), of a division (the 1), and the factors of `madd` and `msub` that are 0. `Some` of none for a word whose identity
/// is in the word itself (an immediate, a shift, an extension, a select), and `None` where there is no operand to vouch for it: a product
/// that is 0 with neither factor 0, because it wrapped.
fn neutral(step: &Step, kept: u8) -> Option<Vec<u8>> {
    let w = step.word;
    let (rn, rm, ra) = (((w >> 5) & 31) as u8, ((w >> 16) & 31) as u8, ((w >> 10) & 31) as u8);
    let mask = if w >> 31 == 1 { u64::MAX } else { 0xffff_ffff };
    let other = if kept == rn { rm } else { rn };
    let regs = match (w >> 24) & 0x1f {
        // and, orr, add, sub of registers
        0b01010 | 0b01011 => vec![other],
        // madd and msub: with the addend kept, the factors that are 0; mul (madd with the zero register) keeps one factor of two
        0b11011 if (w >> 21) & 7 == 0 => if (w >> 15) & 1 == 1 || ra != 31 {
            let zeros: Vec<u8> = [rn, rm].into_iter().filter(|&r| r != 31 && step.x[r as usize] & mask == 0).collect();
            if zeros.is_empty() && !(rn == 31 || rm == 31) { return None; }
            zeros
        } else {
            vec![other]
        },
        // udiv by 1
        0b11010 if (w >> 21) & 7 == 0b110 => vec![rm],
        _ => Vec::new(),
    };
    Some(regs.into_iter().filter(|&r| r != 31).collect())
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
            // The second register of a pair, which the register keeps its value through: nothing but the word says it wrote it.
            (0xc87f0440, "ldxp x0, x1, [x2] (writes x1)"), (0xc87f8440, "ldaxp x0, x1, [x2] (writes x1)"),
            (0x887f0440, "ldxp w0, w1, [x2] (writes x1)"), (0x48207c82, "casp x0, x1, x2, x3, [x4] (writes x1)"),
            (0x4860fc82, "caspal x0, x1, x2, x3, [x4] (writes x1)"), (0x0820fc82, "caspl w0, w1, w2, w3, [x4] (writes x1)"),
            (0xc8a07c41, "cas x0, x1, [x2]"), (0xc8250440, "stxp w5, x0, x1, [x2] (writes x5)"),
        ] {
            let reg = if name.contains("writes x1") { 1 } else if name.contains("writes x5") { 5 } else { 0 };
            let w = win(&[(word, &[]), (0x91000400 | (reg << 5) | reg, &[])]); // add x<reg>, x<reg>, #1
            assert_eq!(trace_back(&w, 2, &[live(reg as u8)]).end, End::Unfollowed { at: 0 }, "{name}");
        }
        // The registers such a word only reads, or that happen to share a number with a SIMD register it names, are not written.
        for (word, name, reg) in [
            (0xc89f7c20u32, "stllr x0, [x1]", 0), (0x4c007040, "st1 {v0.16b}, [x2]", 0), (0xc8250440, "stxp w5, x0, x1, [x2]", 1),
            (0xc87f0440, "ldxp x0, x1, [x2]", 2), (0x4860fc82, "caspal x0, x1, x2, x3, [x4]", 2), (0xc8a07c41, "cas x0, x1, [x2]", 1),
            (0xc8e07c41, "casa x0, x1, [x2]", 1), (0xc8e0fc41, "casal x0, x1, [x2]", 1),
        ] {
            let w = win(&[(word, &[]), (0x91000400 | (reg << 5) | reg, &[])]);
            assert_eq!(trace_back(&w, 2, &[live(reg as u8)]).end, End::Window(vec![live(reg as u8)]), "{name} does not write x{reg}");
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
    fn a_system_call_ends_a_trace_that_wants_its_results_or_memory_it_may_have_written() {
        // str xzr, [x1]; svc #0x80; ldr x0, [x1]: the kernel may have written [x1], so the load is the end of what is known
        let w = win(&[(0xf900003f, &[(1, 0x9000)]), (0xd4001001, &[]), (0xf9400020, &[])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((t.inputs, t.end), (vec![input(0x9000, 8, 2)], End::Unfollowed { at: 1 }), "the store is not what it read");
        // The result registers are the kernel's: x0 and x1.
        let w = win(&[(0xd4001001, &[]), (0x91000400, &[])]); // svc #0x80; add x0, x0, #1
        assert_eq!(trace_back(&w, 2, &[live(0)]).end, End::Unfollowed { at: 0 });
        let w = win(&[(0xd4001001, &[]), (0x91000421, &[])]); // svc #0x80; add x1, x1, #1
        assert_eq!(trace_back(&w, 2, &[live(1)]).end, End::Unfollowed { at: 0 });
        // Another register passes through it, while no memory is followed.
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
        // a pair writes two registers' worth at x4, the base register of these words, whether or not it acquires: bit 22 of
        // `casp` is the acquire flag, where for a load it is the load bit. str x5, [x1]; <pair>; ldr x8, [x1]
        let pair = |word: u32, x1: u64| {
            let w = win(&[(0xf9000025, &[(1, x1), (5, 7), (4, 0x9000)]), (word, &[]), (0xf9400028, &[])]);
            trace_back(&w, 3, &[live(8)]).end
        };
        for (word, name, bytes) in [
            (0x48207c82u32, "casp x0, x1, x2, x3, [x4]", 16), (0x48607c82, "caspa x0, x1, x2, x3, [x4]", 16),
            (0x4820fc82, "caspl x0, x1, x2, x3, [x4]", 16), (0x4860fc82, "caspal x0, x1, x2, x3, [x4]", 16),
            (0x08207c82, "casp w0, w1, w2, w3, [x4]", 8), (0x08607c82, "caspa w0, w1, w2, w3, [x4]", 8),
            (0x0820fc82, "caspl w0, w1, w2, w3, [x4]", 8), (0x0860fc82, "caspal w0, w1, w2, w3, [x4]", 8),
        ] {
            assert_eq!(pair(word, 0x9000 + bytes - 8), End::Unfollowed { at: 1 }, "{name}: its last 8 bytes");
            assert_eq!(pair(word, 0x9000 + bytes), End::Window(vec![live(5)]), "{name}: ends at {bytes} bytes");
        }
        // the exclusive pair store takes x2 for its base: 16 bytes for x registers and 8 for w
        let stxp = |word: u32, x1: u64| {
            let w = win(&[(0xf9000025, &[(1, x1), (5, 7), (2, 0x9000)]), (word, &[]), (0xf9400028, &[])]);
            trace_back(&w, 3, &[live(8)]).end
        };
        assert_eq!(stxp(0xc8250440, 0x9008), End::Unfollowed { at: 1 }, "stxp w5, x0, x1, [x2]");
        assert_eq!(stxp(0x88250440, 0x9004), End::Unfollowed { at: 1 }, "stxp w5, w0, w1, [x2]");
        assert_eq!(stxp(0x88250440, 0x9008), End::Window(vec![live(5)]), "stxp w5, w0, w1, [x2] ends at 0x9008");
        // and the acquire forms of cas write too
        assert_eq!(run(0xc8e07c41, 0x9000), End::Unfollowed { at: 1 }, "casa x0, x1, [x2]");
        assert_eq!(run(0xc8e0fc41, 0x9000), End::Unfollowed { at: 1 }, "casal x0, x1, [x2]");
        // the exclusive pair loads write no memory: ldxp x6, x7, [x2]; ldaxp likewise
        let w = win(&[(0xf9000025, &[(1, 0x9000), (5, 7), (2, 0x9000)]), (0xc87f1c46, &[]), (0xc87f9c46, &[]), (0xf9400028, &[])]);
        assert_eq!(trace_back(&w, 4, &[live(8)]).end, End::Window(vec![live(5)]));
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
    fn a_system_call_between_two_loads_of_the_same_memory_ends_the_trace() {
        // ldr x5, [x2]; svc #0x80; ldr x6, [x2]; add x0, x5, x6: the two loads read different values, so there are not one
        // input but two, and the trace names neither
        let w = win(&[(0xf9400045, &[(2, 0x9000)]), (0xd4001001, &[]), (0xf9400046, &[]), (0x8b0600a0, &[])]);
        let t = trace_back(&w, 4, &[live(0)]);
        assert_eq!(t.end, End::Unfollowed { at: 1 });
        assert_eq!(t.inputs, vec![input(0x9000, 8, 2)], "the load after the call, and nothing before it");
        // The same with another address before the call: ldr x9, [x2]; svc; ldr x8, [x1]; add x0, x8, x9
        let w = win(&[(0xf9400049, &[(2, 0xa000)]), (0xd4001001, &[(1, 0x9000)]), (0xf9400028, &[]), (0x8b090100, &[])]);
        assert_eq!(trace_back(&w, 4, &[live(0)]).end, End::Unfollowed { at: 1 });
        // A call after a load cannot have changed what it read: ldr x8, [x1]; svc; add x0, x8, #1
        let w = win(&[(0xf9400028, &[(1, 0x9000)]), (0xd4001001, &[]), (0x91000500, &[])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((t.inputs, t.end), (vec![input(0x9000, 8, 0)], End::Done), "no memory is followed when the call is reached");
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
        // ldrsb w0, [x1] fills the 32-bit register: its upper half is zero, however the byte reads
        let w = win(&[(0x39c00020, &[(1, 0x9000)])]);
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]).inputs, vec![], "the upper half of a w register");
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 1, hi: 4 }]).inputs, vec![input(0x9000, 1, 0)], "the sign, up to bit 31");
        assert_eq!(trace_back(&w, 1, &[live(0)]).inputs, vec![input(0x9000, 1, 0)]);
        let w = win(&[(0x79c00020, &[(1, 0x9000)])]); // ldrsh w0, [x1]
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]).inputs, vec![]);
        // the same loads into an x register fill all 8 bytes with the sign
        let w = win(&[(0x39800020, &[(1, 0x9000)])]); // ldrsb x0, [x1]
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]).inputs, vec![input(0x9000, 1, 0)]);
        let w = win(&[(0x79800020, &[(1, 0x9000)])]); // ldrsh x0, [x1]
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]).inputs, vec![input(0x9000, 2, 0)]);
        // ldpsw x0, x1, [x2] fills two x registers: the second word, signed
        let w = win(&[(0x69400440, &[(2, 0x9000)])]);
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(1), lo: 6, hi: 8 }]).inputs, vec![input(0x9004, 4, 0)]);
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
    fn a_value_taken_from_the_stack_pointer_or_a_comparison_is_not_a_constant() {
        // Each word beside the assembly that clang produced it from. Where the word reads nothing else, nothing is left
        // wanted and there is no input, which is a constant only if `others` is empty.
        for (word, name) in [
            (0x910043e0u32, "add x0, sp, #16"), (0x910003e0, "mov x0, sp"), (0xd10043e0, "sub x0, sp, #16"), (0xb10043e0, "adds x0, sp, #16"),
            (0x110043e0, "add w0, wsp, #16"), (0x9a9f17e0, "cset x0, eq"), (0xda9f13e0, "csetm x0, eq"), (0xda9f17e0, "cneg x0, xzr, eq"),
        ] {
            let t = trace_back(&win(&[(word, &[])]), 1, &[live(0)]);
            assert_eq!((t.others, t.inputs, t.bases, t.end), (vec![0], vec![], vec![], End::Done), "{name}");
        }
        // A word with a second source follows it and notes the stack pointer as well.
        let w = win(&[(0x8b2163e0, &[])]); // add x0, sp, x1
        let t = trace_back(&w, 1, &[live(0)]);
        assert_eq!((t.others, t.trail, t.end), (vec![0], vec![0], End::Window(vec![live(1)])));
        // A copy of the stack pointer is no arithmetic and is noted all the same, through the register it passed in.
        let w = win(&[(0x910003fd, &[]), (0xaa1d03e0, &[])]); // mov x29, sp; mov x0, x29
        let t = trace_back(&w, 2, &[live(0)]);
        assert_eq!((t.others, t.trail, t.end), (vec![0], vec![], End::Done));
        // Steps are listed last to first, like the trail: add x0, sp, #16; cset x1, eq; add x0, x0, x1
        let w = win(&[(0x910043e0, &[]), (0x9a9f17e1, &[]), (0x8b010000, &[])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((t.others, t.trail), (vec![1, 0], vec![2, 1, 0]));
        // What is not the stack pointer or a flag is not noted: the zero register is the constant 0, and a select that
        // takes one of its sources is a copy of it.
        for (word, name) in [
            (0xaa1f03e0u32, "mov x0, xzr"), (0x8b0103e0, "add x0, xzr, x1"), (0x91004020, "add x0, x1, #16"), (0x9a9f0020, "csel x0, x1, xzr, eq"),
            (0x9a8103e0, "csel x0, xzr, x1, eq"), (0xd2800020, "movz x0, #1"), (0x8b020020, "add x0, x1, x2"),
        ] {
            assert_eq!(trace_back(&win(&[(word, &[])]), 1, &[live(0)]).others, vec![], "{name}");
        }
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

    /// A window of `ldr x0, [x2]` and then one `add x0, x0, #1` per value and a `nop`, in which the step after the add for
    /// `values[i]` sees `values[i]` in x0: every add depends on the load. With the trail that names the adds, last to first.
    fn results(values: &[u64]) -> (Vec<Step>, Vec<usize>) {
        let mut spec: Vec<(u32, &[(u8, u64)])> = vec![(0xf9400040, &[(2, 0x9000)])];
        spec.extend(values.iter().map(|_| (0x91000400u32, &[][..])));
        spec.push((0xd503201f, &[]));
        let mut w = win(&spec);
        for (i, v) in values.iter().enumerate() { w[i + 2].x[0] = *v; }
        (w, (1..=values.len()).rev().collect())
    }

    #[test]
    fn changed_at_is_the_step_after_the_last_right_result_before_the_first_wrong_one() {
        // The answer is the index of a value in `values`.
        let at = |values: &[u64], expected, followed, size| {
            let (w, trail) = results(values);
            changed_at(&w, &trail, expected, followed, size, false).map(|i| i - 1)
        };
        // the value was 200 and turned into 201 at the one step there is
        assert_eq!(at(&[201], 200, 201, 8), Some(0));
        // 200 shifted left and then back, the right value from the second step on, then wrong: the third step
        assert_eq!(at(&[200 << 16, 200, 201], 200, 201, 8), Some(2));
        // 200 comes back later (as 2 * 100), after the wrong value was seen: it is the first step with the wrong value that counts
        assert_eq!(at(&[200, 201, 2, 200, 1], 200, 201, 8), Some(1));
        // never the expected value: the first step already had it wrong
        assert_eq!(at(&[5, 201], 200, 201, 8), Some(0));
        // the right value then something else, then the wrong value: the something else is the change
        assert_eq!(at(&[200, 5, 201], 200, 201, 8), Some(1));
        // only the low `size` bytes of a result count
        assert_eq!(at(&[201 << 32 | 201], 200, 201, 4), Some(0));
        assert_eq!(at(&[201 << 32 | 201], 200, 201, 8), None, "all 8 bytes are not 201");
        assert_eq!(at(&[3, (-5i64) as u64], 3, (-5i32) as u32 as u64, 4), Some(1), "a sign-extended i32 is a u32 in the low half");
        assert_eq!(at(&[3, (-5i32) as u32 as u64], 3, (-5i64) as u64, 4), Some(1), "and the value followed may be the whole register");
        // nothing in the trail holds the followed value
        assert_eq!(at(&[5, 6], 200, 201, 8), None);
        assert_eq!(at(&[200, 200], 200, 201, 8), None, "every result is the expected one");
        assert_eq!(at(&[], 200, 201, 8), None);
    }

    /// The step `changed_at` names for the trace of x8 over `words`, with `sets` as in `win`, from `expected` to `followed`, and the trail.
    fn changed(words: &[(u32, &[(u8, u64)])], end: usize, expected: u64, followed: u64, size: u64) -> (Option<usize>, Vec<usize>) {
        let w = win(words);
        let t = trace_back(&w, end, &[live(8)]);
        assert_eq!(t.end, End::Done, "every register is accounted for");
        (changed_at(&w, &t.trail, expected, followed, size, false), t.trail)
    }

    #[test]
    fn a_constant_beside_the_value_is_not_what_changed_it() {
        // movz w9, #1; ldr w8, [x1] (200); add w8, w8, w9 (201): the add changed it, not the movz of the number it added
        let (at, trail) = changed(&[(0x52800029, &[(1, 0x9000)]), (0xb9400028, &[(9, 1)]), (0x0b090108, &[(8, 200)]), (0xd503201f, &[(8, 201)])], 3, 200, 201, 4);
        assert_eq!((at, trail), (Some(2), vec![2, 0]));
        // The same constant built by movz and movk, before the load and after it: x9 is 1 and then 0x10001, x8 is 200 and then 65737
        // movz x9, #1; movk x9, #1, lsl #16; ldr x8, [x1]; add x8, x8, x9
        let before = [(0xd2800029u32, &[(1, 0x9000)][..]), (0xf2a00029, &[(9, 1)]), (0xf9400028, &[(9, 0x1_0001)]), (0x8b090108, &[(8, 200)]), (0xd503201f, &[(8, 65737)])];
        let (at, trail) = changed(&before, 4, 200, 65737, 8);
        assert_eq!((at, trail), (Some(3), vec![3, 1, 0]));
        // ldr x8, [x1]; movz x9, #1; movk x9, #1, lsl #16; add x8, x8, x9
        let after = [(0xf9400028u32, &[(1, 0x9000)][..]), (0xd2800029, &[(8, 200)]), (0xf2a00029, &[(9, 1)]), (0x8b090108, &[(9, 0x1_0001)]), (0xd503201f, &[(8, 65737)])];
        let (at, trail) = changed(&after, 4, 200, 65737, 8);
        assert_eq!((at, trail), (Some(3), vec![3, 2, 1]));
        // A table's address built by adrp and add, before and after the load: adrp x9, 0x4000; add x9, x9, #16; ldr x8, [x1]; add x8, x8, x9
        let before = [(0x90000029u32, &[(1, 0x9000)][..]), (0x91004129, &[(9, 0x4000)]), (0xf9400028, &[(9, 0x4010)]), (0x8b090108, &[(8, 200)]), (0xd503201f, &[(8, 16600)])];
        let (at, trail) = changed(&before, 4, 200, 16600, 8);
        assert_eq!((at, trail), (Some(3), vec![3, 1]));
        let after = [(0xf9400028u32, &[(1, 0x9000)][..]), (0x90000029, &[(8, 200)]), (0x91004129, &[(9, 0x4000)]), (0x8b090108, &[(9, 0x4010)]), (0xd503201f, &[(8, 16600)])];
        let (at, trail) = changed(&after, 4, 200, 16600, 8);
        assert_eq!((at, trail), (Some(3), vec![3, 2]));
        // A constant equal to the expected value is not the last step that held it. ldr w8, [x1] (0); add w8, w8, #1 (1);
        // movz w9, #200; add w8, w8, w9 (201): of the data's steps the first, the add of 1, is the first to take 0 away
        let (at, trail) = changed(&[(0xb9400028, &[(1, 0x9000)]), (0x11000508, &[(8, 0)]), (0x52801909, &[(8, 1)]), (0x0b090108, &[(9, 200)]), (0xd503201f, &[(8, 201)])], 4, 200, 201, 4);
        assert_eq!((at, trail), (Some(1), vec![3, 2, 1]));
        // A constant that is the followed value is not named either: movz w9, #201; ldr w8, [x1] (0); add w8, w8, w9 (201)
        let (at, trail) = changed(&[(0x52801929, &[(1, 0x9000)]), (0xb9400028, &[(9, 201)]), (0x0b090108, &[(8, 0)]), (0xd503201f, &[(8, 201)])], 3, 200, 201, 4);
        assert_eq!((at, trail), (Some(2), vec![2, 0]));
        // a trail of constants alone has no step that changed anything: movz x8, #1; movk x8, #1, lsl #16
        let (at, trail) = changed(&[(0xd2800028, &[]), (0xf2a00028, &[(8, 1)]), (0xd503201f, &[(8, 0x1_0001)])], 2, 200, 0x1_0001, 8);
        assert_eq!((at, trail), (None, vec![1, 0]));
        // and the plain case, where the data is 1 and the add of the constant 200 is the only step: ldr w8, [x1]; movz w9, #200; add w8, w8, w9
        let (at, trail) = changed(&[(0xb9400028, &[(1, 0x9000)]), (0x52801909, &[(8, 1)]), (0x0b090108, &[(9, 200)]), (0xd503201f, &[(8, 201)])], 3, 200, 201, 4);
        assert_eq!((at, trail), (Some(2), vec![2, 1]));
    }

    #[test]
    fn a_step_whose_result_cannot_be_read_is_not_tested() {
        // nothing follows the last step, so its result is unknown: it is not tested, and the one before it still is
        let (mut w, trail) = results(&[200, 5]);
        w.pop();
        assert_eq!(changed_at(&w, &trail, 5, 200, 8, false), Some(1), "the followed value is found before the unknown result");
        assert_eq!(changed_at(&w, &trail, 200, 5, 8, false), None, "5 is the unknown result");
        // A step with no result and no input, a vector constant, is no candidate and does not make the answer unknown:
        // ldr x0, [x2]; movi v0.2d, #0; add x0, x0, #1; nop
        let words = [(0xf9400040u32, &[(2, 0x9000)][..]), (0x6f00e400, &[]), (0x91000400, &[]), (0xd503201f, &[(0, 7)])];
        let w = win(&words);
        assert_eq!(changed_at(&w, &[2, 1], 5, 7, 8, false), Some(2));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "size")]
    fn changed_at_is_asked_for_a_width() {
        let (w, trail) = results(&[1]);
        changed_at(&w, &trail, 0, 1, 0, false);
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

    /// A window that `tests/fixtures/windows/regen.sh` captured: a formatter run natively under lldb, one instruction at a time, from the
    /// case function's first instruction until it returned. What is known by construction is in the header: the number its digits spell,
    /// where they are in memory, and the step that made the number.
    struct Captured { name: String, n: Num, origin: (String, i64), digits: Vec<u64>, steps: Vec<Step> }

    fn captured() -> Vec<Captured> {
        let mut out: Vec<Captured> = Vec::new();
        let (mut x, mut nz) = ([0u64; 32], 0u8);
        for line in include_str!("../tests/fixtures/windows/windows.txt").lines() {
            if let Some(header) = line.strip_prefix("== ") {
                let f: Vec<&str> = header.split(' ').collect();
                let n: i64 = f[2].strip_prefix("n=").unwrap().parse().unwrap();
                let (kind, at) = f[3].strip_prefix("origin=").unwrap().split_once(':').unwrap();
                let digits = f[4].strip_prefix("digits=").unwrap().split(',').map(|d| u64::from_str_radix(d, 16).unwrap()).collect();
                out.push(Captured {
                    name: format!("{} {}", f[0], f[1]), n: Num { neg: n < 0, abs: n.unsigned_abs() }, origin: (kind.to_string(), at.parse().unwrap()),
                    digits, steps: Vec::new(),
                });
                (x, nz) = ([0; 32], 0);
                continue;
            }
            let mut it = line.split(' ');
            let word = u32::from_str_radix(it.next().unwrap(), 16).unwrap();
            for kv in it {
                let (k, v) = kv.split_once('=').unwrap();
                let v = u64::from_str_radix(v, 16).unwrap();
                match k { "sp" => x[31] = v, "nz" => nz = v as u8, _ => x[k[1..].parse::<usize>().unwrap()] = v }
            }
            let steps = &mut out.last_mut().unwrap().steps;
            steps.push(Step { pc: 0x4000 + 4 * steps.len() as u64, word, x, nzcv: nz });
        }
        out
    }

    /// The step that wrote the byte at `addr` last, and the byte of the register it stored: where the chase starts for that byte.
    fn last_store(steps: &[Step], addr: u64) -> Option<(usize, Live)> {
        steps.iter().enumerate().rev().find_map(|(i, step)| {
            let insn = decode(step.word);
            let Insn::Store { regs, .. } = &insn else { return None };
            let ea = effective_address(&insn, &step.x)?;
            laid_out(regs).into_iter().find_map(|(r, offset, bytes)| {
                let lo = ea.wrapping_add(offset);
                (addr >= lo && addr < lo + bytes && r != Reg::X(31)).then(|| (i, Live { reg: r, lo: addr - lo, hi: addr - lo + 1 }))
            })
        })
    }

    /// What `explain` asks of `held` for the digit at `addr`: the trace of the byte that was stored there, or, when that byte is an entry of
    /// a table, the trace of the table's address.
    fn held_for_digit(window: &Captured, addr: u64) -> Option<Held> {
        let (s, seed) = last_store(&window.steps, addr).expect("the digit was stored");
        let steps = &window.steps[..=s];
        let t = trace_back(steps, s, &[seed]);
        if let ([entry], true) = (t.inputs.as_slice(), t.trail.is_empty()) {
            let table = trace_back(steps, entry.at, &address_seed(&steps[entry.at]));
            return held(steps, &table, &window.n, None);
        }
        let byte = u8::try_from((steps[s].x[match seed.reg { X(r) => r as usize, _ => unreachable!() }] >> (8 * seed.lo)) & 0xff).unwrap();
        held(steps, &t, &window.n, Some(byte))
    }

    /// What the compiler made of the number, from the header: the constant, the input, or the step.
    fn made_at(w: &Captured) -> Option<Held> {
        let (kind, at) = (w.origin.0.as_str(), w.origin.1);
        let at = usize::try_from(at).ok()?;
        match kind {
            "const" => Some(Held::Constant(Constant { at, value: w.n.abs, size: 4, float: false })),
            "mem" => {
                let insn = decode(w.steps[at].word);
                Some(Held::Input(Input { addr: effective_address(&insn, &w.steps[at].x)?, size: 4, at, float: false }))
            }
            _ => Some(Held::Step(at)),
        }
    }

    /// The windows whose number has a comparison's answer added into it, which at -O0 is a `cset` and no step the walk may name.
    fn compared(w: &Captured) -> bool { w.name.starts_with("O0") && (w.name.ends_with("flag_var") || w.name.ends_with("pages_var")) }

    #[test]
    fn every_digit_of_a_number_is_held_where_the_number_was_made() {
        let all = captured();
        assert_eq!(all.len(), 134, "the fixture has every case at both optimisation levels");
        let mut checked = 0;
        for w in all.iter().filter(|w| !w.name.ends_with("halves") && !compared(w)) {
            let want = made_at(w).expect("every other window says where its number was made");
            for (k, &addr) in w.digits.iter().enumerate() {
                assert_eq!(held_for_digit(w, addr), Some(want), "{}: digit {k} of {}", w.name, w.n.abs);
                checked += 1;
            }
        }
        assert_eq!(checked, 276, "digits of the 130 windows with a known origin");
    }

    #[test]
    fn a_number_made_with_a_comparisons_answer_in_it_is_the_add_or_not_known() {
        // `utoa10(x - 1 + (y != 0))` with x = 5 and y = 1, and `utoa10(b / 4096 + (b % 4096 != 0))` with b = 1. At -O0 the answer of the
        // comparison is a `cset` in a register, and the byte of text has it in its lineage: nothing the walk could name is where the 5 was
        // made, and the input x that holds a 5 is not it. At -O2 a `cinc` reads its operand, and the walk names it.
        let all = captured();
        let mut seen = 0;
        for w in all.iter().filter(|w| w.name.ends_with("flag_var") || w.name.ends_with("pages_var")) {
            for &addr in &w.digits {
                let got = held_for_digit(w, addr);
                if compared(w) {
                    assert_eq!(got, None, "{}", w.name);
                } else {
                    assert_eq!(got, made_at(w), "{}", w.name);
                    assert!(matches!(got, Some(Held::Step(_))), "{}", w.name);
                }
                seen += 1;
            }
        }
        assert_eq!(seen, 4);
        // The same sum without the comparison is the add: x - 1 + y.
        for w in all.iter().filter(|w| w.name.ends_with("flag_plain")) {
            for &addr in &w.digits {
                assert_eq!(held_for_digit(w, addr), made_at(w), "{}", w.name);
                assert!(matches!(held_for_digit(w, addr), Some(Held::Step(_))), "{}", w.name);
            }
        }
    }

    #[test]
    fn a_number_stored_in_halves_is_held_where_it_was_made_only_if_it_was_made_whole() {
        // The two halves of a number are stored by two stores and read back as one word. At -O0 the compiler wrote each half by its own
        // `mov`, and no step made the whole: every digit is not known. At -O2 it made the whole in one `movz` and one `movk`.
        let all = captured();
        let halves: Vec<&Captured> = all.iter().filter(|w| w.name.ends_with("halves")).collect();
        assert_eq!(halves.len(), 2);
        for w in halves {
            for &addr in &w.digits {
                let got = held_for_digit(w, addr);
                if w.name.starts_with("O0") {
                    assert_eq!(got, None, "{}", w.name);
                } else {
                    assert_eq!(got, Some(Held::Constant(constant(6, 4_294_967_303, 8))), "{}", w.name);
                }
            }
        }
    }

    fn num(n: i64) -> Num { Num { neg: n < 0, abs: n.unsigned_abs() } }

    /// `super::held`, which every window of this module is answered by, checked against the walk without the second run: an answer is that walk's,
    /// or `None`.
    fn held(steps: &[Step], trace: &Trace, n: &Num, text: Option<u8>) -> Option<Held> {
        let (plain, answer) = (held_by(steps, trace, n, text, false), super::held(steps, trace, n, text));
        assert!(answer == plain || answer.is_none(), "the walk answers {plain:?} and the second run made it {answer:?}");
        answer
    }

    /// `movz wK, #v`.
    fn mov(k: u32, v: u32) -> u32 { 0x5280_0000 | v << 5 | k }

    const NOP: u32 = 0xd503_201f;

    /// The constants of the trace of `reg` as the last step of `spec`, a nop, reads it.
    fn constants_of(spec: &[(u32, &[(u8, u64)])], reg: Reg, hi: u64) -> Vec<Constant> {
        let w = win(spec);
        let t = trace_back(&w, w.len() - 1, &[Live { reg, lo: 0, hi }]);
        assert_eq!(t.end, End::Done, "{:08x}", spec[0].0);
        constants(&w, &t)
    }

    fn constant(at: usize, value: u64, size: u64) -> Constant { Constant { at, value, size, float: false } }

    #[test]
    fn constants_are_what_the_code_alone_makes() {
        let eight = |spec: &[(u32, &[(u8, u64)])]| constants_of(spec, X(8), 8);
        // movz w8, #57
        assert_eq!(eight(&[(0x52800728, &[]), (NOP, &[(8, 57)])]), vec![constant(0, 57, 4)]);
        // movz w8, #57; movk w8, #1, lsl #16: one constant, named by the movk, with the value of both
        assert_eq!(eight(&[(0x52800728, &[]), (0x72a00028, &[(8, 57)]), (NOP, &[(8, 0x1_0039)])]), vec![constant(1, 0x1_0039, 4)]);
        // movn w9, #5; orr w10, wzr, #0xff00
        assert_eq!(constants_of(&[(0x128000a9, &[]), (NOP, &[(9, 0xffff_fffa)])], X(9), 8), vec![constant(0, 0xffff_fffa, 4)]);
        assert_eq!(constants_of(&[(0x32181fea, &[]), (NOP, &[(10, 0xff00)])], X(10), 8), vec![constant(0, 0xff00, 4)]);
        // movz x0, #0xffff; movk x0, #0xffff, lsl #16; movk x0, #1, lsl #32; movk x0, #2, lsl #48
        let long = [(0xd29fffe0u32, &[][..]), (0xf2bfffe0, &[(0, 0xffff)]), (0xf2c00020, &[(0, 0xffff_ffff)]), (0xf2e00040, &[(0, 0x1_ffff_ffff)]), (NOP, &[(0, 0x0002_0001_ffff_ffff)])];
        assert_eq!(constants_of(&long, X(0), 8), vec![constant(3, 0x0002_0001_ffff_ffff, 8)]);
        // fmov d0, #7.0: the bits of the float, marked
        let float = constants_of(&[(0x1e639000, &[]), (NOP, &[])], Reg::V(0), 8);
        assert_eq!(float, vec![Constant { at: 0, value: 7.0f64.to_bits(), size: 8, float: true }]);
        // fmov d0, #-7.0 and fmov s0, #1.5: sign and fraction
        let minus = constants_of(&[(0x1e739000, &[]), (NOP, &[])], Reg::V(0), 8);
        assert_eq!(minus, vec![Constant { at: 0, value: (-7.0f64).to_bits(), size: 8, float: true }]);
        let single = constants_of(&[(0x1e2f1000, &[]), (NOP, &[])], Reg::V(0), 4);
        assert_eq!(single, vec![Constant { at: 0, value: u64::from(1.5f32.to_bits()), size: 4, float: true }]);
        // Two constants are listed in the order they ran: movz w8, #5; movz w9, #7; add w0, w8, w9
        let both = [(mov(8, 5), &[][..]), (mov(9, 7), &[(8, 5)]), (0x0b090100, &[(9, 7)]), (NOP, &[(0, 12)])];
        assert_eq!(constants_of(&both, X(0), 8), vec![constant(0, 5, 4), constant(1, 7, 4)]);
    }

    #[test]
    fn what_is_not_made_by_the_code_alone_is_no_constant() {
        // a movk over a loaded value is arithmetic: ldr x0, [x1]; movk x0, #1, lsl #16
        let loaded = [(0xf9400020u32, &[(1, 0x9000)][..]), (0xf2a00020, &[(0, 5)]), (NOP, &[(0, 0x1_0005)])];
        assert_eq!(constants_of(&loaded, X(0), 8), vec![]);
        // arithmetic before a movk: movz w8, #5; add w8, w8, #1; movk w8, #1, lsl #16. The movz is a constant, and the movk is not another.
        let added = [(mov(8, 5), &[][..]), (0x11000508, &[(8, 5)]), (0x72a00028, &[(8, 6)]), (NOP, &[(8, 0x1_0006)])];
        assert_eq!(constants_of(&added, X(8), 8), vec![constant(0, 5, 4)]);
        // a movk after a movk over a value that is not a constant: ldr x0, [x1]; movk x0, #1, lsl #16; movk x0, #2, lsl #32
        fn over(first: u32, sets: &[(u8, u64)]) -> [(u32, &[(u8, u64)]); 4] {
            [(first, sets), (0xf2a00020, &[]), (0xf2c00040, &[]), (NOP, &[(0, 0x2_0001_0005)])]
        }
        assert_eq!(constants_of(&over(0xf9400020, &[(1, 0x9000)]), X(0), 8), vec![]);
        // the same over the stack pointer and over an address from the code: mov x0, sp; adrp x0, 0x4000
        assert_eq!(constants_of(&over(0x910003e0, &[]), X(0), 8), vec![]);
        assert_eq!(constants_of(&over(0x90000020, &[]), X(0), 8), vec![]);
        // adrp x8, 0x4000; add x8, x8, #16: an address built from the code
        let based = [(0x90000028u32, &[][..]), (0x91004108, &[(8, 0x4000)]), (NOP, &[(8, 0x4010)])];
        assert_eq!(constants_of(&based, X(8), 8), vec![]);
        // add x0, sp, #16; cset x0, eq
        assert_eq!(constants_of(&[(0x910043e0, &[]), (NOP, &[(0, SP + 16)])], X(0), 8), vec![]);
        assert_eq!(constants_of(&[(0x9a9f17e0, &[]), (NOP, &[(0, 1)])], X(0), 8), vec![]);
    }

    #[test]
    fn a_word_that_reads_an_address_or_a_flag_is_no_constant_chain() {
        // add x0, sp, #16; mov x0, sp; cset x0, eq; adrp x8, 0x4000; and the movz that is one
        for (word, name, is) in [
            (0x910043e0u32, "add x0, sp, #16", false), (0x910003e0, "mov x0, sp", false), (0x9a9f17e0, "cset x0, eq", false), (0x90000000, "adrp x0, 0", false),
            (0xd2800020, "movz x0, #1", true),
        ] {
            let w = win(&[(word, &[]), (NOP, &[(0, 1)])]);
            assert_eq!(constant_chain(&w, 0).is_some(), is, "{name}");
        }
    }

    /// `kept` for `word`, reading the registers `x` (register, value) with the flags `nzcv`, which wrote `result`.
    fn kept_by(word: u32, x: &[(u8, u64)], nzcv: u8, result: u64) -> Option<u8> {
        let mut regs = [0u64; 32];
        for &(r, v) in x { regs[r as usize] = v; }
        kept(&Step { pc: 0x4000, word, x: regs, nzcv }, result)
    }

    type KeptCase = (u32, &'static str, &'static [(u8, u64)], u8, u64, Option<u8>);

    #[test]
    fn the_operands_that_made_an_identity_hold_are_the_ones_beside_the_kept_one() {
        let beside = |word: u32, x: &[(u8, u64)], kept: u8| {
            let mut regs = [0u64; 32];
            for &(r, v) in x { regs[r as usize] = v; }
            neutral(&Step { pc: 0x4000, word, x: regs, nzcv: 0 }, kept)
        };
        assert_eq!(beside(0x1b027c20, &[(1, 1), (2, 10)], 2), Some(vec![1]), "mul w0, w1, w2: the 1 beside w2");
        assert_eq!(beside(0x1b027c20, &[(1, 10), (2, 1)], 1), Some(vec![2]), "and the other way");
        assert_eq!(beside(0x0b020020, &[(1, 7), (2, 0)], 1), Some(vec![2]), "add w0, w1, w2: the 0");
        assert_eq!(beside(0x2a020020, &[(1, 7), (2, 0)], 1), Some(vec![2]), "orr");
        assert_eq!(beside(0x0a020020, &[(1, 7), (2, 0xffff_ffff)], 1), Some(vec![2]), "and: the mask of all ones");
        assert_eq!(beside(0x4b0203e0, &[(2, 0x8000_0000)], 2), Some(vec![]), "neg: the zero register is no operand");
        assert_eq!(beside(0x1b0aa56c, &[(9, 57), (10, 100), (11, 0)], 9), Some(vec![11]), "msub w12, w11, w10, w9: the factor that is 0");
        assert_eq!(beside(0x1b020c20, &[(1, 0), (2, 0), (3, 7)], 3), Some(vec![1, 2]), "madd: each factor that is 0");
        assert_eq!(beside(0x1b020c20, &[(1, 65536), (2, 65536), (3, 7)], 3), None, "a product that wrapped to 0 has no operand that is 0");
        assert_eq!(beside(0x1b020fe0, &[(2, 5), (3, 7)], 3), Some(vec![]), "madd with the zero register: the product is 0 by the code");
        assert_eq!(beside(0x1b020c20, &[(1, 0x1_0000_0000), (2, 5), (3, 7)], 3), Some(vec![1]), "a word form reads the low half: 0");
        assert_eq!(beside(0x1aca092b, &[(9, 57), (10, 1)], 9), Some(vec![10]), "udiv w11, w9, w10: the divisor 1");
        for (word, name) in [(0x11000020u32, "add w0, w1, #0"), (0x1a820020, "csel w0, w1, w2, eq"), (0x53001c20, "uxtb w0, w1")] {
            assert_eq!(beside(word, &[(1, 7), (2, 7)], 1), Some(vec![]), "{name}: the word itself says why");
        }
    }

    #[test]
    fn kept_names_the_operand_that_came_back_and_nothing_else() {
        // (word, assembly, registers read, flags, result, the register kept)
        let cases: &[KeptCase] = &[
            // and, ands: a mask that clears nothing, and one that does
            (0x12001c20, "and w0, w1, #0xff", &[(1, 0x41)], 0, 0x41, Some(1)),
            (0x12001c20, "and w0, w1, #0xff of 0x141", &[(1, 0x141)], 0, 0x41, None),
            (0x92403c20, "and x0, x1, #0xffff", &[(1, 0xabcd)], 0, 0xabcd, Some(1)),
            (0x72001c20, "ands w0, w1, #0xff", &[(1, 0x41)], 0, 0x41, Some(1)),
            (0x8a020020, "and x0, x1, x2 (the first)", &[(1, 5), (2, 0xff)], 0, 5, Some(1)),
            (0x8a020020, "and x0, x1, x2 (the second)", &[(1, 0xff), (2, 5)], 0, 5, Some(2)),
            (0x8a020020, "and x0, x1, x2 (both)", &[(1, 5), (2, 5)], 0, 5, None),
            (0x0a020020, "and w0, w1, w2 (neither)", &[(1, 6), (2, 3)], 0, 2, None),
            (0xea020020, "ands x0, x1, x2", &[(1, 5), (2, 0xff)], 0, 5, Some(1)),
            // extensions and a low mask, from bit 0 of the field
            (0x53001c20, "uxtb w0, w1", &[(1, 0x41)], 0, 0x41, Some(1)),
            (0x53001c20, "uxtb w0, w1 of 0x141", &[(1, 0x141)], 0, 0x41, None),
            (0x53003c20, "uxth w0, w1", &[(1, 0x4141)], 0, 0x4141, Some(1)),
            (0x13001c20, "sxtb w0, w1", &[(1, 0x41)], 0, 0x41, Some(1)),
            (0x13001c20, "sxtb w0, w1 of 0x80", &[(1, 0x80)], 0, 0xffff_ff80, Some(1)),
            (0x13003c20, "sxth w0, w1 of 0x8000", &[(1, 0x8000)], 0, 0xffff_8000, Some(1)),
            (0x13003c20, "sxth w0, w1 of 0x18000", &[(1, 0x1_8000)], 0, 0xffff_8000, None),
            (0x93407c20, "sxtw x0, w1 of a negative word", &[(1, 0x8000_0000)], 0, 0xffff_ffff_8000_0000, Some(1)),
            (0x93407c20, "sxtw x0, w1 of a positive word", &[(1, 0x7fff_ffff)], 0, 0x7fff_ffff, Some(1)),
            (0x93407c20, "sxtw x0, x1 with more above", &[(1, 0x1_0000_0001)], 0, 1, None),
            (0xd3407c20, "uxtw x0, w1", &[(1, 0xffff_ffff)], 0, 0xffff_ffff, Some(1)),
            (0xd3407c20, "uxtw x0, x1 with more above", &[(1, 0x1_0000_0001)], 0, 1, None),
            // a shift is not a copy, whatever the values
            (0x531f7820, "lsl w0, w1, #1 of 0", &[(1, 0)], 0, 0, None),
            (0x53037c20, "lsr w0, w1, #3 of 0", &[(1, 0)], 0, 0, None),
            // add, sub, adds, subs of an immediate: of 0 only
            (0x91000020, "add x0, x1, #0", &[(1, 5)], 0, 5, Some(1)),
            (0x51000020, "sub w0, w1, #0", &[(1, 5)], 0, 5, Some(1)),
            (0x31000020, "adds w0, w1, #0", &[(1, 5)], 0, 5, Some(1)),
            (0xf1000020, "subs x0, x1, #0", &[(1, 5)], 0, 5, Some(1)),
            (0x11000420, "add w0, w1, #1", &[(1, 5)], 0, 6, None),
            (0x11000420, "add w0, w1, #1 of -1", &[(1, 0xffff_ffff)], 0, 0, None),
            // add and sub of registers
            (0x8b020020, "add x0, x1, x2 (the first)", &[(1, 5), (2, 0)], 0, 5, Some(1)),
            (0x8b020020, "add x0, x1, x2 (the second)", &[(1, 0), (2, 5)], 0, 5, Some(2)),
            (0x8b020020, "add x0, x1, x2 (both zero)", &[(1, 0), (2, 0)], 0, 0, None),
            (0x0b020020, "add w0, w1, w2 as words", &[(1, 0x1_0000_0005), (2, 0)], 0, 5, Some(1)),
            (0xab020020, "adds x0, x1, x2", &[(1, 5), (2, 0)], 0, 5, Some(1)),
            (0xcb020020, "sub x0, x1, x2 of 5 - 0", &[(1, 5), (2, 0)], 0, 5, Some(1)),
            (0x4b020020, "sub w0, w1, w2 of 2 - 1: 1 is the second operand and is taken away, not returned", &[(1, 2), (2, 1)], 0, 1, None),
            (0x6b020020, "subs w0, w1, w2 of 2 - 1", &[(1, 2), (2, 1)], 0, 1, None),
            (0x8b020820, "add x0, x1, x2, lsl #2 (shifted second operand)", &[(1, 5), (2, 0)], 0, 5, Some(1)),
            (0x8b020820, "add x0, x1, x2, lsl #2 of 0 + 5", &[(1, 0), (2, 5)], 0, 20, None),
            (0x8b224020, "add x0, x1, w2, uxtw (extended)", &[(1, 5), (2, 0)], 0, 5, Some(1)),
            (0x8b0103e0, "add x0, xzr, x1", &[(1, 5)], 0, 5, Some(1)),
            (0x0b0103e0, "add w0, wzr, w1", &[(1, 5)], 0, 5, Some(1)),
            (0xcb0103e0, "neg x0, x1 of 5", &[(1, 5)], 0, 5u64.wrapping_neg(), None),
            (0x4b0103e0, "neg w0, w1 of the most negative word: its negation is itself", &[(1, 0x8000_0000)], 0, 0x8000_0000, Some(1)),
            (0x4b0103e0, "neg w0, w1 of 0", &[(1, 0)], 0, 0, None),
            // orr: the other operand must be 0
            (0xaa020020, "orr x0, x1, x2 (the first)", &[(1, 5), (2, 0)], 0, 5, Some(1)),
            (0xaa020020, "orr x0, x1, x2 (the second)", &[(1, 0), (2, 5)], 0, 5, Some(2)),
            (0x2a020020, "orr w0, w1, w2 of equal values", &[(1, 5), (2, 5)], 0, 5, None),
            (0x2a0103e0, "mov w0, w1", &[(1, 5)], 0, 5, Some(1)),
            (0xaa020420, "orr x0, x1, x2, lsl #1 (first)", &[(1, 0), (2, 0)], 0, 0, Some(1)),
            (0xaa020420, "orr x0, x1, x2, lsl #1 of 0 | 5", &[(1, 0), (2, 5)], 0, 10, None),
            // mul and udiv by 1; sdiv is no rule
            (0x1b027c20, "mul w0, w1, w2 of 7 * 1", &[(1, 7), (2, 1)], 0, 7, Some(1)),
            (0x1b027c20, "mul w0, w1, w2 of 1 * 7", &[(1, 1), (2, 7)], 0, 7, Some(2)),
            (0x1b027c20, "mul w0, w1, w2 of 1 * 1", &[(1, 1), (2, 1)], 0, 1, None),
            (0x1b027c20, "mul w0, w1, w2 of 2 * 3", &[(1, 2), (2, 3)], 0, 6, None),
            (0x9b027c20, "mul x0, x1, x2 of 7 * 1", &[(1, 7), (2, 1)], 0, 7, Some(1)),
            (0x1ac20820, "udiv w0, w1, w2 of 7 / 1", &[(1, 7), (2, 1)], 0, 7, Some(1)),
            (0x1ac20820, "udiv w0, w1, w2 of 1 / 7", &[(1, 1), (2, 7)], 0, 0, None),
            (0x9ac20820, "udiv x0, x1, x2 of 7 / 1", &[(1, 7), (2, 1)], 0, 7, Some(1)),
            (0x1ac20c20, "sdiv w0, w1, w2 of 7 / 1", &[(1, 7), (2, 1)], 0, 7, None),
            // msub and madd: the addend, when the product is 0
            (0x1b028c20, "msub w0, w1, w2, w3 of 7 - 0 * 5", &[(1, 0), (2, 5), (3, 7)], 0, 7, Some(3)),
            (0x1b028c20, "msub w0, w1, w2, w3 of 7 - 2 * 3", &[(1, 2), (2, 3), (3, 7)], 0, 1, None),
            (0x9b028c20, "msub x0, x1, x2, x3 of 7 - 0 * 5", &[(1, 0), (2, 5), (3, 7)], 0, 7, Some(3)),
            (0x1b020c20, "madd w0, w1, w2, w3 of 0 * 5 + 7", &[(1, 0), (2, 5), (3, 7)], 0, 7, Some(3)),
            (0x1b020c20, "madd w0, w1, w2, w3 of 2 * 3 + 7", &[(1, 2), (2, 3), (3, 7)], 0, 13, None),
            (0x1b0c7d6a, "mul as madd with the zero register of 0 * 0", &[(11, 0), (12, 0)], 0, 0, None),
            // a select keeps the side it takes; csinc, csinv and csneg keep the first, and the second only where its negation is itself
            (0x9a820020, "csel x0, x1, x2, eq taking the first", &[(1, 5), (2, 9)], 4, 5, Some(1)),
            (0x9a820020, "csel x0, x1, x2, eq taking the second", &[(1, 5), (2, 9)], 0, 9, Some(2)),
            (0x9a820020, "csel x0, x1, x2, eq with a result that is neither", &[(1, 5), (2, 9)], 0, 4, None),
            (0x1a821020, "csel w0, w1, w2, ne taking the first", &[(1, 5), (2, 9)], 0, 5, Some(1)),
            (0x1a820420, "csinc w0, w1, w2, eq taking the first", &[(1, 5), (2, 9)], 4, 5, Some(1)),
            (0x1a820420, "csinc w0, w1, w2, eq taking the second, plus one", &[(1, 5), (2, 9)], 0, 10, None),
            (0x5a820020, "csinv w0, w1, w2, eq taking the first", &[(1, 5), (2, 9)], 4, 5, Some(1)),
            (0x5a820020, "csinv w0, w1, w2, eq taking the second, inverted", &[(1, 5), (2, 9)], 0, !9u32 as u64, None),
            (0x5a820420, "csneg w0, w1, w2, eq taking the first", &[(1, 5), (2, 9)], 4, 5, Some(1)),
            (0x5a820420, "csneg w0, w1, w2, eq taking the second, negated", &[(1, 5), (2, 9)], 0, (-9i32) as u32 as u64, None),
            (0x5a820420, "csneg w0, w1, w2, eq of the most negative word", &[(1, 5), (2, 0x8000_0000)], 0, 0x8000_0000, Some(2)),
            (0x5a820420, "csneg w0, w1, w2, eq of 0", &[(1, 5), (2, 0)], 0, 0, Some(2)),
            (0x5a815420, "cneg w0, w1, mi, not negative", &[(1, 5)], 0, 5, Some(1)),
            (0x5a815420, "cneg w0, w1, mi, negative", &[(1, 5)], 8, (-5i32) as u32 as u64, None),
            (0x321c0420, "orr w0, w1, #0x30 of a value that has those bits", &[(1, 0x37)], 0, 0x37, None),
            (0x8a020420, "and x0, x1, x2, lsl #1 of 5 and 0", &[(1, 5), (2, 0)], 0, 0, None),
            (0x2a020020, "orr w0, w1, w2 of 7 | 5", &[(1, 7), (2, 5)], 0, 7, None),
            (0x8b020820, "add x0, x1, x2, lsl #2 of 0 + 0", &[(1, 0), (2, 0)], 0, 0, Some(1)),
            (0x8b226020, "add x0, x1, x2, uxtx of 0 + 5", &[(1, 0), (2, 5)], 0, 5, Some(2)),
            (0x8b224020, "add x0, x1, x2, uxtw of 0 + 5: the extension is not the one that changes nothing", &[(1, 0), (2, 5)], 0, 5, None),
            (0x0b224020, "add w0, w1, w2, uxtw of 0 + 5", &[(1, 0), (2, 5)], 0, 5, Some(2)),
            (0x8b226420, "add x0, x1, x2, uxtx #1 of 0 + 0", &[(1, 0), (2, 0)], 0, 0, Some(1)),
            (0x8b226020, "add x0, x1, x2, uxtx with a first operand wider than a word", &[(1, 1 << 40), (2, 0)], 0, 1 << 40, Some(1)),
            (0xcb020020, "sub x0, x1, x2 of 0 - 0", &[(1, 0), (2, 0)], 0, 0, Some(1)),
            (0xcb226020, "sub x0, x1, x2, uxtx of 0 - the most negative", &[(1, 0), (2, 1 << 63)], 0, 1 << 63, None),
            (0x1b027c20, "mul w0, w1, w2 of 0 * 5", &[(1, 0), (2, 5)], 0, 0, None),
            (0x1b020c20, "madd w0, w1, w2, w3 of 65536 * 65536 + 7 in a word", &[(1, 0x1_0000), (2, 0x1_0000), (3, 7)], 0, 7, Some(3)),
            (0x1ac20820, "udiv w0, w1, w2 of 0 / 7", &[(1, 0), (2, 7)], 0, 0, None),
            // words that are no rule
            (0x52000020, "eor w0, w1, #1", &[(1, 5)], 0, 4, None),
            (0x4a020020, "eor w0, w1, w2 of 5 ^ 0", &[(1, 5), (2, 0)], 0, 5, None),
        ];
        for &(word, name, x, nzcv, result, want) in cases {
            assert_eq!(kept_by(word, x, nzcv, result), want, "{name}");
        }
    }

    /// `held` for the register x0 as the last step of `spec`, a nop, reads it, with the flags `nzcv` throughout.
    fn held_in(spec: &[(u32, &[(u8, u64)])], nzcv: u8, text: Option<u8>, n: i64) -> Option<Held> {
        let mut w = win(spec);
        let end = w.len() - 1;
        for step in &mut w { step.nzcv = nzcv; }
        let seed = Live { reg: X(0), lo: 0, hi: if text.is_some() { 1 } else { 8 } };
        let t = trace_back(&w, end, &[seed]);
        held(&w, &t, &num(n), text)
    }

    /// w1, w2 and w3 made by `movz` (steps 0 to 2), then `word` writing w0, then `orr w0, w0, #0x30` and the nop that reads w0: where `held`
    /// finds the number `n`, as the register (1 to 3) whose `movz` it names, or `None` where it finds nothing. The `orr` is what a digit is
    /// made by, so the result of `word` is a place the number may be, as the seed's own maker is not.
    fn found_in(word: u32, nzcv: u8, v: [u32; 3], result: u64, n: i64) -> Option<u8> {
        let spec: [(u32, &[(u8, u64)]); 6] = [
            (mov(1, v[0]), &[]), (mov(2, v[1]), &[(1, v[0] as u64)]), (mov(3, v[2]), &[(2, v[1] as u64)]),
            (word, &[(3, v[2] as u64)]), (0x321c0400, &[(0, result)]), (NOP, &[(0, result | 0x30)]),
        ];
        match held_in(&spec, nzcv, None, n) {
            None => None,
            Some(Held::Constant(c)) => Some(c.at as u8 + 1),
            Some(other) => panic!("{word:08x} with {v:?}, flags {nzcv}: {other:?}"),
        }
    }

    type FoundCase = (u32, &'static str, [u32; 3], u8, u64, Option<u8>);

    #[test]
    fn the_number_is_found_in_each_operand_that_can_carry_it_and_in_no_other() {
        // The number is 7. Each row has it in one operand and another value in the rest, and the register the word reads it from is named.
        // (word, assembly, [w1, w2, w3], the flags, the result, the operand that held 7)
        let cases: &[FoundCase] = &[
            // each operand of these can carry it
            (0x0b020020, "add w0, w1, w2", [7, 5, 0], 0, 12, Some(1)),
            (0x0b020020, "add w0, w1, w2", [5, 7, 0], 0, 12, Some(2)),
            (0x2a020020, "orr w0, w1, w2", [7, 0x30, 0], 0, 0x37, Some(1)),
            (0x2a020020, "orr w0, w1, w2", [0x30, 7, 0], 0, 0x37, Some(2)),
            (0x0a020020, "and w0, w1, w2", [7, 0x1c, 0], 0, 4, Some(1)),
            (0x0a020020, "and w0, w1, w2", [0x1c, 7, 0], 0, 4, Some(2)),
            (0x1b027c20, "mul w0, w1, w2", [7, 5, 0], 0, 35, Some(1)),
            (0x1b027c20, "mul w0, w1, w2", [5, 7, 0], 0, 35, Some(2)),
            (0x1b020c20, "madd w0, w1, w2, w3", [7, 5, 9], 0, 44, Some(1)),
            (0x1b020c20, "madd w0, w1, w2, w3", [5, 7, 9], 0, 44, Some(2)),
            (0x1b020c20, "madd w0, w1, w2, w3", [5, 9, 7], 0, 52, Some(3)),
            (0x9ba27c20, "umull x0, w1, w2", [7, 5, 0], 0, 35, Some(1)),
            (0x9ba27c20, "umull x0, w1, w2", [5, 7, 0], 0, 35, Some(2)),
            (0x6a020020, "ands w0, w1, w2", [7, 0x1c, 0], 0, 4, Some(1)),
            (0x6a020020, "ands w0, w1, w2", [0x1c, 7, 0], 0, 4, Some(2)),
            (0x9ba20c20, "umaddl x0, w1, w2, x3", [7, 5, 9], 0, 44, Some(1)),
            (0x9ba20c20, "umaddl x0, w1, w2, x3", [5, 7, 9], 0, 44, Some(2)),
            (0x9ba20c20, "umaddl x0, w1, w2, x3", [5, 9, 7], 0, 52, Some(3)),
            (0x9b220c20, "smaddl x0, w1, w2, x3", [7, 5, 9], 0, 44, Some(1)),
            (0x9b220c20, "smaddl x0, w1, w2, x3", [5, 9, 7], 0, 52, Some(3)),
            (0x9ba28c20, "umsubl x0, w1, w2, x3", [3, 5, 7], 0, 0xffff_ffff_ffff_fff8, Some(3)),
            (0x9ba28c20, "umsubl x0, w1, w2, x3", [7, 5, 3], 0, 0xffff_ffff_ffff_ffe0, None),
            (0x9b228c20, "smsubl x0, w1, w2, x3", [3, 5, 7], 0, 0xffff_ffff_ffff_fff8, Some(3)),
            (0x9b228c20, "smsubl x0, w1, w2, x3", [5, 7, 3], 0, 0xffff_ffff_ffff_ffe0, None),
            (0x9bc27c20, "umulh x0, x1, x2", [7, 5, 0], 0, 0, Some(1)),
            (0x9bc27c20, "umulh x0, x1, x2", [5, 7, 0], 0, 0, Some(2)),
            // an immediate form reads one register; a shift, an extension or a field extract too
            (0x11000420, "add w0, w1, #1", [7, 5, 0], 0, 8, Some(1)),
            (0x11000420, "add w0, w1, #1", [5, 7, 0], 0, 6, None),
            (0x51000420, "sub w0, w1, #1", [7, 5, 0], 0, 6, Some(1)),
            (0x321c0420, "orr w0, w1, #0x30", [7, 5, 0], 0, 0x37, Some(1)),
            (0x531f7820, "lsl w0, w1, #1", [7, 5, 0], 0, 14, Some(1)),
            (0x53037c20, "lsr w0, w1, #3", [7, 5, 0], 0, 0, Some(1)),
            (0x53022420, "ubfx w0, w1, #2, #8", [7, 5, 0], 0, 1, Some(1)),
            (0x53022420, "ubfx w0, w1, #2, #8", [5, 7, 0], 0, 1, None),
            // only what is divided, only what is subtracted from, only what is shifted
            (0x1ac20820, "udiv w0, w1, w2", [7, 5, 0], 0, 1, Some(1)),
            (0x1ac20820, "udiv w0, w1, w2", [5, 7, 0], 0, 0, None),
            (0x1ac20c20, "sdiv w0, w1, w2", [7, 5, 0], 0, 1, Some(1)),
            (0x1ac20c20, "sdiv w0, w1, w2", [5, 7, 0], 0, 0, None),
            (0x4b020020, "sub w0, w1, w2", [7, 5, 0], 0, 2, Some(1)),
            (0x4b020020, "sub w0, w1, w2", [5, 7, 0], 0, 0xffff_fffe, None),
            (0x6b020020, "subs w0, w1, w2", [7, 5, 0], 0, 2, Some(1)),
            (0x6b020020, "subs w0, w1, w2", [5, 7, 0], 0, 0xffff_fffe, None),
            (0x1b028c20, "msub w0, w1, w2, w3", [3, 5, 7], 0, 0xffff_fff8, Some(3)),
            (0x1b028c20, "msub w0, w1, w2, w3", [7, 5, 3], 0, 0xffff_ffe0, None),
            (0x1b028c20, "msub w0, w1, w2, w3", [5, 7, 3], 0, 0xffff_ffe0, None),
            (0x1ac22420, "lsr w0, w1, w2", [7, 5, 0], 0, 0, Some(1)),
            (0x1ac22420, "lsr w0, w1, w2", [5, 7, 0], 0, 0, None),
            (0x1ac22020, "lsl w0, w1, w2", [7, 5, 0], 0, 224, Some(1)),
            (0x1ac22020, "lsl w0, w1, w2", [5, 7, 0], 0, 640, None),
            (0x1ac22820, "asr w0, w1, w2", [7, 5, 0], 0, 0, Some(1)),
            (0x1ac22820, "asr w0, w1, w2", [5, 7, 0], 0, 0, None),
            (0x1ac22c20, "ror w0, w1, w2", [7, 5, 0], 0, 0x3800_0000, Some(1)),
            (0x1ac22c20, "ror w0, w1, w2", [5, 7, 0], 0, 0x0a00_0000, None),
            // a select reads the side its condition takes
            (0x1a820020, "csel w0, w1, w2, eq (taken)", [7, 7, 0], 4, 7, Some(1)),
            (0x1a820020, "csel w0, w1, w2, eq (not taken)", [7, 7, 0], 0, 7, Some(2)),
            (0x1a820020, "csel w0, w1, w2, eq (taken, the number on the other side)", [5, 7, 0], 4, 5, None),
            (0x1a820020, "csel w0, w1, w2, eq (not taken, the number on the other side)", [7, 5, 0], 0, 5, None),
            (0x1a820420, "csinc w0, w1, w2, eq (taken)", [7, 5, 0], 4, 7, Some(1)),
            (0x1a820420, "csinc w0, w1, w2, eq (not taken, which adds one)", [5, 7, 0], 0, 8, Some(2)),
            // words with no rule give no answer, and neither does an inverted logical form
            (0x4a020020, "eor w0, w1, w2", [7, 5, 0], 0, 2, None),
            (0x0a220020, "bic w0, w1, w2", [7, 5, 0], 0, 2, None),
        ];
        for &(word, name, v, nzcv, result, want) in cases {
            assert_eq!(found_in(word, nzcv, v, result, 7), want, "{name} with w1, w2, w3 = {v:?}, flags {nzcv}");
        }
    }

    #[test]
    fn the_number_is_one_origin_or_not_known() {
        // Two constants of the same value are two places: add w0, w1, w2 with 7 and 7
        assert_eq!(found_in(0x0b020020, 0, [7, 7, 0], 14, 7), None);
        // The same constant, held in two registers and used twice, is one: movz w1, #7; mov w2, w1; add w0, w1, w2
        let twice = [(mov(1, 7), &[][..]), (0x2a0103e2, &[(1, 7)]), (0x0b020020, &[(2, 7)]), (NOP, &[(0, 14)])];
        assert_eq!(held_in(&twice, 0, None, 7), Some(Held::Constant(constant(0, 7, 4))));
        // Where all the sides are constants, all are looked at: the 7 is found though the other side is a constant too
        assert_eq!(found_in(0x0b020020, 0, [5, 7, 0], 12, 7), Some(2));
        // Where one side is not a constant, the sides that are are passed over (the number 7 and a 7 added to it):
        // ldr w1, [x4]; movz w2, #7; add w0, w1, w2
        let loaded = [(0xb9400081u32, &[(4, 0x9000)][..]), (mov(2, 7), &[(1, 7)]), (0x0b020020, &[(2, 7)]), (NOP, &[(0, 14)])];
        assert_eq!(held_in(&loaded, 0, None, 7), Some(Held::Input(input(0x9000, 4, 0))));
        // Two inputs of the same value are two places, and one input read twice is one:
        // ldr w1, [x4]; ldr w2, [x5]; add w0, w1, w2
        let two = [(0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb94000a2, &[(1, 7)]), (0x0b020020, &[(2, 7)]), (NOP, &[(0, 14)])];
        assert_eq!(held_in(&two, 0, None, 7), None);
        let same = [(0xb9400081u32, &[(4, 0x9000)][..]), (0xb9400082, &[(1, 7)]), (0x0b020020, &[(2, 7)]), (NOP, &[(0, 14)])];
        assert_eq!(held_in(&same, 0, None, 7), Some(Held::Input(input(0x9000, 4, 0))));
        // A number that is not in the window at all is not found: movz w1, #5; add w0, w1, #1
        let other = [(mov(1, 5), &[][..]), (0x11000420, &[(1, 5)]), (NOP, &[(0, 6)])];
        assert_eq!(held_in(&other, 0, None, 7), None);
    }

    #[test]
    fn a_window_that_does_not_account_for_the_value_gives_no_answer() {
        // x1 is not set in the window: add w0, w1, #1
        assert_eq!(held_in(&[(0x11000420, &[(1, 7)]), (NOP, &[(0, 8)])], 0, None, 7), None);
        // the trace ends at a word nothing follows: movz w1, #7; fadd s0, s1, s2 cannot be the number's, but fcvtzs w0, s0 writes w0
        let unfollowed = [(mov(1, 7), &[][..]), (0x1e222820, &[(1, 7)]), (0x1e380000, &[]), (NOP, &[(0, 7)])];
        assert_eq!(held_in(&unfollowed, 0, None, 7), None);
        // a seed that is not a byte of the text is no text: the one byte is 0x37, and the caller says the byte is 0x38
        let byte = [(mov(1, 7), &[][..]), (0x321c0420, &[(1, 7)]), (NOP, &[(0, 0x37)])];
        assert_eq!(held_in(&byte, 0, Some(0x37), 7), Some(Held::Constant(constant(0, 7, 4))));
        assert_eq!(held_in(&byte, 0, Some(0x38), 7), None);
        // and a seed of more than a byte is no byte
        let w = win(&byte);
        let t = trace_back(&w, 2, &[Live { reg: X(0), lo: 0, hi: 2 }]);
        assert_eq!(held(&w, &t, &num(7), Some(0x37)), None);
    }

    #[test]
    fn what_the_seed_holds_is_never_the_number() {
        // The digit '5' is 53: movz w8, #53; movz w12, #10; udiv w11, w8, w12; orr w0, w11, #0x30 is '5' of the number 53. The orr made 53,
        // and 53 is the number; the number was made by the movz.
        let five = [
            (0x528006a8u32, &[][..]), (mov(12, 10), &[(8, 53)]), (0x1acc090b, &[(12, 10)]), (0x321c0560, &[(11, 5)]), (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&five, 0, Some(0x35), 53), Some(Held::Constant(constant(0, 53, 4))));
        // The same with the byte kept by a copy: and w0, w0, #0xff
        let copied = [
            (0x528006a8u32, &[][..]), (mov(12, 10), &[(8, 53)]), (0x1acc090b, &[(12, 10)]), (0x321c0560, &[(11, 5)]), (0x12001c00, &[(0, 0x35)]), (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&copied, 0, Some(0x35), 53), Some(Held::Constant(constant(0, 53, 4))));
        // A table's index is no more the number than a character is: the index 2 * 57 is 114, which is the number 114 that is in the window
        // elsewhere. movz w4, #57; adrp x6; add x6, x6, #16; lsl w8, w4, #1; movz w9, #114; ldrb w7, [x6, x8]
        let table = [
            (mov(4, 57), &[][..]), (0x90000026, &[(4, 57)]), (0x910040c6, &[(6, 0x4000)]), (0x531f7888, &[(6, 0x4010)]), (mov(9, 114), &[(8, 114)]),
            (0x386868c7, &[(9, 114)]), (NOP, &[(7, 0x3131)]),
        ];
        let w = win(&table);
        let t = trace_back(&w, 5, &address_seed(&w[5]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(114), None), None, "the index was made from 57, and the 114 elsewhere has no part in it");
        assert_eq!(held(&w, &t, &num(57), None), Some(Held::Constant(constant(0, 57, 4))));
    }

    #[test]
    fn the_first_value_that_is_the_number_is_where_it_was() {
        // 2 - 1 is 1, which is also the second operand: the number 1 was made by the subtraction, not read from where the 1 was
        // ldr w1, [x4]; ldr w2, [x5]; sub w3, w1, w2; orr w0, w3, #0x30
        let spec = [
            (0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb94000a2, &[(1, 2)]), (0x4b020023, &[(2, 1)]), (0x321c0460, &[(3, 1)]), (NOP, &[(0, 0x31)]),
        ];
        assert_eq!(held_in(&spec, 0, Some(0x31), 1), Some(Held::Step(2)));
        // 3 - 1 + 1 is 3, and the 3 that was read is the first operand: the last add made it
        // ldr w1, [x4]; ldr w2, [x5]; sub w3, w1, w2; add w4, w3, #1; orr w0, w4, #0x30
        let spec = [
            (0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb94000a2, &[(1, 3)]), (0x4b020023, &[(2, 1)]), (0x11000464, &[(3, 2)]), (0x321c0480, &[(4, 3)]),
            (NOP, &[(0, 0x33)]),
        ];
        assert_eq!(held_in(&spec, 0, Some(0x33), 3), Some(Held::Step(3)));
        // Where nothing changed the value, it is the input: ldr w1, [x4]; and w2, w1, #0xffff; sxth w3, w2; orr w0, w3, #0x30
        let spec = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x12003c22, &[(1, 7)]), (0x13003c43, &[(2, 7)]), (0x321c0460, &[(3, 7)]), (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&spec, 0, Some(0x37), 7), Some(Held::Input(input(0x9000, 2, 0))), "the bytes of the load that the extension read");
        // and the same for a masked value that was not whole: the mask took something off, so the and made the 7
        let spec = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x12001c22, &[(1, 0x107)]), (0x321c0440, &[(2, 7)]), (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&spec, 0, Some(0x37), 7), Some(Held::Step(1)));
    }

    #[test]
    fn a_negative_number_is_what_was_negated() {
        // The digits spell 7, and the number is -7, made by movn w1, #6: neg w3, w1; orr w0, w3, #0x30
        let neg = [(0x128000c1u32, &[][..]), (0x4b0103e3, &[(1, 0xffff_fff9)]), (0x321c0460, &[(3, 7)]), (NOP, &[(0, 0x37)])];
        assert_eq!(held_in(&neg, 0, Some(0x37), -7), Some(Held::Constant(constant(0, 0xffff_fff9, 4))));
        // negation written as a subtraction from a register that holds 0: movn w1, #6; movz w4, #0; sub w3, w4, w1
        let sub = [(0x128000c1u32, &[][..]), (mov(4, 0), &[(1, 0xffff_fff9)]), (0x4b010083, &[(4, 0)]), (0x321c0460, &[(3, 7)]), (NOP, &[(0, 0x37)])];
        assert_eq!(held_in(&sub, 0, Some(0x37), -7), Some(Held::Constant(constant(0, 0xffff_fff9, 4))));
        // a subtraction that is not a negation passes the minuend: movn w1, #6; movz w2, #5; sub w3, w1, w2; orr w0, w3, #0x30
        let minus = [(0x128000c1u32, &[][..]), (mov(2, 5), &[(1, 0xffff_fff9)]), (0x4b020023, &[(2, 5)]), (0x321c0460, &[(3, 0xffff_fff4)]), (NOP, &[(0, 0xffff_fff4)])];
        assert_eq!(held_in(&minus, 0, Some(0xf4), -7), Some(Held::Constant(constant(0, 0xffff_fff9, 4))));
        // negation by a select: cneg w3, w1, mi with the flags negative
        let cneg = [(0x128000c1u32, &[][..]), (0x5a815423, &[(1, 0xffff_fff9)]), (0x321c0460, &[(3, 7)]), (NOP, &[(0, 0x37)])];
        assert_eq!(held_in(&cneg, 8, Some(0x37), -7), Some(Held::Constant(constant(0, 0xffff_fff9, 4))));
        // the magnitude is not the number, though it is a positive 7 in the window: movz w1, #7 beside movn w2, #6 negated
        let positive = [(mov(1, 7), &[][..]), (0x128000c2, &[(1, 7)]), (0x4b0203e3, &[(2, 0xffff_fff9)]), (0x321c0460, &[(3, 7)]), (NOP, &[(0, 0x37)])];
        assert_eq!(held_in(&positive, 0, Some(0x37), -7), Some(Held::Constant(constant(1, 0xffff_fff9, 4))));
        // a sign extension was what -5 became in 8 bytes: ldr w1, [x4]; sxtw x2, w1; neg x3, x2; orr w0, w3, #0x30
        let wide = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x93407c22, &[(1, 0xffff_fffb)]), (0xcb0203e3, &[(2, 0xffff_ffff_ffff_fffb)]), (0x321c0460, &[(3, 5)]),
            (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&wide, 0, Some(0x35), -5), Some(Held::Input(input(0x9000, 4, 0))));
        // the most negative number negates to itself, and it is still where it was read from: ldr w1, [x4]; neg w3, w1; orr w0, w3, #0x30
        let min = [(0xb9400081u32, &[(4, 0x9000)][..]), (0x4b0103e3, &[(1, 0x8000_0000)]), (0x321c0460, &[(3, 0x8000_0000)]), (NOP, &[(0, 0x30)])];
        assert_eq!(held_in(&min, 0, Some(0x30), -2147483648), Some(Held::Input(input(0x9000, 4, 0))));
    }

    #[test]
    fn a_number_made_of_two_halves_is_not_held_in_one_place() {
        // strh w1, [sp, #8]; strh w2, [sp, #10]; ldr w0, [sp, #8]: the register is whole, but no step made it
        let w = win(&[(mov(1, 0x34), &[][..]), (mov(2, 0x12), &[(1, 0x34)]), (0x790013e1, &[(2, 0x12)]), (0x790017e2, &[]), (0xb9400be0, &[]), (NOP, &[(0, 0x12_0034)])]);
        let t = trace_back(&w, 5, &[live(0)]);
        assert_eq!(held(&w, &t, &num(0x12_0034), None), None);
    }

    #[test]
    fn changed_at_with_one_source_considers_every_step() {
        // movz x8, #1; movk x8, #1, lsl #16: a trail of constants alone, with no memory input to depend on
        let w = win(&[(0xd2800028, &[]), (0xf2a00028, &[(8, 1)]), (NOP, &[(8, 0x1_0001)])]);
        let t = trace_back(&w, 2, &[live(8)]);
        assert_eq!(changed_at(&w, &t.trail, 200, 0x1_0001, 8, false), None);
        assert_eq!(changed_at(&w, &t.trail, 200, 0x1_0001, 8, true), Some(0));
    }

    #[test]
    fn a_trace_that_did_not_finish_gives_no_answer() {
        // movz w1, #7; orr w0, w1, #0x30
        let byte = [(mov(1, 7), &[][..]), (0x321c0420, &[(1, 7)]), (NOP, &[(0, 0x37)])];
        let w = win(&byte);
        let mut t = trace_back(&w, 2, &[Live { reg: X(0), lo: 0, hi: 1 }]);
        assert_eq!(held(&w, &t, &num(7), Some(0x37)), Some(Held::Constant(constant(0, 7, 4))));
        t.end = End::Window(vec![]);
        assert_eq!(held(&w, &t, &num(7), Some(0x37)), None);
        t.end = End::Unfollowed { at: 0 };
        assert_eq!(held(&w, &t, &num(7), Some(0x37)), None);
    }

    #[test]
    fn a_side_that_cannot_be_followed_makes_the_answer_not_known() {
        // ldr w1, [x4] (7); eor w2, w4, w5 (not followed, and w4 is not set); add w0, w1, w2; orr w0, w0, #0x30
        let spec = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x4a050082, &[(1, 7)]), (0x0b020020, &[(1, 7), (2, 5)]), (0x321c0400, &[(0, 12)]), (NOP, &[(0, 0x3c)]),
        ];
        assert_eq!(held_in(&spec, 0, None, 7), None);
        // the same without the side that cannot be followed: ldr w1, [x4]; movz w2, #5
        let spec = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (mov(2, 5), &[(1, 7)]), (0x0b020020, &[(2, 5)]), (0x321c0400, &[(0, 12)]), (NOP, &[(0, 0x3c)]),
        ];
        assert_eq!(held_in(&spec, 0, None, 7), Some(Held::Input(input(0x9000, 4, 0))));
    }

    #[test]
    fn two_places_with_the_number_are_not_one() {
        // Two subtractions of 3 - 1 are two steps that made 2: ldr w1, [x4]; ldr w2, [x5]; sub w3, w1, w2; sub w6, w1, w2; add w0, w3, w6
        let spec = [
            (0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb94000a2, &[(1, 3)]), (0x4b020023, &[(2, 1)]), (0x4b020026, &[(3, 2)]), (0x0b060060, &[(3, 2), (6, 2)]),
            (0x321c0400, &[(0, 4)]), (NOP, &[(0, 0x34)]),
        ];
        assert_eq!(held_in(&spec, 0, None, 2), None);
        // one memory read at two widths, ldr w1, [x4]; ldrb w2, [x4]; add w0, w1, w2, is two reads of it, and not known
        let spec = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x39400082, &[(1, 7)]), (0x0b020020, &[(2, 7)]), (0x321c0400, &[(0, 14)]), (NOP, &[(0, 0x3e)]),
        ];
        assert_eq!(held_in(&spec, 0, None, 7), None);
        // a side that is another input of another value is not the number: ldr w1, [x4]; ldr w2, [x5]; add w0, w1, w2
        let spec = [
            (0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb94000a2, &[(1, 7)]), (0x0b020020, &[(2, 5)]), (0x321c0400, &[(0, 12)]), (NOP, &[(0, 0x3c)]),
        ];
        assert_eq!(held_in(&spec, 0, None, 7), Some(Held::Input(input(0x9000, 4, 0))));
        // an input is compared in the bytes the instruction reads: ldr x1, [x4] of 0x1_0000_0007; add w0, w1, #1 reads the low word
        let spec = [(0xf9400081u32, &[(4, 0x9000)][..]), (0x11000420, &[(1, 0x1_0000_0007)]), (0x321c0400, &[(0, 8)]), (NOP, &[(0, 0x38)])];
        assert_eq!(held_in(&spec, 0, None, 7), Some(Held::Input(input(0x9000, 4, 0))));
    }

    #[test]
    fn a_value_that_has_a_comparison_or_the_stack_pointer_in_it_is_not_known() {
        // ldr w1, [x4] (7); cset w2, eq (1); add w0, w1, w2: the 7 is in the sum, but so is the answer of a comparison, and the sum is
        // 8. Neither 7 nor 8 is held by a place the walk can name.
        let flag = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x1a9f17e2, &[(1, 7)]), (0x0b020020, &[(2, 1)]), (0x321c0400, &[(0, 8)]), (NOP, &[(0, 0x38)]),
        ];
        assert_eq!(held_in(&flag, 0, None, 7), None);
        assert_eq!(held_in(&flag, 0, None, 8), None);
        // the same with the stack pointer: mov x2, sp; add x0, x1, x2
        let stack = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x910003e2, &[(1, 7)]), (0x8b020020, &[(2, SP)]), (0x321c0400, &[(0, SP + 7)]), (NOP, &[(0, SP + 7)]),
        ];
        assert_eq!(held_in(&stack, 0, None, 7), None);
    }

    #[test]
    fn a_byte_of_text_with_a_flag_or_an_address_in_what_made_it_is_not_known() {
        // ldr w1, [x4] (5); sub w1, w1, #1; cset w2, ne; add w3, w1, w2; orr w0, w3, #0x30: the byte '5' is `x - 1 + (y != 0)`. The add made the
        // 5, and the input x that holds 5 is not where it was made: the walk cannot tell the add from the 5 it was built beside.
        let flag = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x51000421, &[(1, 5)]), (0x1a9f07e2, &[(1, 4)]), (0x0b020023, &[(2, 1)]), (0x321c0460, &[(3, 5)]),
            (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&flag, 0, Some(0x35), 5), None);
        assert_eq!(held_in(&flag, 0, Some(0x35), 4), None, "nor is the 4 before the flag was added");
        // The same with a second value loaded in place of the comparison: the add made the number
        let loaded = [
            (0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0x51000421, &[(1, 5)]), (0xb94000a2, &[(1, 4)]), (0x0b020023, &[(2, 1)]), (0x321c0460, &[(3, 5)]),
            (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&loaded, 0, Some(0x35), 5), Some(Held::Step(3)));
        // The stack pointer added and taken away again: mov x2, sp; add x3, x1, x2; sub x3, x3, x2
        let stack = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x910003e2, &[(1, 7)]), (0x8b020023, &[(2, SP)]), (0xcb020063, &[(3, SP + 7)]), (0x321c0460, &[(3, 7)]),
            (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&stack, 0, Some(0x37), 7), None);
        // and an address from the code: adrp x2; add x3, x1, x2; sub x3, x3, x2
        let code = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x90000022, &[(1, 7)]), (0x8b020023, &[(2, 0x4000)]), (0xcb020063, &[(3, 0x4007)]), (0x321c0460, &[(3, 7)]),
            (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&code, 0, Some(0x37), 7), None);
        // and where a step between the input and the address has the 7 as its first operand and a 0 loaded beside it: the byte is not read at
        // an address, so the table's way past the add would name the input that holds the 7 where the add made it.
        // ldr w1, [x4] (7); ldr w9, [x5] (0); add w6, w1, w9; adrp x2; add x3, x2, x6; sub x3, x3, x2; orr w0, w3, #0x30
        let beside = [
            (0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb94000a9, &[(1, 7)]), (0x0b090026, &[(9, 0)]), (0x90000022, &[(6, 7)]), (0x8b060043, &[(2, 0x4000)]),
            (0xcb020063, &[(3, 0x4007)]), (0x321c0460, &[(3, 7)]), (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&beside, 0, Some(0x37), 7), None);
        // Nor is it known where the way through the address would find the number behind the digit: the 7 of 57 added to an address and that taken away
        // again: ldr w1, [x4] (57); mov w10, #10; udiv w11, w1, w10; msub w6, w11, w10, w1; adrp x2; add x3, x2, x6; sub x3, x3, x2; orr w0, w3, #0x30.
        // Without the address the 57 is where it was read: orr w0, w6, #0x30.
        let digit = || Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 57)]).then(0x5280_014a, &[(10, 10)]).then(0x1aca_082b, &[(11, 5)]).then(0x1b0a_8566, &[(6, 7)]);
        let there_and_back = digit().then(0x9000_0002, &[(2, 0x4000)]).then(0x8b06_0043, &[(3, 0x4007)]).then(0xcb02_0063, &[(3, 7)]).then(0x321c_0460, &[(0, 0x37)]).end();
        assert_eq!(held_text(&there_and_back, 0x37, 57), None);
        assert_eq!(held_text(&digit().then(0x321c_04c0, &[(0, 0x37)]).end(), 0x37, 57), Some(Held::Input(input(0x9000, 4, 0))));
        // and a 7 that a 5 was made from, an add to that 5 of the 2 making the number: ldr w1, [x4] (7); sub w1, w1, #2; add w6, w1, #2; adrp x2;
        // add x3, x2, x6; sub x3, x3, x2; orr w0, w3, #0x30
        let made_again = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 7)]).then(0x5100_0821, &[(1, 5)]).then(0x1100_0826, &[(6, 7)]).then(0x9000_0022, &[(2, 0x4000)])
            .then(0x8b06_0043, &[(3, 0x4007)]).then(0xcb02_0063, &[(3, 7)]).then(0x321c_0460, &[(0, 0x37)]).end();
        assert_eq!(held_text(&made_again, 0x37, 7), None);
    }

    #[test]
    fn a_table_address_with_a_flag_in_its_index_is_not_known() {
        // ldr w1, [x4] (4); sub w1, w1, #1; cset w2, ne; add w3, w1, w2; adrp x6; add x6, x6, #16; ldrb w0, [x6, x3]: `LUT[x - 1 + (y != 0)]`.
        // The add that put the flag in is the step that made the index, and passing over it as a table's index would name the input.
        let table = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0x51000421, &[(1, 4)]), (0x1a9f07e2, &[(1, 3)]), (0x0b020023, &[(2, 1)]), (0x90000026, &[(3, 4)]),
            (0x910040c6, &[(6, 0x4000)]), (0x386368c0, &[(6, 0x4010)]), (NOP, &[(0, 0x31)]),
        ];
        let w = win(&table);
        let t = trace_back(&w, 6, &address_seed(&w[6]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(4), None), None);
        assert_eq!(held(&w, &t, &num(3), None), None);
    }

    #[test]
    fn a_one_or_a_zero_read_from_memory_is_data_and_the_step_that_used_it_made_the_number() {
        // ldr w1, [x4] (1); movz w2, #10; mul w0, w1, w2; orr w0, w0, #0x30: the 10 is a product, and not the constant in the code that
        // the 1 happens to leave unchanged
        let product = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (mov(2, 10), &[(1, 1)]), (0x1b027c20, &[(2, 10)]), (0x321c0400, &[(0, 10)]), (NOP, &[(0, 0x3a)]),
        ];
        assert_eq!(held_in(&product, 0, None, 10), Some(Held::Step(2)));
        // with the 1 made by the code, it is the constant: movz w1, #1; movz w2, #10; mul w0, w1, w2
        let by_code = [(mov(1, 1), &[][..]), (mov(2, 10), &[(1, 1)]), (0x1b027c20, &[(2, 10)]), (0x321c0400, &[(0, 10)]), (NOP, &[(0, 0x3a)])];
        assert_eq!(held_in(&by_code, 0, None, 10), Some(Held::Constant(constant(1, 10, 4))));
        // ldr w1, [x4] (0); movz w2, #5; movz w3, #7; madd w0, w1, w2, w3: the 7 is the sum, though a 0 product leaves it as the addend
        let sum = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (mov(2, 5), &[(1, 0)]), (mov(3, 7), &[(2, 5)]), (0x1b020c20, &[(3, 7)]), (0x321c0400, &[(0, 7)]),
            (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&sum, 0, None, 7), Some(Held::Step(3)));
        // a 0 made from the number is not data beside it, and the remainder is the entry of a table of pairs: ldrh w9, [x0] (57); movz w10, #100;
        // udiv w11, w9, w10 (0); msub w12, w11, w10, w9 (57); adrp x8; add x8, x8, #16; ldrh w0, [x8, x12, lsl #1]
        let remainder = win(&[
            (0x79400009u32, &[(0, 0x9000)][..]), (mov(10, 100), &[(9, 57)]), (0x1aca092b, &[(10, 100)]), (0x1b0aa56c, &[(11, 0)]), (0x90000048, &[(12, 57)]),
            (0x91004108, &[(8, 0x4000)]), (0x786c7900, &[(8, 0x4010)]), (NOP, &[(0, 0x3731)]),
        ]);
        let t = trace_back(&remainder, 6, &address_seed(&remainder[6]));
        assert_eq!(held(&remainder, &t, &num(57), None), Some(Held::Input(input(0x9000, 2, 0))));
        // and the number the kept operand was made from, not made it, as an entry of a table: ldr w8, [x0] (0); mvn w9, w8; add w0, w9, w8, lsl #3 is
        // -1 + 0, and the add made it; adrp x10; add x10, x10, #16; ldrh w1, [x10, x0, lsl #1]
        let reverse = win(&[
            (0xb9400008u32, &[(0, 0x9000)][..]), (0x2a2803e9, &[(8, 0)]), (0x0b080d20, &[(9, 0xffff_ffff)]), (0x9000002a, &[(0, 0xffff_ffff)]),
            (0x9100414a, &[(10, 0x4000)]), (0x78607941, &[(10, 0x4010)]), (NOP, &[(1, 0x31)]),
        ]);
        let t = trace_back(&reverse, 5, &address_seed(&reverse[5]));
        assert_eq!(held(&reverse, &t, &num(0xffff_ffff), None), Some(Held::Step(2)));
    }

    #[test]
    fn an_identity_is_by_the_code_only_where_the_operand_beside_the_kept_one_is_a_constant_or_was_made_from_it() {
        // ldr w1, [x4] (65536); ldr w2, [x5] (65536); movz w3, #7; madd w0, w1, w2, w3 wraps to 0 + 7, and no factor is 0
        let wrapped = [
            (0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb94000a2, &[(1, 65536)]), (mov(3, 7), &[(2, 65536)]), (0x1b020c20, &[(3, 7)]),
            (0x321c0400, &[(0, 7)]), (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&wrapped, 0, None, 7), Some(Held::Step(3)));
        // a 1 that is two halves of two stores is not a number the walk can follow: movz w5, #1; movz w6, #0; strh w5, [sp, #8];
        // strh w6, [sp, #10]; ldr w1, [sp, #8]; movz w2, #10; mul w0, w1, w2
        let halves = [
            (mov(5, 1), &[][..]), (mov(6, 0), &[(5, 1)]), (0x790013e5, &[(6, 0)]), (0x790017e6, &[]), (0xb9400be1, &[]), (mov(2, 10), &[(1, 1)]),
            (0x1b027c20, &[(2, 10)]), (0x321c0400, &[(0, 10)]), (NOP, &[(0, 0x3a)]),
        ];
        assert_eq!(held_in(&halves, 0, None, 10), Some(Held::Step(6)));
        // a 0 that was made from the number and from other memory too is data: the udiv's quotient plus a loaded 0
        let other = [
            (0xb9400009u32, &[(0, 0x9000), (5, 0xa000)][..]), (mov(10, 10), &[(9, 7)]), (0x1aca092b, &[(10, 10)]), (0xb94000ac, &[(11, 0)]),
            (0x0b0c016b, &[(12, 0)]), (0x1b0aa56d, &[]), (0x321c05a0, &[(13, 7)]), (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&other, 0, None, 7), Some(Held::Step(5)));
        // The memory it was made from overlaps the kept operand's though it starts elsewhere: ldr x2, [x4] (the 7 in the upper half);
        // ldr w1, [x4, #4]; lsr x3, x2, #32; udiv w11, w3, w10; msub w12, w11, w10, w1
        let overlap = [
            (0xf9400082u32, &[(4, 0x9000)][..]), (0xb9400481, &[(2, 7 << 32)]), (mov(10, 10), &[(1, 7)]), (0xd360fc43, &[(10, 10)]), (0x1aca086b, &[(3, 7)]),
            (0x1b0a856c, &[(11, 0)]), (0x321c0580, &[(12, 7)]), (NOP, &[(0, 0x37)]),
        ];
        assert_eq!(held_in(&overlap, 0, None, 7), Some(Held::Input(input(0x9004, 4, 1))));
        // The seed itself made by a 1 that is data: ldr w1, [x4] (1); ldr w3, [x5] (9); add w2, w3, #1; mul w0, w1, w2. The seed holds 10, and so
        // does the add that made the operand it was passed through from: both are the seed's own value, which is never the number, so the
        // walk goes on behind them and finds nothing. (It named the add, `Step(2)`, when a data identity was not passed along by the walk
        // behind the seed.)
        let seed = [
            (0xb9400081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb94000a3, &[(1, 1)]), (0x1100_0462, &[(3, 9)]), (0x1b027c20, &[(2, 10)]), (NOP, &[(0, 10)]),
        ];
        assert_eq!(held_in(&seed, 0, None, 10), None);
    }

    // A character is made from the number, so it is never the number even when it equals it, and a table's byte offset that equals it is not known.
    // A 0 read from memory that is or-ed or added into either is data, and the identity is not the code's; but the operand it leaves unchanged
    // still holds the text's own value, so the walk goes past it as it goes past any step that hands the value on, and does not compare it with
    // the number.

    #[test]
    fn a_character_read_from_a_table_and_or_ed_with_a_loaded_0_is_not_the_number() {
        // The shape of `xdigits[x & 15] | lower` with `lower` 0: ldrb w2, [x6] ('5'); ldrb w9, [x7]; and w8, w9, #0x20 (0); orr w0, w2, w8. The text
        // '5' of the number 53: the table entry holds the character, and the number was never there.
        let a = [
            (0x394000c2u32, &[(6, 0xa005), (7, 0xb000)][..]), (0x394000e9, &[(2, 0x35)]), (0x121b0128, &[(9, 0x58)]), (0x2a080040, &[(8, 0)]), (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&a, 0, Some(0x35), 53), None);
    }

    #[test]
    fn a_character_made_from_the_number_and_or_ed_with_a_loaded_0_is_passed_along() {
        // The number 53 read from memory, its tens digit made by `orr` of 0x30 and or-ed with a loaded 0: ldr w5, [x4] (53); movz w10, #10;
        // udiv w3, w5, w10; orr w2, w3, #0x30; ldr w8, [x7] (0); orr w0, w2, w8. The `orr` that made the character is not where 53 was made;
        // the load of 53 is.
        let b = [
            (0xb9400085u32, &[(4, 0x9000), (7, 0xb000)][..]), (0x5280014a, &[(5, 53)]), (0x1aca08a3, &[(10, 10)]), (0x321c0462, &[(3, 5)]),
            (0xb94000e8, &[(2, 0x35)]), (0x2a080040, &[(8, 0)]), (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&b, 0, Some(0x35), 53), Some(Held::Input(input(0x9000, 4, 0))));
        // the same with the 0 made by the code (movz w8, #0): the identity is the code's, and it was always so
        let b0 = [
            (0xb9400085u32, &[(4, 0x9000), (7, 0xb000)][..]), (0x5280014a, &[(5, 53)]), (0x1aca08a3, &[(10, 10)]), (0x321c0462, &[(3, 5)]),
            (0x52800008, &[(2, 0x35)]), (0x2a080040, &[(8, 0)]), (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&b0, 0, Some(0x35), 53), Some(Held::Input(input(0x9000, 4, 0))));
    }

    #[test]
    fn a_step_further_back_is_asked_about_what_it_returned_not_what_the_seed_did() {
        // ldr x3, [x4] (0x1_0000_0035); ldr x5, [x6] (0); add x2, x3, x5; ldr w8, [x7] (0); orr w0, w2, w8. The seed is the byte 0x35 the `orr`
        // returned in 32 bits, and the `add` returned it in 64: with the upper word still there. That register is what the seed was handed on
        // from, so it is not compared with the number, though the number is the very 4294967349 it holds; the walk goes past it and finds
        // nothing, as it does past every register that holds the seed.
        let wide = [
            (0xf9400083u32, &[(4, 0x9000), (6, 0xa000), (7, 0xb000)][..]), (0xf94000c5, &[(3, 0x1_0000_0035)]), (0x8b05_0062, &[(5, 0)]),
            (0xb94000e8, &[(2, 0x1_0000_0035)]), (0x2a08_0040, &[(8, 0)]), (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&wide, 0, Some(0x35), 0x1_0000_0035), None);
    }

    #[test]
    fn two_operands_that_both_hold_the_seed_name_nothing() {
        // ldrb w1, [x4] ('5'); ldrb w2, [x4] (the same byte again); orr w0, w1, w2. Both operands are the seed's own value, which is never the
        // number even when it equals it (53 is the byte '5'), and neither is the one the seed was handed on from, so nothing is looked at.
        // `and` of the same two is the same.
        let held_by = |op: u32| held_in(&[(0x3940_0081u32, &[(4, 0xa005)][..]), (0x3940_0082, &[(1, 0x35)]), (op, &[(2, 0x35)]), (NOP, &[(0, 0x35)])], 0, Some(0x35), 53);
        assert_eq!([held_by(0x2a02_0020), held_by(0x0a02_0020)], [None, None]);
    }

    #[test]
    fn two_operands_that_both_hold_the_seed_leave_the_whole_answer_in_doubt() {
        // What was found before, and what another seed finds, do not stand: the walk met a step it cannot follow.
        // A text byte '1' that a `mul` by a loaded 1 passed on from an `orr` of the same byte read twice, the number 1:
        // ldr w7, [x8] (1); ldrb w1, [x6]; ldrb w2, [x6]; orr w3, w1, w2; mul w0, w3, w7. The 1 beside the kept operand is the number by value.
        let text = [
            (0xb940_0107u32, &[(8, 0x9000), (6, 0xa001)][..]), (0x3940_00c1, &[(7, 1)]), (0x3940_00c2, &[(1, 0x31)]), (0x2a02_0023, &[(2, 0x31)]),
            (0x1b07_7c60, &[(3, 0x31)]), (NOP, &[(0, 0x31)]),
        ];
        assert_eq!(held_in(&text, 0, Some(0x31), 1), None);
        // A table whose index was made from the number 99 (2 * 99 + 1) and whose base is the or of one pointer read twice:
        // ldr w9, [x0] (99); lsl w8, w9, #1; orr w8, w8, #1; ldr x10, [x12]; ldr x11, [x12]; orr x6, x10, x11; ldrb w0, [x6, x8].
        // The index finds the 99, and the base is in doubt, so the answer is. With a 0 for the second pointer the base is the first, and the
        // 99 is where it was read.
        let table = |second: u64| {
            let w = win(&[
                (0xb940_0009u32, &[(0, 0x9000), (12, 0xb000)][..]), (0x531f_7928, &[(9, 99)]), (0x3200_0108, &[(8, 198)]), (0xf940_018a, &[(8, 199)]),
                (0xf940_018b, &[(10, 0x4010)]), (0xaa0b_0146, &[(11, second)]), (0x3868_68c0, &[(6, 0x4010)]), (NOP, &[(0, 0x39)]),
            ]);
            let t = trace_back(&w, 6, &address_seed(&w[6]));
            assert_eq!(t.end, End::Done);
            held(&w, &t, &num(99), None)
        };
        assert_eq!(table(0), Some(Held::Input(input(0x9000, 4, 0))));
        assert_eq!(table(0x4010), None);
    }

    #[test]
    fn two_operands_hold_the_seed_in_the_bits_the_step_reads_them_in() {
        // An operand is the seed's value in the bits the step reads it in: the upper word of a register a word-form step ignores is not one.
        // ldr x1, [x4] (0x1_0000_0035); mov w2, w1; orr w0, w1, w2: the byte '5', the number 53.
        let upper = [(0xf940_0081u32, &[(4, 0x9000)][..]), (0x2a01_03e2, &[(1, 0x1_0000_0035)]), (0x2a02_0020, &[(2, 0x35)]), (NOP, &[(0, 0x35)])];
        assert_eq!(held_in(&upper, 0, Some(0x35), 53), None);
        // And so is the word a widening multiply-add reads, when what it returned is wider:
        // ldr w1, [x4] (1); ldr w2, [x4]; ldr x3, [x5] (1 << 32); umaddl x0, w1, w2, x3 returned 0x1_0000_0001, and the number is 1.
        let wide = [
            (0xb940_0081u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xb940_0082, &[(1, 1)]), (0xf940_00a3, &[(2, 1)]), (0x9ba2_0c20, &[(3, 1 << 32)]),
            (NOP, &[(0, 0x1_0000_0001)]),
        ];
        assert_eq!(held_in(&wide, 0, None, 1), None);
    }

    #[test]
    fn two_operands_that_are_both_0_are_no_number_and_no_doubt() {
        // A seed that is 0 is no nonzero number, however many operands hold it, so the walk goes on behind them. The offset of the pair `100 % 100`
        // in a table of pairs, plus a 0 read from memory: ldr w9, [x0] (100); movz w10, #100; udiv w11, w9, w10; msub w12, w11, w10, w9 (0);
        // lsl w8, w12, #1 (0); ldr w13, [x7] (0); add x8, x8, x13; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8]. The offset was made from the 100.
        let w = win(&[
            (0xb940_0009u32, &[(0, 0x9000), (7, 0xb000)][..]), (0x5280_0c8a, &[(9, 100)]), (0x1aca_092b, &[(10, 100)]), (0x1b0a_a56c, &[(11, 1)]),
            (0x531f_7988, &[(12, 0)]), (0xb940_00ed, &[(8, 0)]), (0x8b0d_0108, &[(13, 0)]), (0x9000_0026, &[(8, 0)]), (0x9100_40c6, &[(6, 0x4000)]),
            (0x3868_68c0, &[(6, 0x4010)]), (NOP, &[(0, 0x39)]),
        ]);
        let t = trace_back(&w, 9, &address_seed(&w[9]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(100), None), Some(Held::Input(input(0x9000, 4, 0))));
        // The number 0 is another matter: a 0 is the number, and two places that hold it are in doubt. ldr w1, [x4] (0); ldr w2, [x4] (0);
        // add x8, x1, x2; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8].
        let zero = win(&[
            (0xb940_0081u32, &[(4, 0x9000)][..]), (0xb940_0082, &[(1, 0)]), (0x8b02_0028, &[(2, 0)]), (0x9000_0026, &[(8, 0)]), (0x9100_40c6, &[(6, 0x4000)]),
            (0x3868_68c0, &[(6, 0x4010)]), (NOP, &[(0, 0x30)]),
        ]);
        let t = trace_back(&zero, 5, &address_seed(&zero[5]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&zero, &t, &num(0), None), None);
    }

    // An operand that holds the seed's own value is the seed handed on, whatever the step is: `'5' | 0x20` is the '5' it was given, and no identity
    // `kept` knows is needed to say so. It is never compared with the number, and the walk goes on behind it.

    #[test]
    fn a_table_digit_or_ed_with_bits_it_has_is_the_text_handed_on() {
        // musl's `xdigits[x & 15] | lower`, `lower` being 'x' & 0x20: ldrb w2, [x6] ('5'); ldrb w9, [x7] ('x'); and w8, w9, #0x20; orr w0, w2, w8.
        // The text '5' of the number 53: the table entry holds the character, and the number was never there.
        let g1 = [
            (0x394000c2u32, &[(6, 0xa005), (7, 0xb000)][..]), (0x394000e9, &[(2, 0x35)]), (0x121b0128, &[(9, 0x78)]), (0x2a080040, &[(8, 0x20)]),
            (NOP, &[(0, 0x35)]),
        ];
        assert_eq!(held_in(&g1, 0, Some(0x35), 53), None);
    }

    #[test]
    fn a_character_made_from_the_number_and_or_ed_with_bits_it_has_is_passed_along() {
        // The number 53 read from memory, its digit made by `orr` of 0x30 and or-ed with a loaded 0x20 (G2) or the immediate (G3): ldr w5, [x4]; movz w10,
        // #10; udiv w3, w5, w10; orr w2, w3, #0x30; then ldr w8, [x7] and orr w0, w2, w8, or orr w0, w2, #0x20. The `orr` that made the character is
        // not where 53 was made; the load of 53 is.
        let g2 = [
            (0xb9400085u32, &[(4, 0x9000), (7, 0xb000)][..]), (0x5280014a, &[(5, 53)]), (0x1aca08a3, &[(10, 10)]), (0x321c0462, &[(3, 5)]),
            (0xb94000e8, &[(2, 0x35)]), (0x2a080040, &[(8, 0x20)]), (NOP, &[(0, 0x35)]),
        ];
        let g3 = [
            (0xb9400085u32, &[(4, 0x9000), (7, 0xb000)][..]), (0x5280014a, &[(5, 53)]), (0x1aca08a3, &[(10, 10)]), (0x321c0462, &[(3, 5)]),
            (0x321b0040, &[(2, 0x35)]), (NOP, &[(0, 0x35)]),
        ];
        let at_the_load = Some(Held::Input(input(0x9000, 4, 0)));
        assert_eq!([held_in(&g2, 0, Some(0x35), 53), held_in(&g3, 0, Some(0x35), 53)], [at_the_load, at_the_load]);
    }

    #[test]
    fn a_byte_offset_or_ed_with_a_loaded_1_is_not_the_number() {
        // The byte offset 2 * 99 + 1 = 199 of a pair table, or-ed with a loaded 1 it already has: ldr w9, [x0] (99); lsl w8, w9, #1; orr w8, w8, #1;
        // ldr w11, [x7] (1); orr x8, x8, x11; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8]. No more the number 199 than before; the 99 is where it was read.
        let g4 = win(&[
            (0xb9400009u32, &[(0, 0x9000), (7, 0xb000)][..]), (0x531f7928, &[(9, 99)]), (0x32000108, &[(8, 198)]), (0xb94000eb, &[(8, 199)]),
            (0xaa0b0108, &[(11, 1)]), (0x90000026, &[(8, 199)]), (0x910040c6, &[(6, 0x4000)]), (0x386868c0, &[(6, 0x4010)]), (NOP, &[(0, 0x39)]),
        ]);
        let t = trace_back(&g4, 7, &address_seed(&g4[7]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&g4, &t, &num(199), None), None);
        assert_eq!(held(&g4, &t, &num(99), None), Some(Held::Input(input(0x9000, 4, 0))));
    }

    #[test]
    fn the_zero_register_is_a_0_where_a_step_reads_it_and_holds_the_seed() {
        // The offset 2 * 0 of the number 0 read from memory, then `add x8, x8, xzr`: ldr w9, [x0] (0); lsl w8, w9, #1; add x8, x8, xzr; adrp x6;
        // add x6, x6, #16; ldrb w0, [x6, x8]. Both operands are the seed's 0 (the encoding's register 31 is the zero register, not the stack
        // pointer), so the number 0 is in doubt, and the `lsl` that made the offset is not the number.
        let z = win(&[
            (0xb9400009u32, &[(0, 0x9000)][..]), (0x531f7928, &[(9, 0)]), (0x8b1f0108, &[(8, 0)]), (0x90000026, &[(8, 0)]), (0x910040c6, &[(6, 0x4000)]),
            (0x386868c0, &[(6, 0x4010)]), (NOP, &[(0, 0x30)]),
        ]);
        let t = trace_back(&z, 5, &address_seed(&z[5]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&z, &t, &num(0), None), None);
    }

    #[test]
    fn the_zero_register_is_read_as_the_zero_register_in_every_slot_of_a_step_that_holds_the_seed() {
        // As above, with a 0 beside the one the number could be read from: ldr x9, [x4] (0); ldr x10, [x5] (0); add x8, x9, x10, lsl #1; add x8, x8,
        // xzr; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8]. The xzr and the x8 both hold the seed's 0, so the number 0 is in doubt, and the 0 read
        // from memory at the first add, which would be named if the walk went on behind x8, is not.
        let z2 = win(&[
            (0xf9400089u32, &[(4, 0x9000), (5, 0xa000)][..]), (0xf94000aa, &[(9, 0)]), (0x8b0a0528, &[(10, 0)]), (0x8b1f0108, &[(8, 0)]), (0x90000026, &[(8, 0)]),
            (0x910040c6, &[(6, 0x4000)]), (0x386868c0, &[(6, 0x4010)]), (NOP, &[(0, 0x30)]),
        ]);
        let t = trace_back(&z2, 6, &address_seed(&z2[6]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&z2, &t, &num(0), None), None);
        // A seed of 0 made by an `and` with the zero register is not from any operand that is not 0: ldr x9, [x4] (5); and x8, x9, xzr; adrp x6;
        // add x6, x6, #16; ldrb w0, [x6, x8]
        let and = win(&[
            (0xf9400089u32, &[(4, 0x9000)][..]), (0x8a1f0128, &[(9, 5)]), (0x90000026, &[(8, 0)]), (0x910040c6, &[(6, 0x4000)]), (0x386868c0, &[(6, 0x4010)]),
            (NOP, &[(0, 0x30)]),
        ]);
        let t = trace_back(&and, 4, &address_seed(&and[4]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&and, &t, &num(0), None), None);
        // and what was found beside it, a 0 read from memory at the add that took it on, does not stand: ldr x11, [x4] (5); ldr x10, [x5] (0);
        // and x9, x11, xzr; add x8, x9, x10, lsl #1; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8]
        let beside = win(&[
            (0xf940008bu32, &[(4, 0x9000), (5, 0xa000)][..]), (0xf94000aa, &[(11, 5)]), (0x8a1f0169, &[(10, 0)]), (0x8b0a0528, &[(9, 0)]), (0x90000026, &[(8, 0)]),
            (0x910040c6, &[(6, 0x4000)]), (0x386868c0, &[(6, 0x4010)]), (NOP, &[(0, 0x30)]),
        ]);
        let t = trace_back(&beside, 6, &address_seed(&beside[6]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&beside, &t, &num(0), None), None);
    }

    /// The -O2 loop of a decimal formatter that or-s a loaded word into each digit, `*--p = (d | word) | 0x30`, for the number `n` and as far as the
    /// `digits`th character it writes. The number is made by `movz w0` (step 0) or read by `ldr w0, [x1]` from 0x9000, and the word is read from
    /// 0x4040. The `orr` that makes the character writes w0 here, where the compiler's wrote the register it then stored, so the window ends at a
    /// nop that reads it.
    fn or_loop(n: u64, word: u64, mem: bool, digits: usize) -> Vec<Step> { or_loop_with(n, word, mem, digits, 0, false) }

    /// `or_loop`, with `hops` steps that pass each digit on (`add w13, w13, #0`) and, for `swapped`, the divisor the first factor of the `msub`.
    fn or_loop_with(n: u64, word: u64, mem: bool, digits: usize, hops: usize, swapped: bool) -> Vec<Step> {
        let mut spec: Vec<(u32, Vec<(u8, u64)>)> = vec![
            if mem { (0xb940_0020, vec![(1, 0x9000)]) } else { (mov(0, n as u32), vec![]) },
            (0xaa00_03e8, vec![(0, n)]),               // mov x8, x0
            (0x5299_99a9, vec![(8, n)]),               // mov w9, #0xcccd
            (0x72b9_9989, vec![(9, 0xcccd)]),          // movk w9, #0xcccc, lsl #16
            (0x5280_014a, vec![(9, 0xcccc_cccd)]),     // mov w10, #10
            (0x9000_000b, vec![(10, 10)]),             // adrp x11, 0x4000
            (0x9101_016b, vec![(11, 0x4000)]),         // add x11, x11, #0x40: the address of the word
        ];
        let mut v = n;
        for k in 0..digits {
            let (product, q) = (v * 0xcccc_cccd, (v * 0xcccc_cccd) >> 35);
            let d = v - q * 10;
            spec.push((0x9ba9_7d0c, vec![(8, v), (11, 0x4040)])); // umull x12, w8, w9
            spec.push((0xd363_fd8c, vec![(12, product)]));         // lsr x12, x12, #35
            spec.push((if swapped { 0x1b0c_a14d } else { 0x1b0a_a18d }, vec![(12, q)])); // msub w13, w12, w10, w8
            spec.extend((0..hops).map(|_| (0x1100_01ad, vec![(13, d)])));                 // add w13, w13, #0
            spec.push((0xb940_016e, vec![(13, d)]));               // ldr w14, [x11]
            spec.push((0x2a0d_01cd, vec![(14, word)]));            // orr w13, w14, w13
            spec.push((0x321c_05a0, vec![(13, word | d)]));        // orr w0, w13, #0x30
            if k + 1 < digits {
                spec.push((0x7100_251f, vec![(0, word | d | 0x30)])); // cmp w8, #9
                spec.push((0xaa0c_03e8, vec![]));                     // mov x8, x12
                v = q;
            } else {
                spec.push((NOP, vec![(0, word | d | 0x30)]));
            }
        }
        win(&spec.iter().map(|(word, set)| (*word, set.as_slice())).collect::<Vec<_>>())
    }

    /// A window written as the code runs: `then` takes a word and the registers it writes, and the entry of the next word lists them.
    struct Seq { spec: Vec<(u32, Vec<(u8, u64)>)>, wrote: Vec<(u8, u64)> }

    impl Seq {
        fn new(start: &[(u8, u64)]) -> Seq { Seq { spec: Vec::new(), wrote: start.to_vec() } }

        fn then(mut self, word: u32, wrote: &[(u8, u64)]) -> Seq {
            let before = std::mem::replace(&mut self.wrote, wrote.to_vec());
            self.spec.push((word, before));
            self
        }

        /// The window, ended by a nop that reads what the last word wrote.
        fn end(self) -> Vec<Step> {
            let w = self.then(NOP, &[]);
            win(&w.spec.iter().map(|(word, set)| (*word, set.as_slice())).collect::<Vec<_>>())
        }
    }

    /// The walk's own answer for the same window and text, without the second run.
    fn plain_text(w: &[Step], text: u8, n: u64) -> Option<Held> {
        let t = trace_back(w, w.len() - 1, &[Live { reg: X(0), lo: 0, hi: 1 }]);
        held_by(w, &t, &num(n as i64), Some(text), false)
    }

    /// The leading digit of the two-digit number `n`, which is its quotient by ten, `(q | 0x20) | 0x30` with the loaded word 0x20, the quotient made
    /// the way `form` says: `umull` (a word times the reciprocal, then a shift; `umull_swapped` with the operands the other way, `umull_wide` of a
    /// number read as a double word that has something above its word), `smull`, `umulh`, `smulh` (the double word forms), `udiv`, `sdiv`, or `umaddl`
    /// (a product with something added, which is no division). The number is made by a `movz`, or read from 0x9000.
    fn leading_digit(form: &str, n: u64, mem: bool) -> Vec<Step> {
        let q = n / 10;
        quotient(form, n, mem).then(0x9000_000b, &[(11, 0x4000)]).then(0x9101_016b, &[(11, 0x4040)]).then(0xb940_016e, &[(14, 0x20)])
            .then(0x2a0c_01cd, &[(13, 0x20 | q)]).then(0x321c_05a0, &[(0, 0x20 | q | 0x30)]).end()
    }

    /// The window up to the quotient of `n` by ten in w12, made the way `leading_digit` says.
    fn quotient(form: &str, n: u64, mem: bool) -> Seq {
        let (q, m32, m64, wide) = (n / 10, 0xcccc_cccdu64, 0xcccc_cccc_cccc_cccdu64, n | 1 << 32);
        let origin = match (form, mem) {
            ("umull_wide", _) => Seq::new(&[(1, 0x9000)]).then(0xf940_0020, &[(0, wide)]).then(0xaa00_03e8, &[(8, wide)]),
            (_, true) => Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, n)]).then(0xaa00_03e8, &[(8, n)]),
            (_, false) => Seq::new(&[]).then(mov(0, n as u32), &[(0, n)]).then(0xaa00_03e8, &[(8, n)]),
        };
        let s = origin.then(0x5280_014a, &[(10, 10)]);
        let s = if form == "umaddl" { s.then(mov(13, 0), &[(13, 0)]) } else { s };
        let s = match form {
            "umull" | "umull_swapped" | "umull_wide" | "umaddl" => {
                let word = match form { "umull_swapped" => 0x9ba8_7d2c, "umaddl" => 0x9ba9_350c, _ => 0x9ba9_7d0c };
                s.then(0x5299_99a9, &[(9, 0xcccd)]).then(0x72b9_9989, &[(9, m32)]).then(word, &[(12, n * m32)]).then(0xd363_fd8c, &[(12, q)])
            }
            "smull" => s.then(0x528c_cce9, &[(9, 0x6667)]).then(0x72ac_ccc9, &[(9, 0x6666_6667)]).then(0x9b29_7d0c, &[(12, n * 0x6666_6667)]).then(0x9362_fd8c, &[(12, q)]),
            "umulh" => s
                .then(0xd299_99a9, &[(9, 0xcccd)]).then(0xf2b9_9989, &[(9, 0xcccc_cccd)]).then(0xf2d9_9989, &[(9, 0xcccc_cccc_cccd)]).then(0xf2f9_9989, &[(9, m64)])
                .then(0x9bc9_7d0c, &[(12, ((u128::from(n) * u128::from(m64)) >> 64) as u64)]).then(0xd343_fd8c, &[(12, q)]),
            "smulh" => s
                .then(0xd28c_cce9, &[(9, 0x6667)]).then(0xf2ac_ccc9, &[(9, 0x6666_6667)]).then(0xf2cc_ccc9, &[(9, 0x6666_6666_6667)]).then(0xf2ec_ccc9, &[(9, 0x6666_6666_6666_6667)])
                .then(0x9b49_7d0c, &[(12, ((u128::from(n) * 0x6666_6666_6666_6667) >> 64) as u64)]).then(0x9342_fd8c, &[(12, q)]),
            "udiv" => s.then(0x1aca_090c, &[(12, q)]),
            "sdiv" => s.then(0x1aca_0d0c, &[(12, q)]),
            _ => unreachable!("{form}"),
        };
        s
    }

    /// `held` for the byte of text `text` that the nop at the end of `w` reads in w0.
    fn held_text(w: &[Step], text: u8, n: u64) -> Option<Held> {
        let t = trace_back(w, w.len() - 1, &[Live { reg: X(0), lo: 0, hi: 1 }]);
        held(w, &t, &num(n as i64), Some(text))
    }

    #[test]
    fn a_digit_or_ed_with_data_that_equals_the_number_is_not_known() {
        // `(d | word) | 0x30` with the word loaded. In the number 32 the word is 0x20, the number itself, and where the digit's own side is made of
        // constants the walk passed over it and named the load of the word (for a read number, it named the load of the number and of the word,
        // which are two). In the number 35 the tens digit 3 or-ed with 0x20 is 35, the number by the bits of the two and no more the number
        // than the digit is, and the walk named the `orr`. The number was divided into the digit, and is a place the walk can name there: but
        // the plain walk names another, so neither is known.
        let cases = [("the units digit of 32", 32, 1, 0x32), ("the tens digit of 32", 32, 2, 0x33), ("the tens digit of 35", 35, 2, 0x33)];
        let (mut got, mut want) = (Vec::new(), Vec::new());
        for (name, n, digits, text) in cases {
            for mem in [false, true] {
                got.push((name, mem, held_text(&or_loop(n, 0x20, mem, digits), text, n)));
                want.push((name, mem, None));
            }
        }
        assert_eq!(got, want);
        // the walk's own answers, which are what the second run takes away: the load of the word and the `orr`, and for a number that was read, the
        // two places of 32 and a `orr` that is the number by chance in 35
        let plain: Vec<_> = [(32, 1, 0x32), (32, 2, 0x33), (35, 2, 0x33)].into_iter().flat_map(|(n, d, t)| [false, true].map(|mem| plain_text(&or_loop(n, 0x20, mem, d), t, n))).collect();
        assert_eq!(plain.iter().map(|p| matches!(p, Some(Held::Input(i)) if i.addr == 0x4040)).collect::<Vec<_>>(), [true, false, true, false, false, false]);
        assert_eq!(plain[4..], [Some(Held::Step(19)), Some(Held::Step(19))]);
    }

    #[test]
    fn a_digit_or_ed_with_a_loaded_0_is_not_known() {
        // `(d | 0) | 0x30` for the number 5, where the digit is the number and the step that or-s the 0 returns it: the `orr` is a place the plain
        // walk names, and the load or the constant is where the digit was divided from the number.
        let got: Vec<_> = [false, true].map(|mem| held_text(&or_loop(5, 0, mem, 1), 0x35, 5)).into();
        assert_eq!(got, [None, None]);
    }

    #[test]
    fn a_number_made_by_a_division_is_where_it_was_made_and_not_the_dividend_that_equals_it() {
        // `utoa(b / 4096 + (b % 4096 != 0))` with b = 1, the number 1 made by the `cinc` that adds the comparison's answer to the quotient, and the
        // dividend, the load of b, also 1: ldr w8, [x9]; mov w10, #4096; tst w8, #0xfff; <quotient>; cinc w0, w11, ne; add w0, w0, #0x30. The quotient
        // is a shift (the compiler's, for a constant) or a `udiv` (the divisor in a register): the number was made by the `cinc` either way.
        let shift = win(&[
            (0x9000_0009u32, &[][..]), (0x9101_0129, &[(9, 0x4000)]), (0xb940_0128, &[(9, 0x4040)]), (0x5282_000a, &[(8, 1)]), (0x7200_2d1f, &[(10, 0x1000)]),
            (0x530c_7d0b, &[]), (0x1a8b_0560, &[(11, 0)]), (0x1100_c000, &[(0, 1)]), (NOP, &[(0, 0x31)]),
        ]);
        let divide = win(&[
            (0x9000_0009u32, &[][..]), (0x9101_0129, &[(9, 0x4000)]), (0xb940_0128, &[(9, 0x4040)]), (0x5282_000a, &[(8, 1)]), (0x7200_2d1f, &[(10, 0x1000)]),
            (0x1aca_090b, &[]), (0x1a8b_0560, &[(11, 0)]), (0x1100_c000, &[(0, 1)]), (NOP, &[(0, 0x31)]),
        ]);
        assert_eq!([held_text(&shift, 0x31, 1), held_text(&divide, 0x31, 1)], [Some(Held::Step(6)), Some(Held::Step(6))]);
    }

    #[test]
    fn a_number_made_by_a_division_by_ten_is_not_known_when_the_dividend_equals_it() {
        // `utoa(b / 10 + (b % 10 != 0))` with b = 1 and the text made from the number with no division of its own (the tail of a formatter for
        // one digit): ldr w8, [x9]; mov w10, #10; udiv w11, w8, w10; msub w12, w11, w10, w8; cmp w12, #0; cinc w0, w11, ne; add w0, w0, #0x30.
        // The number is the `cinc`, a page count, and the plain walk names it. The rule that the number is behind a digit names the load of b, which
        // is 1 as well, and nothing in the code tells a division by ten that makes a number from one that makes a digit of it: the places differ,
        // so the number is not known.
        let by_ten = win(&[
            (0x9000_0009u32, &[][..]), (0x9101_0129, &[(9, 0x4000)]), (0xb940_0128, &[(9, 0x4040)]), (0x5280_014a, &[(8, 1)]), (0x1aca_090b, &[(10, 10)]),
            (0x1b0a_a16c, &[(11, 0)]), (0x7100_019f, &[(12, 1)]), (0x1a8b_0560, &[]), (0x1100_c000, &[(0, 1)]), (NOP, &[(0, 0x31)]),
        ]);
        assert_eq!(held_text(&by_ten, 0x31, 1), None);
    }

    #[test]
    fn a_decimal_divisor_is_a_power_of_ten_and_its_reciprocal_is_a_power_of_two_and_a_little_more() {
        let bases = [0u64, 1, 2, 9, 10, 11, 20, 100, 1000, 4096, 4000, 10_000_000_000_000_000_000];
        assert_eq!(bases.map(is_decimal_base), [false, false, false, false, true, false, false, true, true, false, false, true]);
        // the multipliers the compiler makes of /10, /100, /1000, /10000 (32 and 64 bit, signed and not), and of /4096 and /4000, and 2 and 5
        let m = [0xcccc_cccdu64, 0x51eb_851f, 0x1062_4dd3, 0xd1b7_1759, 0x6666_6667, 0xcccc_cccc_cccc_cccd, 0x28f5_c28f_5c28_f5c3, 0x1_0000_0000, 0x3e8_0000, 2, 5];
        assert_eq!(m.map(is_decimal_reciprocal), [true, true, true, true, true, true, true, false, false, false, false]);
        // a multiplier under 2^28 that has a power of two and a little more in its product with ten, one over it with twelve more than the power of two,
        // and the reciprocal of 10^19
        let m = [1_677_722u64, 0xcccc_ccce];
        assert_eq!(m.map(is_decimal_reciprocal), [false, false]);
        assert!(is_decimal_reciprocal((1u128 << 92).div_ceil(10u128.pow(19)) as u64));
    }

    #[test]
    fn a_quotient_that_is_a_digit_has_the_number_behind_it_by_every_division_a_compiler_makes() {
        // The leading digit of 35 is its quotient by ten, 3, and `3 | 0x20` is 35: the `orr` is the walk's own answer, the number is where the quotient
        // was divided from it, and the answers differ. So for each way of dividing by a constant, from a constant and from a load. A product that adds
        // something (`umaddl`) is no division, and the walk's answer stands.
        let (mut got, mut want) = (Vec::new(), Vec::new());
        for form in ["umull", "umull_swapped", "smull", "umulh", "smulh", "udiv", "sdiv"] {
            for mem in [false, true] {
                let w = leading_digit(form, 35, mem);
                assert!(plain_text(&w, 0x33, 35).is_some(), "{form} mem {mem}: the walk names a place");
                got.push((form, mem, held_text(&w, 0x33, 35)));
                want.push((form, mem, None));
            }
        }
        assert_eq!(got, want);
        let w = leading_digit("umaddl", 35, false);
        assert!(held_text(&w, 0x33, 35).is_some());
        assert_eq!(held_text(&w, 0x33, 35), plain_text(&w, 0x33, 35));
        // a number read as a double word with something above it, which a product of words does not read
        let w = leading_digit("umull_wide", 35, true);
        assert!(plain_text(&w, 0x33, 35).is_some());
        assert_eq!(held_text(&w, 0x33, 35), None);
    }

    #[test]
    fn the_digit_of_a_number_is_behind_it_whichever_order_the_factors_are_and_up_to_four_steps_on() {
        // `msub w13, w10, w12, w8` is `w8 - w10 * w12` as well, and the digit may be passed on by up to four steps before it is or-ed with data
        let w = or_loop_with(32, 0x20, false, 1, 0, true);
        assert_eq!(held_text(&w, 0x32, 32), None);
        let w = or_loop_with(32, 0x20, false, 1, 4, false);
        assert_eq!(held_text(&w, 0x32, 32), None);
        let w = or_loop_with(32, 0x20, false, 1, 5, false);
        assert!(plain_text(&w, 0x32, 32).is_some());
        assert_eq!(held_text(&w, 0x32, 32), plain_text(&w, 0x32, 32), "five steps on is too far to say a digit was divided, and the walk's answer stands");
    }

    #[test]
    fn a_number_that_is_the_reciprocal_it_is_divided_by_is_where_the_walk_finds_it() {
        // The tens digit of 3435973837, which is 0xcccccccd, the multiplier of a division by ten: ldr w0, [x1]; mov x8, x0; movz w9, #0xcccd; movk w9, #0xcccc,
        // lsl #16; mov w10, #10; then twice umull x12, w8, w9; lsr x12, x12, #35, with mov x8, x12 between; msub w13, w12, w10, w8; orr w0, w13, #0x30. By the
        // rule of the second run both factors of the first `umull` are reciprocals, and so two places; the walk's own rule passes the constant over
        // beside a number that was read, and its answer stands.
        let (n, m) = (0xcccc_cccdu64, 0xcccc_cccdu64);
        let (q, qq) = (n / 10, n / 100);
        let w = Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, n)]).then(0xaa00_03e8, &[(8, n)]).then(0x5299_99a9, &[(9, 0xcccd)]).then(0x72b9_9989, &[(9, m)])
            .then(0x5280_014a, &[(10, 10)]).then(0x9ba9_7d0c, &[(12, n * m)]).then(0xd363_fd8c, &[(12, q)]).then(0xaa0c_03e8, &[(8, q)])
            .then(0x9ba9_7d0c, &[(12, q * m)]).then(0xd363_fd8c, &[(12, qq)]).then(0x1b0a_a18d, &[(13, q - 10 * qq)]).then(0x321c_05a0, &[(0, 0x33)]).end();
        assert_eq!(held_text(&w, 0x33, n), Some(Held::Input(input(0x9000, 4, 0))));
    }

    #[test]
    fn a_number_made_by_a_division_by_a_number_that_is_not_a_power_of_ten_is_no_digit_of_it() {
        // `(t % 60) | 0x20` of t = 35 is 35, a count of minutes: mov w8, #35; mov w10, #60; udiv w12, w8, w10; msub w13, w12, w10, w8; adrp x11; add x11, x11,
        // #0x40; ldr w14, [x11] (0x20); orr w13, w14, w13; orr w0, w13, #0x30. The `orr` is where it was made, and no division by sixty says otherwise.
        let w = Seq::new(&[]).then(mov(8, 35), &[(8, 35)]).then(0x5280_078a, &[(10, 60)]).then(0x1aca_090c, &[(12, 0)]).then(0x1b0a_a18d, &[(13, 35)])
            .then(0x9000_000b, &[(11, 0x4000)]).then(0x9101_016b, &[(11, 0x4040)]).then(0xb940_016e, &[(14, 0x20)]).then(0x2a0d_01cd, &[(13, 35)])
            .then(0x321c_05a0, &[(0, 0x33)]).end();
        assert_eq!(held_text(&w, 0x33, 35), Some(Held::Step(7)));
        // `b / 3 + (b % 3 != 0)` of b = 1: the quotient by the reciprocal 0xaaaaaaab is no division by ten, and the number is the `cinc`
        let w = Seq::new(&[]).then(0x9000_000f, &[(15, 0x4000)]).then(0x9101_01ef, &[(15, 0x4040)]).then(0xb940_01e8, &[(8, 1)]).then(0x5295_5569, &[(9, 0xaaab)])
            .then(0x72b5_5549, &[(9, 0xaaaa_aaab)]).then(0x9ba9_7d0c, &[(12, 0xaaaa_aaab)]).then(0xd361_fd8c, &[(12, 0)]).then(0x5280_006a, &[(10, 3)])
            .then(0x1b0a_a18d, &[(13, 1)]).then(0x7100_01bf, &[]).then(0x1a8c_0580, &[(0, 1)]).then(0x1100_c000, &[(0, 0x31)]).end();
        assert_eq!(held_text(&w, 0x31, 1), Some(Held::Step(10)));
    }

    #[test]
    fn a_page_count_by_ten_that_goes_on_to_a_formatter_is_where_it_was_made() {
        // `b / 10 + (b % 10 != 0)` of b = 1, then a formatter that divides by ten itself for the digit: the rule that the number is behind the digit
        // asks where the number the formatter divides was made, and it is the `cinc`, which is also what the walk says. Only a one-digit tail with no
        // division of its own leaves the rule naming the load of b (a_number_made_by_a_division_by_ten_…).
        let w = Seq::new(&[]).then(0x9000_000f, &[(15, 0x4000)]).then(0x9102_01ef, &[(15, 0x4080)]).then(0xb940_01e1, &[(1, 1)]).then(mov(2, 10), &[(2, 10)])
            .then(0x1ac2_0823, &[(3, 0)]).then(0x1b02_8464, &[(4, 1)]).then(0x7100_009f, &[]).then(0x1a83_0460, &[(0, 1)]).then(0xaa00_03e8, &[(8, 1)])
            .then(0x5299_99a9, &[(9, 0xcccd)]).then(0x72b9_9989, &[(9, 0xcccc_cccd)]).then(0x5280_014a, &[(10, 10)]).then(0x9ba9_7d0c, &[(12, 0xcccc_cccd)])
            .then(0xd363_fd8c, &[(12, 0)]).then(0x1b0a_a18d, &[(13, 1)]).then(0x1100_c1a0, &[(0, 0x31)]).end();
        assert_eq!(held_text(&w, 0x31, 1), Some(Held::Step(7)));
    }

    #[test]
    fn the_unoptimised_digit_is_a_subtraction_of_a_multiple_of_a_quotient_of_that_number_and_no_other() {
        // n - n / 10 * 10 or-ed with a loaded word is a digit of n: mov w8, #32; mov w9, #10; adrp x11; add x11, x11, #0x40; udiv w10, w8, w9; mul w10, w10,
        // w9; mov w12, #5; <the subtraction> w8, w8, w10; ldr w10, [x11] (0x20); orr w8, w8, w10; orr w0, w8, #0x30
        let digit = |sub: u32| {
            Seq::new(&[]).then(0x5280_0408, &[(8, 32)]).then(0x5280_0149, &[(9, 10)]).then(0x9000_000b, &[(11, 0x4000)]).then(0x9101_016b, &[(11, 0x4040)])
                .then(0x1ac9_090a, &[(10, 3)]).then(0x1b09_7d4a, &[(10, 30)]).then(0x5280_00ac, &[(12, 5)]).then(sub, &[(8, 2)]).then(0xb940_016a, &[(10, 0x20)])
                .then(0x2a0a_0108, &[(8, 0x22)]).then(0x321c_0500, &[(0, 0x32)]).end()
        };
        assert_eq!(held_text(&digit(0x6b0a_0108), 0x32, 32), None);
        // a subtraction of an extended register is no such thing, and the walk's answer stands
        let w = digit(0x4b2a_4108);
        assert!(plain_text(&w, 0x32, 32).is_some());
        assert_eq!(held_text(&w, 0x32, 32), plain_text(&w, 0x32, 32));
        // a tenth taken from the number is no digit of it: 35 - 35 / 10 or-ed with a loaded 3 is 35: mov w8, #35; mov w9, #10; adrp x11; add x11, x11,
        // #0x40; udiv w10, w8, w9; sub w8, w8, w10; ldr w10, [x11] (3); orr w8, w8, w10; orr w0, w8, #0x30
        let w = Seq::new(&[]).then(mov(8, 35), &[(8, 35)]).then(0x5280_0149, &[(9, 10)]).then(0x9000_000b, &[(11, 0x4000)]).then(0x9101_016b, &[(11, 0x4040)])
            .then(0x1ac9_090a, &[(10, 3)]).then(0x4b0a_0108, &[(8, 32)]).then(0xb940_016a, &[(10, 3)]).then(0x2a0a_0108, &[(8, 35)]).then(0x321c_0500, &[(0, 0x33)]).end();
        assert_eq!(held_text(&w, 0x33, 35), Some(Held::Step(7)));
        // nor is a number less something no rule follows: 35 - (10 ^ 9) or-ed with a loaded 3 is 35: mov w8, #35; mov w9, #10; mov w12, #9; adrp x11; add x11,
        // x11, #0x40; eor w10, w9, w12; sub w8, w8, w10; ldr w10, [x11] (3); orr w8, w8, w10; orr w0, w8, #0x30
        let w = Seq::new(&[]).then(mov(8, 35), &[(8, 35)]).then(0x5280_0149, &[(9, 10)]).then(mov(12, 9), &[(12, 9)]).then(0x9000_000b, &[(11, 0x4000)])
            .then(0x9101_016b, &[(11, 0x4040)]).then(0x4a0c_012a, &[(10, 3)]).then(0x4b0a_0108, &[(8, 32)]).then(0xb940_016a, &[(10, 3)])
            .then(0x2a0a_0108, &[(8, 35)]).then(0x321c_0500, &[(0, 0x33)]).end();
        assert_eq!(held_text(&w, 0x33, 35), Some(Held::Step(8)));
        // and a multiple of a quotient of another number is none either: 35 - 5 / 10 * 10 or-ed with 0x20 is 35: mov w8, #5; mov w11, #35; mov w9, #10; adrp
        // x15; add x15, x15, #0x40; udiv w10, w8, w9; mul w10, w10, w9; sub w12, w11, w10; ldr w14, [x15]; orr w12, w12, w14; orr w0, w12, #0x30
        let w = Seq::new(&[]).then(mov(8, 5), &[(8, 5)]).then(mov(11, 35), &[(11, 35)]).then(0x5280_0149, &[(9, 10)]).then(0x9000_000f, &[(15, 0x4000)])
            .then(0x9101_01ef, &[(15, 0x4040)]).then(0x1ac9_090a, &[(10, 0)]).then(0x1b09_7d4a, &[(10, 0)]).then(0x4b0a_016c, &[(12, 35)])
            .then(0xb940_01ee, &[(14, 0x20)]).then(0x2a0e_018c, &[(12, 35)]).then(0x321c_0580, &[(0, 0x33)]).end();
        assert_eq!(held_text(&w, 0x33, 35), Some(Held::Step(9)));
    }

    // Behind a table the seed is an index or a byte offset. Where that equals the number, it may be the very register the number was in, and what is
    // behind it is what the number was made from.

    /// The start of a window that makes the number `n` as `x - 1 + (y != 0)`, x (which equals n) read from 0x9000 and y (1) from 0x9008, the way clang
    /// and rustc compile it: ldr w8, [x19]; ldr w9, [x19, #8]; cmp w9, #0; cinc w8, w8, ne; sub w0, w8, #1. The number is made by step 4.
    fn less_one_plus_flag(n: u64) -> Seq {
        Seq::new(&[(19, 0x9000)]).then(0xb940_0268, &[(8, n)]).then(0xb940_0a69, &[(9, 1)]).then(0x7100_013f, &[]).then(0x1a88_0508, &[(8, n + 1)])
            .then(0x5100_0500, &[(0, n)])
    }

    /// `held` for the entry of a table that the last word of `s`, a load, reads.
    fn held_entry(s: Seq, n: i64) -> Option<Held> {
        let w = s.end();
        let load = w.len() - 2;
        let t = trace_back(&w, load, &address_seed(&w[load]));
        assert_eq!(t.end, End::Done);
        held(&w, &t, &num(n), None)
    }

    #[test]
    fn the_number_0_behind_a_byte_offset_of_0_is_not_a_0_it_was_made_from() {
        // The offset 2 * 0 is the number 0 too, and so is the x that `x - 1 + 1` was made from. Rust's `Display` at opt-level 3: str w0, [sp, #4];
        // ldr w9, [sp, #4]; adrp x8; add x8, x8, #16; mov x11, x9; ubfiz w9, w11, #1, #4; add x8, x8, x9; ldrb w8, [x8, #1].
        let display = less_one_plus_flag(0).then(0xb900_07e0, &[]).then(0xb940_07e9, &[(9, 0)]).then(0x9000_0008, &[(8, 0x4000)]).then(0x9100_4108, &[(8, 0x4010)])
            .then(0xaa09_03eb, &[(11, 0)]).then(0x531f_0d69, &[(9, 0)]).then(0x8b09_0108, &[(8, 0x4010)]).then(0x3940_0508, &[(8, 0x30)]);
        assert_eq!(held_entry(display, 0), None);
        // `remaining = (start + len) - pos` with a start of 0: ldr w1, [x4] (0); ldr w2, [x5] (9); ldr w3, [x6] (9); add w8, w1, w2; sub w9, w8, w3 (0);
        // lsl w9, w9, #1; adrp x8; add x8, x8, #16; ldrb w0, [x8, x9]. The subtraction made the 0, and the start is another.
        let remaining = Seq::new(&[(4, 0x9000), (5, 0xa000), (6, 0xb000)]).then(0xb940_0081, &[(1, 0)]).then(0xb940_00a2, &[(2, 9)]).then(0xb940_00c3, &[(3, 9)])
            .then(0x0b02_0028, &[(8, 9)]).then(0x4b03_0109, &[(9, 0)]).then(0x531f_7929, &[(9, 0)]).then(0x9000_0008, &[(8, 0x4000)]).then(0x9100_4108, &[(8, 0x4010)])
            .then(0x3869_6900, &[(0, 0x30)]);
        assert_eq!(held_entry(remaining, 0), None);
    }

    #[test]
    fn the_number_0_behind_a_pair_read_at_r_plus_r_is_not_a_0_it_was_made_from() {
        // `LUT[r + r]` with r = n % 100, by the reciprocal: movz w9, #0x851f; movk w9, #0x51eb, lsl #16; mov w10, #100; adrp x11; add x11, x11, #16;
        // umull x12, w0, w9; lsr x13, x12, #37; msub w12, w13, w10, w0; <r + r>; ldrb w12, [x11, x12]. clang makes `ubfiz x12, x12, #1, #32` of the sum;
        // `add w12, w12, w12` is the sum itself.
        for twice in [0xd37f_7d8c, 0x0b0c_018c] {
            let pair = less_one_plus_flag(0).then(0x5290_a3e9, &[(9, 0x851f)]).then(0x72aa_3d69, &[(9, 0x51eb_851f)]).then(0x5280_0c8a, &[(10, 100)])
                .then(0x9000_000b, &[(11, 0x4000)]).then(0x9100_416b, &[(11, 0x4010)]).then(0x9ba9_7c0c, &[(12, 0)]).then(0xd365_fd8d, &[(13, 0)])
                .then(0x1b0a_81ac, &[(12, 0)]).then(twice, &[(12, 0)]).then(0x386c_696c, &[(12, 0x30)]);
            assert_eq!(held_entry(pair, 0), None, "{twice:08x}");
        }
    }

    #[test]
    fn a_digit_read_from_a_table_with_an_entry_per_digit_does_not_say_where_a_number_of_one_digit_was() {
        // `"0123456789"[n % 10]` as clang -O2 compiles it: mov x8, x0; movz w9, #0xcccd; movk w9, #0xcccc, lsl #16; mov w10, #10; adrp x11;
        // add x11, x11, #16; umull x12, w8, w9; lsr x12, x12, #35; msub w13, w12, w10, w8; ldrb w13, [x11, w13, uxtw]. Below ten the index is the
        // number, and the register was handed the number by the `msub`: the 5 that x holds is not where it was made. Of a larger number it is a
        // digit, and the number is behind it.
        let digit = |n: u64| {
            let (product, q) = (n * 0xcccc_cccd, n / 10);
            less_one_plus_flag(n).then(0xaa00_03e8, &[(8, n)]).then(0x5299_99a9, &[(9, 0xcccd)]).then(0x72b9_9989, &[(9, 0xcccc_cccd)]).then(0x5280_014a, &[(10, 10)])
                .then(0x9000_000b, &[(11, 0x4000)]).then(0x9100_416b, &[(11, 0x4010)]).then(0x9ba9_7d0c, &[(12, product)]).then(0xd363_fd8c, &[(12, q)])
                .then(0x1b0a_a18d, &[(13, n - 10 * q)]).then(0x386d_496d, &[(13, 0x30 + n - 10 * q)])
        };
        assert_eq!(held_entry(digit(5), 5), None);
        assert_eq!(held_entry(digit(57), 57), Some(Held::Step(4)));
        assert_eq!(held_entry(digit(50), 50), Some(Held::Step(4)));
    }

    #[test]
    fn an_index_added_to_a_tables_address_is_the_number_when_it_equals_it() {
        // The entry of a table of pairs, scaled where it is added to the table's address, as rustc has it at opt-level 3: adrp x12; add x12, x12, #16;
        // mov w13, w0; add x13, x12, w13, uxtw #1; ldrb w15, [x13, #1]. The entry 57 is the number 57, and the x beside it is not where it was made.
        let pair = |n: u64| {
            less_one_plus_flag(n).then(0x9000_000c, &[(12, 0x4000)]).then(0x9100_418c, &[(12, 0x4010)]).then(0x2a00_03ed, &[(13, n)])
                .then(0x8b2d_458d, &[(13, 0x4010 + 2 * n)]).then(0x3940_05af, &[(15, 0x37)])
        };
        assert_eq!(held_entry(pair(57), 57), None);
        // The entry is what the add reads of the register, and the register may hold more: `LUT[2 * (uint32_t)v]` with v = x + (1 << 32) and x = 57:
        // ldr w1, [x4]; mov x2, #1 << 32; add x0, x1, x2; adrp x12; add x12, x12, #16; add x13, x12, w0, uxtw #1; ldrb w15, [x13, #1]
        let low_word = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 57)]).then(0xd2c0_0022, &[(2, 1 << 32)]).then(0x8b02_0020, &[(0, 1 << 32 | 57)])
            .then(0x9000_000c, &[(12, 0x4000)]).then(0x9100_418c, &[(12, 0x4010)]).then(0x8b20_458d, &[(13, 0x4082)]).then(0x3940_05af, &[(15, 0x37)]);
        assert_eq!(held_entry(low_word, 57), None);
        // An index scaled by the load itself is an operand like any other, looked at and not passed over: ldrh w15, [x12, x13, lsl #1]
        let scaled = less_one_plus_flag(57).then(0x9000_000c, &[(12, 0x4000)]).then(0x9100_418c, &[(12, 0x4010)]).then(0x2a00_03ed, &[(13, 57)])
            .then(0x786d_798f, &[(15, 0x3735)]);
        assert_eq!(held_entry(scaled, 57), Some(Held::Step(4)));
    }

    #[test]
    fn an_index_that_equals_the_number_is_a_doubt_whatever_the_rest_of_the_address_finds() {
        // `rows[x][n]` with n = x - 1 + (y != 0): the row leads to the x that equals the number, and the index is the number made from it, so the x is not
        // where it was made. ldr w4, [x19] beside the rest; adrp x6; add x6, x6, #16; lsl x5, x4, #6; add x6, x6, x5; then ldrb w15, [x6, w0, uxtw], or
        // add x13, x6, w0, uxtw; ldrb w15, [x13].
        let row = || less_one_plus_flag(57).then(0xb940_0264, &[(4, 57)]).then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)])
            .then(0xd37a_e485, &[(5, 57 << 6)]).then(0x8b05_00c6, &[(6, 0x4010 + (57 << 6))]);
        let loaded = row().then(0x3860_48cf, &[(15, 0x37)]);
        let added = row().then(0x8b20_40cd, &[(13, 0x4010 + (57 << 6) + 57)]).then(0x3940_01af, &[(15, 0x37)]);
        assert_eq!([held_entry(loaded, 57), held_entry(added, 57)], [None, None]);
    }

    #[test]
    fn a_negative_index_is_a_negative_number_that_equals_it() {
        // `(T + 9)[n]` with T = "9876543210123456789", a table that goes both ways from its middle, for a number of one digit made as `x - 1 + (y != 0)`:
        // adrp x10; add x10, x10, #16; then add x12, x10, w0, sxtw; ldrb w12, [x12, #9], or ldrb w12, [x10, w0, sxtw]. The index of -7 is -7, a word.
        let word = |v: i32| u64::from(v as u32);
        let table = |n: i32| less_one_plus_flag(word(n)).then(0x9000_000a, &[(10, 0x4000)]).then(0x9100_414a, &[(10, 0x4010)]);
        let added = |n: i32| table(n).then(0x8b20_c14c, &[(12, (0x4010 + i64::from(n)) as u64)]).then(0x3940_258c, &[(12, 0x37)]);
        let loaded = |n: i32| table(n).then(0x3860_c94c, &[(12, 0x37)]);
        assert_eq!([held_entry(added(-7), -7), held_entry(loaded(-7), -7)], [None, None]);
        assert_eq!([held_entry(added(7), 7), held_entry(loaded(7), 7)], [None, None]);
        // A digit of a longer one is an index with the number behind it, `(T + 9)[n - n / 10 * 10]` as clang -O2 compiles it: mov w8, #0x6667; movk w8, #0x6666,
        // lsl #16; mov w9, #-10; smull x11, w0, w8; asr x11, x11, #34; add w11, w11, w11, lsr #31; madd w12, w11, w9, w0; ldrb w12, [x10, w12, sxtw]
        let digit = |n: i32| {
            let (product, q) = (i64::from(n) * 0x6666_6667, n / 10);
            table(n).then(0x528c_cce8, &[(8, 0x6667)]).then(0x72ac_ccc8, &[(8, 0x6666_6667)]).then(0x1280_0129, &[(9, word(-10))])
                .then(0x9b28_7c0b, &[(11, product as u64)]).then(0x9362_fd6b, &[(11, (product >> 34) as u64)]).then(0x0b4b_7d6b, &[(11, word(q))])
                .then(0x1b09_016c, &[(12, word(n - q * 10))]).then(0x386c_c94c, &[(12, 0x37)])
        };
        assert_eq!([held_entry(digit(-57), -57), held_entry(digit(57), 57)], [Some(Held::Step(4)), Some(Held::Step(4))]);
    }

    #[test]
    fn an_index_is_as_wide_as_the_step_that_adds_it_reads_it() {
        // (word, assembly, the register, how much of it the word reads)
        let cases: &[(u32, &str, u8, u64)] = &[
            (0x8b22_0020, "add x0, x1, w2, uxtb", 2, 1),
            (0x8b22_2020, "add x0, x1, w2, uxth", 2, 2),
            (0x8b22_4420, "add x0, x1, w2, uxtw #1", 2, 4),
            (0x8b22_4420, "add x0, x1, w2, uxtw #1: the address", 1, 8),
            (0x8b22_6020, "add x0, x1, x2, uxtx", 2, 8),
            (0x8b22_c020, "add x0, x1, w2, sxtw", 2, 4),
            (0x8b02_0420, "add x0, x1, x2, lsl #1", 2, 8),
            // a word that adds no register has something else in the bits an extension is in
            (0x9b22_2020, "smaddl x0, w1, w2, x8", 2, 8),
        ];
        for &(word, name, reg, want) in cases {
            assert_eq!(index_width(word, reg, 8), want, "{name}");
        }
    }

    #[test]
    fn a_number_that_is_the_distance_between_two_addresses_is_not_a_number_it_was_made_from() {
        // `end - buf` with `end = buf + (x - 1) + 1` and x = 5, both from an address in the code: ldr w1, [x4] (5); sub w1, w1, #1; adrp x2; add x3, x2, x1;
        // add x3, x3, #1; sub x9, x3, x2 (5). The subtraction of the addresses made the 5, and what is behind an address is no number's place.
        let distance = |then: &dyn Fn(Seq) -> Seq| {
            let s = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 5)]).then(0x5100_0421, &[(1, 4)]).then(0x9000_0002, &[(2, 0x4000)]).then(0x8b01_0043, &[(3, 0x4004)])
                .then(0x9100_0463, &[(3, 0x4005)]).then(0xcb02_0069, &[(9, 5)]);
            held_entry(then(s).then(0x9000_0008, &[(8, 0x4000)]).then(0x9100_4108, &[(8, 0x4010)]).then(0x3869_6900, &[(0, 0x35)]), 5)
        };
        // an entry per digit, the index the number itself; and a byte offset of twice the number, lsl x9, x9, #1
        assert_eq!([distance(&|s| s), distance(&|s| s.then(0xd37f_f929, &[(9, 10)]))], [None, None]);
    }

    #[test]
    fn a_byte_offset_with_a_loaded_0_added_to_it_is_not_the_number() {
        // The byte offset 2 * 99 + 1 = 199 of a pair table, and a loaded 0 added to it: ldr w9, [x0] (99); lsl w8, w9, #1; orr w8, w8, #1;
        // ldr w11, [x7] (0); add x8, x8, x11; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8]. The offset is no more the number 199 than a
        // character is, though it equals it.
        let c = [
            (0xb9400009u32, &[(0, 0x9000), (7, 0xb000)][..]), (0x531f7928, &[(9, 99)]), (0x32000108, &[(8, 198)]), (0xb94000eb, &[(8, 199)]),
            (0x8b0b0108, &[(11, 0)]), (0x90000026, &[(8, 199)]), (0x910040c6, &[(6, 0x4000)]), (0x386868c0, &[(6, 0x4010)]), (NOP, &[(0, 0x39)]),
        ];
        let w = win(&c);
        let t = trace_back(&w, 7, &address_seed(&w[7]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(199), None), None);
        // and the number the offset was made from is where it was read
        assert_eq!(held(&w, &t, &num(99), None), Some(Held::Input(input(0x9000, 4, 0))));
    }

    #[test]
    fn an_index_scaled_by_the_size_of_the_access_is_the_entry_number() {
        // ldrh w9, [x0] (57); movz w10, #100; udiv w11, w9, w10 (0); msub w12, w11, w10, w9 (57); adrp x8; add x8, x8, #16;
        // ldrh w0, [x8, x12, lsl #1]: the entry 57 of a table of pairs is the number 57 below 100, and it is where the number was read
        let two = [
            (0x79400009u32, &[(0, 0x9000)][..]), (mov(10, 100), &[(9, 57)]), (0x1aca092b, &[(10, 100)]), (0x1b0aa56c, &[(11, 0)]), (0x90000048, &[(12, 57)]),
            (0x91004108, &[(8, 0x4000)]), (0x786c7900, &[(8, 0x4010)]), (NOP, &[(0, 0x3731)]),
        ];
        let w = win(&two);
        let t = trace_back(&w, 6, &address_seed(&w[6]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(57), None), Some(Held::Input(input(0x9000, 2, 0))));
        assert_eq!(held(&w, &t, &num(114), None), None, "the offset the entry scales to is not the number");
        // Past 100 the entry is the remainder, and the number is what the remainder was taken from: ldrh w9, [x0] (157)
        let three = [
            (0x79400009u32, &[(0, 0x9000)][..]), (mov(10, 100), &[(9, 157)]), (0x1aca092b, &[(10, 100)]), (0x1b0aa56c, &[(11, 1)]), (0x90000048, &[(12, 57)]),
            (0x91004108, &[(8, 0x4000)]), (0x786c7900, &[(8, 0x4010)]), (NOP, &[(0, 0x3731)]),
        ];
        let w = win(&three);
        let t = trace_back(&w, 6, &address_seed(&w[6]));
        assert_eq!(held(&w, &t, &num(157), None), Some(Held::Input(input(0x9000, 2, 0))));
        // The same index added as a byte offset is passed over as it always was: lsl x13, x12, #1; ldrb w0, [x8, x13]
        let bytes = [
            (0x79400009u32, &[(0, 0x9000)][..]), (mov(10, 100), &[(9, 57)]), (0x1aca092b, &[(10, 100)]), (0x1b0aa56c, &[(11, 0)]), (0x90000048, &[(12, 57)]),
            (0x91004108, &[(8, 0x4000)]), (0xd37ff98d, &[(8, 0x4010)]), (0x386d6900, &[(13, 114)]), (NOP, &[(0, 0x31)]),
        ];
        let w = win(&bytes);
        let t = trace_back(&w, 7, &address_seed(&w[7]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(114), None), None, "2 * 57 is a byte offset, and equal to a number by chance");
        assert_eq!(held(&w, &t, &num(57), None), Some(Held::Input(input(0x9000, 2, 0))));
    }

    #[test]
    fn a_base_that_equals_the_number_is_no_entry_number() {
        // movz w4, #57; ldr x6, [x1] (a pointer that happens to be 57); ldrh w0, [x6, x4, lsl #1]: the entry is 57, the base is no entry
        let spec = [(mov(4, 57), &[(1, 0x9000)][..]), (0xf9400026, &[(4, 57)]), (0x786478c0, &[(6, 57)]), (NOP, &[(0, 0x3131)])];
        let w = win(&spec);
        let t = trace_back(&w, 2, &address_seed(&w[2]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(57), None), Some(Held::Constant(constant(0, 57, 4))));
    }

    /// What every test of the bound checks first, before it builds a window as long as the bound: a side costs a debug build 1 to 2 KiB of
    /// stack, a test thread has 2 MiB, and the bound must leave most of it.
    fn the_bound_leaves_a_debug_test_thread_most_of_its_stack() {
        let bound = std::hint::black_box(HELD_DEPTH);
        assert!(bound <= 512, "{bound} sides is more than a 2 MiB stack holds with room to spare");
    }

    /// Two chains of `k` adds, one from 1 and one from 1000, then their sum: the number 7 is the result of step 6 of the first.
    fn two_chains(k: usize) -> Option<Held> {
        let mut spec: Vec<(u32, Vec<(u8, u64)>)> = vec![(mov(10, 1), vec![])];
        spec.extend((1..=k).map(|i| (0x1100_054au32, vec![(10, i as u64)])));
        spec.push((mov(11, 1000), vec![(10, k as u64 + 1)]));
        spec.extend((1..=k).map(|i| (0x1100_056bu32, vec![(11, 999 + i as u64)])));
        spec.push((0x0b0b_0140, vec![(11, 1000 + k as u64)]));
        spec.push((NOP, vec![(0, 2 * k as u64 + 1001)]));
        let spec: Vec<(u32, &[(u8, u64)])> = spec.iter().map(|(w, s)| (*w, s.as_slice())).collect();
        held_in(&spec, 0, None, 7)
    }

    #[test]
    fn the_depth_of_one_side_does_not_count_against_the_next() {
        the_bound_leaves_a_debug_test_thread_most_of_its_stack();
        // Each chain is walked 200 sides deep, which is under the bound alone and over it together.
        assert_eq!(two_chains(200), Some(Held::Step(6)));
    }

    /// A table whose base is `adrp` and `kb` adds of 16, and whose index is the entry 57 made by a shift and an add to an `adrp` address, with
    /// `ki` adds of 16 on top: the number 57 is the constant the entry was shifted from.
    fn table_chain(kb: usize, ki: usize) -> Option<Held> {
        let mut spec: Vec<(u32, Vec<(u8, u64)>)> = vec![
            (mov(4, 57), vec![]), (0x531f7885, vec![(4, 57)]), (0x9000_0029, vec![(5, 114)]), (0x8b05_0129, vec![(9, 0x4000)]),
        ];
        spec.extend((0..ki).map(|i| (0x9100_4129u32, vec![(9, 0x4072 + 16 * i as u64)])));
        spec.push((0x9000_0026, vec![(9, 0x4072 + 16 * ki as u64)]));
        spec.extend((0..kb).map(|i| (0x9100_40c6u32, vec![(6, 0x4000 + 16 * i as u64)])));
        spec.push((0x3869_68c0, vec![(6, 0x4000 + 16 * kb as u64)]));
        spec.push((NOP, vec![(0, 0x31)]));
        let spec: Vec<(u32, &[(u8, u64)])> = spec.iter().map(|(w, s)| (*w, s.as_slice())).collect();
        let w = win(&spec);
        let load = w.len() - 2;
        let t = trace_back(&w, load, &address_seed(&w[load]));
        assert_eq!(t.end, End::Done);
        held(&w, &t, &num(57), None)
    }

    #[test]
    fn a_long_chain_of_address_steps_is_bounded_and_one_does_not_count_against_the_next() {
        the_bound_leaves_a_debug_test_thread_most_of_its_stack();
        assert_eq!(table_chain(0, 0), Some(Held::Constant(constant(0, 57, 4))));
        let entry = Some(Held::Constant(constant(0, 57, 4)));
        // the entry is at the bottom of the index's chain: found while the chain is within the bound, and not known once it is not (the
        // index's own steps and the side behind it are two of the sides the bound counts)
        assert_eq!(table_chain(0, HELD_DEPTH - 2), entry);
        assert_eq!(table_chain(0, HELD_DEPTH - 1), None);
        assert_eq!(table_chain(0, 1000), None);
        // the base chain beside it leads nowhere, but a chain past the bound is a doubt, and the entry beside it is not known either
        assert_eq!(table_chain(HELD_DEPTH, 0), entry);
        assert_eq!(table_chain(HELD_DEPTH + 1, 0), None);
        assert_eq!(table_chain(1000, 0), None);
        // the base chain is walked first, and its depth is not carried over to the entry's
        assert_eq!(table_chain(200, 200), entry);
    }

    /// `movz w0, #1` and `add w0, w0, #1` k times: w0 is k + 1 at the end, the number 7 is the result of step 6.
    fn counted(k: usize) -> Option<Held> {
        let sets: Vec<Vec<(u8, u64)>> = (0..=k + 1).map(|i| if i == 0 { Vec::new() } else { vec![(0, i as u64)] }).collect();
        let mut spec: Vec<(u32, &[(u8, u64)])> = vec![(mov(0, 1), &sets[0])];
        spec.extend((1..=k).map(|i| (0x1100_0400u32, sets[i].as_slice())));
        spec.push((NOP, &sets[k + 1]));
        held_in(&spec, 0, None, 7)
    }

    #[test]
    fn a_long_chain_of_steps_is_not_known_and_does_not_overflow_the_stack() {
        the_bound_leaves_a_debug_test_thread_most_of_its_stack();
        assert_eq!(counted(7), Some(Held::Step(6)));
        // The number 7 is behind the 7th step to the last; the walk goes one side deeper for each step between, so it gives up at the length
        // where the sides it has entered are as many as the bound, and answers every length before it.
        let first = HELD_DEPTH + 7;
        assert_eq!(counted(100), Some(Held::Step(6)));
        assert_eq!(counted(first - 1), Some(Held::Step(6)));
        assert_eq!(counted(first), None);
        assert_eq!(counted(first + 1), None);
        // The walk at the bound fits half the stack a debug test thread has (it needs between a quarter and a half), and past it nothing is walked
        let small = |k: usize| std::thread::Builder::new().stack_size(1024 * 1024).spawn(move || counted(k)).unwrap().join().unwrap();
        assert_eq!(small(first - 1), Some(Held::Step(6)));
        assert_eq!(small(2000), None);
        // A chain of 2000 steps overflowed a debug build's test thread before the walk had a bound
        assert_eq!(counted(2000), None);
        assert_eq!(counted(4090), None);
    }

    /// The units digit of the number 57 with 1 taken from it, '8' of 56, where the 1 is `2 - 1` made `k` times over, and every subtraction's result goes
    /// through `hops` adds of 0: ldr w9, [x20] (57); ldr w1, [x20, #4] (1); movz w2, #2; k times sub w1, w2, w1 and hops times add w1, w1, #0;
    /// sub w3, w9, w1; orr w0, w3, #0x30. What each subtraction takes away is made by the one before.
    fn subtractions(k: usize, hops: usize) -> Option<Held> {
        let mut s = Seq::new(&[(20, 0x9000)]).then(0xb940_0289, &[(9, 57)]).then(0xb940_0681, &[(1, 1)]).then(mov(2, 2), &[(2, 2)]);
        for _ in 0..k {
            s = s.then(0x4b01_0041, &[(1, 1)]);
            for _ in 0..hops { s = s.then(0x1100_0021, &[(1, 1)]); }
        }
        held_text(&s.then(0x4b01_0123, &[(3, 56)]).then(0x321c_0460, &[(0, 0x38)]).end(), 0x38, 57)
    }

    #[test]
    fn a_long_chain_of_subtractions_is_not_known_and_does_not_overflow_the_stack() {
        the_bound_leaves_a_debug_test_thread_most_of_its_stack();
        let read = Some(Held::Input(input(0x9000, 4, 0)));
        assert_eq!(subtractions(100, 0), read);
        // The first of `k + 1` subtractions is one call deep, and one more for each that it takes away
        assert_eq!(subtractions(HELD_DEPTH - 1, 0), read);
        assert_eq!(subtractions(HELD_DEPTH, 0), None);
        // An add between two of them is a call as well
        assert_eq!(subtractions(HELD_DEPTH / 5, 5), read);
        assert_eq!(subtractions(HELD_DEPTH / 5 + 1, 5), None);
        // The search at its bound fits half the stack a debug test thread has, whichever way it gets there, and 4000 subtractions overflowed all of it
        let on = |stack: usize, k: usize, hops: usize| std::thread::Builder::new().stack_size(stack).spawn(move || subtractions(k, hops)).unwrap().join().unwrap();
        assert_eq!([on(1024 * 1024, 300, 0), on(1024 * 1024, 300, 5)], [None, None]);
        assert_eq!(on(2 * 1024 * 1024, 4000, 0), None);
    }

    #[test]
    fn zero_is_a_number_nobody_can_name() {
        // str wzr, [sp, #4]; ldr w1, [sp, #4]: a 0 that no step made. With the number 7 beside it, mul w0, w1, w2: the 7 is found.
        let seven = [
            (0xb90007ffu32, &[][..]), (0xb94007e1, &[]), (mov(2, 7), &[(1, 0)]), (0x1b027c20, &[(2, 7)]), (0x321c0400, &[(0, 0)]), (NOP, &[(0, 0x30)]),
        ];
        assert_eq!(held_in(&seven, 0, None, 7), Some(Held::Constant(constant(2, 7, 4))));
        // For the number 0 the same zero could be it, and is not known: madd w0, w1, w2, w3 of 0 * 0 + 1 beside a movz of 0
        let zero = [
            (0xb90007ffu32, &[][..]), (0xb94007e1, &[]), (mov(2, 0), &[(1, 0)]), (mov(3, 1), &[(2, 0)]), (0x1b020c20, &[(3, 1)]), (0x321c0400, &[(0, 1)]),
            (NOP, &[(0, 0x31)]),
        ];
        assert_eq!(held_in(&zero, 0, None, 0), None);
    }

    #[test]
    fn a_table_entry_is_held_by_the_number_its_index_was_made_from() {
        // A pointer into a table made by an add of the base and an index: movz w4, #57; adrp x6; add x6, x6, #16; lsl w9, w4, #1;
        // add x8, x6, x9; ldrb w0, [x8]. The index is 114, and 114 is the number if that is what the window is asked about.
        let table = [
            (mov(4, 57), &[][..]), (0x90000026, &[(4, 57)]), (0x910040c6, &[(6, 0x4000)]), (0x531f7889, &[(6, 0x4010)]), (0x8b0900c8, &[(9, 114)]),
            (0x39400100, &[(8, 0x4082)]), (NOP, &[(0, 0x31)]),
        ];
        let w = win(&table);
        let t = trace_back(&w, 5, &address_seed(&w[5]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(114), None), None, "the index equals 114, and was made from 57");
        assert_eq!(held(&w, &t, &num(57), None), Some(Held::Constant(constant(0, 57, 4))));
        // A base built by adding an offset to the code's address is no number even if the offset is the number: movz w10, #16; adrp x6;
        // add x6, x6, x10; add x6, x6, #8; movz w8, #3; ldrh w0, [x6, x8, lsl #1]
        let offset = [
            (mov(10, 16), &[][..]), (0x90000026, &[(10, 16)]), (0x8b0a00c6, &[(6, 0x4000)]), (0x910020c6, &[(6, 0x4010)]), (mov(8, 3), &[(6, 0x4018)]),
            (0x786878c0, &[(8, 3)]), (NOP, &[(0, 0x3131)]),
        ];
        let w = win(&offset);
        let t = trace_back(&w, 5, &address_seed(&w[5]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(16), None), None);
        // A pointer read from memory beside an index made from the number: movz w4, #57; ldr x6, [x1]; lsl w8, w4, #1; ldrh w0, [x6, x8, lsl #1]
        let loaded = [
            (mov(4, 57), &[(1, 0x9000)][..]), (0xf9400026, &[(4, 57)]), (0x531f7888, &[(6, 0xb000)]), (0x786878c0, &[(8, 114)]), (NOP, &[(0, 0x3131)]),
        ];
        let w = win(&loaded);
        let t = trace_back(&w, 3, &address_seed(&w[3]));
        assert_eq!(t.end, End::Done);
        assert_eq!(held(&w, &t, &num(57), None), Some(Held::Constant(constant(0, 57, 4))));
        // A byte offset that is a constant says nothing about the number: movz w8, #3; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8]
        let fixed = [(mov(8, 3), &[][..]), (0x90000026, &[(8, 3)]), (0x910040c6, &[(6, 0x4000)]), (0x386868c0, &[(6, 0x4010)]), (NOP, &[(0, 0x31)])];
        let w = win(&fixed);
        let t = trace_back(&w, 3, &address_seed(&w[3]));
        assert_eq!(held(&w, &t, &num(3), None), None);
    }

    #[test]
    fn a_number_that_is_halves_of_two_stores_is_not_the_last_of_them() {
        // movz w2, #0x12; movz w1, #0x34; strh w2, [sp, #10]; strh w1, [sp, #8]; ldr w0, [sp, #8]: the word is 0x120034. The newest step in its
        // trail made 0x34, which is not what the register holds.
        let halves = [
            (mov(2, 0x12), &[][..]), (mov(1, 0x34), &[(2, 0x12)]), (0x790017e2, &[(1, 0x34)]), (0x790013e1, &[]), (0xb9400be0, &[]), (0x321c0400, &[(0, 0x12_0034)]),
            (NOP, &[(0, 0x12_0034)]),
        ];
        assert_eq!(held_in(&halves, 0, None, 0x34), None);
        assert_eq!(held_in(&halves, 0, None, 0x12_0034), None);
        // A word read from memory, stored, and its top byte overwritten with zero: it is not what was read. ldr w1, [x4]; str w1, [sp, #8];
        // strb wzr, [sp, #11]; ldr w0, [sp, #8]
        let zeroed = [
            (0xb9400081u32, &[(4, 0x9000)][..]), (0xb9000be1, &[(1, 0x0102_0304)]), (0x39002fff, &[]), (0xb9400be0, &[]), (0x321c0400, &[(0, 0x0002_0304)]),
            (NOP, &[(0, 0x0002_0334)]),
        ];
        assert_eq!(held_in(&zeroed, 0, None, 0x0102_0304), None);
    }

    #[test]
    fn the_bits_of_a_float_are_not_an_integer() {
        // fmov d0, #7.0; fmov x0, d0; orr w0, w0, #0x30: the integer 0x401c000000000000 is where the float's bits are, and no place for it
        let bits = 7.0f64.to_bits() as i64;
        let spec = [(0x1e639000u32, &[][..]), (0x9e660000, &[]), (0x321c0400, &[(0, bits as u64)]), (NOP, &[(0, bits as u64 | 0x30)])];
        assert_eq!(held_in(&spec, 0, None, bits), None);
    }
}
