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
//! following, and that none of `decode`, `lane_move` and `sources` has a rule for ends the trace at that step: skipping it would
//! pass the value on to an older writer and name a line the value did not come from. One that writes memory the trace
//! does not follow (a lock word in `malloc`, say) is stepped past. A system call may write any memory, so it ends the trace
//! while some is followed. Where nothing says whether an instruction wrote what is followed, the end is `Unknown`, and the
//! instruction is not to be named.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::a64::{decode, effective_address, lane_move, sext, structures, writes_back, Addr, Fills, Insn, LaneMove, Reg};
use crate::cuts::How;
use crate::bits::{holds, known_of, logical_immediate, low, needs, Known};
use crate::explain::{computes_x, laid_out, loads_x, Loc, Step};
use crate::made::Num;

/// Bytes `lo..hi` of `reg`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Live { pub reg: Reg, pub lo: u64, pub hi: u64 }

/// Some of the bits of a number or of memory: `width` of them, from bit `first` up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Bits { pub first: u32, pub width: u32 }

impl Bits {
    /// The lowest up to the highest of `mask`, which has some.
    pub fn of(mask: u64) -> Bits { Bits { first: mask.trailing_zeros(), width: 64 - mask.leading_zeros() - mask.trailing_zeros() } }
    pub fn mask(self) -> u64 { if self.first >= 64 { 0 } else { low(self.width) << self.first } }
    /// What `word` has there.
    pub fn from(self, word: u64) -> u64 { word.checked_shr(self.first).unwrap_or(0) & low(self.width) }
    /// The fewest bytes, of a size that a number has, that hold as many bits.
    pub fn bytes(self) -> u64 { u64::from(self.width.div_ceil(8)).next_power_of_two() }
    /// Whether they are whole bytes.
    pub fn is_bytes(self) -> bool { self.first.is_multiple_of(8) && self.width.is_multiple_of(8) }
}

/// Memory the value was computed from: loaded at step `at`. When the trace ends in `Done` or `Window`, no step before `at`
/// in the window wrote it; when it ends in `Unfollowed` or `Unknown`, the step named there may have. `float`: into a SIMD&FP register of
/// 4 or 8 bytes that arithmetic read as a number. `cut`: the bits of those bytes that it is, where it is not all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Input { pub addr: u64, pub size: u64, pub at: usize, pub float: bool, pub cut: Option<Bits> }

impl Input {
    /// The value of the input, of the `bytes` that lie in its memory.
    pub fn value(&self, bytes: Vec<u8>) -> Vec<u8> {
        let Some(cut) = self.cut else { return bytes };
        let word = bytes.iter().rev().fold(0u128, |v, &b| v << 8 | u128::from(b));
        ((word >> cut.first) as u64 & low(cut.width)).to_le_bytes()[..cut.bytes() as usize].to_vec()
    }
    /// How many bits it has.
    pub fn width(&self) -> u32 { self.cut.map_or(8 * self.size as u32, |c| c.width) }
    /// Whether another one is the same bits of memory.
    pub fn is_at(&self, other: &Input) -> bool { self.span() == other.span() }
    /// Whether some bits of memory are in both.
    pub fn meets(&self, other: &Input) -> bool { let ((a, b), (c, d)) = (self.span(), other.span()); a < d && c < b }
    /// Its first bit and the one after its last, counted from address 0.
    fn span(&self) -> (u128, u128) {
        let first = 8 * u128::from(self.addr) + u128::from(self.cut.map_or(0, |c| c.first));
        (first, first + u128::from(self.width()))
    }
}

/// What a load read around an input: `size` bytes at `addr`, as a `float` or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part { pub input: Input, pub addr: u64, pub size: u64, pub float: bool }

/// A number that was read in pieces which do not lie side by side in its order, and put together before step `at` computed with it: the `bits` that the step
/// read of register `reg`, and the pieces, which are inputs of the trace. `bytes`: where they were turned round, the number's own bytes, the highest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Joined { pub at: usize, pub reg: u8, pub bits: u64, pub of: Vec<Input>, pub bytes: Vec<Input> }

impl Joined {
    /// The places in memory that the number was put together of.
    pub fn places(&self) -> &[Input] { if self.bytes.is_empty() { &self.of } else { &self.bytes } }
}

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
    /// The instruction at this step may have written memory the trace is following, and nothing says whether it did.
    Unknown { at: usize },
}

/// A load, by its step and the register that it filled, of the `size` bytes at `addr` in the function's own frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spilled { pub at: usize, pub reg: u8, pub addr: u64, pub size: u64 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    /// Last loaded first; one entry for memory loaded twice with nothing written between.
    pub inputs: Vec<Input>,
    /// The steps of arithmetic the value passed through, last to first. A copy is not arithmetic; a load or store that
    /// updates its base register is.
    pub trail: Vec<usize>,
    /// For a step of `trail` that computed a general register: the bits of it that the value was made of.
    pub parts: HashMap<usize, u64>,
    /// Steps, last to first, whose instruction itself made some of those bits 1 (`orr w8, w8, #0x50`), or made all of them what they are (a mask that
    /// clears them): where nothing else is reached the value is a constant of the code, in parts.
    pub fixed: Vec<usize>,
    /// Those of them that read no register for the bits.
    pub whole: Vec<usize>,
    /// Steps, last to first, that handed those bits on into a register that others were put in beside them, as a member of a bitfield is. Not in `trail`.
    pub packed: Vec<usize>,
    /// Steps, last to first, that handed the bits on as they were, wherever in its register they went: a shift by a number of the code, a mask, an insertion,
    /// an extension, or what put the halves of a number together. Those that moved them are in `trail` too.
    pub kept: Vec<usize>,
    /// The steps of `kept` that put two parts together of which both are followed: they made the number that the two are.
    pub joins: Vec<usize>,
    /// The steps of `kept` that can have taken them out of a register that has more: down to its bottom, or from between others.
    pub taken: Vec<Take>,
    /// Those that read one register, whether they can or not.
    pub passed: Vec<Take>,
    /// The loads from the function's own frame of a number that an `and` had as a mask and that took nothing out, or of the 0 that a negation is a subtraction from, and
    /// where: either can be a number of the code's that was kept there.
    pub masks: Vec<Spilled>,
    /// Steps that left the bits where they were in their register, whatever they did to the others: a mask that clears those.
    pub stays: Vec<usize>,
    /// For those of them that set or cleared some of the bits themselves: the register that they read, and which.
    pub sets: Vec<Take>,
    /// Steps of `trail` that computed bits which are not the lowest, and made them of none below: a member of a struct in the register, and not a number.
    pub aside: Vec<usize>,
    /// Inputs that are less than their load read.
    pub cut: Vec<Part>,
    /// The operands that were put together of several inputs.
    pub joined: Vec<Joined>,
    /// For a step whose result had several operands of later steps in it, side by side: the bits of each.
    pub apart: HashMap<usize, Vec<u64>>,
    /// The bits of each byte of memory that the value was made of.
    pub memory: HashMap<u64, u8>,
    /// Steps, last to first, that filled a general register from memory or a SIMD&FP register, where only some of its bits were wanted: the step, the
    /// register, and how many bytes it was given.
    pub words: Vec<(usize, u8, u64)>,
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
    /// A conditional select is on the way: a comparison decided something, and what it compared is not followed.
    pub chosen: bool,
    /// Steps, last to first, where the zero register wrote a value that the trace reached: a store of it (`str wzr`), and a move of it into a SIMD&FP register,
    /// which is how a float zero is made. They are not in `trail`: nothing was computed.
    pub zeros: Vec<usize>,
    /// Steps, last to first, that filled bytes the trace reached with zeros, above the narrower value that they copied or loaded (`mov w0, w9`, `ldr w0`).
    pub cleared: Vec<usize>,
    /// The steps that the trace was told to stop at (`trace_to`) and that it reached, last to first, with the bits of their results that the value was made of.
    pub numbers: Vec<Take>,
    /// The loads that read some of the value, last to first.
    pub loads: Vec<usize>,
    /// The trace ended `Unfollowed` at a scalar floating-point instruction: arithmetic, a conversion or a compare, and not a move.
    pub float: bool,
    /// What the trace was asked about, and the step whose operands those were: `trace_back`'s `seed` and `end`. `held` starts from them.
    pub seed: Vec<Live>,
    pub from: usize,
    /// The general register whose bits it was asked about, where it was one.
    pub asked: Option<u8>,
    pub end: End,
}

/// A step that read `bits` of `reg` and handed them on as the lowest of its result, or where they were with nothing beside them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Take { pub at: usize, pub reg: u8, pub bits: u64 }

impl Take {
    /// The bytes of the number that the step read them of, which are as many as it read of the register. `None` where it left the number what it was: a mask
    /// of what is 0 anyway, or a shift by nothing.
    pub fn of(&self, steps: &[Step]) -> Option<Vec<u8>> {
        let size = width_of(steps[self.at].word);
        let number = steps[self.at].x[usize::from(self.reg)] & byte_mask(size);
        (result(steps, self.at) != Some(number)).then(|| number.to_le_bytes()[..size as usize].to_vec())
    }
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

/// Where the load at `step` read what it put in the one register that has the `size` bytes at `addr`, and how many bytes that is.
pub fn loaded_with(step: &Step, addr: u64, size: u64) -> Option<(u64, u64)> {
    let insn = decode(step.word);
    let Insn::Load { regs, .. } = &insn else { return None };
    let ea = effective_address(&insn, &step.x)?;
    laid_out(regs).into_iter().map(|(_, offset, bytes)| (ea.wrapping_add(offset), bytes)).find(|&(lo, bytes)| lo <= addr && addr + size <= lo + bytes)
}

/// The general register that has all of the `size` bytes at `addr` after the load at `step`, and the byte of it that they start at.
pub fn read_into(step: &Step, addr: u64, size: u64) -> Option<(u8, u64)> {
    let insn = decode(step.word);
    let Insn::Load { regs, .. } = &insn else { return None };
    let ea = effective_address(&insn, &step.x)?;
    laid_out(regs).into_iter().find_map(|(r, offset, bytes)| {
        let lo = addr.checked_sub(ea.wrapping_add(offset))?;
        match r { Reg::X(r) if r != 31 && lo.checked_add(size)? <= bytes => Some((r, lo)), _ => None }
    })
}

/// The bytes of the register that the store at `step` wrote to the `size` bytes at `addr`; register 31, the zero register, for a store of zeros. `None`
/// when the word is not a store `decode` knows, or one of its registers did not write all of them.
pub fn stored(step: &Step, addr: u64, size: u64) -> Option<Live> {
    let insn = decode(step.word);
    let Insn::Store { regs, .. } = &insn else { return None };
    let ea = effective_address(&insn, &step.x)?;
    laid_out(regs).into_iter().find_map(|(reg, offset, bytes)| {
        let lo = addr.checked_sub(ea.wrapping_add(offset))?;
        (lo.checked_add(size)? <= bytes).then_some(Live { reg, lo, hi: lo + size })
    })
}

/// Whether the nearest calculation on the way that `t` traced left more in its register than the lowest `bytes` bytes, which went on. Zeros above them, and copies of the sign, are no more.
pub fn was_made_longer(steps: &[Step], t: &Trace, bytes: u64) -> bool {
    let nearest = t.trail.iter().copied().find(|i| !t.kept.contains(i) && calculates(steps[*i].word));
    bytes < 8 && nearest.filter(|&i| width_of(steps[i].word) == 8 && t.parts.get(&i).is_some_and(|part| part & 1 == 1)).and_then(|i| result(steps, i))
        .is_some_and(|all| all >> (8 * bytes) != 0 && all as i64 >> (8 * bytes - 1) != -1)
}

/// Whether the load at `step` goes from entry to entry by as many bytes as it reads, `ldr w8, [x9, x10, lsl #2]` or `ldr w8, [x9], #4`: the entries are no longer than that.
pub fn counts_by_its_size(step: &Step) -> bool {
    let Insn::Load { regs, addr, .. } = decode(step.word) else { return false };
    let [(_, size)] = regs[..] else { return false };
    match addr { Addr::Reg { shift, .. } => 1u64 << shift == u64::from(size), Addr::PreIndex(by) | Addr::PostIndex(by) => by.unsigned_abs() == u64::from(size), Addr::Imm(_) => false }
}

/// How many bytes the register had that the store at `step` wrote to the `size` bytes at `addr` and around them.
pub fn stored_word(step: &Step, addr: u64, size: u64) -> Option<u64> {
    let insn = decode(step.word);
    let Insn::Store { regs, .. } = &insn else { return None };
    let ea = effective_address(&insn, &step.x)?;
    laid_out(regs).into_iter().find(|(_, offset, bytes)| { let at = ea.wrapping_add(*offset); at <= addr && addr + size <= at + bytes }).map(|(_, _, bytes)| bytes)
}

/// The address the store at `step` wrote to and how many bytes it wrote there, of all its registers. `None` when the word is not a store `decode` knows.
pub fn written(step: &Step) -> Option<(u64, u64)> {
    let insn = decode(step.word);
    let Insn::Store { regs, .. } = &insn else { return None };
    Some((effective_address(&insn, &step.x)?, laid_out(regs).iter().map(|&(_, _, bytes)| bytes).sum()))
}

/// The general register a word writes that `result` reads: the destination of an arithmetic word, a move or a single-register
/// load; the base register of a load or store that updates it. `None` when it has no such register.
pub(crate) fn destination(word: u32) -> Option<u8> {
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

/// Whether a word writes the general register `r`.
pub(crate) fn writes(word: u32, r: u8) -> bool {
    destination(word) == Some(r) || loads_x(word, r) || matches!(decode(word), Insn::Load { regs, .. } if regs.iter().any(|(reg, _)| *reg == Reg::X(r)))
}

/// What step `i` left in the register it wrote (`destination`). `None` when the step has no such register, or no step
/// follows it.
pub fn result(steps: &[Step], i: usize) -> Option<u64> {
    let rd = destination(steps.get(i)?.word)?;
    Some(steps.get(i + 1)?.x[rd as usize])
}

/// The step that turned `expected` into `followed`, in the trace of a value made from one input and no other: one memory input, or one constant and
/// no memory (`one_source`). In a trace of several it says nothing, because a step that held the one may not be on the way of the other. Going
/// through `trail` in the order it ran, up to the first step whose result is `followed`, the one after the
/// last whose result is `expected` (the first step when none is). Only the low `size` bytes of a result count, so a value that a
/// register holds sign-extended or with other bits above it is still found. `None` when no step's result is `followed`.
///
/// With a memory input, only a step that depends on it is considered, for the value it held and for the change: a number added or a
/// table's address built beside the value (`movz`, `movk`, `adrp`) may belong to another line, and naming it would be a wrong line.
/// A step depends on the input when tracing its own result back finds it; one that does not is passed over whatever its result is, so a
/// constant equal to `followed` is not named either, and a trail of constants alone gives `None`. `source` says which input that is, as a value can share a
/// register with another one's. With a constant as the one source it is the constant's step that a trace has to find.
///
/// The last step of a window has no step after it to show its result, so it is not tested, and nothing is lost by that:
/// no step of the trail runs after it.
///
/// `parts` are the bits of each result that the value was made of (`Trace::parts`): a value that shares its register with others is taken out of it, by those
/// bits and not by its bytes, which it can share too; and what the others were made of is not asked.
pub fn changed_at(steps: &[Step], trail: &[usize], parts: &HashMap<usize, u64>, expected: u64, followed: u64, size: u64, source: Cause) -> Option<usize> {
    debug_assert!(size > 0, "changed_at: size is the width of the value in bytes");
    let mask = if size >= 8 { u64::MAX } else { (1u64 << (8 * size)) - 1 };
    let (expected, followed) = (expected & mask, followed & mask);
    // One trace of the step's own result back; asked only where the answer can change, since each one reads the window.
    let depends = |i: usize, rd: u8| {
        let of = || trace_bits(steps, i + 1, rd, parts.get(&i).copied().unwrap_or(mask));
        match source {
            Cause::Code => true,
            Cause::Constant(at) => i == at || { let t = of(); t.trail.contains(&at) || t.fixed.contains(&at) || t.inputs.iter().any(|input| input.at == at) },
            Cause::Memory => !of().inputs.is_empty(),
            Cause::Input(_) => came_from(steps, i, parts, source.input()),
        }
    };
    // The step after the last one that depends on an input and held the expected value, or the first that depends on one.
    let mut changer = None;
    let mut after_holder = false;
    for &i in trail.iter().rev() {
        // A step with no general register to write, a vector constant, has no input.
        let Some(rd) = destination(steps.get(i)?.word) else { continue };
        let Some(all) = result(steps, i) else { continue };
        let part = parts.get(&i).copied().unwrap_or(0);
        let of = |first: u32| all.checked_shr(first).unwrap_or(0) & mask;
        // The value's own bits, where they are one of the two; and else all that is from its first byte on.
        let own = (all & part).checked_shr(part.trailing_zeros()).unwrap_or(0) & mask;
        // Those of an input's bits that a mask cleared or set later are not used, and not in `own`: it is the input by the others, if its first and last are of them.
        let used = part.checked_shr(part.trailing_zeros()).unwrap_or(0);
        let of_input = matches!(source, Cause::Input(i) if used.checked_shr(i.width() - 1).is_some_and(|last| last & 1 == 1));
        let own = if of_input && own == expected & used { expected } else { own };
        // What only hands the bits on after the last of these can have put copies of the number's sign above them: 170 as an `i8` is -86.
        let own = if Some(&i) == trail.first() && used != 0 && own != expected && own == followed & used { followed } else { own };
        let value = if part != 0 && (own == expected || own == followed) { own } else if part != 0 { of(part.trailing_zeros() & !7) } else { of(0) };
        // Above other bits a step has the number only where it was handed it: 8 of `1 + 7`, of which a mask takes the lowest three bits, is a 1 from bit 3 on.
        let handed = |bits: u64| hands_on(steps, i, all, bits);
        // Beside another number of the value's in the register, the input is at a place of its own.
        let beside = |input: &Input| {
            let width = input.width().min(64);
            let at = |p: &u32| {
                let of = part >> p & low(width);
                of & 1 == 1 && of >> (width - 1) & 1 == 1 && (all >> p) & of == expected & of
            };
            (0..=64 - width).filter(at).take(BESIDE_MAX).any(|p| handed(low(width) << p) && came_from(steps, i, &HashMap::from([(i, low(width) << p)]), std::slice::from_ref(input)))
        };
        let holds = value != followed && value != expected && matches!(source, Cause::Input(input) if beside(input));
        // The step that made the constant has it, however few of its bits went on: of 300 in `(300 + 255) & !255` the 1.
        let value = if holds || matches!(source, Cause::Constant(at) if i == at) { expected } else { value };
        let has = value == expected && (holds || part & 1 == 1 || part == 0 || matches!(source, Cause::Constant(at) if i == at) || handed(part));
        // It is what the register has, then.
        let value = if value == expected && !has && of(0) == followed { followed } else { value };
        if value != followed && !has && changer.is_some() && !after_holder { continue; }
        if !holds && !depends(i, rd) { continue; }
        if after_holder || changer.is_none() { changer = Some(i); }
        if value == followed { return changer; }
        after_holder = has;
    }
    None
}

/// Whether the bits `part` of what step `i` left, `all`, were in a register that it read: at the same place, or where the code moved them from.
fn hands_on(steps: &[Step], i: usize, all: u64, part: u64) -> bool {
    let step = &steps[i];
    let x = |r: u8| if r == 31 { 0 } else { step.x[usize::from(r)] };
    let moved = |of: crate::bits::Needs| of.reads.iter().any(|r| r.moved.or(r.alone).is_some_and(|up| {
        let bits = x(r.reg) & r.bits;
        let there = if up < 0 { bits.checked_shr(up.unsigned_abs()) } else { bits.checked_shl(up.unsigned_abs()) };
        (there.unwrap_or(0) ^ all) & part == 0
    }));
    sources(step.word, step.nzcv).is_some_and(|read| read.into_iter().any(|r| r != 31 && (x(r) ^ all) & part == 0))
        || needs(step.word, step.nzcv, &step.x, part, &mut |r| known_near(steps, i, r)).is_some_and(moved)
}

/// Whether `left`, which the instruction `word` left, is the number `x` that it was given, each of them all of its register and read with its sign: 8 is another number than
/// 4294967304, and 205 is another than -51. One that puts copies of a sign above a number of 4 bytes, or of fewer that had them that far, leaves the same number in more.
fn is_same(word: u32, x: u64, left: u64) -> bool { left == x || puts_sign(word) && x == left & low(32) }

/// Whether the word is `sxtb`, `sxth` or `sxtw`.
fn puts_sign(word: u32) -> bool { word & 0x7fbf_0000 == 0x1300_0000 }

/// Whether the step of `take` left the number that it was given as it was. Where it isn't known, it did not.
pub fn left_as_it_was(steps: &[Step], take: &Take) -> bool { result(steps, take.at).is_some_and(|left| is_same(steps[take.at].word, steps[take.at].x[usize::from(take.reg)], left)) }

/// The step that made the value where `by` did, but for a mask, a shift or a cast that left the number as it was: `& !7` makes nothing of 8. It is the one that made what that
/// was given, and left the same number in all of its register: 8 is not made by the sum that made 4294967304, of which a cast took the lower half.
pub fn made_before(steps: &[Step], trace: &Trace, mut by: usize) -> usize {
    // One that cleared the lowest bits itself is not among those that handed them on.
    while let Some(take) = trace.passed.iter().chain(&trace.sets).find(|take| take.at == by).copied().or_else(|| shifted_by_none(steps, trace, by)) {
        if !left_as_it_was(steps, &take) { break; }
        let bits = if puts_sign(steps[by].word) { 32 } else { 8 * width_of(steps[by].word) as u32 };
        let same = |i: usize| result(steps, i).zip(result(steps, by)).is_some_and(|(x, left)| is_same(steps[by].word, x, left));
        let before = || trace.trail.iter().copied().find(|i| *i < by && !trace.kept.contains(i));
        let Some(earlier) = maker_of(steps, by, take.reg, bits).or_else(before).filter(|&i| i < by && !makes_constant(steps, i) && same(i)) else { break };
        by = earlier;
    }
    by
}

/// The step that made the number which step `i` was given and left as it was, where all else that went into it was made of that number: `n % 1000` takes 0 away from 12, and the
/// 0 is one of the 12. With a number of the program's own that left it so, `n + by`, there is none. One that is known to be below 0 is the same in 4 bytes and in 8.
pub fn made_before_a_part_of_it(steps: &[Step], trace: &Trace, i: usize, below: bool) -> Option<usize> {
    let left = result(steps, i)?;
    let (reg, bits) = (kept(&steps[i], left)?, 8 * width_of(steps[i].word) as u32);
    let t = trace_bits(steps, i, reg, low(bits));
    let same = |x: u64| x == left || below && bits == 32 && x == left as i32 as u64;
    let all_of_it = trace.inputs.iter().all(|a| t.inputs.iter().any(|b| b.at == a.at && b.meets(a)));
    if !all_of_it || !same(steps[i].x[usize::from(reg)]) { return None; }
    maker_of(steps, i, reg, bits).filter(|&j| j < i && result(steps, j).is_some_and(same))
}

/// What step `i` was given, where it is a shift by a register that had 0 in it, as one instruction for `if n > 100 { n / 2 } else { n }` has. All that the value was made of was in
/// that already: where it came from a flag too, that had its part in the 0.
fn shifted_by_none(steps: &[Step], trace: &Trace, i: usize) -> Option<Take> {
    let (w, bits) = (steps[i].word, 8 * width_of(steps[i].word) as u32);
    // lslv, lsrv and asrv
    if w & 0x7fe0_f000 != 0x1ac0_2000 || w >> 10 & 3 == 3 || steps[i].x[(w >> 16 & 31) as usize] & u64::from(bits - 1) != 0 { return None; }
    let take = Take { at: i, reg: (w >> 5 & 31) as u8, bits: low(bits) };
    let t = trace_bits(steps, i, take.reg, take.bits);
    trace.inputs.iter().all(|a| t.inputs.iter().any(|b| b.at == a.at && b.meets(a))).then_some(take)
}

/// Whether `v`, the bits `all` of a register, is the number `n` of `size` bytes, with zeros above it or copies of its last bit: `mov w0, #-51` for a byte of 205.
fn is_number(v: u64, all: u64, (n, size): (u64, u64)) -> bool {
    let own = byte_mask(size);
    v == n || n & (own ^ own >> 1) != 0 && v == (n | !own) & all
}

/// The places in a register that `changed_at` asks about, where each has the bits of the input.
const BESIDE_MAX: usize = 8;

/// What the change that `changed_at` looks for was made to: any constant or any memory that the trace found, or one of them.
#[derive(Clone, Copy, Debug)]
pub enum Cause<'a> { Code, Constant(usize), Memory, Input(&'a Input) }

impl Cause<'_> {
    fn input(&self) -> &[Input] { if let Cause::Input(input) = self { std::slice::from_ref(input) } else { &[] } }
}

/// The steps of the trace that compute, last to first: its arithmetic without the steps that only make a constant. None when the value is a copy of
/// an input or of a constant, or of a part of one.
pub fn arithmetic(steps: &[Step], trace: &Trace) -> Vec<usize> {
    trace.trail.iter().copied().filter(|&i| !makes_constant(steps, i)).collect()
}

/// Whether step `i` only makes a constant, or brings one from the code: a move of an immediate, a `movk`, `adr` and `adrp` and an `add` that completes the
/// address, a literal of a SIMD&FP register, a load of a literal, and what the zero register gives (a move or a store of it, a select that takes it).
///
/// The debug info of a compiler has no line of its own for such an instruction, so the line it gives can be that of the statement before or after:
/// whoever names the step must not name its line.
pub fn makes_constant(steps: &[Step], i: usize) -> bool {
    let Some(step) = steps.get(i) else { return false };
    let w = step.word;
    let zero = match decode(w) {
        Insn::Store { regs, .. } => regs.iter().any(|(r, _)| *r == Reg::X(31)),
        Insn::Mov { rd: Reg::V(_), rm: Reg::X(31), .. } => true,
        _ => false,
    };
    if zero || vector_constant(w) || is_literal_load(w) || is_base(w) || constant_word(w, step.nzcv) || completes(steps, i) { return true; }
    // A `movk` continues a constant, and an `add` of an immediate completes an address, by what the register held before it.
    let before = |r: u8| trace_back(steps, i, &[Live { reg: Reg::X(r), lo: 0, hi: 8 }]);
    if is_movk(w) { return before((w & 31) as u8).inputs.is_empty(); }
    let (add, rn) = (w & 0x7f80_0000 == 0x1100_0000, ((w >> 5) & 31) as u8);
    add && rn != 31 && { let t = before(rn); t.end == End::Done && by_the_code_but_for_its_base(&t) }
}

/// Whether step `i` makes a constant that its own word holds (`mov w8, #7`, a `movk` after it, a stored 0). One that lies in the code's data is loaded, by an instruction that can be of another
/// statement than the `adrp` and `add` of its address.
pub fn holds_constant(steps: &[Step], i: usize) -> bool {
    makes_constant(steps, i) && { let w = steps[i].word; !is_base(w) && !is_literal_load(w) && w & 0x7f80_0000 != 0x1100_0000 }
}

/// Whether the word compares or selects by a comparison: `cmp`, `cmn` and `tst` (which write only the flags), `ccmp` and `ccmn`, `csel` and its family with
/// `cset` and `cinc`, and the scalar float compares and select. A subtraction that sets the flags too is arithmetic.
///
/// An optimising compiler makes one of these of several statements, and gives it the line of any of them.
pub fn is_comparison(word: u32) -> bool {
    let flags_only = word & 31 == 31
        && (word & 0x3f80_0000 == 0x3100_0000 || word & 0x3f00_0000 == 0x2b00_0000 || word & 0x7f80_0000 == 0x7200_0000 || word & 0x7f00_0000 == 0x6a00_0000);
    let select = word & 0x3fe0_0800 == 0x1a80_0000 || word & 0x3fe0_0000 == 0x3a40_0000;
    let float = word & 0xff20_fc07 == 0x1e20_2000 || matches!(word & 0xff20_0c00, 0x1e20_0400 | 0x1e20_0c00);
    flags_only || select || float
}

/// Whether a finished trace is of an address in the code: `adrp`, and nothing of data.
fn by_the_code_but_for_its_base(t: &Trace) -> bool { !t.bases.is_empty() && t.inputs.is_empty() && t.others.is_empty() }

/// The step whose literal of a SIMD&FP register the value is, or is a part of, when that is all the trace reached. `constants` has no value for one, as no
/// general register held it; whoever asked for the trace has: with nothing computed it is the value traced.
pub fn literal(steps: &[Step], trace: &Trace) -> Option<usize> {
    let alone = trace.end == End::Done && trace.inputs.is_empty() && trace.others.is_empty() && trace.bases.is_empty() && trace.zeros.is_empty();
    match trace.trail.as_slice() { &[i] if alone && vector_constant(steps[i].word) => Some(i), _ => None }
}

/// Whether what step `i` computed came from one of `inputs`: the trace of its own result, of the bits that the value was made of (`Trace::parts`), finds that
/// memory. False for a step whose result `result` does not know, and for one that made a number the value was computed with beside the input (`movz`, or a
/// table's address).
pub fn came_from(steps: &[Step], i: usize, parts: &HashMap<usize, u64>, inputs: &[Input]) -> bool {
    let Some(rd) = steps.get(i).and_then(|s| destination(s.word)) else { return false };
    trace_bits(steps, i + 1, rd, parts.get(&i).copied().unwrap_or(u64::MAX)).inputs.iter()
        .any(|a| inputs.iter().any(|b| a.addr < b.addr.saturating_add(b.size) && b.addr < a.addr.saturating_add(a.size)))
}

/// What one of the numbers that a value was made of is known by: the bits that it has in memory, counted from address 0, or the step that made it.
#[derive(Clone, Debug)]
pub enum Whence { Memory(std::ops::Range<u64>), Step(usize) }

/// The bits of `input` in memory, counted from address 0.
pub fn bits_of(input: &Input) -> std::ops::Range<u64> {
    let first = 8 * input.addr + u64::from(input.cut.map_or(0, |c| c.first));
    first..first + u64::from(input.width())
}

/// Whether step `i` set or cleared bits (`Trace::sets`) of the number `of`, and not only of what lies beside it in the register.
pub fn set_in(steps: &[Step], trace: &Trace, i: usize, of: &Whence) -> bool {
    trace.sets.iter().filter(|t| t.at == i).any(|t| {
        let had = trace_bits(steps, i, t.reg, t.bits);
        match of {
            Whence::Memory(own) => had.inputs.iter().map(bits_of).any(|b| b.start < own.end && own.start < b.end),
            Whence::Step(at) => had.trail.contains(at) || had.fixed.contains(at),
        }
    })
}

/// What the steps of a window say of the signs of the numbers that a value was made of. All of a long sum are asked about, and what each asks of the whole window is found once.
pub struct Signs<'a> {
    steps: &'a [Step],
    trace: &'a Trace,
    /// The first step that loads from or stores to each 8 bytes of memory, by their number.
    first: HashMap<u64, usize>,
    /// The loads with a sign, first to last.
    loads: Vec<usize>,
    /// The steps that the value came through, first to last, and those of them and of the ones that handed it on whose word can say what sign a number has.
    trail: Vec<usize>,
    telling: Vec<usize>,
    /// The last step that the value came through.
    last: Option<usize>,
    /// Which of the last of `loads` were asked what they were made of, how many are left, and the answers: by 8 bytes of memory, the loads that some of those went into, with the bits.
    left: std::cell::Cell<usize>,
    signed: std::cell::RefCell<HashMap<u64, Vec<(usize, InMemory)>>>,
    /// The bits of memory that a walk came to from where it wanted one place of memory only, just before the step of such a load. The next one that stands there so comes to the same.
    stood: std::cell::RefCell<Stood>,
    /// What some bits of a register were made of, just before a step: many numbers of a sum can ask it of the same step.
    traces: std::cell::RefCell<HashMap<(usize, u8, u64), std::rc::Rc<Trace>>>,
}

/// A place in memory, by its address and size, with the bits of it that are wanted and those that a store explained.
type Place = (u64, u64, u128, u128);

/// Some bits of memory, counted from address 0.
type InMemory = std::ops::Range<u64>;

/// The bits of memory that a walk came to from where it wanted one place only, by the step that it stood before.
type Stood = HashMap<(usize, Place), std::rc::Rc<[InMemory]>>;

impl<'a> Signs<'a> {
    pub fn of(steps: &'a [Step], trace: &'a Trace) -> Signs<'a> {
        let mut first = HashMap::new();
        for (i, step) in steps.iter().enumerate() {
            let insn = decode(step.word);
            let (Insn::Load { regs, .. } | Insn::Store { regs, .. }) = &insn else { continue };
            let Some(ea) = effective_address(&insn, &step.x) else { continue };
            for (_, offset, bytes) in laid_out(regs) {
                let from = ea.wrapping_add(offset);
                for eight in from / 8..=from.saturating_add(bytes - 1) / 8 { first.entry(eight).or_insert(i); }
            }
        }
        let mut trail = trace.trail.clone();
        trail.sort_unstable();
        let mut telling: Vec<usize> = trace.passed.iter().map(|t| t.at).chain(trail.iter().copied()).filter(|&i| tells_a_sign(steps[i].word)).collect();
        telling.sort_unstable();
        telling.dedup();
        let loads: Vec<usize> = (0..steps.len()).filter(|&i| sign_extended_width(steps[i].word).is_some()).collect();
        Signs {
            steps, trace, first, trail, telling,
            left: std::cell::Cell::new(loads.len()), signed: Default::default(), stood: Default::default(), traces: Default::default(),
            loads,
            last: trace.trail.iter().chain(&trace.fixed).copied().chain(trace.passed.iter().map(|t| t.at)).max(),
        }
    }

    /// Those of `at` that are after step `i`, first to last.
    fn after(at: &[usize], i: usize) -> &[usize] { &at[at.partition_point(|&j| j <= i)..] }

    /// Whether some of `of` is in what the `bits` of `reg` were made of, just before step `end`. Memory that a load wants is wanted until a step before it wrote it: no step before the first that
    /// loads or stores there changes what the walk says of it.
    fn made_of(&self, end: usize, reg: u8, bits: u64, of: &Whence) -> bool {
        let Whence::Memory(own) = of else { return has(&trace_bits(self.steps, end, reg, bits), of) };
        if own.is_empty() { return false; }
        let from = (own.start / 64..=(own.end - 1) / 64).filter_map(|eight| self.first.get(&eight)).min().copied().unwrap_or(0);
        let mut s = Slice::default();
        s.want_all(Reg::X(reg), bits.into());
        s.walk(self.steps, end, from);
        s.mem.iter().filter(|m| 8 * m.addr < own.end && own.start < 8 * (m.addr + m.size)).any(|m| m.runs(&s.mem).iter().map(|(_, input)| bits_of(input)).any(|b| b.start < own.end && own.start < b.end))
    }

    /// The first load with a sign after step `at`, and before step `used`, that some of the bits `own` of memory went into. A loop can have one in each round, for its index, and
    /// each of a long sum's numbers asks all that come after it: so each load is asked once what it was made of.
    fn loaded_again(&self, at: usize, used: usize, own: &InMemory) -> Option<usize> {
        while let Some(&i) = self.left.get().checked_sub(1).map(|n| &self.loads[n]).filter(|i| **i > at) {
            self.left.set(self.left.get() - 1);
            let Insn::Load { regs, .. } = decode(self.steps[i].word) else { continue };
            let Some(&(Reg::X(r), _, bytes)) = laid_out(&regs).first() else { continue };
            for bits in self.made_from(i, r, low(8 * bytes as u32)).iter() {
                for eight in bits.start / 64..=(bits.end - 1) / 64 { self.signed.borrow_mut().entry(eight).or_default().push((i, bits.clone())); }
            }
        }
        let signed = self.signed.borrow();
        let of = (own.start / 64..=(own.end - 1) / 64).filter_map(|eight| signed.get(&eight)).flatten();
        of.filter(|(i, bits)| *i > at && *i < used && bits.start < own.end && own.start < bits.end).map(|(i, _)| *i).min()
    }

    /// The bits of memory that `bits` of `reg` were made of, just after the load with a sign at step `load`.
    fn made_from(&self, load: usize, reg: u8, bits: u64) -> std::rc::Rc<[InMemory]> {
        let mut s = Slice::default();
        s.want_all(Reg::X(reg), bits.into());
        let (mut i, mut passed) = (load + 1, Vec::new());
        let found = loop {
            if s.live.is_empty() && !s.selected && self.loads.binary_search(&i).is_ok() {
                if let [m] = s.mem.as_slice() {
                    let here = (i, (m.addr, m.size, m.of.bits, m.gone));
                    if let Some(known) = self.stood.borrow().get(&here) { break known.clone(); }
                    passed.push(here);
                }
            }
            if i == 0 || s.live.is_empty() && s.mem.is_empty() || gone_back() || s.step(self.steps, i - 1).is_err() {
                break s.mem.iter().flat_map(|m| m.runs(&s.mem)).map(|(_, input)| bits_of(&input)).collect();
            }
            i -= 1;
        };
        go_back((load + 1 - i) as u64);
        self.stood.borrow_mut().extend(passed.into_iter().map(|here| (here, found.clone())));
        found
    }

    /// Whether the number `of`, which step `at` loaded or made, has a sign, where an instruction says so: its load, which can fill what is above with copies of the last bit; an
    /// extension or a shift right after that; or a division or a long product of it. `wider`: more bits were made of all of it than it has, so that the zeros above it were
    /// used too.
    pub fn signed_by(&self, at: usize, of: &Whence, wider: bool) -> Option<bool> {
        self.signed_in(at, of, match of { Whence::Memory(bits) => (bits.end - bits.start) as u32, Whence::Step(_) => u32::MAX }, wider)
    }

    /// The same of a number that has `own` bits: a constant's step says nothing of that.
    pub fn signed_in(&self, at: usize, of: &Whence, own: u32, wider: bool) -> Option<bool> {
        let zeros = || wider && match of { Whence::Memory(bits) => self.zeros_read(at, of, (bits.end - bits.start) as u32), Whence::Step(_) => true };
        // Above a number that has fewer bits than were taken for one there are zeros.
        self.told(at, of).map(|(signed, width, _)| signed && width <= own).or_else(|| zeros().then_some(false))
    }

    /// Whether the sign that `signed_in` says is the number's own: the instruction that tells it read the number itself, or what calculated with it first read the zeros above it. Else it is that of
    /// what was made of it: `(a - b) as u32 / 2` has none, and `a` can be below 0.
    pub fn is_own(&self, at: usize, of: &Whence, wider: bool) -> bool {
        let zeros = || wider && matches!(of, Whence::Memory(bits) if self.zeros_read(at, of, (bits.end - bits.start) as u32));
        self.told(at, of).is_none_or(|(_, _, itself)| itself) || zeros()
    }

    /// Whether the first step that calculated with the number `of`, which the load at step `at` read in `width` bits, read the zeros above it too: `n & 1` has no use for them.
    fn zeros_read(&self, at: usize, of: &Whence, width: u32) -> bool {
        // No walk goes back any more, so none of the steps would be found. The same below: each of the numbers of a long sum would go through all of them.
        if gone_back() { return true; }
        let steps = self.steps;
        let read = |i: usize| {
            let step = &steps[i];
            let reads = needs(step.word, step.nzcv, &step.x, *self.trace.parts.get(&i)?, &mut |r| known_near(steps, i, r))?;
            let &(reg, read) = reads.regs.iter().find(|(r, _)| self.made_of(i, *r, low(width), of))?;
            // An `and` of two registers has 0 where the other one has.
            let (rn, rm) = ((step.word >> 5 & 31) as u8, (step.word >> 16 & 31) as u8);
            let other = if step.word & 0x7fe0_fc00 == 0x0a00_0000 && rn != rm && rn != 31 && rm != 31 { step.x[usize::from(if reg == rn { rm } else { rn })] } else { !0 };
            Some(read & other & !low(width) != 0)
        };
        Self::after(&self.trail, at).iter().copied().find_map(read).unwrap_or(true)
    }

    /// Whether the first step that calculated with the number `of`, which the load at step `at` read in `width` bits, made no more bits than that of it: `(a + b) as i8`.
    pub fn made_no_more(&self, at: usize, of: &Whence, width: u32) -> bool {
        if gone_back() { return false; }
        let of_it = |i: usize| sources(self.steps[i].word, self.steps[i].nzcv).unwrap_or_default().into_iter().any(|r| r != 31 && self.made_of(i, r, low(width), of));
        let first = Self::after(&self.trail, at).iter().copied().find(|&i| calculates(self.steps[i].word) && of_it(i));
        first.and_then(|i| self.trace.parts.get(&i)).is_some_and(|&part| Bits::of(part).width <= width)
    }

    /// `signed_by` for a number that has a sign, with the width that the instruction took it for, from where it starts: 8 bits for `ldrsb` and `sxtb`.
    pub fn sign_width(&self, at: usize, of: &Whence) -> Option<u32> { self.told(at, of).filter(|(signed, ..)| *signed).map(|(_, width, _)| width) }

    /// Whether the bits from `first` to `last` of a register, before step `i`, are the number itself that the load at step `at` read from the bits `own` of memory, or the upper ones of it, with its
    /// highest bit as the last or zeros above it: no step made or changed one of them after the load, none is another number's, and the number doesn't start above the first. It can have been turned
    /// round. x + (x >> 15), without a sign, is how an optimised build rounds an `i16` that it divides by 2, if it is shifted down by one bit after that.
    fn is_itself(&self, i: usize, (reg, first, last): (u8, u32, u32), at: usize, own: &InMemory) -> bool {
        let traced = |bits: u64| self.traces.borrow_mut().entry((i, reg, bits)).or_insert_with(|| std::rc::Rc::new(trace_bits(self.steps, i, reg, bits))).clone();
        let all = traced(low(last + 1) & !low(first));
        if all.inputs.iter().any(|input| input.at != at) || all.fixed.iter().any(|&j| j > at) { return false; }
        let halves = || self.telling.iter().map(|&i| self.steps[i].word).any(|w| matches!(w >> 23 & 0xff, 0b0010_0110 | 0b1010_0110) && w >> 16 & 63 == 1 && w >> 10 & 63 > 1);
        let rounds = |w: u32| w & 0x7fe0_0000 == 0x0b40_0000 && w >> 5 & 31 == w >> 16 & 31 && w >> 10 & 63 == last && halves();
        if !all.trail.iter().all(|&j| j <= at || all.kept.contains(&j) || turns_round(self.steps[j].word) || rounds(self.steps[j].word)) { return false; }
        let top = if all.trail.iter().any(|&j| turns_round(self.steps[j].word)) { own.start + 7 } else { own.end - 1 };
        let (lowest, highest) = (traced(1 << first), traced(1 << last));
        // What lies below it in a register that no step changed since the load is of one number with it: of an `i16`, bits 2 to 15 have its sign.
        let one = all.trail.iter().chain(&all.packed).all(|&j| j <= at);
        !lowest.inputs.is_empty() && (highest.inputs.is_empty() || highest.inputs.iter().any(|input| bits_of(input).contains(&top)))
            && all.inputs.iter().map(bits_of).all(|bits| (one || own.start <= bits.start) && bits.end <= own.end)
    }

    /// The same of a number that the code made at step `at`: nothing calculated with it before step `i`.
    fn is_fixed_itself(&self, i: usize, (reg, first, last): (u8, u32, u32), at: usize) -> bool {
        let all = trace_bits(self.steps, i, reg, low(last + 1) & !low(first));
        all.inputs.is_empty() && has(&all, &Whence::Step(at)) && all.trail.iter().chain(&all.fixed).all(|&j| j <= at || all.kept.contains(&j))
    }

    /// The first instruction that tells knows best: what comes after it has the result. Of a number of 1 or 2 bytes only one tells it that read the number itself: -11072 is an `i16` of
    /// `(n * 3) as i16`, and `n` is 40000. Where one with a sign took such another number, one after it that takes the number itself without a sign doesn't tell either: the program can have both.
    /// With the width that it took it for, and whether it read the number itself.
    fn told(&self, at: usize, of: &Whence) -> Option<(bool, u32, bool)> {
        let steps = self.steps;
        // The bytes that a load with a sign read, where step `i` is one.
        let loads = |i: usize| match decode(steps[i].word) {
            Insn::Load { regs, .. } if sign_extended_width(steps[i].word).is_some() => laid_out(&regs).first().map(|&(r, _, bytes)| (r, 8 * bytes as u32)),
            _ => None,
        };
        // The bits that an instruction read up to `last` of a register, before step `i`, from where the number starts.
        let from_start = |i: usize, reg: u8, last: u32| (0..=last).find(|b| self.made_of(i, reg, 1 << b, of)).map(|start| last + 1 - start);
        if let Some((reg, width)) = loads(at) {
            let own = match reg { Reg::X(r) => from_start(at + 1, r, width - 1), Reg::V(_) => None };
            return Some((true, own.unwrap_or(width), true));
        }
        // It can have been stored on the way, and loaded with its sign for what used it.
        let used = self.last.unwrap_or(at);
        let again = match of {
            Whence::Memory(own) if own.is_empty() => None,
            Whence::Memory(own) => self.loaded_again(at, used, own),
            Whence::Step(_) => Self::after(&self.loads, at).iter().copied().take_while(|&i| i < used).find(|&i| matches!(loads(i), Some((Reg::X(r), width)) if self.made_of(i + 1, r, low(width), of))),
        };
        // What takes 4 bytes tells the sign of a number of as many, whatever was calculated before. A number that the code made or that a text spells is known by its step.
        let short = matches!(of, Whence::Memory(own) if own.end - own.start <= 16);
        let itself = |i: usize, read: [(u32, u32, u32); 2]| read.iter().any(|&(reg, first, last)| reg & 31 != 31 && match of {
            Whence::Memory(own) => self.is_itself(i, ((reg & 31) as u8, first, last), at, own),
            Whence::Step(_) => self.is_fixed_itself(i, ((reg & 31) as u8, first, last), at),
        });
        let proves = |width: u32, itself: bool| itself || match of { Whence::Memory(_) => !short && width >= 32, Whence::Step(_) => true };
        let on = if gone_back() { &[][..] } else { Self::after(&self.telling, at) };
        // Whether an instruction with a sign was passed over, as it read what had been made of the number.
        let mut passed = false;
        let (before, later) = on.split_at(again.map_or(on.len(), |again| on.partition_point(|&i| i < again)));
        for &i in before.iter().chain(&again).chain(later) {
            if Some(i) == again {
                let Some((Reg::X(reg), width)) = loads(i) else { continue };
                // A 0 that a shift put there is not the highest bit of the number.
                let has_highest = short || matches!(of, Whence::Step(_)) || self.made_of(i + 1, reg, 1 << (width - 1), of);
                let itself = has_highest && itself(i + 1, [(reg.into(), 0, width - 1); 2]);
                if has_highest && proves(width, itself) { return Some((true, width, itself)); }
                if !short { return None; }
                passed = true;
                continue;
            }
            let (w, whole) = (steps[i].word, 8 * width_of(steps[i].word) as u32);
            if !destination(w).is_some_and(|rd| self.made_of(i + 1, rd, self.trace.parts.get(&i).copied().unwrap_or(u64::MAX), of)) { continue; }
            let reads = |r: u32, bits: u32| self.made_of(i, (r & 31) as u8, low(bits), of);
            // sbfm and ubfm: an extension, a field, or a shift right by a number. `lsl` is a ubfm too, and says nothing.
            let (immr, imms) = (w >> 16 & 63, w >> 10 & 63);
            // A shift right by whole bytes that leaves out the first of them can only have moved the rest to where it is stored.
            let lowest = match of { Whence::Memory(own) => Whence::Memory(own.start..own.start + 1), Whence::Step(at) => Whence::Step(*at) };
            let dropped = immr > 0 && w >> 23 & 0xff == 0b1010_0110 && self.made_of(i, (w >> 5 & 31) as u8, low(immr), &lowest);
            let told = match w >> 23 & 0xff {
                // The sign is the last of the bits that it read.
                0b0010_0110 => from_start(i, (w >> 5 & 31) as u8, imms).map(|width| (true, width)),
                0b1010_0110 if imms + 1 != immr && !(dropped && immr.is_multiple_of(8)) => {
                    // What takes a number out of a word says nothing of it: the compiler has zeros above one with a sign too, where nothing needs that.
                    if immr > 0 && !dropped { continue; }
                    Some((false, whole))
                }
                _ if w & 0x7fe0_f800 == 0x1ac0_0800 => Some((w >> 10 & 1 == 1, whole)),              // udiv, sdiv
                _ if w & 0x7fe0_f800 == 0x1ac0_2000 && w >> 10 & 1 == 1 => Some((false, whole)),     // lsrv
                _ if w & 0x7fe0_fc00 == 0x1ac0_2800 => Some((true, whole)),                          // asrv
                // smaddl, smsubl: a product of two words, and all of a third register.
                _ if w >> 21 & 0x7ff == 0x4d9 => Some((true, if reads(w >> 5, 32) || reads(w >> 16, 32) { 32 } else { whole })),
                _ if w >> 21 & 0x7ff == 0x4da => Some((true, whole)),                                // smulh
                _ if matches!(w >> 21 & 0x7ff, 0x4dd | 0x4de) => Some((false, whole)),               // umaddl, umsubl, umulh
                _ if w & 0x1fe0_0000 == 0x0b20_0000 && w >> 15 & 1 == 1 && reads(w >> 16, 8 << (w >> 13 & 3)) => Some((true, 8 << (w >> 13 & 3))), // add, sub of sxtb, sxth, sxtw
                _ if w & 0x1f20_0000 == 0x0b00_0000 && w >> 22 & 3 == 2 && reads(w >> 16, 32) => from_start(i, (w >> 16 & 31) as u8, whole - 1).map(|width| (true, width)), // add, sub of asr
                _ => None,
            };
            // The highest bit alone, moved down: `n < 0` is that of an `i16`, and `0 - (n >> 31)`, a mask, has copies of that of a `u32`. It says neither that there is a sign nor that there is none.
            let own = match of { Whence::Memory(own) => (own.end - own.start) as u32, Whence::Step(_) => 0 };
            let highest = || own > 1 && immr + 1 >= own && matches!(w >> 23 & 0xff, 0b0010_0110 | 0b1010_0110) && from_start(i, (w >> 5 & 31) as u8, immr) == Some(own);
            let Some((signed, width)) = told.filter(|_| !highest()) else { continue };
            // The registers that it read a number from, and the first and the last bit of each.
            let last = if matches!(w >> 21 & 0x7ff, 0x4d9 | 0x4dd) { 31 } else { whole - 1 };
            let read = match w >> 23 & 0xff {
                0b0010_0110 | 0b1010_0110 => [(w >> 5, if imms >= immr { immr } else { 0 }, imms); 2],
                _ if w & 0x1fe0_0000 == 0x0b20_0000 => [(w >> 16, 0, (8 << (w >> 13 & 3)) - 1); 2],
                _ if w & 0x1f20_0000 == 0x0b00_0000 => [(w >> 16, imms, whole - 1); 2],
                _ => [(w >> 5, 0, last), (w >> 16, 0, last)],
            };
            let itself = itself(i, read);
            if proves(width, itself) { return Some((signed, width, itself)).filter(|_| signed || !passed); }
            if !short { return None; }
            passed |= signed;
        }
        None
    }
}

/// Whether a word is of those that `Signs::told` has a rule for: an extension or a shift right, a division, a long product, or a sum with one extended.
fn tells_a_sign(w: u32) -> bool {
    matches!(w >> 23 & 0xff, 0b0010_0110 | 0b1010_0110) || matches!(w & 0x7fe0_f800, 0x1ac0_0800 | 0x1ac0_2000 | 0x1ac0_2800) || matches!(w >> 21 & 0x7ff, 0x4d9 | 0x4da | 0x4dd | 0x4de)
        || w & 0x1fe0_0000 == 0x0b20_0000 || w & 0x1f20_0000 == 0x0b00_0000 && w >> 22 & 3 == 2
}

/// Whether some of the number `of` is in what was traced.
fn has(t: &Trace, of: &Whence) -> bool {
    match of {
        Whence::Memory(own) => t.inputs.iter().map(bits_of).any(|b| b.start < own.end && own.start < b.end),
        Whence::Step(at) => t.trail.contains(at) || t.fixed.contains(at) || t.whole.contains(at),
    }
}

/// Whether the word puts the bytes of a register in another order: `rev`, `rev16`, `rev32`.
pub fn turns_round(w: u32) -> bool { w & 0x7fff_0000 == 0x5ac0_0000 && matches!(w >> 10 & 63, 1..=3) }

/// The bytes that the `bits` of `reg` are, just before step `end`, where an instruction turned them round: each one's place in memory, in the order in which the number
/// has them, the highest first. The word that was turned round is a number that nobody wrote. Bytes above them that are the code's zeros, or copies of the number's
/// sign, are not listed.
pub fn turned(steps: &[Step], end: usize, reg: u8, bits: u64) -> Option<Vec<Input>> {
    let all = Bits::of(bits);
    if bits == 0 || !all.first.is_multiple_of(8) || !all.width.is_multiple_of(8) { return None; }
    let (mut of, mut round) = (Vec::<Input>::new(), false);
    // The byte of memory whose last bit the bytes above the number are copies of.
    let mut sign = None;
    for i in (0..all.width / 8).rev() {
        let t = trace_bits(steps, end, reg, 0xff << (all.first + 8 * i));
        if t.end != End::Done || !t.others.is_empty() || !t.compared.is_empty() || constants(steps, &t).iter().any(|c| c.value != 0 || !of.is_empty()) { return None; }
        if t.inputs.is_empty() && of.is_empty() { continue; }
        let extends = |i: usize| steps[i].word & 0x7f80_0000 == 0x1300_0000;
        match t.inputs.as_slice() {
            [bit] if of.is_empty() && bit.width() == 1 && bit.span().0 % 8 == 7 && t.trail.iter().all(|&i| t.kept.contains(&i) || extends(i) || turns_round(steps[i].word)) => {
                if sign.is_some_and(|sign| sign != bit.span().0 / 8) { return None; }
                sign = Some(bit.span().0 / 8);
                continue;
            }
            _ => {}
        }
        if t.trail.iter().any(|i| !t.kept.contains(i) && !turns_round(steps[*i].word)) { return None; }
        round |= t.trail.iter().any(|i| turns_round(steps[*i].word));
        match t.inputs.as_slice() {
            [input] if input.width() == 8 && input.span().0.is_multiple_of(8) && (!of.is_empty() || sign.is_none_or(|sign| sign == input.span().0 / 8)) => of.push(Input { addr: (input.span().0 / 8) as u64, size: 1, float: false, cut: None, ..*input }),
            _ => return None,
        }
    }
    (round && of.len() > 1 && !of.windows(2).all(|p| p[0].addr == p[1].addr + 1)).then_some(of)
}

/// The operands of the steps that computed the value that are such a number, for `Trace::joined`. A step that took some bits out of one, and no whole bytes, had all of it:
/// `ubfx w8, w8, #16, #13` after a `rev` is `ntohs(n) & 0x1fff`.
pub fn turned_operands(steps: &[Step], trace: &Trace) -> Vec<Joined> {
    let mut out: Vec<Joined> = Vec::new();
    // Each operand of a long sum would be traced back over all of it, a byte at a time, for nothing where no step turned bytes of the value round.
    let Some(first) = trace.trail.iter().copied().filter(|&i| turns_round(steps[i].word)).min() else { return out };
    let of_bits = |bits: u64| { let Bits { first, width } = Bits::of(bits); low((first + width).next_multiple_of(8)) & !low(first / 8 * 8) };
    for &at in trace.trail.iter().filter(|i| **i > first && !turns_round(steps[**i].word)) {
        let kept = trace.kept.contains(&at);
        let mut known = |r| known_near(steps, at, r);
        let Some(of) = trace.parts.get(&at).and_then(|&bits| crate::bits::needs(steps[at].word, steps[at].nzcv, &steps[at].x, bits, &mut known)) else { continue };
        for (reg, bits) in of.regs {
            if kept && (of_bits(bits) == bits || !moves_bits(steps[at].word)) { continue; }
            let Some(bytes) = turned(steps, at, reg, of_bits(bits)) else { continue };
            let of: Vec<Input> = trace.inputs.iter().filter(|i| bytes.iter().any(|b| i.addr <= b.addr && b.addr < i.addr + i.size)).copied().collect();
            if out.iter().any(|j| j.of == of) { continue; }
            out.push(Joined { at, reg, bits: low(8 * bytes.len() as u32) << of_bits(bits).trailing_zeros(), of, bytes });
        }
    }
    out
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

thread_local! {
    /// The steps that the walks back of one `explain` may still go, all together. `Budget` counts the instructions that the program is stepped by, and
    /// a walk steps none; it runs in functions that have a window and nothing else.
    static GO_BACK: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

/// From here on the walks may go back `steps`, all together. What was left of those that they had.
pub fn may_go_back(steps: u64) -> u64 { GO_BACK.replace(steps) }

/// Whether they went as far as they may. What a walk said since then is no answer.
pub fn gone_back() -> bool { GO_BACK.get() == 0 }

fn go_back(steps: u64) { GO_BACK.set(GO_BACK.get().saturating_sub(steps)); }

/// How a walk back stands before a step: the bits that it wants of each register, and of memory.
type Wanted = (Vec<(u8, u128)>, Vec<(u64, u64, u128)>);

/// What is known of the addresses of a long row of loads, as those of an array that a loop goes through: the steps of the loads that were asked about, and how the walks stood there from which
/// on they came to a pointer. One that stands the same comes to the same pointer, and need not go there.
#[derive(Default)]
pub struct Pointers { asked: HashSet<u64>, seen: HashSet<(u64, Wanted)> }

/// More places in memory than this are no pointer's and index's.
const PLACES_WANTED: usize = 8;

impl Pointers {
    /// Whether the walk back for `seed` from step `end`, of a window that starts at `k0`, comes to where one was that came to a pointer. And how it stood on its way there, for `came_to_one`, if
    /// it turns out that it does by itself: until something other than the way to a pointer was met. An address with a base of the code's, the stack or a comparison in it can be something else
    /// than a pointer though its rest comes to one, so none is compared after that.
    pub fn met(&mut self, steps: &[Step], k0: u64, end: usize, seed: &[Live]) -> (bool, Vec<(u64, Wanted)>) {
        let (mut s, mut stood) = (Slice::default(), Vec::new());
        for l in seed { s.want_all(l.reg, span(l.lo, l.hi)); }
        let mut i = end;
        // The first that is asked about has nothing to meet, and is where the next one can.
        let mut met = false;
        loop {
            let nothing_left = s.live.is_empty() && s.mem.is_empty();
            if nothing_left || s.mem.len() > PLACES_WANTED || !s.bases.is_empty() || !s.others.is_empty() || s.selected { break; }
            if i == end || self.asked.contains(&(k0 + i as u64)) {
                let mut mem: Vec<(u64, u64, u128)> = s.mem.iter().map(|m| (m.addr, m.size, m.of.bits)).collect();
                mem.sort_unstable();
                stood.push((k0 + i as u64, (s.live.iter().map(|(&k, of)| (k, all(of))).collect(), mem)));
                met = stood.last().is_some_and(|here| self.seen.contains(here));
            }
            if met || i == 0 || gone_back() { break; }
            i -= 1;
            if s.step(steps, i).is_err() { break; }
        }
        go_back((end - i) as u64);
        self.asked.insert(k0 + end as u64);
        if met { self.seen.extend(std::mem::take(&mut stood)); }
        (met, stood)
    }

    /// The walk that `stood` there came to a pointer.
    pub fn came_to_one(&mut self, stood: Vec<(u64, Wanted)>) { self.seen.extend(stood); }
}

/// Trace `seed` back from just before step `end`: the registers hold what they held after step `end - 1`. To trace the
/// value an instruction at step `i` computed, pass `i + 1` and the register it wrote, so that step `i` is in the trail.
pub fn trace_back(steps: &[Step], end: usize, seed: &[Live]) -> Trace {
    let mut s = Slice::default();
    for l in seed { s.want_all(l.reg, span(l.lo, l.hi)); }
    Trace { seed: seed.to_vec(), ..s.back(steps, end) }
}

/// `trace_back` of some of the bits of a general register.
pub fn trace_bits(steps: &[Step], end: usize, reg: u8, bits: u64) -> Trace { trace_some(steps, end, Reg::X(reg), bits.into()) }

/// The same of any register.
pub fn trace_some(steps: &[Step], end: usize, reg: Reg, bits: u128) -> Trace {
    let mut s = Slice::default();
    s.want_all(reg, bits);
    s.back(steps, end)
}

/// The same, where the loads `by_code`, each a step and a register, read what the code had put there before the window.
pub fn trace_by_code(steps: &[Step], end: usize, reg: Reg, bits: u128, by_code: HashSet<(usize, u8)>) -> Trace {
    let mut s = Slice { by_code, ..Slice::default() };
    s.want_all(reg, bits);
    s.back(steps, end)
}

/// Where a trace ends before memory that nothing in the window wrote: at what the steps `numbers` left in their registers, each a number that the value was made of, and
/// at the memory that the loads `entries` read, whatever wrote it.
#[derive(Clone, Default)]
pub struct Ends { pub numbers: HashSet<usize>, pub entries: HashSet<usize> }

/// `trace_by_code` that ends at `ends` too.
pub fn trace_to(steps: &[Step], end: usize, reg: Reg, bits: u128, by_code: HashSet<(usize, u8)>, ends: Ends) -> Trace {
    let mut s = Slice { by_code, ends, ..Slice::default() };
    s.want_all(reg, bits);
    s.back(steps, end)
}

/// `trace_back` that ends at `ends` too.
pub fn trace_back_to(steps: &[Step], end: usize, seed: &[Live], ends: Ends) -> Trace {
    let mut s = Slice { ends, ..Slice::default() };
    for l in seed { s.want_all(l.reg, span(l.lo, l.hi)); }
    Trace { seed: seed.to_vec(), ..s.back(steps, end) }
}

/// Whether the `bits` of `reg` just before step `end`, which a store then wrote at `place`, had been read from there and were not changed since: the step of
/// the load that read them. Otherwise how their trace ended, which is `Done` where they were made on the way or came from another place.
pub fn put_back(steps: &[Step], end: usize, reg: Reg, bits: u128, place: &Input) -> Result<usize, End> {
    let mut s = Slice::default();
    s.want_all(reg, bits);
    for i in (0..end.min(steps.len())).rev() {
        if s.live.is_empty() && s.mem.is_empty() || s.trail.iter().any(|i| !s.kept.contains(i)) { return Err(End::Done); }
        if [&s.fixed, &s.bases, &s.others, &s.zeros].into_iter().any(|made| !made.is_empty()) { return Err(End::Done); }
        match s.step(steps, i) {
            Ok(()) => {}
            Err(Stop::Wrote) => return Err(End::Unfollowed { at: i }),
            Err(Stop::MayHave) => return Err(End::Unknown { at: i }),
        }
        if s.live.is_empty() && matches!(decode(steps[i].word), Insn::Load { .. }) {
            let mut read = s.mem.iter().map(|m| m.runs(&s.mem));
            let one = read.next().filter(|_| read.next().is_none());
            if matches!(one.as_deref(), Some([(_, input)]) if input.is_at(place)) { return Ok(i); }
        }
    }
    // Read from another place, and from where the value there came is not asked.
    Err(if s.live.is_empty() { End::Done } else { End::Window(Vec::new()) })
}

/// How many of the words that `word_of` can find are asked about.
const WORDS_MAX: usize = 8;

/// The word that `part`, an input of `trace`, was taken out of where a SIMD&FP register loaded it with what lies beside it, as one does to copy a block: the
/// address and the size of what a general register was given of the block. `None` where none was, or where that was not all of one piece.
pub fn word_of(steps: &[Step], trace: &Trace, part: &Part) -> Option<(u64, u64)> {
    trace.words.iter().rev().take(WORDS_MAX).find_map(|&(i, r, bytes)| {
        let t = trace_bits(steps, i + 1, r, low(8 * bytes as u32));
        let copied = t.end == End::Done && [&t.trail, &t.packed, &t.fixed, &t.bases, &t.others, &t.zeros].iter().all(|made| made.is_empty());
        let &[Input { addr, size, at, .. }] = t.inputs.as_slice() else { return None };
        let holds = addr <= part.input.addr && part.input.addr + part.input.size <= addr + size;
        (copied && size == bytes && at == part.input.at && holds).then_some((addr, size))
    })
}

/// The bits of the general registers, and of the bytes of memory, that `trace_back` still wants at the window's start. `None` when it stopped.
#[cfg(test)]
#[allow(clippy::type_complexity)]
pub fn wanted_at_start(steps: &[Step], end: usize, reg: u8, wanted: u64) -> Option<(Vec<(u8, u64)>, Vec<(u64, u8)>)> {
    let mut s = Slice::default();
    s.want_all(Reg::X(reg), wanted.into());
    for i in (0..end).rev() { s.step(steps, i).ok()?; }
    let memory = s.mem.iter().flat_map(|m| (0..m.size).map(|b| (m.addr + b, (m.of.bits >> (8 * b)) as u8))).collect();
    Some((s.live.iter().filter(|(k, _)| **k < 31).map(|(&k, of)| (k, all(of) as u64)).collect(), memory))
}

/// Registers share one map: 0..=30 for X, 32..=63 for V. 31 is the stack pointer or the zero register and is never wanted.
fn key(r: Reg) -> u8 { match r { Reg::X(n) => n, Reg::V(n) => 32 + n } }
fn reg(k: u8) -> Reg { if k < 32 { Reg::X(k) } else { Reg::V(k - 32) } }

/// Bits `8 * lo..8 * hi` of a register or of memory: bytes `lo..hi`.
pub(crate) fn span(lo: u64, hi: u64) -> u128 { if lo >= hi || lo >= 16 { 0 } else { u128::MAX >> (128 - 8 * hi.min(16)) >> (8 * lo) << (8 * lo) } }

/// The runs of bytes that have one of `bits`, from the lowest.
fn runs(bits: u128) -> Vec<(u64, u64)> {
    let has = |k: u64| k < 16 && bits & span(k, k + 1) != 0;
    (0..16).filter(|&lo| has(lo) && (lo == 0 || !has(lo - 1))).map(|lo| (lo, (lo..=16).find(|&hi| !has(hi)).unwrap_or(16))).collect()
}

/// Bits of a register or of memory that are wanted. They are of operand `of` of a step that ran later, or of what the trace was asked about, and lie `up`
/// places higher in it than here. Two operands are two numbers though they lie side by side in one register, and one that was read in two halves is one.
#[derive(Clone, Copy, Debug)]
struct Piece { bits: u128, of: usize, up: i32 }

/// The bits of all of them.
fn all(pieces: &[Piece]) -> u128 { pieces.iter().fold(0, |bits, p| bits | p.bits) }

/// Memory a load read: `size` bytes at `addr`, into one register at step `at`, and the bits `of` them that nothing seen so far explains. `gone`: those that a
/// store did. `number`: it went into a SIMD&FP register that arithmetic read as a number, which a store of that register passes on to the register that was
/// stored.
#[derive(Clone, Copy)]
struct Pend { addr: u64, size: u64, at: usize, of: Piece, gone: u128, number: bool }

impl Pend {
    /// Those of its bits that lie in `lo..hi`.
    fn within(&self, lo: u64, hi: u64) -> u128 {
        let end = self.addr.saturating_add(self.size);
        if end <= lo || self.addr >= hi { 0 } else { self.of.bits & span(lo.saturating_sub(self.addr), hi.min(end) - self.addr) }
    }

    /// Its bits in runs, as inputs with the place of each run's first bit in the operand. What lies between two of them is the operand's too, unless a store
    /// wrote it after what was read here, or the operand had another of the pieces `all` there.
    fn runs(&self, all: &[Pend]) -> Vec<(i64, Input)> {
        let others = all.iter().filter(|m| m.of.of == self.of.of).fold(0, |bits, m| bits | shifted(m.of.bits, m.of.up - self.of.up)) & !self.of.bits;
        let (mut runs, mut left) = (Vec::new(), self.of.bits);
        while left != 0 {
            let first = left.trailing_zeros();
            let above = (self.gone | others) & !(u128::MAX >> (127 - first));
            let mine = if above == 0 { left } else { left & (u128::MAX >> (128 - above.trailing_zeros())) };
            let end = 128 - mine.leading_zeros();
            left &= !mine;
            let (lo, hi) = (first / 8, end.div_ceil(8));
            let cut = (first % 8 != 0 || end % 8 != 0).then_some(Bits { first: first % 8, width: end - first });
            let whole = cut.is_none() && u64::from(hi - lo) == self.size;
            let input = Input { addr: self.addr.wrapping_add(lo.into()), size: (hi - lo).into(), at: self.at, float: whole && self.is_float(), cut };
            runs.push((i64::from(first) + i64::from(self.of.up), input));
        }
        runs
    }

    fn is_float(&self) -> bool { self.number && (self.size == 4 || self.size == 8) }
}

/// The instruction cannot be followed: it wrote what is followed, or nothing says whether it did.
#[derive(Clone, Copy)]
enum Stop { Wrote, MayHave }

#[derive(Default)]
struct Slice {
    /// Register key to the bits of it that are wanted, by operand.
    live: BTreeMap<u8, Vec<Piece>>,
    /// The operands: the step that read each, the register and the bits of it. `None` for what the trace was asked about.
    operands: Vec<Option<(usize, u8, u64)>>,
    /// Those that a step computed another operand of.
    of: HashMap<usize, usize>,
    /// The two of a step that puts numbers beside each other, where either can have a bit there: which of them has is known when all is traced (`beside`).
    either: Vec<Either>,
    /// Those whose bits were another's too, and were not followed for themselves.
    absorbed: Vec<usize>,
    /// Those that were all ones where an `and` had them as one of its two, and 0 where a subtraction took the other from them.
    neutral: Vec<usize>,
    /// The loads, and the register of each, that read what the code had put there.
    by_code: HashSet<(usize, u8)>,
    /// Where it ends early (`trace_to`), the numbers that were reached and the operands that they are, and the memory of the entries.
    ends: Ends,
    numbers: Vec<Take>,
    given: Vec<usize>,
    entries: Vec<Pend>,
    loads: Vec<usize>,
    /// The steps that filled a SIMD&FP register with a constant, and the operands that it is.
    filled: Vec<(usize, Vec<usize>)>,
    /// The bits of memory that a store explained, by the first of them, and the step.
    puts: Vec<(usize, u64, u128)>,
    /// What was wanted of the result of each step of `trail`.
    made: HashMap<usize, Vec<Piece>>,
    /// SIMD&FP registers whose wanted bytes were moved into a general register as a number.
    number: BTreeSet<u8>,
    mem: Vec<Pend>,
    trail: Vec<usize>,
    parts: HashMap<usize, u64>,
    fixed: Vec<usize>,
    whole: Vec<usize>,
    packed: Vec<usize>,
    kept: Vec<usize>,
    joins: Vec<usize>,
    taken: Vec<Take>,
    passed: Vec<Take>,
    stays: Vec<usize>,
    sets: Vec<Take>,
    aside: Vec<usize>,
    words: Vec<(usize, u8, u64)>,
    bases: Vec<usize>,
    others: Vec<usize>,
    compared: Vec<usize>,
    zeros: Vec<usize>,
    cleared: Vec<usize>,
    /// A select that was followed took its side by the flags, which no step has set yet, going back.
    selected: bool,
    chosen: bool,
}

/// Operand `it` of the step `at`, which makes operand `of` of it and of another. If the other has no bits where this one has, this one's first bit is at place `up`
/// of that. `value`: the bits that it had.
#[derive(Clone, Copy)]
struct Either { at: usize, of: usize, it: usize, up: i32, value: u128 }

/// `bits` moved `by` places up or, negative, down.
fn shifted(bits: u128, by: i32) -> u128 { if by.unsigned_abs() >= 128 { 0 } else if by >= 0 { bits << by } else { bits >> -by } }

/// The first of `bits` of the bytes at `addr`, as a bit of memory, and the bits from that one on.
fn in_memory(addr: u64, bits: u128) -> (u64, u128) { (addr.wrapping_mul(8).wrapping_add(bits.trailing_zeros().into()), bits >> bits.trailing_zeros().min(127)) }

impl Slice {
    /// Go back from just before step `end`, and no further than step `from`, until nothing is wanted: the step that it stopped at, where it could not go on. With no more steps
    /// left (`GO_BACK`) it goes nowhere.
    fn walk(&mut self, steps: &[Step], end: usize, from: usize) -> Option<(usize, Stop)> {
        let end = end.min(steps.len());
        if gone_back() { return None; }
        let (mut i, mut stopped) = (end, None);
        // Nothing wanted and no memory left to explain: the rest of the window cannot change the answer.
        while i > from && !(self.live.is_empty() && self.mem.is_empty()) {
            i -= 1;
            if let Err(stop) = self.step(steps, i) { stopped = Some((i, stop)); break; }
        }
        go_back((end - i.min(end)) as u64);
        stopped
    }

    /// Go back from just before step `end` until nothing is wanted.
    fn back(mut self, steps: &[Step], end: usize) -> Trace {
        let asked = self.live.keys().next().filter(|_| self.live.len() == 1).and_then(|&k| if let Reg::X(r) = reg(k) { Some(r) } else { None });
        let stopped = self.walk(steps, end, 0);
        let how = match stopped {
            Some((at, Stop::Wrote)) => End::Unfollowed { at },
            Some((at, Stop::MayHave)) => End::Unknown { at },
            None if self.live.is_empty() => End::Done,
            None => End::Window(self.live.iter().flat_map(|(&k, wanted)| runs(all(wanted)).into_iter().map(move |(lo, hi)| Live { reg: reg(k), lo, hi })).collect()),
        };
        let float = matches!(how, End::Unfollowed { at } if scalar_float(steps[at].word));
        Trace { float, asked, from: end.min(steps.len()), ..self.finish(steps, how) }
    }

    /// One more operand: `bits` of `reg` are one number. `read`: the step that read them.
    fn want_operand(&mut self, reg: Reg, bits: u128, read: Option<(usize, u8, u64)>) {
        if bits == 0 { return; }
        self.operands.push(read);
        self.want(key(reg), Piece { bits, of: self.operands.len() - 1, up: -(bits.trailing_zeros() as i32) });
    }

    fn want_all(&mut self, reg: Reg, bits: u128) { self.want_operand(reg, bits, None) }

    fn want(&mut self, k: u8, mut p: Piece) {
        if k < 32 { p.bits &= span(0, 8); }
        if k == 31 || p.bits == 0 { return; }
        let have = self.live.entry(k).or_default();
        if let Some(q) = have.iter_mut().find(|q| (q.of, q.up) == (p.of, p.up)) { q.bits |= p.bits; return; }
        // A number that another one has all of is no number of its own beside it: the value was made of the one.
        if have.iter().any(|q| q.bits & p.bits == p.bits) { self.absorbed.push(p.of); return; }
        self.absorbed.extend(have.iter().filter(|q| q.bits & p.bits == q.bits).map(|q| q.of));
        have.retain(|q| q.bits & p.bits != q.bits);
        // Two that share bits are one number, which was read twice: `add w8, w8, w8, lsl #1`.
        if let Some(i) = have.iter().position(|q| q.bits & p.bits != 0) {
            let q = have.swap_remove(i);
            self.absorbed.extend([p.of, q.of]);
            return self.want_operand(reg(k), q.bits | p.bits, None);
        }
        have.push(p);
    }

    /// The bits of register `k` that are wanted, which then are no more.
    fn take(&mut self, k: u8) -> Option<(u128, Vec<Piece>)> { self.live.remove(&k).map(|of| (all(&of), of)) }

    /// Step `i` gives register `r` a word of `bytes` bytes.
    fn given_word(&mut self, i: usize, r: Reg, bytes: u64) {
        let Reg::X(n) = r else { return };
        let all = span(0, bytes);
        if self.live.get(&n).map(|of| self::all(of)).is_some_and(|wanted| wanted & all != 0 && wanted & all != all) { self.words.push((i, n, bytes)); }
    }

    /// Step `i` filled the lowest `filled` bytes of a register with a value and the rest with zeros: where any of those are `wanted`, it made them.
    fn zeros_above(&mut self, wanted: u128, filled: u64, i: usize) {
        if wanted & !span(0, filled) != 0 { self.cleared.push(i); }
    }

    /// A lane is moved: what was wanted of the bytes it was written to is wanted of the ones it was read from, and what the instruction left as it was
    /// is still wanted of the register.
    fn lane_moved(&mut self, m: &LaneMove, i: usize) {
        let (rd, rn, size) = (key(m.rd), key(m.rn), u64::from(m.size));
        let Some((wanted, of)) = self.take(rd) else { return };
        let number = self.number.remove(&rd);
        let lane = span(0, size);
        let from = 8 * i32::from(m.from);
        let (mut left, mut moved) = (0, 0);
        for p in of {
            // What is asked for of the lane, where the lane is in the register, and the bits that stay as they were.
            let lanes: Vec<(u32, u128)> = match m.fills {
                Fills::Lane(at) => { left |= p.bits & !(lane << (8 * at)); self.want(rd, Piece { bits: p.bits & !(lane << (8 * at)), ..p }); vec![(at.into(), p.bits >> (8 * at) & lane)] }
                Fills::Every(filled) => (0..filled).step_by(m.size.into()).map(|at| (at.into(), p.bits >> (8 * at) & lane)).collect(),
                Fills::Low => vec![(0, p.bits & lane)],
                // Above the lane are copies of its last bit.
                Fills::Signed(width) => vec![(0, p.bits & lane | if p.bits & span(size, width.into()) != 0 { 1 << (8 * size - 1) } else { 0 })],
            };
            for (at, bits) in lanes {
                moved |= bits;
                self.want(rn, Piece { bits: bits << from, up: p.up + 8 * at as i32 - from, ..p });
            }
        }
        // How many bytes the instruction fills with the lane before the zeros above.
        let filled = match m.fills { Fills::Lane(_) => 16, Fills::Every(filled) => filled, Fills::Low => m.size, Fills::Signed(width) => width };
        self.zeros_above(wanted, filled.into(), i);
        // A copy of a register that was read as a number was too.
        if number && left != 0 { self.number.insert(rd); }
        if number && moved != 0 && matches!(m.rn, Reg::V(_)) { self.number.insert(rn); }
    }

    /// The store at step `i` wrote `lo..hi` from `reg`: it explains the wanted memory it covers, and what it wrote is now wanted of `reg`.
    fn explain(&mut self, lo: u64, hi: u64, reg: Reg, i: usize) {
        for mut m in std::mem::take(&mut self.mem) {
            let covered = m.within(lo, hi);
            if covered != 0 {
                m.of.bits &= !covered;
                m.gone |= covered;
                let (first, put) = in_memory(m.addr, covered);
                self.puts.push((i, first, put));
                // The zero register wrote zeros, a constant: `want` takes no interest in register 31.
                let (bits, up) = if m.addr >= lo { (covered << (8 * (m.addr - lo)), -8 * (m.addr - lo) as i32) } else { (covered >> (8 * (lo - m.addr)), 8 * (lo - m.addr) as i32) };
                self.want(key(reg), Piece { bits, up: m.of.up + up, ..m.of });
                if reg == Reg::X(31) && self.zeros.last() != Some(&i) { self.zeros.push(i); }
                if m.number && matches!(reg, Reg::V(_)) { self.number.insert(key(reg)); }
            }
            if m.of.bits != 0 { self.mem.push(m); }
        }
    }

    /// Whether any pending load read memory in `lo..hi`.
    fn follows(&self, lo: u64, hi: u64) -> bool { self.mem.iter().any(|m| m.within(lo, hi) != 0) }

    /// A load or store that updates its base register computes it, from itself.
    fn base_updated(&mut self, insn: &Insn, base: u8, i: usize) {
        if writes_back(insn) && base != 31 && self.live.contains_key(&base) {
            self.trail.push(i);
            self.want_operand(Reg::X(base), span(0, 8), None);
        }
    }

    fn step(&mut self, steps: &[Step], i: usize) -> Result<(), Stop> {
        let step = &steps[i];
        let w = step.word;
        let insn = decode(w);
        if let Some(reg) = destination(w).filter(|_| self.ends.numbers.contains(&i)) {
            if let Some((bits, of)) = self.take(reg) {
                self.numbers.push(Take { at: i, reg, bits: bits as u64 });
                self.given.extend(of.iter().map(|p| p.of));
            }
        }
        match &insn {
            Insn::Load { regs, base, .. } => {
                let laid = laid_out(regs);
                if laid.iter().any(|&(r, _, _)| self.live.contains_key(&key(r))) {
                    let ea = effective_address(&insn, &step.x).ok_or(Stop::Wrote)?;
                    let signed = sign_extended_width(w);
                    self.loads.push(i);
                    for (r, o, b) in laid {
                        self.given_word(i, r, b);
                        let Some((wanted, of)) = self.take(key(r)) else { continue };
                        let number = self.number.remove(&key(r)) && matches!(r, Reg::V(_));
                        if self.by_code.contains(&(i, key(r))) { continue; }
                        self.zeros_above(wanted, signed.unwrap_or(b), i);
                        // Above the bytes the load fills are zeros, or for a sign-extending load copies of the last bit, up to the width of the register it
                        // fills (a `w` register is 4 bytes, and its upper half is zero).
                        for p in of {
                            let sign = signed.is_some_and(|width| p.bits & span(b, width) != 0);
                            let of = Piece { bits: p.bits & span(0, b) | if sign { 1 << (8 * b - 1) } else { 0 }, ..p };
                            if of.bits != 0 {
                                // The last store that explained these bits put them back where this read them, and what was done to the others in between took nothing out.
                                let (first, read) = in_memory(ea.wrapping_add(o), of.bits);
                                if let Some(&(put, ..)) = self.puts.iter().rfind(|p| (p.1, p.2) == (first, read)) { self.taken.retain(|t| t.at > put); }
                                let read = Pend { addr: ea.wrapping_add(o), size: b, at: i, of, gone: 0, number };
                                if self.ends.entries.contains(&i) { self.entries.push(read); } else { self.mem.push(read); }
                            }
                        }
                    }
                }
                self.base_updated(&insn, *base, i);
            }
            Insn::Store { regs, base, .. } => {
                if !self.mem.is_empty() {
                    let ea = effective_address(&insn, &step.x).ok_or(Stop::MayHave)?;
                    for (r, o, b) in laid_out(regs) {
                        let lo = ea.wrapping_add(o);
                        self.explain(lo, lo.saturating_add(b), r, i);
                    }
                }
                self.base_updated(&insn, *base, i);
            }
            Insn::Mov { rd, rm, bytes } => {
                let bytes = u64::from(*bytes);
                if matches!(rm, Reg::V(_)) { self.given_word(i, *rd, bytes); }
                if let Some((wanted, of)) = self.take(key(*rd)) {
                    let number = self.number.remove(&key(*rd));
                    // Register 31 is the stack pointer in `add Rd, sp, #0`, and the zero register in `fmov d0, xzr`.
                    if *rm == Reg::X(31) { if matches!(rd, Reg::V(_)) { self.zeros.push(i) } else { self.others.push(i) } }
                    // Bytes of `rd` above the ones the move copies are zero.
                    self.zeros_above(wanted, bytes, i);
                    for p in of { self.want(key(*rm), Piece { bits: p.bits & span(0, bytes), ..p }); }
                    // Moving a float register into an integer one reads it as a number, and so does a copy of one that was.
                    if matches!(rm, Reg::V(_)) && (number || matches!(rd, Reg::X(_))) && self.live.contains_key(&key(*rm)) {
                        self.number.insert(key(*rm));
                    }
                }
            }
            Insn::Other => {
                if let Some(m) = lane_move(w) { self.given_word(i, m.rd, m.size.into()); self.lane_moved(&m, i); return Ok(()); }
                // A word that writes memory the trace is following cannot be stepped past: the bytes it wrote are the ones a later load read, and no
                // older store explains them. Memory the trace is not following is none of its business.
                let may_have = match memory_effect(step, steps.get(i + 1)) {
                    Effect::Nothing => false,
                    Effect::Wrote(lo, hi) => if self.follows(lo, hi) { return Err(Stop::Wrote) } else { false },
                    Effect::MayHave(lo, hi) => self.follows(lo, hi),
                    Effect::Anywhere => !self.mem.is_empty(),
                };
                // The kernel answers in x0 and x1; nothing else of the registers is its to change.
                let call = w & 0xffe0_001f == 0xd400_0001;
                // `negs w9, w8` that a select reads the flags of: all of the number decided which side it took, whatever bits of the result are followed.
                let all_of_it = self.selected && sets_flags(w);
                self.selected &= !all_of_it;
                for (k, mut of) in self.live.clone() {
                    if all_of_it && k < 32 && computes_x(w, k) {
                        let (whole, it) = (low(width_of(w) as u32 * 8), self.operands.len());
                        self.operands.push(None);
                        self.of.insert(it, of[0].of);
                        of = vec![Piece { bits: whole.into(), of: it, up: 0 }];
                    }
                    let wanted = all(&of);
                    if k >= 32 {
                        if vector_constant(w) && w & 31 == u32::from(k - 32) {
                            // A literal or a zero has no source: it is a constant in the code, like a `movz`.
                            self.live.remove(&k);
                            self.number.remove(&k);
                            self.trail.push(i);
                            self.filled.push((i, of.iter().map(|p| p.of).collect()));
                        } else if wanted & written_v(w, k - 32) != 0 {
                            return Err(Stop::Wrote);
                        }
                    } else if computes_x(w, k) {
                        let mut known = once(|r| known_at(steps, i, r, &self.by_code));
                        // What each operand of a later step that is in the result was made of, by itself.
                        let mut made = Vec::with_capacity(of.len());
                        for p in &of { made.push(needs(w, step.nzcv, &step.x, p.bits as u64, &mut known).ok_or(Stop::Wrote)?); }
                        let multiplied = of.iter().all(|p| adds_product_at(w, p.bits.trailing_zeros(), &mut known));
                        drop(known);
                        self.live.remove(&k);
                        let (stack, flag) = (reads_stack_pointer(w), select_of_flag(w));
                        let selects = w & 0x1fe0_0000 == 0x1a80_0000;
                        (self.selected, self.chosen) = (self.selected | selects, self.chosen | selects);
                        let (straight, packed) = (made.iter().all(|m| m.straight), made.iter().any(|m| m.packed));
                        // An address built from a constant in the code is not arithmetic on a value, and nor is an instruction that did nothing to the bits
                        // that are followed: it changed another field of the register.
                        if is_base(w) { self.bases.push(i); } else if !straight { self.trail.push(i); self.parts.insert(i, wanted as u64); self.made.insert(i, of.clone()); }
                        if made.iter().any(|m| m.fixed) && !stack && !flag {
                            self.fixed.push(i);
                            if made.iter().all(|m| m.regs.is_empty()) { self.whole.push(i); }
                        }
                        if packed { self.packed.push(i); }
                        let handed: Vec<Option<i32>> = of.iter().zip(&made).map(|(p, m)| m.handed(p.bits as u64)).collect();
                        if handed.iter().all(Option::is_some) {
                            self.kept.push(i);
                            let mut read = made.iter().flat_map(|m| &m.regs);
                            let one = read.next().and_then(|&(reg, bits)| read.try_fold(bits, |all, &(r, bits)| (r == reg).then_some(all | bits)).map(|bits| Take { at: i, reg, bits }));
                            if one.is_none() && made.iter().any(|m| !m.regs.is_empty()) { self.joins.push(i); }
                            self.passed.extend(one);
                            if made.iter().all(|m| m.takes) && handed.iter().flatten().all(|&up| up <= 0) { self.taken.extend(one); }
                        } else if handed.iter().zip(&made).all(|(up, m)| up.is_some() || m.joined()) {
                            self.kept.push(i);
                            self.joins.push(i);
                        } else if handed.iter().any(Option::is_some) && handed.iter().zip(&made).all(|(up, m)| up.is_some() || m.regs.is_empty()) {
                            // It handed one number on and cleared the place of another beside it.
                            self.kept.push(i);
                        } else if of.iter().zip(&made).all(|(p, m)| p.bits & 1 == 0 && m.reads.iter().all(|r| r.bits.trailing_zeros() >= p.bits.trailing_zeros() || shifts_to(w, r.reg, p.bits.trailing_zeros()) || multiplied && is_factor(w, r.reg))) {
                            self.aside.push(i);
                        }
                        if made.iter().all(|m| matches!(m.reads.as_slice(), [r] if r.moved == Some(0))) {
                            self.stays.push(i);
                            // The copies of a sign are no bits of `sbfm`'s own.
                            let read = made.iter().flat_map(|m| &m.reads).fold(0, |all, r| all | r.bits);
                            let bits = wanted as u64 & !read;
                            if bits != 0 && w >> 23 & 0xff != 0b0010_0110 { self.sets.extend(made.iter().flat_map(|m| &m.reads).next().map(|r| Take { at: i, reg: r.reg, bits })); }
                        }
                        if stack || flag { self.others.push(i); }
                        if flag { self.compared.push(i); }
                        let and = w >> 24 & 0x1f == 0x0a && matches!(w >> 29 & 3, 0 | 3) && w >> 21 & 1 == 0;
                        let minus = w >> 24 & 0x5f == 0x4b && (w >> 21 & 1 == 0 || w >> 22 & 3 == 0);
                        for (p, m) in of.iter().zip(made) {
                            let two = m.reads.len() == 2;
                            for r in m.reads {
                                match r.moved {
                                    Some(up) => self.want(r.reg, Piece { bits: r.bits.into(), up: p.up + up, ..*p }),
                                    None => {
                                        let it = self.operands.len();
                                        self.of.insert(it, p.of);
                                        let had = step.x[usize::from(r.reg)] & r.bits;
                                        if two && (and && had == r.bits || minus && had == 0 && u32::from(r.reg) == w >> 5 & 31) { self.neutral.push(it); }
                                        if let Some(up) = r.alone { self.either.push(Either { at: i, of: p.of, it, up: p.up + up + r.bits.trailing_zeros() as i32, value: u128::from((step.x[usize::from(r.reg)] & r.bits) >> r.bits.trailing_zeros()) }); }
                                        self.want_operand(Reg::X(r.reg), r.bits.into(), Some((i, r.reg, r.bits)));
                                    }
                                }
                            }
                        }
                    } else if (call && k < 2) || written_otherwise(steps, i, k) {
                        // It wrote the register in a way this has no rule for; if its value changed, something did.
                        return Err(Stop::Wrote);
                    }
                }
                if may_have { return Err(Stop::MayHave); }
            }
        }
        Ok(())
    }

    /// Where a step puts two numbers together, and either could have a bit wherever the other has for all that the code near it says, what they came from can say more.
    /// One that came from no memory and is 0 there is nothing: the zeros above a word that was saved on the stack in between, or a member that the code has as 0.
    /// Then the other one was handed on. And two that were loaded, neither with a bit where the other has one, were put beside each other, as the halves of a
    /// number are that was read in two.
    fn beside(&mut self, steps: &[Step]) {
        if self.either.is_empty() { return; }
        let of = std::mem::take(&mut self.of);
        // An operand that has data in it, or in what it was made of.
        let mut data: HashSet<usize> = HashSet::new();
        for mut o in self.mem.iter().map(|m| m.of.of).chain(self.absorbed.iter().chain(&self.given).copied()) { while data.insert(o) { match of.get(&o) { Some(&p) => o = p, None => break } } }
        let mut pairs: HashMap<(usize, usize), Vec<Either>> = HashMap::new();
        for e in &self.either { pairs.entry((e.at, e.of)).or_default().push(*e); }
        // The bits of one that was loaded and is as it was, where they are in the number that the two make. All others of its bits are 0.
        let made: HashSet<usize> = of.values().chain(&self.absorbed).copied().collect();
        let mut read: HashMap<usize, u128> = HashMap::new();
        for m in &self.mem { *read.entry(m.of.of).or_insert(0) |= shifted(m.of.bits, m.of.up); }
        let loaded = |e: Either| {
            let bits = read.get(&e.it).copied().unwrap_or(0);
            (!made.contains(&e.it) && e.value & !bits == 0).then(|| shifted(bits, e.up))
        };
        let (mut gone, mut alone): (HashSet<usize>, HashMap<usize, (usize, i32)>) = (HashSet::new(), HashMap::new());
        let mut kept: HashSet<usize> = self.kept.iter().copied().collect();
        for (&(at, _), pair) in &pairs {
            let &[a, b] = pair.as_slice() else { continue };
            // A sum of two of the code's numbers has both, and the 0 too: all that is known of the value is what it was made of.
            if steps[at].word >> 24 & 0x1f == 0x0b && a.up == b.up && ![a, b].iter().any(|e| data.contains(&e.it)) { continue; }
            let none = |e: Either| e.value == 0 && !data.contains(&e.it);
            let of_both = [a, b];
            let left = match (none(a), none(b)) {
                (true, false) => { gone.insert(a.it); &of_both[1..] }
                (false, true) => { gone.insert(b.it); &of_both[..1] }
                (false, false) if loaded(a).is_some_and(|x| loaded(b).is_some_and(|y| x & y == 0)) => &of_both[..],
                _ => continue,
            };
            alone.extend(left.iter().map(|e| (e.it, (e.of, e.up))));
            kept.insert(at);
            if left.len() == 2 { self.joins.push(at); }
        }
        if alone.is_empty() { return; }
        self.kept = kept.into_iter().collect();
        self.kept.sort_unstable_by(|a, b| b.cmp(a));
        for of in self.mem.iter_mut().map(|m| &mut m.of).chain(self.made.values_mut().flatten()) { while let Some(&(p, up)) = alone.get(&of.of) { (of.of, of.up) = (p, of.up + up); } }
        // An operand is numbered after the one that it is part of, so what is gone is known of that one first.
        let mut parts: Vec<(usize, usize)> = of.into_iter().collect();
        parts.sort_unstable();
        for (o, p) in parts { if gone.contains(&p) { gone.insert(o); } }
        self.made.retain(|i, pieces| {
            let had = pieces.len();
            pieces.retain(|p| !gone.contains(&p.of));
            if pieces.len() < had { self.parts.insert(*i, all(pieces) as u64); }
            had == 0 || !pieces.is_empty()
        });
        let (made, filled) = (&self.made, &self.filled);
        let of_none = |i: &usize| filled.iter().any(|(at, of)| at == i && of.iter().all(|o| gone.contains(o)));
        for list in [&mut self.trail, &mut self.fixed] { list.retain(|i| if self.parts.contains_key(i) { made.contains_key(i) } else { !of_none(i) }); }
    }

    fn finish(mut self, steps: &[Step], end: End) -> Trace {
        self.mem.append(&mut self.entries);
        let in_frame = |m: &&Pend| self.neutral.contains(&m.of.of) && !self.absorbed.contains(&m.of.of) && matches!(decode(steps[m.at].word), Insn::Load { base: 29 | 31, .. });
        let register = |m: &Pend| {
            let insn = decode(steps[m.at].word);
            let (Insn::Load { regs, .. }, ea) = (&insn, effective_address(&insn, &steps[m.at].x)?) else { return None };
            laid_out(regs).into_iter().find(|&(_, o, b)| (ea.wrapping_add(o), b) == (m.addr, m.size)).map(|(r, ..)| Spilled { at: m.at, reg: key(r), addr: m.addr, size: m.size })
        };
        let masks = self.mem.iter().filter(in_frame).filter_map(register).collect();
        if end == End::Done { self.beside(steps); }
        let mut memory = HashMap::new();
        for (at, bits) in self.mem.iter().flat_map(|m| (0..m.size).map(|b| (m.addr.wrapping_add(b), (m.of.bits >> (8 * b)) as u8))) {
            if bits != 0 { *memory.entry(at).or_insert(0) |= bits; }
        }
        // The pieces of each operand, with what their loads read. Those that lie side by side in memory, in its order, are one piece.
        let mut pieces: BTreeMap<usize, Vec<(i64, Part)>> = BTreeMap::new();
        let mut of_one: HashMap<usize, Vec<Pend>> = HashMap::new();
        for m in &self.mem { of_one.entry(m.of.of).or_default().push(*m); }
        for m in &self.mem {
            let parts = m.runs(&of_one[&m.of.of]).into_iter().map(|(place, input)| (place, Part { input, addr: m.addr, size: m.size, float: m.is_float() }));
            pieces.entry(m.of.of).or_default().extend(parts);
        }
        for of in pieces.values_mut() { *of = side_by_side(std::mem::take(of)); }
        // Memory loaded twice with nothing written between is one input, named by the later load: a store between would have explained the later one, and a
        // system call between ends the trace. So is one that has all of another in it.
        let mut order: Vec<Part> = pieces.values().flatten().map(|(_, part)| *part).collect();
        order.sort_by_key(|p| std::cmp::Reverse(p.input.at));
        // By where each starts, with where it ends and its place in `order`. None has all of another, so the one that starts next ends later.
        let mut kept: BTreeMap<u128, (u128, usize)> = BTreeMap::new();
        for (place, p) in order.iter().enumerate() {
            let (lo, hi) = p.input.span();
            if kept.range(..=lo).next_back().is_some_and(|(_, &(end, _))| hi <= end) { continue; }
            while let Some((&from, _)) = kept.range(lo..).next().filter(|(_, (end, _))| *end <= hi) { kept.remove(&from); }
            kept.insert(lo, (hi, place));
        }
        let is_found = |i: &Input| kept.get(&i.span().0).is_some_and(|&(_, place)| order[place].input == *i);
        let joined = pieces.iter().filter_map(|(&of, parts)| {
            let (&Some((at, reg, bits)), true) = (self.operands.get(of)?, parts.len() > 1) else { return None };
            let of: Vec<Input> = parts.iter().map(|(_, p)| p.input).collect();
            of.iter().all(is_found).then(|| Joined { at, reg, bits, of, bytes: Vec::new() })
        }).collect();
        let mut places: Vec<usize> = kept.values().map(|&(_, place)| place).collect();
        places.sort_unstable();
        let found: Vec<Part> = places.into_iter().map(|place| order[place]).collect();
        let cut = found.iter().filter(|p| (p.input.addr, p.input.size) != (p.addr, p.size) || p.input.cut.is_some()).copied().collect();
        let apart = self.made.iter().filter_map(|(&i, of)| {
            let mut each: BTreeMap<usize, u64> = BTreeMap::new();
            for p in of { *each.entry(p.of).or_insert(0) |= p.bits as u64; }
            (each.len() > 1).then(|| (i, each.into_values().collect()))
        }).collect();
        let Slice { trail, parts, fixed, whole, packed, kept, joins, taken, passed, stays, sets, aside, words, bases, others, compared, chosen, zeros, cleared, numbers, loads, .. } = self;
        Trace { inputs: found.iter().map(|p| p.input).collect(), cut, joined, apart, memory, trail, parts, fixed, whole, packed, kept, joins, taken, passed, stays, sets, masks, aside, words, bases, others, compared, chosen, zeros, cleared, numbers, loads, float: false, seed: Vec::new(), asked: None, from: 0, end }
    }
}

/// The pieces of one operand, each with the place of its first bit in it, where those that lie side by side both in it and in memory are one: a number that was
/// read in two halves. No more than 8 bytes of them, which a number has. A piece of several loads is named by the first of them, before which nothing wrote
/// any of it, and what one of them read is not a word that has it all.
fn side_by_side(mut pieces: Vec<(i64, Part)>) -> Vec<(i64, Part)> {
    pieces.sort_by_key(|(place, p)| (*place, std::cmp::Reverse(p.input.at)));
    let mut out: Vec<(i64, Part)> = Vec::new();
    for (place, p) in pieces {
        if let Some((first, have)) = out.last_mut() {
            let ((lo, hi), (from, to)) = (have.input.span(), p.input.span());
            let in_order = from >= lo && (from - lo) as i64 == place - *first;
            if in_order && to <= hi { continue; }
            if in_order && from <= hi && to - lo <= 64 {
                let (start, end) = (lo / 8, to.div_ceil(8));
                let cut = (lo % 8 != 0 || to % 8 != 0).then_some(Bits { first: (lo % 8) as u32, width: (to - lo) as u32 });
                let input = Input { addr: start as u64, size: (end - start) as u64, at: have.input.at.min(p.input.at), float: false, cut };
                let one = (have.addr, have.size) == (p.addr, p.size);
                *have = if one { Part { input, ..*have } } else { Part { input, addr: input.addr, size: input.size, float: false } };
                continue;
            }
        }
        out.push((place, p));
    }
    out
}

/// How many registers `known_before` goes through to say what the code makes of one, and how far it looks back for the instruction that filled each.
const KNOWN_DEPTH: usize = 4;
const KNOWN_STEPS: usize = 64;

/// Whether the word can write general register `r`, by the places it names registers in: most words cannot, and need not be decoded to know it. Data processing
/// writes the first of them, and a load or a store of a pair can write the register after one that it names.
pub(crate) fn names(w: u32, r: u8) -> bool {
    let named = |at: u32| (w >> at & 31) as u8;
    match w >> 25 & 0xf {
        0b1000 | 0b1001 | 0b0101 | 0b1101 | 0b0111 | 0b1111 => named(0) == r,
        _ => [0, 5, 10, 16].iter().any(|&at| named(at) == r || named(at) | 1 == r) || r == 30 && links(w),
    }
}

/// `of`, asked once of each register. A rule can ask for an operand several times, and each time is a look back at what filled it.
fn once(mut of: impl FnMut(u8) -> Known) -> impl FnMut(u8) -> Known {
    let mut had: Vec<(u8, Known)> = Vec::new();
    move |r| match had.iter().find(|(reg, _)| *reg == r) { Some(&(_, k)) => k, None => { let k = of(r); had.push((r, k)); k } }
}

/// What the code makes of general register `r` just before step `i`: a mask that was put in it, the zeros above a byte that was loaded. Nothing where what
/// filled it is not near, or not known.
fn known_before(steps: &[Step], i: usize, r: u8, depth: usize, by_code: &HashSet<(usize, u8)>) -> Known {
    let unknown = Known::default();
    if depth == 0 { return unknown; }
    for j in (i.saturating_sub(KNOWN_STEPS)..i).rev() {
        let step = &steps[j];
        let w = step.word;
        if !names(w, r) && steps[j + 1].x[usize::from(r)] == step.x[usize::from(r)] { continue; }
        let insn = decode(w);
        match &insn {
            Insn::Load { base, .. } | Insn::Store { base, .. } if writes_back(&insn) && *base == r => return unknown,
            Insn::Load { regs, .. } => if let Some(&(_, bytes)) = regs.iter().find(|(x, _)| *x == Reg::X(r)) {
                let there = if by_code.contains(&(j, r)) { Known::word(steps[j + 1].x[usize::from(r)]) } else { unknown };
                return there.within(8 * sign_extended_width(w).unwrap_or(u64::from(bytes)) as u32);
            },
            Insn::Store { .. } => {}
            Insn::Mov { rd, rm, bytes } => if *rd == Reg::X(r) {
                let from = match rm { Reg::X(m) if *m != 31 => known_before(steps, j, *m, depth - 1, by_code), _ => unknown };
                return from.within(8 * u32::from(*bytes));
            },
            Insn::Other if lane_move(w).is_some_and(|m| m.rd == Reg::X(r)) => return unknown,
            Insn::Other if computes_x(w, r) => return known_of(w, step.nzcv, &mut once(|m| known_before(steps, j, m, depth - 1, by_code))),
            Insn::Other => if written_otherwise(steps, j, r) { return unknown; },
        }
    }
    unknown
}

/// The same for an operand of step `i`. A mask that a build without optimisation made in more steps, and kept in the frame between them, is traced: it says how wide the
/// number is that it took out (`u64::MAX >> (64 - BITS)`).
fn known_at(steps: &[Step], i: usize, r: u8, by_code: &HashSet<(usize, u8)>) -> Known {
    let known = known_before(steps, i, r, KNOWN_DEPTH, by_code);
    let (word, bits) = (steps[i].word, 8 * width_of(steps[i].word) as u32);
    let is_mask = || and_of_two(word).is_some_and(|(rn, rm)| r == rn || r == rm) && is_cut(steps[i].x[usize::from(r)] & low(bits), bits).is_some();
    if known.zeros | known.ones == u64::MAX || !is_mask() { return known; }
    let mask = trace_bits(steps, i, r, low(bits));
    if mask.end == End::Done && by_the_code(&mask) { Known::word(steps[i].x[usize::from(r)]) } else { known }
}

/// The same, with no load whose number is known to be the code's.
pub(crate) fn known_near(steps: &[Step], i: usize, r: u8) -> Known { known_at(steps, i, r, &HashSet::new()) }

/// The registers of an `and` or `ands` of two, as they are.
fn and_of_two(word: u32) -> Option<(u8, u8)> {
    let (rn, rm) = ((word >> 5 & 31) as u8, (word >> 16 & 31) as u8);
    (word & 0x1fe0_fc00 == 0x0a00_0000 && matches!(word >> 29 & 3, 0 | 3) && rn != rm && rn != 31 && rm != 31).then_some((rn, rm))
}

/// For a load that fills the bytes above those it reads with the sign of the value (`ldrsb`, `ldrsh`, `ldrsw`, `ldpsw`),
/// how many bytes the register it fills has: 4 for a `w` register, whose upper half is zero, and 8 for an `x` register.
pub(crate) fn sign_extended_width(word: u32) -> Option<u64> {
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

/// Whether the word sets the condition flags: `adds`, `subs`, `ands`, `bics`, `adcs` and `sbcs`, `cmp` and its family among them, `ccmp`, and a float compare.
fn sets_flags(w: u32) -> bool {
    let sum = matches!(w >> 24 & 0x1f, 0x0b | 0x11) || w & 0x1fe0_fc00 == 0x1a00_0000;
    let logical = w >> 24 & 0x1f == 0x0a || w >> 23 & 0x3f == 0b10_0100;
    sum && w >> 29 & 1 == 1 || logical && w >> 29 & 3 == 3 || w & 0x3fe0_0410 == 0x3a40_0000 || w & 0xff20_fc07 == 0x1e20_2000 || w & 0xff20_0c10 == 0x1e20_0400
}

/// Whether the word reads the condition flags: a branch or a select by one, a compare that is made by one, and a sum with the carry.
fn reads_flags(w: u32) -> bool {
    w & 0xff00_0010 == 0x5400_0000 || w & 0x1fe0_0000 == 0x1a80_0000 || w & 0x3fe0_0410 == 0x3a40_0000 || w & 0x1fe0_fc00 == 0x1a00_0000
}

/// The steps after a sum among which one that asks for its flags is looked for.
const FLAGS_NEAR: usize = 4;

/// Whether the code asked for the flags that step `i` set beside the number that it computed: whether that was more than the register holds, or 0. Or it compared all of the
/// register with what it had added to: a sum of 4 bytes that is less was more than those hold. All of the register is the number then, as the flags go by all of it.
pub(crate) fn flags_are_read(steps: &[Step], i: usize) -> bool {
    let near = steps.iter().skip(i + 1).take(FLAGS_NEAR);
    let (word, is) = (steps[i].word, |s: &Step, r: u32, n: u64| r != 31 && (s.x[r as usize] ^ n) & low(32) == 0);
    // subs w8, w8, w9 of the sum w8 and the w9 that it added to, and then b.lo or b.hs
    let compared = near.clone().zip(steps.iter().skip(i + 2)).any(|(s, then)| {
        s.word & 0xffe0_fc00 == 0x6b00_0000 && then.word & 0xff00_001e == 0x5400_0002 && result(steps, i).is_some_and(|sum| is(s, s.word >> 5 & 31, sum))
            && is(s, s.word >> 16 & 31, steps[i].x[(word >> 5 & 31) as usize])
    });
    if compared && word >> 31 == 0 && adds_up(word) && word >> 5 & 31 != 31 { return true; }
    sets_flags(steps[i].word) && destination(steps[i].word).is_some() && near.map(|s| s.word).find(|&w| sets_flags(w) || reads_flags(w)).is_some_and(reads_flags)
}

/// The bytes of the number that a saturating sum left all ones in at step `i`, `csinv w8, w8, wzr, eq`, as the sum in the select's other register was more than they hold. The code has no such number. Only in
/// unoptimised code does it say that: an `if` is a branch there, and `? :` in C chooses between numbers that were loaded.
pub(crate) fn saturated(steps: &[Step], i: usize) -> Option<u64> {
    let (step, sum) = (steps.get(i)?, (steps.get(i)?.word >> 5 & 31) as u8);
    if step.word & 0x7fff_0c00 != 0x5a9f_0000 || sum == 31 || !constant_word(step.word, step.nzcv) { return None; }
    let at = (i.saturating_sub(FLAGS_NEAR)..i).rev().find(|&j| destination(steps[j].word) == Some(sum))?;
    let word = steps[at].word;
    // add, and not sub, of a register or of a number
    if !matches!(word >> 24 & 0x5f, 0x0b | 0x11) { return None; }
    if sets_flags(word) { return Some(width_of(word)); }
    // subs w9, w8, w8, uxtb or uxth: whether the sum is more than its lowest 1 or 2 bytes
    let same = 0x6b20_0000 | u32::from(sum) << 16 | u32::from(sum) << 5;
    steps[at + 1..i].iter().find(|s| s.word & 0xffff_dfe0 == same).map(|s| 1 + u64::from(s.word >> 13 & 1))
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

/// Whether the word is a return from a function, with a signed address or without (`ret`, `retaa`, `retab`).
pub fn returns(word: u32) -> bool { word & 0xffff_fc1f == 0xd65f_0000 || word & 0xffff_fbff == 0xd65f_0bff }

/// Whether the word is a branch with link, which writes the link register.
pub fn links(word: u32) -> bool {
    word & 0xfc00_0000 == 0x9400_0000 || word & 0xffff_fc1f == 0xd63f_0000 || word & 0xfeff_f800 == 0xd63f_0800
}

/// Whether the word is `fcvtzs` or `fcvtzu` to a fixed-point number in a general register, which `computes_x` does not know.
fn to_fixed_point(w: u32) -> bool { w & 0x7f3e_0000 == 0x1e18_0000 }

/// Whether step `i`, for which neither `decode` nor `computes_x` has a rule, wrote general register `r`: by its word, or because the register changed.
pub(crate) fn written_otherwise(steps: &[Step], i: usize, r: u8) -> bool {
    let (step, w) = (&steps[i], steps[i].word);
    let changed = steps.get(i + 1).is_some_and(|next| next.x[usize::from(r)] != step.x[usize::from(r)]);
    changed || loads_x(w, r) || to_fixed_point(w) && w & 31 == u32::from(r) || r == 30 && links(w)
}

/// Whether the `size` bytes at `at`, in a register that step `i` filled, are a number that is whole in the lowest `filled` of them: above those the step left
/// zeros, or copies of the last bit.
pub(crate) fn widened(steps: &[Step], i: usize, at: Loc, filled: u64, size: u64) -> bool {
    if filled >= size { return true; }
    if filled == 0 { return false; }
    // Above what is moved or loaded into a SIMD&FP register are zeros.
    let Reg::X(r) = at.reg else { return true };
    let Some(left) = steps.get(i + 1).map(|next| next.x[usize::from(r)] >> (8 * at.off)) else { return false };
    let above = (left & byte_mask(size)) >> (8 * filled);
    above == 0 || above == byte_mask(size - filled) && left >> (8 * filled - 1) & 1 == 1
}

/// What a step did that left the bytes that are followed as they were.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Moved {
    /// It moved them, all or, where it widened a number, fewer: from there.
    From(Loc, u64),
    /// It computed them, they were not together before it, or the number that they are a part of was another: a mask and a sum can change that and leave them as
    /// they were.
    Computed,
    /// It cut them out of a number, and they are all that it kept of that.
    Cut,
    /// It dropped or changed what lay beside them, and nothing says whether that was of one number with them, or it kept more of the number than they are.
    Unclear,
}

/// Where the `size` bytes at `to`, which step `i` wrote, were before it. `plain`: a later step had zeros above them (`zeros_above`).
pub(crate) fn moved(steps: &[Step], i: usize, to: Loc, size: u64, plain: bool) -> Moved {
    let step = &steps[i];
    let m = if let Insn::Mov { rm, bytes, .. } = decode(step.word) {
        Move { from: Loc { reg: rm, off: to.off }, filled: u64::from(bytes).saturating_sub(to.off), beside: false, drops: true }
    } else if let Some(m) = lane_move(step.word) {
        let lane = u64::from(m.size);
        let (off, beside) = match m.fills {
            Fills::Lane(at) => match to.off.checked_sub(at.into()) { Some(off) => (off, true), None => return Moved::Computed },
            Fills::Every(filled) => if to.off < filled.into() { (to.off % lane, true) } else { return Moved::Computed },
            Fills::Low | Fills::Signed(_) => (to.off, false),
        };
        Move { from: Loc { reg: m.rn, off: u64::from(m.from) + off }, filled: lane.saturating_sub(off), beside, drops: true }
    } else {
        let Some(m) = field_moved(steps, i, to, size) else { return made(steps, i, to, size) };
        m
    };
    // Register 31 is the stack pointer here, whose value is an address, or the zero register.
    if m.from.reg == Reg::X(31) { return Moved::Computed; }
    if !widened(steps, i, to, m.filled, size) || m.beside && m.filled < size { return made(steps, i, to, size); }
    let (from, kept) = (m.from, size.min(m.filled));
    let plain = plain || zeros_above(steps, i, to, m.filled, size);
    // What lay below them. Of a step that took them down they are the upper part of a number, or one that lay above another.
    let below = below(steps, i, from, kept).filter(|_| from.off > to.off);
    match below { None | Some(Beside::Another) => {} Some(Beside::Same) => return Moved::Cut, _ => return Moved::Unclear }
    if from.off == to.off {
        let how = changed(steps, i, (from, to), kept, span(0, from.off) as u64);
        if how != Moved::From(from, kept) { return how; }
    }
    if m.same_number(steps, i, to, size, plain) { return Moved::From(from, kept); }
    if m.beside || m.drops { return dropped(steps, i, from, to, (kept, m.filled), plain); }
    changed(steps, i, (from, to), kept, !(span(0, from.off + m.filled) as u64))
}

/// What step `i` did to the number in the `kept` bytes that it handed on from `from` to `to`, where it changed some of the bits `others` that lay beside those: it
/// made another number where they are of one, and none where it changed another.
fn changed(steps: &[Step], i: usize, (from, to): (Loc, Loc), kept: u64, others: u64) -> Moved {
    let handed = Moved::From(from, kept);
    let (Reg::X(r), Reg::X(rd)) = (from.reg, to.reg) else { return handed };
    // Where it moved them, everything beside them is somewhere else.
    let others = if from.off == to.off { others & (steps[i].x[usize::from(r)] ^ steps[i + 1].x[usize::from(rd)]) } else { others };
    if others == 0 { return handed; }
    let beside = if others < span(0, from.off + 1) as u64 { below(steps, i, from, kept) } else { Some(beside(steps, i, r, span(from.off, from.off + kept) as u64, others)) };
    match beside {
        None | Some(Beside::Another) => handed,
        Some(Beside::Same) => Moved::Computed,
        _ => if only_moves(steps, i) { Moved::Unclear } else { Moved::Computed },
    }
}

/// What step `i` did where the `size` bytes that it left at `to` were not together before it, or not as they are. One that calculates made a number of them. So did
/// one that only moves bits where it put them together, or moved them up; and where it took them out of a register that has more, only if that was one number.
fn made(steps: &[Step], i: usize, to: Loc, size: u64) -> Moved {
    let step = &steps[i];
    let (Reg::X(rd), only_moves) = (to.reg, only_moves(steps, i)) else { return Moved::Computed };
    let bits = span(to.off, to.off + size) as u64;
    let made_of = |known: &mut dyn FnMut(u8) -> Known| needs(step.word, step.nzcv, &step.x, bits, known);
    let Some(of) = made_of(&mut |r| known_near(steps, i, r)) else { return Moved::Computed };
    // Zeros that the registers it read had by the code were there before it, and are its own only where it makes them whatever those hold.
    let logical = step.word >> 24 & 0x1f == 0b0_1010;
    let by_code = |&(r, bits): &(u8, u64)| { let Known { zeros, ones } = known_near(steps, i, r); bits & !(zeros | ones) == 0 };
    if (only_moves || logical) && of.regs.iter().all(by_code) && steps.get(i + 1).is_some_and(|next| next.x[usize::from(rd)] & bits == 0)
        && made_of(&mut |_| Known { zeros: 0, ones: 0 }).is_none_or(|of| !of.regs.is_empty()) { return Moved::Unclear; }
    if !only_moves { return Moved::Computed; }
    let (&[(r, own)], false) = (of.regs.as_slice(), of.fixed) else { return Moved::Computed };
    let first = own.trailing_zeros();
    if of.reads.iter().any(|read| read.moved.is_some_and(|up| i64::from(first) + i64::from(up) > 8 * to.off as i64)) { return Moved::Computed; }
    // The lowest of them that lie together, and what lies below those and above them, in as many bits as the instruction has.
    let end = first + (own >> first).trailing_ones();
    let all = if step.word >> 31 == 1 { u64::MAX } else { u64::from(u32::MAX) };
    let of = |others: u64| {
        let t = trace_bits(steps, i, r, others);
        let nothing = others == 0 || t.end == End::Done && by_the_code(&t) && step.x[usize::from(r)] & others == 0;
        (!nothing).then(|| beside(steps, i, r, own & low(end), others))
    };
    match [of(all & low(first)), of(all & !own & !low(end))] {
        [None, None] => Moved::Computed,
        sides if sides.contains(&Some(Beside::Same)) => Moved::Computed,
        _ => Moved::Unclear,
    }
}

/// Whether step `i` only moves bits, masks them or puts them in: a bitfield instruction, `extr`, `movk`, a reversal, or `and`, `orr` or `bic` with a constant.
fn only_moves(steps: &[Step], i: usize) -> bool {
    let (w, both) = (steps[i].word, steps[i].word >> 29 & 3);
    let constant = |at: u32| { let r = (w >> at & 31) as u8; r == 31 || { let Known { zeros, ones } = known_near(steps, i, r); zeros | ones == u64::MAX } };
    match w >> 23 & 0x3f {
        0b10_0100 => both != 2,
        0b10_0101 => both == 3,
        0b10_0110 | 0b10_0111 => true,
        _ if w >> 24 & 0x1f == 0b0_1010 => both != 2 && (constant(5) || constant(16)),
        _ => w & 0x7fff_f000 == 0x5ac0_0000,
    }
}

/// The same for a step that handed the lowest `filled` bytes at `from` on to `to`, among them the `size` that are followed, and dropped what lay above those: a
/// copy where that is another number, and no copy where it was one with them.
fn dropped(steps: &[Step], i: usize, from: Loc, to: Loc, (size, filled): (u64, u64), plain: bool) -> Moved {
    let Reg::X(r) = from.reg else { return Moved::From(from, size) };
    let was = steps[i].x[usize::from(r)] >> (8 * from.off);
    let upper = !(span(0, from.off + filled) as u64);
    // Nothing was there to drop: it put bits of its own above the number.
    if nothing_above(was, from.off, filled, plain) { return changed(steps, i, (from, to), size, upper); }
    // What it kept are the same bits in both registers.
    let kept = was & byte_mask(filled);
    match beside(steps, i, r, span(from.off, from.off + size) as u64, upper) {
        Beside::Another => Moved::From(from, size),
        Beside::Same if nothing_above(kept, to.off, size, plain) => Moved::Cut,
        _ => Moved::Unclear,
    }
}

/// Whether nothing says which step made the bytes that are followed, the `size` at `from`, of which the store at step `i` wrote a register's first `bytes`: that
/// held more beside them, of one number with them. A store of fewer bytes than the register has is as silent as a load that reads fewer than were stored: a cast
/// and a sum that is too large for its type are the same instruction. What the store itself dropped has to be known to be another number.
pub(crate) fn cut_in_memory(steps: &[Step], i: usize, from: Loc, (size, bytes): (u64, u64), plain: bool) -> bool {
    let more = |filled: u64| above_after(steps, i, from, (size, filled), plain);
    more(bytes - from.off).is_some_and(|a| a != Beside::Another) || more(size) == Some(Beside::Same) || below(steps, i, from, size) == Some(Beside::Same)
}

/// Whether the register that step `i - 1` left the `size` followed bytes at `at` in holds more beside them that can be of one number with them: a step after it
/// changed that number, or took a part of it.
pub(crate) fn cut_later(steps: &[Step], i: usize, at: Loc, size: u64, plain: bool) -> bool {
    i < steps.len() && [above_after(steps, i, at, (size, size), plain), below(steps, i, at, size)].iter().flatten().any(|a| *a != Beside::Another)
}

/// What lies below the `size` bytes at `at` of a register, just before step `i`, is of. `None` for the lowest of it, and for bytes that the code put there, a field
/// that it set or the zeros above a number: the step that put them there made them, whatever lies below. A number that was calculated of constants is one all the same.
fn below(steps: &[Step], i: usize, at: Loc, size: u64) -> Option<Beside> {
    let (Reg::X(r), 1..) = (at.reg, at.off) else { return None };
    let own = span(at.off, at.off + size) as u64;
    let t = trace_bits(steps, i, r, own);
    // Above what a `w` register holds an addition puts zeros, as every other step does.
    let calculated = |i: &usize| adds_up(steps[*i].word) && t.parts.get(i).is_none_or(|bits| bits & low(8 * width_of(steps[*i].word) as u32) != 0);
    (t.end != End::Done || !by_the_code(&t) || t.trail.iter().any(calculated)).then(|| beside(steps, i, r, own, span(0, at.off) as u64))
}

/// Whether the number in the `filled` bytes at `at`, which step `i` filled, has its highest bit set and zeros above it up to the `size` that are followed: it is no
/// number below zero, and ones above it in the register that it is from were not its sign.
pub(crate) fn zeros_above(steps: &[Step], i: usize, at: Loc, filled: u64, size: u64) -> bool {
    let (Reg::X(r), true) = (at.reg, filled < size && filled > 0) else { return false };
    steps.get(i + 1).is_some_and(|next| (next.x[usize::from(r)] >> (8 * at.off) & byte_mask(size)) >> (8 * filled - 1) == 1)
}

/// What lies above the `filled` bytes at `at` of a register, just before step `i`, is of, for the lowest `size` of those. `None` where it is nothing: zeros, or
/// the number's sign.
fn above_after(steps: &[Step], i: usize, at: Loc, (size, filled): (u64, u64), plain: bool) -> Option<Beside> {
    let Reg::X(r) = at.reg else { return None };
    if r == 31 || at.off + filled >= 8 || nothing_above(steps[i].x[usize::from(r)] >> (8 * at.off), at.off, filled, plain) { return None; }
    Some(beside(steps, i, r, span(at.off, at.off + size) as u64, !(span(0, at.off + filled) as u64)))
}

/// The bytes that a step moved together: where the lowest of them was, and how many there are. `beside`: what is above them came from elsewhere, so another
/// number lies there. `drops`: the step leaves there nothing of what was above them.
struct Move { from: Loc, filled: u64, beside: bool, drops: bool }

impl Move {
    /// Whether the number at `to` after step `i` was the same number before it.
    fn same_number(&self, steps: &[Step], i: usize, to: Loc, size: u64, plain: bool) -> bool {
        // What a SIMD&FP register held is not known.
        let Reg::X(r) = self.from.reg else { return true };
        let was = steps[i].x[usize::from(r)] >> (8 * self.from.off);
        // What is above it now is another number, and nothing of what this one had there.
        if self.beside { return nothing_above(was, self.from.off, self.filled, plain); }
        let is = match to.reg { Reg::X(r) => steps[i + 1].x[usize::from(r)] >> (8 * to.off), Reg::V(_) => was & byte_mask(self.filled) };
        was == is || match (below_zero(was, self.from.off, self.filled), below_zero(is, to.off, self.filled)) {
            (Some(false), Some(_)) | (Some(true), Some(true)) => true,
            // A register's 32 bits, which are moved without the sign that was above them.
            (Some(true), Some(false)) => size <= self.filled && to.off + self.filled == 4 && !plain,
            _ => false,
        }
    }
}

/// Whether the number in the lowest `filled` bytes of `n`, which starts at byte `off` of its register, is below zero there: copies of its last bit are above it,
/// up to where 2, 4 or 8 bytes end. `Some(false)` where zeros are, and `None` for anything else.
fn below_zero(n: u64, off: u64, filled: u64) -> Option<bool> {
    let above = n & !byte_mask(filled);
    if above == 0 { return Some(false); }
    let copies = n >> (8 * filled - 1) & 1 == 1 && [2, 4, 8].iter().any(|end| *end > off + filled && above == byte_mask(end - off) & !byte_mask(filled));
    copies.then_some(true)
}

/// Whether nothing but zeros is above the number in the lowest `filled` bytes of `n`, or its sign, which one that is `plain` does not have.
fn nothing_above(n: u64, off: u64, filled: u64, plain: bool) -> bool { below_zero(n, off, filled).is_some_and(|below| !(below && plain)) }

/// `moved` for a general register that integer data processing wrote: a field put beside others, an extension, or a mask or a sum that leaves the lowest bytes as
/// they are, or a part that is taken down out of the word. What a comparison or a shift by a register chose is a step of its own.
fn field_moved(steps: &[Step], i: usize, to: Loc, size: u64) -> Option<Move> {
    let step = &steps[i];
    if !matches!(to.reg, Reg::X(r) if computes_x(step.word, r)) || step.word >> 24 & 0x1f == 0b1_1010 { return None; }
    let known = |r| known_near(steps, i, r);
    let made_of = |lo, hi| needs(step.word, step.nzcv, &step.x, span(lo, hi) as u64, &mut |r| known(r));
    // As many as it moved together, or where it widened the number 4, 2 or 1 of those that are followed.
    (1..=8 - to.off).rev().filter(|n| *n >= size || [4, 2, 1].contains(n)).find_map(|n| {
        let of = made_of(to.off, to.off + n).filter(|of| of.handed(span(to.off, to.off + n) as u64).is_some())?;
        let &[(reg, bits)] = of.regs.as_slice() else { return None };
        let off = u64::from(bits.trailing_zeros() / 8);
        if u128::from(bits) != span(off, off + n) { return None; }
        // Above them the step makes zeros, or copies of the last bit.
        if n < size && !made_of(to.off + n, to.off + size)?.regs.iter().all(|&of| of == (reg, 1 << (8 * (off + n) - 1))) { return None; }
        let above = made_of(to.off + n, 8)?.regs;
        let nothing = step.x[usize::from(reg)].checked_shr(8 * (off + n) as u32).unwrap_or(0) == 0;
        let drops = above.iter().all(|&of| of == (reg, 1 << (8 * (off + n) - 1)));
        // A mask or a constant in a register is no other number; the one that `movk` has is.
        let another = |&(r, bits): &(u8, u64)| { let Known { zeros, ones } = known(r); r != reg && bits & !(zeros | ones) != 0 };
        let movk = step.word & 0x7f80_0000 == 0x7280_0000;
        let beside = (movk || above.iter().any(another)) && (nothing || above.iter().all(|(r, _)| *r != reg));
        Some(Move { from: Loc { reg: Reg::X(reg), off }, filled: n, beside, drops })
    })
}

/// The bits of SIMD&FP register `r` that a word writes which `decode` does not know: the bytes it leaves as they were are not its.
pub(crate) fn written_v(w: u32, r: u8) -> u128 {
    let lane = |first: u8, size: u8| span(first.into(), u64::from(first) + u64::from(size));
    if let Some(s) = structures(w) {
        if !s.load || r.wrapping_sub((w & 31) as u8) & 31 >= s.regs { return 0; }
        return s.lane.map_or(span(0, 16), |(first, size)| lane(first, size));
    }
    if (w & 31) as u8 != r { return 0; }
    if let Some(LaneMove { rd: Reg::V(_), fills: Fills::Lane(first), size, .. }) = lane_move(w) { return lane(first, size); }
    // A literal load, or data processing. fcmp and fccmp have flag bits where the others name a register, and a conversion to an integer or a fixed-point
    // number names a general one.
    let literal = w & 0x3f00_0000 == 0x1c00_0000;
    let compares = w & 0xff20_fc07 == 0x1e20_2000 || w & 0xff20_0c00 == 0x1e20_0400;
    let computes = (w >> 25) & 7 == 7 && !compares && !computes_x(w, r) && !to_fixed_point(w);
    if !literal && !computes { return 0; }
    // The narrowing words fill the lower half and zero the upper, or with bit 30 set (`xtn2`) fill the upper and leave the lower: xtn, sqxtun, sqxtn and
    // uqxtn, fcvtn, fcvtxn and bfcvtn; addhn, raddhn, subhn and rsubhn; and the shifts right by an immediate (`shrn`) that narrow.
    let narrows = w & 0x9f3e_0c00 == 0x0e20_0800 && matches!((w >> 12) & 0x1f, 0b10010 | 0b10100 | 0b10110)
        || w & 0x9f20_0c00 == 0x0e20_0000 && matches!((w >> 12) & 0xf, 0b0100 | 0b0110)
        || w & 0x9f80_e400 == 0x0f00_8400 && (w >> 19) & 0xf != 0;
    if narrows && (w >> 30) & 1 == 1 { span(8, 16) } else { span(0, 16) }
}

/// What an instruction `decode` does not know writes to memory.
pub(crate) enum Effect {
    Nothing,
    /// These bytes, by the registers before the instruction.
    Wrote(u64, u64),
    /// These bytes or none: the instruction can fail, and nothing says whether it did.
    MayHave(u64, u64),
    /// Some memory or none, and where is not known: a system call, or a word this has no rule for.
    Anywhere,
}

/// Whether a store that can fail wrote, by the registers after it. An exclusive store has a status, 0 when it wrote; `cas` and `casp` leave what they read in
/// the registers they compare with, which are then what they were when it was equal. `None` where the register is the zero register, which keeps neither.
fn succeeded(step: &Step, next: Option<&Step>) -> Option<bool> {
    let (w, rs) = (step.word, ((step.word >> 16) & 31) as usize);
    let compares = (w >> 21) & 1 == 1 && ((w >> 23) & 1 == 1 || w >> 31 == 0);
    let pair = compares && (w >> 23) & 1 == 0;
    let last = if pair { rs + 1 } else { rs };
    let after = next.filter(|_| last < 31)?;
    if !compares { return Some(after.x[rs] as u32 == 0); }
    let mask = byte_mask(if pair { 4 << ((w >> 30) & 1) } else { 1 << (w >> 30) });
    Some((rs..=last).all(|r| (after.x[r] ^ step.x[r]) & mask == 0))
}

pub(crate) fn memory_effect(step: &Step, next: Option<&Step>) -> Effect {
    let (w, x) = (step.word, &step.x);
    if w & 0xffe0_001f == 0xd400_0001 { return Effect::Anywhere; } // svc
    let rn = x[((w >> 5) & 31) as usize];
    let at = |a: u64, len: u64| Effect::Wrote(a, a.saturating_add(len));
    // dc zva, xt zeroes the block that holds the address in xt: 64 bytes on every Apple Silicon core (DCZID_EL0 is 4).
    if w & 0xffff_ffe0 == 0xd50b_7420 { return at(x[(w & 31) as usize] & !63, 64); }
    if (w >> 25) & 5 != 4 { return Effect::Nothing; } // not a load or a store
    let load = (w >> 22) & 1 == 1;
    if is_literal_load(w) { return Effect::Nothing; }
    if w & 0x3f00_0000 == 0x0800_0000 {
        // Exclusive and ordered accesses, and compare-and-swap: `cas` and `casp` read memory and write it, and for them
        // bit 22 is the acquire flag, not the load bit. `casp` is the pair form with bit 31 clear; `ldxp` and `stxp` have
        // it set. A pair (`stxp`, `casp`) writes two registers' worth; otherwise the size field gives the bytes.
        let (o2, o1) = ((w >> 23) & 1, (w >> 21) & 1);
        let compare_and_swap = o1 == 1 && (o2 == 1 || w >> 31 == 0);
        if load && !compare_and_swap { return Effect::Nothing; }
        let len = if o1 == 1 && o2 == 0 { 8 << ((w >> 30) & 1) } else { 1 << (w >> 30) };
        // `stllr` is the one here that cannot fail.
        let wrote = if o2 == 1 && o1 == 0 { Some(true) } else { succeeded(step, next) };
        return match wrote {
            Some(true) => at(rn, len),
            Some(false) => Effect::Nothing,
            None => Effect::MayHave(rn, rn.saturating_add(len)),
        };
    }
    // Atomic memory operations write memory; `ldapr` alone is a load.
    if w & 0x3f20_0c00 == 0x3820_0000 { return if w & 0x3fe0_fc00 == 0x38a0_c000 { Effect::Nothing } else { at(rn, 1 << (w >> 30)) }; }
    if let Some(s) = structures(w) { return if load { Effect::Nothing } else { at(rn, s.bytes.into()) }; }
    if w >> 30 == 3 && (w >> 27) & 7 == 7 && (w >> 26) & 1 == 0 && (w >> 22) & 3 == 2 { return Effect::Nothing; } // prfm
    if w & 0xff20_0400 == 0xf820_0400 { return Effect::Nothing; } // ldraa, ldrab
    // `ldtr` and its kin, and `sttr`, whose opc field is 0.
    if w & 0x3f20_0c00 == 0x3800_0800 {
        return if (w >> 22) & 3 != 0 { Effect::Nothing } else { at(rn.wrapping_add_signed(sext((w >> 12) & 0x1ff, 9)), 1 << (w >> 30)) };
    }
    if w & 0x3f20_0c00 == 0x1900_0000 && (w >> 22) & 3 != 0 { return Effect::Nothing; } // ldapur's signed forms
    Effect::Anywhere
}

/// A constant the trace reached: the last word that makes it (`movz` and its `movk`s are one), and its value in the `size` bytes
/// of the register it was made in. `float`: a scalar `fmov` of a literal, whose `value` is the float's bits (4 bytes for `s`, 8
/// for `d`). The value comes from the window, so the step after `at` must be in it, as it is in a window that ends at the step
/// that reads the value: the last step of a window is never in a trail, and so is never a constant here.
///
/// `place`: where the code has it, in bits from address 0, when a load read it, as one can read several; and 0 for a constant that an instruction makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Constant { pub at: usize, pub value: u64, pub size: u64, pub float: bool, pub place: u64, pub of: Option<OfWord> }

/// The constant that the code has, `value` in `size` bytes, where only some `bits` of it are the value's: 0x601f4, of which the lowest 2 bytes are 500.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfWord { pub value: u64, pub size: u64, pub bits: Bits }

impl OfWord {
    /// Whether all that it has above the bits are copies of the last of them, which the compiler put there: `mov w8, #-56` is a byte of 200. In 8 bytes, `mov x8, #-2`, they
    /// are the program's: a shorter number is made in a `w` register.
    pub fn is_its_sign(&self) -> bool {
        if self.size > 4 || !matches!(self.bits.width, 8 | 16) { return false; }
        let (up, all) = (self.bits.first + self.bits.width, 8 * self.size as u32);
        self.bits.first == 0 && up < all && self.value >> (up - 1) & low(all - up + 1) == low(all - up + 1)
    }
}

/// Whether the constant that step `at` made, of which `of` is a part, is only as long as that part, and what is above it is how the compiler has its sign
/// (`OfWord::is_its_sign`). One that the code then takes 4 bytes of is a number of 4: -30, of which a cast keeps 65506.
pub fn is_shortened(steps: &[Step], at: usize, of: &OfWord) -> bool { of.is_its_sign() && used_as(steps, at) != Some(4) }

/// The constants `trace` reached, in the order they ran. A `movz` with `movk`s that fill the rest of the register is one constant
/// and is named by the last `movk`, which counts only when everything before it in that register is the same constant (a `movk` over a
/// loaded value is arithmetic). An address built by `adrp`, the stack pointer, a flag's 0 or 1 (`cset`) and the result of arithmetic
/// are not constants; nor is a vector literal other than a scalar `fmov`, which has no value in a general register to name.
///
/// A `movk` is taken to continue the `movz` before it. The compiler writes the pair as one constant and does not use the half that is
/// built, so the `movz` is not another constant of the trace.
///
/// The zero register's 0 is one only where the trace has no other: a word that was cleared and then filled in part has zeros above what was put there, and
/// they are no number of the program's. And a value that an instruction put its own bits in (`orr w8, w8, #0x50`) is one of those bits, with what the code
/// made of the others, where the trace reached nothing else.
pub fn constants(steps: &[Step], trace: &Trace) -> Vec<Constant> {
    let chains: Vec<(Constant, Vec<usize>)> =
        trace.trail.iter().filter(|i| !trace.others.contains(i)).filter_map(|&i| constant_chain(steps, i)).collect();
    let consumed: HashSet<usize> = chains.iter().flat_map(|(_, made)| made.iter().copied()).collect();
    let chained: HashSet<usize> = chains.iter().map(|(c, _)| c.at).chain(consumed.iter().copied()).collect();
    let mut out: Vec<Constant> = chains.into_iter().map(|(c, _)| c).filter(|c| !consumed.contains(&c.at)).flat_map(|c| parts_of(steps, trace, c)).collect();
    // Beside another, an instruction that made all the bits of a part itself, in a place that was cleared, has a number there as a `mov` has. A later one that put
    // more bits in the same place has all of it.
    if !out.is_empty() {
        let with = |at: usize| {
            let on_it = |&j: &usize| j == at || j > at && destination(steps[j].word).is_some_and(|rd| trace_bits(steps, j + 1, rd, trace.parts.get(&j).copied().unwrap_or(0)).trail.contains(&at));
            put_in(steps, trace, &trace.fixed.iter().copied().filter(on_it).collect::<Vec<_>>())
        };
        let mut made: Vec<Constant> = trace.whole.iter().flat_map(|&at| with(at)).filter(|c| c.value != 0 && !chained.contains(&c.at) && out.iter().all(|had| had.at != c.at)).collect();
        made.sort_by_key(|c| c.at);
        made.dedup_by_key(|c| c.at);
        out.extend(made);
    }
    let alone = out.is_empty() && trace.inputs.is_empty() && trace.others.is_empty() && trace.bases.is_empty() && trace.end == End::Done;
    if alone { out.extend(put_in(steps, trace, &trace.fixed)); }
    if out.is_empty() { out = trace.zeros.iter().map(|&at| zero_of(steps, at)).collect(); }
    out.sort_by_key(|c| c.at);
    out
}

/// The constants that the steps `at`, the last of them first, put in one place by numbers of their own. The compiler makes one number in two instructions, and the
/// last of those has all of it. With a branch between them each was decided on by itself: the code has their own numbers, and none that is all of it.
fn put_in(steps: &[Step], trace: &Trace, at: &[usize]) -> Vec<Constant> {
    let own = |&i: &usize| own_number(steps[i].word).filter(|own| own & trace.parts.get(&i).copied().unwrap_or(u64::MAX) != 0).map(|own| (i, own));
    let owns: Vec<(usize, u64)> = at.iter().filter_map(own).collect();
    let decided = owns.iter().map(|(i, _)| *i).min().zip(owns.iter().map(|(i, _)| *i).max()).is_some_and(|(first, last)| steps[first..last].iter().any(|s| branches(s.word)));
    if decided { return owns.into_iter().filter_map(|(i, own)| own_of(steps, trace, i, own)).collect(); }
    at.first().and_then(|&i| own_of(steps, trace, i, result(steps, i)?)).into_iter().collect()
}

/// The number that an `add`, an `orr` or an `eor` of an immediate has in the instruction.
pub(crate) fn own_number(word: u32) -> Option<u64> {
    let sum = u64::from(word >> 10 & 0xfff) << (12 * (word >> 22 & 1));
    match word & 0x7f80_0000 { 0x1100_0000 => Some(sum), 0x3200_0000 | 0x5200_0000 => Some(logical_immediate(word)), _ => None }
}

/// Whether the word is a branch, of any kind.
fn branches(w: u32) -> bool {
    w & 0x7c00_0000 == 0x1400_0000 || w & 0xff00_0000 == 0x5400_0000 || w & 0x7c00_0000 == 0x3400_0000 || w & 0xfe00_0000 == 0xd600_0000
}

/// What step `at` made of the bits of the value: those that `v` has, a number of its own, or what it left in the register, with what the code made of the others.
fn own_of(steps: &[Step], trace: &Trace, at: usize, v: u64) -> Option<Constant> {
    let mut part = trace.parts.get(&at).copied().unwrap_or(u64::MAX);
    if part == 0 { return None; }
    // Of two members that the value has out of the word, the one that the instruction's own number is in.
    if let Some(own) = own_number(steps[at].word).map(|own| own & part).filter(|own| *own != 0) {
        let run = (0..64).map(|b| 1 << b).filter(|b| part & b != 0).fold((0u64, false), |(run, whole), b| match () {
            _ if whole || run != 0 && b >> 1 & run == 0 && run & own != 0 => (run, true),
            _ if run != 0 && b >> 1 & run == 0 => (b, false),
            _ => (run | b, false),
        }).0;
        part = run;
    }
    // The code has the bits in their place: 80 for a 5 that is put in from bit 4 up.
    let (word, size, bits) = (steps[at].word, width_of(steps[at].word), Bits::of(part));
    // Only a word with a number in it: a shift that leaves the bits empty has none.
    let own = (word & 0x1f80_0000 == 0x1200_0000).then(|| logical_immediate(word));
    let of = own.filter(|own| own & part == v & part && *own != bits.from(v)).map(|value| OfWord { value, size, bits });
    Some(Constant { at, value: (v & part) >> part.trailing_zeros(), size, float: false, place: 0, of })
}

/// The parts of constant `c` that the value was made of: one, or one for each operand that the code put in it side by side.
fn parts_of(steps: &[Step], trace: &Trace, c: Constant) -> Vec<Constant> {
    if c.float { return vec![c]; }
    // A `movk` after it put more of the constant beside the part, and handed that on.
    let rd = destination(steps[c.at].word);
    let last = trace.packed.iter().filter(|&&j| j > c.at && is_movk(steps[j].word) && destination(steps[j].word) == rd)
        .find_map(|&j| constant_chain(steps, j).filter(|(_, made)| made.contains(&c.at)));
    let all = last.map_or(c, |(all, _)| all);
    let word = byte_mask(all.size);
    let mut masks = trace.apart.get(&c.at).cloned().unwrap_or_else(|| vec![trace.parts.get(&c.at).copied().unwrap_or(word)]);
    masks.dedup();
    masks.into_iter().map(|part| part & word).filter(|&part| part != 0).map(|part| {
        let bits = Bits::of(part);
        // Nothing but zeros is left out above it: it is all of the constant.
        if bits.first == 0 && all.value & !bits.mask() == 0 { return all; }
        // 200 of one byte, which the compiler has as -56 of four. The byte itself is told by its sign (`OfWord::is_its_sign`).
        let short = used_as(steps, all.at).filter(|&n| n < all.size && bits.first + bits.width < 8 * n as u32 + bits.first.min(1) && all.value >> (8 * n - 1) == word >> (8 * n - 1));
        let all = short.map_or(all, |n| Constant { value: all.value & byte_mask(n), size: n, ..all });
        Constant { value: bits.from(all.value), size: bits.bytes(), of: Some(OfWord { value: all.value, size: all.size, bits }), ..all }
    }).collect()
}

/// How many bytes the first instruction that uses the constant made at step `at` takes of it, which is how long the number is: a store, a mask or an insert of so many bits.
fn used_as(steps: &[Step], at: usize) -> Option<u64> {
    let mut reg = destination(steps[at].word)?;
    for step in &steps[at + 1..] {
        let w = step.word;
        match decode(w) {
            Insn::Store { regs, .. } => if let Some((_, bytes)) = regs.iter().find(|(r, _)| *r == Reg::X(reg)) { return Some((*bytes).into()); },
            Insn::Mov { rd: Reg::X(rd), rm: Reg::X(rm), .. } if rm == reg => { reg = rd; continue; }
            Insn::Other if sources(w, step.nzcv).is_some_and(|of| of.contains(&reg)) => {
                let (first, last) = (w >> 16 & 63, w >> 10 & 63);
                let kept = match w & 0x1f80_0000 {
                    0x1200_0000 if w >> 29 & 3 == 0 => logical_immediate(w),
                    // sxtb, ubfiz, and an insert.
                    0x1300_0000 if first == 0 || last < first => low(last + 1),
                    _ => return None,
                };
                return [1, 2].into_iter().find(|&bytes| kept == byte_mask(bytes));
            }
            _ => {}
        }
        if destination(w) == Some(reg) { return None; }
    }
    None
}

/// The 0 that the zero register wrote at step `at` (`Trace::zeros`), as wide as the store or the move.
fn zero_of(steps: &[Step], at: usize) -> Constant {
    match decode(steps[at].word) {
        Insn::Store { regs, .. } => Constant { at, value: 0, size: regs.iter().filter(|(r, _)| *r == Reg::X(31)).map(|(_, b)| u64::from(*b)).max().unwrap_or(8), float: false, place: 0, of: None },
        _ => Constant { at, value: 0, size: width_of(steps[at].word), float: true, place: 0, of: None },
    }
}

/// `adr` or `adrp`: the address of something in the code.
fn is_base(word: u32) -> bool { word & 0x1f00_0000 == 0x1000_0000 }

/// Whether the word loads a literal that lies beside the code (`ldr x8, label`), into a general or a SIMD&FP register.
fn is_literal_load(word: u32) -> bool { word & 0x3b00_0000 == 0x1800_0000 }

/// Whether the word makes a value from the code alone: it reads no register but the zero register. Not an address from `adr` or
/// `adrp`, the stack pointer, or a flag's 0, 1 or -1.
fn constant_word(word: u32, nzcv: u8) -> bool {
    sources(word, nzcv).is_some_and(|v| v.is_empty()) && !is_base(word) && !reads_stack_pointer(word) && !select_of_flag(word)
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

/// Whether step `i` is the second instruction of a constant that takes more than two of `movz`, `movn` and `movk`: the compiler makes it by an `orr` of the zero
/// register, and an `and` or `eor` of that right after it.
fn completes(steps: &[Step], i: usize) -> bool {
    let (Some(step), Some(first)) = (steps.get(i), i.checked_sub(1).map(|j| &steps[j])) else { return false };
    let (w, rd) = (step.word, step.word & 31);
    let second = matches!(w & 0x7f80_0000, 0x1200_0000 | 0x5200_0000) && w >> 5 & 31 == rd && first.word & 0x7f80_03ff == 0x3200_03e0 | rd;
    let words = |v: u64, none: u64| (0..width_of(w) / 2).filter(|k| v >> (16 * k) & 0xffff != none).count();
    second && w >> 31 == first.word >> 31 && step.pc == first.pc + 4 && result(steps, i).is_some_and(|v| words(v, 0) > 2 && words(v, 0xffff) > 2)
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
        return Some((Constant { at: i, value, size: if double { 8 } else { 4 }, float: true, place: 0, of: None }, Vec::new()));
    }
    let rd = destination(w)?;
    let size = width_of(w);
    let value = result(steps, i)? & byte_mask(size);
    let made = Constant { at: i, value, size, float: false, place: 0, of: None };
    if constant_word(w, step.nzcv) { return Some((made, Vec::new())); }
    if completes(steps, i) { return Some((made, vec![i - 1])); }
    if !is_movk(w) { return None; }
    let before = trace_back(steps, i, &[Live { reg: Reg::X(rd), lo: 0, hi: size }]);
    let pure = before.end == End::Done && before.inputs.is_empty() && before.others.is_empty() && before.bases.is_empty()
        && !before.trail.is_empty() && before.trail.iter().all(|&j| constant_word(steps[j].word, steps[j].nzcv) || is_movk(steps[j].word));
    pure.then_some((made, before.trail))
}

/// 4 for a `w` form and 8 for an `x` form.
pub(crate) fn width_of(word: u32) -> u64 { if word >> 31 == 1 { 8 } else { 4 } }

fn byte_mask(size: u64) -> u64 { if size >= 8 { u64::MAX } else { (1u64 << (8 * size)) - 1 } }

/// How many of the low bits of its register operands the word reads: all of an `x` form, the low half of a `w` form, and the field that an
/// extension (`sxtb`, `uxth`, `sxtw`) or a mask of low bits takes.
fn read_bits(word: u32) -> u32 {
    let natural = 8 * width_of(word) as u32;
    let (class, opc) = ((word >> 23) & 0x3f, (word >> 29) & 3);
    if class == 0b10_0110 && (word >> 16) & 0x3f == 0 && matches!(opc, 0 | 2) { return natural.min(((word >> 10) & 0x3f) + 1); }
    if class == 0b10_0100 && matches!(opc, 0 | 3) {
        let mask = logical_immediate(word);
        if mask & mask.wrapping_add(1) == 0 { return natural.min(mask.count_ones()); }
    }
    natural
}

/// Whether the bits that `up` traced are copies of the one that `last` did: a number's sign, in a register that is wider than the number.
fn copies_the_last(steps: &[Step], up: &Trace, last: &Trace) -> bool {
    let Some((&i, &bits)) = up.trail.first().and_then(|i| Some((i, up.parts.get(i)?))) else { return false };
    let made_of = needs(steps[i].word, steps[i].nzcv, &steps[i].x, bits, &mut |r| known_near(steps, i, r)).map(|n| n.regs);
    let Some(&[(r, bit)]) = made_of.as_deref() else { return false };
    let from = trace_bits(steps, i, r, bit);
    bit.is_power_of_two() && from.end == End::Done && (from.trail.first(), &from.memory) == (last.trail.first(), &last.memory)
}

/// Whether the bits `upper` of `reg`, just before step `at`, are copies of its bit `top` below them, by the code: the sign of a number of fewer bits, which `sxtw` or `ldrsw` made
/// longer.
pub fn signs(steps: &[Step], at: usize, reg: u8, upper: u64, top: u64) -> bool {
    let (up, last) = (trace_bits(steps, at, reg, upper), trace_bits(steps, at, reg, top));
    if up.end != End::Done || last.end != End::Done { return false; }
    let extends = |i: usize| steps[i].word & 0x7f80_0000 == 0x1300_0000;
    for i in &up.trail {
        // The one bit that all of them were made of.
        if up.parts.get(i).is_some_and(|bit| bit.is_power_of_two() && last.parts.get(i) == Some(bit)) { return true; }
        if !up.kept.contains(i) && !extends(*i) { return false; }
    }
    up.others.is_empty() && up.memory == last.memory && up.memory.values().map(|bits| bits.count_ones()).sum::<u32>() == 1
}

/// How many instructions that only move bits `one_with` looks through.
const MOVED_DEPTH: usize = 16;

/// What other bits of a register are of, asked of those of a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Beside {
    /// Of one number with those: one instruction computed both, or the code makes the upper ones zeros.
    Same,
    /// Of what was read from memory together with those, or a constant of the code's: nothing says that it isn't one number.
    Read,
    Unknown,
    /// Of another number, that was put beside.
    Another,
}

/// Whether the bits `upper` of `reg`, just before step `at`, can be of one number with the bits `lower` below them: the code makes them what they are, they were
/// read from memory with those, or one instruction made them of registers in each of which they were one number with those. Not where they were made apart, or
/// where it is not known. It never goes by what they hold: the zeros of a neighbour are zeros too.
fn one_with(steps: &[Step], at: usize, reg: u8, lower: u64, upper: u64) -> bool { beside(steps, at, reg, lower, upper) <= Beside::Read }

/// What the bits `others` of `reg`, just before step `at`, are of, where its bits `own` are of a number. The others lie above those or below them, all on one side.
///
/// Zeros that the code put below a number are no part of it where a step put it up there from the lowest bit of a register: it is taken down again as it was. Of
/// those that a mask left, or that are below a part of what was put up, nothing says what they are.
pub(crate) fn beside(steps: &[Step], at: usize, reg: u8, own: u64, others: u64) -> Beside {
    let (lower, upper) = if others < own { (others, own) } else { (own, others) };
    let below = trace_bits(steps, at, reg, lower);
    let zeros = steps[at].x[usize::from(reg)] & lower == 0;
    if lower == others && zeros && below.end == End::Done && by_the_code(&below) { return if put_up(steps, at, reg, own) { Beside::Another } else { Beside::Unknown }; }
    beside_in(steps, at, reg, (lower, upper), MOVED_DEPTH, &below.inputs)
}

/// Whether the lowest of the bits `own` of `reg`, just before step `at`, was the lowest of a register before a step moved it up.
fn put_up(steps: &[Step], at: usize, reg: u8, own: u64) -> bool {
    let t = trace_bits(steps, at, reg, own & own.wrapping_neg());
    t.trail.iter().any(|i| {
        let (step, bit) = (&steps[*i], t.parts.get(i).copied().unwrap_or(0));
        bit > 1 && needs(step.word, step.nzcv, &step.x, bit, &mut |r| known_near(steps, *i, r)).is_some_and(|of| of.regs.iter().any(|&(_, from)| from == 1))
    })
}

/// What the bits `upper` are of where the ones below them are of a number, or the other way round. `data`: what the lowest of them all were made of.
fn beside_in(steps: &[Step], at: usize, reg: u8, (lower, upper): (u64, u64), depth: usize, data: &[Input]) -> Beside {
    let made_of = |i: usize, bits: u64| Some(needs(steps[i].word, steps[i].nzcv, &steps[i].x, bits, &mut |r| known_near(steps, i, r))?.regs);
    let of = |bits| Some(trace_bits(steps, at, reg, bits)).filter(|t| t.end == End::Done);
    let (Some(low), Some(up), Some(last)) = (of(lower), of(upper), of(lower & !(lower >> 1))) else { return Beside::Unknown };
    // An address of the code's or the stack's is no neighbour's number either.
    let by_code = up.inputs.is_empty() && up.others.is_empty();
    if by_code && steps[at].x[usize::from(reg)] & upper == 0 { return Beside::Same; }
    // A constant can lie beside a number, and one instruction can have calculated both of constants.
    let calculated = low.trail.first() == up.trail.first() && up.trail.first().is_some_and(|&i| adds_up_long(steps[i].word));
    if by_code && !calculated { return Beside::Read; }
    if copies_the_last(steps, &up, &last) { return Beside::Same; }
    // `n << 8` in `(n << 8) - (n << 1)` has zeros of the code below bits of the number itself.
    if !by_code && by_the_code(&low) && up.others.is_empty() && up.inputs.iter().all(|i| data.iter().any(|d| (d.at, d.addr) == (i.at, i.addr))) { return Beside::Read; }
    let read = |t: &Trace| t.inputs.iter().map(|i| i.at).collect::<Vec<_>>();
    // Two that nothing went into both of: a number that is taken apart and put together again is still one.
    let apart = || {
        let shared = |a: &[usize], b: &[usize]| a.iter().any(|i| b.contains(i));
        // A pair of registers is two numbers.
        let word = |i: &Input| (i.at, loaded_with(&steps[i.at], i.addr, i.size).map_or(i.addr, |(lo, _)| lo));
        let together = low.inputs.iter().any(|a| up.inputs.iter().any(|b| word(a) == word(b)));
        if together || shared(&low.trail, &up.trail) || shared(&low.others, &up.others) { Beside::Unknown } else { Beside::Another }
    };
    // Whether step `i` left the `bits` that `t` is of where they are, and only passed them on.
    let through = |i: usize, bits: u64, t: &Trace| destination(steps[i].word).is_some_and(|rd| {
        let there = trace_bits(steps, i + 1, rd, bits);
        there.end == End::Done && (&there.trail, &there.memory) == (&t.trail, &t.memory)
    });
    let i = match (low.trail.first(), up.trail.first()) {
        (None, None) if low.others.is_empty() && up.others.is_empty() && read(&low) == read(&up) => return Beside::Read,
        (None, None) => return apart(),
        _ if depth == 0 => return Beside::Unknown,
        (Some(i), Some(j)) if i == j => *i,
        // One that made the lower bits what they are and passed the upper on, or the other way round.
        (Some(&i), j) if j.is_none_or(|&j| j < i) && low.parts.get(&i) == Some(&lower) && through(i, upper, &up) => i,
        (i, Some(&j)) if i.is_none_or(|&i| i < j) && up.parts.get(&j) == Some(&upper) && through(j, lower, &low) => j,
        _ => return apart(),
    };
    let part = |t: &Trace, all: u64| made_of(i, t.parts.get(&i).copied().unwrap_or(all));
    let (Some(below), Some(over)) = (part(&low, lower), part(&up, upper)) else { return Beside::Unknown };
    // Each register that the upper bits were made of has to be one that the lower were made of, and to have one number there, whatever the step did with it.
    let each = |&(r, bits): &(u8, u64)| match below.iter().find(|(l, _)| *l == r) {
        Some(&(_, below)) if bits & !below == 0 => Beside::Same,
        Some(&(_, below)) => beside_in(steps, i, r, (below, bits & !below), depth - 1, data),
        None => apart(),
    };
    match over.iter().map(each).max().unwrap_or(Beside::Same) {
        // What was read as 8 bytes and calculated with as such is one number.
        Beside::Read if adds_up_long(steps[i].word) => Beside::Same,
        // `movk` put bits of its own there.
        Beside::Same if up.fixed.contains(&i) => Beside::Read,
        worst => worst,
    }
}

/// Where a word that a step stored came from (`word_in`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordIn {
    /// All of it from memory, by the load at this step, from this address on.
    Loaded(usize, u64),
    /// Its bytes and one beside them had nothing in common.
    Apart,
    Unknown,
}

/// Where the word in `live`, just before step `at`, came from, of whose bits those of `own` are asked about, and those of `others` beside them.
pub fn word_in(steps: &[Step], at: usize, live: Live, own: u64, others: u64) -> WordIn {
    let all_of = |lo: u64, hi: u64| trace_back(steps, at, &[Live { reg: live.reg, lo, hi }]);
    let trace = |lo: u64, hi: u64| Some(all_of(lo, hi)).filter(|t| t.end == End::Done);
    let copied = |t: &Trace| t.trail.is_empty() && t.others.is_empty() && t.zeros.is_empty() && t.cleared.is_empty();
    if let Some(all) = trace(live.lo, live.hi).filter(copied) {
        if let [input] = &all.inputs[..] { if input.cut.is_none() && input.size == live.hi - live.lo { return WordIn::Loaded(input.at, input.addr); } }
    }
    let Bits { first, width } = Bits::of(own);
    if first % 8 != 0 || width % 8 != 0 { return WordIn::Unknown; }
    let (lo, hi) = (live.lo + u64::from(first / 8), live.lo + u64::from((first + width) / 8));
    // It was read from memory, or was there before the first of the steps. One that instructions made in two halves (`mov`, `movk`) has nothing in common either.
    let of = all_of(lo, hi);
    if !(matches!(of.end, End::Window(_)) || of.end == End::Done && !of.inputs.is_empty()) { return WordIn::Unknown; }
    let made_by = |t: &Trace| -> HashSet<usize> { t.trail.iter().copied().chain(t.inputs.iter().map(|i| i.at)).collect() };
    let steps_of = made_by(&of);
    let apart = (live.lo..live.hi).filter(|b| others >> (8 * (b - live.lo)) & 0xff != 0).any(|b| {
        let Some(beside) = trace(b, b + 1) else { return false };
        // From the memory that lies beside it there as it does here: a copy in pieces.
        let in_place = copied(&of) && copied(&beside) && matches!((&of.inputs[..], &beside.inputs[..]), ([i], [j]) if j.addr.wrapping_sub(i.addr) == b.wrapping_sub(lo));
        let by = made_by(&beside);
        !by.is_empty() && by.is_disjoint(&steps_of) && !in_place
    });
    if apart { WordIn::Apart } else { WordIn::Unknown }
}

/// Whether an `and` of a number in the instruction cleared the bits below bit `first` of the number `n`, of so many bytes, that the load at step `load` left in the lowest
/// ones of a register, or a copy of that.
pub fn cleared_below(steps: &[Step], trace: &Trace, load: usize, (n, size): (u64, u64), first: u32) -> bool {
    trace.trail.iter().chain(&trace.kept).any(|&i| {
        let w = steps[i].word;
        i > load && w & 0x7f80_0000 == 0x1200_0000 && logical_immediate(w).trailing_zeros() == first && (steps[i].x[(w >> 5 & 31) as usize] ^ n) & byte_mask(size) == 0
    })
}

/// Whether a sum, a product or a quotient on the way of the value had all of the number `n`, which the step `at` made or loaded, in a register: that is what it calculated with,
/// however few of its bits went on. The number has `size` bytes.
pub fn calculated_with(steps: &[Step], trace: &Trace, at: usize, (n, size): (u64, u64)) -> bool {
    trace.trail.iter().filter(|&&i| i > at && calculates(steps[i].word)).any(|&i| {
        let (step, all) = (&steps[i], low(8 * width_of(steps[i].word) as u32));
        sources(step.word, step.nzcv).is_some_and(|of| of.into_iter().any(|r| r != 31 && is_number(step.x[usize::from(r)] & all, all, (n, size)) && {
            let t = trace_bits(steps, i, r, all);
            t.trail.contains(&at) || t.inputs.iter().any(|input| input.at == at) || t.loads.contains(&at)
        }))
    })
}

/// The bits that the first step which calculated with the number `n`, of `size` bytes, had of it in its register, where all of `some` are among them: 65000 in a sum of two `u32`s of which only the
/// low byte goes on, and that byte alone where a mask had taken it. Of two registers of that step the one that had more. `of`: where the number lies, and which step loaded or made it. A step that
/// has another number in its register, as 4800 of 300, says nothing. `width`, in code that isn't optimised: how many bits a step read, `None` where that isn't known. Optimised code reads less than
/// the type has wherever that does, and what its register had counts, unless the step itself takes a part of it: an extension, `ubfiz`, `umull`.
///
/// Several, by their place, where the step had parts of the number in several registers that are all of `some` together: 184 and 130 in the sum of the two lowest bytes of 99000. A number that is
/// put together of its bytes is one. None: nothing is known.
pub fn read_as(steps: &[Step], trace: &Trace, of: &Input, (n, size): (u64, u64), some: Bits, width: Option<&dyn Fn(usize) -> Option<u32>>) -> Vec<Bits> {
    let bytes = || (some.first / 8..(some.first + some.width).div_ceil(8)).map(|b| Bits { first: 8 * b, width: 8 });
    let is_read = |word: u32| calculates(word) || cuts_and_moves_up(word) || width.is_some() && moves_up(word).is_some();
    trace.trail.iter().rev().filter(|&&i| i > of.at && is_read(steps[i].word)).find_map(|&i| {
        let (step, all) = (&steps[i], width.map_or(Some(64), |width| width(i)).map(low)?);
        let had = |(r, bits): (u8, u64)| {
            let bits = if width.is_none() && width_of(step.word) == 4 && bits == low(32) { all } else { bits & all };
            let v = step.x[usize::from(r)] & bits;
            if !bytes().any(|byte| can_be_of(v, bits, (n, size), byte)) { return None; }
            let t = trace_bits(steps, i, r, bits);
            let put = match t.parts.get(&of.at) {
                Some(bits) if t.trail.contains(&of.at) => *bits,
                // An entry of an array that was stored in the window.
                _ if t.loads.contains(&of.at) && t.inputs.iter().all(|i| i.at != of.at) => u64::MAX,
                _ => t.inputs.iter().filter(|i| i.at == of.at).fold(0, |all, i| all | place_in(i, of.addr)),
            } & byte_mask(size);
            let had = Bits::of(Some(put).filter(|put| put & some.mask() != 0)?);
            (had.is_bytes() && had.mask() == put && is_number(v, bits, (had.from(n), u64::from(had.width / 8)))).then_some(had)
        };
        // A product by a power of two is a shift, and has all of its register.
        let read = match moves_up(step.word) { Some(up) if width.is_some() => vec![(up.reg, all)], _ => needs(step.word, step.nzcv, &step.x, all, &mut |_| Known::default())?.regs };
        let mut read: Vec<Bits> = read.into_iter().filter_map(had).collect();
        if let Some(one) = read.iter().filter(|had| some.mask() & !had.mask() == 0).max_by_key(|had| had.width) { return Some(vec![*one]); }
        read.sort_unstable_by_key(|had| had.first);
        let all = read.iter().fold(0, |all, had| all | had.mask());
        if all == 0 || some.mask() & !all != 0 || read.windows(2).any(|two| two[0].first + two[0].width > two[1].first) { return None; }
        // A step that puts the number together of them, or turned round, calculates with one: `add w8, w9, w8, lsl #8`, which has the bytes in its registers as they are.
        let (all, left) = (Bits::of(all), result(steps, i)?);
        let one = all.from(n);
        (![one, one.swap_bytes() >> (64 - all.width)].contains(&(left & low(all.width)))).then_some(read)
    }).unwrap_or_default()
}

/// Whether the word is `ubfiz` or `sbfiz` of fewer bits than the register has left: a product by a power of two in optimised code, with the cut before it.
fn cuts_and_moves_up(word: u32) -> bool { matches!(word & 0x7f80_0000, 0x5300_0000 | 0x1300_0000) && (word >> 10 & 0x3f) + 1 < word >> 16 & 0x3f }

/// A shift up by a number in the instruction: of the register `reg`, by so many bits. `of`: how many of the lowest bits of its result it makes, which is all of the register, or
/// fewer where it cuts as well.
#[derive(Clone, Copy, Debug)]
struct Up { reg: u8, by: u32, of: u32 }

/// The shift up that the word is, where only the width of the register drops bits of it, or a cut to 8, 16 or 32 bits: `lsl`, `ubfiz`, `sbfiz`, `bfi`, and `orr`, `eor` and `and`
/// with `lsl #n`.
fn moves_up(word: u32) -> Option<Up> {
    let (first, last, width) = (word >> 16 & 0x3f, word >> 10 & 0x3f, 8 * width_of(word) as u32);
    match word & 0x7fe0_0000 {
        0x2a00_0000 | 0x4a00_0000 | 0x0a00_0000 if last > 0 => Some(Up { reg: (word >> 16 & 31) as u8, by: last, of: width }),
        _ if matches!(word & 0x7f80_0000, 0x5300_0000 | 0x1300_0000 | 0x3300_0000) && last < first && first < width => {
            Some(Up { reg: (word >> 5 & 31) as u8, by: width - first, of: width - first + last + 1 }).filter(|up| up.of == width || matches!(up.of, 8 | 16 | 32))
        }
        _ => None,
    }
}

/// Whether the word puts bits of two registers together without a sum: `orr`, `eor` and `bfi`.
fn puts_beside(word: u32) -> bool { matches!(word & 0x7f20_0000, 0x2a00_0000 | 0x4a00_0000) && word >> 5 & 31 != 31 || word & 0x7f80_0000 == 0x3300_0000 }

/// Whether the word sets bits of a register by a number in the instruction: `orr w8, w8, #1`.
fn sets_bits(word: u32) -> bool { word & 0x7f80_0000 == 0x3200_0000 && word >> 5 & 31 != 31 }

/// Whether the step added a number in the instruction below the lowest bit of another, as the compiler puts a member there too: `(struct seg){300, n}`.
fn adds_below(step: &Step) -> bool {
    let w = step.word;
    let n = u64::from(w >> 10 & 0xfff) << (12 * (w >> 22 & 1));
    w & 0x7f80_0000 == 0x1100_0000 && n.checked_shr(step.x[(w >> 5 & 31) as usize].trailing_zeros()).unwrap_or(0) == 0
}

/// By how many bits the word shifts a number up in its register, by itself or before it puts it beside another, or (negative) down. Not `add w0, w8, w8, lsl #2`, a product by five.
fn shifts_by(word: u32) -> i32 {
    let (first, last) = (word >> 16 & 63, word >> 10 & 63);
    match word & 0x7f80_0000 {
        0x5300_0000 | 0x1300_0000 if last < first => 8 * width_of(word) as i32 - first as i32,
        0x5300_0000 | 0x1300_0000 => -(first as i32),
        _ if word & 0x1fe0_0000 == 0x0a00_0000 => last as i32,
        _ => 0,
    }
}

/// Whether the step put a number of one register above that of another by `orr` or `eor`: the lowest bit of the one is above the highest of the other.
fn puts_above(step: &Step) -> bool {
    let w = step.word;
    let (rn, rm) = (w >> 5 & 31, w >> 16 & 31);
    if !matches!(w & 0x7f20_0000, 0x2a00_0000 | 0x4a00_0000) || rn == 31 || rm == 31 || rn == rm { return false; }
    let (width, by) = (8 * width_of(w) as u32, w >> 10 & 63);
    let (a, b) = (step.x[rn as usize] & low(width), step.x[rm as usize] & low(width));
    let b = match w >> 22 & 3 { 0 => b << by & low(width), 1 => b >> by, _ => return false };
    let above = |a: u64, b: u64| a != 0 && b != 0 && a.trailing_zeros() >= 64 - b.leading_zeros();
    above(a, b) || above(b, a)
}

/// How many of the steps after a shift that put bits together `had_of` looks at, to see what the shifted number was put beside. A word is packed in a few.
const PACKED_IN: usize = 32;

/// What a step on the way of a value had of a number in its register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HadOf {
    pub bits: Bits,
    /// It is all that the load had read, and nothing took it out of that. What the value lost of it can be a neighbour: `s->id << 20` of a C bitfield moves the whole word up, and
    /// `s->id++` adds to it.
    pub uncut: bool,
    /// An instruction took them out from below others (`is_ended`), or the product is of so many bits.
    pub ended: bool,
}

/// The bits of `word`, as it was read, that come along where `named` of it is said and only `needed` of it went on: another member can be in them. An end that an instruction made is that of
/// a member, and one that the register or the load made says nothing. Above the needed bits, where the named ones are not `ended`, there is a neighbour if it has ones, for with zeros the
/// number is the same. Below them, or between them, zeros count too, as 300 << 8 is not 300; but bits that a shift brought down begin where a member does.
pub fn along(word: u64, needed: u64, named: u64, ended: bool) -> u64 {
    if needed == 0 { return named & word; }
    let top = low(64 - needed.leading_zeros());
    let above = if ended { 0 } else { named & !top & word };
    let below = if named & 1 == 1 { named & !needed & top } else { 0 };
    above | below
}

/// The bits of `input` in the word that lies at `lo`.
pub fn place_in(input: &Input, lo: u64) -> u64 { input.cut.map_or(low(8 * input.size as u32), Bits::mask).checked_shl(8 * input.addr.wrapping_sub(lo).min(8) as u32).unwrap_or(0) }

/// The bits of register `reg` that step `i` read for the bits `made` of its result.
pub fn read_for(steps: &[Step], i: usize, reg: u8, made: u64) -> Option<u64> {
    let step = &steps[i];
    needs(step.word, step.nzcv, &step.x, made, &mut |r| known_near(steps, i, r)).and_then(|made| made.regs.iter().find(|(r, _)| *r == reg).map(|(_, bits)| *bits))
}

/// Whether an instruction ended the bits `named` that `t` has of the word at `lo`, which the load at step `load` read: `ubfx` and a mask take a member out, and a shift down leaves what lies
/// above it there. It has to be the instruction that the highest of them went through, as another member of the word can have been taken out beside it. It is asked of all that the
/// instruction hands on, as fewer bits can have been wanted of it. 32 bits are those of a register.
fn is_ended(steps: &[Step], t: &Trace, load: usize, lo: u64, named: u64) -> bool {
    let Some(last) = named.checked_ilog2() else { return false };
    t.taken.iter().any(|take| {
        let width = 8 * width_of(steps[take.at].word) as u32;
        read_for(steps, take.at, take.reg, low(width)).filter(|read| *read != 0).map(Bits::of).is_some_and(|read| read.first + read.width < width && read.width != 32)
            && trace_bits(steps, take.at, take.reg, take.bits).inputs.iter().any(|i| i.at == load && place_in(i, lo) >> last & 1 == 1)
    })
}

/// The word of `size` bytes at `lo` that the load at step `at` read into a general register, as that had it after the load.
pub fn word_read(steps: &[Step], at: usize, (lo, size): (u64, u64)) -> Option<u64> {
    let ((r, up), next) = read_into(&steps[at], lo, size).zip(steps.get(at + 1))?;
    Some(next.x[usize::from(r)] >> (8 * up) & low(8 * size as u32))
}

/// Whether what step `i` left in its register is a constant of the code's, whole or as far as it is made: each of `movz` and `movk`.
pub fn leaves_constant(steps: &[Step], i: usize) -> bool {
    let Some(rd) = destination(steps[i].word).filter(|rd| *rd != 31 && i + 1 < steps.len()) else { return makes_constant(steps, i) };
    let (known, all) = (known_near(steps, i + 1, rd), low(8 * width_of(steps[i].word) as u32));
    (known.zeros | known.ones) & all == all || makes_constant(steps, i)
}

/// Whether step `i` put more of a number of the code's own beside what it read, or added more of it, than went on: `named` of the bits that it left are to be said, and `needed` went on. Each
/// of two members can have had its part of such a number, as `a += 1; b += 1` of one word is an `add` of 0x10001. It counts whatever the instruction does with it, but for a number that goes
/// for all of a word alike: a factor, a divisor, the distance of a shift or a mask. What makes a digit of a character is none either.
fn puts_more(steps: &[Step], i: usize, named: u64, needed: u64) -> bool {
    let (word, x) = (steps[i].word, &steps[i].x);
    let width = 8 * width_of(word) as u32;
    let product = word >> 24 & 0x1f == 0b1_1011;
    let sum = matches!(word >> 24 & 0x1f, 0b1_0001 | 0b0_1011) || product;
    // What a sum makes of a bit goes up from there.
    let up_to = |bits: u64| if sum { low(64 - bits.leading_zeros()) } else { bits };
    let more = up_to(named) & !up_to(needed) & low(width);
    // A number of the code's is judged where it goes in, and not where it is made.
    if more == 0 || is_digit(&steps[i]) || leaves_constant(steps, i) { return false; }
    let has = |own: u64| {
        let own = own & low(width);
        // One that is taken off is added as what lacks to 0.
        let own = if sum && own >> (width - 1) & 1 == 1 { own.wrapping_neg() & low(width) } else { own };
        own & more != 0
    };
    if word & 0x7f80_0000 == 0x5100_0000 { return has(u64::from(word >> 10 & 0xfff) << (12 * (word >> 22 & 1))); }
    if let Some(own) = own_number(word) { return has(own); }
    let [rn, rm, ra] = [5, 16, 10].map(|at| (word >> at & 31) as u8);
    let known = |r: u8| { let known = known_near(steps, i, r); r != 31 && (known.zeros | known.ones) & low(width) == low(width) };
    if product { return known(ra) && has(x[usize::from(ra)]); }
    let masks = word & 0x1f80_0000 == 0x1200_0000 || word & 0x1f00_0000 == 0x0a00_0000 && matches!(word >> 29 & 3, 0 | 3);
    if masks || word & 0x5fe0_0000 == 0x1ac0_0000 { return false; }
    let beside = matches!(word & 0x7f20_0000, 0x2a00_0000 | 0x4a00_0000);
    if !(sum || beside) {
        let made = needs(word, steps[i].nzcv, x, more, &mut |r| known_near(steps, i, r));
        let ones = result(steps, i).is_none_or(|left| left & more != 0);
        return made.is_none_or(|made| made.fixed && ones || made.regs.iter().any(|&(r, bits)| known(r) && x[usize::from(r)] & bits != 0));
    }
    if rn == 31 || rm == 31 { return false; }
    let by = if word >> 21 & 1 == 1 { word >> 10 & 7 } else { word >> 10 & 63 };
    let shifted = |v: u64| match word >> 22 & 3 { 0 => v.checked_shl(by).unwrap_or(0), 1 => (v & low(width)).checked_shr(by).unwrap_or(0), _ => v };
    known(rn) && has(x[usize::from(rn)]) || known(rm) && has(shifted(x[usize::from(rm)]))
}

/// Whether the step made a number of a digit of a text: sub w8, w8, #48
pub fn is_digit(step: &Step) -> bool { step.word & 0x7fff_fc00 == 0x5100_c000 && (0x30..=0x39).contains(&(step.x[(step.word >> 5 & 31) as usize] as u32)) }

/// A word that has to have been one number: the load that read it, its address and its size, the bits of it that went on, and those that are named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asked { pub load: usize, pub addr: u64, pub size: u64, pub needed: u64, pub named: u64 }

/// Whether the program put what `t` traced together of several: beside each other, or a number of its own below one, or shifted up to make room for another, `(struct seg){0, n}`.
fn is_put_together(steps: &[Step], t: &Trace) -> bool { has_parts(steps, t) || t.trail.iter().any(|i| t.fixed.contains(i) && adds_below(&steps[*i])) || shifted_up(steps, t) > 0 }

/// Whether it put them beside each other, or set bits of its own in it.
pub fn has_parts(steps: &[Step], t: &Trace) -> bool { !t.joins.is_empty() || !t.packed.is_empty() || t.trail.iter().any(|&i| sets_bits(steps[i].word) || puts_above(&steps[i])) }

/// By how many bits it was shifted up in the end.
pub fn shifted_up(steps: &[Step], t: &Trace) -> i32 {
    // A parser multiplies by shifts, before the last sum.
    // What came down again after that is where it was, as the number of a `Result` in the upper half of a register.
    let parsed = t.trail.iter().any(|&i| is_digit(&steps[i]));
    let last_sum = t.trail.iter().copied().find(|&i| calculates(steps[i].word)).filter(|_| parsed);
    let mut moved: Vec<usize> = t.trail.iter().chain(&t.kept).copied().filter(|&i| last_sum.is_none_or(|sum| i > sum)).collect();
    moved.sort_unstable();
    moved.dedup();
    moved.into_iter().fold(0, |up: i32, i| (up + shifts_by(steps[i].word)).max(0))
}

/// The word that one load read, where `v`, which `t` traced in a register, is all of that still, and only what `went` has of it went on.
pub fn as_read(steps: &[Step], (t, went): (&Trace, &Trace), (at, reg): (usize, u8), named: u64) -> Option<Asked> {
    let v = steps[at].x[usize::from(reg)] & named;
    let first = t.inputs.first().filter(|first| t.inputs.iter().all(|i| i.at == first.at))?;
    let (addr, size) = loaded_with(&steps[first.at], first.addr, 1).filter(|(_, size)| *size <= 8)?;
    let needed = went.inputs.iter().filter(|i| i.at == first.at).fold(0, |all, i| all | place_in(i, addr));
    if word_read(steps, first.at, (addr, size)) == Some(v) { return Some(Asked { load: first.at, addr, size, needed, named: low(8 * size as u32) }); }
    // Some whole bytes of it, which are a member that was copied with others, where no more than those is to be named: 768 is no copy of the 3 in {0, 3}.
    let own = named.checked_shr(named.trailing_zeros()).unwrap_or(0) == byte_mask(first.size);
    let member = (own && t.inputs.len() == 1 && first.cut.is_none() && word_read(steps, first.at, (first.addr, first.size)).is_some_and(|there| is_moved_by_bytes(there, v)))
        .then_some((first.addr, first.size))?;
    let needed = went.inputs.iter().filter(|i| i.at == first.at).fold(0, |all, i| all | place_in(i, member.0));
    Some(Asked { load: first.at, addr: member.0, size: member.1, needed, named: low(8 * member.1 as u32) })
}

/// Whether `v` is all of `there`, which isn't 0, moved up by some whole bytes or by none.
fn is_moved_by_bytes(there: u64, v: u64) -> bool { there != 0 && (0..8).any(|n| there.leading_zeros() >= 8 * n && v == there << (8 * n)) }

/// Whether the bits `named` of `reg`, just before step `at`, are one byte that a store of no more than that had written when the last load into `reg` read it, alone or with what lies beside it.
/// It is the program's then, and nothing else is in it, whatever it was calculated with.
fn is_a_byte_of_memory(steps: &[Step], at: usize, reg: u8, named: u64) -> bool {
    let first = named.trailing_zeros();
    if !first.is_multiple_of(8) || first > 56 || named != 0xff << first { return false; }
    let Some(j) = steps[..at].iter().rposition(|step| destination(step.word) == Some(reg) || loads_into(step, reg).is_some()) else { return false };
    let Some((lo, _)) = loads_into(&steps[j], reg).filter(|(_, size)| u64::from(first / 8) < *size) else { return false };
    let addr = lo + u64::from(first / 8);
    let Some(i) = steps[..j].iter().rposition(|step| stored_word(step, addr, 1).is_some()) else { return false };
    let Some(Live { reg: Reg::X(from), .. }) = stored(&steps[i], addr, 1).filter(|_| stored_word(&steps[i], addr, 1) == Some(1)) else { return false };
    // An instruction that isn't known as a store can have written there since.
    from != 31 && steps[i].x[usize::from(from)] & 0xff == steps[at].x[usize::from(reg)] >> first & 0xff
}

/// Whether the load or the store at step `i` went through a pointer: one that had been loaded itself, or that a caller handed down, as in `fill(&mut s)`. A register is put away and comes back by
/// an address that the same function has from `sp` or the frame's pointer, so what goes so is memory of the program's, wherever it lies. A small function has no frame of its own, and `sp` and
/// `x29` are its caller's there.
pub fn through_a_pointer(steps: &[Step], i: usize) -> bool {
    let (Insn::Load { base, .. } | Insn::Store { base, .. }) = decode(steps[i].word) else { return false };
    let (mut at, mut base) = (i, base);
    for _ in 0..POINTER_HOPS {
        if matches!(base, 29 | 31) { return false; }
        let Some(j) = steps[..at].iter().rposition(|step| destination(step.word) == Some(base) || loads_into(step, base).is_some()) else { return false };
        if loads_into(&steps[j], base).is_some() || is_called_from(&steps[j..at]) { return true; }
        // mov x8, x0 and add x8, x0, #16
        let word = steps[j].word;
        base = match (word & 0xffe0_ffe0, word & 0xff80_0000) { (0xaa00_03e0, _) => (word >> 16 & 31) as u8, (_, 0x9100_0000) => (word >> 5 & 31) as u8, _ => return false };
        at = j;
    }
    false
}

/// How many moves and sums of a pointer `through_a_pointer` goes back through.
const POINTER_HOPS: usize = 8;

/// Whether the last of these steps are of a function that one of them called, and that has not come back.
fn is_called_from(steps: &[Step]) -> bool {
    let mut depth = 0;
    for step in steps {
        // bl, blr and blraa; ret and retaa
        if step.word >> 26 == 0b10_0101 || step.word & 0xfeff_f000 == 0xd63f_0000 { depth += 1; }
        if step.word & 0xffff_f000 == 0xd65f_0000 { depth -= 1; }
        if depth < 0 { return false; }
    }
    depth > 0
}

/// Where the bytes lie that the load at `step` puts into `reg`, and how many they are.
fn loads_into(step: &Step, reg: u8) -> Option<(u64, u64)> {
    let insn = decode(step.word);
    let Insn::Load { regs, .. } = &insn else { return None };
    let ea = effective_address(&insn, &step.x)?;
    laid_out(regs).into_iter().find(|(r, ..)| *r == Reg::X(reg)).map(|(_, offset, bytes)| (ea.wrapping_add(offset), bytes))
}

/// Whether a store says that the bits `named` of `reg`, just before step `at`, of which `t` is the trace, are one number: all of a product went into memory, which has no more in it then than the
/// program has, or a store of one byte wrote them.
pub fn is_stored_as_one(steps: &[Step], t: &Trace, (at, reg): (usize, u8), named: u64) -> bool {
    let v = steps[at].x[usize::from(reg)] & named;
    t.trail.iter().copied().find(|&i| calculates(steps[i].word)).is_some_and(|i| is_whole_product(steps, i, v)) || is_a_byte_of_memory(steps, at, reg, named)
}

/// Whether step `i` multiplied or divided, left `v` (or `v` turned round) and all of that went into memory (`went_whole`): that is one number. A product with something added isn't known to be
/// one, as one `madd` can count up the upper of two members, and one by 0x01010101 is the same number several times.
fn is_whole_product(steps: &[Step], i: usize, v: u64) -> bool {
    is_product_of(steps, i, v) && went_whole(steps, i)
}

fn is_product_of(steps: &[Step], i: usize, v: u64) -> bool {
    let (word, bytes) = (steps[i].word, width_of(steps[i].word));
    let turned = if bytes == 8 { v.swap_bytes() } else { u64::from((v as u32).swap_bytes()) };
    let product = word >> 24 & 0x1f == 0b1_1011 && word >> 10 & 31 == 31 && !repeats(steps, i);
    let quotient = word & 0x7fe0_f800 == 0x1ac0_0800;
    (product || quotient) && result(steps, i).map(|left| left & low(8 * bytes as u32)).is_some_and(|left| left == v || left == turned)
}

/// Whether the bits `named` of `reg`, just before step `at`, of which `t` is the trace, are all that a product or a quotient left: one number, if it is known that they were stored for the program.
pub fn is_a_product(steps: &[Step], t: &Trace, (at, reg): (usize, u8), named: u64) -> bool {
    t.trail.iter().copied().find(|&i| calculates(steps[i].word)).is_some_and(|i| is_product_of(steps, i, steps[at].x[usize::from(reg)] & named))
}

/// Whether the multiplication at step `i` puts a number several times side by side: each byte of a constant of the code's that it has is 0 or 1, and more than one is 1.
fn repeats(steps: &[Step], i: usize) -> bool {
    let word = steps[i].word;
    // umull and smull read four bytes of each.
    let all = if word >> 21 & 3 == 1 { low(32) } else { low(8 * width_of(word) as u32) };
    [5, 16].into_iter().map(|at| (word >> at & 31) as u8).filter(|&reg| reg != 31).any(|reg| {
        let (v, known) = (steps[i].x[usize::from(reg)] & all, known_near(steps, i, reg));
        v & 0x0101_0101_0101_0101 == v && v.count_ones() > 1 && (known.zeros | known.ones) & all == all
    })
}

/// Whether all that step `i` left was stored, as it was or turned round, in memory of the program's. A register that is put away in the frame is stored whole too, with bits that nobody asked
/// for: there, a later load of one or two bytes says that it is the program's memory, as a register comes back whole.
fn went_whole(steps: &[Step], i: usize) -> bool {
    let (Some(rd), bytes) = (destination(steps[i].word), width_of(steps[i].word)) else { return false };
    let mut held = vec![rd];
    for (j, step) in steps.iter().enumerate().skip(i + 1) {
        let insn = decode(step.word);
        if let (Insn::Store { regs, .. }, Some(ea)) = (&insn, effective_address(&insn, &step.x)) {
            for (_, offset, _) in laid_out(regs).into_iter().filter(|(reg, _, size)| matches!(reg, Reg::X(r) if held.contains(r)) && *size >= bytes) {
                let at = ea.wrapping_add(offset);
                if !in_frame(step, at) || through_a_pointer(steps, j) { return true; }
                let there = |s: &&Step| (0..bytes).any(|b| loaded_with(s, at + b, 1).is_some_and(|(_, size)| size <= 2));
                if steps[j + 1..].iter().take_while(|s| (0..bytes).all(|b| stored(s, at + b, 1).is_none())).any(|s| there(&s)) { return true; }
            }
        }
        // mov w9, w8 and rev w9, w8 hand it on.
        let on = match step.word & 0x7fff_fc00 { 0x5ac0_0800 if bytes == 4 => Some((step.word >> 5 & 31) as u8), 0x5ac0_0c00 if bytes == 8 => Some((step.word >> 5 & 31) as u8), _ => None }
            .or(match &insn { Insn::Mov { rm: Reg::X(r), bytes: moved, .. } if u64::from(*moved) >= bytes => Some(*r), _ => None })
            .filter(|r| held.contains(r)).and_then(|_| destination(step.word));
        let loads: Vec<u8> = match &insn { Insn::Load { regs, .. } => regs.iter().filter_map(|(reg, _)| match reg { Reg::X(r) => Some(*r), _ => None }).collect(), _ => vec![] };
        held.retain(|r| destination(step.word) != Some(*r) && !loads.contains(r));
        held.extend(on);
        if held.is_empty() { return false; }
    }
    false
}

/// Whether the step stores at `addr` in the frame of its function, as a register is put away: by the stack pointer or the frame's, or between the two by another that was made of them.
pub fn in_frame(step: &Step, addr: u64) -> bool { matches!(decode(step.word), Insn::Store { base: 29 | 31, .. }) || (step.x[31]..step.x[29]).contains(&addr) }

/// Of the words that `words_of` asks about, those that something came along of with a part that went on. The members of a struct that was put together have nothing to do with each other.
pub fn words_beside(steps: &[Step], t: &Trace, n: &Trace, parsed: bool) -> Option<Vec<Asked>> {
    let mut words = words_read(steps, t, n, parsed, false)?;
    words.retain(|word| word.needed != 0 && word_read(steps, word.load, (word.addr, word.size)).is_none_or(|v| along(v, word.needed, word.named, is_ended(steps, t, word.load, word.addr, word.named)) != 0));
    Some(words)
}

/// The words that what `t` traced was made of and that have to have been one number each for that to have been one, where only what `n` traced of it went on: those that went in as whole
/// bytes, or of which a mask left the rest in place, and those of which more came along (`along`). What an instruction took out is a number. `None` where more came along of a constant
/// that the program kept in memory, as a struct that it has ready made, or that an instruction put in or added (`puts_more`).
/// `parsed`: a number was parsed from text, whose characters are no words. `plain`: code that isn't optimised takes a member out before it calculates with it, and nothing comes along.
pub fn words_of(steps: &[Step], t: &Trace, n: &Trace, parsed: bool, plain: bool) -> Option<Vec<Asked>> {
    let kept = |at: usize, of: &OfWord| n.words.iter().any(|&(j, r, bytes)| {
        j > at && steps.get(j + 1).is_some_and(|next| (next.x[usize::from(r)] ^ of.value) & low(8 * bytes.min(of.size) as u32) == 0)
    });
    if !plain {
        let whole = constants(steps, t);
        let bits = |c: &Constant| whole.iter().find(|w| (w.at, w.place) == (c.at, c.place)).and_then(|w| w.of).map(|of| of.bits.mask());
        if constants(steps, n).iter().any(|c| c.of.is_some_and(|of| kept(c.at, &of) && along(of.value, of.bits.mask(), bits(c).unwrap_or(low(8 * of.size as u32)), false) != 0)) { return None; }
        let bits_at = |t: &Trace, i: usize| t.parts.get(&i).copied().unwrap_or(0);
        if t.trail.iter().chain(&t.fixed).any(|&i| puts_more(steps, i, bits_at(t, i), bits_at(n, i))) { return None; }
    }
    // Characters are no words, but those of a number that nothing went on of are another member's. The characters of one number lie side by side.
    let characters = |t: &Trace| { let mut at: Vec<u64> = t.inputs.iter().filter(|i| i.size == 1).map(|i| i.addr).collect(); at.sort_unstable(); at.dedup(); at };
    let went = characters(n);
    if parsed && !plain && characters(t).chunk_by(|a, b| a + 1 == *b).any(|text| text.iter().all(|at| !went.contains(at))) { return None; }
    words_read(steps, t, n, parsed, plain)
}

/// The words themselves, for `words_of` and `words_beside`.
fn words_read(steps: &[Step], t: &Trace, n: &Trace, parsed: bool, plain: bool) -> Option<Vec<Asked>> {
    // What a mask left in its place is the rest of a word, and not a number that was taken out: `s->last = 0` of a bitfield clears one member beside the others.
    let in_place = !t.stays.is_empty() && t.kept.iter().all(|i| t.stays.contains(i));
    let mut words: Vec<Asked> = Vec::new();
    for input in t.inputs.iter().filter(|input| input.size > 1 || !parsed) {
        let had = |t: &Trace, lo: u64, size: u64| t.inputs.iter().filter(|i| i.at == input.at && (lo..lo + size).contains(&i.addr))
            .fold(0, |had, i| had | place_in(i, lo));
        let read = loaded_with(&steps[input.at], input.addr, 1);
        let more = || !plain && read.is_some_and(|(lo, size)| {
            let named = had(t, lo, size);
            along(word_read(steps, input.at, (lo, size)).unwrap_or(u64::MAX) & low(8 * size as u32), had(n, lo, size), named, is_ended(steps, t, input.at, lo, named)) != 0
        });
        // Several parts of one load: a turn has all of them, and a mask that cleared a member the others.
        let several = t.inputs.iter().filter(|i| i.at == input.at).count() > 1;
        let (lo, size) = if in_place || several || input.cut.is_some() && more() { read? } else if input.cut.is_none() { (input.addr, input.size) } else { continue };
        let word = Asked { load: input.at, addr: lo, size, needed: had(n, lo, size), named: had(t, lo, size) };
        if !words.contains(&word) { words.push(word); }
    }
    Some(words)
}


/// Whether the last step that made these `bytes` of a register moved a number of 8, 16 or 32 bits down and filled what lies above it with copies of its sign, as `asr w8, w8, #16` does. Two
/// members of a word aren't moved like that: the copies would be of one of them alone. 48 bits can be {i16, i32}.
fn ends_with_its_sign(steps: &[Step], t: &Trace, bytes: u64) -> bool {
    t.trail.first().is_some_and(|&i| {
        let (word, all) = (steps[i].word, 8 * bytes as u32);
        let (first, last) = (word >> 16 & 63, word >> 10 & 63);
        let is_a_number = last >= first && matches!(last - first + 1, 8 | 16 | 32) && last - first + 1 < all;
        word & 0x7f80_0000 == 0x1300_0000 && is_a_number && t.parts.get(&i).is_some_and(|part| part & low(all) == low(all))
    })
}

/// The words, each by its load, its address and its size, that have to have been one number for the word of so many bytes of which `t` is the trace to have been one. Not whether the
/// program calculated it tells that, as it calculates to put the members of a bitfield together, but what it came from: what was taken out of a word as fewer bits than its bytes is a
/// number, and a turn, a copy, a mask and a sum leave open what that was which they had. `Unknown` where nothing says that it was one, as of a constant, and `Apart` where the program put
/// it together. `plain`: code that isn't optimised stored it, which takes a member down before it calculates with it and widens only numbers. `n`: the trace of the bits of it that went on.
pub fn words_in(steps: &[Step], t: &Trace, n: &Trace, bytes: u64, plain: bool) -> Result<Vec<Asked>, How> {
    if is_put_together(steps, t) { return Err(if t.inputs.is_empty() { How::Unknown } else { How::Apart }); }
    if t.end != End::Done || !t.others.is_empty() { return Err(How::Unknown); }
    if ends_with_its_sign(steps, t, bytes) { return Ok(vec![]); }
    let calculated = t.trail.iter().find(|i| !t.kept.contains(i)).is_some_and(|&i| calculates(steps[i].word));
    if t.inputs.is_empty() && !calculated { return Err(How::Unknown); }
    // Optimised code makes one constant out of another, 0xf424012c by a `sub` of 0x3000 from 0xf424312c, and that is a constant like it. What a loop counted, by the same instruction again, is a number.
    // So is the 7 of `less(9, 2)`, of two registers: the compiler has the difference to a constant of its own in the instruction.
    let (mut seen, sums) = (std::collections::HashSet::new(), |i: &&usize| !t.kept.contains(i) && calculates(steps[**i].word));
    if !plain && t.inputs.is_empty() && t.trail.iter().filter(sums).all(|&i| steps[i].word & 0x1f80_0000 == 0x1100_0000 && seen.insert(steps[i].pc)) { return Err(How::Unknown); }
    // A character of the text that a number was parsed from is no word.
    let parsed = t.trail.iter().any(|&i| is_digit(&steps[i]));
    let mut words = words_of(steps, t, n, parsed, plain).ok_or(How::Apart)?;
    if !plain { return Ok(words); }
    // It widens only numbers, and the sum of two is one.
    let in_place = !t.stays.is_empty() && t.kept.iter().all(|i| t.stays.contains(i));
    let several = |word: &Asked| t.inputs.iter().filter(|i| i.at == word.load).count() > 1;
    words.retain(|word| in_place || several(word) || word.size >= bytes);
    if calculated && !in_place && words.len() > 1 { words.clear(); }
    Ok(words)
}

/// Whether `v`, the bits `all` of a register, can be some bits of the number `n`, of `size` bytes, that have `some` among them. That is cheap to see, and going back from each step
/// of a long loop is not.
fn can_be_of(v: u64, all: u64, (n, size): (u64, u64), some: Bits) -> bool {
    (0..=some.first).any(|first| (some.first + some.width - first..=(8 * size as u32).saturating_sub(first)).any(|width| is_number(v, all, (Bits { first, width }.from(n), u64::from(width.div_ceil(8))))))
}

/// The steps after `at` on the way of a value, last to first, that calculated with a register or moved one up which can have had the number, and the register.
fn could_have(steps: &[Step], trace: &Trace, at: usize, number: (u64, u64), some: Bits) -> Vec<(usize, u8, Option<Up>)> {
    trace.trail.iter().filter(|&&i| i > at).flat_map(|&i| {
        let (step, all) = (&steps[i], low(8 * width_of(steps[i].word) as u32));
        let of: Vec<(u8, Option<Up>)> = if calculates(step.word) {
            sources(step.word, step.nzcv).filter(|_| !some.is_bytes()).unwrap_or_default().into_iter().map(|r| (r, None)).collect()
        } else { moves_up(step.word).map(|up| (up.reg, Some(up))).into_iter().collect() };
        of.into_iter().filter(|&(r, _)| r != 31 && can_be_of(step.x[usize::from(r)] & all, all, number, some)).map(|(r, up)| (i, r, up)).collect::<Vec<_>>()
    }).collect()
}

/// The bits of the number `n`, of `size` bytes, that a step on the way of the value calculated with, where the value has only `some` of them. `of` says where the number lies, and
/// which step loaded or made it. A sum, a product or a quotient had all that was in its register. So had a shift up, a product by a power of two, if it is the shift that lost the
/// others: they had no room in the register, or none in the 8, 16 or 32 bits that the product is of. What it only put in a place beside other numbers can be a part. So can an
/// `index`, which the instruction that scales it cuts too: `T[n & 63]`.
pub fn had_of(steps: &[Step], trace: &Trace, of: &Input, (n, size): (u64, u64), some: Bits, index: bool) -> Option<HadOf> {
    let (at, own) = (of.at, byte_mask(size));
    let bits_at = |i: usize| trace.parts.get(&i).copied();
    // Bits that the code itself puts there, as `| 1` does, are no other number.
    let is_the_codes = |i: usize, r: u32| r == 31 || {
        let t = trace_bits(steps, i, r as u8, low(8 * width_of(steps[i].word) as u32));
        t.end == End::Done && by_the_code(&t)
    };
    let puts = |i: usize| {
        let w = steps[i].word;
        puts_beside(w) && !if w & 0x7f80_0000 == 0x3300_0000 { is_the_codes(i, w & 31) } else { is_the_codes(i, w >> 5 & 31) || is_the_codes(i, w >> 16 & 31) }
    };
    // The next steps that put bits together with what step `i` made.
    let later = |i: usize| {
        let mut later: Vec<usize> = trace.trail.iter().copied().filter(|&j| j > i && (puts_beside(steps[j].word) || sets_bits(steps[j].word))).collect();
        later.sort_unstable();
        later.truncate(PACKED_IN);
        later.retain(|&j| destination(steps[j].word).is_some_and(|rd| trace_bits(steps, j + 1, rd, bits_at(j).unwrap_or(u64::MAX)).trail.contains(&i)));
        later
    };
    let beside = |i: usize| puts(i) || later(i).into_iter().any(puts);
    // How many bits of its register the shift was a product of, if it is the one that lost the others.
    let lost = |i: usize, up: &Up| {
        let width = 8 * width_of(steps[i].word) as u32;
        // One that cuts to 8, 16 or 32 bits is a product of a number of as many, or of what a mask left of one.
        if up.of < width { return Some(up.of).filter(|_| !index && !beside(i)); }
        let made = |i: usize| bits_at(i).filter(|&bits| bits != 0).map(Bits::of);
        // All that there was room for went on: what is missing are the bits that had none, though they can have been 0.
        let all = made(i).is_some_and(|b| b.first <= up.by && b.first + b.width == width);
        if all || (steps[i].x[usize::from(up.reg)] & low(width)) >> (width - up.by) != 0 { return Some(width); }
        // The value has the lowest bits of a product from the code where that set them. What the register had above so many bits is no part of the number: 200 in `456 as u8 * 2`.
        let of_a_type = |i: usize| made(i).filter(|b| b.first == 0 && matches!(b.width, 8 | 16 | 32) && b.width < width).map(|b| b.width);
        of_a_type(i).or_else(|| later(i).into_iter().find_map(of_a_type)).filter(|_| !beside(i))
    };
    // What register `r` had of the number just before step `i`.
    let had = |i: usize, r: u8| {
        let all = low(8 * width_of(steps[i].word) as u32);
        let t = trace_bits(steps, i, r, all);
        let mask = match t.inputs.iter().find(|input| input.at == at) {
            _ if t.trail.contains(&at) => t.parts.get(&at).map_or(own, |bits| bits & own),
            Some(input) => input.addr.checked_sub(of.addr).filter(|by| *by < 8).map(|by| input.cut.map_or(byte_mask(input.size), Bits::mask) << (8 * by) & own)?,
            // An entry of an array that was stored in the window.
            None if t.loads.contains(&at) => own,
            None => return None,
        };
        let bits = Some(mask).filter(|mask| *mask != 0).map(Bits::of).filter(|bits| bits.mask() == mask)?;
        let is_it = is_number(steps[i].x[usize::from(r)] & all, all, (bits.from(n), u64::from(bits.width.div_ceil(8))));
        (is_it && bits.first <= some.first && some.first + some.width <= bits.first + bits.width).then(|| (bits, mask == own & all, is_ended(steps, &t, at, of.addr, mask)))
    };
    could_have(steps, trace, at, (n, size), some).into_iter().find_map(|(i, r, up)| {
        let (bits, uncut, ended) = had(i, r)?;
        let Some(up) = up else { return Some(HadOf { bits, uncut, ended }) };
        // Of a number that is no more than those bits it is all.
        let of = lost(i, &up)?;
        let width = if bits.from(n).checked_shr(of).unwrap_or(0) == 0 { bits.width } else { of };
        Some(HadOf { bits: Bits { width, ..bits }, uncut, ended: ended || width < bits.width })
    })
}

/// Whether the word is a sum, a product, a quotient or a shift by a register.
pub(crate) fn adds_up(word: u32) -> bool { matches!(word >> 24 & 0x1f, 0b1_0001 | 0b0_1011 | 0b1_1011) || word & 0x5fe0_0000 == 0x1ac0_0000 }

/// The same without the shift.
pub fn calculates(word: u32) -> bool { adds_up(word) && word & 0x5fe0_f000 != 0x1ac0_2000 }

/// Whether the word is a sum, a product, a quotient or a shift by a register in 8 bytes, which a compiler has only for a number of as many.
fn adds_up_long(word: u32) -> bool { word >> 31 == 1 && adds_up(word) }

/// Whether the number that is the member `part` of the word that step `i` left was longer when it was put there: as many of its lowest bits went on, and it has more above them. It is
/// looked for as far back as the nearest calculation. One that lies there with others beside it, as the month of a date does, does not say how long it is.
pub fn was_longer(steps: &[Step], i: usize, part: u64) -> bool {
    let all_of = |j: usize| low(8 * width_of(steps[j].word) as u32);
    let longer = |all: u64, of: u64| of.count_ones() == part.count_ones() && all & !low(64 - of.leading_zeros()) != 0;
    let left_longer = |j: usize, of: u64| result(steps, j).is_some_and(|all| longer(all & all_of(j), of)) && (of & 1 == 1 && calculates(steps[j].word) || is_one_shifted(steps, j, of));
    if calculates(steps[i].word) && left_longer(i, part) { return true; }
    let mut known = |r| known_near(steps, i, r);
    let read = crate::bits::needs(steps[i].word, steps[i].nzcv, &steps[i].x, part, &mut known).map(|of| of.regs).unwrap_or_default();
    read.into_iter().any(|(reg, bits)| {
        let t = trace_bits(steps, i, reg, bits);
        if bits & 1 == 1 && longer(steps[i].x[usize::from(reg)] & all_of(i), bits) && t.inputs.iter().all(is_lowest) { return true; }
        let nearest = t.trail.iter().position(|&j| calculates(steps[j].word)).map_or(t.trail.len(), |n| n + 1);
        t.trail[..nearest].iter().any(|j| t.parts.get(j).is_some_and(|&of| left_longer(*j, of)))
    })
}

/// Whether `input` starts with the lowest bit of what was loaded there.
fn is_lowest(input: &Input) -> bool { input.cut.is_none_or(|cut| cut.first == 0) }

/// Whether all that step `at` left in its register is one number that was shifted up: below the bits `part` of it no number is, and what lies above them came from where they did, which
/// have its lowest.
fn is_one_shifted(steps: &[Step], at: usize, part: u64) -> bool {
    let (Some(reg), Some(left)) = (destination(steps[at].word), result(steps, at)) else { return false };
    let (below, above) = (low(part.trailing_zeros()), !low(64 - part.leading_zeros()) & low(8 * width_of(steps[at].word) as u32));
    let of = |bits: u64| trace_bits(steps, at + 1, reg, bits).inputs;
    if part & 1 == 1 || left & below != 0 || !of(below).is_empty() { return false; }
    let own = of(part);
    own.iter().all(is_lowest) && of(above).iter().all(|i| own.iter().any(|o| o.at == i.at && o.addr < i.addr + i.size && i.addr < o.addr + o.size))
}

/// How many of the `most` bytes from byte `lo` of `reg` on, just before step `at`, a number is in that `holds` says a size holds: the fewest that do, whose
/// bits are its own, and those above that can be of one number with them (`one_with`). `None` where no size does.
pub fn width_at(steps: &[Step], at: usize, reg: u8, (lo, most): (u64, u64), holds: &dyn Fn(u64) -> bool) -> Option<u64> {
    let mut size = [1, 2, 4, 8].into_iter().find(|&size| size <= most && holds(size))?;
    while 2 * size <= most && holds(2 * size) && {
        let [lower, upper] = [(lo, lo + size), (lo + size, lo + 2 * size)].map(|(from, to)| span(from, to) as u64);
        one_with(steps, at, reg, lower, upper)
    } { size *= 2; }
    Some(size)
}

/// Where a trace held a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Step(usize),
    Input(Input),
    Constant(Constant),
    /// The number was read by a load that moved it with what lies beside it, into no general register that had it at its start. The lowest bytes of `reg`, as
    /// step `at` reads it, are these bytes, each in its place.
    Moved { at: usize, reg: u8, input: Input },
}

/// Where a trace held a number, and in how many bits where the code says it: a formatter divides all of the number by a power of ten, and nothing else, or
/// compares all of it with a constant. `near`: the register nearest to the digit that had all of the number, just before a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldIn { pub held: Held, pub bits: Option<u32>, pub near: Option<(usize, u8)> }

impl HeldIn {
    /// What to trace to go on from there: the step after the one that put the number in a register, and the bytes of the register that hold `n`, or its
    /// magnitude where a formatter had only that: as many as the code says, and where it doesn't as many as `width_at` says.
    pub fn seed(&self, steps: &[Step], n: &Num) -> Option<(usize, Live)> {
        let (at, reg, lo, bytes) = match &self.held {
            Held::Moved { at, reg, input } => (at.checked_sub(1)?, *reg, 0, input.size),
            Held::Step(at) | Held::Constant(Constant { at, .. }) => (*at, destination(steps.get(*at)?.word)?, 0, width_of(steps[*at].word)),
            Held::Input(input) => {
                let (reg, lo) = read_into(steps.get(input.at)?, input.addr, input.size)?;
                (input.at, reg, lo, input.size)
            }
        };
        let value = steps.get(at + 1)?.x[usize::from(reg)] >> (8 * lo);
        let told = self.bits.map(|bits| u64::from(bits / 8).min(bytes));
        let held = |n: &Num| match told { Some(size) => n.holds(value, size).then_some(size), None => width_at(steps, at + 1, reg, (lo, bytes), &|size| n.holds(value, size)) };
        let size = held(n).or_else(|| held(&Num { neg: false, ..*n }))?;
        Some((at + 1, Live { reg: Reg::X(reg), lo, hi: lo + size }))
    }
}

/// What the trace of a digit that `held` is given is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Of {
    /// The character: the byte of the register that arithmetic left it in.
    Character,
    /// The address of the character's entry in a table of the ten digits, by the load that read it.
    Digits,
    /// The address of an entry in a table of the pairs of digits from `00` to `99`, by the load that read the character or the pair it is in.
    Pairs,
    /// The address of an entry in a table of the three digits of each number from 100 to 999, by the load that read the character or two of the three. The
    /// `http` crate writes a status from one.
    Triples,
}

/// `count` digits of the number, the last of them at place `from`.
fn digits(n: &Num, from: u32, count: u32) -> u64 {
    10u128.checked_pow(from).map_or(0, |ten| (u128::from(n.abs) / ten % 10u128.pow(count)) as u64)
}

/// Which table of digits the character at address `at`, the digit at `place` of `n`, is an entry of: `Of::Digits` where the ten bytes that have the
/// digit there are `0123456789` (or, for a negative number, whose digits index a table backwards from its middle, `9876543210`), `Of::Pairs` where
/// the two hundred that have a pair with the digit there are `00` to `99`, and `Of::Triples` where the 2,700 that have the number's three digits there are
/// `100` to `999`. `None` for every other place. `read` gives `len` bytes at an address, or nothing where they are not all there.
///
/// Only the table's own bytes say what an index means. A string that is copied by its index, and names whose code is their index, are read by the
/// same instructions as digits are.
pub fn table_of(read: &mut dyn FnMut(u64, usize) -> Option<Vec<u8>>, at: u64, n: &Num, place: u32) -> Option<Of> {
    let mut has = |before: u64, want: &[u8]| {
        at.checked_sub(before).filter(|start| start.checked_add(want.len() as u64).is_some()).and_then(|start| read(start, want.len())).is_some_and(|b| b == want)
    };
    let digit = digits(n, place, 1);
    if has(digit, b"0123456789") || n.neg && has(9 - digit, b"9876543210") { return Some(Of::Digits); }
    let pairs: Vec<u8> = (0..100u8).flat_map(|p| [b'0' + p / 10, b'0' + p % 10]).collect();
    // The digit is second in the pair that ends with it, or first in the one it starts.
    let second = has(2 * digits(n, place, 2) + 1, &pairs);
    if second || place > 0 && has(2 * digits(n, place - 1, 2), &pairs) { return Some(Of::Pairs); }
    let triples: Vec<u8> = (100..1000).flat_map(|t| [t / 100, t / 10 % 10, t % 10]).map(|d| b'0' + d as u8).collect();
    let index = in_triples(n).filter(|_| place < 3)?;
    has(3 * index + 2 - u64::from(place), &triples).then_some(Of::Triples)
}

/// Which entry of a table of the numbers from 100 to 999 is that of `n`.
fn in_triples(n: &Num) -> Option<u64> { (!n.neg && n.abs < 1000).then(|| n.abs.checked_sub(100)).flatten() }

/// The most registers `held` looks at before it gives up. A formatter's chain from a digit to its number is a few per digit.
const HELD_LOOKS: usize = 4096;

/// The deepest `held` recurses, from a digit to the digits it was made from. A debug build's test thread has 2 MiB of stack.
const HELD_DEPTH: usize = 256;

/// Where `trace` held the number `n`: the step that made it, the input it was read from, or the constant it is. `None` is "not known" and is
/// the answer wherever the code is not one this knows for making decimal digits, because a place named wrongly sends the user to a line the
/// number never passed.
///
/// `trace` is of one digit of the number's text, and `of` says what of it. For `Of::Character` its seed is the byte that holds the character, and that
/// is the lowest of one general register: a character that arithmetic left higher up in one is not known. For the others, the character
/// was read from a table of that kind, and the trace is of the load's address: its `from` is the load and its seed that load's `address_seed`. A
/// trace that is not what `of` says is `None`. `place` is which digit it is, counted from the number's last one, which is 0: the `5` of `1057` is at
/// place 1.
///
/// Equal values prove nothing: the divisor 10 equals the number 10, the character '5' the number 53, a page count of 1 the one item on it. So
/// this goes by how decimal digits are made, and a value only confirms it. It goes back from the character through the registers that hold
/// digits of the number, each known by its place in the formatter:
///
/// 1. The character is `'0'` added to or or-ed into a register that holds the digit, or the entry of a table: of digits, whose index is the digit a
///    division left, or of pairs of digits, whose index, or half its byte offset, is the pair the digit is in. Or it is the entry of a table of triples,
///    whose byte offset is three times what is left of the number when 100 is taken from it.
/// 2. A register that holds digits of the number was made from another that holds them (a copy, a change of width, a step that hands it on by the
///    code (`kept_by_code`), or the negation of a negative number's), or is the quotient of one that holds more, by a power of ten, or the
///    remainder of one, less a power of ten times that quotient. The power is the code's (`linear`), and says which digits the other holds.
/// 3. The first register that holds the whole number ends that, and from there `origin` goes back only through steps that were handed the number, to
///    the one that made it, the constant or the input. A 1 or a 0 read from memory is data, and `x * 10` with `x` loaded as 1 is a product, which made
///    the 10.
///
/// Each register must hold exactly the digits that `place` and the powers of ten on the way call for. Any other step, a register the window does
/// not account for, two places, and more than `HELD_LOOKS` registers or `HELD_DEPTH` levels are `None`. So is a digit that has data in it (`(d | x)`
/// with `x` loaded), and an entry of a table that is found by two registers (`XD[upper][d]`), where the code does not say which one is the digit.
///
/// An index says which entry was read, and not what is in it, and a number below a hundred is its own index in a table of pairs. So the kind of table is
/// for the caller to find out, from its bytes (`table_of`). One that says `Of::Pairs` of a string of two bytes a character, which a loop copies by its
/// index, is told that the 1 at index 1 was held in the loop's counter.
pub fn held(steps: &[Step], trace: &Trace, n: &Num, place: u32, of: Of) -> Option<HeldIn> {
    let mut walk = Walk { steps, n, looks: 0, depth: 0, done: HashMap::new(), made: HashMap::new(), neutral: HashMap::new() };
    let digits = match (of, trace.seed.as_slice()) {
        (Of::Character, [Live { reg: Reg::X(reg), lo: 0, hi: 1 }]) => walk.character(trace.from, *reg, place).into_iter().collect(),
        (Of::Digits | Of::Pairs | Of::Triples, seed) if !seed.is_empty() && steps.get(trace.from).is_some_and(|load| address_seed(load) == seed) => walk.entry(trace.from, place, of),
        _ => return None,
    };
    // Two places are no answer.
    let places: Vec<HeldIn> = digits.into_iter().flat_map(|d| walk.places(d)).collect();
    let near = places.iter().filter_map(|p| p.near).max();
    places.iter().max_by_key(|p| p.bits).filter(|one| places.iter().all(|p| same_place(&p.held, &one.held))).map(|one| HeldIn { near, ..*one })
}

/// The last step that put two numbers together, bits of both of which are in the value that `trace` is of. `None` where they were one before that: one step had made
/// both and left the same number, or they lay side by side in memory.
pub fn put_together(steps: &[Step], trace: &Trace) -> Option<usize> {
    let kept = trace.trail.iter().take_while(|i| trace.kept.contains(i)).count();
    let bits = |i: &usize| trace.parts.get(i).map_or(0, |bits| bits.count_ones());
    let left = |i: usize| destination(steps[i].word).zip(steps.get(i + 1)).map(|(reg, after)| after.x[usize::from(reg)] & low(8 * width_of(steps[i].word) as u32));
    let of_one = |join: &usize| match trace.trail.get(kept) { Some(i) => bits(i) >= bits(join) && left(*i) == left(*join), None => trace.inputs.len() + trace.numbers.len() == 1 };
    trace.trail[..kept].iter().copied().find(|i| trace.joins.contains(i)).filter(|j| !of_one(j))
}

/// Whether the word only puts bits of registers in other places, or leaves some out: a shift by a number of the code, a member taken out or put in, a mask of the code's, `orr`,
/// and what turns bytes round.
pub fn moves_bits(w: u32) -> bool {
    turns_round(w) || w & 0x1f00_0000 == 0x1300_0000 || w & 0x7f80_0000 == 0x1200_0000 || w & 0x7f20_0000 == 0x2a00_0000
}

/// Whether a sum, or an `and`, `or` or `xor` of two registers, itself shifts what it reads of `reg` to bit `first`, where the member begins that it adds to: `add w8, w8, w9, lsl #8`. What begins below that is another number: twice
/// a byte with a sign is the sum in the top byte from bit 23 on. Nor where it reads the register for its other operand too.
fn shifts_to(w: u32, reg: u8, first: u32) -> bool {
    let (rn, rm) = (w >> 5 & 31, w >> 16 & 31);
    matches!(w & 0x1fe0_0000, 0x0b00_0000 | 0x0a00_0000) && rm == u32::from(reg) && rn != rm && w >> 10 & 63 == first
}

/// Whether a sum adds a product that the code puts at bit `first`, where the member begins that it adds to: `s + n * 0x300` from bit 8 on. A product can begin above that, by 0xa00, where
/// the member has a bit of its own there.
pub(crate) fn adds_product_at(w: u32, first: u32, known: &mut dyn FnMut(u8) -> Known) -> bool {
    let [rn, rm, ra] = [w >> 5 & 31, w >> 16 & 31, w >> 10 & 31].map(|r| r as u8);
    if w & 0x7f00_8000 != 0x1b00_0000 || !matches!(w >> 21 & 7, 0 | 1 | 5) || ra == 31 || is_factor(w, ra) || is_factor(w, 31) { return false; }
    let from = known(rn).zeros.trailing_ones() + known(rm).zeros.trailing_ones();
    from == first || from > first && known(ra).zeros.checked_shr(first).unwrap_or(1) & 1 == 0
}

/// Whether `reg` is one of the two that a word multiplies.
pub(crate) fn is_factor(w: u32, reg: u8) -> bool { [w >> 5 & 31, w >> 16 & 31].contains(&u32::from(reg)) }

/// How many steps `first_of_moved` looks at.
const MOVES_MAX: usize = 64;

/// The step that had made the number before others took it apart and put it together again, as `htons` and `ntohs` do with a port, or `n >> 8` and `n` that are stored and read
/// back by `b[0] << 8 | b[1]`: all after it only moved bits, and it left this number, in all of its register or in the bytes of it that went on. All that the value was made of went
/// through it: of `kind << 8 | length` with a kind of 0 the length is not the number. Only the zeros of a longer number can have come in after it (`only_zeros`).
fn first_of_moved(steps: &[Step], trace: &Trace) -> Option<usize> {
    let left = |i: usize| Some((result(steps, i)? & low(8 * width_of(steps[i].word) as u32), *trace.parts.get(&i)?));
    // It can be asked for where it lies in a byte or a word, above other bits.
    let v = trace.trail.first().and_then(|&i| left(i)).map(|(all, part)| (all & part) >> part.trailing_zeros().min(63)).filter(|v| *v != 0)?;
    let whole = trace.asked.zip(steps.get(trace.from)).map(|(reg, step)| step.x[usize::from(reg)]);
    // What left none of its bits where the value has its own made another number, that the value was put beside.
    let beside = |i: usize| left(i).is_some_and(|(all, part)| all != 0 && all & part == 0 && !Bits::of(part).is_bytes());
    let n = trace.trail.iter().take(MOVES_MAX).take_while(|i| moves_bits(steps[**i].word) || beside(**i)).count();
    if !trace.trail[..n].iter().any(|i| turns_round(steps[*i].word) || trace.joins.contains(i)) { return None; }
    let through = |i: usize| {
        let Some(t) = destination(steps[i].word).zip(trace.parts.get(&i)).map(|(rd, part)| trace_bits(steps, i + 1, rd, *part)) else { return false };
        // The members of a struct that one instruction loaded are as many inputs.
        trace.inputs.iter().all(|a| t.inputs.iter().any(|b| b.at == a.at && b.meets(a)) || only_zeros(steps, trace, i, a))
    };
    // The number is all that was turned. A mask after that can have left out none of it, as `& 0x1fff` of the 4485 that two bytes of a sum are, or made another: `& 0xff` of 210000021.
    let (mut turned, mut natural, mut joined, mut made) = (None::<u32>, true, false, None);
    for (at, &i) in trace.trail.iter().enumerate().take((n + 1).min(trace.trail.len())) {
        let Some((all, part)) = left(i) else { continue };
        let width = 64 - part.leading_zeros();
        let of = turned.or((joined && width.is_multiple_of(8)).then_some(width)).filter(|&of| of >= width);
        // Fewer of its bytes can be asked for than the register has, where all of the number came back to that: 22677 of 210000021.
        // Whole bytes, that is: a mask of 13 bits after it made another number.
        let had = all == v || part == low(width) && (Some(all) == whole && width.is_multiple_of(8) || of.is_some_and(|of| all & low(of) == v));
        if at > 0 && had && !makes_constant(steps, i) && through(i) { made = Some(i); }
        joined |= trace.joins.contains(&i);
        if turns_round(steps[i].word) {
            // Every other turn left the bytes in the order of the number: of all that it turns, those above where the number begins are its. One byte by itself has no order.
            let all = 8 << (steps[i].word >> 10 & 3);
            if natural { turned = Some(all - part.trailing_zeros() % all / 8 * 8).filter(|&of| of > 8); }
            natural = !natural;
        }
    }
    made
}

/// Whether the input came to the value only after step `i`, in a longer number that has no bit set where the value has its own: a 18 whose upper four bits are asked for.
/// Whole bytes can be a member that is 0, and that is one of the value's numbers.
fn only_zeros(steps: &[Step], trace: &Trace, i: usize, input: &Input) -> bool {
    let zeros = |j: usize| {
        let (step, bits) = (&steps[j], low(8 * width_of(steps[j].word) as u32));
        let read = trace.parts.get(&j).and_then(|part| needs(step.word, step.nzcv, &step.x, *part, &mut |r| known_near(steps, j, r)));
        read.into_iter().flat_map(|of| of.regs).filter(|&(r, part)| r != 31 && !Bits::of(part).is_bytes() && step.x[usize::from(r)] & part == 0 && step.x[usize::from(r)] & bits != 0)
            .any(|(r, part)| trace_bits(steps, j, r, part).inputs.iter().any(|b| b.at == input.at && b.meets(input)))
    };
    trace.trail.iter().any(|&j| j > i && zeros(j))
}

/// Whether the pieces `of` a number of so many bytes were put together again as that number turned round, as `x << 5 | x >> 27` does.
pub fn is_turned(steps: &[Step], trace: &Trace, of: &[Input], (number, size): (u64, u64)) -> bool {
    let bits = 8 * size as u32;
    let by = |left: u64| (1..bits).any(|n| left == (number << n | number >> (bits - n)) & low(bits));
    trace.trail.iter().filter(|i| moves_bits(steps[**i].word)).any(|&j| {
        let Some((left, rd)) = result(steps, j).zip(destination(steps[j].word)) else { return false };
        // All of a number that is the same however it is turned, 0 for one, says nothing.
        if by(number) || !by(left & low(bits)) { return false; }
        let t = trace_bits(steps, j + 1, rd, low(bits));
        t.inputs.len() == of.len() && t.inputs.iter().all(|a| of.iter().any(|b| b.at == a.at && b.is_at(a)))
    })
}

/// The inputs that the value was put beside after it had been made (`first_of_moved`): zeros of other numbers, and nothing that it was computed from.
pub fn put_beside(steps: &[Step], trace: &Trace) -> Vec<Input> {
    let Some((i, (rd, part))) = first_of_moved(steps, trace).and_then(|i| Some((i, destination(steps[i].word).zip(trace.parts.get(&i).copied())?))) else { return vec![] };
    let t = trace_bits(steps, i + 1, rd, part);
    trace.inputs.iter().filter(|a| !t.inputs.iter().any(|b| b.at == a.at && b.meets(a))).copied().collect()
}

/// The step that made the value which `trace` is of, where arithmetic did: the one that wrote the register the value was in, or, where that step was handed the
/// value in another register and only passed it on by the code (`passed_on`), the one that wrote that register, and so on back. `None` where no step computed
/// the value, and for one that is not in the low bytes of a general register.
///
/// What a step leaves in its register says nothing by itself: the 5 of `10 - b` is made by the subtraction, though the step that made `b` left a 5 too.
///
/// Nor did a step make it that put it in a word beside others, or that took it out of one where it had been computed by itself (`Trace::aside`). One that took
/// some bits of a longer number made another number of it. And one that turned its bytes round when they lay the other way only put it together again.
pub fn maker(steps: &[Step], trace: &Trace) -> Option<usize> {
    let from = |i: usize| {
        let (reg, bits) = (destination(steps[i].word)?, Bits::of(*trace.parts.get(&i)?));
        if bits.first == 0 && bits.width.is_multiple_of(8) { maker_of(steps, i + 1, reg, bits.width) } else { Some(i) }
    };
    if let Some(i) = first_of_moved(steps, trace) { return from(i).or(Some(i)); }
    let kept = trace.trail.iter().take_while(|i| trace.kept.contains(i)).count();
    // Two parts that are both followed are a number only from where they were put together, or, where some bits of that were taken out after, from there.
    if let Some(j) = put_together(steps, trace) {
        return Some(trace.trail.iter().take_while(|i| **i > j).filter(|i| trace.taken.iter().any(|t| t.at == **i && t.of(steps).is_some())).last().copied().unwrap_or(j));
    }
    let made = trace.trail.get(kept).copied();
    if let Some(j) = made.filter(|j| kept > 0 && trace.aside.contains(j)) { return Some(j); }
    // Taken out of the word that it had been put in after it was made. A shift by itself puts nothing beside anything: `lsl` and `lsr` by 16 cut a number to 16 bits.
    let took = |i: &usize| trace.taken.iter().any(|t| t.at == *i);
    let shift = |i: &usize| matches!(steps[*i].word >> 23 & 0xff, 0b1010_0110 | 0b0010_0110);
    let last = trace.taken.first().map_or(0, |t| t.at);
    if let Some(j) = made.filter(|&j| trace.kept.iter().any(|p| (j + 1..last).contains(p) && !took(p) && !shift(p))) { return from(j); }
    // Before the steps that put it in, up to one that took it out.
    let put = trace.trail[..kept].iter().take_while(|i| !took(i)).count();
    match (put, trace.trail.get(put)) {
        (1.., Some(&i)) => from(i),
        (1.., None) => trace.trail.first().copied(),
        _ => match trace.seed.as_slice() {
            &[Live { reg: Reg::X(reg), lo: 0, hi }] => maker_of(steps, trace.from, reg, 8 * hi as u32),
            [] => made.and(trace.trail.first().copied()).and_then(from),
            _ => None,
        },
    }
}

/// The same of the low `bits` of `reg` just before step `at`.
fn maker_of(steps: &[Step], mut at: usize, mut reg: u8, bits: u32) -> Option<usize> {
    let mut maker = None;
    // The number is asked for by no rule used here.
    let mut walk = Walk { steps, n: &Num { neg: false, abs: 0 }, looks: 0, depth: 0, done: HashMap::new(), made: HashMap::new(), neutral: HashMap::new() };
    while let Some(Held::Step(j)) = walk.made(at, reg, bits) {
        maker = Some(j);
        // An extension with the sign of a number below zero passes it on in more bits.
        let extends = steps[j].word & 0xffc0_0000 == 0x9340_0000;
        let Some(earlier) = walk.passed_on(j, bits).or_else(|| if extends { walk.kept_by_code(j).map(|reg| (j, reg)) } else { None }) else {
            // Whether the step was handed the value or made it can be what the code does not say.
            if walk.untold(j) { return None; }
            break
        };
        (at, reg) = earlier;
    }
    maker
}

/// The last of the steps between two of them that left out some bits of a number on the way to the value: `& 7` makes 3 of 11, wherever the 11 lay in a word by then. It is a number
/// that one step calculated or one load read. One that took a whole number out of a word left only its neighbours, and made nothing. Nor did one that took -8 to 4 bytes, where the
/// value can have a sign (`signed`): of 4294967304 that leaves 8.
///
/// A step that added to a member in its place, as `state += 1 << 8` does, made the member's number and left what lies beside it. Taking that out makes nothing.
pub fn last_cut(steps: &[Step], trace: &Trace, between: std::ops::Range<usize>, signed: bool) -> Option<usize> {
    let cut = |(take, up, clears): (Take, i32, bool)| {
        let (left, own) = (result(steps, take.at)?, trace_bits(steps, take.at, take.reg, take.bits));
        let read = steps[take.at].x[usize::from(take.reg)];
        let all = if signed && read as i64 == i64::from(left as i32) { read & low(8 * width_of(steps[take.at].word) as u32) } else { read };
        let (first, v) = (take.bits.trailing_zeros() as i32, (all & take.bits) >> take.bits.trailing_zeros());
        let has = |word: u64, bit: i32| (0..64).contains(&bit) && word >> bit & 1 == 1;
        // What a number was calculated of is no part of the value: of 11 and 23 in one word, the digit 3 of the 23 is not the 3 that the mask left of the 11.
        let mut of_others: HashSet<usize> = HashSet::new();
        let mut made = Vec::new();
        for &i in own.trail.iter().filter(|&&i| calculates(steps[i].word)) {
            let (Some(number), Some(&part), Some(rd), false) = (result(steps, i), own.parts.get(&i), destination(steps[i].word), of_others.contains(&i)) else { continue };
            let t = trace_bits(steps, i + 1, rd, part);
            of_others.extend(t.trail.into_iter().chain(t.inputs.iter().map(|input| input.at)));
            let (step, own) = (&steps[i], low(8 * width_of(steps[i].word) as u32));
            let in_place = part & 1 == 0 && sources(step.word, step.nzcv).is_some_and(|regs| regs.iter().any(|&r| r != 31 && (step.x[usize::from(r)] ^ number) & own & !part == 0));
            made.push((number & own, part, in_place));
        }
        let read = own.inputs.iter().filter(|input| !of_others.contains(&input.at)).filter_map(|input| {
            let (lo, bytes) = loaded_with(&steps[input.at], input.addr, 1).filter(|(_, bytes)| *bytes <= 8)?;
            let bits = bits_of(input);
            // Not the register that it updates with its address.
            let (reg, _) = read_into(&steps[input.at], lo, bytes)?;
            Some((steps.get(input.at + 1)?.x[usize::from(reg)] & low(8 * bytes as u32), low((bits.end - bits.start) as u32).checked_shl((bits.start - 8 * lo) as u32)?, false))
        });
        // The first of them that had the value's bits, and the nearest bit of it on each side of those. Many numbers have a 0 somewhere: one that a mask left is the lowest bits of
        // a number that has others above them.
        let (number, part, in_place) = made.into_iter().chain(read).find(|(number, part, _)| *part != 0 && (number & part) >> part.trailing_zeros() == v && (v != 0 || part & 1 == 1 && number & !part != 0))?;
        // One that cleared the lowest bits of a number kept the others where they are, and that is no member.
        if in_place && !clears { return None; }
        let bits = Bits::of(part);
        let near = [(0..bits.first).rev().find(|&b| number >> b & 1 == 1), (bits.first + bits.width..64).find(|&b| number >> b & 1 == 1)];
        near.into_iter().flatten().map(|b| b as i32 - bits.first as i32 + first).any(|b| has(all, b) && !has(left, b + up)).then_some(take.at)
    };
    // One that cleared the lowest bits is known by those: the others are where they were.
    let cleared = trace.sets.iter().filter_map(|take| Some((Take { bits: trace.parts.get(&take.at)? & !take.bits, ..*take }, 0, true)));
    let moved = trace.passed.iter().map(|take| (*take, trace.parts.get(&take.at).map_or(0, |part| part.trailing_zeros() as i32 - take.bits.trailing_zeros() as i32), false));
    moved.chain(cleared).filter(|(take, ..)| take.at > between.start && take.at < between.end).filter_map(cut).max()
}

/// Memory read twice with nothing written between is one place, however many loads read it and however much of it each did.
fn same_place(a: &Held, b: &Held) -> bool {
    match (a, b) {
        (Held::Step(x), Held::Step(y)) => x == y,
        (Held::Constant(x), Held::Constant(y)) => x.at == y.at,
        (Held::Input(x) | Held::Moved { input: x, .. }, Held::Input(y) | Held::Moved { input: y, .. }) => x.addr == y.addr,
        _ => false,
    }
}

/// A register that holds digits of the number, as step `at` reads it: its low `bits` are `value`, the digits from place `from` up or the last few
/// of those, or for a negative number the negative of that. `read`: a division by a power of ten read those bits of it, and no more, or an ordered comparison
/// did.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Digits { at: usize, reg: u8, bits: u32, from: u32, value: u64, read: bool }

/// What a step computed from one register and the code: the low `bits` of `reg` times `num` over `den`, rounded, and `plus` added.
struct Linear { reg: u8, bits: u32, num: u128, den: u128, plus: u64 }

/// A register, as step `at` reads it, that is added into an address `times` times.
#[derive(Clone, Copy)]
struct Term { at: usize, reg: u8, bits: u32, times: u64 }

/// How many whole bytes, in bits, a mask of the lowest ones leaves of `bits`, where it leaves fewer.
fn is_cut(mask: u64, bits: u32) -> Option<u32> {
    let own = mask.trailing_ones();
    (own >= 8 && own < bits && own.is_multiple_of(8) && mask == low(own)).then_some(own)
}

/// Of an addition of two registers, how many bits of the second are added, and how many times.
fn adds(word: u32) -> Option<(u32, u64)> {
    let amount = (word >> 10) & 0x3f;
    if word & 0x5fe0_0000 == 0x0b00_0000 { return Some((8 * width_of(word) as u32, 1 << amount)); }
    (word & 0x5fe0_0000 == 0x0b20_0000).then(|| (8 << ((word >> 13) & 3), 1 << (amount & 7)))
}

/// Whether multiplying by `num` and dividing by `den` divides by `10^e`: exactly, or as a compiler does it, by the least `num` that is a tenth, a
/// hundredth and so on of a power of two (0xcccccccd of 2^35), and is no more than a 64th over it.
fn divides_by_ten(num: u128, den: u128, e: u32) -> bool {
    let ten = 10u128.pow(e);
    num.checked_mul(ten).is_some_and(|p| p == den || den.is_power_of_two() && p > den && p - den < ten && p - den <= den >> 6)
}

/// Whether nothing of what a finished trace followed is data: an input, a comparison's answer, the stack pointer or an address.
pub fn by_the_code(t: &Trace) -> bool { t.inputs.is_empty() && t.others.is_empty() && t.bases.is_empty() }

/// Where a number was before the step that has it as its result.
enum Origin { At(Digits), Found(Vec<HeldIn>), Here, Unknown }

/// How many steps before a digit is taken a formatter can have asked how many the number has.
const COMPARED_BEFORE: usize = 256;

/// The register that `word` compares with an immediate, or with another register.
fn compares(word: u32) -> Option<(u8, Option<u8>)> {
    let (rn, rm) = ((word >> 5 & 31) as u8, (word >> 16 & 31) as u8);
    if word & 0x7f80_001f == 0x7100_001f && rn != 31 { return Some((rn, None)); }
    (word & 0x7fe0_fc1f == 0x6b00_001f && rn != 31 && rm != 31).then_some((rn, Some(rm)))
}

struct Walk<'a> {
    steps: &'a [Step],
    n: &'a Num,
    looks: usize,
    depth: usize,
    done: HashMap<Digits, Vec<HeldIn>>,
    made: HashMap<(usize, u8, u32), Option<Held>>,
    /// Whether the identity `kept` found at a step holds by the code, and `None` where the code does not say: the step, the register it kept and the
    /// neutral register.
    neutral: HashMap<(usize, u8, u8), Option<bool>>,
}

impl Walk<'_> {
    /// What `look` finds, one level deeper, or nothing past `HELD_DEPTH` levels.
    fn deeper<T: Default>(&mut self, look: impl FnOnce(&mut Self) -> T) -> T {
        if self.depth >= HELD_DEPTH { return T::default(); }
        self.depth += 1;
        let found = look(self);
        self.depth -= 1;
        found
    }

    /// Whether the low `bits` of the register are `value`, or its negative where the number is negative.
    fn holds(&self, at: usize, reg: u8, bits: u32, value: u64) -> bool {
        let x = self.steps[at].x[usize::from(reg)];
        reg != 31 && (x & low(bits) == value || self.n.neg && x.wrapping_neg() & low(bits) == value)
    }

    /// How many bits the digits `value` take in a register, with the sign of a negative number.
    fn own(&self, value: u64) -> u32 { (64 - value.leading_zeros() + u32::from(self.n.neg)).min(64) }

    /// The register as digits of the number, when `value` is what it holds, or what its low `bits` do, and those that the digits take. A step may read less of
    /// a register than the number needs: `msub w12, w11, w10, w8` takes a digit from a 64-bit number in x8.
    fn exactly(&self, at: usize, reg: u8, bits: u32, from: u32, value: u64) -> Option<Digits> {
        (self.holds(at, reg, 64, value) || self.holds(at, reg, bits.max(self.own(value)), value)).then_some(Digits { at, reg, bits, from, value, read: false })
    }

    /// The register as digits of the number from place `from` up, however many it holds; all of it is looked at first.
    fn some(&self, at: usize, reg: u8, bits: u32, from: u32) -> Option<Digits> {
        let counts = |bits| (1..=20).map(|count| digits(self.n, from, count)).find(|&value| self.holds(at, reg, bits, value));
        counts(64).or_else(|| counts(bits)).map(|value| Digits { at, reg, bits, from, value, read: false })
    }

    /// What made the low `bits` of `reg` just before step `at`: arithmetic, a constant or a load, and `None` for what is not known: the window ends,
    /// an instruction is not followed, the value is not whole in a register, or it is the zero register's or an address from the code.
    fn made(&mut self, at: usize, reg: u8, bits: u32) -> Option<Held> {
        self.looks += 1;
        if self.looks > HELD_LOOKS { return None; }
        if let Some(made) = self.made.get(&(at, reg, bits)) { return *made; }
        let made = self.look(at, reg, bits);
        self.made.insert((at, reg, bits), made);
        made
    }

    fn look(&self, at: usize, reg: u8, bits: u32) -> Option<Held> {
        let here = self.steps.get(at)?.x[usize::from(reg)];
        let t = trace_bits(self.steps, at, reg, low(bits));
        if t.end != End::Done { return None; }
        // What the trace says made it must be the whole of it: a register read from two stores is made by neither.
        // A part from higher up in what the step left is not known. Memory moves bits up or down without a step of its own, by whole bytes.
        let first = t.trail.first().and_then(|j| t.parts.get(j)).is_none_or(|bits| bits.trailing_zeros() < 8);
        let whole = |v: u64| first && (v ^ here) & low(bits) == 0;
        match (t.trail.first(), t.inputs.as_slice()) {
            (Some(&j), _) if result(self.steps, j).is_some_and(whole) => Some(constant_chain(self.steps, j).map_or(Held::Step(j), |(c, _)| Held::Constant(c))),
            (None, [one]) if t.zeros.is_empty() => match input_register(self.steps, one) {
                // Above the bytes that were read are what the loads made of them: zeros, or the sign.
                Some(v) => ((v ^ here) & low(bits) & byte_mask(one.size) == 0).then_some(Held::Input(*one)),
                // No register that it was read into had it at its start, so no value confirms it: the trace says where these very bytes were.
                None => self.moved_as_it_was(at, reg, one).then_some(Held::Moved { at, reg, input: *one }),
            },
            _ => None,
        }
    }

    /// Whether each byte of `reg`, just before step `at`, is the byte of `input` at the same place, all of it: not a copy of its sign, not a zero that a load made
    /// above what it read, and not another of its bytes.
    fn moved_as_it_was(&self, at: usize, reg: u8, input: &Input) -> bool {
        (0..input.size).all(|i| {
            let own = trace_bits(self.steps, at, reg, 0xff << (8 * i));
            own.cleared.is_empty() && own.memory.len() == 1 && own.memory.get(&(input.addr + i)) == Some(&0xff)
        })
    }

    /// The low `bits` of `reg`, when the code alone makes them: a constant, or what was counted from one (the 100 that a loop makes of 1 by ten times 10).
    fn constant(&self, at: usize, reg: u8, bits: u32) -> Option<u64> {
        let t = trace_back(self.steps, at, &[Live { reg: Reg::X(reg), lo: 0, hi: u64::from(bits.div_ceil(8)) }]);
        (t.end == End::Done && by_the_code(&t)).then(|| self.steps[at].x[usize::from(reg)] & low(bits))
    }

    /// The register step `j` hands on unchanged (`kept`), when it does by the code: the operand beside it that made it so (the 1 of a
    /// multiplication, the 0 of an addition or of a product) is a constant or was made from what the kept register was made from. A 1 or 0
    /// read from memory is data, and the number the step returned is then made by it: `x * 10` with `x` loaded as 1 is a product.
    fn kept_by_code(&mut self, j: usize) -> Option<u8> {
        let step = &self.steps[j];
        let reg = kept(step, result(self.steps, j)?)?;
        neutral(step, reg)?.into_iter().all(|other| self.is_neutral_by_code(j, reg, other) == Some(true)).then_some(reg)
    }

    /// Whether step `j` leaves a register's number as it was beside another that the code says nothing of (`is_neutral_by_code`).
    fn untold(&mut self, j: usize) -> bool {
        let step = &self.steps[j];
        let Some(reg) = result(self.steps, j).and_then(|v| kept(step, v)) else { return false };
        neutral(step, reg).is_some_and(|beside| beside.into_iter().any(|r| self.is_neutral_by_code(j, reg, r).is_none()))
    }

    /// Whether `other`, read by step `j` beside the kept register `reg`, is a constant or was made from `reg` (and nothing else but the code):
    /// the quotient `n / 10` beside the `n` that `n - q * 10` keeps when `n` is below 10. A 1 or 0 that `reg` was made from, or that has a bit of
    /// memory, a comparison's answer or an address in it that `reg` has not, is data, and the step made its result from it.
    ///
    /// Not known, `None`, where the other was made of all that a step left in the register and step `j` reads its low half: with zeros above that, or the sign,
    /// which the code did not make, it is one number, or two. With anything else there step `j` left another number than that step did, either way.
    fn is_neutral_by_code(&mut self, j: usize, reg: u8, other: u8) -> Option<bool> {
        if let Some(known) = self.neutral.get(&(j, reg, other)) { return *known; }
        let width = width_of(self.steps[j].word);
        let trace = |r: u8| trace_back(self.steps, j, &[Live { reg: Reg::X(r), lo: 0, hi: width }]);
        let (theirs, mut ours) = (trace(other), trace(reg));
        let known = self.made(j, other, 8 * width as u32).is_some();
        let plain = by_the_code(&theirs);
        // `made` has no answer for the zero register's zero, or for the constant that an instruction filled a vector register with: with nothing of data in a
        // finished trace, and no other step, it is one of those.
        let zero = plain && theirs.end == End::Done && theirs.trail.iter().all(|&i| vector_constant(self.steps[i].word));
        let mut told = true;
        let through = match self.made(j, reg, 8 * width as u32) {
            Some(Held::Step(k)) => {
                // Step `j` can read less of what step `k` left than the other is made of: the low half, beside a quotient of all 64 bits.
                if let (Some(&more), Some(&read), Some(rd)) = (theirs.parts.get(&k), ours.parts.get(&k), destination(self.steps[k].word)) {
                    let (beyond, v) = (more & !read, result(self.steps, k).unwrap_or(0));
                    if beyond != 0 && more & read != 0 {
                        if beyond & !known_near(self.steps, k + 1, rd).zeros == 0 { ours = trace_bits(self.steps, k + 1, rd, more | read); }
                        else { told = v & beyond != 0 && !(v & beyond == beyond && v >> (63 - read.leading_zeros()) & 1 == 1); }
                    }
                }
                theirs.trail.contains(&k)
            }
            made => made.is_some(),
        };
        let of_ours = theirs.memory.iter().all(|(at, bits)| bits & !ours.memory.get(at).copied().unwrap_or(0) == 0)
            && theirs.others.iter().all(|i| ours.others.contains(i)) && theirs.bases.iter().all(|i| ours.bases.contains(i));
        let ok = if zero || known && plain { Some(true) } else { told.then_some(known && through && of_ours) };
        self.neutral.insert((j, reg, other), ok);
        ok
    }

    /// What step `j` computed from one register and the code. Nothing for a step that reads two registers of data, or that this has no rule for; and
    /// both ways for a product of two constants, either of which may be the number.
    fn linear(&mut self, j: usize) -> Vec<Linear> {
        let word = self.steps[j].word;
        let (rn, rm, ra) = (((word >> 5) & 31) as u8, ((word >> 16) & 31) as u8, ((word >> 10) & 31) as u8);
        let (opc, amount, natural) = ((word >> 29) & 3, (word >> 10) & 0x3f, 8 * width_of(word) as u32);
        let one = |reg, bits, num, den, plus| (reg != 31).then_some(Linear { reg, bits, num, den, plus });
        let found = match (word >> 24) & 0x1f {
            // sbfm and ubfm: an extension or a shift right, or a shift left
            0b10011 if (word >> 23) & 1 == 0 && opc != 1 => {
                let rotate = (word >> 16) & 0x3f;
                if amount >= rotate { one(rn, amount + 1, 1, 1 << rotate, 0) } else { one(rn, amount + 1, 1 << (natural - rotate), 1, 0) }
            }
            // and, ands of the low bits, and orr of bits the register has none of
            0b10010 if (word >> 23) & 1 == 0 => {
                let mask = logical_immediate(word);
                if opc != 1 && opc != 2 && mask & mask.wrapping_add(1) == 0 { one(rn, mask.count_ones(), 1, 1, 0) }
                else if opc == 1 && self.steps[j].x[usize::from(rn)] & mask == 0 { one(rn, natural, 1, 1, mask) }
                else { None }
            }
            // add of an immediate
            0b10001 if word & 0x4040_0000 == 0 => one(rn, natural, 1, 1, u64::from((word >> 10) & 0xfff)),
            // add of a register to itself, shifted or read twice, and of its sign bit, which rounds a quotient towards 0
            0b01011 if word & 0x4020_0000 == 0 => match (word >> 22) & 3 {
                0 if self.alike(j, rn, rm) => one(rn, natural, 1 + (1 << amount), 1, 0),
                1 if rn == rm && amount == natural - 1 => one(rn, natural, 1, 1, 0),
                _ => None,
            },
            // udiv, sdiv
            0b11010 if word & 0x7fe0_f800 == 0x1ac0_0800 => self.constant(j, rm, natural).filter(|&d| d != 0).and_then(|d| one(rn, natural, 1, u128::from(d), 0)),
            // madd, smaddl, umaddl, smulh, umulh
            0b11011 if (word >> 15) & 1 == 0 => {
                let (bits, den) = match (word >> 21) & 7 { 1 | 5 => (32, 1), 2 | 6 => (64, 1 << 64), _ => (natural, 1) };
                let Some(plus) = (if ra == 31 { Some(0) } else { self.constant(j, ra, natural) }) else { return Vec::new() };
                return self.factors(j, bits).into_iter().filter_map(|(reg, c)| one(reg, bits, u128::from(c), den, plus)).collect();
            }
            _ => None,
        };
        found.or_else(|| self.kept_by_code(j).and_then(|reg| one(reg, read_bits(word), 1, 1, 0))).into_iter().collect()
    }

    /// The register, and the step that reads it, whose low `bits` step `j` only passed on, by the code: a copy, a change of width, a mask or a shift left and
    /// as far right again (`lsl #16`, `lsr #16`), or an operand beside it that is 0 or 1 in the code; where that left those bits as they were.
    fn passed_on(&mut self, j: usize, bits: u32) -> Option<(usize, u8)> {
        let (at, reg) = match *self.linear(j) {
            [Linear { reg, num, den, plus: 0, .. }] if num == den => (j, reg),
            [Linear { reg, num: 1, den: back, plus: 0, .. }] if back > 1 => {
                let Held::Step(k) = self.made(j, reg, 8 * width_of(self.steps[j].word) as u32)? else { return None };
                match *self.linear(k) { [Linear { reg, num, den: 1, plus: 0, .. }] if num == back => (k, reg), _ => return None }
            }
            _ => (j, self.kept_by_code(j)?),
        };
        // `linear` has an addition of the sign bit as the division it rounds, and that one changes a negative number.
        ((result(self.steps, j)? ^ self.steps[at].x[usize::from(reg)]) & low(bits) == 0).then_some((at, reg))
    }

    /// The factors of the product in step `j` that are not the code's, each with the constant beside it. A number that is itself a constant leaves two,
    /// and so does one beside a register that may be the formatter's constant (`put_away`).
    fn factors(&mut self, j: usize, bits: u32) -> Vec<(u8, u64)> {
        let word = self.steps[j].word;
        let (rn, rm) = (((word >> 5) & 31) as u8, ((word >> 16) & 31) as u8);
        let (data, code, c) = match (self.constant(j, rn, bits), self.constant(j, rm, bits)) {
            (None, Some(c)) => (rn, rm, c),
            (Some(c), None) => (rm, rn, c),
            (Some(n), Some(m)) => return vec![(rn, m), (rm, n)],
            (None, None) => return Vec::new(),
        };
        let fits = (0..20).any(|from| self.some(j, code, bits, from).is_some());
        let reloaded = (fits && self.put_away(j, data, bits)).then(|| (code, self.steps[j].x[usize::from(data)] & low(bits)));
        [(data, c)].into_iter().chain(reloaded).collect()
    }

    /// Whether the low `bits` of `reg` were reloaded from the function's own stack, where nothing in the window wrote them, and only passed on since: copied,
    /// or changed in width. A constant is put away there like any other value, so what a formatter multiplies by can be in such a register, and equal the number.
    fn put_away(&mut self, at: usize, reg: u8, bits: u32) -> bool {
        match self.made(at, reg, bits) {
            Some(Held::Input(input)) => matches!(decode(self.steps[input.at].word), Insn::Load { base: 29 | 31, .. }),
            // Passed on more often than is looked at, it may be.
            Some(Held::Step(j)) => self.deeper(|w| Some(w.passed_on(j, bits).is_some_and(|(at, reg)| w.put_away(at, reg, bits)))).unwrap_or(true),
            _ => false,
        }
    }

    /// The digits by each factor of a product: all of them, or nothing where two factors have digits and it is not known where those of one were. What is
    /// known of the other is then no answer. A constant that is not the number is known: it is what the number was multiplied by.
    fn by_factor(&mut self, ways: Vec<Vec<Digits>>) -> Vec<Digits> {
        let ways: Vec<_> = ways.into_iter().filter(|way| !way.is_empty()).collect();
        let mut lost = |d: Digits| self.places(d).is_empty() && !matches!(self.made(d.at, d.reg, d.bits), Some(Held::Constant(_)));
        if ways.len() > 1 && ways.iter().flatten().any(|&d| lost(d)) { Vec::new() } else { ways.concat() }
    }

    /// Whether two registers step `j` reads are one, or were made at one place.
    fn alike(&mut self, j: usize, a: u8, b: u8) -> bool {
        let same = self.steps[j].x[usize::from(a)] == self.steps[j].x[usize::from(b)];
        a == b || same && matches!((self.made(j, a, 64), self.made(j, b, 64)), (Some(a), Some(b)) if same_place(&a, &b))
    }

    /// The digit that made a character, which is in the low byte of `reg`: `'0'` was added to it.
    fn character(&mut self, mut at: usize, mut reg: u8, place: u32) -> Option<Digits> {
        loop {
            let Held::Step(j) = self.made(at, reg, 8)? else { return None };
            match self.linear(j).as_slice() {
                [l] if l.num == l.den && l.bits >= 8 && l.plus == 0 => (at, reg) = (j, l.reg),
                [l] if l.num == l.den && l.bits >= 8 && l.plus == u64::from(b'0') => return self.exactly(j, l.reg, 8, place, digits(self.n, place, 1)),
                _ => return None,
            }
        }
    }

    /// The places that held the number, going back from a register that holds digits of it. There is one, or two where the number is a constant and
    /// so is what it is multiplied by in a division: 0xcccccccd is the reciprocal of ten, and either may be the other.
    fn places(&mut self, digits: Digits) -> Vec<HeldIn> {
        if let Some(found) = self.done.get(&digits) { return found.clone(); }
        let mut near = None;
        let found: Vec<HeldIn> = self.deeper(|w| w.behind(digits, &mut near)).into_iter().map(|p| HeldIn { near: near.or(p.near), ..p }).collect();
        self.done.insert(digits, found.clone());
        found
    }

    /// Where the number that `d` holds digits of was. `near` gets the first register on the way there that has all of it.
    fn behind(&mut self, mut d: Digits, near: &mut Option<(usize, u8)>) -> Vec<HeldIn> {
        if d.from == 0 && d.value == self.n.abs && !d.read {
            if let Some(places) = self.compared(d) { return places; }
        }
        loop {
            let whole = d.from == 0 && d.value == self.n.abs;
            if whole && near.is_none() { *near = Some((d.at, d.reg)); }
            let mut bits = self.width(d);
            let made = self.made(d.at, d.reg, bits);
            // A copy of 4 bytes made the zeros above them itself, and so did a mask: what was there before is not the number's, and can have been 0 too.
            if let Some(own) = match made { Some(Held::Step(j)) => self.cut_to(j, d, bits), _ => None } { (bits, d) = (own, Digits { bits: own, read: true, ..d }); }
            let here = |held| vec![HeldIn { held, bits: d.read.then_some(bits), near: None }];
            // The number is somewhere only as whole bytes.
            let whole = whole && bits.is_multiple_of(8);
            let j = match made {
                Some(Held::Step(j)) => j,
                Some(at @ Held::Constant(c)) if whole && self.n.holds(c.value, c.size) => return here(at),
                Some(at @ (Held::Input(i) | Held::Moved { input: i, .. })) if whole && self.n.holds(self.steps[d.at].x[usize::from(d.reg)], i.size) => return here(at),
                _ => return Vec::new(),
            };
            if whole && self.is_result(j, bits, d.read) {
                match self.origin(j, d) {
                    Origin::At(earlier) => d = earlier,
                    Origin::Found(places) => return places,
                    Origin::Here => return here(Held::Step(j)),
                    Origin::Unknown => return Vec::new(),
                }
            } else {
                if let Some(places) = self.remainder(j, d) { return places; }
                match self.same(j, d) {
                    Some(earlier) => d = earlier,
                    None => return self.quotient(j, d, 1, 1).into_iter().flat_map(|m| self.places(m)).collect(),
                }
            }
        }
    }

    /// The places of the number that `d` is, by the ordered comparisons of it with powers of ten before step `d.at`: how many digits it has decides how a
    /// formatter goes on, and that asks for all of it. A division of a number that is known to be small reads fewer of its bits, and one digit needs none. It takes
    /// two with different powers, or one of a register that the code had narrowed. A comparison for equality says nothing: a compiler asks with one whether each
    /// of several numbers in a register is what it should be.
    fn compared(&mut self, d: Digits) -> Option<Vec<HeldIn>> {
        let (from, _) = self.handed_from(d.at, d.reg);
        // The last such comparison: where, of what, in how many bits, and with which limit.
        let mut last: Option<(Digits, u32, u64)> = None;
        for at in (d.at.saturating_sub(COMPARED_BEFORE)..d.at).rev() {
            let Some((reg, with)) = compares(self.steps[at].word) else { continue };
            let bits = 8 * width_of(self.steps[at].word) as u32;
            let Some(whole) = self.exactly(at, reg, bits, 0, d.value) else { continue };
            let (came, left) = self.handed_from(at, reg);
            // One of another number that is as high says nothing of this one.
            if came != from || !self.ordered(at, d.at) { continue; }
            let Some(limit) = self.count_of_digits(at, with, bits) else { continue };
            // The code took a part of the register for it: that says how wide it is.
            let narrowed = left < bits;
            let bits = bits.min(left);
            match last {
                None if narrowed => return Some(self.places(Digits { bits, read: true, ..whole })).filter(|p| !p.is_empty()),
                Some((whole, wide, other)) if other != limit => return Some(self.places(Digits { bits: bits.min(wide), read: true, ..whole })).filter(|p| !p.is_empty()),
                Some(_) => {}
                None => last = Some((whole, bits, limit)),
            }
        }
        None
    }

    /// Which power of ten step `at` compares with, or with one less than which, as one does that counts digits. One such comparison can be two questions about two
    /// numbers in a register, that a compiler asks as one; with two different powers it is one number.
    fn count_of_digits(&mut self, at: usize, with: Option<u8>, bits: u32) -> Option<u64> {
        let word = self.steps[at].word;
        let limit = match with { Some(rm) => self.constant(at, rm, bits)?, None => u64::from(word >> 10 & 0xfff) << (12 * (word >> 22 & 1)) };
        (1..=19).map(|e| 10u64.pow(e)).find(|&ten| limit == ten || limit == ten - 1)
    }

    /// Where the number in `reg` at step `at` was before the steps that only passed its low bits on: the step that wrote it there, none for one before the window,
    /// and the register. And how many of its low bits those steps left; a mask of fewer than 8 takes a digit, and not a part of the number.
    fn handed_from(&mut self, mut at: usize, mut reg: u8) -> ((Option<usize>, u8), u32) {
        let mut left = 64;
        loop {
            let Some(j) = (0..at).rev().find(|&j| writes(self.steps[j].word, reg)) else { return ((None, reg), left) };
            let passed = if computes_x(self.steps[j].word, reg) { self.linear(j) } else { Vec::new() };
            let &[Linear { reg: from, bits, num, den, plus: 0 }] = passed.as_slice() else { return ((Some(j), reg), left) };
            if num != den { return ((Some(j), reg), left); }
            if bits >= 8 { left = left.min(bits); }
            (at, reg) = (j, from);
        }
    }

    /// Whether the flags that step `at` set are asked before step `end` for an order: lower, higher, less or greater.
    fn ordered(&self, at: usize, end: usize) -> bool {
        for step in &self.steps[at + 1..end] {
            let w = step.word;
            // b.cond; csel, csinc, csinv and csneg; ccmp and ccmn, which also set them
            let asks = if w & 0xff00_0010 == 0x5400_0000 { Some(w & 0xf) } else if w & 0x1fe0_0000 == 0x1a80_0000 || w & 0x3fe0_0410 == 0x3a40_0000 { Some(w >> 12 & 0xf) } else { None };
            if asks.is_some_and(|cond| matches!(cond, 2 | 3 | 8..=13)) { return true; }
            if sets_flags(w) { return false; }
        }
        false
    }

    /// How many of the low bits of the register of `d` are the digits' own: those that a division read, or as many as were asked for and as the digits take, and
    /// more where they are read or made with those.
    fn width(&self, d: Digits) -> u32 {
        if d.read { return d.bits; }
        let mut bits = d.bits.max(self.own(d.value));
        for wider in [8, 16, 32, 64] {
            if wider <= bits { continue; }
            if !self.holds(d.at, d.reg, wider, d.value) || !one_with(self.steps, d.at, d.reg, low(bits), low(wider) & !low(bits)) { break; }
            bits = wider;
        }
        bits
    }

    /// Whether what lies above the low `bits` of a register is of one number with them.
    fn goes_on(&self, at: usize, reg: u8, bits: u32) -> bool {
        [8, 16, 32, 64].into_iter().find(|&wider| wider > bits).is_some_and(|wider| one_with(self.steps, at, reg, low(bits), low(wider) & !low(bits)))
    }

    /// Whether the number, of `bits`, is the result of step `j`: all of it, or its low bits where those above were made apart from them. A part of a longer
    /// number is not what the step made. `read`: a division said that it is of so many.
    fn is_result(&self, j: usize, bits: u32, read: bool) -> bool {
        let (Some(v), size) = (result(self.steps, j), width_of(self.steps[j].word)) else { return false };
        let own = u64::from(bits / 8);
        self.n.holds(v, size) || own < size && self.n.holds(v, own) && (read || destination(self.steps[j].word).is_some_and(|rd| !self.goes_on(j + 1, rd, bits)))
    }

    /// How many of the lowest bits of what step `j` left are in the low `bits` of the register of `d`, where they are fewer: whole bytes, with all of the number.
    fn cut_to(&self, j: usize, d: Digits, bits: u32) -> Option<u32> {
        let handed = *trace_bits(self.steps, d.at, d.reg, low(bits)).parts.get(&j)?;
        is_cut(handed, bits).filter(|_| d.value <= handed)
    }

    /// The same of the register `reg` that step `j` handed on: by the mask that the instruction has, or the other register, and by what an extension reads.
    fn masked_to(&self, j: usize, reg: u8) -> Option<u32> {
        let (word, x) = (self.steps[j].word, &self.steps[j].x);
        let bits = 8 * width_of(word) as u32;
        let mask = and_of_two(word).map_or(low(read_bits(word)), |(rn, rm)| x[usize::from(if reg == rn { rm } else { rn })]);
        is_cut(mask & low(bits), bits)
    }

    /// The register that step `j` left some of the low bits of, which are the number, where it cut off another that lies above it. A step that cut the number
    /// itself made another one.
    fn cut_off(&mut self, j: usize, d: Digits) -> Option<Digits> {
        let &[Linear { reg, bits, num, den, plus: 0 }] = self.linear(j).as_slice() else { return None };
        if num != den || !self.holds(j, reg, bits, d.value) { return None; }
        let own = self.width(Digits { at: j, reg, bits, read: false, ..d });
        if !own.is_multiple_of(8) || self.goes_on(j, reg, own) { return None; }
        Some(Digits { at: j, reg, bits: if d.read { d.bits.min(bits) } else { own }, ..d })
    }

    /// Where the number was before step `j`, whose result it is: of a number below the power of ten that its last digits are taken with, in the one they are
    /// taken from, which the division can have read more of than this step; else in the register that it hands on by the code.
    fn origin(&mut self, j: usize, d: Digits) -> Origin {
        if let Some(places) = self.remainder(j, d) { return Origin::Found(places); }
        let Some(reg) = self.kept_by_code(j) else {
            if let Some(earlier) = self.cut_off(j, d) { return Origin::At(earlier); }
            return if self.made_here(j, d) { Origin::Here } else { Origin::Unknown };
        };
        let earlier = Digits { at: j, reg, bits: d.bits.min(read_bits(self.steps[j].word)), ..d };
        if let Some(bits) = self.masked_to(j, reg) { return Origin::At(Digits { bits: if d.read { d.bits.min(bits) } else { bits }, read: true, ..earlier }); }
        if !d.read || matches!(earlier.bits, 8 | 16 | 32 | 64) { return Origin::At(earlier); }
        // A mask of some other bits left the number, and what it left out above them can be of the same one or another's.
        let of_one = Digits { read: false, ..earlier };
        if self.width(of_one).is_multiple_of(8) { Origin::At(of_one) } else { Origin::Here }
    }

    /// Whether step `j`, whose result is the number and which `origin` has no register for, made it. It did where no register came back unchanged,
    /// and where one did because of data beside it. It is not known where what is beside it is not, nor for a step that takes ten times a quotient
    /// away and leaves the number whole: that is a formatter's, or one that looks like it, and handed the number on or not by what the quotient was.
    fn made_here(&mut self, j: usize, d: Digits) -> bool {
        let step = &self.steps[j];
        let Some(reg) = result(self.steps, j).and_then(|v| kept(step, v)) else { return true };
        let (beside, bits) = (neutral(step, reg), 8 * width_of(step.word) as u32);
        beside.is_none_or(|b| b.into_iter().all(|r| self.made(j, r, bits).is_some() && self.is_neutral_by_code(j, reg, r).is_some())) && self.taken(j, d).is_none_or(|(_, quotients)| quotients.is_empty())
    }

    /// The same digits in the register that step `j` copied, or took the low bits or the sign of.
    fn same(&mut self, j: usize, d: Digits) -> Option<Digits> {
        if let [l] = self.linear(j).as_slice() {
            if l.num == l.den && l.plus == 0 { return self.exactly(j, l.reg, d.bits.min(l.bits), d.from, d.value).map(|of| Digits { read: d.read, ..of }); }
        }
        let word = self.steps[j].word;
        let (rn, rm, natural) = (((word >> 5) & 31) as u8, ((word >> 16) & 31) as u8, 8 * width_of(word) as u32);
        let negated = match (word >> 24) & 0x1f {
            // sub from 0, and csneg where it negates
            0b01011 => word & 0x4020_fc00 == 0x4000_0000 && (rn == 31 || self.constant(j, rn, natural) == Some(0)),
            0b11010 => word & 0x7fe0_0c00 == 0x5a80_0400 && !holds((word >> 12) & 0xf, self.steps[j].nzcv),
            _ => false,
        };
        if negated { self.exactly(j, rm, d.bits.min(natural), d.from, d.value).map(|of| Digits { read: d.read, ..of }) } else { None }
    }

    /// The digits that step `j` made `d` of by dividing by a power of ten, where what follows it multiplied by `num` and divided by `den`: back
    /// through the shifts and the product a compiler makes a division by a constant of, to the register they lead to.
    fn quotient(&mut self, j: usize, d: Digits, num: u128, den: u128) -> Vec<Digits> {
        let mut found = Vec::new();
        for l in self.linear(j) {
            let (Some(num), Some(den), 0) = (num.checked_mul(l.num), den.checked_mul(l.den), l.plus) else { continue };
            let divided = (1..=d.from.min(19)).find(|&e| divides_by_ten(num, den, e))
                .and_then(|e| self.some(j, l.reg, l.bits, d.from - e)).map(|m| Digits { read: l.bits >= 32, ..m });
            found.push(match divided {
                Some(m) => vec![m],
                None => if let Some(Held::Step(k)) = self.made(j, l.reg, l.bits) { self.deeper(|w| w.quotient(k, d, num, den)) } else { Vec::new() },
            });
        }
        self.by_factor(found)
    }

    /// The places of the digits that step `j` made `d` of by taking away all but the last few: `m - q * 10^k`, where `q` is the quotient of `m`, the two made
    /// from the number at one place. The division says in how many bits it is there, and `j` can read fewer of them.
    fn remainder(&mut self, j: usize, d: Digits) -> Option<Vec<HeldIn>> {
        let (m, taken) = self.taken(j, d)?;
        let of: Vec<HeldIn> = taken.into_iter().flat_map(|q| self.places(q)).collect();
        let more = of.iter().filter_map(|p| p.bits).max().filter(|&bits| bits > m.bits && self.holds(m.at, m.reg, bits, m.value)).map(|bits| Digits { bits, read: true, ..m });
        [Some(m), more].into_iter().flatten().find_map(|m| {
            let mut places = self.places(m);
            let mut known = false;
            for p in &mut places {
                let same = of.iter().filter(|a| same_place(&a.held, &p.held)).max_by_key(|a| a.bits);
                if let Some(a) = same { (known, p.bits) = (true, a.bits.or(p.bits)); }
            }
            known.then_some(places)
        })
    }

    /// For a step that takes a power of ten times a register away from a register that holds digits of the number and leaves `d`: that register, and
    /// what the other must hold, where it does.
    fn taken(&mut self, j: usize, d: Digits) -> Option<(Digits, Vec<Digits>)> {
        let word = self.steps[j].word;
        let (rn, rm, ra) = (((word >> 5) & 31) as u8, ((word >> 16) & 31) as u8, ((word >> 10) & 31) as u8);
        let (natural, form) = (8 * width_of(word) as u32, (word >> 21) & 7);
        // The register it is taken from, and what is taken away: a register, and what it is multiplied by.
        let (from, bits, products) = match (word >> 24) & 0x1f {
            // msub and its long forms, and madd of a negative constant
            0b11011 if ra != 31 && matches!(form, 0 | 1 | 5) => {
                let bits = if form == 0 { natural } else { 32 };
                let mut products = self.factors(j, bits);
                for (_, c) in &mut products {
                    if form == 1 { *c = *c as i32 as u64; }
                    if (word >> 15) & 1 == 0 { *c = c.wrapping_neg(); }
                }
                (ra, bits, products)
            }
            // sub of a register, shifted left or not
            0b01011 if word & 0x40e0_0000 == 0x4000_0000 => (rn, natural, vec![(rm, 1 << ((word >> 10) & 0x3f))]),
            _ => return None,
        };
        // What is left has as many of its low bits as are asked for: above those the register can hold another value.
        let bits_left = natural.min(d.bits);
        let m = Digits { bits: bits_left, ..self.some(j, from, natural, d.from).or_else(|| self.some(j, from, bits_left, d.from))? };
        let taken = products.into_iter().flat_map(|(q, times)| self.quotients(Term { at: j, reg: q, bits, times }, m, d, low(d.bits.min(natural)))).collect();
        Some((m, taken))
    }

    /// The register that `t` is a power of ten times of, as the quotient that leaves `d` of `m`. It may have been multiplied in more than one step
    /// (`q * 5`, then by 2).
    fn quotients(&mut self, t: Term, m: Digits, d: Digits, mask: u64) -> Vec<Digits> {
        let ten = (1..20).find(|&k| (10u64.pow(k) ^ t.times) & mask == 0);
        if let Some(k) = ten { return self.exactly(t.at, t.reg, t.bits, d.from + k, m.value / 10u64.pow(k)).into_iter().collect(); }
        let Some(Held::Step(j)) = self.made(t.at, t.reg, t.bits) else { return Vec::new() };
        let mut found = Vec::new();
        for l in self.linear(j) {
            if l.den != 1 || l.num == 1 || l.plus != 0 { continue; }
            let term = Term { at: j, reg: l.reg, bits: l.bits, times: t.times.wrapping_mul(l.num as u64) };
            found.extend(self.deeper(|w| w.quotients(term, m, d, mask)));
        }
        found
    }

    /// The digits in the index of the entry that the load at step `from` reads, of a table of `of` whose address is the code's: one of them, or a pair.
    /// The pair may have the digit second or first, and the code does not say which.
    fn entry(&mut self, from: usize, place: u32, of: Of) -> Vec<Digits> {
        let Some(Insn::Load { base, addr, .. }) = self.steps.get(from).map(|s| decode(s.word)) else { return Vec::new() };
        let mut terms = vec![Term { at: from, reg: base, bits: 64, times: 1 }];
        if let Addr::Reg { rm, shift, extend } = addr { terms.push(Term { at: from, reg: rm, bits: if extend == 2 || extend == 6 { 32 } else { 64 }, times: 1 << shift }); }
        let Some(&[index]) = self.beside_table(terms).as_deref() else { return Vec::new() };
        if of == Of::Pairs { return self.pair(index, false, place); }
        if of == Of::Triples {
            let three = in_triples(self.n).and_then(|i| self.less_100(index, i)).filter(|(times, _)| *times == 3);
            let numbers = three.map_or(Vec::new(), |(_, numbers)| numbers);
            // Where 100 was taken from two registers, the place of one is no answer when that of the other is not known.
            return if numbers.iter().any(|&d| self.places(d).is_empty()) { Vec::new() } else { numbers };
        }
        if index.times != 1 { return Vec::new(); }
        self.exactly(index.at, index.reg, index.bits, place, digits(self.n, place, 1)).filter(|&digit| self.is_digit(digit)).into_iter().collect()
    }

    /// Whether the code says that an index is a digit of the number. It does by the division that leads from the digit to the number; where the digit is
    /// all of it, there must be one all the same, whose remainder it is. The counter of a loop that copies the start of such a table by its index is 1 at the `1`.
    fn is_digit(&mut self, mut d: Digits) -> bool {
        if d.from != 0 || d.value != self.n.abs { return true; }
        while let Some(Held::Step(j)) = self.made(d.at, d.reg, d.bits) {
            if self.taken(j, d).is_some_and(|(_, quotients)| !quotients.is_empty()) { return true; }
            match self.same(j, d) { Some(earlier) => d = earlier, None => return false }
        }
        false
    }

    /// Of the registers an address is the sum of, those that are not the table's own address from the code, which must be in it once.
    fn beside_table(&mut self, terms: Vec<Term>) -> Option<Vec<Term>> {
        let (mut beside, mut tables) = (Vec::new(), 0);
        for term in terms {
            match self.in_table(term) {
                Some(more) => { tables += 1; beside.extend(more); }
                None => beside.push(term),
            }
        }
        (tables == 1).then_some(beside)
    }

    /// The registers added to a table's address to make `term`, when it is made so.
    fn in_table(&mut self, term: Term) -> Option<Vec<Term>> {
        if term.times != 1 || term.reg == 31 { return None; }
        let t = trace_back(self.steps, term.at, &[Live { reg: Reg::X(term.reg), lo: 0, hi: 8 }]);
        if t.end != End::Done || t.bases.is_empty() { return None; }
        if t.trail.is_empty() && t.inputs.is_empty() { return Some(Vec::new()); }
        let Some(Held::Step(j)) = self.made(term.at, term.reg, 64) else { return None };
        let word = self.steps[j].word;
        let (rn, rm, ra) = (((word >> 5) & 31) as u8, ((word >> 16) & 31) as u8, ((word >> 10) & 31) as u8);
        let whole = |reg| Term { at: j, reg, bits: 64, times: 1 };
        let terms = match (word >> 24) & 0x1f {
            0b10001 => vec![whole(rn)],
            // the base of a load that moves it on, as the loop in which `memmove` copies the entry does
            _ if matches!(decode(word), Insn::Load { base, addr: Addr::PostIndex(_), .. } if base == term.reg) => vec![whole(rn)],
            // add of a register, shifted left or extended
            _ if let Some((bits, times)) = adds(word) => vec![whole(rn), Term { bits, times, ..whole(rm) }],
            0b11011 if matches!((word >> 21) & 7, 0 | 1 | 5) && (word >> 15) & 1 == 0 => {
                let bits = if (word >> 21) & 7 == 0 { 64 } else { 32 };
                let &[(reg, times)] = self.factors(j, bits).as_slice() else { return None };
                vec![whole(ra), Term { at: j, reg, bits, times }]
            }
            _ => vec![whole(self.kept_by_code(j)?)],
        };
        self.deeper(|w| w.beside_table(terms))
    }

    /// How many times `t` is `index`, the number less 100, and the registers that had the number where the 100 was taken from it. Three times a number is made
    /// of sums, shifts and products, and each register on the way must hold as many times the index as the code says.
    fn less_100(&mut self, t: Term, index: u64) -> Option<(u64, Vec<Digits>)> {
        let Some(Held::Step(j)) = self.made(t.at, t.reg, t.bits) else { return None };
        let word = self.steps[j].word;
        let (rn, rm, natural) = (((word >> 5) & 31) as u8, ((word >> 16) & 31) as u8, 8 * width_of(word) as u32);
        let mut part = |reg, bits, times| self.deeper(|w| w.less_100(Term { at: j, reg, bits, times }, index));
        let (times, numbers) = if word & 0x5fff_fc00 == 0x5101_9000 {
            // sub, subs of 100
            (1, vec![self.exactly(j, rn, natural, 0, self.n.abs)?])
        } else if let Some((bits, times)) = adds(word) {
            let ((a, one), (b, other)) = (part(rn, natural, 1)?, part(rm, bits, times)?);
            (a + b, [one, other].concat())
        } else {
            let ways = self.linear(j).into_iter().filter(|l| l.den == 1 && l.plus == 0);
            let mut ways: Vec<_> = ways.filter_map(|l| self.deeper(|w| w.less_100(Term { at: j, reg: l.reg, bits: l.bits, times: l.num as u64 }, index))).collect();
            if ways.len() != 1 { return None; }
            ways.remove(0)
        };
        if self.steps[t.at].x[usize::from(t.reg)] & low(t.bits) != times * index { return None; }
        times.checked_mul(t.times).filter(|&times| times <= 3).map(|times| (times, numbers))
    }

    /// The pair of digits in a pair table's index: the index itself, or half a byte offset that is twice the pair, or that and 1 (`second`).
    fn pair(&mut self, t: Term, second: bool, place: u32) -> Vec<Digits> {
        if t.times != 1 {
            let places = [Some(place), place.checked_sub(1)].into_iter().flatten().filter(|_| t.times == 2);
            return places.filter_map(|from| self.exactly(t.at, t.reg, t.bits, from, digits(self.n, from, 2))).collect();
        }
        let Some(Held::Step(j)) = self.made(t.at, t.reg, t.bits) else { return Vec::new() };
        let mut found = Vec::new();
        for l in self.linear(j) {
            if l.den != 1 || l.plus > u64::from(!second) { continue; }
            found.push(self.deeper(|w| w.pair(Term { at: j, reg: l.reg, bits: l.bits, times: l.num as u64 }, second || l.plus == 1, place)));
        }
        self.by_factor(found)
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
/// `and`, `ands`, `bic`, `bics` and `ubfm`/`sbfm` from bit 0 (an extension or a low mask) with a mask that clears nothing; `add`, `sub`, `orr` (with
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
        // bic and bics, shifted register: the mask clears nothing. The other inverted forms (orn, eon) are not
        0b01010 if (w >> 21) & 1 == 1 && matches!((w >> 29) & 3, 0 | 3) => one(&[(rn, result == zr(rn))]),
        // and, ands, orr, shifted register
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

/// The registers read beside `kept` that made `step` hand it on unchanged: the other operand of an `add`, `sub`, `orr`, `and`, `bic` or `mul` (the 0,
/// 0, 0, all ones, 0 and 1), of a division (the 1), and the factors of `madd` and `msub` that are 0. `Some` of none for a word whose identity
/// is in the word itself (an immediate, a shift, an extension, a select), and `None` where there is no operand to vouch for it: a product
/// that is 0 with neither factor 0, because it wrapped.
fn neutral(step: &Step, kept: u8) -> Option<Vec<u8>> {
    let w = step.word;
    let (rn, rm, ra) = (((w >> 5) & 31) as u8, ((w >> 16) & 31) as u8, ((w >> 10) & 31) as u8);
    let mask = if w >> 31 == 1 { u64::MAX } else { 0xffff_ffff };
    let other = if kept == rn { rm } else { rn };
    let regs = match (w >> 24) & 0x1f {
        // and, bic, orr, add, sub of registers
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

    fn input(addr: u64, size: u64, at: usize) -> Input { Input { addr, size, at, float: false, cut: None } }
    /// `width` bits from bit `first` of those bytes.
    fn bits(addr: u64, size: u64, at: usize, first: u32, width: u32) -> Input { Input { cut: Some(Bits { first, width }), ..input(addr, size, at) } }

    #[test]
    fn what_a_store_wrote() {
        let at = |word: u32| written(&win(&[(word, &[(0, 0x1000), (1, 4)])])[0]);
        assert_eq!(at(0x29012003), Some((0x1008, 8))); // stp w3, w8, [x0, #8]
        assert_eq!(at(0xb9000c08), Some((0x100c, 4))); // str w8, [x0, #12]
        assert_eq!(at(0x3d800000), Some((0x1000, 16))); // str q0, [x0]
        assert_eq!(at(0x78216808), Some((0x1004, 2))); // strh w8, [x0, x1]
        assert_eq!(at(0xa8c17bfd), None); // ldp x29, x30, [sp], #16
        assert_eq!(at(0x0b010048), None); // add w8, w2, w1
    }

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
        assert_eq!(t.inputs, vec![input(0x9000, 1, 0)], "a byte was taken out");
        assert_eq!(t.cut, vec![Part { input: input(0x9000, 1, 0), addr: 0x9000, size: 4, float: false }], "of a word");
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
            (0x1ee60020, "fmov w0, h1"),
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
        assert_eq!((t.inputs, t.end), (vec![input(0x9000, 8, 2)], End::Unknown { at: 1 }), "the store is not what it read");
        // The result registers are the kernel's: x0 and x1.
        let w = win(&[(0xd4001001, &[]), (0x91000400, &[])]); // svc #0x80; add x0, x0, #1
        assert_eq!(trace_back(&w, 2, &[live(0)]).end, End::Unfollowed { at: 0 });
        let w = win(&[(0xd4001001, &[]), (0x91000421, &[])]); // svc #0x80; add x1, x1, #1
        assert_eq!(trace_back(&w, 2, &[live(1)]).end, End::Unfollowed { at: 0 });
        // Another register passes through it, while no memory is followed.
        let w = win(&[(0xd4001001, &[]), (0x91001484, &[])]); // svc #0x80; add x4, x4, #5
        assert_eq!(trace_back(&w, 2, &[live(4)]).end, End::Window(vec![live(4)]));
        // Of memory and a result, the result is the kernel's for certain: svc #0x80; ldr x8, [x1]; add x0, x0, x8
        let w = win(&[(0xd4001001, &[(1, 0x9000)]), (0xf9400028, &[]), (0x8b080000, &[])]);
        assert_eq!(trace_back(&w, 3, &[live(0)]).end, End::Unfollowed { at: 0 });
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
            let w = win(&[(0xf9000026, &[(1, x1), (6, 7), (2, 0x9000)]), (word, &[]), (0xf9400028, &[])]);
            trace_back(&w, 3, &[live(8)]).end
        };
        assert_eq!(stxp(0xc8250440, 0x9008), End::Unfollowed { at: 1 }, "stxp w5, x0, x1, [x2]");
        assert_eq!(stxp(0x88250440, 0x9004), End::Unfollowed { at: 1 }, "stxp w5, w0, w1, [x2]");
        assert_eq!(stxp(0x88250440, 0x9008), End::Window(vec![live(6)]), "stxp w5, w0, w1, [x2] ends at 0x9008");
        // and the acquire forms of cas write too
        assert_eq!(run(0xc8e07c41, 0x9000), End::Unfollowed { at: 1 }, "casa x0, x1, [x2]");
        assert_eq!(run(0xc8e0fc41, 0x9000), End::Unfollowed { at: 1 }, "casal x0, x1, [x2]");
        // the exclusive pair loads write no memory: ldxp x6, x7, [x2]; ldaxp likewise
        let w = win(&[(0xf9000025, &[(1, 0x9000), (5, 7), (2, 0x9000)]), (0xc87f1c46, &[]), (0xc87f9c46, &[]), (0xf9400028, &[])]);
        assert_eq!(trace_back(&w, 4, &[live(8)]).end, End::Window(vec![live(5)]));
        // dc zva, x1 zeroes the 64-byte block that holds x1: str x5, [x4]; dc zva, x1; ldr x8, [x4]
        let w = |x1: u64| win(&[(0xf9000085, &[(4, 0x9000), (5, 7), (1, x1)]), (0xd50b7421, &[]), (0xf9400088, &[])]);
        assert_eq!(trace_back(&w(0x9040), 3, &[live(8)]).end, End::Window(vec![live(5)]), "the next block");
        assert_eq!(trace_back(&w(0x903f), 3, &[live(8)]).end, End::Unfollowed { at: 1 }, "the block that holds 0x9000");
    }

    #[test]
    fn a_write_whose_address_is_unknown_ends_the_trace_only_when_memory_is_followed() {
        // stgp x0, x3, [x1] is not decoded and its address is not placed: str x5, [x1]; stgp; ldr x8, [x1]
        let w = win(&[(0xf9000025, &[(1, 0x9000), (5, 7)]), (0x69000c20, &[(1, 0x9100)]), (0xf9400028, &[(1, 0x9000)])]);
        assert_eq!(trace_back(&w, 3, &[live(8)]).end, End::Unknown { at: 1 });
        // With no memory followed (x8 is arithmetic on a register) it is stepped past: stgp; add x8, x8, #1
        let w = win(&[(0x69000c20, &[]), (0x91000508, &[])]);
        assert_eq!(trace_back(&w, 2, &[live(8)]).end, End::Window(vec![live(8)]));
    }

    /// What a trace says of the byte at `addr`, which `strb w5` wrote before `word` ran with 0x9000 in x2: `word`'s own registers are 0 but for `before`,
    /// and are `after` when it has run. str w5, [x7]; <word>; ldrb w8, [x7]
    fn beside(word: u32, addr: u64, before: &[(u8, u64)], after: &[(u8, u64)]) -> End {
        let mut set = vec![(2, 0x9000)];
        set.extend_from_slice(before);
        let w = win(&[(0x390000e5, &[(7, addr), (5, 7)]), (word, &set), (0x394000e8, after)]);
        trace_back(&w, 3, &[live(8)]).end
    }
    const PASSED: End = End::Window(vec![]);

    /// `beside` for each end of what `word` writes and the byte next to it: it is stopped at inside, and passed by outside.
    fn writes_only(word: u32, from: u64, bytes: u64, name: &str) {
        let at = |addr| match beside(word, addr, &[], &[]) { End::Window(v) if v == vec![Live { reg: X(5), lo: 0, hi: 1 }] => PASSED, end => end };
        assert_eq!([from, from + bytes - 1].map(at), [End::Unfollowed { at: 1 }, End::Unfollowed { at: 1 }], "{name} writes {bytes} bytes");
        assert_eq!([from - 1, from + bytes].map(at), [PASSED, PASSED], "{name} writes {bytes} bytes and no more");
    }

    #[test]
    fn a_store_the_trace_does_not_follow_covers_the_bytes_it_writes_and_no_others() {
        for (word, bytes, name) in [
            (0x0d009040u32, 4, "st1 {v0.s}[1], [x2]"), (0x4d000c40, 1, "st1 {v0.b}[11], [x2]"), (0x4d9f5040, 2, "st1 {v0.h}[6], [x2], #2"),
            (0x4d838440, 8, "st1 {v0.d}[1], [x2], x3"), (0x4d209040, 8, "st2 {v0.s, v1.s}[3], [x2]"), (0x4d006840, 6, "st3 {v0.h, v1.h, v2.h}[5], [x2]"),
            (0x4d203c40, 4, "st4 {v0.b, v1.b, v2.b, v3.b}[15], [x2]"), (0x0c007040, 8, "st1 {v0.8b}, [x2]"), (0x4c007040, 16, "st1 {v0.16b}, [x2]"),
            (0x4c9fa840, 32, "st1 {v0.4s, v1.4s}, [x2], #32"), (0x0c006040, 24, "st1 {v0.8b, v1.8b, v2.8b}, [x2]"), (0x4c000040, 64, "st4 {v0.16b, ...}, [x2]"),
        ] { writes_only(word, 0x9000, bytes, name); }
        for (word, from, bytes, name) in [
            (0xb81fc840u32, 0x8ffc, 4, "sttr w0, [x2, #-4]"), (0x38001840, 0x9001, 1, "sttrb w0, [x2, #1]"), (0x780ff840, 0x90ff, 2, "sttrh w0, [x2, #255]"),
        ] { writes_only(word, from, bytes, name); }
    }

    #[test]
    fn a_store_that_can_fail_is_stopped_at_only_when_it_wrote() {
        let passed = End::Window(vec![Live { reg: X(5), lo: 0, hi: 1 }]);
        let (wrote, unknown) = (End::Unfollowed { at: 1 }, End::Unknown { at: 1 });
        // stxr w3, x0, [x2] and stxp w3, x0, x1, [x2] have a status of 0 when they wrote
        for word in [0xc803_7c40u32, 0xc823_0440] {
            assert_eq!([0, 1].map(|status| beside(word, 0x9000, &[(3, 9)], &[(3, status)])), [wrote.clone(), passed.clone()], "{word:08x}");
        }
        // cas x3, x1, [x2] and casb w3, w1, [x2] did when what they read, which is in x3 after them, is what they compared with: all of it, or the low byte
        assert_eq!([8, 9, 0x108].map(|read| beside(0xc8a3_7c41, 0x9000, &[(3, 8)], &[(3, read)])), [wrote.clone(), passed.clone(), passed.clone()]);
        assert_eq!([8, 9].map(|read| beside(0x08a3_7c41, 0x9000, &[(3, 0x108)], &[(3, read)])), [wrote.clone(), passed.clone()], "of a byte, a byte");
        // casp x10, x11, x12, x13, [x2] compares both
        let pair = |a, b| beside(0x482a_7c4c, 0x9000, &[(10, 1), (11, 2)], &[(10, a), (11, b)]);
        assert_eq!([(1, 2), (3, 2), (1, 3)].map(|(a, b)| pair(a, b)), [wrote.clone(), passed.clone(), passed.clone()]);
        // whole registers: 8 bytes of each, or 4 by casp w10, w11, w12, w13, [x2], which zeroes what lies above them
        assert_eq!(beside(0x482a_7c4c, 0x9000, &[(10, 1), (11, 2)], &[(10, 1), (11, 0x1_0000_0002)]), passed);
        assert_eq!(beside(0x082a_7c4c, 0x9000, &[(10, 0x7_0000_0001), (11, 2)], &[(10, 1), (11, 2)]), wrote);
        assert_eq!(beside(0x082a_7c4c, 0x9000, &[(10, 1), (11, 2)], &[(10, 1), (11, 0x102)]), passed);
        // stllr x0, [x2] does not fail
        assert_eq!(beside(0xc89f_7c40, 0x9000, &[], &[]), wrote);
        // cas wzr, w1, [x2]; stxr wzr, x0, [x2]; casp x30, xzr, x12, x13, [x2]: what they read, or their status, is not kept
        assert_eq!([0x88bf_7c41, 0xc81f_7c40, 0x483e_7c4c].map(|word| beside(word, 0x9000, &[], &[])), [unknown.clone(), unknown.clone(), unknown]);
        assert_eq!([0x88bf_7c41, 0xc81f_7c40].map(|word| beside(word, 0x9010, &[], &[])), [passed.clone(), passed], "elsewhere it does not matter");
    }

    #[test]
    fn a_word_that_leaves_the_followed_bytes_of_a_vector_register_as_they_were_is_passed_by() {
        let end = |word: u32, reg: u8, lo: u64, hi: u64| {
            let bytes = Live { reg: Reg::V(reg), lo, hi };
            match trace_back(&win(&[(word, &[(2, 0x9000)])]), 1, &[bytes]).end { End::Window(v) if v == vec![bytes] => PASSED, end => end }
        };
        let wrote = End::Unfollowed { at: 0 };
        for (word, reg, lo, hi, name) in [
            (0x0d409040u32, 0, 4, 8, "ld1 {v0.s}[1], [x2]"), (0x0d409040, 0, 0, 16, "the same, with other bytes of v0"), (0x0d60105f, 0, 4, 5, "ld2 {v31.b, v0.b}[4], [x2]"),
            (0x4d40c840, 0, 12, 16, "ld1r {v0.4s}, [x2]"), (0x0d60c040, 1, 0, 1, "ld2r {v0.8b, v1.8b}, [x2]"), (0x0d60c040, 1, 8, 16, "which zeroes the upper half"),
            (0x0c407040, 0, 8, 16, "ld1 {v0.8b}, [x2] does too"), (0x4c400840, 3, 0, 4, "ld4 {v0.4s, v1.4s, v2.4s, v3.4s}, [x2]"),
            (0x4c40a040, 1, 0, 16, "ld1 {v0.16b, v1.16b}, [x2]"),
            (0x4e212820, 0, 8, 16, "xtn2 v0.16b, v1.8h"), (0x4e212820, 0, 0, 16, "the same, with the lower half"), (0x0e212820, 0, 0, 8, "xtn v0.8b, v1.8h"),
            (0x6e213820, 0, 0, 8, "shll2 v0.8h, v1.16b, #8"), (0x6e220020, 0, 0, 8, "uaddl2 v0.8h, v1.16b, v2.16b"), (0x4e22e020, 0, 0, 8, "pmull2 v0.8h, v1.16b, v2.16b"),
            (0x4f09a420, 0, 0, 8, "sshll2 v0.8h, v1.16b, #1"), (0x4e617820, 0, 0, 8, "fcvtl2 v0.2d, v1.4s"), (0x9e42f020, 0, 0, 8, "scvtf d0, x1, #4"),
            (0x4f009420, 0, 0, 8, "orr v0.8h, #1"), (0x5c000400, 0, 0, 8, "ldr d0, <literal>"), (0x9c000400, 0, 8, 16, "ldr q0, <literal>"),
        ] { assert_eq!(end(word, reg, lo, hi), wrote, "{name}: v{reg}, {lo}..{hi}"); }
        for (word, reg, lo, hi, name) in [
            (0x0d409040u32, 0, 0, 4, "ld1 {v0.s}[1], [x2]"), (0x0d409040, 0, 8, 16, "the same, above the lane"), (0x0d409040, 1, 0, 16, "the same, in the next register"),
            (0x0d60105f, 0, 5, 6, "ld2 {v31.b, v0.b}[4], [x2]"), (0x0d60105f, 1, 0, 16, "the same, past the second register"), (0x4d40c840, 1, 0, 16, "ld1r {v0.4s}, [x2]"),
            (0x0d60c040, 2, 0, 16, "ld2r {v0.8b, v1.8b}, [x2]"), (0x0c407040, 1, 0, 16, "ld1 {v0.8b}, [x2]"), (0x4c007040, 0, 0, 16, "st1 {v0.16b}, [x2]"),
            (0x4c400840, 4, 0, 16, "ld4 {v0.4s, v1.4s, v2.4s, v3.4s}, [x2]"), (0x4c40a040, 2, 0, 16, "ld1 {v0.16b, v1.16b}, [x2]"),
            // the narrowing words that fill the upper half
            (0x4e212820, 0, 0, 8, "xtn2 v0.16b, v1.8h"), (0x6e612820, 0, 0, 8, "sqxtun2 v0.8h, v1.4s"), (0x4ea14820, 0, 0, 8, "sqxtn2 v0.4s, v1.2d"), (0x4e616820, 0, 0, 8, "fcvtn2 v0.4s, v1.2d"),
            (0x6e616820, 0, 0, 8, "fcvtxn2 v0.4s, v1.2d"), (0x4f1d8420, 0, 0, 8, "shrn2 v0.8h, v1.4s, #3"), (0x6f0e9c20, 0, 0, 8, "uqrshrn2 v0.16b, v1.8h, #2"),
            (0x4e224020, 0, 0, 8, "addhn2 v0.16b, v1.8h, v2.8h"), (0x6ea26020, 0, 0, 8, "rsubhn2 v0.4s, v1.2d, v2.2d"),
            // a general register is what these fill
            (0x9e780020, 0, 0, 16, "fcvtzs x0, d1"), (0x9e640020, 0, 0, 16, "fcvtas x0, d1"), (0x1e18c020, 0, 0, 16, "fcvtzs w0, s1, #16"),
            (0x9e59f020, 0, 0, 16, "fcvtzu x0, d1, #4"), (0x1ee60020, 0, 0, 16, "fmov w0, h1"),
        ] { assert_eq!(end(word, reg, lo, hi), PASSED, "{name}: v{reg}, {lo}..{hi}"); }
        // And a general register that a conversion to fixed point fills is written, also where it held the same number before.
        for (word, name) in [(0x1e18c020u32, "fcvtzs w0, s1, #16"), (0x9e59f020, "fcvtzu x0, d1, #4")] {
            assert_eq!(trace_back(&win(&[(word, &[(0, 5)]), (0x91000400, &[])]), 2, &[live(0)]).end, wrote, "{name}");
            assert_eq!(trace_back(&win(&[(word, &[])]), 1, &[live(1)]).end, End::Window(vec![live(1)]), "{name} does not write x1");
        }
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
        assert_eq!(t.end, End::Unknown { at: 1 });
        assert_eq!(t.inputs, vec![input(0x9000, 8, 2)], "the load after the call, and nothing before it");
        // The same with another address before the call: ldr x9, [x2]; svc; ldr x8, [x1]; add x0, x8, x9
        let w = win(&[(0xf9400049, &[(2, 0xa000)]), (0xd4001001, &[(1, 0x9000)]), (0xf9400028, &[]), (0x8b090100, &[])]);
        assert_eq!(trace_back(&w, 4, &[live(0)]).end, End::Unknown { at: 1 });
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
        // ldrsw x0, [x1]: the high half is the sign of the word, so it needs its last bit
        let w = win(&[(0xb9800020, &[(1, 0x9000)])]);
        let t = trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]);
        assert_eq!(t.inputs, vec![bits(0x9003, 1, 0, 7, 1)]);
        assert_eq!(t.cut, vec![Part { input: bits(0x9003, 1, 0, 7, 1), addr: 0x9000, size: 4, float: false }]);
        // ldrsb x0, [x1] likewise, and the one byte is all there is
        let w = win(&[(0x39800020, &[(1, 0x9000)])]);
        assert_eq!(trace_back(&w, 1, &[live(0)]).inputs, vec![input(0x9000, 1, 0)]);
        // ldrsb w0, [x1] fills the 32-bit register: its upper half is zero, however the byte reads
        let w = win(&[(0x39c00020, &[(1, 0x9000)])]);
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]).inputs, vec![], "the upper half of a w register");
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 1, hi: 4 }]).inputs, vec![bits(0x9000, 1, 0, 7, 1)], "the sign, up to bit 31");
        assert_eq!(trace_back(&w, 1, &[live(0)]).inputs, vec![input(0x9000, 1, 0)]);
        let w = win(&[(0x79c00020, &[(1, 0x9000)])]); // ldrsh w0, [x1]
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]).inputs, vec![]);
        // the same loads into an x register fill all 8 bytes with the sign
        let w = win(&[(0x39800020, &[(1, 0x9000)])]); // ldrsb x0, [x1]
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]).inputs, vec![bits(0x9000, 1, 0, 7, 1)]);
        let w = win(&[(0x79800020, &[(1, 0x9000)])]); // ldrsh x0, [x1]
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(0), lo: 4, hi: 8 }]).inputs, vec![bits(0x9001, 1, 0, 7, 1)]);
        // ldpsw x0, x1, [x2] fills two x registers: the second word, signed
        let w = win(&[(0x69400440, &[(2, 0x9000)])]);
        assert_eq!(trace_back(&w, 1, &[Live { reg: X(1), lo: 6, hi: 8 }]).inputs, vec![bits(0x9007, 1, 0, 7, 1)]);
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
        assert_eq!(t.inputs, vec![Input { addr: 0x9000, size: 8, at: 0, float: true, cut: None }]);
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
        assert_eq!(t.inputs, vec![Input { addr: 0x9000, size: 8, at: 0, float: true, cut: None }]);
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
    fn a_word_that_was_moved_through_a_vector_register_is_told_from_one_that_was_put_together() {
        let at = [(2u8, 0x9000u64), (4, 0xa000)];
        let of = |words: &[u32], own: u64| {
            let steps: Vec<(u32, &[(u8, u64)])> = words.iter().map(|&w| (w, &at[..])).collect();
            word_in(&win(&steps), words.len() - 1, Live { reg: Reg::V(0), lo: 0, hi: 8 }, own, !own)
        };
        // ldr d0, [x2]; str d0, [x3]
        assert_eq!(of(&[0xfd40_0040, 0xfd00_0060], 0xffff), WordIn::Loaded(0, 0x9000));
        // ldrh w8, [x2]; strh w8, [x4]; mov w9, #2; strb w9, [x4, #2]; ldr d0, [x4]; str d0, [x3]
        assert_eq!(of(&[0x7940_0048, 0x7900_0088, 0x5280_0049, 0x3900_0889, 0xfd40_0080, 0xfd00_0060], 0xffff), WordIn::Apart);
        // The same where w8 was there before: strh w8, [x4]; ...
        assert_eq!(of(&[0x7900_0088, 0x5280_0049, 0x3900_0889, 0xfd40_0080, 0xfd00_0060], 0xffff), WordIn::Apart);
        // In two pieces: ldr w8, [x2]; str w8, [x4]; ldr w9, [x2, #4]; str w9, [x4, #4]; ldr d0, [x4]; str d0, [x3]
        assert_eq!(of(&[0xb940_0048, 0xb900_0088, 0xb940_0449, 0xb900_0489, 0xfd40_0080, 0xfd00_0060], 0xffff_ffff), WordIn::Loaded(0, 0x9000));
        // Made by two instructions: mov w8, #5; movk x8, #1, lsl #32; fmov d0, x8; str d0, [x3]
        assert_eq!(of(&[0x5280_00a8, 0xf2c0_0028, 0x9e67_0100, 0xfd00_0060], 0xffff_ffff), WordIn::Unknown);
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

    /// The memory that `seed` came from after `word`, by address: `ldr q0, [x1]; ldr q1, [x2]; ldr x8, [x3]; <word>`, of 0x9000, 0xa000 and 0xb000.
    fn through_a_lane(word: u32, seed: Live) -> Vec<(u64, u64)> {
        let w = win(&[(0x3dc0_0020, &[(1, 0x9000), (2, 0xa000), (3, 0xb000)]), (0x3dc0_0041, &[]), (0xf940_0068, &[]), (word, &[])]);
        let t = trace_back(&w, 4, &[seed]);
        assert_eq!((t.end, t.trail), (End::Done, vec![]), "{word:08x}: a move is not arithmetic");
        joined(&t.inputs)
    }

    #[test]
    fn a_lane_that_was_written_is_followed_and_the_lanes_beside_it_are_as_they_were() {
        let v = |lo, hi| Live { reg: Reg::V(0), lo, hi };
        // The word, the lane it writes and what it writes there.
        for (word, lo, size, from, asm) in [
            (0x4e07_1d00u32, 3u64, 1u64, 0xb000u64, "ins v0.b[3], w8"), (0x4e0a_1d00, 4, 2, 0xb000, "ins v0.h[2], w8"), (0x4e0c_1d00, 4, 4, 0xb000, "ins v0.s[1], w8"),
            (0x4e18_1d00, 8, 8, 0xb000, "ins v0.d[1], x8"), (0x9eaf_0100, 8, 8, 0xb000, "fmov v0.d[1], x8"),
            (0x6e07_2c20, 3, 1, 0xa005, "ins v0.b[3], v1.b[5]"), (0x6e0a_7420, 4, 2, 0xa00e, "ins v0.h[2], v1.h[7]"), (0x6e0c_4420, 4, 4, 0xa008, "ins v0.s[1], v1.s[2]"),
            (0x6e18_0420, 8, 8, 0xa000, "ins v0.d[1], v1.d[0]"),
        ] {
            let hi = lo + size;
            assert_eq!(through_a_lane(word, v(lo, hi)), [(from, size)], "{asm}: the lane");
            assert_eq!(through_a_lane(word, v(hi - 1, hi)), [(from + size - 1, 1)], "{asm}: its last byte");
            assert_eq!(through_a_lane(word, v(lo - 1, lo)), [(0x9000 + lo - 1, 1)], "{asm}: the byte before it");
            if hi < 16 { assert_eq!(through_a_lane(word, v(hi, hi + 1)), [(0x9000 + hi, 1)], "{asm}: the byte after it"); }
            // All of the register: the lane, and what is left on each side of it.
            let mut all = vec![(0x9000, lo), (from, size)];
            if hi < 16 { all.insert(1, (0x9000 + hi, 16 - hi)); }
            assert_eq!(through_a_lane(word, v(0, 16)), all, "{asm}: the whole register");
        }
        // ins v0.d[1], xzr: the zero register is a constant; and ins v0.d[1], v0.d[0]: a lane of the register itself
        assert_eq!(through_a_lane(0x4e18_1fe0, v(0, 16)), [(0x9000, 8)]);
        assert_eq!(through_a_lane(0x4e18_1fe0, v(8, 16)), []);
        assert_eq!(through_a_lane(0x6e18_0400, v(8, 16)), [(0x9000, 8)]);
    }

    #[test]
    fn a_lane_moved_out_is_the_low_bytes_and_its_sign_is_its_last_bit() {
        let x0 = |lo, hi| Live { reg: X(0), lo, hi };
        for (word, from, size, asm) in [
            (0x0e0b_3c20u32, 0xa005u64, 1u64, "umov w0, v1.b[5]"), (0x0e1e_3c20, 0xa00e, 2, "umov w0, v1.h[7]"), (0x0e14_3c20, 0xa008, 4, "umov w0, v1.s[2]"),
            (0x4e18_3c20, 0xa008, 8, "umov x0, v1.d[1]"), (0x9eae_0020, 0xa008, 8, "fmov x0, v1.d[1]"),
        ] {
            assert_eq!(through_a_lane(word, x0(0, 8)), [(from, size)], "{asm}");
            assert_eq!(through_a_lane(word, x0(size - 1, size)), [(from + size - 1, 1)], "{asm}: its last byte");
            if size < 8 { assert_eq!(through_a_lane(word, x0(size, 8)), [], "{asm}: the bytes above it are zero"); }
        }
        for (word, from, size, width, asm) in [
            (0x0e0b_2c20u32, 0xa005u64, 1u64, 4u64, "smov w0, v1.b[5]"), (0x0e1e_2c20, 0xa00e, 2, 4, "smov w0, v1.h[7]"), (0x4e0b_2c20, 0xa005, 1, 8, "smov x0, v1.b[5]"),
            (0x4e1e_2c20, 0xa00e, 2, 8, "smov x0, v1.h[7]"), (0x4e14_2c20, 0xa008, 4, 8, "smov x0, v1.s[2]"),
        ] {
            assert_eq!(through_a_lane(word, x0(0, 8)), [(from, size)], "{asm}");
            assert_eq!(through_a_lane(word, x0(0, 1)), [(from, 1)], "{asm}: its first byte");
            assert_eq!(through_a_lane(word, x0(width - 1, width)), [(from + size - 1, 1)], "{asm}: the sign is the last bit of it");
            if width == 4 { assert_eq!(through_a_lane(word, x0(4, 8)), [], "{asm}: a word's upper half is zero"); }
        }
        // To the low bytes of a SIMD&FP register, with zeros above them
        for (word, from, size, asm) in [
            (0x5e0b_0420u32, 0xa005u64, 1u64, "mov b0, v1.b[5]"), (0x5e1e_0420, 0xa00e, 2, "mov h0, v1.h[7]"), (0x5e14_0420, 0xa008, 4, "mov s0, v1.s[2]"), (0x5e18_0420, 0xa008, 8, "mov d0, v1.d[1]"),
        ] {
            assert_eq!(through_a_lane(word, Live { reg: Reg::V(0), lo: 0, hi: 16 }), [(from, size)], "{asm}");
            assert_eq!(through_a_lane(word, Live { reg: Reg::V(0), lo: size, hi: 16 }), [], "{asm}: the bytes above it are zero");
        }
    }

    #[test]
    fn each_copy_of_a_lane_is_the_lane() {
        let v = |lo, hi| Live { reg: Reg::V(0), lo, hi };
        for (word, from, size, filled, asm) in [
            (0x0e01_0d00u32, 0xb000u64, 1u64, 8u64, "dup v0.8b, w8"), (0x4e01_0d00, 0xb000, 1, 16, "dup v0.16b, w8"), (0x0e02_0d00, 0xb000, 2, 8, "dup v0.4h, w8"),
            (0x4e02_0d00, 0xb000, 2, 16, "dup v0.8h, w8"), (0x0e04_0d00, 0xb000, 4, 8, "dup v0.2s, w8"), (0x4e04_0d00, 0xb000, 4, 16, "dup v0.4s, w8"),
            (0x4e08_0d00, 0xb000, 8, 16, "dup v0.2d, x8"),
            (0x0e0b_0420, 0xa005, 1, 8, "dup v0.8b, v1.b[5]"), (0x4e0b_0420, 0xa005, 1, 16, "dup v0.16b, v1.b[5]"), (0x0e1e_0420, 0xa00e, 2, 8, "dup v0.4h, v1.h[7]"),
            (0x4e1e_0420, 0xa00e, 2, 16, "dup v0.8h, v1.h[7]"), (0x0e14_0420, 0xa008, 4, 8, "dup v0.2s, v1.s[2]"), (0x4e14_0420, 0xa008, 4, 16, "dup v0.4s, v1.s[2]"),
            (0x4e18_0420, 0xa008, 8, 16, "dup v0.2d, v1.d[1]"),
        ] {
            assert_eq!(through_a_lane(word, v(0, 16)), [(from, size)], "{asm}");
            for k in 0..filled / size {
                assert_eq!(through_a_lane(word, v((k + 1) * size - 1, (k + 1) * size)), [(from + size - 1, 1)], "{asm}: the last byte of lane {k}");
            }
            if filled == 8 { assert_eq!(through_a_lane(word, v(8, 16)), [], "{asm}: the upper half is zero"); }
        }
    }

    #[test]
    fn a_struct_filled_through_a_vector_register_is_read_back_from_the_field_that_was_written() {
        // What rustc 1.100 makes of `Reply { status: 200, items: 7 }` and `status += 1`: mov w9, #7; mov w8, #200; ins v0.d[0], x9; ins v0.d[1], x8;
        // stur q0, [sp, #24]; ldrh w8, [sp, #32]; add w9, w8, #1; ldr x10, [sp, #24]
        let w = win(&[(mov(9, 7), &[]), (mov(8, 200), &[(9, 7)]), (0x4e08_1d20, &[(8, 200)]), (0x4e18_1d00, &[]), (0x3c81_83e0, &[]), (0x7940_43e8, &[]), (0x1100_0509, &[]),
            (0xf940_0fea, &[(9, 201)]), (NOP, &[(10, 7)])]);
        let status = trace_back(&w, 8, &[live(9)]);
        assert_eq!((&status.inputs, &status.end, constants(&w, &status)), (&vec![], &End::Done, vec![constant(1, 200, 4)]));
        assert_eq!(status.trail, [6, 1], "the add, and the constant");
        let items = trace_back(&w, 8, &[live(10)]);
        assert_eq!((&items.end, constants(&w, &items)), (&End::Done, vec![constant(0, 7, 4)]));
    }

    #[test]
    fn two_bytes_of_a_general_register_are_wanted_without_what_lies_between_them() {
        // ldr x8, [x3]; str x8, [sp, #8]; ldrb w1, [sp, #8]; ldrb w2, [sp, #15]; add x0, x1, x2
        let w = win(&[(0xf940_0068, &[(3, 0x9000)]), (0xf900_07e8, &[]), (0x3940_23e1, &[]), (0x3940_3fe2, &[]), (0x8b02_0020, &[])]);
        assert_eq!(trace_back(&w, 5, &[live(0)]).inputs, [input(0x9000, 1, 0), input(0x9007, 1, 0)]);
    }

    #[test]
    fn a_float_that_a_lane_move_hands_on_is_marked_and_the_register_it_left_is_not() {
        // ldr d1, [x1]; mov d0, v1.d[0]; fmov x0, d0
        let w = win(&[(0xfd40_0021, &[(1, 0x9000)]), (0x5e08_0420, &[]), (0x9e66_0000, &[])]);
        assert_eq!(trace_back(&w, 3, &[live(0)]).inputs, [Input { addr: 0x9000, size: 8, at: 0, float: true, cut: None }]);
        // ldr d0, [x1]; ins v0.d[1], x8; fmov x0, d0: the other lane was written
        let w = win(&[(0xfd40_0020, &[(1, 0x9000)]), (0x4e18_1d00, &[]), (0x9e66_0000, &[])]);
        assert_eq!(trace_back(&w, 3, &[live(0)]).inputs, [Input { addr: 0x9000, size: 8, at: 0, float: true, cut: None }]);
        // ldr d0, [x1]; str d0, [sp, #8]; mov d0, v1.d[0]; fmov x0, d0; ldr x2, [sp, #8]: x2 came through d0 before the move, and no arithmetic read that
        let w = win(&[(0xfd40_0020, &[(1, 0x9000)]), (0xfd00_07e0, &[]), (0x5e08_0420, &[]), (0x9e66_0000, &[]), (0xf940_07e2, &[])]);
        let t = trace_back(&w, 5, &[live(0), live(2)]);
        assert_eq!((t.inputs, t.end), (vec![input(0x9000, 8, 0)], End::Window(vec![Live { reg: Reg::V(1), lo: 0, hi: 8 }])));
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
            changed_at(&w, &trail, &HashMap::new(), expected, followed, size, Cause::Memory).map(|i| i - 1)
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
        (changed_at(&w, &t.trail, &t.parts, expected, followed, size, Cause::Memory), t.trail)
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

    /// mov w8, #300; add w8, w8, #0xff; and w8, w8, #0xffffff00: 512, of which 300 has a 1 at bit 8. No step before the sum changed it.
    #[test]
    fn the_step_that_made_a_constant_did_not_change_it() {
        let w = win(&[(0x5280_2588, &[]), (0x1103_fd08, &[(8, 300)]), (0x1218_5d08, &[(8, 555)]), (NOP, &[(8, 512)])]);
        let t = trace_back(&w, 3, &[Live { reg: X(8), lo: 0, hi: 4 }]);
        assert_eq!(changed_at(&w, &t.trail, &t.parts, 300, 512, 4, Cause::Constant(0)), Some(1), "{t:?}");
    }

    /// A step that took a part of its register, or gave a number another sign, made another number: and w8, w8, #7 of 11, ubfx w8, w8, #3, #3 of 552, sxtb w8, w8 of 456 and of 200,
    /// and w8, w8, #0xff of -51, and w8, w8, #0xfffffff8 of 4294967304 and of -8 in 8 bytes. One that found all of the register so did not: the first of 3, sxtw x8, w8 and
    /// sxtb x8, w8 of -56 in 4 bytes.
    #[test]
    fn a_remainder_that_is_the_number_itself_was_made_where_the_number_was() {
        // ldr x0, [x9]; ldr x1, [x9, #8]; add x0, x0, x1 of 11 and 1; ldr x2, [x9, #16] of 0; mov x10, #1000; lsr x8, x0, #10; and what is left of it, of 4 bytes.
        let of = |a: u64, last: u32, below: bool| {
            let n = a.wrapping_add(1);
            let w = win(&[(0xf940_0120, &[(9, 0x9000)]), (0xf940_0521, &[(0, a)]), (0x8b01_0000, &[(1, 1)]), (0xf940_0922, &[(0, n)]), (0xd280_7d0a, &[(2, 0)]), (0xd34a_fc08, &[(10, 1000)]),
                          (last, &[(8, 0)]), (NOP, &[(0, if last >> 31 == 1 { n } else { n & low(32) })])]);
            made_before_a_part_of_it(&w, &trace_back(&w, 7, &[Live { reg: X(0), lo: 0, hi: 4 }]), 6, below)
        };
        // msub x0, x8, x10, x0 and sub w0, w0, w8. And sub x0, x0, x2, of which the 0 is the program's.
        assert_eq!([of(11, 0x9b0a_8100, false), of(11, 0x4b08_0000, false), of(11, 0xcb02_0000, false)], [Some(2), Some(2), None]);
        // -12 is another number in 8 bytes than in 4, unless it is known to be one below 0.
        assert_eq!([false, true].map(|below| of(-13i64 as u64, 0x4b08_0000, below)), [None, Some(2)]);
    }

    #[test]
    fn a_number_is_left_as_it_was_by_a_step_that_only_widens_it() {
        let same = |word: u32, x: u64, left: u64| left_as_it_was(&win(&[(word, &[(8, x)]), (NOP, &[(8, left)])]), &Take { at: 0, reg: 8, bits: 0xff });
        let below = 0xffff_ff00u64 | 200;
        let other = [(0x1200_0908, 11, 3), (0x5303_1508, 552, 5), (0x1300_1d08, 456, below), (0x1300_1d08, 200, below), (0x1200_1d08, 0xffff_ffcd, 205), (0x121d_7108, 4_294_967_304, 8),
                     (0x121d_7108, -8i64 as u64, 0xffff_fff8)];
        assert_eq!(other.map(|(word, x, left)| same(word, x, left)), [false; 7]);
        assert_eq!([(0x1200_0908, 3, 3), (0x9340_7d08, below, -56i64 as u64), (0x9340_1d08, below, -56i64 as u64)].map(|(word, x, left)| same(word, x, left)), [true; 3]);
    }

    /// ldr w8, [x1]; add w8, w8, #7; and w8, w8, #0xfffffff8; add w8, w8, #1: the first step makes 8 of 1, of which the bits that the mask leaves are a 1 from bit 3 on, and the
    /// mask leaves the 8 as it was. The same up to a multiple of 256, where those bits are the lowest of a byte.
    #[test]
    fn a_number_that_was_rounded_up_was_changed_by_the_sum() {
        for (add, and, up) in [(0x1100_1d08, 0x121d_7108, 8), (0x1103_fd08, 0x1218_5d08, 256)] {
            let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (add, &[(8, 1)]), (and, &[(8, up)]), (0x1100_0508, &[(8, up)]), (NOP, &[(8, up + 1)])]);
            let at = |end: usize, v: u64| {
                let t = trace_back(&w, end, &[Live { reg: X(8), lo: 0, hi: 4 }]);
                let trail: Vec<usize> = t.trail.iter().copied().filter(|i| !t.kept.contains(i)).collect();
                (changed_at(&w, &trail, &t.parts, 1, v, 4, Cause::Input(&t.inputs[0])), made_before(&w, &t, 2))
            };
            assert_eq!([at(4, up + 1), at(3, up)], [(Some(1), 1); 2], "{up}");
        }
        // Of 14 the mask leaves 8.
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1100_1d08, &[(8, 7)]), (0x121d_7108, &[(8, 14)]), (NOP, &[(8, 8)])]);
        assert_eq!(made_before(&w, &trace_back(&w, 3, &[Live { reg: X(8), lo: 0, hi: 4 }]), 2), 2);
        // ldp w8, w9, [x1]; add w8, w8, w9; and w8, w8, #0xfffffff8: the 8 of 3 and 5 is the sum's, and that of 6 and 5 the mask's.
        let of = |a: u64| {
            let w = win(&[(0x2940_2428, &[(1, 0x9000)]), (0x0b09_0108, &[(8, a), (9, 5)]), (0x121d_7108, &[(8, a + 5)]), (NOP, &[(8, 8)])]);
            made_before(&w, &trace_back(&w, 3, &[Live { reg: X(8), lo: 0, hi: 4 }]), 2)
        };
        assert_eq!([of(3), of(6)], [1, 2]);
        // ldr x8, [x1]; add x8, x8, #5; and w8, w8, #0xfffffff8, and with a mov w8, w8 before the mask: 8 is the lower half of 4294967304.
        let (n, sum) = (4_294_967_299, 4_294_967_304);
        let [load, add, cast, mask] = [0xf940_0028, 0x9100_1508, 0x2a08_03e8, 0x121d_7108];
        let made = |w: Vec<Step>, by: usize| made_before(&w, &trace_back(&w, by + 1, &[Live { reg: X(8), lo: 0, hi: 4 }]), by);
        assert_eq!(made(win(&[(load, &[(1, 0x9000)]), (add, &[(8, n)]), (mask, &[(8, sum)]), (NOP, &[(8, 8)])]), 2), 2);
        assert_eq!(made(win(&[(load, &[(1, 0x9000)]), (add, &[(8, n)]), (cast, &[(8, sum)]), (mask, &[(8, 8)]), (NOP, &[(8, 8)])]), 3), 3);
        // ldr w8, [x1]; add w8, w8, #5; sxtw x8, w8: the sum made -56, and in 8 bytes it is the same number.
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1100_1508, &[(8, 0xffff_ffc3)]), (0x9340_7d08, &[(8, 0xffff_ffc8)]), (NOP, &[(8, -56i64 as u64)])]);
        assert_eq!(made_before(&w, &trace_back(&w, 3, &[live(8)]), 2), 1);
    }

    /// ldr w8, [x1]; add w8, w8, #1; mov w9, #0; lsr w8, w8, w9: a shift by 0 is not what made the 50, and one by 1 is what made 25 of it. Nor is one by 0 that a flag in memory
    /// gave: the value is made of that too.
    #[test]
    fn a_shift_by_none_left_the_number_as_it_was() {
        let made = |by: (u32, &'static [(u8, u64)]), n: u64, left: u64| {
            let shifted: Vec<(u8, u64)> = vec![(8, 50), (9, n)];
            let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1100_0508, &[(8, 49)]), by, (0x1ac9_2508, &shifted), (NOP, &[(8, left)])]);
            made_before(&w, &trace_back(&w, 4, &[Live { reg: X(8), lo: 0, hi: 4 }]), 3)
        };
        assert_eq!([made((0x5280_0009, &[(8, 50)]), 0, 50), made((0x5280_0029, &[(8, 50)]), 1, 25), made((0x3940_0049, &[(8, 50), (2, 0x9100)]), 0, 50)], [1, 3, 3]);
    }

    /// ldrh w8, [x1]; and w9, w8, #0xff; lsr w8, w8, #8; add w8, w8, #1; and w8, w8, #0xff; orr w8, w8, w9, lsl #8 with 0 and 64 in the two bytes: they are two numbers, though one
    /// load read them, and the 65 is made of both.
    #[test]
    fn what_one_load_read_is_as_many_numbers_as_were_put_together() {
        let w = [(0x7940_0028, &[(1u8, 0x9000u64)][..]), (0x1200_1d09, &[(8, 0x4000)]), (0x5308_7d08, &[(9, 0)]), (0x1100_0508, &[(8, 64)]), (0x1200_1d08, &[(8, 65)]), (0x2a09_2108, &[(8, 65)]),
                 (NOP, &[(8, 65)])];
        assert_eq!(maker_of(&w, 32), Some(5));
    }

    /// ldr w8, [x1]; lsl w9, w8, #5; lsr w10, w8, #27; orr w8, w9, w10; eor w8, w8, #7: all of the 5, turned by 5. By lsr w10, w8, #26 one bit of it is there twice, and a 0 is
    /// the same however it is turned.
    #[test]
    fn two_shifts_turn_a_number_round() {
        let of = |x: u64, down: u32, by: u32| {
            let (up, low) = (x << 5 & 0xffff_ffff, x >> by);
            let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x531b_6909, &[(8, x)]), (down, &[(8, x), (9, up)]), (0x2a0a_0128, &[(8, x), (9, up), (10, low)]), (0x5200_0908, &[(8, up | low)]),
                          (NOP, &[(8, (up | low) ^ 7)])]);
            let t = trace_back(&w, 5, &[Live { reg: X(8), lo: 0, hi: 4 }]);
            is_turned(&w, &t, &t.inputs, (x, 4))
        };
        assert_eq!([of(5, 0x531b_7d0a, 27), of(0x8000_0005, 0x531b_7d0a, 27), of(0x8000_0005, 0x531a_7d0a, 26), of(0, 0x531b_7d0a, 27)], [true, true, false, false]);
    }

    /// ldp w8, w9, [x1]; udiv w8, w8, w9; ldrh w10, [x2]; add w10, w10, #2; orr w8, w10, w8, lsl #12; rev16 w8, w8 twice; lsr w8, w8, #12: the 5 is of 20 and 4, and the 18 that it
    /// was put above has no part in it. The same of the byte that it is the upper half of, after the first turn. Where the 18 is a 0, it is a member that the value was put beside.
    #[test]
    fn a_number_is_not_made_of_what_it_was_put_beside() {
        let of = |flags: u64| {
            let (word, turned) = (5 << 12 | flags, (5 << 12 | flags).swap_bytes() >> 48);
            win(&[(0x2940_2428, &[(1, 0x9000)]), (0x1ac9_0908, &[(8, 20), (9, 4)]), (0x7940_004a, &[(2, 0x9100), (8, 5)]), (0x1100_094a, &[(10, flags.wrapping_sub(2) & 0xffff_ffff)]),
                  (0x2a08_3148, &[(8, 5), (10, flags)]), (0x5ac0_0508, &[(8, word)]), (0x5ac0_0508, &[(8, turned)]), (0x530c_7d08, &[(8, word)]), (NOP, &[(8, 5)])])
        };
        let w = of(18);
        let t = trace_back(&w, 8, &[Live { reg: X(8), lo: 0, hi: 4 }]);
        assert_eq!((maker(&w, &t), put_beside(&w, &t).iter().map(|i| i.at).collect::<Vec<_>>()), (Some(1), vec![2]), "{t:?}");
        let t = trace_bits(&w, 6, 8, 0xf0);
        assert_eq!((maker(&w, &t), put_beside(&w, &t).iter().map(|i| i.at).collect::<Vec<_>>()), (Some(1), vec![2]), "{t:?}");
    }

    /// ldrh w8, [x1]; add w8, w8, #1; ldrh w9, [x1, #2]; lsl w8, w8, #5; orr w8, w8, w9, lsl #9; lsr w8, w8, #5; and w8, w8, #7: a 12 with 2025 above it, of which the mask left 4.
    /// With & 15 it is taken out whole. A sum without its lowest three bits is another number, and a mask of what is 0 anyway leaves it.
    #[test]
    fn a_mask_that_a_number_lost_bits_to_made_the_value() {
        let of = |mask: u32, left: u64| {
            let w = win(&[(0x7940_0028, &[(1, 0x9000)]), (0x1100_0508, &[(8, 11)]), (0x7940_0429, &[(8, 12)]), (0x531b_6908, &[(9, 2025)]), (0x2a09_2508, &[(8, 12 << 5)]), (0x5305_7d08, &[(8, 2025 << 9 | 12 << 5)]),
                          (mask, &[(8, 2025 << 4 | 12)]), (NOP, &[(8, left)])]);
            last_cut(&w, &trace_back(&w, 7, &[Live { reg: X(8), lo: 0, hi: 4 }]), 1..7, true)
        };
        assert_eq!([of(0x1200_0908, 4), of(0x1200_0d08, 12)], [Some(6), None]);
        // ldr w8, [x1], #4; and w8, w8, #7: of an 11 that a loop over a slice read.
        let w = win(&[(0xb840_4428, &[(1, 0x9000)]), (0x1200_0908, &[(8, 11), (1, 0x9004)]), (NOP, &[(8, 3)])]);
        assert_eq!(last_cut(&w, &trace_back(&w, 2, &[Live { reg: X(8), lo: 0, hi: 4 }]), 0..2, true), Some(1));
        // add w8, w8, #1; ldrb w9, [x1, #2]; sub w9, w9, #0x30; add w9, w9, #19; orr w8, w9, w8, lsl #5; lsr w8, w8, #5; and w8, w8, #7: 11 above 22, and the digit 3 of that is
        // what the mask left.
        let w = win(&[(0x7940_0028, &[(1, 0x9000)]), (0x1100_0508, &[(8, 10)]), (0x3940_0829, &[(8, 11)]), (0x5100_c129, &[(9, 0x33)]), (0x1100_4d29, &[(9, 3)]), (0x2a08_1528, &[(9, 22)]), (0x5305_7d08, &[(8, 374)]),
                      (0x1200_0908, &[(8, 11)]), (NOP, &[(8, 3)])]);
        assert_eq!(last_cut(&w, &trace_back(&w, 8, &[Live { reg: X(8), lo: 0, hi: 4 }]), 5..8, true), Some(7));
        // add w8, w8, #7; and w8, w8, #0xfffffff8: a mask that clears the lowest bits is itself the step that made 16 of 20.
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1100_1d08, &[(8, 13)]), (0x121d_7108, &[(8, 20)]), (NOP, &[(8, 16)])]);
        assert_eq!(maker(&w, &trace_back(&w, 3, &[Live { reg: X(8), lo: 0, hi: 4 }])), Some(2));
    }

    /// ldrh w8, [x1]; add w8, w8, #1; ldrh w9, [x1, #2]; orr w8, w9, w8, lsl #5; lsr w8, w8, #5; and w8, w8, #7: of a month of 8 the mask left 0. A month of 0 was taken out whole,
    /// whatever day lies below it.
    #[test]
    fn a_mask_that_left_0_of_a_number_made_it() {
        let of = |m: u64| {
            let v = |n: u64| -> &'static [(u8, u64)] { vec![(8, n)].leak() };
            let w = win(&[(0x7940_0028, &[(1, 0x9000)]), (0x1100_0508, v(m.wrapping_sub(1) & 0xffff_ffff)), (0x7940_0429, v(m)), (0x2a08_1528, &[(9, 23)]), (0x5305_7d08, v(m << 5 | 23)), (0x1200_0908, v(m)), (NOP, v(m & 7))]);
            last_cut(&w, &trace_back(&w, 6, &[Live { reg: X(8), lo: 0, hi: 4 }]), 1..6, true)
        };
        assert_eq!([of(8), of(0), of(11), of(4)], [Some(5), None, Some(5), None]);
    }

    /// ldr w8, [x1]; add w8, w8, #256; ubfx w8, w8, #8, #8: a count of 4 beside others, to which the sum added 1. Where it added 2 to 255, it went over into the next member, and
    /// the 1 that is left was made by the cut.
    #[test]
    fn a_member_that_was_counted_up_in_its_place_is_not_cut() {
        let of = |add: u32, had: u64, sum: u64, left: u64| {
            let v = |n: u64| -> &'static [(u8, u64)] { vec![(8, n)].leak() };
            let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (add, v(had)), (0x5308_3d08, v(sum)), (NOP, v(left))]);
            last_cut(&w, &trace_back(&w, 3, &[Live { reg: X(8), lo: 0, hi: 4 }]), 1..3, true)
        };
        assert_eq!([of(0x1104_0108, 0x9_0403, 0x9_0503, 5), of(0x1108_0108, 0x9_ff03, 0xa_0103, 1)], [None, Some(2)]);
    }

    /// ldr x8, [x1]; add x8, x8, #5; and w8, w8, #0xfffffff8: 4 bytes of a number of 8, which is another one unless what was left out is only its sign.
    #[test]
    fn a_number_that_lost_its_upper_half_was_made_there() {
        let of = |had: u64, signed: bool| {
            let sum: &'static [(u8, u64)] = match had { 0x1_0000_0008 => &[(8, 0x1_0000_0008)], 8 => &[(8, 8)], _ => &[(8, 0xffff_ffff_ffff_fff8)] };
            let left: &'static [(u8, u64)] = if had as u32 == 8 { &[(8, 8)] } else { &[(8, 0xffff_fff8)] };
            let w = win(&[(0xf940_0028, &[(1, 0x9000)]), (0x9100_1508, &[]), (0x121d_7108, sum), (NOP, left)]);
            last_cut(&w, &trace_back(&w, 3, &[Live { reg: X(8), lo: 0, hi: 4 }]), 1..3, signed)
        };
        assert_eq!([of(0x1_0000_0008, true), of(0x1_0000_0008, false), of(8, false)], [Some(2), Some(2), None]);
        assert_eq!([of(-8i64 as u64, true), of(-8i64 as u64, false)], [None, Some(2)]);
        // The same after a sum that changed only bits which the mask kept: -24 and 16.
        let w = win(&[(0xf940_0028, &[(1, 0x9000)]), (0x9100_4108, &[(8, -24i64 as u64)]), (0x121d_7108, &[(8, -8i64 as u64)]), (NOP, &[(8, 0xffff_fff8)])]);
        assert_eq!(last_cut(&w, &trace_back(&w, 3, &[Live { reg: X(8), lo: 0, hi: 4 }]), 1..3, false), Some(2));
    }

    /// ldr w8, [x1]; add w8, w8, #1; rev w8, w8; str w8, [x2]; ldr w8, [x2]; rev w8, w8: 70001, which is the same number after the bytes were turned round twice. Turned round
    /// once it is another one.
    #[test]
    fn a_number_whose_bytes_were_put_back_was_made_before_that() {
        let turned = [(0xb940_0028, &[(1u8, 0x9000u64), (2, 0xa000)][..]), (0x1100_0508, &[(8, 70_000)]), (0x5ac0_0908, &[(8, 70_001)]), (0xb900_0048, &[(8, 0x7111_0100)]), (0xb940_0048, &[])];
        assert_eq!(maker_of(&[&turned[..], &[(0x5ac0_0908, &[]), (NOP, &[(8, 70_001)])]].concat(), 32), Some(1));
        assert_eq!(maker_of(&[&turned[..], &[(NOP, &[])]].concat(), 32), Some(2));
        // ldr w8, [x1]; add w8, w8, #1; rev w8, w8; lsr w8, w8, #16; strh w8, [x2]; ldrh w8, [x2]; rev w8, w8; lsr w8, w8, #16: the lowest two bytes of 70001, a port that was
        // calculated in four.
        let port = [(0xb940_0028, &[(1u8, 0x9000u64), (2, 0xa000)][..]), (0x1100_0508, &[(8, 70_000)]), (0x5ac0_0908, &[(8, 70_001)]), (0x5310_7d08, &[(8, 0x7111_0100)]), (0x7900_0048, &[(8, 0x7111)]),
                    (0x7940_0048, &[]), (0x5ac0_0908, &[]), (0x5310_7d08, &[(8, 0x1171_0000)]), (NOP, &[(8, 4465)])];
        assert_eq!(maker_of(&port, 16), Some(1));
        // and w8, w8, #0x1fff after that takes all of the 4465 that the two bytes were; of 70001 in four bytes, and w8, w8, #0xff and lsr w8, w8, #16 are the ones that made 113 and 1.
        let then = |of: &[(u32, &'static [(u8, u64)])], word: u32, had: &'static [(u8, u64)], is: &'static [(u8, u64)]| maker_of(&[&of[..of.len() - 1], &[(word, had), (NOP, is)]].concat(), 16);
        assert_eq!(then(&port, 0x1200_3108, &[(8, 4465)], &[(8, 4465)]), Some(1));
        let four = [&turned[..], &[(0x5ac0_0908, &[]), (NOP, &[])]].concat();
        assert_eq!([then(&four, 0x1200_1d08, &[(8, 70_001)], &[(8, 113)]), then(&four, 0x5310_7d08, &[(8, 70_001)], &[(8, 1)])], [Some(6), Some(6)]);
        // lsr w8, w8, #24 of the turned ones takes the lowest byte.
        assert_eq!(maker_of(&[&turned[..], &[(0x5318_7d08, &[]), (NOP, &[(8, 113)])]].concat(), 32), Some(5));
        // lsr w9, w8, #8; strb w9, [x2]; strb w8, [x2, #1]; ldrb w9, [x2]; ldrb w8, [x2, #1]; orr w8, w8, w9, lsl #8: a number that was stored as two bytes and put together again
        let pair = [(0xb940_0028, &[(1u8, 0x9000u64), (2, 0xa000)][..]), (0x1100_0508, &[(8, 320)]), (0x5308_7d09, &[(8, 321)]), (0x3900_0049, &[(9, 1)]), (0x3900_0448, &[]), (0x3940_0049, &[]),
                    (0x3940_0448, &[]), (0x2a09_2108, &[(8, 65)]), (NOP, &[(8, 321)])];
        assert_eq!(maker_of(&pair, 32), Some(1));
        // ldrb w8, [x1]; ldrb w9, [x1, #1]; add w8, w8, #1; and w8, w8, #0xff; orr w8, w8, w9, lsl #8 with a w9 of 0: that sum had no more than the lowest of the two.
        let kind = [(0x3940_0028, &[(1u8, 0x9000u64)][..]), (0x3940_0429, &[(8, 64)]), (0x1100_0508, &[(9, 0)]), (0x1200_1d08, &[(8, 65)]), (0x2a09_2108, &[(8, 65)]), (NOP, &[(8, 65)])];
        assert_eq!(maker_of(&kind, 32), Some(4));
    }

    #[test]
    fn a_step_whose_result_cannot_be_read_is_not_tested() {
        // nothing follows the last step, so its result is unknown: it is not tested, and the one before it still is
        let (mut w, trail) = results(&[200, 5]);
        w.pop();
        assert_eq!(changed_at(&w, &trail, &HashMap::new(), 5, 200, 8, Cause::Memory), Some(1), "the followed value is found before the unknown result");
        assert_eq!(changed_at(&w, &trail, &HashMap::new(), 200, 5, 8, Cause::Memory), None, "5 is the unknown result");
        // A step with no result and no input, a vector constant, is no candidate and does not make the answer unknown:
        // ldr x0, [x2]; movi v0.2d, #0; add x0, x0, #1; nop
        let words = [(0xf9400040u32, &[(2, 0x9000)][..]), (0x6f00e400, &[]), (0x91000400, &[]), (0xd503201f, &[(0, 7)])];
        let w = win(&words);
        assert_eq!(changed_at(&w, &[2, 1], &HashMap::new(), 5, 7, 8, Cause::Memory), Some(2));
    }

    #[cfg(debug_assertions)]
    #[test]
    #[should_panic(expected = "size")]
    fn changed_at_is_asked_for_a_width() {
        let (w, trail) = results(&[1]);
        changed_at(&w, &trail, &HashMap::new(), 0, 1, 0, Cause::Memory);
    }

    #[test]
    fn a_store_gives_the_bytes_of_the_register_that_the_memory_got() {
        let at = |word, addr, size| stored(&win(&[(word, &[(3, 0x9000)])])[0], addr, size);
        let bytes = |reg, lo, hi| Some(Live { reg: X(reg), lo, hi });
        let pair = 0xa901_0861; // stp x1, x2, [x3, #16]
        assert_eq!([at(pair, 0x9010, 8), at(pair, 0x9018, 8), at(pair, 0x901c, 1)], [bytes(1, 0, 8), bytes(2, 0, 8), bytes(2, 4, 5)]);
        assert_eq!(at(pair, 0x9014, 8), None, "half of each register");
        assert_eq!(at(pair, 0x9018, 16), None);
        let byte = 0x3900_0061; // strb w1, [x3]
        assert_eq!([at(byte, 0x9000, 1), at(byte, 0x9000, 2), at(byte, 0x8fff, 1), at(byte, 0x9001, 1)], [bytes(1, 0, 1), None, None, None]);
        assert_eq!(at(0x2900_087f, 0x9000, 4), bytes(31, 0, 4), "stp wzr, w2, [x3]: the zero register");
        assert_eq!(at(0x3d80_0060, 0x9008, 4), Some(Live { reg: Reg::V(0), lo: 8, hi: 12 }), "str q0, [x3]");
        assert_eq!(at(0xf940_0061, 0x9000, 8), None, "ldr x1, [x3] is no store");
    }

    #[test]
    fn a_copy_and_a_constant_compute_nothing() {
        // ldr w8, [x1] (200); movz w9, #1; movk w9, #1, lsl #16; add w8, w8, w9; the steps that make 65537 compute nothing, and the add does
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x5280_0029, &[(8, 200)]), (0x72a0_0029, &[(9, 1)]), (0x0b09_0108, &[(9, 0x1_0001)]), (NOP, &[(8, 65737)])]);
        assert_eq!(arithmetic(&w, &trace_back(&w, 4, &[live(8)])), [3]);
        assert_eq!(arithmetic(&w, &trace_back(&w, 3, &[live(9)])), [], "the constant alone");
        assert_eq!(arithmetic(&w, &trace_back(&w, 1, &[live(8)])), [], "the load alone");
        // cset w2, ne is a comparison's answer, which looks like a constant and is none
        let w = win(&[(0x1a9f_07e2, &[]), (NOP, &[(2, 1)])]);
        assert_eq!(arithmetic(&w, &trace_back(&w, 1, &[live(2)])), [0]);
    }

    #[test]
    fn a_step_came_from_the_memory_that_its_own_trace_finds() {
        // ldr w8, [x1]; ldr w9, [x2]; sub w8, w8, #1; movz w10, #7; add w9, w9, w10
        let w = win(&[(0xb940_0028, &[(1, 0x9000), (2, 0xa000)]), (0xb940_0049, &[]), (0x5100_0508, &[]), (mov(10, 7), &[]), (0x0b0a_0129, &[]), (NOP, &[])]);
        let (a, b) = (input(0x9000, 4, 0), input(0xa000, 4, 1));
        let from = |i, inputs: &[Input]| came_from(&w, i, &HashMap::new(), inputs);
        assert!(from(2, &[a]) && !from(2, &[b]) && from(2, &[b, a]));
        assert!(from(4, &[b]) && !from(4, &[a]));
        assert!(!from(3, &[a, b]), "a constant came from no memory");
        assert!(from(2, &[input(0x9003, 1, 0)]) && !from(2, &[input(0x9004, 4, 0)]), "any byte of it, and none beside it");
        assert!(!from(5, &[a, b]) && !from(9, &[a, b]), "no result, and no step");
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

    /// What `explain` asks of `held` for the `k`th digit of the window's number: the trace of the byte that was stored for it, or, when that byte is an
    /// entry of the one table in the program, of pairs of digits, the trace of the entry's address.
    fn held_for_digit(window: &Captured, k: usize) -> Option<Held> {
        let (s, seed) = last_store(&window.steps, window.digits[k]).expect("the digit was stored");
        let steps = &window.steps[..=s];
        let place = (window.digits.len() - 1 - k) as u32;
        let t = trace_back(steps, s, &[seed]);
        if let ([entry], true) = (t.inputs.as_slice(), t.trail.is_empty()) {
            return held(steps, &trace_back(steps, entry.at, &address_seed(&steps[entry.at])), &window.n, place, Of::Pairs).map(|p| p.held);
        }
        held(steps, &t, &window.n, place, Of::Character).map(|p| p.held)
    }

    /// What the compiler made of the number, from the header: the constant, the input, or the step.
    fn made_at(w: &Captured) -> Option<Held> {
        let (kind, at) = (w.origin.0.as_str(), w.origin.1);
        let at = usize::try_from(at).ok()?;
        match kind {
            "const" => Some(Held::Constant(Constant { at, value: w.n.abs, size: 4, float: false, place: 0, of: None })),
            "mem" => {
                let insn = decode(w.steps[at].word);
                Some(Held::Input(Input { addr: effective_address(&insn, &w.steps[at].x)?, size: 4, at, float: false, cut: None }))
            }
            _ => Some(Held::Step(at)),
        }
    }

    #[test]
    fn every_digit_of_a_number_is_held_where_the_number_was_made() {
        let all = captured();
        assert_eq!(all.len(), 134, "the fixture has every case at both optimisation levels");
        let mut checked = 0;
        for w in all.iter().filter(|w| !w.name.ends_with("halves")) {
            let want = made_at(w).expect("every other window says where its number was made");
            for k in 0..w.digits.len() {
                assert_eq!(held_for_digit(w, k), Some(want), "{}: digit {k} of {}", w.name, w.n.abs);
                checked += 1;
            }
        }
        assert_eq!(checked, 278, "digits of the 132 windows with a known origin");
    }

    #[test]
    fn a_number_stored_in_halves_is_held_where_it_was_made_only_if_it_was_made_whole() {
        // The two halves of a number are stored by two stores and read back as one word. At -O0 the compiler wrote each half by its own
        // `mov`, and no step made the whole: every digit is not known. At -O2 it made the whole in one `movz` and one `movk`.
        let all = captured();
        let halves: Vec<&Captured> = all.iter().filter(|w| w.name.ends_with("halves")).collect();
        assert_eq!(halves.len(), 2);
        for w in halves {
            for k in 0..w.digits.len() {
                let got = held_for_digit(w, k);
                if w.name.starts_with("O0") {
                    assert_eq!(got, None, "{}", w.name);
                } else {
                    assert_eq!(got, Some(Held::Constant(constant(6, 4_294_967_303, 8))), "{}", w.name);
                }
            }
        }
    }

    fn num(n: i64) -> Num { Num { neg: n < 0, abs: n.unsigned_abs() } }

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

    fn constant(at: usize, value: u64, size: u64) -> Constant { Constant { at, value, size, float: false, place: 0, of: None } }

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
        // Two bytes from the middle of it, which one `movk` put there: movz x8, #0xae; movk x8, #0x8952, lsl #16; movk x8, #0x8952, lsl #32; ubfx x9, x8, #17, #15
        let middle = [(0xd280_15c8u32, &[][..]), (0xf2b1_2a48, &[(8, 0xae)]), (0xf2d1_2a48, &[(8, 0x8952_00ae)]), (0xd351_7d09, &[(8, 0x8952_8952_00ae)]), (NOP, &[(9, 17_577)])];
        assert_eq!(constants_of(&middle, X(9), 8).iter().map(|c| (c.at, c.value, c.of.map(|of| of.value))).collect::<Vec<_>>(), [(2, 17_577, Some(0x8952_8952_00ae))]);
        // The lowest 4 bytes of mov w9, #-2 are all of it, and the lowest one is a u8 of 254. Those of mov x9, #-2 are of a number of 8 bytes.
        let minus = |word, v, hi| constants_of(&[(word, &[]), (NOP, &[(9, v)])], X(9), hi)[0].of.map(|of| (of.value, of.is_its_sign()));
        assert_eq!([minus(0x1280_0029, 0xffff_fffe, 4), minus(0x1280_0029, 0xffff_fffe, 1)], [None, Some((0xffff_fffe, true))]);
        assert_eq!(minus(0x9280_0029, !1, 4), Some((!1, false)));
        // Fewer bits than that are of the number as its first use has it: mov w2, #-56; strb w2, [x7]; or and w9, w2, #0xff; or bfi w9, w2, #8, #8; and w9, w2, #0x7f
        let part = |first: &[(u32, &[(u8, u64)])]| {
            let made = [&[(0x1280_06e2u32, &[(7u8, 0x9000u64)][..])], first, &[(0x1200_1849, &[(2, 0xffff_ffc8)]), (NOP, &[(9, 72)])]].concat();
            constants_of(&made, X(9), 4)[0].of.map(|of| (of.value, of.size))
        };
        let had = [(2, 0xffff_ffc8)];
        assert_eq!([0x3900_00e2, 0x1200_1c49, 0x3318_1c49].map(|w| part(&[(w, &had)])), [Some((200, 1)); 3]);
        // Bits 3 to 7, up to its last one: strb w2, [x7]; ubfx w9, w2, #3, #5
        let last = [(0x1280_06e2u32, &[(7u8, 0x9000u64)][..]), (0x3900_00e2, &had), (0x5303_1c49, &[]), (NOP, &[(9, 25)])];
        assert_eq!(constants_of(&last, X(9), 4)[0].of.map(|of| (of.value, of.size, of.bits)), Some((200, 1, Bits { first: 3, width: 5 })));
        // str w2, [x7]; and w9, w2, #0xf: nothing says that it has less than 4 bytes
        assert_eq!([0xb900_00e2, 0x1200_0c49].map(|w| part(&[(w, &had)])), [Some((0xffff_ffc8, 4)); 2]);
        // mov w2, #-30; str w2, [x7] or strh w2, [x7]: of a number of 4 bytes, the lowest two are 65506, and are not all that the program has
        let kept = |store: u32| {
            let steps = win(&[(0x1280_03a2, &[(7, 0x9000)]), (store, &[(2, 0xffff_ffe2)]), (NOP, &[])]);
            is_shortened(&steps, 0, &OfWord { value: 0xffff_ffe2, size: 4, bits: Bits { first: 0, width: 16 } })
        };
        assert_eq!([0xb900_00e2, 0x7900_00e2, NOP].map(kept), [false, true, true]);
        // No type has 5 bits: those of mov w9, #-13 in a bitfield are of -13.
        assert!(!OfWord { value: 0xffff_fff3, size: 4, bits: Bits { first: 0, width: 5 } }.is_its_sign());
        // orr x9, xzr, #0x300000003; eor x9, x9, #0x1fffffff8: one constant too, which takes more than two of `movz`, `movn` and `movk`. The program's 5 ^ 3 is of two.
        let folded = [(0xb200_07e9u32, &[][..]), (0xd27d_7529, &[(9, 0x3_0000_0003)]), (NOP, &[(9, 0x2_ffff_fffb)])];
        assert_eq!(constants_of(&folded, X(9), 8), vec![constant(1, 0x2_ffff_fffb, 8)]);
        assert_eq!(constants_of(&folded, X(9), 1).iter().map(|c| (c.at, c.value)).collect::<Vec<_>>(), [(1, 251)]);
        assert!(makes_constant(&win(&folded), 1));
        // orr w8, wzr, #7; eor w8, w8, #3
        let two = [(0x3200_0be8u32, &[][..]), (0x5200_0508, &[(8, 7)]), (NOP, &[(8, 4)])];
        assert_eq!(constants_of(&two, X(8), 4).first(), Some(&constant(0, 7, 4)));
        // fmov d0, #7.0: the bits of the float, marked
        let float = constants_of(&[(0x1e639000, &[]), (NOP, &[])], Reg::V(0), 8);
        assert_eq!(float, vec![Constant { at: 0, value: 7.0f64.to_bits(), size: 8, float: true, place: 0, of: None }]);
        // fmov d0, #-7.0 and fmov s0, #1.5: sign and fraction
        let minus = constants_of(&[(0x1e739000, &[]), (NOP, &[])], Reg::V(0), 8);
        assert_eq!(minus, vec![Constant { at: 0, value: (-7.0f64).to_bits(), size: 8, float: true, place: 0, of: None }]);
        let single = constants_of(&[(0x1e2f1000, &[]), (NOP, &[])], Reg::V(0), 4);
        assert_eq!(single, vec![Constant { at: 0, value: u64::from(1.5f32.to_bits()), size: 4, float: true, place: 0, of: None }]);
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
        assert_eq!(beside(0x0a220020, &[(1, 7), (2, 0xff00)], 1), Some(vec![2]), "bic w0, w1, w2: the mask");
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
    fn all_ones_of_a_saturating_sum_are_told() {
        // The flags are those before the step: Z (4) where the sum fits, for `eq`.
        let of = |words: &[u32], nzcv: u8| {
            let steps: Vec<Step> = words.iter().enumerate().map(|(i, &word)| Step { pc: 4 * i as u64, word, x: [0; 32], nzcv }).collect();
            saturated(&steps, words.len() - 1)
        };
        let (byte, short) = ([0x0b21_0108, 0x6b28_0109, 0x5a9f_0108], [0x0b21_2108, 0x6b28_2109, 0x5a9f_0108]);
        assert_eq!((of(&byte, 0), of(&short, 0)), (Some(1), Some(2)), "add w8, w8, w1, uxtb; subs w9, w8, w8, uxtb; csinv w8, w8, wzr, eq, and with uxth");
        assert_eq!(of(&byte, 4), None, "a sum that fits is the sum");
        // adds x8, x8, x9; cset w9, hs; ands w9, w9, #1; csinv x8, x8, xzr, eq
        assert_eq!(of(&[0xab09_0108, 0x1a9f_37e9, 0x7200_0129, 0xda9f_0108], 0), Some(8));
        assert_eq!(of(&[0xb940_0008, 0x6b28_0109, 0x5a9f_0108], 0), None, "ldr w8, [x0]: C chose between -1 and what it loaded");
        assert_eq!(of(&[0x4b09_0108, 0x6b28_0109, 0x5a9f_0108], 0), None, "sub w8, w8, w9");
        assert_eq!(of(&[0x0b21_0108, 0x7100_0509, 0x5a9f_0108], 0), None, "the flags of another comparison");
    }

    type KeptCase = (u32, &'static str, &'static [(u8, u64)], u8, u64, Option<u8>);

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
            // bic, bics: what the mask has is cleared, and it is never what comes back
            (0x0a220020, "bic w0, w1, w2 of 11 and 0xff00", &[(1, 11), (2, 0xff00)], 0, 11, Some(1)),
            (0x0a220020, "bic w0, w1, w2 of 11 and 8", &[(1, 11), (2, 8)], 0, 3, None),
            (0x0a220020, "bic w0, w1, w2 of 3 and 0xfffffffc: the mask inverted is the same number", &[(1, 7), (2, 0xffff_fffc)], 0, 3, None),
            (0x8a221020, "bic x0, x1, x2, lsl #4", &[(1, 11), (2, 0xff0)], 0, 11, Some(1)),
            (0xea220020, "bics x0, x1, x2", &[(1, 64), (2, 15)], 0, 64, Some(1)),
            (0xea220020, "bics x0, x1, x2 of 65 and 15", &[(1, 65), (2, 15)], 0, 64, None),
            // orn and eon are not, not even with a mask of all ones
            (0x2a220020, "orn w0, w1, w2", &[(1, 5), (2, 0xffff_ffff)], 0, 5, None),
            (0x4a220020, "eon w0, w1, w2", &[(1, 5), (2, 0xffff_ffff)], 0, 5, None),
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

    #[test]
    fn changed_at_with_one_source_considers_every_step() {
        // movz x8, #1; movk x8, #1, lsl #16: a trail of constants alone, with no memory input to depend on
        let w = win(&[(0xd2800028, &[]), (0xf2a00028, &[(8, 1)]), (NOP, &[(8, 0x1_0001)])]);
        let t = trace_back(&w, 2, &[live(8)]);
        assert_eq!(changed_at(&w, &t.trail, &t.parts, 200, 0x1_0001, 8, Cause::Memory), None);
        assert_eq!(changed_at(&w, &t.trail, &t.parts, 200, 0x1_0001, 8, Cause::Code), Some(0));
    }

    /// A window written as the code runs: `then` takes a word and the registers it writes, and the entry of the next word lists them.
    #[derive(Clone)]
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

    /// The input of `size` bytes at `addr` that step `at` loads.
    fn read(addr: u64, size: u64, at: usize) -> Option<Held> { Some(Held::Input(input(addr, size, at))) }

    /// `held` for the character in w0 at the end of `s`, the digit at `place` of `n`.
    fn held_text(s: Seq, place: u32, n: i64) -> Option<Held> {
        let w = s.end();
        let t = trace_back(&w, w.len() - 1, &[Live { reg: X(0), lo: 0, hi: 1 }]);
        held(&w, &t, &num(n), place, Of::Character).map(|p| p.held)
    }

    /// `held` for the entry of a table of `of` that the last word of `s`, a load, reads for the digit at `place` of `n`.
    fn held_entry(of: Of, s: Seq, place: u32, n: i64) -> Option<Held> {
        let w = s.end();
        let load = w.len() - 2;
        let t = trace_back(&w, load, &address_seed(&w[load]));
        assert_eq!(t.end, End::Done);
        held(&w, &t, &num(n), place, of).map(|p| p.held)
    }

    /// What is traced on from there, where no division said how wide the number is.
    fn seed(at: Held, steps: &[Step], n: i64) -> Option<(usize, Live)> { HeldIn { held: at, bits: None, near: None }.seed(steps, &num(n)) }

    fn held_digit(s: Seq, place: u32, n: i64) -> Option<Held> { held_entry(Of::Digits, s, place, n) }

    fn held_pair(s: Seq, place: u32, n: i64) -> Option<Held> { held_entry(Of::Pairs, s, place, n) }

    /// Where `held` says the number `n` was that `origin` leaves in w0 (in x0, when it does not fit a word), by each digit of its text, which must
    /// agree. The formatter is the plainest there is: mov w8, w0 (neg w8, w0 of a negative number); mov w10, #10; then for each digit from the last,
    /// udiv w11, w8, w10; msub w12, w11, w10, w8; orr w0, w12, #0x30, with mov w8, w11 between two.
    fn printed(origin: Seq, n: i64) -> Option<Held> {
        let abs = n.unsigned_abs();
        let word = |w: u32| if abs > u64::from(u32::MAX) { w | 1 << 31 } else { w };
        let by_digit: Vec<_> = (0..=abs.checked_ilog10().unwrap_or(0)).map(|place| {
            let (mut v, mut s) = (abs, origin.clone().then(word(if n < 0 { 0x4b00_03e8 } else { 0x2a00_03e8 }), &[(8, abs)]).then(0x5280_014a, &[(10, 10)]));
            for p in 0..=place {
                if p > 0 {
                    v /= 10;
                    s = s.then(word(0x2a0b_03e8), &[(8, v)]);
                }
                s = s.then(word(0x1aca_090b), &[(11, v / 10)]).then(word(0x1b0a_a16c), &[(12, v % 10)]);
            }
            held_text(s.then(0x321c_0580, &[(0, 0x30 + v % 10)]), place, n)
        }).collect();
        let alike = |d: &Option<Held>| match (d, &by_digit[0]) { (Some(d), Some(first)) => same_place(d, first), (d, first) => d == first };
        assert!(by_digit.iter().all(alike), "{n}: {by_digit:?}");
        by_digit[0]
    }

    /// Where `held` says the number `n` was read to be moved, by each digit of its text: `moves` takes a block from 0x9000 to 0xa000, and `load` reads the
    /// number there.
    fn moved_from(moves: &[(u32, &[(u8, u64)])], load: u32, n: i64) -> Option<Input> {
        let s = moves.iter().fold(Seq::new(&[(1, 0x9000), (2, 0xa000)]), |s, (word, wrote)| s.then(*word, wrote));
        match printed(s.then(load, &[(0, n as u64)]), n) { Some(Held::Moved { input, .. }) => Some(input), None => None, other => panic!("{n}: {other:?}") }
    }

    /// Of a block whose every number is the same, the one that was read is named, and its address is of that number alone.
    #[test]
    fn a_number_is_where_it_was_read_to_be_moved_with_what_lies_beside_it() {
        // stp q0, q1, [x2]; str q0, [x2, #16]; stp q2, q3, [x2, #32]; stp q2, q3, [x2, #96]
        let (stp, stp32, stp96) = (0xad00_0440, 0xad01_0c42, 0xad03_0c42);
        // ldr w0, [x2, #..]
        let word = |at: u32| 0xb940_0040 | (at / 4) << 10;
        for n in [5, 57, 201, 70_000] {
            let both = (n as u64) << 32 | n as u64;
            let found = |moves: &[(u32, &[(u8, u64)])], at: u32, step: usize| assert_eq!(moved_from(moves, word(at), n), Some(input(0x9000 + u64::from(at), 4, step)), "{n} at {at} of {moves:x?}");
            for at in [0, 4, 20, 28] { found(&[(0xad40_0420, &[]), (stp, &[])], at, 0); } // ldp q0, q1, [x1]
            for at in [0, 4] { found(&[(0xfd40_0020, &[]), (0xfd00_0040, &[])], at, 0); } // ldr d0, [x1]; str d0, [x2]
            for at in [16, 28] { found(&[(0x3dc0_0420, &[]), (0x3d80_0440, &[])], at, 0); } // ldr q0, [x1, #16]
            // 64 bytes: ldnp q2, q3, [x1]; ldnp q0, q1, [x1, #32]; stnp q2, q3, [x2]; stnp q0, q1, [x2, #32]
            for (at, step) in [(12, 0), (52, 1)] { found(&[(0xac40_0c22, &[]), (0xac41_0420, &[]), (0xac00_0c42, &[]), (0xac01_0440, &[])], at, step); }
            // 128 bytes, of which the last 32 come first: ldp q2, q3, [x1, #96]; ldp q0, q1, [x1]; stp q2, q3, [x2, #96]; stp q0, q1, [x2]; ldp q2, q3, [x1, #32]
            for (at, step) in [(100, 0), (124, 0), (4, 1), (52, 4)] { found(&[(0xad43_0c22, &[]), (0xad40_0420, &[]), (stp96, &[]), (stp, &[]), (0xad41_0c22, &[]), (stp32, &[])], at, step); }
            // by 8 bytes in a general register: ldr x6, [x1], #8; str x6, [x2], #8, and ldp x6, x7, [x1, #16]; stp x6, x7, [x2, #16]
            let eight: [(u32, &[(u8, u64)]); 2] = [(0xf840_8426, &[(6, both), (1, 0x9008)]), (0xf800_8446, &[(2, 0xa008)])];
            assert_eq!(moved_from(&eight, 0xb85f_c040, n), Some(input(0x9004, 4, 0)), "{n}: ldur w0, [x2, #-4]");
            for at in [20, 28] { found(&[(0xa941_1c26, &[(6, both), (7, both)]), (0xa901_1c46, &[])], at, 0); }
        }
        // a u16 of the 16 bytes that ldur q0, [x1, #6] read: stur q0, [x2, #6]; ldrh w0, [x2, #22 - 2]
        assert_eq!(moved_from(&[(0x3cc0_6020, &[]), (0x3c80_6040, &[])], 0x7940_2840, 201), Some(input(0x9014, 2, 0)));
    }

    #[test]
    fn a_number_that_was_moved_from_two_places_is_known_where_they_lie_side_by_side() {
        // ldr q0, [x1, #16]; ldur q1, [x1, #6]; str q0, [x2, #16]; stur q1, [x2, #6]; ldr w0, [x2, #20]: its lower half came with q1, its upper with q0, and they
        // lie side by side where both were read
        assert_eq!(moved_from(&[(0x3dc0_0420, &[]), (0x3cc0_6021, &[]), (0x3d80_0440, &[]), (0x3c80_6041, &[])], 0xb940_1440, 70_000), Some(input(0x9014, 4, 0)));
        // the bits of a double, as a number: ldr d0, [x1]; fmov x0, d0
        let bits = printed(Seq::new(&[(1, 0x9000)]).then(0xfd40_0020, &[]).then(0x9e66_0000, &[(0, 57)]), 57);
        assert!(matches!(bits, Some(Held::Moved { input: Input { addr: 0x9000, .. }, .. })), "{bits:?}");
        // the same where q1 was read from elsewhere: ldur q1, [x1, #0x26]
        assert_eq!(moved_from(&[(0x3dc0_0420, &[]), (0x3cc2_6021, &[]), (0x3d80_0440, &[]), (0x3c80_6041, &[])], 0xb940_1440, 70_000), None);
    }

    /// The bytes of a number that was moved have to lie in memory as they do in the register.
    #[test]
    fn bytes_that_are_not_the_number_as_it_was_read_say_nothing_of_it() {
        // ldrsw x8, [x1]; str x8, [x2]; ldr w0, [x2, #4]: the sign of what was read
        for (n, x) in [(0i64, 5u64), (-1, -5i64 as u64)] {
            let s = Seq::new(&[(1, 0x9000), (2, 0xa000)]).then(0xb980_0028, &[(8, x)]).then(0xf900_0048, &[]).then(0xb940_0440, &[(0, n as u64 & 0xffff_ffff)]);
            assert_eq!(printed(s, n), None, "{n}");
        }
        // ldr w8, [x1]; str x8, [x2, #8]; ldr q0, [x1, #16]; str q0, [x2, #16]; ldur w0, [x2, #15]: a zero that the first load made, and three bytes of the block
        assert_eq!(moved_from(&[(0xb940_0028, &[(8, 77)]), (0xf900_0448, &[]), (0x3dc0_0420, &[]), (0x3d80_0440, &[])], 0xb840_f040, 256), None);
        // ldr q0, [x1, #16]; mov v1.16b, v0.16b; mov v1.b[0], v0.b[1]; mov v1.b[1], v0.b[0]; str q1, [x2, #16]; ldrh w0, [x2, #16]: 51456 with its bytes swapped
        assert_eq!(moved_from(&[(0x3dc0_0420, &[]), (0x4ea0_1c01, &[]), (0x6e01_0c01, &[]), (0x6e03_0401, &[]), (0x3d80_0441, &[])], 0x7940_2040, 201), None);
        // the same without the swap
        assert_eq!(moved_from(&[(0x3dc0_0420, &[]), (0x4ea0_1c01, &[]), (0x3d80_0441, &[])], 0x7940_2040, 201), Some(input(0x9010, 2, 0)));
    }

    /// What made all 32 bits of w0, after a block was moved: ldr q0, [x1, #16]; str q0, [x2, #16]; `then`.
    #[test]
    fn a_word_that_was_moved_is_known_where_all_of_it_was_read_at_once() {
        let made = |then: &[(u32, &[(u8, u64)])]| {
            let s = Seq::new(&[(1, 0x9000), (2, 0xa000)]).then(0x3dc0_0420, &[]).then(0x3d80_0440, &[]);
            let (w, n) = (then.iter().fold(s, |s, (word, wrote)| s.then(*word, wrote)).end(), num(0));
            let mut walk = Walk { steps: &w, n: &n, looks: 0, depth: 0, done: HashMap::new(), made: HashMap::new(), neutral: HashMap::new() };
            let held = walk.made(w.len() - 1, 0, 32);
            (held, held.and_then(|held| HeldIn { held, bits: None, near: None }.seed(&w, &n)))
        };
        // ldr w0, [x2, #20]: x0 is traced on from where it is read
        let load: (u32, &[(u8, u64)]) = (0xb940_1440, &[(0, 0)]);
        let moved = Held::Moved { at: 3, reg: 0, input: input(0x9014, 4, 0) };
        assert_eq!(made(&[load]), (Some(moved), Some((3, Live { reg: X(0), lo: 0, hi: 4 }))));
        // strh wzr, [x2, #20] first: the code zeroed the lower half, and the upper is all that was read
        assert_eq!(made(&[(0x7900_285f, &[]), load]), (None, None));
        // ldur q1, [x1, #6]; stur q1, [x2, #6] first: the lower half came with q1, from below the upper
        let halves = Held::Moved { at: 5, reg: 0, input: input(0x9014, 4, 0) };
        assert_eq!(made(&[(0x3cc0_6021, &[]), (0x3c80_6041, &[]), load]), (Some(halves), Some((5, Live { reg: X(0), lo: 0, hi: 2 }))));
    }

    #[test]
    fn the_answer_of_a_comparison_above_a_number_is_no_part_of_it() {
        // cmp w3, #1; cset w9, eq; bfi w0, w9, #16, #1; and w0, w0, #0xffff
        let beside = |s: Seq| printed(s.then(0x7100_047f, &[]).then(0x1a9f_17e9, &[(9, 0)]).then(0x3310_0120, &[(0, 5)]).then(0x1200_3c00, &[(0, 5)]), 5);
        let start = || Seq::new(&[(1, 0x9000), (2, 0xa000), (3, 7)]);
        assert_eq!(beside(start().then(0x7940_0020, &[(0, 5)])), read(0x9000, 2, 0)); // ldrh w0, [x1]
        // ldr q0, [x1, #16]; str q0, [x2, #16]; ldrh w0, [x2, #20]
        let moved = beside(start().then(0x3dc0_0420, &[]).then(0x3d80_0440, &[]).then(0x7940_2840, &[(0, 5)]));
        assert!(matches!(moved, Some(Held::Moved { input: i, .. }) if i == input(0x9014, 2, 0)), "{moved:?}");
    }

    /// x + (y != 0) in w8, x read from 0x9000 and y (1) from 0x9008: ldr w8, [x19]; ldr w9, [x19, #8]; cmp w9, #0; cinc w8, w8, ne.
    fn plus_flag(x: u64) -> Seq {
        Seq::new(&[(19, 0x9000)]).then(0xb940_0268, &[(8, x)]).then(0xb940_0a69, &[(9, 1)]).then(0x7100_013f, &[]).then(0x1a88_0508, &[(8, x + 1)])
    }

    /// The number `n` in w0, made by step 4 as `x - 1 + (y != 0)`, the way clang and rustc compile it: `plus_flag`, then sub w0, w8, #1. The x that is
    /// read from memory equals it, and is not where it was made.
    fn less_one_plus_flag(n: u64) -> Seq { plus_flag(n).then(0x5100_0500, &[(0, n)]) }

    /// Two words from memory, `a` in w1 and `b` in w2, and `word`, which makes `n` of them in w0: ldr w1, [x4]; ldr w2, [x5]; <word>.
    fn of_two(a: u64, b: u64, word: u32, n: u64) -> Seq {
        Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0xb940_0081, &[(1, a)]).then(0xb940_00a2, &[(2, b)]).then(word, &[(0, n)])
    }

    #[test]
    fn a_number_is_held_where_the_code_made_it() {
        let step = |at| Some(Held::Step(at));
        assert_eq!(printed(Seq::new(&[]).then(mov(0, 57), &[(0, 57)]), 57), Some(Held::Constant(constant(0, 57, 4))));
        assert_eq!(printed(Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, 57)]), 57), read(0x9000, 4, 0));
        assert_eq!(printed(Seq::new(&[(1, 0x9000)]).then(0xf940_0020, &[(0, u64::MAX >> 1)]), i64::MAX), read(0x9000, 8, 0));
        assert_eq!(printed(of_two(59, 2, 0x4b02_0020, 57), 57), step(2)); // sub w0, w1, w2
        // 2 - 1 is 1, and so is what was taken away
        assert_eq!(printed(of_two(2, 1, 0x4b02_0020, 1), 1), step(2));
        // 3 - 1 + 1 is 3, and so is the first operand: sub w0, w1, w2; add w0, w0, #1
        assert_eq!(printed(of_two(3, 1, 0x4b02_0020, 2).then(0x1100_0400, &[(0, 3)]), 3), step(3));
        assert_eq!([57, 1, 0].map(|n| printed(less_one_plus_flag(n), n as i64)), [step(4); 3]);
        // The same with the comparison's answer in a register: ldr w1, [x4]; sub w1, w1, #1; cset w2, ne; add w0, w1, w2
        let answer = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 5)]).then(0x5100_0421, &[(1, 4)]).then(0x1a9f_07e2, &[(2, 1)]).then(0x0b02_0020, &[(0, 5)]);
        assert_eq!(printed(answer, 5), step(3));
        // A byte of a number that is more than a byte: ldr w1, [x4] (0x107); and w0, w1, #0xff
        assert_eq!(printed(Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 0x107)]).then(0x1200_1c20, &[(0, 7)]), 7), step(1));
        // `end - buf`, the distance between two addresses, with `end = buf + (x - 1) + 1`: ldr w1, [x4] (5); sub w1, w1, #1; adrp x2; add x3, x2, x1;
        // add x3, x3, #1; sub x0, x3, x2
        let distance = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 5)]).then(0x5100_0421, &[(1, 4)]).then(0x9000_0002, &[(2, 0x4000)]).then(0x8b01_0043, &[(3, 0x4004)])
            .then(0x9100_0463, &[(3, 0x4005)]).then(0xcb02_0060, &[(0, 5)]);
        assert_eq!(printed(distance, 5), step(5));
    }

    #[test]
    fn a_held_number_is_traced_on_from_the_register_it_was_in() {
        let from = |at, reg, lo, hi| Some((at, Live { reg: X(reg), lo, hi }));
        // ldp w8, w9, [x1]; neg w8, w8; sub x8, x8, #1; movz w0, #57
        let w = win(&[(0x2940_2428, &[(1, 0x9000)]), (0x4b08_03e8, &[(8, 5), (9, 201)]), (0xd100_0508, &[(8, 0xffff_fffb)]), (mov(0, 57), &[(8, 57)]), (NOP, &[(0, 57)])]);
        let load = |addr, size| Held::Input(input(addr, size, 0));
        assert_eq!([seed(load(0x9000, 4), &w, 5), seed(load(0x9004, 4), &w, 201)], [from(1, 8, 0, 4), from(1, 9, 0, 4)], "each register of a pair");
        assert_eq!(seed(load(0x9004, 2), &w, 201), from(1, 9, 0, 2), "the bytes that were read, and no more");
        assert_eq!(seed(load(0x9000, 4), &w, -5), from(1, 8, 0, 4), "a formatter that had the magnitude");
        assert_eq!(seed(Held::Step(1), &w, -5), from(2, 8, 0, 4), "neg wrote a word");
        assert_eq!(seed(Held::Step(2), &w, 57), from(3, 8, 0, 8), "sub x8 wrote all of it");
        assert_eq!(seed(Held::Constant(constant(3, 57, 4)), &w, 57), from(4, 0, 0, 4));
        assert_eq!(seed(Held::Step(1), &w, 7), None, "a register that does not hold it");
        // -5 of a register that was there before the window, with other bits above two bytes: nothing says whether the second is the number's, so it is followed
        // in the one that holds it.
        let w = win(&[(0x4b08_03e8, &[]), (NOP, &[(8, 0x1_fffb)])]);
        assert_eq!(seed(Held::Step(0), &w, -5), from(1, 8, 0, 1));
        assert_eq!(seed(Held::Step(1), &w, -5), None, "a word that writes no register");
    }

    #[test]
    fn a_number_that_a_division_made_is_where_it_was_made_and_not_its_dividend() {
        // `b / 4096 + (b % 4096 != 0)` of b = 1 is 1, and so is b: ldr w1, [x4]; tst w1, #0xfff; lsr w3, w1, #12; cinc w0, w3, ne
        let pages = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 1)]).then(0x7200_2c3f, &[]).then(0x530c_7c23, &[(3, 0)]).then(0x1a83_0460, &[(0, 1)]);
        assert_eq!(printed(pages, 1), Some(Held::Step(3)));
        // The same by ten, which is what a formatter divides by: ldr w1, [x4]; mov w2, #10; udiv w3, w1, w2; msub w4, w3, w2, w1; cmp w4, #0; cinc w0, w3, ne
        let by_ten = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 1)]).then(mov(2, 10), &[(2, 10)]).then(0x1ac2_0823, &[(3, 0)]).then(0x1b02_8464, &[(4, 1)])
            .then(0x7100_009f, &[]).then(0x1a83_0460, &[(0, 1)]);
        assert_eq!(printed(by_ten.clone(), 1), Some(Held::Step(5)));
        // and with no division in the formatter, of one digit: add w0, w0, #0x30
        assert_eq!(held_text(by_ten.then(0x1100_c000, &[(0, 0x31)]), 0, 1), Some(Held::Step(5)));
        // A page count of 57, and a formatter inlined after it that divides what was counted by a hundred for the count's tens: ldr w8, [x4] (570);
        // mov w10, #10; mov w9, #100; udiv w1, w8, w10; udiv w11, w8, w9; msub w12, w11, w10, w1; orr w0, w12, #0x30. The two quotients are the digits
        // that the text calls for, but the second was not made from the first, and nothing says so.
        let inlined = |b: u64| {
            let (count, tens) = (b / 10, b / 100);
            Seq::new(&[(4, 0x9000)]).then(0xb940_0088, &[(8, b)]).then(0x5280_014a, &[(10, 10)]).then(0x5280_0c89, &[(9, 100)]).then(0x1aca_0901, &[(1, count)])
                .then(0x1ac9_090b, &[(11, tens)]).then(0x1b0a_856c, &[(12, count % 10)]).then(0x321c_0580, &[(0, 0x30 + count % 10)])
        };
        assert_eq!([held_text(inlined(570), 0, 57), held_text(inlined(50), 0, 5)], [None, None]);
    }

    #[test]
    fn a_number_handed_on_by_the_code_is_where_it_came_from() {
        // ldr w1, [x4]; and w2, w1, #0xffff; sxth w0, w2
        let extended = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 57)]).then(0x1200_3c22, &[(2, 57)]).then(0x1300_3c40, &[(0, 57)]);
        assert_eq!(printed(extended, 57), read(0x9000, 2, 0), "the mask leaves two bytes");
        // `x % 60` of 35: mov w8, #35; mov w10, #60; udiv w11, w8, w10; msub w0, w11, w10, w8
        let minutes = Seq::new(&[]).then(mov(8, 35), &[(8, 35)]).then(0x5280_078a, &[(10, 60)]).then(0x1aca_090b, &[(11, 0)]).then(0x1b0a_a160, &[(0, 35)]);
        assert_eq!(printed(minutes, 35), Some(Held::Constant(constant(0, 35, 4))));
        // `x + x / 10` of 7: ldr w1, [x4]; mov w10, #10; udiv w2, w1, w10; add w0, w1, w2
        let tenth = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 7)]).then(0x5280_014a, &[(10, 10)]).then(0x1aca_0822, &[(2, 0)]).then(0x0b02_0020, &[(0, 7)]);
        assert_eq!(printed(tenth, 7), read(0x9000, 4, 0));
        // `10 * 1` of the code: movz w1, #1; movz w2, #10; mul w0, w1, w2
        let product = Seq::new(&[]).then(mov(1, 1), &[(1, 1)]).then(mov(2, 10), &[(2, 10)]).then(0x1b02_7c20, &[(0, 10)]);
        assert_eq!(printed(product, 10), Some(Held::Constant(constant(1, 10, 4))));
    }

    #[test]
    fn a_number_that_data_made_of_an_equal_one_is_where_it_was_made() {
        // The operand that leaves the other as it was is read from memory: x * 10 of x = 1, 7 + x * 5 of x = 0, x + 0, x | 0.
        let one = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 1)]).then(mov(2, 10), &[(2, 10)]).then(0x1b02_7c20, &[(0, 10)]); // mul w0, w1, w2
        assert_eq!(printed(one, 10), Some(Held::Step(2)));
        let nothing = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 0)]).then(mov(2, 5), &[(2, 5)]).then(mov(3, 7), &[(3, 7)]).then(0x1b02_0c20, &[(0, 7)]); // madd w0, w1, w2, w3
        assert_eq!(printed(nothing, 7), Some(Held::Step(3)));
        assert_eq!([0x0b02_0020, 0x2a02_0020].map(|word| printed(of_two(57, 0, word, 57), 57)), [Some(Held::Step(2)); 2]); // add, orr w0, w1, w2
        // a product that wrapped to 0, with neither factor 0: ldr w1, [x4] (65536); ldr w2, [x5] (65536); movz w3, #7; madd w0, w1, w2, w3
        let wrapped = Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0xb940_0081, &[(1, 65536)]).then(0xb940_00a2, &[(2, 65536)]).then(mov(3, 7), &[(3, 7)]).then(0x1b02_0c20, &[(0, 7)]);
        assert_eq!(printed(wrapped, 7), Some(Held::Step(3)));
        // a comparison's answer of 0 beside the number: ldr w1, [x4]; cset w2, ne; add w0, w1, w2
        let answer = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 57)]).then(0x1a9f_07e2, &[(2, 0)]).then(0x0b02_0020, &[(0, 57)]);
        assert_eq!(printed(answer, 57), Some(Held::Step(2)));
        // and a 0 that is one address less another: ldr w1, [x4]; adrp x6; adrp x7; sub x9, x6, x7; add w0, w1, w9
        let distance = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 57)]).then(0x9000_0006, &[(6, 0x4000)]).then(0x9000_0007, &[(7, 0x4000)]).then(0xcb07_00c9, &[(9, 0)])
            .then(0x0b09_0020, &[(0, 57)]);
        assert_eq!(printed(distance, 57), Some(Held::Step(4)));
        // and a 1 that is two halves of two stores, which no step made: movz w5, #1; movz w6, #0; strh w5, [sp, #8]; strh w6, [sp, #10]; ldr w1, [sp, #8];
        // movz w2, #10; mul w0, w1, w2
        let halves = Seq::new(&[]).then(mov(5, 1), &[(5, 1)]).then(mov(6, 0), &[(6, 0)]).then(0x7900_13e5, &[]).then(0x7900_17e6, &[]).then(0xb940_0be1, &[(1, 1)])
            .then(mov(2, 10), &[(2, 10)]).then(0x1b02_7c20, &[(0, 10)]);
        assert_eq!(printed(halves, 10), None);
    }

    #[test]
    fn a_0_is_made_from_the_number_when_each_byte_it_was_read_from_is_the_numbers() {
        // The two words of one double word, added: ldr x2, [x4] (7 << 32); ldr w1, [x4, #4] (7); and x3, x2, #0xffffffff (0); add w0, w1, w3. The 0 is
        // the other word, and has read the 7 with it, but was not made from it.
        let words = Seq::new(&[(4, 0x9000)]).then(0xf940_0082, &[(2, 7 << 32)]).then(0xb940_0481, &[(1, 7)]).then(0x9240_7c43, &[(3, 0)]).then(0x0b03_0020, &[(0, 7)]);
        assert_eq!(printed(words, 7), Some(Held::Step(3)));
        // and with the 7 in the lower word: ldr w1, [x4]; ldr x2, [x4]; lsr x3, x2, #32 (0); add w0, w1, w3
        let lower = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 7)]).then(0xf940_0082, &[(2, 7)]).then(0xd360_fc43, &[(3, 0)]).then(0x0b03_0020, &[(0, 7)]);
        assert_eq!(printed(lower, 7), Some(Held::Step(3)));
        // `x + (byte 0 of x >> 3)` of 7, the byte read by itself: ldr w1, [x4]; ldrb w2, [x4]; lsr w3, w2, #3; add w0, w1, w3
        let byte = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 7)]).then(0x3940_0082, &[(2, 7)]).then(0x5303_7c43, &[(3, 0)]).then(0x0b03_0020, &[(0, 7)]);
        assert_eq!(printed(byte, 7), read(0x9000, 4, 0));
        // The digit of 7 in the upper word, with the quotient made from the double word: ldr x2, [x4]; ldr w1, [x4, #4]; mov w10, #10; lsr x3, x2, #32;
        // udiv w11, w3, w10; msub w12, w11, w10, w1. The shift only took the word out, so the quotient and the digit are of one 7 in memory.
        let digit = Seq::new(&[(4, 0x9000)]).then(0xf940_0082, &[(2, 7 << 32)]).then(0xb940_0481, &[(1, 7)]).then(0x5280_014a, &[(10, 10)]).then(0xd360_fc43, &[(3, 7)])
            .then(0x1aca_086b, &[(11, 0)]).then(0x1b0a_856c, &[(12, 7)]).then(0x321c_0580, &[(0, 0x37)]);
        assert_eq!(held_text(digit, 0, 7), read(0x9004, 4, 1));
        // The digit of a double word, taken in a word, reads less of the number than its quotient did: ldr x8, [x4]; mov w10, #10; udiv x11, x8, x10;
        // msub w12, w11, w10, w8
        let wide = Seq::new(&[(4, 0x9000)]).then(0xf940_0088, &[(8, 7)]).then(0x5280_014a, &[(10, 10)]).then(0x9aca_090b, &[(11, 0)]).then(0x1b0a_a16c, &[(12, 7)])
            .then(0x321c_0580, &[(0, 0x37)]);
        assert_eq!(held_text(wide, 0, 7), read(0x9000, 8, 0));
    }

    #[test]
    fn a_negative_number_is_what_was_negated() {
        let minus = |n: i32| u64::from(n as u32);
        assert_eq!(printed(Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, minus(-57))]), -57), read(0x9000, 4, 0));
        assert_eq!(printed(Seq::new(&[]).then(0x1280_0700, &[(0, minus(-57))]), -57), Some(Held::Constant(constant(0, minus(-57), 4)))); // movn w0, #56
        assert_eq!(printed(of_two(2, 59, 0x4b02_0020, minus(-57)), -57), Some(Held::Step(2)));
        assert_eq!(printed(Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, 1 << 31)]), i64::from(i32::MIN)), read(0x9000, 4, 0), "which its negation is, too");
        // the ways to negate w0 into w8, for the digit 7 of -7: neg w8, w0; mov w4, #0 and sub w8, w4, w0; cneg w8, w0, mi, with the flags negative; and
        // sxtw x1, w0 and neg x8, x1
        let read_7 = || Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, minus(-7))]);
        let digit = |s: Seq, n: i64| {
            let mut w = s.then(0x321c_0500, &[(0, 0x37)]).end(); // orr w0, w8, #0x30
            for step in &mut w { step.nzcv = 8; }
            let t = trace_back(&w, w.len() - 1, &[Live { reg: X(0), lo: 0, hi: 1 }]);
            held(&w, &t, &num(n), 0, Of::Character).map(|p| p.held)
        };
        let ways = [
            read_7().then(0x4b00_03e8, &[(8, 7)]), read_7().then(mov(4, 0), &[(4, 0)]).then(0x4b00_0088, &[(8, 7)]), read_7().then(0x5a80_5408, &[(8, 7)]),
            read_7().then(0x9340_7c01, &[(1, (-7i64) as u64)]).then(0xcb01_03e8, &[(8, 7)]),
        ];
        for (k, way) in ways.into_iter().enumerate() {
            assert_eq!(digit(way.clone(), -7), read(0x9000, 4, 0), "way {k}");
            // The number 7, which spells the same digit, was made by the negation
            assert_eq!(digit(way.clone(), 7), Some(Held::Step(way.spec.len() - 1)), "way {k}");
        }
        // A minus sign before a number that is not negative: ldr w8, [x1] (7); orr w0, w8, #0x30
        assert_eq!(held_text(Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, 7)]).then(0x321c_0500, &[(0, 0x37)]), 0, -7), None);
        // The digit itself negated, as the remainder of a negative number is: ldr w8, [x1] (-57); mov w10, #10; sdiv w11, w8, w10; msub w12, w11, w10, w8 (-7);
        // neg w12, w12
        let after = Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, minus(-57))]).then(0x5280_014a, &[(10, 10)]).then(0x1aca_0d0b, &[(11, minus(-5))]).then(0x1b0a_a16c, &[(12, minus(-7))]);
        assert_eq!(held_text(after.clone().then(0x4b0c_03ec, &[(12, 7)]).then(0x321c_0580, &[(0, 0x37)]), 0, -57), read(0x9000, 4, 0));
        // but not taken from a number: mov w4, #-14; sub w13, w4, w12 (-7); neg w13, w13; orr w0, w13, #0x30
        let taken = after.then(0x1280_01a4, &[(4, minus(-14))]).then(0x4b0c_008d, &[(13, minus(-7))]).then(0x4b0d_03ed, &[(13, 7)]).then(0x321c_05a0, &[(0, 0x37)]);
        assert_eq!(held_text(taken, 0, -57), None);
    }

    #[test]
    fn a_number_the_window_does_not_account_for_is_not_known() {
        assert_eq!(printed(Seq::new(&[(0, 57)]), 57), None, "nothing set w0");
        // made from something that is not: add w0, w1, #1
        assert_eq!(printed(Seq::new(&[(1, 56)]).then(0x1100_0420, &[(0, 57)]), 57), None);
        // fcvtzs w0, s0, which is not followed
        assert_eq!(printed(Seq::new(&[]).then(0x1e38_0000, &[(0, 57)]), 57), None);
        // the bits of a float: fmov d0, #7.0; fmov x0, d0
        let bits = 7.0f64.to_bits();
        assert_eq!(printed(Seq::new(&[]).then(0x1e63_9000, &[]).then(0x9e66_0000, &[(0, bits)]), bits as i64), None);
        // two halves stored by themselves and read as one: movz w2, #0x12; movz w1, #0x34; strh w2, [sp, #10]; strh w1, [sp, #8]; ldr w0, [sp, #8]
        let halves = Seq::new(&[]).then(mov(2, 0x12), &[(2, 0x12)]).then(mov(1, 0x34), &[(1, 0x34)]).then(0x7900_17e2, &[]).then(0x7900_13e1, &[]).then(0xb940_0be0, &[(0, 0x12_0034)]);
        assert_eq!(printed(halves, 0x12_0034), None);
        // a word read, stored, and its top byte overwritten: ldr w1, [x4]; str w1, [sp, #8]; strb wzr, [sp, #11]; ldr w0, [sp, #8]
        let zeroed = Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 0x0102_0304)]).then(0xb900_0be1, &[]).then(0x3900_2fff, &[]).then(0xb940_0be0, &[(0, 0x0002_0304)]);
        assert_eq!(printed(zeroed, 0x0002_0304), None);
    }

    /// The window up to the quotient of `n` by ten in w12, by the division `form` says: `umull` (a word times the reciprocal, then a shift; `umull_swapped`
    /// with the operands the other way, `umull_wide` of a number read as a double word that has something above its word), `smull`, `umulh`, `smulh` (the
    /// double word forms), `udiv`, `sdiv`, or `umaddl` (`umull` with a 0 added). The number is made by a `movz`, or read from 0x9000.
    fn quotient(form: &str, n: u64, mem: bool) -> Seq {
        let (q, m32, m64, wide) = (n / 10, 0xcccc_cccdu64, 0xcccc_cccc_cccc_cccdu64, n | 1 << 32);
        let origin = match (form, mem) {
            ("umull_wide", _) => Seq::new(&[(1, 0x9000)]).then(0xf940_0020, &[(0, wide)]).then(0xaa00_03e8, &[(8, wide)]),
            (_, true) => Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, n)]).then(0xaa00_03e8, &[(8, n)]),
            (_, false) => Seq::new(&[]).then(mov(0, n as u32), &[(0, n)]).then(0xaa00_03e8, &[(8, n)]),
        };
        let s = origin.then(0x5280_014a, &[(10, 10)]);
        let s = if form == "umaddl" { s.then(mov(13, 0), &[(13, 0)]) } else { s };
        match form {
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
        }
    }

    #[test]
    fn a_digit_has_its_number_behind_it_by_every_division_a_compiler_makes() {
        // The 5 of 57 is the quotient: orr w0, w12, #0x30. In `umull_wide` the number is the low word of what was read.
        for form in ["umull", "umull_swapped", "umull_wide", "umaddl", "smull", "umulh", "smulh", "udiv", "sdiv"] {
            for mem in [false, true] {
                let want = if mem || form == "umull_wide" { read(0x9000, 4, 0) } else { Some(Held::Constant(constant(0, 57, 4))) };
                let s = quotient(form, 57, mem).then(0x321c_0580, &[(0, 0x35)]);
                assert_eq!(held_text(s.clone(), 1, 57), want, "{form} mem {mem}");
                assert_eq!(held_text(s, 0, 57), None, "the last digit is 7");
            }
        }
        // By ten thousand, and by a hundred, of a number of two bytes: lsr w12, w8, #4; mov w9, #0x347; mul w12, w12, w9; lsr w12, w12, #19, and
        // ubfx w12, w8, #2, #14; mov w9, #0x147b; mul w12, w12, w9; lsr w12, w12, #17
        let short = |n: u64| Seq::new(&[(1, 0x9000)]).then(0x7940_0028, &[(8, n)]); // ldrh w8, [x1]
        let n = 35657;
        let myriads = short(n).then(0x5304_7d0c, &[(12, n >> 4)]).then(0x5280_68e9, &[(9, 0x347)]).then(0x1b09_7d8c, &[(12, (n >> 4) * 0x347)]).then(0x5313_7d8c, &[(12, 3)]);
        assert_eq!(held_text(myriads.then(0x321c_0580, &[(0, 0x33)]), 4, n as i64), read(0x9000, 2, 0));
        let n = 657;
        let hundreds = short(n).then(0x5302_3d0c, &[(12, n >> 2)]).then(0x5282_8f69, &[(9, 0x147b)]).then(0x1b09_7d8c, &[(12, (n >> 2) * 0x147b)]).then(0x5311_7d8c, &[(12, 6)]);
        assert_eq!(held_text(hundreds.then(0x321c_0580, &[(0, 0x36)]), 2, n as i64), read(0x9000, 2, 0));
    }

    #[test]
    fn a_digit_has_its_number_behind_it_when_the_code_counts_the_power_of_ten() {
        // 657 from its first digit: ldr w8, [x1]; mov w9, #1; then add w9, w9, w9, lsl #2; lsl w9, w9, #1 for each ten times
        let power = |k: u32| (0..k).map(|i| 10u64.pow(i)).fold(Seq::new(&[(1, 0x9000), (3, 0xb000)]).then(0xb940_0028, &[(8, 657)]).then(0x5280_0029, &[(9, 1)]),
            |s, d| s.then(0x0b09_0929, &[(9, 5 * d)]).then(0x531f_7929, &[(9, 10 * d)]));
        // `n / d % 10`: udiv w11, w8, w9; mov w10, #10; udiv w12, w11, w10; msub w12, w12, w10, w11; orr w0, w12, #0x30
        let digit = |s: Seq, k: u32| {
            let q = 657 / 10u64.pow(k);
            s.then(0x1ac9_090b, &[(11, q)]).then(0x5280_014a, &[(10, 10)]).then(0x1aca_096c, &[(12, q / 10)]).then(0x1b0a_ad8c, &[(12, q % 10)]).then(0x321c_0580, &[(0, 0x30 + q % 10)])
        };
        for k in 0..3 {
            for place in 0..3 {
                assert_eq!(held_text(digit(power(k), k), place, 657), if place == k { read(0x9000, 4, 0) } else { None }, "10^{k}, place {place}");
            }
        }
        // `n / d; n -= n / d * d`: udiv w11, w8, w9; msub w8, w11, w9, w8 (57); mov w10, #10; udiv w12, w8, w10; orr w0, w12, #0x30
        let taken = power(2).then(0x1ac9_090b, &[(11, 6)]).then(0x1b09_a168, &[(8, 57)]).then(0x5280_014a, &[(10, 10)]).then(0x1aca_090c, &[(12, 5)]).then(0x321c_0580, &[(0, 0x35)]);
        assert_eq!([0, 1, 2].map(|place| held_text(taken.clone(), place, 657)), [None, read(0x9000, 4, 0), None]);
        // A 100 that is data is not the formatter's: ldr w9, [x3]. A 1 that a comparison made is data too, and the division by it made the 657: cset w9, ne
        assert_eq!(held_text(digit(power(0).then(0xb940_0069, &[(9, 100)]), 2), 2, 657), None);
        assert_eq!(held_text(digit(power(0).then(0x1a9f_07e9, &[(9, 1)]), 0), 0, 657), Some(Held::Step(3)));
    }

    #[test]
    fn a_power_of_ten_is_divided_by_exactly_or_by_its_reciprocal() {
        let cases: &[(u128, u128, u32, bool)] = &[
            (1, 10, 1, true), (1, 10, 2, false), (1, 100, 2, true), (1, 1000, 3, true), (1, 99, 2, false), (1, 60, 1, false), (1, 1 << 12, 3, false), (1, 1, 1, false),
            // the reciprocals a compiler uses, of 10, 100, 1000 and 10000, by a word and by a double word, and what is not one: of 9 and 11, one more, one less
            (0xcccc_cccd, 1 << 35, 1, true), (0x51eb_851f, 1 << 37, 2, true), (0x1062_4dd3, 1 << 38, 3, true), (0xd1b7_1759, 1 << 45, 4, true), (0x6666_6667, 1 << 34, 1, true),
            (0xcccc_cccc_cccc_cccd, 1 << 67, 1, true), (0x346d_c5d6_3886_594b, 1 << 75, 4, true), (0x347, 1 << 23, 4, true), (103, 1 << 10, 1, true), (13, 1 << 7, 1, true),
            (0x38e3_8e39, 1 << 33, 1, false), (0xba2e_8ba3, 1 << 35, 1, false), (0xcccc_ccce, 1 << 35, 1, false), (0xcccc_cccc, 1 << 35, 1, false),
            // the least number over a tenth of a power of two that is a 64th over it or more: 7 / 64
            (7, 1 << 6, 1, false),
        ];
        for &(num, den, e, want) in cases { assert_eq!(divides_by_ten(num, den, e), want, "{num} / {den} by 10^{e}"); }
    }

    #[test]
    fn a_digit_is_what_is_left_of_a_number_without_ten_times_its_quotient_and_no_other() {
        // The 7 of 57, w8 the number read from 0x9000 and w11 a 5 made from it: ldr w8, [x4]; mov w10, #10; udiv w11, w8, w10
        let q = || Seq::new(&[(4, 0x9000)]).then(0xb940_0088, &[(8, 57)]).then(0x5280_014a, &[(10, 10)]).then(0x1aca_090b, &[(11, 5)]);
        let digit = |s: Seq| held_text(s.then(0x321c_0580, &[(0, 0x37)]), 0, 57);
        let left = [
            q().then(0x1b0a_a16c, &[(12, 7)]), q().then(0x1b0b_a14c, &[(12, 7)]),                          // msub w12, w11, w10, w8 and w12, w10, w11, w8
            q().then(0x9baa_a16c, &[(12, 7)]), q().then(0x9b2a_a16c, &[(12, 7)]),                          // umsubl, smsubl x12, w11, w10, x8
            q().then(0x1280_0129, &[(9, 0xffff_fff6)]).then(0x1b09_216c, &[(12, 7)]),                       // mov w9, #-10; madd w12, w11, w9, w8
            q().then(0x1280_0129, &[(9, 0xffff_fff6)]).then(0x9b29_216c, &[(12, 7)]),                       // smaddl x12, w11, w9, x8
            q().then(0x9340_7d4a, &[(10, 10)]).then(0x9aca_090b, &[(11, 5)]).then(0x9b0a_a16c, &[(12, 7)]), // sxtw x10, w10; udiv x11, x8, x10; msub x12, x11, x10, x8
            q().then(0x1b0a_7d6c, &[(12, 50)]).then(0x4b0c_010c, &[(12, 7)]),                               // mul w12, w11, w10; sub w12, w8, w12
            q().then(0x0b0b_096c, &[(12, 25)]).then(0x4b0c_050c, &[(12, 7)]),                               // add w12, w11, w11, lsl #2; sub w12, w8, w12, lsl #1
        ];
        for (k, s) in left.into_iter().enumerate() { assert_eq!(digit(s), read(0x9000, 4, 0), "way {k}"); }
        // The same long form for the entry of a table, all of whose index is read: ldrb w0, [x6, x12]
        let long = q().then(0x1280_0129, &[(9, 0xffff_fff6)]).then(0x9b29_216c, &[(12, 7)]).then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]).then(0x386c_68c0, &[(0, 0x37)]);
        assert_eq!(held_digit(long, 0, 57), read(0x9000, 4, 0));
        // The quotient of the number and 2 more is no quotient of it: add w9, w8, #2; udiv w11, w9, w10; orr w0, w11, #0x30
        assert_eq!(held_text(q().then(0x1100_0909, &[(9, 59)]).then(0x1aca_092b, &[(11, 5)]).then(0x321c_0560, &[(0, 0x35)]), 1, 57), None);
        // One loaded in place of the quotient is not known to be one, and nor is one of a number that equals this: ldr w11, [x4, #4]; or ldr w3, [x4, #4];
        // udiv w11, w3, w10
        let loaded = Seq::new(&[(4, 0x9000)]).then(0xb940_0088, &[(8, 57)]).then(0x5280_014a, &[(10, 10)]).then(0xb940_048b, &[(11, 5)]).then(0x1b0a_a16c, &[(12, 7)]);
        assert_eq!(digit(loaded), None);
        let other = Seq::new(&[(4, 0x9000)]).then(0xb940_0088, &[(8, 57)]).then(0x5280_014a, &[(10, 10)]).then(0xb940_0483, &[(3, 57)]).then(0x1aca_086b, &[(11, 5)])
            .then(0x1b0a_a16c, &[(12, 7)]);
        assert_eq!(digit(other), None);
        // Nor is it known where a number of one digit was, less ten times a loaded 0
        let none = Seq::new(&[(4, 0x9000)]).then(0xb940_0088, &[(8, 7)]).then(0x5280_014a, &[(10, 10)]).then(0xb940_048b, &[(11, 0)]).then(0x1b0a_a16c, &[(12, 7)]);
        assert_eq!(held_text(none.then(0x321c_0580, &[(0, 0x37)]), 0, 7), None);
    }

    #[test]
    fn a_digit_is_known_by_its_place() {
        // The 5 at place 1 of 1057 and the 1 at place 3, and the two of 55: each is its own digit's register, and no other's.
        let digits = |n: u64, place: u32| {
            let (mut v, mut s) = (n, Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, n)]).then(0x5280_014a, &[(10, 10)]));
            for _ in 0..place { v /= 10; s = s.then(0x1aca_0908, &[(8, v)]); } // udiv w8, w8, w10
            s.then(0x1aca_090b, &[(11, v / 10)]).then(0x1b0a_a16c, &[(12, v % 10)]).then(0x321c_0580, &[(0, 0x30 + v % 10)])
        };
        for n in [1057u64, 55, 1001, 7] {
            for made in 0..4 {
                for asked in 0..4 {
                    let want = if made == asked { read(0x9000, 4, 0) } else { None };
                    assert_eq!(held_text(digits(n, made), asked, n as i64), want, "{n}: the digit at {made} asked about as the one at {asked}");
                }
            }
        }
    }

    #[test]
    fn a_character_with_data_in_it_is_not_known() {
        // ldr w5, [x4] (53); mov w10, #10; udiv w3, w5, w10; orr w2, w3, #0x30: the '5' of 53, which is the byte 53.
        let five = || Seq::new(&[(4, 0x9000), (6, 0xa005), (7, 0xb000)]).then(0xb940_0085, &[(5, 53)]).then(0x5280_014a, &[(10, 10)]).then(0x1aca_08a3, &[(3, 5)]).then(0x321c_0462, &[(2, 0x35)]);
        let read_53 = read(0x9000, 4, 0);
        assert_eq!(held_text(five().then(0x1200_1c40, &[(0, 0x35)]), 1, 53), read_53); // and w0, w2, #0xff
        assert_eq!(held_text(five().then(mov(8, 0), &[(8, 0)]).then(0x2a08_0040, &[(0, 0x35)]), 1, 53), read_53); // movz w8, #0; orr w0, w2, w8
        // A loaded word or-ed into it, whether it changes nothing for being 0 or for being bits the character has: ldr w8, [x7]; orr w0, w2, w8
        for word in [0, 0x20] { assert_eq!(held_text(five().then(0xb940_00e8, &[(8, word)]).then(0x2a08_0040, &[(0, 0x35)]), 1, 53), None, "{word}"); }
        // or by the code, where the '0' had them before: orr w0, w2, #0x20. Not of a bit that it had not: orr w0, w2, #1
        assert_eq!(held_text(five().then(0x321b_0040, &[(0, 0x35)]), 1, 53), read_53);
        assert_eq!(held_text(five().then(0x3200_0040, &[(0, 0x35)]), 1, 53), None);
        // A character from a table with a case bit or-ed in, `xdigits[x & 15] | lower`: ldrb w2, [x6]; ldrb w9, [x7]; and w8, w9, #0x20; orr w0, w2, w8
        for (case, bit) in [(0x58, 0), (0x78, 0x20)] {
            let s = Seq::new(&[(6, 0xa005), (7, 0xb000)]).then(0x3940_00c2, &[(2, 0x35)]).then(0x3940_00e9, &[(9, case)]).then(0x121b_0128, &[(8, bit)]).then(0x2a08_0040, &[(0, 0x35)]);
            assert_eq!([held_text(s.clone(), 0, 53), held_text(s, 1, 53)], [None, None], "{bit}");
        }
        // The same byte twice, or-ed: ldrb w1, [x6]; ldrb w2, [x6]; orr w0, w1, w2
        let twice = Seq::new(&[(6, 0xa005)]).then(0x3940_00c1, &[(1, 0x35)]).then(0x3940_00c2, &[(2, 0x35)]).then(0x2a02_0020, &[(0, 0x35)]);
        assert_eq!(held_text(twice, 1, 53), None);
        // The character after the digit's: ldr w8, [x4] (7); add w0, w8, #0x31
        assert_eq!(held_text(Seq::new(&[(4, 0x9000)]).then(0xb940_0088, &[(8, 7)]).then(0x1100_c500, &[(0, 0x38)]), 0, 7), None);
        // The 5 and the 7 of two numbers side by side, which no number 57 was made of: movz w8, #7, or ldr w8, [x4] (7); orr w0, w8, #0x30
        for side in [Seq::new(&[]).then(mov(8, 7), &[(8, 7)]), Seq::new(&[(4, 0x9000)]).then(0xb940_0088, &[(8, 7)])] {
            assert_eq!(held_text(side.then(0x321c_0500, &[(0, 0x37)]), 0, 57), None);
        }
        // The number of one digit folded into its '0': `'0' + (x - 1 + (y != 0))` is add w0, w8, #0x2f, and the number is in no register; x equals it
        assert_eq!(held_text(plus_flag(5).then(0x1100_bd00, &[(0, 0x35)]), 0, 5), None);
    }

    /// The -O2 loop of a decimal formatter that or-s a loaded word into each digit, `*--p = (d | word) | 0x30`, for the number `n` and as far as the
    /// `digits`th character it writes. The number is made by `movz w0` (step 0) or read by `ldr w0, [x1]` from 0x9000, and the word is read from
    /// 0x4040. The `orr` that makes the character writes w0 here, where the compiler's wrote the register it then stored.
    fn or_loop(n: u64, word: u64, mem: bool, digits: usize) -> Seq {
        let origin = if mem { Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, n)]) } else { Seq::new(&[]).then(mov(0, n as u32), &[(0, n)]) };
        let mut s = origin.then(0xaa00_03e8, &[(8, n)]).then(0x5299_99a9, &[(9, 0xcccd)]).then(0x72b9_9989, &[(9, 0xcccc_cccd)]) // mov x8, x0; mov w9, #0xcccccccd
            .then(0x5280_014a, &[(10, 10)]).then(0x9000_000b, &[(11, 0x4000)]).then(0x9101_016b, &[(11, 0x4040)]);                 // mov w10, #10; adrp x11; add x11, x11, #0x40
        let mut v = n;
        for k in 0..digits {
            let q = v / 10;
            let d = v - q * 10;
            if k > 0 { s = s.then(0x7100_251f, &[]).then(0xaa0c_03e8, &[(8, v)]); } // cmp w8, #9; mov x8, x12
            s = s.then(0x9ba9_7d0c, &[(12, v * 0xcccc_cccd)]).then(0xd363_fd8c, &[(12, q)]).then(0x1b0a_a18d, &[(13, d)]) // umull x12, w8, w9; lsr x12, x12, #35; msub w13, w12, w10, w8
                .then(0xb940_016e, &[(14, word)]).then(0x2a0d_01cd, &[(13, word | d)]).then(0x321c_05a0, &[(0, word | d | 0x30)]); // ldr w14, [x11]; orr w13, w14, w13; orr w0, w13, #0x30
            v = q;
        }
        s
    }

    #[test]
    fn a_digit_with_data_in_it_is_not_known() {
        for mem in [false, true] {
            // The number 32 is the word 0x20 that is or-ed in, and 3 | 0x20 is the number 35.
            assert_eq!(held_text(or_loop(32, 0x20, mem, 1), 0, 32), None);
            assert_eq!(held_text(or_loop(32, 0x20, mem, 2), 1, 32), None);
            assert_eq!(held_text(or_loop(35, 0x20, mem, 2), 1, 35), None);
            assert_eq!(held_text(or_loop(57, 0, mem, 1), 0, 57), None);
            // Below ten the digit is the number, and `5 | 0` with the 0 loaded is a register that holds the number, made there.
            assert_eq!(held_text(or_loop(5, 0, mem, 1), 0, 5), Some(Held::Step(11)));
        }
    }

    #[test]
    fn a_register_holds_digits_of_the_number_by_its_value() {
        // x1 is 57, x2 the word -57, x3 57 with something above its word, x4 5
        let w = win(&[(NOP, &[(1, 57), (2, u64::from(-57i32 as u32)), (3, 1 << 32 | 57), (4, 5)])]);
        let digits = |n: i64, reg: u8, bits: u32, from: u32, value: u64| {
            let n = num(n);
            let walk = Walk { steps: &w, n: &n, looks: 0, depth: 0, done: HashMap::new(), made: HashMap::new(), neutral: HashMap::new() };
            (walk.exactly(0, reg, bits, from, value).is_some(), walk.some(0, reg, bits, from).map(|d| d.value))
        };
        assert_eq!([digits(57, 1, 32, 0, 57), digits(57, 3, 32, 0, 57), digits(57, 3, 64, 0, 57)], [(true, Some(57)), (true, Some(57)), (false, None)]);
        assert_eq!([digits(57, 2, 32, 0, 57), digits(-57, 2, 32, 0, 57), digits(-57, 1, 32, 0, 57)], [(false, None), (true, Some(57)), (true, Some(57))]);
        // the last two digits of 357, the two first, and what is not a digit of it
        assert_eq!([digits(357, 1, 32, 0, 7), digits(577, 1, 32, 1, 5), digits(575, 4, 32, 0, 5), digits(1234, 1, 32, 0, 4)], [(false, Some(57)), (false, Some(57)), (true, Some(5)), (false, None)]);
    }

    /// `n % by` in w12, `n` made by step 4 (`less_one_plus_flag`), and the address of a table in x6: mov w8, w0; mov w10, #by; udiv w11, w8, w10;
    /// msub w12, w11, w10, w8; adrp x6; add x6, x6, #16.
    fn left_by(n: u64, by: u32) -> Seq {
        let (q, r) = (n / u64::from(by), n % u64::from(by));
        less_one_plus_flag(n).then(0x2a00_03e8, &[(8, n)]).then(mov(10, by), &[(10, u64::from(by))]).then(0x1aca_090b, &[(11, q)]).then(0x1b0a_a16c, &[(12, r)])
            .then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)])
    }

    #[test]
    fn held_goes_by_what_it_is_told_the_trace_is_of() {
        let kinds = [Of::Character, Of::Digits, Of::Pairs, Of::Triples];
        let asked = |w: &[Step], end: usize, seed: &[Live], n: i64, place: u32| kinds.map(|of| held(w, &trace_back(w, end, seed), &num(n), place, of).map(|p| p.held));
        // Two digits of a day packed into one register by arithmetic, and beside them a name read from a table by the month, both 7: ldr w14, [x1, #4];
        // adrp x10; add x10, x10, #16; ldr w8, [x1]; lsl w13, w8, #8; orr w13, w13, #0x30303030; ldrh w14, [x10, x14, lsl #1]. The 7 is byte 1 of w13.
        let packed = Seq::new(&[(1, 0x9000)]).then(0xb940_042e, &[(14, 7)]).then(0x9000_000a, &[(10, 0x4000)]).then(0x9100_414a, &[(10, 0x4010)]).then(0xb940_0028, &[(8, 7)])
            .then(0x5318_5d0d, &[(13, 0x700)]).then(0x3204_c5ad, &[(13, 0x3030_3730)]).then(0x786e_794e, &[(14, 0x6c4a)]).end();
        assert_eq!(asked(&packed, 6, &[Live { reg: X(13), lo: 1, hi: 2 }], 7, 0), [None; 4]);
        assert_eq!(asked(&packed, 6, &address_seed(&packed[6]), 7, 0), [None, None, read(0x9004, 4, 0), None], "the entry that the load reads is the month's");
        // Each of these asked about as each kind: a character in the low byte of w0, a digit's entry and a pair's.
        let made = Some(Held::Step(4));
        let character = left_by(57, 10).then(0x321c_0580, &[(0, 0x37)]).end(); // orr w0, w12, #0x30
        let one = |reg, lo, hi| Live { reg, lo, hi };
        assert_eq!(asked(&character, character.len() - 1, &[one(X(0), 0, 1)], 57, 0), [made, None, None, None]);
        for seed in [&[one(X(0), 0, 2)][..], &[one(X(0), 1, 2)], &[one(Reg::V(0), 0, 1)], &[one(X(0), 0, 1), one(X(12), 0, 1)], &[]] {
            assert_eq!(asked(&character, character.len() - 1, seed, 57, 0), [None; 4], "{seed:?}");
        }
        for (s, want) in [(left_by(57, 10).then(0x386c_48c0, &[(0, 0x37)]), [None, made, None, None]), (left_by(57, 100).then(0x786c_78c0, &[(0, 0x3735)]), [None, None, made, None])] {
            let w = s.end();
            let load = w.len() - 2;
            assert_eq!(asked(&w, load, &address_seed(&w[load]), 57, 0), want);
            // the entry's own registers, or one byte of the register it was read into, asked about at the wrong step
            assert_eq!(asked(&w, load + 1, &address_seed(&w[load]), 57, 0), [None; 4]);
            assert_eq!(asked(&w, load, &[one(X(6), 0, 8)], 57, 0), [None; 4], "half of the address");
        }
    }

    #[test]
    fn a_digit_of_twice_something_is_where_it_was_doubled_or_not_known() {
        // `"0123456789"[2 * x]` with x = 0: ldr w9, [x4]; lsl w8, w9, #1; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8]. The digit is 2 * x, not x; in a table of
        // pairs the same words read the pair x.
        let doubled = Seq::new(&[(4, 0x9000)]).then(0xb940_0089, &[(9, 0)]).then(0x531f_7928, &[(8, 0)]).then(0x9000_0026, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)])
            .then(0x3868_68c0, &[(0, 0x30)]);
        assert_eq!([held_digit(doubled.clone(), 0, 0), held_pair(doubled, 0, 0)], [None, read(0x9000, 4, 0)]);
        // Twice what a division left of 50, doubled in the address: add x13, x6, w12, uxtw #1; ldrb w0, [x13]
        let in_address = left_by(50, 10).then(0x8b2c_44cd, &[(13, 0x4010)]).then(0x3940_01a0, &[(0, 0x30)]);
        assert_eq!(held_digit(in_address, 0, 50), None);
    }

    #[test]
    fn an_entry_found_by_two_registers_is_not_known_though_one_of_them_is_a_digit() {
        // `XD[upper][n % 10]`: `left_by`, then ldr w2, [x19, #16]; add x6, x6, x2, lsl #4; ldrb w0, [x6, w12, uxtw]. The remainder is a digit by its
        // division, and still the code does not say that the other register is not one.
        for n in [57, 50, 7] {
            let s = left_by(n, 10).then(0xb940_1262, &[(2, 1)]).then(0x8b02_10c6, &[(6, 0x4020)]).then(0x386c_48c0, &[(0, 0x30 + n % 10)]);
            assert_eq!(held_digit(s, 0, n as i64), None, "{n}");
        }
    }

    #[test]
    fn a_table_is_of_digits_or_of_pairs_by_its_bytes() {
        let pairs: Vec<u8> = (0..100).flat_map(|p| format!("{p:02}").into_bytes()).collect();
        let memory: Vec<(u64, Vec<u8>)> = vec![
            (0x4010, b"0123456789abcdef".to_vec()), (0x5000, pairs.clone()), (0x6000, b"9876543210123456789".to_vec()),
            (0x7000, b"v\x001\0\0\0".to_vec()), (0x7100, b"v1\0".to_vec()), (0x7201, b"1".to_vec()), (0x7300, b"5432106789".to_vec()),
            (0x8000, b"012345678".to_vec()), (0x8100, b"012345678X".to_vec()), (0x8200, pairs[..198].to_vec()), (0x8300, [&pairs[..199], b"8"].concat()),
            (0x8400, b"987654321".to_vec()), (0, pairs.clone()), (u64::MAX - 5, b"01234".to_vec()),
        ];
        let table = |at: u64, n: i64, place: u32| {
            let mut read = |va: u64, len: usize| {
                let end = va.checked_add(len as u64).expect("an address that wraps is not read");
                memory.iter().find_map(|(a, b)| (*a <= va && end - a <= b.len() as u64).then(|| b[(va - a) as usize..(end - a) as usize].to_vec()))
            };
            table_of(&mut read, at, &num(n), place)
        };
        // each digit of 57 at its own entry, and one entry off
        assert_eq!([table(0x4017, 57, 0), table(0x4015, 57, 1), table(0x4016, 57, 0), table(0x4018, 57, 0)], [Some(Of::Digits), Some(Of::Digits), None, None]);
        // the second and the first of a pair, whichever way the pair lies in the number, and with nothing before the digit
        let at = |pair: u64, second: u64| 0x5000 + 2 * pair + second;
        for (n, place, entry) in [(57, 0, at(57, 1)), (57, 1, at(57, 0)), (1057, 2, at(10, 1)), (1057, 3, at(10, 0)), (657, 2, at(6, 1)), (657, 2, at(65, 0)), (657, 1, at(65, 1)), (7, 0, at(7, 1)), (0, 0, at(0, 1))] {
            assert_eq!(table(entry, n, place), Some(Of::Pairs), "{n}, {place}");
            assert_eq!([table(entry - 2, n, place), table(entry + 2, n, place)], [None; 2], "{n}, {place}: another pair's entry");
        }
        assert_eq!([table(at(70, 0), 7, 0), table(at(77, 0), 77, 0)], [None; 2], "the last digit is first in no pair");
        // the table that a negative number's digits index backwards from its middle, which is not one of a positive number's
        assert_eq!([table(0x6002, -57, 0), table(0x6002, 57, 0)], [Some(Of::Digits), None]);
        assert_eq!([table(0x6010, -57, 0), table(0x6010, 57, 0)], [Some(Of::Digits); 2]);
        // the characters of a string, of two bytes each and of one; and of a table that has the digits in another order
        assert_eq!([table(0x7002, 1, 0), table(0x7101, 1, 0), table(0x7201, 1, 0), table(0x7306, 6, 0), table(0x7304, 1, 0)], [None; 5]);
        // tables cut short, by the end of memory and by another byte
        assert_eq!([table(0x8005, 5, 0), table(0x8105, 5, 0), table(0x8200 + 115, 57, 0), table(0x8300 + 115, 57, 0), table(0x8404, -5, 0)], [None; 5]);
        // an entry before address 0 and a table past the last address
        assert_eq!([table(3, 5, 0), table(0, 57, 0), table(u64::MAX - 1, -3, 0), table(u64::MAX - 2, 3, 0), table(0xdead_0000, 5, 0)], [None; 5]);
        assert_eq!(table(1, 0, 0), Some(Of::Pairs), "a table at address 0 is one");
    }

    #[test]
    fn a_table_is_of_triples_by_all_of_its_bytes() {
        let triples = (100..1000).map(|n| n.to_string()).collect::<String>().into_bytes();
        let but = |i: usize, b: u8| { let mut t = triples.clone(); t[i] = b; t };
        let memory: Vec<(u64, Vec<u8>)> = vec![
            (0x1_0000, [b"x99", &triples[..], b"1000"].concat()), (0x2_0000, triples[..2699].to_vec()), (0x3_0000, but(0, b'0')), (0x4_0000, but(2699, b'8')), (0x5_0000, but(1500, b'9')),
            (0x6_0000, (101..=1001).map(|n| n.to_string()).collect::<String>().into_bytes()), (0x7_0000, (0..1000).map(|n| format!("{n:03}")).collect::<String>().into_bytes()),
            (0x8_0000, (100..1000).map(|n| format!("{n:04}")).collect::<String>().into_bytes()), (0, triples.clone()),
        ];
        let table = |at: u64, n: i64, place: u32| {
            let mut read = |va: u64, len: usize| {
                let end = va.checked_add(len as u64).expect("an address that wraps is not read");
                memory.iter().find_map(|(a, b)| (*a <= va && end - a <= b.len() as u64).then(|| b[(va - a) as usize..(end - a) as usize].to_vec()))
            };
            table_of(&mut read, at, &num(n), place)
        };
        let entry = |start: u64, n: u64, place: u64| start + 3 * (n - 100) + 2 - place;
        for n in 100..1000 {
            for place in 0..3 {
                assert_eq!(table(entry(0x1_0003, n, place), n as i64, place as u32), Some(Of::Triples), "{n}, {place}");
                for off in [-3, -1, 1, 3] { assert_eq!(table(entry(0x1_0003, n, place).wrapping_add_signed(off), n as i64, place as u32), None, "{n}, {place}, {off}"); }
                // cut short by the end of memory, and with one byte that is another: the first, the last and one between
                for start in [0x2_0000, 0x3_0000, 0x4_0000, 0x5_0000] { assert_eq!(table(entry(start, n, place), n as i64, place as u32), None, "{n}, {place}, {start:#x}"); }
            }
        }
        assert_eq!(table(entry(0, 201, 0), 201, 0), Some(Of::Triples), "a table at address 0 is one");
        // a table that starts at 101, and one whose entries are of four digits
        assert_eq!([table(0x6_0000 + 3 * 100, 201, 2), table(0x8_0000 + 4 * 101 + 1, 201, 2)], [None; 2]);
        // one that starts at 0 has all of the bytes from its entry 100 on; the index is then another, which `held` sees
        assert_eq!(table(0x7_0000 + 3 * 201, 201, 2), Some(Of::Triples));
        // numbers that have no entry, at the first one and where theirs would be, before the table and after it; and a place a number of three digits does not have
        assert_eq!([table(0x1_0003 + 2, 99, 0), table(0x1_0003 - 1, 99, 0), table(0x1_0003 + 2702, 1000, 0), table(0x1_0003 + 2699, 1000, 3), table(0x1_0003 + 305, -201, 0),
                    table(0x1_0003 + 302, 201, 3)], [None; 6]);
    }

    /// `n - 100` as a status's: `less_one_plus_flag`, which leaves n in w0 at its step 4; then sub w8, w0, #100; and x9, x8, #0xffff.
    fn less_100(n: u64) -> Seq { less_one_plus_flag(n).then(0x5101_9008, &[(8, n - 100)]).then(0x9240_3d09, &[(9, n - 100)]) }

    /// `s`, then the table's address in x6 and the entry's in x8, of the offset in x8: adrp x6; add x6, x6, #16; add x8, x6, x8.
    fn to_entry(s: Seq, offset: u64) -> Seq { s.then(0x9000_0026, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]).then(0x8b08_00c8, &[(8, 0x4010 + offset)]) }

    /// The ways the two compilers have of three times `n - 100`, each with the entry's address in x8 at its end.
    fn thrice(n: u64) -> Vec<Seq> {
        let i = n - 100;
        let taken = || less_one_plus_flag(n).then(0x7101_9009, &[(9, i), (29, 0x7100)]); // subs w9, w0, #100
        vec![
            to_entry(less_100(n).then(0x8b28_2528, &[(8, 3 * i)]), 3 * i), // add x8, x9, w8, uxth #1
            to_entry(less_100(n).then(0xd37f_f929, &[(9, 2 * i)]).then(0x8b28_2128, &[(8, 3 * i)]), 3 * i), // lsl x9, x9, #1; add x8, x9, w8, uxth
            // mov x8, x9; and x8, x8, #0xffff; mov w9, #3; umull x8, w8, w9
            to_entry(taken().then(0xaa09_03e8, &[(8, i)]).then(0x9240_3d08, &[(8, i)]).then(mov(9, 3), &[(9, 3)]).then(0x9ba9_7d08, &[(8, 3 * i)]), 3 * i),
            // the same with the difference put away and read back, and the factors the other way: stur w9, [x29, #-4]; ldur w9, [x29, #-4]; ...; umull x8, w9, w8
            to_entry(taken().then(0xb81f_c3a9, &[(9, 0)]).then(0xb85f_c3a9, &[(9, i)]).then(0xaa09_03e8, &[(8, i)]).then(0x9240_3d08, &[(8, i)]).then(mov(9, 3), &[(9, 3)])
                .then(0x9ba8_7d28, &[(8, 3 * i)]), 3 * i),
        ]
    }

    #[test]
    fn a_status_is_held_by_the_number_that_100_was_taken_from() {
        let made = Some(Held::Step(4));
        // Every number, 100 (whose index is 0), 101 and 102 (1 and 2), 103 (3, as is what it is multiplied by), 150 (whose offset is 150) and 200 (100) among them.
        for n in 100..1000 {
            for (k, way) in thrice(n).into_iter().enumerate() {
                let entry = 0x4010 + 3 * (n - 100);
                let triple = |s: Seq, place: u32| held_entry(Of::Triples, s, place, n as i64);
                assert_eq!(triple(way.clone().then(0x7940_0100, &[(0, 0x3032)]), 2), made, "{n}, way {k}: ldrh w0, [x8]");
                assert_eq!(triple(way.clone().then(0x7940_0100, &[(0, 0x3032)]), 1), made, "{n}, way {k}: ldrh w0, [x8]");
                assert_eq!(triple(way.clone().then(0x3940_0900, &[(0, 0x31)]), 0), made, "{n}, way {k}: ldrb w0, [x8, #2]");
                // as `memmove` copies three bytes: mov x1, x8; ldrb w0, [x1], #1; strb w0, [x3], #1, once for each
                let mut s = way.then(0xaa08_03e1, &[(1, entry), (3, 0xa000)]);
                for i in 0..3 {
                    s = s.then(0x3840_1420, &[(0, 0x30), (1, entry + i + 1)]);
                    assert_eq!(triple(s.clone(), 2 - i as u32), made, "{n}, way {k}: byte {i} of memmove's");
                    s = s.then(0x3800_1460, &[(3, 0xa001 + i)]);
                }
            }
        }
    }

    #[test]
    fn a_status_goes_on_to_where_it_was_read_or_the_constant_it_is() {
        for n in [100u64, 103, 150, 200, 201, 300, 999] {
            let i = n - 100;
            let rest = |s: Seq| [
                to_entry(s.clone().then(0x5101_9008, &[(8, i)]).then(0x9240_3d09, &[(9, i)]).then(0x8b28_2528, &[(8, 3 * i)]), 3 * i),
                to_entry(s.then(0x5101_9008, &[(8, i)]).then(0x9240_3d08, &[(8, i)]).then(mov(9, 3), &[(9, 3)]).then(0x9ba9_7d08, &[(8, 3 * i)]), 3 * i),
            ].map(|s| held_entry(Of::Triples, s.then(0x3940_0900, &[(0, 0x31)]), 0, n as i64));
            // ldrh w0, [x4]; and mov w0, #n, of which every factor is the code's
            assert_eq!(rest(Seq::new(&[(4, 0x9000)]).then(0x7940_0080, &[(0, n)])), [read(0x9000, 2, 0); 2], "{n}");
            assert_eq!(rest(Seq::new(&[]).then(mov(0, n as u32), &[(0, n)])), [Some(Held::Constant(constant(0, n, 4))); 2], "{n}");
        }
    }

    #[test]
    fn an_index_that_is_not_three_times_what_100_was_taken_from_is_no_status() {
        let last = |s: Seq, n: u64| held_entry(Of::Triples, s.then(0x3940_0900, &[(0, 0x31)]), 0, n as i64);
        for n in [100u64, 101, 103, 150, 200, 201, 300, 356, 999] {
            let i = n - 100;
            // An index that has the value and that 100 was not taken from: ldrh w8, [x4]; and x9, x8, #0xffff; add x8, x9, w8, uxth #1. A counter's, say.
            let counted = Seq::new(&[(4, 0x9000)]).then(0x7940_0088, &[(8, i)]).then(0x9240_3d09, &[(9, i)]).then(0x8b28_2528, &[(8, 3 * i)]);
            assert_eq!(last(to_entry(counted, 3 * i), n), None, "{n}: no 100 taken away");
            // The whole offset read from memory: ldrh w8, [x4]
            assert_eq!(last(to_entry(Seq::new(&[(4, 0x9000)]).then(0x7940_0088, &[(8, 3 * i)]), 3 * i), n), None, "{n}: an offset that was read");
            // One index, and twice another that is equal and was read: ldrh w7, [x5]; add x8, x9, x7, lsl #1
            let both = less_one_plus_flag(n).then(0x5101_9008, &[(8, i)]).then(0x9240_3d09, &[(9, i), (5, 0xb000)]).then(0x7940_00a7, &[(7, i)]).then(0x8b07_0528, &[(8, 3 * i)]);
            assert_eq!(last(to_entry(both, 3 * i), n), None, "{n}: two of the three from elsewhere");
            // 101 taken from one more: sub w8, w0, #101; and x9, x8, #0xffff; add x8, x9, w8, uxth #1
            let from = |of: u64, word: u32| to_entry(less_one_plus_flag(of).then(word, &[(8, i)]).then(0x9240_3d09, &[(9, i)]).then(0x8b28_2528, &[(8, 3 * i)]), 3 * i);
            assert_eq!(last(from(n + 1, 0x5101_9408), n), None, "{n}: 101 taken away");
            // and 100 added to 200 less: add w8, w0, #100
            if n >= 200 { assert_eq!(last(from(n - 200, 0x1101_9008), n), None, "{n}: 100 added"); }
        }
        // Once, twice and four times the index: add x8, x6, x9; lsl x8, x9, #1; lsl x8, x9, #2
        for (word, times) in [(0xaa09_03e8, 1), (0xd37f_f928, 2), (0xd37e_f528, 4)] {
            for n in [100u64, 201] { assert_eq!(last(to_entry(less_100(n).then(word, &[(8, times * (n - 100))]), times * (n - 100)), n), None, "{n}, {times} times"); }
        }
        // Of 100 every multiple of the index is 0, and the code says which it is: twice, by add x8, x9, w8, uxth; five times, by uxth #2; three times the half, by lsr x9, x9, #1 and
        // add x8, x9, x9, lsl #1; 2^64 times, by lsl x9, x9, #63 and add x8, x9, x9; and once less twice, by sub x8, x9, w8, uxth #1 and sub x8, x9, x8, lsl #1.
        for words in [&[0x8b28_2128][..], &[0x8b28_2928], &[0xd341_fd29, 0x8b09_0528], &[0xd341_0129, 0x8b09_0128], &[0xcb28_2528], &[0xcb08_0528]] {
            assert_eq!(last(to_entry(words.iter().fold(less_100(100), |s, &w| s.then(w, &[(w as u8 & 31, 0)])), 0), 100), None, "{words:08x?}");
        }
        // 100 taken from the number where it was read twice, in two places: ldrh w0, [x4]; ldrh w1, [x5]; sub w8, w0, #100; sub w9, w1, #100; add x8, x9, w8, uxth #1
        let two = |n: u64| Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0x7940_0080, &[(0, n)]).then(0x7940_00a1, &[(1, n)]).then(0x5101_9008, &[(8, n - 100)])
            .then(0x5101_9029, &[(9, n - 100)]).then(0x8b28_2528, &[(8, 3 * (n - 100))]);
        for n in [100, 201] { assert_eq!(last(to_entry(two(n), 3 * (n - 100)), n), None, "{n}: two places"); }
        // The same where one of the two places is not known, a half of a wider constant: ldrh w0, [x4]; mov w1, #1; movk w1, #<n>, lsl #16; str w1, [sp, #8];
        // ldrh w1, [sp, #10]; sub w8, w0, #100; sub w9, w1, #100; then add x8, x9, w8, uxth #1, or with the two the other way round add x8, x8, x9, lsl #1
        for (n, word) in [(100u64, 0x8b28_2528u32), (201, 0x8b28_2528), (100, 0x8b09_0508), (201, 0x8b09_0508)] {
            let half = Seq::new(&[(31, 0x8000), (4, 0x9000)]).then(0x7940_0080, &[(0, n)]).then(mov(1, 1), &[(1, 1)]).then(0x72a0_0001 | (n as u32) << 5, &[(1, n << 16 | 1)])
                .then(0xb900_0be1, &[]).then(0x7940_17e1, &[(1, n)]).then(0x5101_9008, &[(8, n - 100)]).then(0x5101_9029, &[(9, n - 100)]);
            assert_eq!(last(to_entry(half.then(word, &[(8, 3 * (n - 100))]), 3 * (n - 100)), n), None, "{n}, {word:08x}: a place and one that is not known");
        }
        // The index of 103 by itself, which is three times it: mov w0, #103; sub w8, w0, #100; umull x8, w8, w8. Nothing says which factor is the 3.
        let squared = Seq::new(&[]).then(mov(0, 103), &[(0, 103)]).then(0x5101_9008, &[(8, 3)]).then(0x9ba8_7d08, &[(8, 9)]);
        assert_eq!(last(to_entry(squared, 9), 103), None, "an index times itself");
        // The low byte of an index that has more: and x9, x8, #0xff
        let cut = |n: u64| to_entry(less_one_plus_flag(n).then(0x5101_9008, &[(8, n - 100)]).then(0x9240_1d09, &[(9, (n - 100) & 0xff)]).then(0x8b09_0528, &[(8, 3 * ((n - 100) & 0xff))]), 3 * ((n - 100) & 0xff));
        assert_eq!([201, 355, 356, 457].map(|n| last(cut(n), n)), [Some(Held::Step(4)), Some(Held::Step(4)), None, None]);
        // The table of 000 to 999: add x9, x0, x0, lsl #1, with nothing taken away
        for n in [100u64, 150, 201] {
            assert_eq!(last(to_entry(less_one_plus_flag(n).then(0x8b00_0408, &[(8, 3 * n)]), 3 * n), n), None, "{n}: an index that is the number");
        }
        // Numbers that are in no such table, asked about all the same, and the table asked about as one of digits and of pairs
        let s = || to_entry(less_100(201).then(0x8b28_2528, &[(8, 303)]), 303).then(0x3940_0900, &[(0, 0x31)]);
        assert_eq!([99, 1000, -201, 0, 202].map(|n| held_entry(Of::Triples, s(), 0, n)), [None; 5]);
        assert_eq!([held_digit(s(), 0, 201), held_pair(s(), 0, 201)], [None; 2]);
    }

    #[test]
    fn a_table_entry_is_held_by_the_number_its_index_was_made_from() {
        let made = Some(Held::Step(4));
        // An entry for each digit: ldrb w0, [x6, w12, uxtw]; or add x13, x6, x12; ldrb w0, [x13]
        for n in [0u64, 5, 9, 57, 50, 1057] {
            let c = 0x30 + n % 10;
            assert_eq!(held_digit(left_by(n, 10).then(0x386c_48c0, &[(0, c)]), 0, n as i64), made, "{n}");
            assert_eq!(held_digit(left_by(n, 10).then(0x8b0c_00cd, &[(13, 0x4010 + n % 10)]).then(0x3940_01a0, &[(0, c)]), 0, n as i64), made, "{n}");
        }
        // Pairs of digits, by the ways compilers have of reading the first or the second of one.
        for n in [0u64, 7, 57, 99, 100, 1057, 1000] {
            let r = n % 100;
            let s = || left_by(n, 100);
            let ways = [
                s().then(0x531f_798d, &[(13, 2 * r)]).then(0x386d_68c0, &[(0, 0x30)]), // lsl w13, w12, #1; ldrb w0, [x6, x13]
                s().then(0x0b0c_018d, &[(13, 2 * r)]).then(0x386d_68c0, &[(0, 0x30)]), // add w13, w12, w12
                s().then(0x2a0c_03ee, &[(14, r)]).then(0x0b0e_018d, &[(13, 2 * r)]).then(0x386d_68c0, &[(0, 0x30)]), // mov w14, w12; add w13, w12, w14
                s().then(0xd37f_7d8d, &[(13, 2 * r)]).then(0x386d_68c0, &[(0, 0x30)]), // ubfiz x13, x12, #1, #32
                s().then(0x531f_798d, &[(13, 2 * r)]).then(0x3200_01ad, &[(13, 2 * r + 1)]).then(0x386d_68c0, &[(0, 0x30)]), // lsl w13, w12, #1; orr w13, w13, #1
                s().then(0x8b2c_44cd, &[(13, 0x4010 + 2 * r)]).then(0x3940_05a0, &[(0, 0x30)]), // add x13, x6, w12, uxtw #1; ldrb w0, [x13, #1]
                s().then(0x786c_78c0, &[(0, 0x3030)]), // ldrh w0, [x6, x12, lsl #1]
                s().then(mov(14, 2), &[(14, 2)]).then(mov(15, 1), &[(15, 1)]).then(0x9bae_3d8d, &[(13, 2 * r + 1)]).then(0x386d_68c0, &[(0, 0x30)]), // umaddl x13, w12, w14, x15
                s().then(mov(14, 2), &[(14, 2)]).then(0x9bae_198d, &[(13, 0x4010 + 2 * r)]).then(0x3940_01a0, &[(0, 0x30)]), // umaddl x13, w12, w14, x6
            ];
            for (k, way) in ways.into_iter().enumerate() {
                assert_eq!([0, 1].map(|place| held_pair(way.clone(), place, n as i64)), [made; 2], "{n}, way {k}");
                if n > 100 { assert_eq!(held_pair(way, 2, n as i64), None, "{n}, way {k}: a digit of another pair"); }
            }
        }
        // An index of two bytes of a register: ldrh w0, [x6, x12, lsl #1] after and x12, x12, #0xffff
        assert_eq!(held_pair(left_by(57, 100).then(0x9240_3d8c, &[(12, 57)]).then(0x786c_78c0, &[(0, 0x3735)]), 0, 57), made);
    }

    #[test]
    fn a_number_that_is_its_own_index_is_where_it_was_made() {
        // The tail of a formatter, with no division left. adrp x6; add x6, x6, #16; then
        let tail = |n: u64| less_one_plus_flag(n).then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]);
        // `pairs[n]`: ldrh w0, [x6, x0, lsl #1], and with the shift in an add: add x6, x6, x0, lsl #1; ldrh w0, [x6]
        for n in [57, 7, 0] {
            assert_eq!(held_pair(tail(n).then(0x7860_78c0, &[(0, 0x3735)]), 0, n as i64), Some(Held::Step(4)), "{n}");
            assert_eq!(held_pair(tail(n).then(0x8b00_04c6, &[(6, 0x4010 + 2 * n)]).then(0x7940_00c0, &[(0, 0x3735)]), 0, n as i64), Some(Held::Step(4)), "{n}");
        }
        // A counter that is 1 at the entry '1': adrp x8; add x8, x8, #16; mov x9, #0; add x9, x9, #1; ldrh w0, [x8, x9, lsl #1], or lsl x10, x9, #1 and
        // ldrh w0, [x8, x10]. The entry is the counter's, whatever the counter is for.
        let counter = || Seq::new(&[]).then(0x9000_0048, &[(8, 0x4000)]).then(0x9100_4108, &[(8, 0x4010)]).then(0xd280_0009, &[(9, 0)]).then(0x9100_0529, &[(9, 1)]);
        assert_eq!(held_pair(counter().then(0x7869_7900, &[(0, 0x31)]), 0, 1), Some(Held::Step(3)));
        assert_eq!(held_pair(counter().then(0xd37f_f92a, &[(10, 2)]).then(0x786a_6900, &[(0, 0x31)]), 0, 1), Some(Held::Step(3)));
        // `LUT[2 * n]` of n = x - 1 + (y != 0) with the 1 folded into the address: adrp x6; add x6, x6, #14; add x13, x6, w8, uxtw #1; ldrb w0, [x13]; and
        // `digits[n]`: ldrb w0, [x6, w8, uxtw]. The number is in no register, and x equals it.
        let folded = |n: u64| plus_flag(n).then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_38c6, &[(6, 0x400e)]);
        assert_eq!([0, 1].map(|place| held_pair(folded(57).then(0x8b28_44cd, &[(13, 0x4082)]).then(0x3940_01a0, &[(0, 0x35)]), place, 57)), [None; 2]);
        assert_eq!(held_digit(folded(5).then(0x3868_48c0, &[(0, 0x35)]), 0, 5), None);
    }

    #[test]
    fn an_index_that_no_division_left_is_not_a_digit() {
        let base = |s: Seq| s.then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]);
        // `digits[n]` of a number of one digit: ldrb w0, [x6, w0, uxtw]
        assert_eq!(held_digit(base(less_one_plus_flag(5)).then(0x3860_48c0, &[(0, 0x35)]), 0, 5), None);
        // which reads as the loop that copies `"v1"` does: mov x8, #0; ldrb w0, [x6, x8]; add x8, x8, #1; ldrb w0, [x6, x8]
        let copy = base(Seq::new(&[])).then(0xd280_0008, &[(8, 0)]).then(0x3868_68c0, &[(0, 0x76)]).then(0x9100_0508, &[(8, 1)]).then(0x3868_68c0, &[(0, 0x31)]);
        assert_eq!(held_digit(copy, 0, 1), None);
        // With the division it is a digit, and through a mask of what is left: and w13, w12, #0xff; ldrb w0, [x6, w13, uxtw]
        assert_eq!(held_digit(left_by(5, 10).then(0x1200_1d8d, &[(13, 5)]).then(0x386d_48c0, &[(0, 0x35)]), 0, 5), Some(Held::Step(4)));
        // A 5 left of 5 without 10 times a loaded 0 is not left by a division: ldr w8, [x4]; mov w10, #10; ldr w11, [x4, #4]; msub w12, w11, w10, w8
        let data = Seq::new(&[(4, 0x9000)]).then(0xb940_0088, &[(8, 5)]).then(0x5280_014a, &[(10, 10)]).then(0xb940_048b, &[(11, 0)]).then(0x1b0a_a16c, &[(12, 5)]);
        assert_eq!(held_digit(base(data).then(0x386c_48c0, &[(0, 0x35)]), 0, 5), None);
    }

    #[test]
    fn the_number_0_is_known_by_an_index_that_the_code_says_it_is() {
        for n in [0, 10] { assert_eq!(held_digit(left_by(n, 10).then(0x386c_48c0, &[(0, 0x30)]), 0, n as i64), Some(Held::Step(4)), "{n}"); }
        // The offset of a pair, and a zero register added: ldr w9, [x4] (0); lsl w8, w9, #1; add x8, x8, xzr; adrp x6; add x6, x6, #16; ldrb w0, [x6, x8]
        let read_0 = || Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0xb940_0089, &[(9, 0)]).then(0x531f_7928, &[(8, 0)]);
        let table = |s: Seq| held_pair(s.then(0x9000_0026, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]).then(0x3868_68c0, &[(0, 0x30)]), 0, 0);
        assert_eq!([table(read_0()), table(read_0().then(0x8b1f_0108, &[(8, 0)]))], [read(0x9000, 4, 0); 2]);
        // a second 0 from memory, plain and shifted: ldr w1, [x4]; ldr w2, [x5]; add x8, x1, x2, and add x8, x1, x2, lsl #1
        let two = |word: u32| Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0xb940_0081, &[(1, 0)]).then(0xb940_00a2, &[(2, 0)]).then(word, &[(8, 0)]);
        assert_eq!([0x8b02_0028, 0x8b02_0428].map(|word| table(two(word))), [None; 2]);
        // 5 and the zero register: ldr x9, [x4] (5); and x8, x9, xzr
        assert_eq!(table(Seq::new(&[(4, 0x9000)]).then(0xf940_0089, &[(9, 5)]).then(0x8a1f_0128, &[(8, 0)])), None);
        // `remaining = (start + len) - pos` with a start of 0, as Rust's `Display` reads its pair: ldr w1, [x4] (0); ldr w3, [x5] (5); add w2, w1, w3;
        // ldr w4, [x5, #4] (5); sub w9, w2, w4; ubfiz w8, w9, #1, #4
        let remaining = Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0xb940_0081, &[(1, 0)]).then(0xb940_00a3, &[(3, 5)]).then(0x0b03_0022, &[(2, 5)]).then(0xb940_04a4, &[(4, 5)])
            .then(0x4b04_0049, &[(9, 0)]).then(0x531f_0d28, &[(8, 0)]);
        assert_eq!(table(remaining), Some(Held::Step(4)));
        // a constant whose low word is 0, and a number that is more than its low word: movz x9, #0x19, lsl #32; ldr w13, [x7] (0); add w8, w9, w13
        let wide = Seq::new(&[(7, 0xb000)]).then(0xd2c0_0329, &[(9, 0x19_0000_0000)]).then(0xb940_00ed, &[(13, 0)]).then(0x0b0d_0128, &[(8, 0)])
            .then(0x9000_0026, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]).then(0x3868_68c0, &[(0, 0x30)]);
        assert_eq!([0, 1].map(|place| held_pair(wide.clone(), place, 0x19_0000_0000)), [None; 2]);
    }

    #[test]
    fn an_address_that_is_not_a_table_and_one_index_is_not_known() {
        let base = |s: Seq| s.then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]);
        // An offset with data in it, 2 * 99 + 1 = 199, which is no more the number 199 than it is the pair 99: ldr w9, [x4] (99); lsl w8, w9, #1;
        // orr w8, w8, #1; ldr w11, [x7]; then add x8, x8, x11 of a loaded 0, or orr x8, x8, x11 of a loaded 1
        for (word, data) in [(0x8b0b_0108, 0), (0xaa0b_0108, 1)] {
            let s = base(Seq::new(&[(4, 0x9000), (7, 0xb000)]).then(0xb940_0089, &[(9, 99)]).then(0x531f_7928, &[(8, 198)]).then(0x3200_0108, &[(8, 199)]).then(0xb940_00eb, &[(11, data)])
                .then(word, &[(8, 199)])).then(0x3868_68c0, &[(0, 0x39)]);
            for n in [99, 199] { assert_eq!([0, 1].map(|place| held_pair(s.clone(), place, n)), [None; 2], "{n}, {data}"); }
        }
        // Without it, 99 is where it was read and 199 is nowhere
        let s = base(Seq::new(&[(4, 0x9000)]).then(0xb940_0089, &[(9, 99)]).then(0x531f_7928, &[(8, 198)]).then(0x3200_0108, &[(8, 199)])).then(0x3868_68c0, &[(0, 0x39)]);
        assert_eq!([99, 199].map(|n| held_pair(s.clone(), 0, n)), [read(0x9000, 4, 0), None]);
        // `XD[upper][n]`, a table of rows, with upper and n both 1: ldr w1, [x4]; ldr w2, [x5]; adrp x6; add x6, x6, #16; add x6, x6, x2, lsl #4; then
        // ldrb w0, [x6, w1, uxtw]; or add x13, x6, w1, uxtw; ldrb w0, [x13]. Two registers are in the address, and the code does not say which is the digit.
        let row = || base(Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0xb940_0081, &[(1, 1)]).then(0xb940_00a2, &[(2, 1)])).then(0x8b02_10c6, &[(6, 0x4020)]);
        assert_eq!(held_digit(row().then(0x3861_48c0, &[(0, 0x31)]), 0, 1), None);
        assert_eq!(held_digit(row().then(0x8b21_40cd, &[(13, 0x4021)]).then(0x3940_01a0, &[(0, 0x31)]), 0, 1), None);
        // A table that is not the code's: ldr x6, [x5]; ldr w1, [x4]; ldrb w0, [x6, w1, uxtw]
        let loaded = Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0xf940_00a6, &[(6, 0xb000)]).then(0xb940_0081, &[(1, 5)]).then(0x3861_48c0, &[(0, 0x35)]);
        assert_eq!(held_digit(loaded, 0, 5), None);
        // A table on the stack, whose entries are not the code's: mov x6, sp, or add x6, sp, #16; ldrb w0, [x6, x12]
        for (word, at) in [(0x9100_03e6, 0x7000), (0x9100_43e6, 0x7010)] {
            assert_eq!(held_digit(left_by(57, 10).then(word, &[(6, at)]).then(0x386c_68c0, &[(0, 0x37)]), 0, 57), None);
        }
        // A digit that is added to two addresses of the code, to twice one, and to none: adrp x2; add x2, x2, x12; ldrb w0, [x6, x2]; add x13, x12, x6, lsl #1;
        // ldrb w0, [x13]; ldrb w0, [x12]
        assert_eq!(held_digit(left_by(57, 10).then(0x9000_0002, &[(2, 0x4000)]).then(0x8b0c_0042, &[(2, 0x4007)]).then(0x3862_68c0, &[(0, 0x37)]), 0, 57), None);
        assert_eq!(held_digit(left_by(57, 10).then(0x8b06_058d, &[(13, 0x8027)]).then(0x3940_01a0, &[(0, 0x37)]), 0, 57), None);
        assert_eq!(held_digit(left_by(57, 10).then(0x3940_0180, &[(0, 0x37)]), 0, 57), None);
        // An entry of a table with no index: ldrb w0, [x6]
        assert_eq!(held_digit(base(Seq::new(&[])).then(0x3940_00c0, &[(0, 0x35)]), 0, 5), None);
        // The pair in an entry of four digits, ldr w0, [x6, x12, lsl #2], and one that is read a pair too far: lsl w13, w12, #1; orr w13, w13, #1; add w13, w13, #1
        assert_eq!(held_pair(left_by(57, 100).then(0xb86c_78c0, &[(0, 0x3735_3030)]), 0, 57), None);
        let after = left_by(57, 100).then(0x531f_798d, &[(13, 114)]).then(0x3200_01ad, &[(13, 115)]).then(0x1100_05ad, &[(13, 116)]).then(0x386d_68c0, &[(0, 0x35)]);
        assert_eq!([0, 1].map(|place| held_pair(after.clone(), place, 57)), [None; 2]);
        // An index that is three times the pair, and a pair that is nine times something: add w13, w12, w12, lsl #1, and add w13, w12, w12, lsl #3; ldrb w0, [x6, x13]
        for (word, times) in [(0x0b0c_058d, 3), (0x0b0c_0d8d, 9)] {
            assert_eq!([0, 1].map(|place| held_pair(left_by(57, 100).then(word, &[(13, 57 * times)]).then(0x386d_68c0, &[(0, 0x35)]), place, 57)), [None; 2]);
        }
    }

    #[test]
    fn an_index_is_what_the_step_that_adds_it_reads_of_it() {
        let table = |s: Seq| s.then(0x9000_000c, &[(12, 0x4000)]).then(0x9100_418c, &[(12, 0x4010)]);
        // `LUT[2 * (uint32_t)v]` with v = x + (1 << 32), x = 57: ldr w1, [x4]; mov x2, #1 << 32; add x0, x1, x2; adrp x12; add x12, x12, #16;
        // add x13, x12, w0, uxtw #1; ldrb w15, [x13, #1]. The low word is x's, and holds the 57 that x does: 1 << 32 adds nothing to it.
        let low_word = table(Seq::new(&[(4, 0x9000)]).then(0xb940_0081, &[(1, 57)]).then(0xd2c0_0022, &[(2, 1 << 32)]).then(0x8b02_0020, &[(0, 1 << 32 | 57)]))
            .then(0x8b20_458d, &[(13, 0x4082)]).then(0x3940_05af, &[(15, 0x37)]);
        assert_eq!(held_pair(low_word, 0, 57), read(0x9000, 4, 0));
        // Of a number that is more than a word, whose low word is its last digit: ldr x0, [x1]; mov x8, x0; mov w10, #10; udiv x11, x8, x10; then
        // msub w12, w11, w10, w8 and a table's entry, or a character. 5 * 2^32 + 5 is 21474836485.
        let n = 5u64 << 32 | 5;
        let wide = Seq::new(&[(1, 0x9000)]).then(0xf940_0020, &[(0, n)]).then(0xaa00_03e8, &[(8, n)]).then(0x5280_014a, &[(10, 10)]).then(0x9aca_090b, &[(11, n / 10)])
            .then(0x1b0a_a16c, &[(12, 5)]);
        assert_eq!(held_text(wide.clone().then(0x321c_0580, &[(0, 0x35)]), 0, n as i64), read(0x9000, 8, 0));
        assert_eq!(held_digit(wide.then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]).then(0x386c_48c0, &[(0, 0x35)]), 0, n as i64), read(0x9000, 8, 0));
        // and the same number with its low word 0: the 0 of 42949672960
        let n = 10u64 << 32;
        let zero = Seq::new(&[(1, 0x9000)]).then(0xf940_0020, &[(0, n)]).then(0xaa00_03e8, &[(8, n)]).then(0x5280_014a, &[(10, 10)]).then(0x9aca_090b, &[(11, n / 10)])
            .then(0x1b0a_a16c, &[(12, 0)]).then(0x321c_0580, &[(0, 0x30)]);
        assert_eq!(held_text(zero, 0, n as i64), read(0x9000, 8, 0));
        // a constant: mov x0, #0xa00000000
        let zero = Seq::new(&[]).then(0xd2c0_0140, &[(0, n)]).then(0xaa00_03e8, &[(8, n)]).then(0x5280_014a, &[(10, 10)]).then(0x9aca_090b, &[(11, n / 10)])
            .then(0x1b0a_a16c, &[(12, 0)]).then(0x321c_0580, &[(0, 0x30)]);
        assert_eq!(held_text(zero, 0, n as i64), Some(Held::Constant(constant(0, n, 8))));
    }

    #[test]
    fn a_negative_index_is_a_digit_of_a_negative_number() {
        // `(T + 9)[n - n / 10 * 10]` with T = "9876543210123456789", as clang -O2 compiles it: adrp x10; add x10, x10, #16; mov w8, #0x66666667; mov w9, #-10;
        // smull x11, w0, w8; asr x11, x11, #34; add w11, w11, w11, lsr #31; madd w12, w11, w9, w0; then add x12, x10, w12, sxtw and ldrb w12, [x12, #9], or
        // ldrb w12, [x10, w12, sxtw]
        let word = |v: i32| u64::from(v as u32);
        for n in [-57, 57, -7, 7] {
            let (product, q) = (i64::from(n) * 0x6666_6667, n / 10);
            let digit = less_one_plus_flag(word(n)).then(0x9000_000a, &[(10, 0x4000)]).then(0x9100_414a, &[(10, 0x4010)]).then(0x528c_cce8, &[(8, 0x6667)])
                .then(0x72ac_ccc8, &[(8, 0x6666_6667)]).then(0x1280_0129, &[(9, word(-10))]).then(0x9b28_7c0b, &[(11, product as u64)]).then(0x9362_fd6b, &[(11, (product >> 34) as u64)])
                .then(0x0b4b_7d6b, &[(11, word(q))]).then(0x1b09_016c, &[(12, word(n - q * 10))]);
            let added = digit.clone().then(0x8b2c_c14c, &[(12, (0x4010 + i64::from(n - q * 10)) as u64)]).then(0x3940_258c, &[(12, 0x37)]);
            let loaded = digit.then(0x386c_c94c, &[(12, 0x37)]);
            assert_eq!([held_digit(added, 0, i64::from(n)), held_digit(loaded, 0, i64::from(n))], [Some(Held::Step(4)); 2], "{n}");
        }
    }

    #[test]
    fn a_number_that_is_the_reciprocal_it_is_divided_by_is_in_two_places_when_both_are_constants() {
        // The tens digit of 3435973837, which is 0xcccccccd, the multiplier of a division by ten: <x0>; mov x8, x0; movz w9, #0xcccd; movk w9, #0xcccc, lsl #16;
        // mov w10, #10; then twice umull x12, w8, w9; lsr x12, x12, #35, with mov x8, x12 between; msub w13, w12, w10, w8; orr w0, w13, #0x30.
        let n = 0xcccc_cccdu64;
        let (q, qq) = (n / 10, n / 100);
        let tens = |origin: Seq| {
            held_text(origin.then(0xaa00_03e8, &[(8, n)]).then(0x5299_99a9, &[(9, 0xcccd)]).then(0x72b9_9989, &[(9, n)]).then(0x5280_014a, &[(10, 10)])
                .then(0x9ba9_7d0c, &[(12, n * n)]).then(0xd363_fd8c, &[(12, q)]).then(0xaa0c_03e8, &[(8, q)]).then(0x9ba9_7d0c, &[(12, q * n)]).then(0xd363_fd8c, &[(12, qq)])
                .then(0x1b0a_a18d, &[(13, q - 10 * qq)]).then(0x321c_05a0, &[(0, 0x33)]), 1, n as i64)
        };
        assert_eq!(tens(Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, n)])), read(0x9000, 4, 0)); // ldr w0, [x1]
        assert_eq!(tens(Seq::new(&[]).then(0x5299_99a0, &[(0, 0xcccd)]).then(0x72b9_9980, &[(0, n)])), None); // movz w0, #0xcccd; movk w0, #0xcccc, lsl #16
    }

    /// Words, each with the registers it writes.
    type Words<'a> = &'a [(u32, &'a [(u8, u64)])];

    /// What the words of `made` do, after `v`, which the function had put away on its stack, is back in w10 by the words of `reload`.
    fn beside_a_reload(reload: &[u32], v: u64, made: Words) -> Seq {
        let s = Seq::new(&[(31, 0x8000), (29, 0x8030)]);
        let s = reload.iter().fold(s, |s, &word| s.then(word, &[(10, v), (20, v)]));
        made.iter().fold(s, |s, &(word, wrote)| s.then(word, wrote))
    }

    #[test]
    fn a_multiplier_that_was_reloaded_from_the_stack_is_not_the_number_it_equals() {
        // `n / 100` for a word below ten thousand is `n * 5243 >> 19`, and here n is 5243 as well. The formatter's 5243 comes back from the stack:
        // ldr w10, [sp, #40]; ldr w10, [x29, #-8]; ldp x20, x10, [sp, #32]; ldr w20, [sp, #40] and mov w10, w20
        let reloads: [&[u32]; 4] = [&[0xb940_2bea], &[0xb85f_83aa], &[0xa942_2bf4], &[0xb940_2bf4, 0x2a14_03ea]];
        // The number is the code's: mov w8, #5243; or mov w1, #5244 and sub w8, w1, #1; or the upper half of a word that has another number beside it (mov
        // w1, #1; movk w1, #0x147b, lsl #16; str w1, [sp, #8]; ldrh w8, [sp, #10]); or two bytes stored one by one (mov w1, #0x7b; mov w2, #0x14;
        // strb w1, [sp, #8]; strb w2, [sp, #9]; ldrh w8, [sp, #8])
        let numbers: [Words; 4] = [
            &[(mov(8, 5243), &[(8, 5243)])],
            &[(mov(1, 5244), &[(1, 5244)]), (0x5100_0428, &[(8, 5243)])],
            &[(mov(1, 1), &[(1, 1)]), (0x72a2_8f61, &[(1, 0x147b_0001)]), (0xb900_0be1, &[]), (0x7940_17e8, &[(8, 5243)])],
            &[(mov(1, 0x7b), &[(1, 0x7b)]), (mov(2, 0x14), &[(2, 0x14)]), (0x3900_23e1, &[]), (0x3900_27e2, &[]), (0x7940_13e8, &[(8, 5243)])],
        ];
        // mul w9, w8, w10; the factors the other way round; umull x9, w8, w10; and lsr by 19. Then mov w12, #10; udiv w11, w9, w12; orr w0, w11, #0x30
        for (product, right) in [(0x1b0a_7d09, 0x5313_7d29), (0x1b08_7d49, 0x5313_7d29), (0x9baa_7d09, 0xd353_fd29)] {
            for (r, reload) in reloads.iter().enumerate() {
                for (k, number) in numbers.iter().enumerate() {
                    let s = beside_a_reload(reload, 5243, number).then(product, &[(9, 5243 * 5243)]).then(right, &[(9, 52)]).then(0x5280_014c, &[(12, 10)]);
                    assert_eq!(held_text(s.then(0x1acc_092b, &[(11, 5)]).then(0x321c_0560, &[(0, 0x35)]), 3, 5243), None, "{product:08x}, reload {r}, number {k}");
                }
            }
        }
    }

    #[test]
    fn a_multiplier_that_was_reloaded_and_changed_in_width_is_not_the_number_it_equals() {
        // ldr w20, [sp, #40], and w10 by: and w10, w20, #0xffff; ubfx w10, w20, #0, #16; sxth w10, w20; sxtw x10, w20; orr w10, w20, wzr, lsl #1;
        // and two of them, one after the other
        let widths: [&[u32]; 6] = [&[0x1200_3e8a], &[0x5300_3e8a], &[0x1300_3e8a], &[0x9340_7e8a], &[0x2a1f_068a], &[0x1200_3e94, 0x9340_7e8a]];
        // mov w8, #5243 before the reload; mul w9, w8, w10; lsr w9, w9, #19; mov w12, #10; udiv w11, w9, w12; orr w0, w11, #0x30
        let first_digit = |s: Seq, n: u64| {
            let s = s.then(0x1b0a_7d09, &[(9, n * 5243)]).then(0x5313_7d29, &[(9, (n * 5243) >> 19)]).then(0x5280_014c, &[(12, 10)]);
            held_text(s.then(0x1acc_092b, &[(11, n / 1000)]).then(0x321c_0560, &[(0, 0x30 + n / 1000)]), 3, n as i64)
        };
        let start = || Seq::new(&[(31, 0x8000)]).then(mov(8, 5243), &[(8, 5243)]).then(0xb940_2bf4, &[(20, 5243)]);
        for width in widths {
            let s = width.iter().fold(start(), |s, &word| s.then(word, &[(word as u8 & 31, 5243)]));
            assert_eq!(first_digit(s, 5243), None, "{width:08x?}");
        }
        // ldr w20, [sp, #40]; lsl w10, w20, #16; lsr w10, w10, #16
        assert_eq!(first_digit(start().then(0x5310_3e8a, &[(10, 5243 << 16)]).then(0x5310_7d4a, &[(10, 5243)]), 5243), None);
        // A number that was reloaded so, beside a multiplier that is the code's and another: ldr w8, [sp, #40]; and w8, w8, #0xffff; mov w10, #5243
        let number = |n: u64| Seq::new(&[(31, 0x8000)]).then(0xb940_2be8, &[(8, n)]).then(0x1200_3d08, &[(8, n)]).then(mov(10, 5243), &[(10, 5243)]);
        assert_eq!([5242, 5244, 1000, 9999].map(|n| first_digit(number(n), n)), [read(0x8028, 2, 0); 4], "what the mask left of it is what was divided");
        // And one that arithmetic made of the reload is that step's: ldr w20, [sp, #40]; add w8, w20, #1
        let s = Seq::new(&[(31, 0x8000)]).then(0xb940_2bf4, &[(20, 5242)]).then(0x1100_0688, &[(8, 5243)]).then(mov(10, 5243), &[(10, 5243)]);
        assert_eq!(first_digit(s, 5243), Some(Held::Step(1)));
    }

    #[test]
    fn a_multiplier_that_was_passed_on_more_often_than_the_bound_may_be_a_reload() {
        // mov w8, #5243; ldr w10, [sp, #40]; mov w11, #1; `k` times mul w10, w10, w11; mul w9, w8, w10; lsr w9, w9, #19; mov w12, #10; udiv w11, w9, w12;
        // orr w0, w11, #0x30
        let passed_on = |k: usize| {
            let s = Seq::new(&[(31, 0x8000)]).then(mov(8, 5243), &[(8, 5243)]).then(0xb940_2bea, &[(10, 5243)]).then(mov(11, 1), &[(11, 1)]);
            let s = (0..k).fold(s, |s, _| s.then(0x1b0b_7d4a, &[(10, 5243)])).then(0x1b0a_7d09, &[(9, 5243 * 5243)]).then(0x5313_7d29, &[(9, 52)]);
            held_text(s.then(0x5280_014c, &[(12, 10)]).then(0x1acc_092b, &[(11, 5)]).then(0x321c_0560, &[(0, 0x35)]), 3, 5243)
        };
        let on = |k: usize| std::thread::Builder::new().stack_size(1024 * 1024).spawn(move || passed_on(k)).unwrap().join().unwrap();
        assert_eq!([0, 1, 5, HELD_DEPTH + 1, 1000].map(on), [None; 5]);
    }

    #[test]
    fn a_multiplier_is_not_the_number_it_equals_where_it_is_not_known_what_made_that() {
        // mov w1, #1; movk w1, #0x147b, lsl #16; str w1, [sp, #8]; ldrh w8, [sp, #10]; mov w10, #5243; mul w9, w8, w10; lsr w9, w9, #19; mov w12, #10;
        // udiv w11, w9, w12; orr w0, w11, #0x30: the number is a half of a wider constant, and the only 5243 that is a constant whole is the formatter's
        let half = Seq::new(&[(31, 0x8000)]).then(mov(1, 1), &[(1, 1)]).then(0x72a2_8f61, &[(1, 0x147b_0001)]).then(0xb900_0be1, &[]).then(0x7940_17e8, &[(8, 5243)]);
        let s = half.then(mov(10, 5243), &[(10, 5243)]).then(0x1b0a_7d09, &[(9, 5243 * 5243)]).then(0x5313_7d29, &[(9, 52)]).then(0x5280_014c, &[(12, 10)]);
        assert_eq!(held_text(s.then(0x1acc_092b, &[(11, 5)]).then(0x321c_0560, &[(0, 0x35)]), 3, 5243), None);
        // The 02 of 102 in a table of pairs, at twice the pair, by a multiplication: the 2 that it is multiplied by is not the number, and that is known. And
        // the last 11 of 1111, of which the digit can be either 1.
        // mov w0, #<n>; mov w9, #100; udiv w10, w0, w9; msub w8, w10, w9, w0; mov w11, #2; adrp x6; add x6, x6, #16; mul x9, x8, x11; ldrh w0, [x6, x9]
        for (n, place) in [(102u64, 0), (1111, 1)] {
            let s = Seq::new(&[]).then(mov(0, n as u32), &[(0, n)]).then(mov(9, 100), &[(9, 100)]).then(0x1ac9_080a, &[(10, n / 100)]).then(0x1b09_8148, &[(8, n % 100)])
                .then(mov(11, 2), &[(11, 2)]).then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]).then(0x9b0b_7d09, &[(9, 2 * (n % 100))]);
            assert_eq!(held_pair(s.then(0x7869_68c0, &[(0, 0x3130)]), place, n as i64), Some(Held::Constant(constant(0, n, 4))), "{n}");
        }
    }

    #[test]
    fn a_1_or_a_2_that_was_reloaded_from_the_stack_is_not_the_number_it_is_multiplied_by() {
        let reload: &[u32] = &[0xb940_2bea]; // ldr w10, [sp, #40]
        let one = |v| beside_a_reload(reload, v, &[(mov(8, 1), &[(8, 1)])]);
        // mul w9, w8, w10; orr w0, w9, #0x30, where w10 is a 1 in each of two bytes, and with the factors the other way round
        for product in [0x1b0a_7d09, 0x1b08_7d49] {
            assert_eq!(held_text(one(0x101).then(product, &[(9, 0x101)]).then(0x321c_0520, &[(0, 0x131)]), 0, 1), None, "{product:08x}");
        }
        // mov w13, #0x30; madd w0, w8, w10, w13, and the other way round
        for madd in [0x1b0a_3500, 0x1b08_3540] { assert_eq!(held_text(one(1).then(mov(13, 0x30), &[(13, 0x30)]).then(madd, &[(0, 0x31)]), 0, 1), None, "{madd:08x}"); }
        // The number 2, whose pair is at twice that, and a 2 from the stack: ldr x10, [sp, #40]; mov w8, #2; adrp x6; add x6, x6, #16
        let two = || beside_a_reload(&[0xf940_17ea], 2, &[(mov(8, 2), &[(8, 2)]), (0x9000_0006, &[(6, 0x4000)]), (0x9100_40c6, &[(6, 0x4010)])]);
        // mul x9, x8, x10; ldrh w0, [x6, x9]; and madd x7, x8, x10, x6, and with the factors the other way round, with ldrh w0, [x7]
        assert_eq!(held_pair(two().then(0x9b0a_7d09, &[(9, 4)]).then(0x7869_68c0, &[(0, 0x3230)]), 0, 2), None);
        for madd in [0x9b0a_1907, 0x9b08_1947] { assert_eq!(held_pair(two().then(madd, &[(7, 0x4014)]).then(0x7940_00e0, &[(0, 0x3230)]), 0, 2), None, "{madd:08x}"); }
        // The number 2 as a half of a wider constant: ldr x10, [sp, #40]; mov w1, #1; movk w1, #2, lsl #16; str w1, [sp, #8]; ldrh w8, [sp, #10]
        let half: Words = &[(mov(1, 1), &[(1, 1)]), (0x72a0_0041, &[(1, 0x2_0001)]), (0xb900_0be1, &[]), (0x7940_17e8, &[(8, 2)]), (0x9000_0006, &[(6, 0x4000)]), (0x9100_40c6, &[(6, 0x4010)])];
        let s = beside_a_reload(&[0xf940_17ea], 2, half).then(0x9b0a_7d09, &[(9, 4)]);
        assert_eq!(held_pair(s.then(0x7869_68c0, &[(0, 0x3230)]), 0, 2), None);
    }

    #[test]
    fn a_register_that_arithmetic_made_is_no_reload_and_the_number_is_the_other_factor() {
        // The number 2, whose entry in a table of pairs is at twice 2, and a formatter that divides by 100 the long way, with the 100 put away on the stack:
        // mov w11, #39323; mov w13, #2; mov w10, #41; ldr w22, [sp, #32]; ubfx w14, w22, #0, #16; mov w12, #10; mov w8, #2 (the number);
        // mul w9, w10, w8; lsr w9, w9, #12; msub w7, w9, w14, w8; adrp x6; add x6, x6, #16; mul w19, w7, w13; ldrh w0, [x6, x19]
        let s = Seq::new(&[(31, 0x8000)]).then(mov(11, 39323), &[(11, 39323)]).then(mov(13, 2), &[(13, 2)]).then(mov(10, 41), &[(10, 41)])
            .then(0xb940_23f6, &[(22, 100)]).then(0x5300_3ece, &[(14, 100)]).then(mov(12, 10), &[(12, 10)]).then(mov(8, 2), &[(8, 2)])
            .then(0x1b08_7d49, &[(9, 82)]).then(0x530c_7d29, &[(9, 0)]).then(0x1b0e_a127, &[(7, 2)]).then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)])
            .then(0x1b0d_7cf3, &[(19, 4)]).then(0x7873_68c0, &[(0, 0x3230)]);
        // The 2 that scales the pair equals the number too, and w7 beside it is what the division left: the number is the 2 that the division was of.
        assert_eq!(held_pair(s, 0, 2), Some(Held::Constant(constant(6, 2, 4))));
    }

    #[test]
    fn a_number_that_was_reloaded_from_the_stack_is_known_beside_a_constant_that_it_does_not_have() {
        // ldr w0, [sp, #40]: 10, 100 and 1010 by a formatter that divides by 10
        for n in [10u64, 100, 1010, 57] { assert_eq!(printed(Seq::new(&[(31, 0x8000)]).then(0xb940_2be0, &[(0, n)]), n as i64), read(0x8028, 4, 0), "{n}"); }
        // ldr w8, [sp, #40]; mov w10, #5243; mul w9, w8, w10; lsr w9, w9, #19; mov w12, #10; udiv w11, w9, w12; orr w0, w11, #0x30
        let stack = |n: u64| {
            let s = Seq::new(&[(31, 0x8000)]).then(0xb940_2be8, &[(8, n)]).then(mov(10, 5243), &[(10, 5243)]).then(0x1b0a_7d09, &[(9, n * 5243)]).then(0x5313_7d29, &[(9, (n * 5243) >> 19)]);
            held_text(s.then(0x5280_014c, &[(12, 10)]).then(0x1acc_092b, &[(11, n / 1000)]).then(0x321c_0560, &[(0, 0x30 + n / 1000)]), 3, n as i64)
        };
        assert_eq!([5242, 5244, 1000, 9999].map(stack), [read(0x8028, 4, 0); 4]);
        // Of 5243 itself nothing says which of the two it is.
        assert_eq!(stack(5243), None);
        // The pair 57 of 57, which is multiplied by the 2 that is the code's: ldr x8, [sp, #40]; mov w10, #2; adrp x6; add x6, x6, #16;
        // madd x7, x8, x10, x6; ldrh w0, [x7]
        let s = Seq::new(&[(31, 0x8000)]).then(0xf940_17e8, &[(8, 57)]).then(mov(10, 2), &[(10, 2)]).then(0x9000_0006, &[(6, 0x4000)]).then(0x9100_40c6, &[(6, 0x4010)]);
        assert_eq!(held_pair(s.then(0x9b0a_1907, &[(7, 0x4010 + 114)]).then(0x7940_00e0, &[(0, 0x3735)]), 0, 57), read(0x8028, 8, 0));
    }

    #[test]
    fn a_number_that_was_computed_of_what_was_reloaded_is_not_its_formatters_constant() {
        // 5243 in w8, by the words of `made`; mov w10, #5243; mul w9, w8, w10; lsr w9, w9, #19; mov w12, #10; udiv w11, w9, w12; orr w0, w11, #0x30
        let first_digit = |made: Seq| {
            let s = made.then(mov(10, 5243), &[(10, 5243)]).then(0x1b0a_7d09, &[(9, 5243 * 5243)]).then(0x5313_7d29, &[(9, 52)]).then(0x5280_014c, &[(12, 10)]);
            held_text(s.then(0x1acc_092b, &[(11, 5)]).then(0x321c_0560, &[(0, 0x35)]), 3, 5243)
        };
        // ldr w8, [sp, #40]; ldr w9, [sp, #44]; cmp w9, #0; cinc w8, w8, ne; and ldr w8, [sp, #40]; ldr w9, [x1]; add w8, w8, w9
        let start = || Seq::new(&[(31, 0x8000), (1, 0x9000)]).then(0xb940_2be8, &[(8, 5242)]);
        assert_eq!(first_digit(start().then(0xb940_2fe9, &[(9, 1)]).then(0x7100_013f, &[]).then(0x1a88_0508, &[(8, 5243)])), Some(Held::Step(3)));
        assert_eq!(first_digit(start().then(0xb940_0029, &[(9, 1)]).then(0x0b09_0108, &[(8, 5243)])), Some(Held::Step(2)));
    }

    #[test]
    fn a_number_that_is_the_codes_is_known_beside_a_multiplier_that_was_reloaded_and_is_another() {
        // <w10 is 52429, to divide by 10>; mov w8, #5243; mul w9, w8, w10; lsr w9, w9, #19; mov w12, #100; udiv w11, w9, w12; orr w0, w11, #0x30
        let first_digit = |multiplier: u32| {
            let s = Seq::new(&[(31, 0x8000)]).then(multiplier, &[(10, 52429)]).then(mov(8, 5243), &[(8, 5243)]).then(0x1b0a_7d09, &[(9, 5243 * 52429)]).then(0x5313_7d29, &[(9, 524)]);
            held_text(s.then(mov(12, 100), &[(12, 100)]).then(0x1acc_092b, &[(11, 5)]).then(0x321c_0560, &[(0, 0x35)]), 3, 5243)
        };
        assert_eq!(first_digit(0xb940_2bea), Some(Held::Constant(constant(1, 5243, 4)))); // ldr w10, [sp, #40]
        assert_eq!(first_digit(0x1e38_000a), None, "fcvtzs w10, s0: nothing is known of what the number is multiplied by");
        // 5243 as the first digits of 52430: ldr w10, [sp, #40]; mov w7, #52430; mov w6, #10; udiv w8, w7, w6; and the same from the mul on
        let s = Seq::new(&[(31, 0x8000)]).then(0xb940_2bea, &[(10, 52429)]).then(mov(7, 52430), &[(7, 52430)]).then(mov(6, 10), &[(6, 10)]).then(0x1ac6_08e8, &[(8, 5243)])
            .then(0x1b0a_7d09, &[(9, 5243 * 52429)]).then(0x5313_7d29, &[(9, 524)]).then(mov(12, 100), &[(12, 100)]).then(0x1acc_092b, &[(11, 5)]);
        assert_eq!(held_text(s.then(0x321c_0560, &[(0, 0x35)]), 4, 52430), Some(Held::Constant(constant(1, 52430, 4))));
    }

    #[test]
    fn the_immediate_of_a_logical_word_is_a_run_of_ones_in_each_element() {
        let cases: &[(u32, &str, u64)] = &[
            (0x1200_0820, "and w0, w1, #0x7", 7), (0x9240_3c42, "and x2, x2, #0xffff", 0xffff), (0x321c_0420, "orr w0, w1, #0x30", 0x30), (0x3200_01ad, "orr w13, w13, #0x1", 1),
            (0x121b_0128, "and w8, w9, #0x20", 0x20), (0x1200_f020, "and w0, w1, #0x55555555", 0x5555_5555), (0x1200_9c20, "and w0, w1, #0xff00ff", 0xff_00ff),
            (0x3201_0420, "orr w0, w1, #0x80000001", 0x8000_0001), (0x927f_f820, "and x0, x1, #0xfffffffffffffffe", !1),
        ];
        for &(word, name, want) in cases { assert_eq!(logical_immediate(word), want, "{name}"); }
    }

    #[test]
    fn a_step_computes_from_one_register_and_the_code_what_its_word_says() {
        // w1 is read from memory (0x105), w2 is the constant 6, w3 the constant 7, w4 a copy of w1 and w5 read from elsewhere, a 0; then the word, and the
        // registers it computes from, with the bits of it that it reads, what it multiplies and divides by, and what it adds.
        type Row = (u32, &'static str, &'static [(u8, u32, u128, u128, u64)]);
        let cases: &[Row] = &[
            (0x1100_c020, "add w0, w1, #0x30", &[(1, 32, 1, 1, 0x30)]), (0x1140_0420, "add w0, w1, #0x1, lsl #12", &[]), (0x5100_c020, "sub w0, w1, #0x30", &[]),
            (0x321c_0420, "orr w0, w1, #0x30", &[(1, 32, 1, 1, 0x30)]), (0x3200_0020, "orr w0, w1, #0x1: a bit it has", &[]), (0x5200_0820, "eor w0, w1, #0x7", &[]),
            (0x1200_0820, "and w0, w1, #0x7", &[(1, 3, 1, 1, 0)]), (0x7200_0820, "ands w0, w1, #0x7", &[(1, 3, 1, 1, 0)]), (0x1200_9c20, "and w0, w1, #0xff00ff", &[]),
            (0x5302_7c20, "lsr w0, w1, #2", &[(1, 32, 1, 4, 0)]), (0xd342_fc20, "lsr x0, x1, #2", &[(1, 64, 1, 4, 0)]), (0x1302_7c20, "asr w0, w1, #2", &[(1, 32, 1, 4, 0)]),
            (0x5302_3c20, "ubfx w0, w1, #2, #14", &[(1, 16, 1, 4, 0)]), (0x531f_7820, "lsl w0, w1, #1", &[(1, 31, 2, 1, 0)]), (0xd37d_f020, "lsl x0, x1, #3", &[(1, 61, 8, 1, 0)]),
            (0x531f_0c20, "ubfiz w0, w1, #1, #4", &[(1, 4, 2, 1, 0)]), (0x9340_7c20, "sxtw x0, w1", &[(1, 32, 1, 1, 0)]), (0x331f_0820, "bfi w0, w1, #1, #3", &[]),
            (0x1382_0c20, "extr w0, w1, w2, #3", &[]), (0x0b01_0820, "add w0, w1, w1, lsl #2", &[(1, 32, 5, 1, 0)]), (0x0b04_0020, "add w0, w1, w4", &[(1, 32, 2, 1, 0)]),
            (0x0b02_0020, "add w0, w1, w2", &[]), (0x0b05_0020, "add w0, w1, w5: a 0 that is data", &[]), (0x0b41_7c20, "add w0, w1, w1, lsr #31", &[(1, 32, 1, 1, 0)]),
            (0x0b41_7820, "add w0, w1, w1, lsr #30", &[(1, 32, 1, 1, 0)]), (0x4b01_0020, "sub w0, w1, w1", &[]), (0x1ac2_0820, "udiv w0, w1, w2", &[(1, 32, 1, 6, 0)]),
            (0x9ac2_0c20, "sdiv x0, x1, x2", &[(1, 64, 1, 6, 0)]), (0x1ac1_0840, "udiv w0, w2, w1", &[]), (0x1ac2_2020, "lsl w0, w1, w2", &[]),
            (0x1b02_7c20, "mul w0, w1, w2", &[(1, 32, 6, 1, 0)]), (0x1b01_7c40, "mul w0, w2, w1", &[(1, 32, 6, 1, 0)]), (0x9ba2_7c20, "umull x0, w1, w2", &[(1, 32, 6, 1, 0)]),
            (0x9b02_7c20, "mul x0, x1, x2", &[(1, 64, 6, 1, 0)]), (0x9bc2_7c20, "umulh x0, x1, x2", &[(1, 64, 6, 1 << 64, 0)]), (0x9b42_7c20, "smulh x0, x1, x2", &[(1, 64, 6, 1 << 64, 0)]),
            (0x9ba2_0c20, "umaddl x0, w1, w2, x3", &[(1, 32, 6, 1, 7)]), (0x1b05_7c20, "mul w0, w1, w5", &[]), (0x1b03_7c40, "mul w0, w2, w3", &[(2, 32, 7, 1, 0), (3, 32, 6, 1, 0)]),
            (0x1b02_1420, "madd w0, w1, w2, w5: a 0 that is data", &[]), (0x1b02_8c20, "msub w0, w1, w2, w3", &[]), (0x2a01_03e0, "mov w0, w1", &[(1, 32, 1, 1, 0)]),
        ];
        for &(word, name, want) in cases {
            let w = Seq::new(&[(4, 0x9000), (5, 0xa000)]).then(0xb940_0081, &[(1, 0x105)]).then(mov(2, 6), &[(2, 6)]).then(mov(3, 7), &[(3, 7)]).then(0x2a01_03e4, &[(4, 0x105)])
                .then(0xb940_00a5, &[(5, 0)]).then(word, &[]);
            let mut w = w.end();
            // What the word returns, where it hands a register on, is what `kept` looks at: the copies, and the adds of a shifted sign, of w1.
            if matches!(word, 0x2a01_03e0 | 0x0b41_7820 | 0x0b05_0020) { w[6].x[0] = 0x105; }
            let n = num(0);
            let mut walk = Walk { steps: &w, n: &n, looks: 0, depth: 0, done: HashMap::new(), made: HashMap::new(), neutral: HashMap::new() };
            let got: Vec<_> = walk.linear(5).into_iter().map(|l| (l.reg, l.bits, l.num, l.den, l.plus)).collect();
            assert_eq!(got, want, "{name}");
        }
    }

    /// The first digit of 657 read from 0x9000, by two divisions by ten, one after the other, with `k` steps in each that pass on what is between its
    /// product and its shift: mul x12, x12, x15, where the code has put a 1 in x15.
    fn long_divisions(k: usize) -> Option<Held> {
        let mut s = Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, 657)]).then(0x5299_99a9, &[(9, 0xcccd)]).then(0x72b9_9989, &[(9, 0xcccc_cccd)]).then(0xd280_002f, &[(15, 1)]);
        for v in [657, 65] {
            s = s.then(0x9ba9_7d0c, &[(12, v * 0xcccc_cccd)]);
            for _ in 0..k { s = s.then(0x9b0f_7d8c, &[(12, v * 0xcccc_cccd)]); }
            s = s.then(0xd363_fd8c, &[(12, v / 10)]).then(0x2a0c_03e8, &[(8, v / 10)]);
        }
        held_text(s.then(0x321c_0500, &[(0, 0x36)]), 2, 657)
    }

    /// The pair 57 of `left_by`, with `k` steps that pass on its byte offset: lsl w13, w12, #1; mov x15, #1; mul x13, x13, x15; ldrb w0, [x6, x13].
    fn long_offset(k: usize) -> Option<Held> {
        let mut s = left_by(57, 100).then(0x531f_798d, &[(13, 114)]).then(0xd280_002f, &[(15, 1)]);
        for _ in 0..k { s = s.then(0x9b0f_7dad, &[(13, 114)]); }
        held_pair(s.then(0x386d_68c0, &[(0, 0x35)]), 0, 57)
    }

    /// The entry of a digit in a table whose address has 16 added to it `k` times: add x6, x6, #16.
    fn long_address(k: usize) -> Option<Held> {
        let mut s = left_by(57, 10);
        for i in 0..k { s = s.then(0x9100_40c6, &[(6, 0x4020 + 16 * i as u64)]); }
        held_digit(s.then(0x386c_48c0, &[(0, 0x37)]), 0, 57)
    }

    #[test]
    fn a_chain_deeper_than_the_bound_is_not_known_and_does_not_overflow_the_stack() {
        // A level costs a debug build a few KiB of stack at most, a test thread has 2 MiB, and the bound must leave most of it.
        let bound = std::hint::black_box(HELD_DEPTH);
        assert!(bound <= 512, "{bound} levels is more than a 2 MiB stack holds with room to spare");
        let on = |f: fn(usize) -> Option<Held>, k: usize| std::thread::Builder::new().stack_size(1024 * 1024).spawn(move || f(k)).unwrap().join().unwrap();
        for (name, f, want) in [("divisions", long_divisions as fn(usize) -> Option<Held>, read(0x9000, 4, 0)), ("offset", long_offset, Some(Held::Step(4))), ("address", long_address, Some(Held::Step(4)))] {
            // Each of the two divisions may be as deep as the bound: a level is counted while it is open
            assert_eq!([0, 5, bound - 8].map(|k| on(f, k)), [want; 3], "{name}");
            assert_eq!([bound + 1, 1000, 3000].map(|k| on(f, k)), [None; 3], "{name}");
        }
    }

    #[test]
    fn the_last_digit_of_a_magnitude_is_that_of_the_negative_number() {
        // ldr w0, [x1]; cmp w0, #0; cneg w0, w0, pl (the flags are clear here); movz w9, #0xcccd; movk w9, #0xcccc, lsl #16; umull x8, w0, w9; lsr x8, x8, #35; mov w10, #10;
        // msub w10, w8, w10, w0; orr w0, w10, #0x30: only the lowest byte of the magnitude is asked for
        for n in [7u64, 256, 65535, 70000] {
            let (word, product) = (n.wrapping_neg() & 0xffff_ffff, n * 0xcccc_cccd);
            let s = Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, word)]).then(0x7100_001f, &[]).then(0x5a80_4400, &[(0, n)]).then(0x5299_99a9, &[(9, 0xcccd)]).then(0x72b9_9989, &[(9, 0xcccc_cccd)])
                .then(0x9ba9_7c08, &[(8, product)]).then(0xd363_fd08, &[(8, n / 10)]).then(0x5280_014a, &[(10, 10)]).then(0x1b0a_810a, &[(10, n % 10)]).then(0x321c_0540, &[(0, 0x30 + n % 10)]);
            assert_eq!(held_text(s, 0, -(n as i64)), read(0x9000, 4, 0), "-{n}");
        }
    }

    /// `n`, which step 1 makes in w8, put below `m` in w0: a struct of two u16.
    fn packed(n: u64, m: u64) -> Seq {
        // ldr w8, [x1]; add w8, w8, #1; ldr w9, [x1, #4]; lsl w9, w9, #16; and w8, w8, #0xffff; orr w0, w9, w8
        let s = Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, n - 1)]).then(0x1100_0508, &[(8, n)]).then(0xb940_0429, &[(9, m)]);
        s.then(0x5310_3d29, &[(9, m << 16)]).then(0x1200_3d08, &[(8, n)]).then(0x2a08_0120, &[(0, m << 16 | n)])
    }

    #[test]
    fn a_number_is_as_wide_as_the_code_says_and_not_as_the_zeros_beside_it() {
        for m in [4, 0] {
            // mov x8, x0; and w12, w8, #0xf; orr w0, w12, #0x30: the one digit of 5
            let one = packed(5, m).then(0xaa00_03e8, &[(8, m << 16 | 5)]).then(0x1200_0d0c, &[(12, 5)]).then(0x321c_0580, &[(0, 0x35)]);
            assert_eq!(held_text(one.clone(), 0, 5), Some(Held::Step(1)), "5 beside {m}");
            assert_eq!(seed(Held::Step(1), &one.end(), 5), Some((2, Live { reg: X(8), lo: 0, hi: 4 })), "the addition made all of w8");
            // ubfx w8, w0, #2, #14; mov w10, #5243; mul w8, w8, w10; lsr w8, w8, #17; mov w10, #100; msub w10, w8, w10, w0; adrp x11, ..; add x11, x11, #0x100;
            // add x11, x11, w10, uxth #1; ldrb w10, [x11, #1]: how a u16 is formatted, whose register can have anything above it
            let two = packed(12, m).then(0x5302_3c08, &[(8, 3)]).then(0x5282_8f6a, &[(10, 5243)]).then(0x1b0a_7d08, &[(8, 15729)]).then(0x5311_7d08, &[(8, 0)]).then(0x5280_0c8a, &[(10, 100)])
                .then(0x1b0a_810a, &[(10, m << 16 | 12)]).then(0xb000_000b, &[(11, 0x5000)]).then(0x9104_016b, &[(11, 0x5100)]).then(0x8b2a_256b, &[(11, 0x5118)]);
            assert_eq!([(0x3940_056a, 0), (0x3940_016a, 1)].map(|(load, place)| held_pair(two.clone().then(load, &[]), place, 12)), [Some(Held::Step(1)); 2], "12 beside {m}");
        }
    }

    /// mov x9, #-1; mov w8, #40; str x8, [sp, #8]; ldr x8, [sp, #8]; lsr x9, x9, x8; ldr x10, [x1]; and x0, x10, x9: the lowest three bytes, by a mask that took more steps
    /// than are looked at one by one.
    #[test]
    fn a_mask_that_was_made_in_the_frame_says_which_bits_it_took() {
        let of = |shift: Seq| {
            let mut s = shift;
            for _ in 0..=KNOWN_DEPTH { s = s.then(0xf900_07e8, &[]).then(0xf940_07e8, &[(8, 40)]); }
            s.then(0x9ac8_2529, &[(9, low(24))]).then(0xf940_002a, &[(10, 5 << 24 | 70_001)]).then(0x8a09_0140, &[(0, 70_001)]).end()
        };
        let mask = || Seq::new(&[(1, 0x9000), (31, 0x8000)]).then(0x9280_0009, &[(9, u64::MAX)]);
        let read = |w: &[Step]| { let t = trace_back(w, w.len() - 1, &[Live { reg: X(0), lo: 0, hi: 8 }]); t.inputs.iter().map(|i| (i.addr, i.size)).collect::<Vec<_>>() };
        assert_eq!(read(&of(mask().then(mov(8, 40), &[(8, 40)]))), [(0x9000, 3)]);
        // ldr x8, [x1, #8]: a shift that was read is data, and so is the mask
        assert_eq!(read(&of(mask().then(0xf940_0428, &[(8, 40)]))).len(), 2);
    }

    #[test]
    fn a_cut_to_4_bytes_leaves_the_zeros_that_were_above_them_behind() {
        // ldr w8, [x1]; ldr w9, [x1, #4]; orr x0, x8, x9, lsl #32; add x0, x0, #2
        let sum = Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, 55)]).then(0xb940_0429, &[(9, 0)]).then(0xaa09_8100, &[(0, 55)]).then(0x9100_0800, &[(0, 57)]);
        // mov x8, x0; mov w10, #10; udiv x11, x8, x10; msub x12, x11, x10, x8; orr w0, w12, #0x30: the last digit of a u64
        let digit = |s: Seq| {
            let s = s.then(0xaa00_03e8, &[(8, 57)]).then(0x5280_014a, &[(10, 10)]).then(0x9aca_090b, &[(11, 5)]).then(0x9b0a_a16c, &[(12, 7)]).then(0x321c_0580, &[(0, 0x37)]);
            let w = s.end();
            let t = trace_back(&w, w.len() - 1, &[Live { reg: X(0), lo: 0, hi: 1 }]);
            held(&w, &t, &num(57), 0, Of::Character).map(|p| (p.held, p.bits))
        };
        assert_eq!(digit(sum.clone()), Some((Held::Step(3), Some(64))));
        // mov w0, w0; and x0, x0, #0xffffffff
        for cut in [0x2a00_03e0, 0x9240_7c00] { assert_eq!(digit(sum.clone().then(cut, &[(0, 57)])), Some((Held::Step(3), Some(32))), "{cut:#x}"); }
    }

    #[test]
    fn the_width_of_a_number_is_what_was_made_or_read_with_its_lowest_bytes() {
        let from = |word: u32, n: u64| Seq::new(&[(1, 0x9000)]).then(word, &[(0, n)]);
        // ldr x0, [x1], which can have read two; the zeros above ldrb w0, [x1] and the sign above ldrsb x0, [x1]
        assert_eq!([width(from(0xf940_0020, 5), 0, 5), width(from(0x3940_0020, 5), 0, 5), width(from(0x3980_0020, u64::MAX - 4), 0, -5)], [Some(8); 3]);
        assert_eq!(width(from(0xf940_0020, 5), 0, 6), None, "another number");
        // a u16 below another, made apart, that is 0, and one that is not
        assert_eq!([0, 4].map(|m| width(packed(5, m), 0, 5)), [Some(2); 2]);
        // lsr x0, x0, #3 of what one addition made, and of a word put together: ldr x0, [x1]; add x0, x0, #1; lsr x0, x0, #3
        assert_eq!(width(from(0xf940_0020, 47).then(0x9100_0400, &[(0, 48)]).then(0xd343_fc00, &[(0, 6)]), 0, 6), Some(8));
        assert_eq!(width(packed(48, 0).then(0xd343_fc00, &[(0, 6)]), 0, 6), Some(1));
        // An addition can put two numbers together as well. ldr w8, [x1]; ldr w9, [x1, #4]; add x0, x8, x9, lsl #32
        let two = |m: u64| Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, 5)]).then(0xb940_0429, &[(9, m)]).then(0x8b09_8100, &[(0, m << 32 | 5)]);
        assert_eq!([0, 4].map(|m| [two(m), two(m).then(0xaa00_03e0, &[])].map(|s| width(s, 0, 5))), [[Some(4); 2]; 2]);
    }

    /// How many of the lowest bytes of `reg` the number `n` is in after `s`.
    fn width(s: Seq, reg: u8, n: i64) -> Option<u64> {
        let w = s.end();
        let (at, v) = (w.len() - 1, w[w.len() - 1].x[usize::from(reg)]);
        width_at(&w, at, reg, (0, 8), &|size| num(n).holds(v, size))
    }

    #[test]
    fn what_was_made_of_a_number_beside_another_is_as_wide_as_that() {
        // ldr w8, [x1]; add w8, w8, #1; ldr w9, [x1, #4]; orr x0, x8, x9, lsl #32: 5 below another
        let two = |m: u64| Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, 4)]).then(0x1100_0508, &[(8, 5)]).then(0xb940_0429, &[(9, m)]).then(0xaa09_8100, &[(0, m << 32 | 5)]);
        for m in [0u64, 3] {
            let up = m << 32;
            for (what, word, n) in [("add x0, x0, #1", 0x9100_0400u32, 6u64), ("sub x0, x0, #1", 0xd100_0400, 4), ("eor x0, x0, #8", 0xd27d_0000, 13), ("add x0, x0, x0, lsl #1", 0x8b00_0400, 15)] {
                let up = if n == 15 { 3 * up } else { up };
                let s = two(m).then(word, &[(0, up | n)]);
                assert_eq!(width(s.clone(), 0, n as i64), Some(4), "{what} beside {m}");
                assert_eq!(width(s.then(0xaa00_03e8, &[(8, up | n)]), 8, n as i64), Some(4), "{what}; mov x8, x0 beside {m}");
            }
            // ldr x2, [x1, #8]; add x0, x0, x2: what is added is one number, and what it is added to is two
            assert_eq!(width(two(m).then(0xf940_0422, &[(2, 1)]).then(0x8b02_0000, &[(0, up | 6)]), 0, 6), Some(4), "beside {m}");
            // the first of two u16: add w0, w0, #1, and the same of a product: mov w10, #3; mul w0, w0, w10
            assert_eq!(width(packed(5, m).then(0x1100_0400, &[(0, m << 16 | 6)]), 0, 6), Some(2), "beside {m}");
            assert_eq!(width(packed(5, m).then(mov(10, 3), &[(10, 3)]).then(0x1b0a_7c00, &[(0, (3 * m) << 16 | 15)]), 0, 15), Some(2), "beside {m}");
        }
    }

    #[test]
    fn a_step_that_changed_the_lowest_bits_of_a_number_left_it_one() {
        // ldr w8, [x1]; then what makes w0 of w8
        let of = |word: u32, v: u64, n: u64| Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, v)]).then(word, &[(0, n)]);
        for (what, word, v, n) in [
            ("and w0, w8, #~1", 0x121f_7900u32, 7u64, 6u64), ("and w0, w8, #~3", 0x121e_7500, 6, 4), ("orr w0, w8, #1", 0x3200_0100, 6, 7), ("eor w0, w8, #1", 0x5200_0100, 6, 7),
            ("lsl w0, w8, #2", 0x531e_7500, 2, 8),
        ] {
            assert_eq!(width(of(word, v, n), 0, n as i64), Some(8), "{what}");
            // and w12, w0, #0xf; orr w0, w12, #0x30
            assert_eq!(held_text(of(word, v, n).then(0x1200_0c0c, &[(12, n)]).then(0x321c_0580, &[(0, 0x30 | n)]), 0, n as i64), Some(Held::Step(1)), "{what}");
        }
        // One that changed the upper bits only: ldr w8, [x1]; sub w0, w8, #16, lsl #12
        assert_eq!(width(of(0x5140_4100, 0x1_0005, 5), 0, 5), Some(8));
        // and w0, w0, #~1 of the first of two u16
        assert_eq!([0, 3].map(|m| width(packed(7, m).then(0x121f_7800, &[(0, m << 16 | 6)]), 0, 6)), [Some(2); 2]);
        // lsl w8, w0, #8; sub w0, w8, w0, lsl #1, of ldr w0, [x1]: the zeros below a part of the same number are the code's
        let times = Seq::new(&[(1, 0x9000)]).then(0xb940_0020, &[(0, 1)]).then(0x5318_5c08, &[(8, 256)]).then(0x4b00_0500, &[(0, 254)]);
        assert_eq!(width(times, 0, 254), Some(8));
    }

    /// The place that `s` held the number `n` in and the bytes that are traced on, by its digit at `place`, whose character is in w0.
    fn traced_on(s: Seq, place: u32, n: i64) -> Option<(usize, Live)> {
        let w = s.end();
        let t = trace_back(&w, w.len() - 1, &[Live { reg: X(0), lo: 0, hi: 1 }]);
        held(&w, &t, &num(n), place, Of::Character)?.seed(&w, &num(n))
    }

    #[test]
    fn a_number_is_all_that_a_formatter_compared_with_two_powers_of_ten_before_it_took_a_digit() {
        // ldr w8, [x1]; ldr w9, [x1, #4]; orr x0, x8, x9, lsl #32: a number of 64 bits, put together of two, or two numbers in one register
        let two = |n: u64| Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, n)]).then(0xb940_0429, &[(9, 0)]).then(0xaa09_8100, &[(0, n)]);
        // and w12, w0, #0xf; orr w0, w12, #0x30
        let digit = |s: Seq, n: u64| s.then(0x1200_0c0c, &[(12, n)]).then(0x321c_0580, &[(0, 0x30 | n)]);
        let from = |s: Seq| traced_on(digit(s, 5), 0, 5).map(|(at, live)| (at, live.hi));
        assert_eq!(from(two(5)), Some((1, 4)), "nothing says that it is one, and its lower half was loaded by itself");
        // cmp x0, #999; b.hi, which is the first question of two.
        let first = |n: u64| two(n).then(0xf10f_9c1f, &[]).then(0x5400_0048, &[]);
        // One question can be about both numbers, as one of a compiler's for `m == 0 && n < 10` is.
        assert_eq!(from(first(5)), Some((1, 4)));
        // cmp x0, #9 and cmp w0, #9, then b.ls, b.hi, b.lo, b.hs, b.lt, b.gt, or cset w3, hi
        for used in [0x5400_0049u32, 0x5400_0048, 0x5400_0043, 0x5400_0042, 0x5400_004b, 0x5400_004c, 0x1a9f_97e3] {
            let set: &[(u8, u64)] = if used == 0x1a9f_97e3 { &[(3, 0)] } else { &[] };
            let asked = |s: Seq, cmp: u32| from(s.then(cmp, &[]).then(used, set));
            assert_eq!([0xf100_241fu32, 0x7100_241f].map(|cmp| (asked(first(5), cmp), asked(two(5), cmp))), [(Some((3, 8)), Some((1, 4))), (Some((1, 4)), Some((1, 4)))], "{used:08x}");
        }
        // mov x9, #9; cmp x0, x9; b.hi
        assert_eq!(from(first(5).then(0xd280_0129, &[(9, 9)]).then(0xeb09_001f, &[]).then(0x5400_0048, &[])), Some((3, 8)));
        // It counts digits with two different powers of ten: not with cmp x0, #1000, which is the same one, nor with #7 or #0x2ff
        for other in [0xf10f_a01fu32, 0xf100_1c1f, 0xf10b_fc1f] { assert_eq!(from(first(5).then(other, &[]).then(0x5400_0048, &[])), Some((1, 4)), "{other:08x}"); }
        // mov x9, #-1; cmp x0, x9; b.hi
        assert_eq!(from(first(5).then(0x9280_0009, &[(9, u64::MAX)]).then(0xeb09_001f, &[]).then(0x5400_0048, &[])), Some((1, 4)));
        // A comparison for equality is of all that lies in the register: cmp x0, #4 with b.eq, b.ne, cset w3, eq; and cbz x0; tst x0, x0 with b.eq
        for equal in [&[(0xf100_101fu32, 0u64), (0x5400_0040, 0)][..], &[(0xf100_101f, 0), (0x5400_0041, 0)], &[(0xf100_101f, 0), (0x1a9f_17e3, 1)], &[(0xb400_0040, 0)], &[(0xea00_001f, 0), (0x5400_0040, 0)],
            // cmp x0, #10; b.eq, which is with a power of ten
            &[(0xf100_281f, 0), (0x5400_0040, 0)]] {
            let s = equal.iter().fold(first(5), |s, &(word, sets)| s.then(word, if sets == 1 { &[(3, 0)] } else { &[] }));
            assert_eq!(from(s), Some((1, 4)), "{equal:x?}");
        }
        // One of another number is none of this one's, though it is as high: ldr w10, [x1, #8]; cmp x10, #9; b.hi
        assert_eq!(from(first(5).then(0xb940_082a, &[(10, 5)]).then(0xf100_255f, &[]).then(0x5400_0048, &[])), Some((1, 4)));
        // What the formatter takes of it afterwards says nothing: cmp x0, #9; b.hi; and w0, w0, #0xff, or #0xffff as it does to divide by 100, or mov w0, w0
        for cut in [0x1200_1c00u32, 0x1200_3c00, 0x2a00_03e0] { assert_eq!(from(first(5).then(0xf100_241f, &[]).then(0x5400_0048, &[]).then(cut, &[(0, 5)])), Some((3, 8)), "{cut:08x}"); }
        // What was taken of it before does, and then one is enough: and w0, w0, #0xffff; cmp x0, #9; b.hi
        assert_eq!(from(two(5).then(0x1200_3c00, &[(0, 5)]).then(0xf100_241f, &[]).then(0x5400_0048, &[])), Some((1, 2)));
        for m in [0u64, 3] {
            // The formatter of a u16 compares what it masked, and takes the digit of what it was given: and w10, w0, #0xffff; mov x8, x0; cmp w10, #10; b.lo; and w12, w8, #0xf
            let up = m << 16;
            let s = packed(5, m).then(0x1200_3c0a, &[(10, 5)]).then(0xaa00_03e8, &[(8, up | 5)]).then(0x7100_295f, &[]).then(0x5400_0043, &[]);
            assert_eq!(traced_on(s.then(0x1200_0d0c, &[(12, 5)]).then(0x321c_0580, &[(0, 0x35)]), 0, 5), Some((2, Live { reg: X(8), lo: 0, hi: 2 })), "beside {m}");
        }
        // Below 1000 the division of it reads 16 bits: cmp x0, #999; b.hi; cmp x0, #9; b.ls; ubfx w11, w0, #2, #14; mov w10, #5243; mul w11, w11, w10; lsr w11, w11, #17; mov w10, #100;
        // msub w12, w11, w10, w0; mov w10, #10; udiv w13, w12, w10; msub w12, w13, w10, w12; orr w0, w12, #0x30
        let hundred = first(300).then(0xf100_241f, &[]).then(0x5400_0049, &[]).then(0x5302_3c0b, &[(11, 75)]).then(0x5282_8f6a, &[(10, 5243)]).then(0x1b0a_7d6b, &[(11, 393_225)]).then(0x5311_7d6b, &[(11, 3)])
            .then(mov(10, 100), &[(10, 100)]).then(0x1b0a_816c, &[(12, 0)]).then(mov(10, 10), &[(10, 10)]).then(0x1aca_098d, &[(13, 0)]).then(0x1b0a_b1ac, &[(12, 0)]).then(0x321c_0580, &[(0, 0x30)]);
        assert_eq!(traced_on(hundred, 0, 300), Some((3, Live { reg: X(0), lo: 0, hi: 8 })));
        // Of four digits it asks once before it takes the first two, and divides by 10000 in 32 bits: so many are the number's, though one sum made what lies above
        // them too. ldr x8, [x1]; add x0, x8, #2; cmp w0, #1000; b.lo; mov w12, #0x1759; movk w12, #0xd1b7, lsl #16; mov w13, #10000; umull x10, w0, w12;
        // lsr x10, x10, #45; msub w4, w10, w13, w0; then the division of w4 by 100 as above
        for m in [0u64, 5] {
            let up = m << 32;
            let four = Seq::new(&[(1, 0x9000)]).then(0xf940_0028, &[(8, up | 6103)]).then(0x9100_0900, &[(0, up | 6105)]).then(0x710f_a01f, &[]).then(0x5400_0043, &[])
                .then(0x5282_eb2c, &[(12, 0x1759)]).then(0x72ba_36ec, &[(12, 0xd1b7_1759)]).then(mov(13, 10_000), &[(13, 10_000)]).then(0x9bac_7c0a, &[(10, 6105 * 0xd1b7_1759)]).then(0xd36d_fd4a, &[(10, 0)])
                .then(0x1b0d_8144, &[(4, 6105)]).then(0x5302_3c8b, &[(11, 1526)]).then(0x5282_8f6a, &[(10, 5243)]).then(0x1b0a_7d6b, &[(11, 1526 * 5243)]).then(0x5311_7d6b, &[(11, 61)])
                .then(mov(10, 100), &[(10, 100)]).then(0x1b0a_916c, &[(12, 5)]).then(mov(10, 10), &[(10, 10)]).then(0x1aca_098d, &[(13, 0)]).then(0x1b0a_b1ac, &[(12, 5)]).then(0x321c_0580, &[(0, 0x35)]);
            assert_eq!(traced_on(four, 0, 6105), Some((2, Live { reg: X(0), lo: 0, hi: 4 })), "below {m}");
        }
    }

    #[test]
    fn a_mask_of_a_formatter_cuts_a_neighbour_off_and_one_of_the_program_a_number() {
        // and w12, w0, #0xf; orr w0, w12, #0x30
        let digit = |s: Seq, n: u64| held_text(s.then(0x1200_0c0c, &[(12, n)]).then(0x321c_0580, &[(0, 0x30 | n)]), 0, n as i64);
        for m in [0u64, 3] {
            // add w0, w0, #1 of the first of two u16
            let sum = packed(5, m).then(0x1100_0400, &[(0, m << 16 | 6)]);
            assert_eq!(digit(sum.clone(), 6), Some(Held::Step(6)), "beside {m}");
            assert_eq!(digit(sum.then(0x1200_3c00, &[(0, 6)]), 6), Some(Held::Step(6)), "and w0, w0, #0xffff, beside {m}");
        }
        // ldr w8, [x1]; add w0, w8, #1; and w0, w0, #0xff of 262 and of 6
        for (whole, at) in [(262u64, 2), (6, 1)] {
            let s = Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, whole - 1)]).then(0x1100_0500, &[(0, whole)]).then(0x1200_1c00, &[(0, 6)]);
            assert_eq!(digit(s, 6), Some(Held::Step(at)), "{whole}");
        }
    }

    #[test]
    fn a_number_is_all_that_the_division_of_it_read() {
        let x = |reg, at, hi| Some((at, Live { reg: X(reg), lo: 0, hi }));
        // mov w10, #10; udiv w11, w8, w10; msub w12, w11, w10, w8; orr w0, w12, #0x30: the last digit of w8
        let last = |s: Seq, n: u64| s.then(mov(10, 10), &[(10, 10)]).then(0x1aca_090b, &[(11, n / 10)]).then(0x1b0a_a16c, &[(12, n % 10)]).then(0x321c_0580, &[(0, 0x30 + n % 10)]);
        for m in [0u64, 3] {
            // add w8, w0, #1; and w8, w8, #0xffff, of the first of two u16: no more than the number
            let s = packed(41, m).then(0x1100_0408, &[(8, m << 16 | 42)]).then(0x1200_3d08, &[(8, 42)]);
            assert_eq!(traced_on(last(s, 42), 0, 42), x(8, 7, 2), "beside {m}");
        }
        // ldrb w8, [x1]; ldrb w9, [x1, #1]; orr w8, w9, w8, lsl #8, and two more: 300 of the bytes 0, 0, 1, 44, and no fewer than the number
        let bytes = [(0x3940_0028u32, 8u8, 0u64), (0x3940_0429, 9, 0), (0x2a08_2128, 8, 0), (0x3940_0829, 9, 1), (0x2a08_2128, 8, 1), (0x3940_0c29, 9, 44), (0x2a08_2128, 8, 300)];
        let s = bytes.iter().fold(Seq::new(&[(1, 0x9000)]), |s, &(word, reg, v)| s.then(word, &[(reg, v)]));
        assert_eq!(traced_on(last(s, 300), 0, 300), x(8, 7, 4));
        // ldr w8, [x1]; ldr w9, [x1, #4]; orr x8, x8, x9, lsl #32; mov w10, #10000; udiv x11, x8, x10; msub w8, w11, w10, w8: the formatter divides 64 bits and takes away in 32
        let halves = Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, 1057)]).then(0xb940_0429, &[(9, 0)]).then(0xaa09_8108, &[(8, 1057)]);
        let four = halves.then(mov(10, 10000), &[(10, 10000)]).then(0x9aca_090b, &[(11, 0)]).then(0x1b0a_a168, &[(8, 1057)]);
        assert_eq!(traced_on(last(four, 1057), 0, 1057), x(8, 3, 8));
    }

    #[test]
    fn a_number_that_was_copied_with_what_lies_beside_it_is_where_that_was_read() {
        // ldr x0, [x1]; str x0, [x2]; ldrh w8, [x2]; and w12, w8, #0xf; orr w0, w12, #0x30: a struct of four u16
        for beside in [0u64, 4 << 32, 3 << 16] {
            let s = Seq::new(&[(1, 0x9000), (2, 0xa000)]).then(0xf940_0020, &[(0, beside | 5)]).then(0xf900_0040, &[]).then(0x7940_0048, &[(8, 5)]);
            assert_eq!(held_text(s.then(0x1200_0d0c, &[(12, 5)]).then(0x321c_0580, &[(0, 0x35)]), 0, 5), read(0x9000, 2, 0), "{beside:#x}");
        }
    }

    #[test]
    fn the_upper_of_two_numbers_is_not_said_to_be_the_lower() {
        // ldr w8, [x1]; add w8, w8, #1; ldr w9, [x1, #4]; orr x0, x8, x9, lsl #32; str x0, [x2]; ldr w8, [x2, #4]; and w12, w8, #0xf; orr w0, w12, #0x30
        for (n, m) in [(0u64, 0u64), (7, 7), (3, 7)] {
            let s = Seq::new(&[(1, 0x9000), (2, 0xa000)]).then(0xb940_0028, &[(8, n.wrapping_sub(1) & 0xffff_ffff)]).then(0x1100_0508, &[(8, n)]).then(0xb940_0429, &[(9, m)]);
            let s = s.then(0xaa09_8100, &[(0, m << 32 | n)]).then(0xf900_0040, &[]).then(0xb940_0448, &[(8, m)]).then(0x1200_0d0c, &[(12, m)]).then(0x321c_0580, &[(0, 0x30 + m)]);
            assert_eq!(held_text(s, 0, m as i64), None, "{m} above {n}");
        }
    }

    #[test]
    fn a_zero_made_of_more_than_was_read_does_not_say_that_the_number_was_handed_on() {
        let word = |n: u64, upper: u64| upper << 32 | n;
        // ldr x8, [x1]; add x8, x8, #1; lsr x9, x8, #32; sdiv w10, w8, w9; msub w10, w10, w9, w8; sub w8, w8, w10: n - n % m, both in x8
        let rest = [(0xf940_0028, &[(1u8, 0x9000u64)][..]), (0x9100_0508, &[(8, word(11, 4))]), (0xd360_fd09, &[(8, word(12, 4))]), (0x1ac9_0d0a, &[(9, 4)]), (0x1b09_a14a, &[(10, 3)]), (0x4b0a_0108, &[(10, 0)]), (NOP, &[(8, 12)])];
        assert_eq!(maker_of(&rest, 32), Some(5), "the remainder is of two numbers");
        // ..; udiv w10, w9, w8; mul w8, w8, w10: n * (m / n)
        let times = [(0xf940_0028, &[(1u8, 0x9000u64)][..]), (0x9100_0508, &[(8, word(11, 13))]), (0xd360_fd09, &[(8, word(12, 13))]), (0x1ac8_092a, &[(9, 13)]), (0x1b0a_7d08, &[(10, 1)]), (NOP, &[(8, 12)])];
        assert_eq!(maker_of(&times, 32), Some(4), "and so is the quotient");
        // ldr x8, [x1]; add x8, x8, #1; ldr x9, [x2]; udiv x9, x8, x9; add w8, w8, w9: n + n / d, whose upper half is 0, or another number that is
        let over = [(0xf940_0028, &[(1u8, 0x9000u64), (2, 0xa000)][..]), (0x9100_0508, &[(8, 11)]), (0xd2a0_0c89, &[(8, 12)]), (0x9ac9_0909, &[(9, 100 << 16)]), (0x0b09_0108, &[(9, 0)]), (NOP, &[(8, 12)])];
        assert_eq!(maker_of(&over, 32), None, "which cannot be told");
        // ldr w8, [x1]; add w8, w8, #1; ..: the zeros are the code's
        let word = [(0xb940_0028, &[(1u8, 0x9000u64), (2, 0xa000)][..]), (0x1100_0508, &[(8, 11)]), (0xd2a0_0c89, &[(8, 12)]), (0x9ac9_0909, &[(9, 100 << 16)]), (0x0b09_0108, &[(9, 0)]), (NOP, &[(8, 12)])];
        assert_eq!(maker_of(&word, 32), Some(1));
    }

    #[test]
    fn a_number_further_back_than_the_bound_on_looks_is_not_known() {
        // The digit 7, passed on `k` times before its character is made: add w8, w8, #0. Copies are no levels, and each is a few looks.
        let copies = |k: usize| {
            let mut s = Seq::new(&[(1, 0x9000)]).then(0xb940_0028, &[(8, 7)]);
            for _ in 0..k { s = s.then(0x1100_0108, &[(8, 7)]); }
            held_text(s.then(0x321c_0500, &[(0, 0x37)]), 0, 7)
        };
        assert_eq!([0, 1000].map(copies), [read(0x9000, 4, 0); 2]);
        assert_eq!(copies(HELD_LOOKS + 1), None);
    }

    #[test]
    fn a_select_between_two_constants_hands_on_the_one_it_takes() {
        // movz w8, #503; movz w9, #200; csel x8, x9, x8, ne and eq; nop, with the flags clear
        let taken = |select: u32| constants_of(&[(0x5280_3ee8, &[]), (0x5280_1909, &[(8, 503)]), (select, &[(9, 200)]), (0xd503_201f, &[])], X(8), 8);
        let constant = |at, value| vec![Constant { at, value, size: 4, float: false, place: 0, of: None }];
        assert_eq!((taken(0x9a88_1128), taken(0x9a88_0128)), (constant(1, 200), constant(0, 503)));
    }

    /// `trace_back`'s constants of all 8 bytes of register `reg` after the whole window.
    fn values_of(spec: &[(u32, &[(u8, u64)])], reg: Reg) -> (Vec<(usize, u64)>, End) {
        let w = win(spec);
        let t = trace_back(&w, w.len() - 1, &[Live { reg, lo: 0, hi: 8 }]);
        (constants(&w, &t).iter().map(|c| (c.at, c.value)).collect(), t.end)
    }

    #[test]
    fn the_zero_register_is_a_constant_of_the_step_that_stored_it() {
        // str xzr, [x1]; ldr x0, [x1]; nop: the 0 is the store's, and not that of the step that reads it
        assert_eq!(values_of(&[(0xf900_003f, &[(1, 0x9000)]), (0xf940_0020, &[]), (0xd503_201f, &[(0, 0)])], X(0)), (vec![(0, 0)], End::Done));
        // str wzr, [x1]; ldr w0, [x1]; nop: as wide as the store
        let w = win(&[(0xb900_003f, &[(1, 0x9000)]), (0xb940_0020, &[]), (0xd503_201f, &[])]);
        assert_eq!(constants(&w, &trace_back(&w, 2, &[Live { reg: X(0), lo: 0, hi: 4 }])), vec![Constant { at: 0, value: 0, size: 4, float: false, place: 0, of: None }]);
        // str xzr, [x1]; ldr x0, [x1]; add x0, x0, #5; nop: what was added to the 0 is in the code of the add, and the 0 is what it was added to
        assert_eq!(values_of(&[(0xf900_003f, &[(1, 0x9000)]), (0xf940_0020, &[]), (0x9100_1400, &[(0, 0)]), (0xd503_201f, &[(0, 5)])], X(0)), (vec![(0, 0)], End::Done));
        // str xzr, [x1]; mov w9, #7; str w9, [x1]; ldr x0, [x1]; nop: a 7 in a zeroed word is 7, and the zeros above it are no second constant
        let word = [(0xf900_003f, &[(1u8, 0x9000u64)][..]), (0x5280_00e9, &[]), (0xb900_0029, &[(9, 7)]), (0xf940_0020, &[]), (0xd503_201f, &[(0, 7)])];
        assert_eq!(values_of(&word, X(0)), (vec![(1, 7)], End::Done));
    }

    #[test]
    fn a_zero_above_a_narrower_copy_is_the_step_that_put_it_there() {
        // The value is loaded, ldr x9, [x2] or ldr q1, [x2], and copied by the word, or the word loads it; and the bytes of the 0th register that are followed
        let (x9, q1) = (0xf940_0049u32, 0x3dc0_0041u32);
        for (first, word, reg, lo, hi, clears, size, asm) in [
            (None, 0xb940_0040u32, X(0), 4u64, 8u64, true, None, "ldr w0, [x2]"), (None, 0xb940_0040, X(0), 0, 4, false, Some(4u64), "ldr w0, [x2]"), (None, 0xb940_0040, X(0), 0, 8, true, Some(4), "ldr w0, [x2]"),
            (None, 0xb980_0040, X(0), 4, 8, false, Some(1), "ldrsw x0, [x2], whose upper half is the sign, the last bit"), (None, 0x39c0_0040, X(0), 4, 8, true, None, "ldrsb w0, [x2]"),
            (None, 0x39c0_0040, X(0), 1, 4, false, Some(1), "ldrsb w0, [x2], below the 4 bytes that the sign fills"), (None, 0xfd40_0040, Reg::V(0), 8, 16, true, None, "ldr d0, [x2]"),
            (Some(x9), 0x2a09_03e0, X(0), 4, 8, true, None, "mov w0, w9"), (Some(x9), 0x2a09_03e0, X(0), 3, 5, true, Some(1), "mov w0, w9"), (Some(x9), 0x2a09_03e0, X(0), 0, 4, false, Some(4), "mov w0, w9"),
            (Some(x9), 0xaa09_03e0, X(0), 4, 8, false, Some(4), "mov x0, x9"), (Some(q1), 0x1e20_4020, Reg::V(0), 4, 8, true, None, "fmov s0, s1"),
            (Some(q1), 0x0ea1_1c20, Reg::V(0), 8, 16, true, None, "mov v0.8b, v1.8b"), (Some(q1), 0x1e26_0020, X(0), 4, 8, true, None, "fmov w0, s1"), (Some(x9), 0x1e27_0120, Reg::V(0), 4, 8, true, None, "fmov s0, w9"),
            (Some(q1), 0x5e14_0420, Reg::V(0), 4, 8, true, None, "mov s0, v1.s[2]"), (Some(q1), 0x0e04_3c20, X(0), 4, 8, true, None, "umov w0, v1.s[0]"),
            (Some(q1), 0x0e06_2c20, X(0), 4, 8, true, None, "smov w0, v1.h[1]"), (Some(q1), 0x4e06_2c20, X(0), 4, 8, false, Some(1), "smov x0, v1.h[1], whose upper bytes are the sign, the last bit"),
            (Some(x9), 0x0e04_0d20, Reg::V(0), 8, 16, true, None, "dup v0.2s, w9"), (Some(x9), 0x4e04_0d20, Reg::V(0), 8, 16, false, Some(4), "dup v0.4s, w9"),
            (Some(x9), 0x4e0c_1d20, Reg::V(0), 4, 8, false, Some(4), "mov v0.s[1], w9"),
        ] {
            let words: Vec<(u32, &[(u8, u64)])> = first.into_iter().chain([word, NOP]).map(|w| (w, &[(2u8, 0x9000u64)][..])).collect();
            let at = words.len() - 2;
            let t = trace_back(&win(&words), at + 1, &[Live { reg, lo, hi }]);
            assert_eq!((t.cleared, t.end), (if clears { vec![at] } else { vec![] }, End::Done), "{asm}: {lo}..{hi}");
            assert_eq!(t.inputs.first().map(|i| i.size), size, "{asm}: {lo}..{hi}, what was read");
        }
    }

    #[test]
    fn a_float_zero_is_the_zero_registers_and_not_the_stack_pointers() {
        // fmov d0, xzr; str d0, [x1]; nop
        let w = win(&[(0x9e67_03e0, &[(1, 0x9000)]), (0xfd00_0020, &[]), (0xd503_201f, &[])]);
        let t = trace_back(&w, 1, &[Live { reg: Reg::V(0), lo: 0, hi: 8 }]);
        assert_eq!((&t.others, &t.end), (&vec![], &End::Done));
        assert_eq!(constants(&w, &t), vec![Constant { at: 0, value: 0, size: 8, float: true, place: 0, of: None }]);
        // add x0, sp, #0; nop: the stack pointer still is
        let w = win(&[(0x9100_03e0, &[]), (0xd503_201f, &[(0, SP)])]);
        assert_eq!(trace_back(&w, 1, &[live(0)]).others, vec![0]);
    }

    #[test]
    fn what_makes_a_constant_and_what_does_not() {
        let nop = (0xd503_201f, &[][..]);
        type Spec<'a> = Vec<(u32, &'a [(u8, u64)])>;
        let yes: [(&str, usize, Spec); 17] = [
            ("mov w8, #201", 0, vec![(0x5280_1928, &[]), (0xd503_201f, &[(8, 201)])]),
            ("movn w8, #0", 0, vec![(0x1280_0008, &[]), (0xd503_201f, &[(8, 0xffff_ffff)])]),
            ("orr w8, wzr, #0xff", 0, vec![(0x3200_1fe8, &[]), (0xd503_201f, &[(8, 0xff)])]),
            ("mov w8, wzr", 0, vec![(0x2a1f_03e8, &[]), nop]),
            ("mov w8, #2; movk w8, #1, lsl #16", 1, vec![(0x5280_0048, &[]), (0x72a0_0028, &[(8, 2)]), (0xd503_201f, &[(8, 0x1_0002)])]),
            ("movk whose movz is before the window", 0, vec![(0x72a0_0028, &[(8, 2)]), (0xd503_201f, &[(8, 0x1_0002)])]),
            ("adrp x8, page", 0, vec![(0x9000_0008, &[]), (0xd503_201f, &[(8, 0x4000)])]),
            ("adr x8, label", 0, vec![(0x1000_0048, &[]), (0xd503_201f, &[(8, 0x4008)])]),
            ("adrp x8, page; add x8, x8, #0xf50", 1, vec![(0x9000_0008, &[]), (0x913d_4108, &[(8, 0x4000)]), (0xd503_201f, &[(8, 0x4f50)])]),
            ("fmov d0, #7.0", 0, vec![(0x1e63_9000, &[]), nop]),
            ("movi v0.2d, #0", 0, vec![(0x6f00_e400, &[]), nop]),
            ("fmov d0, xzr", 0, vec![(0x9e67_03e0, &[]), nop]),
            ("str xzr, [x1]", 0, vec![(0xf900_003f, &[(1, 0x9000)]), nop]),
            ("ldr x8, literal", 0, vec![(0x5800_0048, &[]), (0xd503_201f, &[(8, 7)])]),
            ("ldr d0, literal", 0, vec![(0x5c00_0040, &[]), nop]),
            ("csel w8, wzr, w9, eq with Z set", 0, vec![(0x1a89_03e8, &[(9, 5)]), (0xd503_201f, &[(8, 0)])]),
            ("strh wzr, [x1]", 0, vec![(0x7900_003f, &[(1, 0x9000)]), nop]),
        ];
        for (name, at, spec) in yes {
            let mut w = win(&spec);
            w[at].nzcv = 0b0100;
            assert!(makes_constant(&w, at), "{name}");
        }
        let no: [(&str, usize, Spec); 10] = [
            ("add w8, w8, #1", 0, vec![(0x1100_0508, &[(8, 200)]), (0xd503_201f, &[(8, 201)])]),
            ("ldr x9, [x1]; add x8, x9, #8: a field of what a pointer in memory leads to", 1, vec![(0xf940_0029, &[(1, 0x9000)]), (0x9100_2128, &[(9, 0xa000)]), (0xd503_201f, &[(8, 0xa008)])]),
            ("add x8, sp, #16", 0, vec![(0x9100_43e8, &[]), (0xd503_201f, &[(8, SP + 16)])]),
            ("add x8, sp, #0", 0, vec![(0x9100_03e8, &[]), (0xd503_201f, &[(8, SP)])]),
            ("mov w9, #3; mul w8, w9, w9", 1, vec![(0x5280_0069, &[]), (0x1b09_7d28, &[(9, 3)]), (0xd503_201f, &[(8, 9)])]),
            ("cset w8, eq", 0, vec![(0x1a9f_17e8, &[]), (0xd503_201f, &[(8, 1)])]),
            ("ldr w8, [x1]; movk w8, #1, lsl #16: into a value", 1, vec![(0xb940_0028, &[(1, 0x9000)]), (0x72a0_0028, &[(8, 2)]), (0xd503_201f, &[(8, 0x1_0002)])]),
            ("fadd d0, d1, d2", 0, vec![(0x1e62_2820, &[]), nop]),
            ("str x8, [x1]", 0, vec![(0xf900_0028, &[(1, 0x9000)]), nop]),
            ("csel w8, w9, wzr, eq with Z set", 0, vec![(0x1a9f_0128, &[(9, 5)]), (0xd503_201f, &[(8, 5)])]),
        ];
        for (name, at, spec) in no {
            let mut w = win(&spec);
            w[at].nzcv = 0b0100;
            assert!(!makes_constant(&w, at), "{name}");
        }
        assert!(!makes_constant(&win(&[(0x5280_1928, &[])]), 9), "no such step");
    }

    #[test]
    fn an_address_and_a_vector_literal_compute_nothing() {
        // adrp x8, page; add x8, x8, #0xf50; nop: the trace of the address has the add in its trail, and it computed nothing
        let w = win(&[(0x9000_0008, &[]), (0x913d_4108, &[(8, 0x4000)]), (0xd503_201f, &[(8, 0x4f50)])]);
        let t = trace_back(&w, 2, &[live(8)]);
        assert_eq!((&t.trail, arithmetic(&w, &t)), (&vec![1], vec![]));
        assert_eq!(literal(&w, &t), None, "an address is no literal");
        // movi v0.2d, #0; nop
        let w = win(&[(0x6f00_e400, &[]), (0xd503_201f, &[])]);
        let t = trace_back(&w, 1, &[Live { reg: Reg::V(0), lo: 4, hi: 8 }]);
        assert_eq!((arithmetic(&w, &t), literal(&w, &t)), (vec![], Some(0)));
        // movi v0.2d, #0; umov x8, v0.d[0] is not followed, so nothing is said; fmov x8, d0; add x8, x8, #1: something was computed
        let w = win(&[(0x6f00_e400, &[]), (0x9e66_0008, &[]), (0x9100_0508, &[(8, 0)]), (0xd503_201f, &[(8, 1)])]);
        let t = trace_back(&w, 3, &[live(8)]);
        assert_eq!((arithmetic(&w, &t), literal(&w, &t)), (vec![2], None));
        // movi v0.2d, #0; str xzr, [x1]; str s0, [x1]; ldr x0, [x1]; nop: a literal and the zeros above it; and without the first store, memory above it
        let halves = |from: usize| {
            let w = win(&[&[(0x6f00_e400, &[(1u8, 0x9000u64)][..])], &[(0xf900_003f, &[][..])][from..], &[(0xbd00_0020, &[]), (0xf940_0020, &[]), (0xd503_201f, &[])]].concat());
            let t = trace_back(&w, w.len() - 1, &[live(0)]);
            (t.zeros.len(), t.inputs.len(), literal(&w, &t))
        };
        assert_eq!((halves(0), halves(1)), ((1, 0, None), (0, 1, None)), "the literal is not all of the value");
    }

    #[test]
    fn what_compares_or_selects_and_what_does_not() {
        for (word, name) in [
            (0x6b09_011fu32, "cmp w8, w9"), (0xf100_111f, "cmp x8, #4"), (0xeb29_411f, "cmp x8, w9, uxtw"), (0x3100_051f, "cmn w8, #1"), (0xab09_011f, "cmn x8, x9"),
            (0x7200_011f, "tst w8, #1"), (0xea09_011f, "tst x8, x9"), (0x7a49_8102, "ccmp w8, w9, #2, hi"), (0xba44_0904, "ccmn x8, #4, #4, eq"),
            (0x1a89_0108, "csel w8, w8, w9, eq"), (0x1a8a_2568, "csinc w8, w11, w10, hs"), (0xda89_1108, "csinv x8, x8, x9, ne"), (0x5a89_4508, "csneg w8, w8, w9, mi"),
            (0x1a9f_97e8, "cset w8, hi"), (0x5a9f_03e8, "csetm w8, ne"), (0x1a88_1508, "cinc w8, w8, eq"),
            (0x1e61_2000, "fcmp d0, d1"), (0x1e20_2008, "fcmp s0, #0.0"), (0x1e61_2010, "fcmpe d0, d1"), (0x1e61_0400, "fccmp d0, d1, #0, eq"), (0x1e61_0c00, "fcsel d0, d0, d1, eq"),
        ] { assert!(is_comparison(word), "{name}"); }
        for (word, name) in [
            (0x6b09_0108u32, "subs w8, w8, w9: a difference too"), (0x4b09_0108, "sub w8, w8, w9"), (0x1100_0508, "add w8, w8, #1"), (0xf100_0508, "subs x8, x8, #1"),
            (0x7200_0108, "ands w8, w8, #1"), (0x1200_0108, "and w8, w8, #1"), (0x1b09_7d08, "mul w8, w8, w9"), (0x1ac9_0908, "udiv w8, w8, w9"), (0x1ac9_2108, "lsl w8, w8, w9"),
            (0x9100_43ff, "add sp, sp, #16"), (0x2a09_0108, "orr w8, w8, w9"), (0xb900_0028, "str w8, [x1]"), (0x1e61_2800, "fadd d0, d0, d1"), (0x1e61_0800, "fmul d0, d0, d1"),
            (0x5280_1928, "mov w8, #201"), (0x1a09_0108, "adc w8, w8, w9"),
        ] { assert!(!is_comparison(word), "{name}"); }
    }

    /// `maker` of the low `bits` of w8, just before the last step of the window.
    fn maker_of(spec: &[(u32, &[(u8, u64)])], bits: u32) -> Option<usize> {
        let w = win(spec);
        maker(&w, &trace_back(&w, w.len() - 1, &[Live { reg: X(8), lo: 0, hi: u64::from(bits / 8) }]))
    }

    #[test]
    fn what_lies_beside_a_number_is_asked_alike_above_it_and_below_it() {
        const NOP: u32 = 0xd503_201f;
        let (low, high) = (0xffff_ffff_u64, 0xffff_ffff_0000_0000);
        // Of x8 before the last step: what its upper half is, asked of the lower, and the lower, asked of the upper.
        let both = |spec: &[(u32, &[(u8, u64)])]| { let w = win(spec); (super::beside(&w, w.len() - 1, 8, low, high), super::beside(&w, w.len() - 1, 8, high, low)) };
        let word = 6 << 32 | 201;
        // ldr x8, [x1]
        assert_eq!(both(&[(0xf940_0028, &[(1, 0x9000)]), (NOP, &[(8, word)])]), (Beside::Read, Beside::Read));
        // ldr x8, [x1]; add x8, x8, #1
        assert_eq!(both(&[(0xf940_0028, &[(1, 0x9000)]), (0x9100_0508, &[(8, word - 1)]), (NOP, &[(8, word)])]), (Beside::Same, Beside::Same));
        // ldr w8, [x1]; ldr w9, [x2]; bfi x8, x9, #32, #32
        let put = [(0xb940_0028, &[(1, 0x9000), (2, 0x9100)][..]), (0xb940_0049, &[(8, 201)]), (0xb360_7d28, &[(9, 6)]), (NOP, &[(8, word)])];
        assert_eq!(both(&put), (Beside::Another, Beside::Another));
        // ldp w8, w9, [x1]; bfi x8, x9, #32, #32: a pair of registers is two numbers
        let pair = [(0x2940_2428, &[(1, 0x9000)][..]), (0xb360_7d28, &[(8, 201), (9, 6)]), (NOP, &[(8, word)])];
        assert_eq!(both(&pair), (Beside::Another, Beside::Another));
        // ldr w9, [x1]; lsl x8, x9, #32: nothing lies below it, and all of it is the number
        let up = [(0xb940_0029, &[(1, 0x9000)][..]), (0xd360_7d28, &[(9, 6)]), (NOP, &[(8, 6 << 32)])];
        assert_eq!(both(&up).1, Beside::Another);
        // ldr x9, [x1]; and x8, x9, #0xffffffff00000000: a mask left zeros there; or lsl x8, x9, #48: the number begins at bit 48. Nothing says what they are of.
        // And lsl x8, x9, #16: they were read with the number.
        for (step, was, is, of) in [(0x9260_7d28, 6 << 32 | 201, 6 << 32, Beside::Unknown), (0xd350_3d28, 6, 6 << 48, Beside::Unknown), (0xd370_bd28, 6 << 16, 6 << 32, Beside::Read)] {
            assert_eq!(both(&[(0xf940_0029, &[(1, 0x9000)][..]), (step, &[(9, was)]), (NOP, &[(8, is)])]).1, of, "{step:08x}");
        }
        // ldr w9, [x1]; sxtw x8, w9; and mov w8, w9: the sign of a number, and the zeros above it
        let sign = [(0xb940_0029, &[(1, 0x9000)][..]), (0x9340_7d28, &[(9, 0xffff_fffb)]), (NOP, &[(8, -5i64 as u64)])];
        assert_eq!(both(&sign), (Beside::Same, Beside::Same));
        let zeros = [(0xb940_0029, &[(1, 0x9000)][..]), (0x2a09_03e8, &[(9, 5)]), (NOP, &[(8, 5)])];
        assert_eq!(both(&zeros), (Beside::Same, Beside::Same));
        // The register is as it was before the window: nothing says what is in it.
        assert_eq!(both(&[(NOP, &[(8, word)]), (NOP, &[])]), (Beside::Unknown, Beside::Unknown));
    }

    #[test]
    fn the_maker_is_the_step_that_made_the_value_and_not_one_that_was_handed_it() {
        const NOP: u32 = 0xd503_201f;
        // ldr w10, [x1]; add w9, w10, #1 (5); ldr w8, [x1, #4] (10); sub w8, w8, w9 (5): 10 - 5 was made by the sub, though the add's result is 5 too
        let ten_less_five = [(0xb940_002a, &[(1u8, 0x9000u64)][..]), (0x1100_0549, &[(10, 4)]), (0xb940_0428, &[(9, 5)]), (0x4b09_0108, &[(8, 10)]), (NOP, &[(8, 5)])];
        assert_eq!(maker_of(&ten_less_five, 32), Some(3));
        // ldr w9, [x1, #4]; ldr w8, [x1]; add w8, w8, w9; and w8, w8, #0xffff; sxtw x8, w8; add x8, x8, xzr: changes of width and a 0 of the code's hand it on
        let widened = [(0xb940_0429, &[(1, 0x9000)][..]), (0xb940_0028, &[(9, 3)]), (0x0b09_0108, &[(8, 4)]), (0x1200_3d08, &[(8, 7)]), (0x9340_7d08, &[]), (0x8b1f_0108, &[]), (NOP, &[])];
        assert_eq!(maker_of(&widened, 32), Some(2));
        // ldr w8, [x1]; sub w8, w8, #1; sxtw x8, w8: a number below zero in more bits; and one that the extension cut
        let below_zero = |left: u64| [(0xb940_0028, &[(1, 0x9000)][..]), (0x5100_0508, &[(8, 0xffff_fffa)]), (0x9340_7d08, &[(8, left)]), (NOP, &[(8, -7i64 as u64)])].map(|(w, x)| (w, x.to_vec()));
        for (left, made) in [(0xffff_fff9, 1), (0x5_ffff_fff9, 2)] {
            let w = below_zero(left);
            assert_eq!(maker_of(&w.iter().map(|(w, x)| (*w, x.as_slice())).collect::<Vec<_>>(), 64), Some(made), "{left:#x}");
        }
        // ldr x8, [x1]; add x8, x8, #1; and w8, w8, #0xff: a mask that also cuts the upper half is no such extension
        let cut = [(0xf940_0028, &[(1, 0x9000)][..]), (0x9100_0508, &[(8, 0x1_0000_0006)]), (0x1200_1d08, &[(8, 0x1_0000_0007)]), (NOP, &[(8, 7)])];
        assert_eq!((maker_of(&cut, 32), maker_of(&cut, 64)), (Some(1), Some(2)));
        // The same of a sum past 16 bits: the mask cuts the register, and the two bytes that are the value it hands on
        let wrapped = [(0xb940_0429, &[(1, 0x9000)][..]), (0xb940_0028, &[(9, 0xffff)]), (0x0b09_0108, &[(8, 8)]), (0x1200_3d08, &[(8, 0x1_0007)]), (NOP, &[(8, 7)])];
        assert_eq!((maker_of(&wrapped, 16), maker_of(&wrapped, 32)), (Some(2), Some(3)));
        // str w8, [x2]; ldr w8, [x2]: through memory
        let stored = [(0xb940_0429, &[(1, 0x9000), (2, 0xa000)][..]), (0xb940_0028, &[(9, 3)]), (0x0b09_0108, &[(8, 4)]), (0xb900_0048, &[(8, 7)]), (0xb940_0048, &[]), (0x1200_3d08, &[]), (NOP, &[])];
        assert_eq!(maker_of(&stored, 32), Some(2));
        // ldr w9, [x1, #4] (1); mul w8, w8, w9: a 1 read from memory made it as much as the other factor
        let by_one = [(0xb940_0028, &[(1, 0x9000)][..]), (0x1100_0508, &[(8, 6)]), (0xb940_0429, &[(8, 7)]), (0x1b09_7d08, &[(9, 1)]), (NOP, &[])];
        assert_eq!(maker_of(&by_one, 32), Some(3));
        // str wzr, [x1, #4]; ldr w8, [x1]; add w8, w8, #6; ldr w9, [x1, #4]; add w8, w8, w9: a 0 that the code stored hands it on. One that is data, without
        // the store, does not, and one that a register held before the window is not known to be the code's
        let by_zero = [(0xb900_043f, &[(1u8, 0x9000u64), (9, 0)][..]), (0xb940_0028, &[(1, 0x9000), (9, 0)]), (0x1100_1908, &[(8, 1)]), (0xb940_0429, &[(8, 7)]), (0x0b09_0108, &[(9, 0)]), (NOP, &[])];
        assert_eq!((maker_of(&by_zero, 32), maker_of(&by_zero[1..], 32)), (Some(2), Some(3)));
        // ldrb w10, [x1]; and w8, w10, #15; udiv w9, w8, w8; and w9, w9, w10, lsr #4; mul w8, w8, w9: a 1 that the other half of the byte had a part in
        let nibbles = [(0x3940_002a, &[(1, 0x9000)][..]), (0x1200_0d48, &[(10, 0x17)]), (0x1ac8_0909, &[(8, 7)]), (0x0a4a_1129, &[(9, 1)]), (0x1b09_7d08, &[(9, 1)]), (NOP, &[])];
        assert_eq!(maker_of(&nibbles, 32), Some(4));
        // Without that half the 1 is made of the number alone, which the product hands on.
        assert_eq!(maker_of(&[&nibbles[..3], &nibbles[4..]].concat(), 32), Some(1));
        // ldr x9, [x1]; add x8, x9, #1; lsr x10, x8, #4; add w8, w8, w10: the 0 is made of all of the sum, whose low half is what the last step
        let halved = |sum: u64, right: u32, beside: u64, last: u32| {
            maker_of(&[(0xf940_0029, &[(1, 0x9000)][..]), (0x9100_0528, &[(9, sum - 1)]), (0xd340_fd0a | right << 16, &[(8, sum)]), (last, &[(10, beside)]), (NOP, &[])], 32)
        };
        // reads: that the rest of it is 0 is not the code's doing, and it could be another number.
        assert_eq!(halved(5, 4, 0, 0x0b0a_0108), None);
        // lsr x10, x8, #32; mul w8, w8, w10: a 1 that lay above the 5 in one register is another value
        assert_eq!(halved(0x1_0000_0005, 32, 1, 0x1b0a_7d08), Some(3));
        // movi v0.2d, #0; str s0, [x1, #4]: the same, where the code stored it from a vector register. movi v0.2s, #1 is a 1, and a factor
        let from_vector = |movi: u32, last: u32, held: u64| {
            let cleared = [(movi, &[(1u8, 0x9000u64)][..]), (0xbd00_0420, &[(1, 0x9000)])];
            let after = [(0xb940_0028, &[(1u8, 0x9000u64)][..]), (0x1100_1908, &[(8, 1)]), (0xb940_0429, &[(8, 7)]), (last, &[(9, held)]), (NOP, &[])];
            maker_of(&[&cleared[..], &after].concat(), 32)
        };
        assert_eq!((from_vector(0x6f00_e400, 0x0b09_0108, 0), from_vector(0x0f00_0420, 0x1b09_7d08, 1)), (Some(3), Some(3)));
        let w = win(&[&by_zero[1..3], &by_zero[4..]].concat());
        let n = Num { neg: false, abs: 0 };
        assert_eq!(Walk { steps: &w, n: &n, looks: 0, depth: 0, done: HashMap::new(), made: HashMap::new(), neutral: HashMap::new() }.kept_by_code(2), None);
        // add w8, w8, w8, lsr #31 rounds a negative number: of 7 it hands on what it read, of -7 it made -6
        let rounded = |v: u64, to: u64| maker_of(&[(0xb940_0028, &[(1, 0x9000)][..]), (0x1100_0508, &[(8, v - 1)]), (0x0b48_7d08, &[(8, v)]), (NOP, &[(8, to)])], 32);
        assert_eq!((rounded(7, 7), rounded(0xffff_fff9, 0xffff_fffa)), (Some(1), Some(2)));
        // orr w8, w8, #0x30: a digit's character is made there, and not where the digit was
        assert_eq!(maker_of(&[(0xb940_0028, &[(1, 0x9000)][..]), (0x1100_0508, &[(8, 6)]), (0x321c_0508, &[(8, 7)]), (NOP, &[(8, 0x37)])], 8), Some(2));
        // Nothing computed it: ldr w8, [x1]
        assert_eq!(maker_of(&[(0xb940_0028, &[(1, 0x9000)][..]), (NOP, &[(8, 7)])], 32), None);
        // add w10, w10, #1 (201); lsl w8, w10, #16; lsr w8, w8, #16: two shifts that cut a register to 16 bits hand on a number that fits them. Other shifts
        // do not, though of 0 they make a 0
        let shifted = |right: u32, bits: u32, before: u64, to: u64| {
            maker_of(&[(0xb940_002a, &[(1, 0x9000)][..]), (0x1100_054a, &[(10, before.wrapping_sub(1))]), (0x5310_3d48, &[(10, before)]), (right, &[(8, before << 16 & 0xffff_ffff)]), (NOP, &[(8, to)])], bits)
        };
        assert_eq!(shifted(0x5310_7d08, 16, 201, 201), Some(1));
        assert_eq!(shifted(0x5310_7d08, 32, 201, 201), Some(1), "as a mask that cuts nothing hands it on");
        assert_eq!(shifted(0x5310_7d08, 32, 0x1_00c9, 201), Some(3), "the upper ones were cut");
        assert_eq!((shifted(0x5311_7d08, 16, 402, 201), shifted(0x5311_7d08, 16, 0, 0)), (Some(3), Some(3)), "lsr w8, w8, #17: half of it");
        // lsr w8, w8, #1 is a computation of another number
        assert_eq!(maker_of(&[(0xb940_0028, &[(1, 0x9000)][..]), (0x5301_7d08, &[(8, 14)]), (NOP, &[(8, 7)])], 32), Some(1));
        // A value in a register's upper half, or in a SIMD&FP register, is not known.
        let w = win(&ten_less_five);
        for seed in [Live { reg: X(8), lo: 4, hi: 8 }, Live { reg: Reg::V(0), lo: 0, hi: 4 }] { assert_eq!(maker(&w, &trace_back(&w, 4, &[seed])), None); }
    }

    #[test]
    fn a_table_found_through_a_pointer_or_not_found_is_no_table_of_the_codes() {
        // The 7 of 57 as `left_by` leaves it, then ldrb w0, [x6, w12, uxtw], with x6 from adrp and add; from ldr x6, [x1, #8]; and from before the window
        let digit = |from: &[(u32, u64)]| {
            let left = less_one_plus_flag(57).then(0x2a00_03e8, &[(8, 57)]).then(mov(10, 10), &[(10, 10)]).then(0x1aca_090b, &[(11, 5)]).then(0x1b0a_a16c, &[(12, 7)]);
            from.iter().fold(left, |s, &(word, x6)| s.then(word, &[(6, x6)])).then(0x386c_48c0, &[(0, 0x37)]).end()
        };
        let asked = |w: &[Step]| { let load = w.len() - 2; held(w, &trace_back(w, load, &address_seed(&w[load])), &num(57), 0, Of::Digits).map(|p| p.held) };
        assert!(asked(&digit(&[(0x9000_0006, 0x4000), (0x9100_40c6, 0x4010)])).is_some());
        assert_eq!(asked(&digit(&[(0xf940_0426, 0x4010)])), None, "a pointer in memory");
        assert_eq!(asked(&digit(&[])), None, "not known");
    }

    /// What a register held is not known by the code where an instruction that is not followed wrote it, and wrote what was there.
    #[test]
    fn a_register_is_not_known_by_the_code_past_an_instruction_that_is_not_followed() {
        // ldr w10, [x1]; mov w8, #7; the word; orr w9, w8, w10: whether the second byte is all w10's
        let end = |word: u32, reg: (u8, u64)| {
            let mov = 0x5280_00e0 | u32::from(reg.0);
            let w = win(&[(0xb940_002a, &[(1, 0x9000)]), (mov, &[(10, 0x1234)]), (word, &[reg]), (0x2a0a_0009 | u32::from(reg.0) << 5, &[]), (NOP, &[(9, 0x1237)])]);
            trace_back(&w, 4, &[Live { reg: X(9), lo: 1, hi: 2 }]).end
        };
        assert_eq!(end(NOP, (8, 7)), End::Done);
        for (word, reg, name) in [(0x1e18_f008, 8, "fcvtzs w8, s0, #4"), (0x9400_0000, 30, "bl"), (0x885f_7c28, 8, "ldxr w8, [x1]")] {
            assert_eq!(end(word, (reg, 7)), End::Unfollowed { at: 2 }, "{name}");
        }
    }

    /// `x = x * 1103515245 + 12345`, 500 times, and some bits of it: of the 1000 steps two had a register that can have been the number, and only from there `had_of` goes back.
    #[test]
    fn in_a_long_loop_few_steps_can_have_had_the_number() {
        // mov w9, #20077; movk w9, #16838, lsl #16; mov w10, #12345; ldr w8, [x1]; then mul w8, w8, w9; add w8, w8, w10 in the loop; ubfx w0, w8, #16, #15
        let (seed, mut x) = (3_000_000_017u32, 3_000_000_017u32);
        let mut words: Vec<(u32, Vec<(u8, u64)>)> = vec![(0x5289_cda9, vec![(1, 0x9000)]), (0x72a8_38c9, vec![(9, 20_077)]), (0x5286_072a, vec![(9, 1_103_515_245)]), (0xb940_0028, vec![(10, 12_345)])];
        let mut left = u64::from(seed);
        for _ in 0..500 {
            words.push((0x1b09_7d08, vec![(8, left)]));
            x = x.wrapping_mul(1_103_515_245);
            words.push((0x0b0a_0108, vec![(8, x.into())]));
            x = x.wrapping_add(12_345);
            left = x.into();
        }
        words.extend([(0x5310_7900, vec![(8, left)]), (0xd503_201f, vec![(0, left >> 16 & 0x7fff)])]);
        let words: Vec<(u32, &[(u8, u64)])> = words.iter().map(|(word, regs)| (*word, regs.as_slice())).collect();
        let w = win(&words);
        let t = trace_back(&w, w.len() - 1, &[live(0)]);
        let [input] = t.inputs[..] else { panic!("{:?}", t.inputs) };
        let some = input.cut.unwrap();
        assert_eq!((some, t.trail.len() >= 1000), (Bits { first: 0, width: 31 }, true));
        let asked = could_have(&w, &t, input.at, (seed.into(), 4), some);
        assert_eq!(asked.iter().map(|&(i, r, _)| (i, r)).collect::<Vec<_>>(), [(4, 8)], "the first product had it");
        let all = Input { cut: None, ..input };
        assert_eq!(had_of(&w, &t, &all, (seed.into(), 4), some, false), Some(HadOf { bits: Bits { first: 0, width: 32 }, uncut: true, ended: false }));
    }

    /// What a word was made of says whether it was one number, and not that the program calculated it.
    #[test]
    fn a_word_that_was_put_together_is_no_number_whoever_did_that() {
        let by = |plain: bool, words: &[(u32, &[(u8, u64)])]| {
            let w = win(&[words, &[(0xd503_201f, &[])]].concat());
            let t = trace_back(&w, w.len() - 1, &[live(0)]);
            words_in(&w, &t, &t, 4, plain).ok().map(|words| words.into_iter().map(|word| (word.load, word.addr, word.size)).collect::<Vec<_>>())
        };
        let of = |words: &[(u32, &[(u8, u64)])]| by(false, words);
        let load = |word: u32| (word, &[(1u8, 0x9000u64)][..]); // ldr w8, [x1]
        let (whole, narrow) = (load(0xb940_0028), load(0x3940_0028 /* ldrb */));
        let first = Some(vec![(0, 0x9000, 4)]);
        // add w0, w8, #1 of a word is as that was, and so it is of a byte, which only code that isn't optimised widens as a number: a short struct is loaded like that too.
        // rev w0, w8 leaves it open, and ubfx w0, w8, #12, #20 took it out.
        assert_eq!(of(&[whole, (0x1100_0500, &[(8, 300)])]), first);
        assert_eq!([false, true].map(|plain| by(plain, &[narrow, (0x1100_0500, &[(8, 44)])])), [Some(vec![(0, 0x9000, 1)]), Some(vec![])]);
        assert_eq!(of(&[whole, (0x5ac0_0900, &[(8, 300)])]), first);
        // A digit is a number in one byte too, and a byte that was counted down by 48 is not: sub w0, w8, #48
        let in_a_byte = |n: u64| { let w = win(&[narrow, (0x5100_c100, &[(8, n)]), (0xd503_201f, &[])]); let t = trace_back(&w, 2, &[Live { reg: Reg::X(0), lo: 0, hi: 1 }]); words_in(&w, &t, &t, 1, false).ok().map(|words| words.len()) };
        assert_eq!((in_a_byte(0x39), in_a_byte(0x5c)), (Some(0), Some(1)));
        assert_eq!(of(&[whole, (0x530c_7d00, &[(8, 4_096_012_588)])]), Some(vec![]));
        // asr w0, w8, #16 took a number with a sign out of it, also out of a constant of the code's: mov w8, #0x9da1; movk w8, #0x8f8f, lsl #16. lsr w0, w8, #16 can have left two members of a byte.
        let constant = [(0x5293_b428, &[][..]), (0x72b1_f1e8, &[(8, 0x9da1)][..])];
        let half = |by: u32| [constant[0], constant[1], (by, &[(8, 0x8f8f_9da1)][..])];
        assert_eq!([of(&[whole, (0x1310_7d00, &[(8, 0x8f8f_9da1)])]), of(&half(0x1310_7d00)), of(&half(0x5310_7d00))], [Some(vec![]), Some(vec![]), None]);
        // mov w8, #0x312c; movk w8, #0xf424, lsl #16; sub x0, x8, #3, lsl #12 makes a constant out of another one, which the program calculated only in code that isn't optimised. Counted up by
        // the same instruction twice it is a number: mov w0, #2; add w0, w0, #3; add w0, w0, #3 (from 0 by 1 it would be a 1 put beside a 0)
        let derived = [(0x5286_2588, &[][..]), (0x72be_8488, &[(8, 0x312c)][..]), (0xd140_0d00, &[(8, 0xf424_312c)][..])];
        assert_eq!([false, true].map(|plain| by(plain, &derived)), [None, Some(vec![])]);
        // mov w0, #9; mov w1, #2; sub w0, w0, w1 is a number of the program's in both.
        let less = [(0x5280_0120, &[][..]), (0x5280_0041, &[(0, 9)][..]), (0x4b01_0000, &[(1, 2)][..])];
        assert_eq!([false, true].map(|plain| by(plain, &less)), [Some(vec![]), Some(vec![])]);
        let counted = |again: bool| {
            let mut w = win(&[(0x5280_0040, &[]), (0x1100_0c00, &[(0, 2)]), (0x1100_0c00, &[(0, 5)]), (0xd503_201f, &[(0, 8)])]);
            if again { w[2].pc = w[1].pc; }
            let t = trace_back(&w, 3, &[live(0)]);
            words_in(&w, &t, &t, 4, false).is_ok()
        };
        assert_eq!([true, false].map(counted), [true, false]);
        // orr w8, w8, w9, lsl #8 put two bytes together, and sxth w0, w8 makes no number of the two.
        assert_eq!(of(&[narrow, (0x3940_0429, &[(1, 0x9000)]), (0x2a09_2108, &[(8, 7), (9, 0x81)]), (0x1300_3d00, &[(8, 0x8107)])]), None);
        // asr x0, x8, #16 of {i16, i16, i32} leaves two of the three, and asr x0, x8, #32 one number of 32 bits.
        let filled = |by: u32| { let w = win(&[load(0xf940_0028), (by, &[(8, 0x8000_0001_0002_0003)]), (0xd503_201f, &[])]); ends_with_its_sign(&w, &trace_back(&w, 2, &[live(0)]), 8) };
        assert_eq!([filled(0x9350_fd00), filled(0x9360_fd00)], [false, true]);
        // and w0, w8, #0xffff0fff cleared a part of a member
        assert_eq!(of(&[whole, (0x1210_6d00, &[(8, 4_096_012_588)])]), first);
        // and w0, w8, #0x3fffffff and and w0, w8, #0xfffff000 cleared all of the last member and of the first, which says nothing of the two that are left; nor does and w0, w8, #0xffffff,
        // or a sum after it: and w8, w8, #0x3fffffff; add w0, w8, #1
        for and in [0x1200_7500, 0x1214_4d00, 0x1200_5d00] { assert_eq!(of(&[whole, (and, &[(8, 4_096_012_588)])]), first, "{and:#x}"); }
        assert_eq!(of(&[whole, (0x1200_7508, &[(8, 4_096_012_588)]), (0x1100_0500, &[(8, 300)])]), first);
        // lsl w0, w8, #12 left room below it, and add w0, w8, #300 after that put a number there: (struct seg){0, n} and {300, n}
        assert_eq!(of(&[whole, (0x5314_4d00, &[(8, 1_000_003)])]), None);
        assert_eq!(of(&[whole, (0x5314_4d08, &[(8, 1_000_003)]), (0x1104_b100, &[(8, 1_000_003 << 12)])]), None);
        // lsl x8, x8, #32; lsr x0, x8, #32 moved it back, and lsr w8, w8, #12; lsl w0, w8, #12 did not
        assert_eq!(of(&[whole, (0xd360_7d08, &[(8, 45)]), (0xd360_fd00, &[(8, 45 << 32)])]), first);
        assert_eq!(of(&[whole, (0x530c_7d08, &[(8, 4_096_012_588)]), (0x5314_4d00, &[(8, 1_000_003)])]), None);
        // orr w0, w8, w8, lsl #12 of a word that is 0 is a shift all the same, and add w0, w8, w8, lsl #2 a product by five
        assert_eq!((of(&[whole, (0x2a08_3100, &[(8, 0)])]), of(&[whole, (0x0b08_0900, &[(8, 9)])])), (None, first.clone()));
        // add w0, w8, #300 of a byte that was 44 is a sum
        assert_eq!(by(true, &[narrow, (0x1104_b100, &[(8, 44)])]), Some(vec![]));
        // ldr w9, [x1, #4]; orr w0, w8, w9, lsl #12 put two together, and add w0, w8, w9 is their sum, which optimised code makes of the words
        let second = (0xb940_0429, &[(1u8, 0x9000u64), (8, 300)][..]);
        assert_eq!(of(&[whole, second, (0x2a09_3100, &[(8, 300), (9, 1_000_003)])]), None);
        let sum: [(u32, &[(u8, u64)]); 3] = [whole, second, (0x0b09_0100, &[(9, 1_000_003)])];
        assert_eq!((by(true, &sum), of(&sum).map(|words| words.len())), (Some(vec![]), Some(2)));
        // eor w0, w8, w9 of a hash and a letter mixes them, and what the two are says whether it is one number.
        assert_eq!(of(&[whole, second, (0x4a09_0100, &[(8, 2_166_136_261), (9, 0x41)])]).map(|words| words.len()), Some(2));
        // orr w0, w8, #0x1000, and a constant: mov w0, #300
        assert_eq!((of(&[whole, (0x3214_0100, &[(8, 300)])]), of(&[(0x5280_2580, &[])])), (None, None));
    }

    /// Of 300 as a member of 4096012588, which another one lies above, a product needs the lowest bits for the lowest of its own. What an instruction ended has no neighbour in it.
    #[test]
    fn what_came_along_with_a_member_is_asked_about_and_what_an_instruction_took_out_is_not() {
        let word = 300u64 | 1_000_003 << 12;
        assert_eq!(along(word, low(12), low(32), false), word & !low(12), "the member above it");
        assert_eq!((along(300, low(12), low(32), false), along(word, low(4), low(12), true), along(word, low(32), low(32), false)), (0, 0, 0), "zeros, an instruction's end, and all of it");
        // `n & !7` can have left a member below, also one of zeros; the shift by 12 of `s->len & !7` left none. And a word that nothing went on of.
        assert_eq!((along(40, low(29) << 3, low(32), false), along(word, low(17) << 15, low(20) << 12, false), along(word, 0, low(12), true)), (7, 0, 300));

        // ldr w8, [x1]; lsr w8, w8, #4, or ubfx w8, w8, #4, #12; add w0, w8, #1, of which so many bits went on
        let of = |take: u32, needed: u64| {
            let left = if take == 0x5304_7d08 { 4_096_004_800u64 >> 4 } else { 4_096_004_800 >> 4 & 0xfff };
            let w = win(&[(0xb940_0028, &[(1, 0x9000)][..]), (take, &[(8, 4_096_004_800)]), (0x1100_0500, &[(8, left)]), (0xd503_201f, &[(0, left + 1)])]);
            words_of(&w, &trace_back(&w, 3, &[live(0)]), &trace_bits(&w, 3, 0, needed), false, false).map(|words| words.iter().map(|word| (word.addr, word.size, word.needed)).collect::<Vec<_>>())
        };
        assert_eq!((of(0x5304_7d08, 0xfff), of(0x5304_7d08, low(32))), (Some(vec![(0x9000, 4, 0xfff0)]), Some(vec![])));
        assert_eq!((of(0x5304_3d08, 0xfff), of(0x5304_3d08, 0xf)), (Some(vec![]), Some(vec![])));
    }

    /// A byte that `strb` wrote is one of the program's, also where it is copied with its neighbours. Of two bytes that one store wrote that isn't known, nor of what was calculated after the load.
    #[test]
    fn a_byte_that_was_stored_alone_has_no_neighbour() {
        // strb w9, [x1, #1] of 253, or another store; the steps; ldr w8, [x1], or another load; and whether bits 8 to 15 of w8 are such a byte
        let is = |store: u32, between: &[u32], load: u32, named: u64, there: u64| {
            let x: &[(u8, u64)] = &[(9, 253), (1, 0x9000)];
            let mut words = vec![(store, x)];
            words.extend(between.iter().map(|&word| (word, x)));
            let after = [(8u8, there)];
            words.extend([(load, x), (NOP, &after[..])]);
            let w = win(&words);
            is_a_byte_of_memory(&w, w.len() - 1, 8, named)
        };
        let (strb, ldr, copy) = (0x3900_0429, 0xb940_0028, 0x0907_fd05);
        // As a copy of four has it, and alone, by ldrb w8, [x1, #1]
        assert!(is(strb, &[], ldr, 0xff00, copy) && is(strb, &[], 0x3940_0428, 0xff, 253));
        // Another byte of the four; two of them; four bits; strh w9, [x1]; str w9, [x1] after it; add w8, w8, #1 in place of the load; and another number there
        for (store, between, load, named, there) in [(strb, &[][..], ldr, 0xff, copy), (strb, &[], ldr, 0xffff, copy), (strb, &[], ldr, 0xf00, copy), (0x7900_0029, &[], ldr, 0xff00, copy),
                                                     (strb, &[0xb900_0029], ldr, 0xff00, copy), (strb, &[], 0x1100_0508, 0xff00, copy), (strb, &[], ldr, 0xff00, 0x0907_ff05)] {
            assert!(!is(store, between, load, named, there), "{store:#x} {between:x?} {load:#x} {named:#x} {there:#x}");
        }
    }

    /// A product that the program stored was wanted whole. A register that was put away is none, unless one or two bytes were read there. Nor is a part of it, a sum, or what came after it.
    #[test]
    fn a_product_went_into_memory_whole() {
        // mul w8, w8, w9 of 300 and 3, or add w8, w8, w9; and the steps after it
        let whole = |first: u32, after: &[u32]| {
            let turned = u64::from(900u32.swap_bytes());
            let x: &[(u8, u64)] = &[(8, 300), (9, 3), (1, 0x9000), (29, 0x7fc0), (31, 0x7f00)];
            let mut words = vec![(first, x), (NOP, &[(8u8, 900u64)][..])];
            words.extend(after.iter().map(|&word| (word, &[][..])));
            words.push((NOP, &[]));
            let mut w = win(&words);
            // rev w8, w8 left it turned round.
            if let Some(rev) = w.iter().position(|step| step.word == 0x5ac0_0908) { for step in &mut w[rev + 1..] { step.x[8] = turned; } }
            is_whole_product(&w, 0, 900)
        };
        let mul = 0x1b09_7d08;
        // str w8, [x1]; rev w8, w8 before it; stp w8, w9, [x1]; mov w10, w8 and str w10, [x1]
        for after in [&[0xb900_0028][..], &[0x5ac0_0908, 0xb900_0028], &[0x2900_2428], &[0x2a08_03ea, 0xb900_002a]] { assert!(whole(mul, after), "{after:x?}"); }
        // strb w8, [x1]; strh w8, [x1]; add w8, w8, #1 or ldr w8, [x1] before it; nothing; stur w8, [x29, #-4], and with ldur w0, [x29, #-4]
        for after in [&[0x3900_0028][..], &[0x7900_0028], &[0x1100_0508, 0xb900_0028], &[0xb940_0028, 0xb900_0028], &[], &[0xb81f_c3a8], &[0xb81f_c3a8, 0xb85f_c3a0]] { assert!(!whole(mul, after), "{after:x?}"); }
        // stur w8, [x29, #-4]; ldurb w0, [x29, #-1], and not after stur wzr, [x29, #-4]
        assert!(whole(mul, &[0xb81f_c3a8, 0x385f_f3a0]) && !whole(mul, &[0xb81f_c3a8, 0xb81f_c3bf, 0x385f_f3a0]) && !whole(0x0b09_0108, &[0xb900_0028]));
        // madd w8, w8, w9, w10
        assert!(!whole(0x1b09_2908, &[0xb900_0028]));
        // orr w9, wzr, #0x1010101, mov w9, #3 or ldr w9, [x1]; mul w8, w8, w9; str w8, [x1]: 42 four times, three times 42, and 42 times a 257 that isn't the code's
        let by = |made: u32, n: u64| {
            let (x, factor, left) = ([(8u8, 42u64), (1, 0x9000), (29, 0x7fc0), (31, 0x7f00)], [(9u8, n)], [(8u8, 42 * n)]);
            is_whole_product(&win(&[(made, &x[..]), (mul, &factor[..]), (0xb900_0028, &left[..]), (NOP, &[][..])]), 1, 42 * n)
        };
        assert!(!by(0x3200_c3e9, 0x0101_0101) && by(0x5280_0069, 3) && by(0xb940_0029, 257));
        // mov w9, #0x101; movk w9, #1, lsl #16; mul w8, w8, w9; str w8, [x1]: three times 42 below a 0. mov x9, #1; movk x9, #1, lsl #32; mul x8, x9, x8; str x8, [x1]: twice, the constant first
        for (steps, first, n) in [([0x5280_2029, 0x72a0_0029, mul, 0xb900_0028], 0x101, 0x1_0101u64), ([0xd280_0029, 0xf2c0_0029, 0x9b08_7d28, 0xf900_0028], 1, 0x1_0000_0001)] {
            let (x, a, b, left) = ([(8u8, 42u64), (1, 0x9000), (29, 0x7fc0), (31, 0x7f00)], [(9u8, first)], [(9u8, n)], [(8u8, 42 * n)]);
            let w = win(&[(steps[0], &x[..]), (steps[1], &a[..]), (steps[2], &b[..]), (steps[3], &left[..]), (NOP, &[][..])]);
            assert!(!is_whole_product(&w, 2, 42 * n), "{n:#x}");
        }
        // sdiv w8, w8, w9; str w8, [x1]
        let (x, left) = ([(8u8, 300u64), (9, 3), (1, 0x9000), (29, 0x7fc0), (31, 0x7f00)], [(8u8, 100u64)]);
        assert!(is_whole_product(&win(&[(0x1ac9_0d08, &x[..]), (0xb900_0028, &left[..]), (NOP, &[][..])]), 0, 100));
    }

    /// What was read through a pointer that lay in memory is the program's. An address in the frame can be that of a register put away, and of one that nothing says that isn't known.
    #[test]
    fn a_register_that_was_put_away_does_not_come_back_through_a_pointer() {
        let x: &[(u8, u64)] = &[(8, 0x7fb0), (29, 0x7fc0), (31, 0x7f00)];
        // ldur x8, [x29, #-16], sub x8, x29, #16 or nothing before it; ldr x0, [x8] or ldr x0, [sp]
        for (before, load, is) in [(0xf85f_03a8, 0xf940_0100, true), (0xd100_43a8, 0xf940_0100, false), (NOP, 0xf940_0100, false), (0xf85f_03a8, 0xf940_03e0, false), (0xf85f_03a8, NOP, false)] {
            assert_eq!(through_a_pointer(&win(&[(before, x), (load, x), (NOP, x)]), 1), is, "{before:#x} {load:#x}");
        }
        // add x0, sp, #16; bl; ldr x0, [x0] or str x8, [x0]: main's own `s`, which `fill(&mut s)` was given; also by mov x8, x0; ldr x0, [x8]. After a ret the address is the function's own.
        let (add, bl, ret) = (0x9100_43e0, 0x9400_0001, 0xd65f_03c0);
        for (words, is) in [(&[add, bl, 0xf940_0000][..], true), (&[add, bl, 0xf900_0008], true), (&[add, bl, 0xaa00_03e8, 0xf940_0100], true), (&[add, bl, ret, 0xf940_0000], false), (&[add, 0xf900_0008], false), (&[bl, add, 0xf900_0008], false)] {
            let w = win(&words.iter().chain(&[NOP]).map(|&word| (word, x)).collect::<Vec<_>>());
            assert_eq!(through_a_pointer(&w, words.len() - 1), is, "{words:x?}");
        }
    }

    /// Of a copy of four bytes the second one is where it was read. A 3 that was put above a 0 is not all of the 768 that the two make.
    #[test]
    fn a_member_is_where_it_was_read_only_if_no_more_is_named() {
        // ldr w8, [x1] of {0x05, 0xfd, 0x07, 0x09}; and ldrb w8, [x1]; lsl w8, w8, #8
        let copy = win(&[(0xb940_0028, &[(1u8, 0x9000u64)][..]), (NOP, &[(8, 0x0907_fd05)])]);
        let above = win(&[(0x3940_0028, &[(1u8, 0x9000u64)][..]), (0x5318_5d08, &[(8, 3)]), (NOP, &[(8, 768)])]);
        let asked = |w: &[Step], named: u64| {
            let at = w.len() - 1;
            let t = trace_bits(w, at, 8, named);
            as_read(w, (&t, &t), (at, 8), named).map(|word| (word.addr, word.size))
        };
        assert_eq!((asked(&copy, 0xff00), asked(&copy, 0xffff_ffff)), (Some((0x9001, 1)), Some((0x9000, 4))));
        assert_eq!((asked(&above, 0xffff_ffff), asked(&above, 0xffff), asked(&above, 0xff00)), (None, None, Some((0x9000, 1))));
    }

    /// 44 lies there as it is, or some bytes higher, and 88 is another number.
    #[test]
    fn a_member_of_a_copy_lies_there_by_whole_bytes() {
        for up in [0, 8, 16, 24, 32, 40, 48, 56] { assert!(is_moved_by_bytes(44, 44 << up), "{up}"); }
        for (there, v) in [(44, 88), (88, 44), (44, 11), (44, 44 << 4), (300, 300 << 56), (44, 0), (0, 0)] { assert!(!is_moved_by_bytes(there, v), "{there} {v}"); }
    }

    /// `kind` was taken out by `ubfx`, and `id` shifted down with the member above it: the first instruction doesn't end the second member.
    #[test]
    fn an_instruction_ends_only_the_member_that_it_took_out() {
        // ldr w8, [x1]; ubfx w9, w8, #4, #4; lsr w8, w8, #8, or ubfx w8, w8, #8, #12; mul w0, w9, w8
        let word = 1 | 7 << 4 | 300 << 8 | 1234u64 << 20;
        let ended = |down: u32, id: u64| {
            let w = win(&[(0xb940_0028, &[(1, 0x9000)][..]), (0x5304_1d09, &[(8, word)]), (down, &[(9, 7)]), (0x1b08_7d20, &[(8, id)]), (0xd503_201f, &[(0, 7 * id)])]);
            let t = trace_back(&w, 4, &[live(0)]);
            is_ended(&w, &t, 0, 0x9000, t.inputs.iter().fold(0, |all, i| all | place_in(i, 0x9000)))
        };
        assert_eq!((ended(0x5308_7d08, word >> 8), ended(0x5308_4d08, 300)), (false, true));
    }

    /// An `add` of 0x10001 counts up two members, and one of 20 has more than the 4 bits that went on. What went on of a sum is all that is below it as well.
    #[test]
    fn more_of_a_number_of_the_code_came_along_than_went_on() {
        let more = |steps: &[(u32, &[(u8, u64)])], needed: u64| { let w = win(steps); puts_more(&w, w.len() - 2, low(32), needed) };
        let end: (u32, &[(u8, u64)]) = (0xd503_201f, &[]);
        // add w0, w8, #20; add w8, w8, #0x10, lsl #12; orr w0, w8, #7; sub w0, w8, #20; sub w8, w8, #48 of a character
        for (word, needed, is) in [(0x1100_5100, 0xf, true), (0x1100_5100, 0x1f, false), (0x1100_5100, 0x10, false), (0x1140_4108, 0xffff, true), (0x1140_4108, 0xff_0000, false),
                                   (0x3200_0900, 0xf00, true), (0x3200_0900, 0xf, false), (0x5100_5100, 0xf, true)] {
            assert_eq!(more(&[(word, &[(8, 300)]), end], needed), is, "{word:#x} {needed:#x}");
        }
        assert!(!more(&[(0x5100_c108, &[(8, 0x34)]), end], 7));
        // mov w9, #1; movk w9, #1, lsl #16; add w8, w8, w9, or mul w8, w8, w9; and with -20 in the register
        let by = |last: u32, needed: u64| more(&[(0x5280_0029, &[(8, 300)][..]), (0x72a0_0029, &[(9, 1)]), (last, &[(9, 0x1_0001)]), end], needed);
        assert_eq!((by(0x0b09_0108, 0xff), by(0x0b09_0108, 0xff_0000), by(0x1b09_7d08, 0xff)), (true, false, false));
        assert!(!more(&[(0x1280_0269, &[(8, 300)][..]), (0x0b09_0108, &[(9, 0xffff_ffec)]), end], 0x1f));
        // madd w8, w8, w10, w9 adds it as well, and bfi w8, w9, #16, #4 puts it beside. So does movk w8, #1, lsl #16
        assert_eq!((by(0x1b0a_2508, 0xff), by(0x1b0a_2508, 0xff_0000), by(0x3310_0d28, 0xff)), (true, false, true));
        assert!(more(&[(0xb940_0028, &[(1, 0x9000)][..]), (0x72a0_0028, &[(8, 300)]), (0xd503_201f, &[(8, 0x1_012c)])], 0xf));
        // ubfx w8, w8, #4, #8 has zeros above its 8 bits. And the 0x10001 itself, which the movk of w9 completed
        assert!(!more(&[(0x5304_2d08, &[(8, 300)][..]), (0xd503_201f, &[(8, 18)])], 0xff));
        assert!(!more(&[(0x5280_0029, &[][..]), (0x72a0_0029, &[(9, 1)]), (0xd503_201f, &[(9, 0x1_0001)])], 0xff));
    }

    /// In optimised code the plain width of a step says nothing of the number that it calculated with, and what the step itself takes of it does.
    #[test]
    fn a_step_that_cuts_what_it_calculates_with_had_the_part() {
        let had = |(load, n, size): (u32, u64, u64), some: u32, width: Option<u32>, last: &[(u32, &[(u8, u64)])]| {
            let w = win(&[&[(load, &[(1, 0x9000)][..])][..], last, &[(0xd503_201f, &[][..])][..]].concat());
            let t = trace_back(&w, w.len() - 1, &[live(0)]);
            let of = Input { addr: 0x9000, size, at: 0, float: false, cut: None };
            let width = width.map(|bits| move |_: usize| Some(bits));
            read_as(&w, &t, &of, (n, size), Bits { first: 0, width: some }, width.as_ref().map(|width| width as &dyn Fn(usize) -> Option<u32>)).first().map(|had| had.width)
        };
        // ldr w8, [x1], or ldr x8, [x1]
        let (int, long) = ((0xb940_0028, 99_000, 4), (0xf940_0028, 5_000_099_000, 8));
        let regs = |n: u64| [(8u8, n), (9, 7)];
        for (word, optimised, debug) in [
            (0x0b09_0100, Some(32), Some(32)), // add w0, w8, w9
            (0x0b28_0120, Some(8), Some(8)),   // add w0, w9, w8, uxtb
            (0x531c_1d00, Some(8), Some(8)),   // ubfiz w0, w8, #4, #8
            (0x531c_6d00, None, Some(32)),     // lsl w0, w8, #4
        ] {
            assert_eq!((had(int, 8, None, &[(word, &regs(99_000))]), had(int, 8, Some(32), &[(word, &regs(99_000))])), (optimised, debug), "{word:#x}");
        }
        // and w9, w8, #0xff; add w0, w9, w8, uxtb #1
        assert_eq!(had(int, 8, None, &[(0x1200_1d09, &[(8, 99_000)]), (0x0b28_0520, &[(9, 184)])]), Some(8));
        // add w0, w8, w9; add x0, x9, w8, uxtw; umull x0, w8, w9
        for (word, is) in [(0x0b09_0100, 64), (0x8b28_4120, 32), (0x9ba9_7d00, 32)] {
            assert_eq!(had(long, 32, None, &[(word, &regs(5_000_099_000))]), Some(is), "{word:#x}");
        }
        assert_eq!(had(long, 32, Some(64), &[(0x9ba9_7d00, &regs(5_000_099_000))]), Some(32));
    }

    /// A shift or a sum alone does not say that a word is one number: s->id << 20, where `id` has 12 bits. What was taken out before it is one.
    #[test]
    fn what_a_shift_or_a_cut_after_a_sum_lost_can_be_a_neighbour() {
        let had = |last: &[(u32, &[(u8, u64)])]| {
            let w = win(&[&[(0xb940_0028 /* ldr w8, [x1] */, &[(1, 0x9000)][..])][..], last].concat());
            let t = trace_back(&w, w.len() - 1, &[live(0)]);
            let [input] = t.inputs[..] else { panic!("{:?}", t.inputs) };
            had_of(&w, &t, &Input { addr: 0x9000, size: 4, cut: None, ..input }, (4_096_000_300, 4), Bits { first: 0, width: 12 }, false)
        };
        let word = Bits { first: 0, width: 32 };
        // lsl w0, w8, #20
        assert_eq!(had(&[(0x530c_2d00, &[(8, 4_096_000_300)]), (0xd503_201f, &[(0, 300 << 20)])]), Some(HadOf { bits: word, uncut: true, ended: false }));
        // (unsigned short)(s->id << 4): ubfiz w0, w8, #4, #12
        assert_eq!(had(&[(0x531c_2d00, &[(8, 4_096_000_300)]), (0xd503_201f, &[(0, 4800)])]), Some(HadOf { bits: Bits { first: 0, width: 16 }, uncut: true, ended: true }));
        // ++s->id: add w9, w8, #1; and w0, w9, #0xfff
        assert_eq!(had(&[(0x1100_0509, &[(8, 4_096_000_300)]), (0x1200_2d20, &[(9, 4_096_000_301)]), (0xd503_201f, &[(0, 301)])]), Some(HadOf { bits: word, uncut: true, ended: false }));
        // and w8, w8, #0x7fff before it took a number out.
        let out = Some(HadOf { bits: Bits { first: 0, width: 15 }, uncut: false, ended: true });
        assert_eq!(had(&[(0x1200_3908, &[(8, 4_096_000_300)]), (0x1100_0509, &[(8, 300)]), (0x1200_2d20, &[(9, 301)]), (0xd503_201f, &[(0, 301)])]), out);
    }

    #[test]
    fn a_member_of_a_bitfield_is_a_constant_by_the_bits_that_an_instruction_sets() {
        // ldr w8, [x1]; and w8, w8, #0xfffff00f; orr w8, w8, #0x40; ubfx w0, w8, #4, #8: 4 in the eight bits from bit 4
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1214_5d08, &[(8, 0x2_9991)]), (0x321a_0108, &[(8, 0x2_9001)]), (0x5304_2d00, &[(8, 0x2_9041)]), (0xd503_201f, &[(0, 4)])]);
        let t = trace_back(&w, 4, &[live(0)]);
        assert_eq!((&t.inputs, &t.end), (&vec![], &End::Done), "nothing of the word that was there");
        let of = OfWord { value: 0x40, size: 4, bits: Bits { first: 4, width: 8 } };
        assert_eq!(constants(&w, &t), [Constant { at: 2, value: 4, size: 4, float: false, place: 0, of: Some(of) }]);
        // The member below it was in memory: ubfx w0, w8, #0, #4
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1214_5d08, &[(8, 0x2_9991)]), (0x321a_0108, &[(8, 0x2_9001)]), (0x5300_0d00, &[(8, 0x2_9041)]), (0xd503_201f, &[(0, 1)])]);
        let t = trace_back(&w, 4, &[live(0)]);
        assert_eq!(t.cut, [Part { input: bits(0x9000, 1, 0, 0, 4), addr: 0x9000, size: 4, float: false }]);
        assert_eq!((t.trail.as_slice(), t.packed.as_slice()), (&[3][..], &[2][..]), "the two steps that set the other member did nothing to it");
        assert!(constants(&w, &t).is_empty());
    }

    #[test]
    fn the_step_that_changed_a_field_is_known_by_the_fields_own_bits() {
        // ldr w8, [x1]; add w8, w8, #0x20, lsl #12; and w8, w8, #0xff0000; ldrb w9, [x2]; orr w0, w8, w9
        let words: [(u32, &[(u8, u64)]); 6] = [(0xb940_0028, &[(1, 0x9000), (2, 0xa000)]), (0x1140_8108, &[(8, 0x0b04_07e9)]), (0x1210_1d08, &[(8, 0x0b06_07e9)]),
                                           (0x3940_0049, &[(2, 0xa000)]), (0x2a09_0100, &[(8, 0x6_0000), (9, 6)]), (0xd503_201f, &[(0, 0x6_0006)])];
        let w = win(&words);
        let t = trace_back(&w, 5, &[Live { reg: X(0), lo: 2, hi: 3 }]);
        assert_eq!((t.inputs.as_slice(), t.trail.as_slice()), (&[input(0x9002, 1, 0)][..], &[1][..]), "the byte of the word, and not the one beside it");
        assert_eq!(changed_at(&w, &t.trail, &t.parts, 4, 6, 1, Cause::Memory), Some(1));
        assert!(came_from(&w, 1, &t.parts, &[input(0x9002, 1, 0)]) && !came_from(&w, 1, &t.parts, &[input(0x9003, 1, 0)]));
    }

    #[test]
    fn a_field_that_shares_its_bytes_held_the_right_value_until_a_step_changed_its_own_bits() {
        // Eight bits from bit 4 of a word whose other bits are 1 and 9: ldr w9, [x1]; ldr w10, [x2] (0x9001); bfi w10, w9, #4, #8 (0x9051);
        // add w10, w10, #0x30 (0x9081); ubfx w10, w10, #4, #8 (8); lsl w0, w10, #3 (64)
        let w = win(&[(0xb940_0029, &[(1, 0x9000), (2, 0xa000)]), (0xb940_004a, &[(9, 5)]), (0x331c_1d2a, &[(10, 0x9001)]), (0x1100_c14a, &[(10, 0x9051)]),
                      (0x5304_2d4a, &[(10, 0x9081)]), (0x531d_7140, &[(10, 8)]), (0xd503_201f, &[(0, 64)])]);
        let t = trace_back(&w, 6, &[live(0)]);
        assert_eq!((t.inputs.as_slice(), t.trail.as_slice()), (&[input(0x9000, 1, 0)][..], &[5, 4, 3, 2][..]));
        assert_eq!(changed_at(&w, &t.trail, &t.parts, 5, 64, 4, Cause::Memory), Some(3), "the insertion left a 5 there, and the addition did not");
    }

    /// A block of 16 bytes at 0x9000 is copied to 0xa000 by one register, and a word is read from the copy: 8 bits of it are followed.
    #[test]
    fn the_word_a_part_was_taken_from_is_what_a_general_register_had_of_a_copied_block() {
        let at = &[(1, 0x9000), (2, 0xa000)][..];
        let copy = [(0x3dc0_0020, at), (0x3d80_0040, &[][..])]; // ldr q0, [x1]; str q0, [x2]
        let word = |read: &[(u32, &[(u8, u64)])], reg, bits| {
            let w = win(&[&copy[..], read, &[(0xd503_201f, &[])]].concat());
            let t = trace_bits(&w, w.len() - 1, reg, bits);
            let &[part] = t.cut.as_slice() else { panic!("{t:?}") };
            assert_eq!(part.size, 16);
            word_of(&w, &t, &part)
        };
        let load = (0xb940_0448, &[][..]); // ldr w8, [x2, #4]
        assert_eq!(word(&[load], 8, 0xff0), Some((0x9004, 4)));
        assert_eq!(word(&[(0x0e0c_3c08, &[])], 8, 0xff0), Some((0x9004, 4)), "mov w8, v0.s[1]");
        assert_eq!(word(&[load, (0x5304_2d00, &[])], 0, 0xff), Some((0x9004, 4)), "ubfx w0, w8, #4, #8");
        assert_eq!(word(&[(0x3940_1048, &[])], 8, 0xff), None, "ldrb w8, [x2, #4], which has no more than the byte");
        assert_eq!(word(&[(0xf840_c048, &[])], 8, 0xff), None, "ldur x8, [x2, #12], of which half lies past the block");
    }

    /// A word at x1 of four bytes: 0x0b, 0x04 and the two of 2025. Its members are read out of it, or it is what was read.
    const DATE: u64 = 0x0b04_07e9;

    #[test]
    fn two_members_of_a_word_that_are_added_are_two_inputs_and_a_number_read_in_halves_is_one() {
        // ldr w8, [x1]; ubfx w9, w8, #16, #8; ubfx w10, w8, #24, #8; add w0, w9, w10
        let load = (0xb940_0028, &[(1, 0x9000)][..]);
        let w = win(&[load, (0x5310_5d09, &[(8, DATE)]), (0x5318_7d0a, &[(9, 4)]), (0x0b0a_0120, &[(10, 11)]), (NOP, &[(0, 15)])]);
        let t = trace_back(&w, 4, &[live(0)]);
        assert_eq!(t.inputs, [input(0x9002, 1, 0), input(0x9003, 1, 0)]);
        let taken = |at, bits| Take { at, reg: 8, bits };
        assert_eq!((t.kept.as_slice(), t.taken.as_slice(), t.joined.as_slice()), (&[2, 1][..], &[taken(2, 0xff00_0000), taken(1, 0xff_0000)][..], &[][..]));
        // add w0, w8, w8, lsr #16 of the low byte: a byte and the one two above it
        let w = win(&[load, (0x0b48_4100, &[(8, DATE)]), (NOP, &[(0, 0)])]);
        assert_eq!(trace_back(&w, 2, &[Live { reg: X(0), lo: 0, hi: 1 }]).inputs, [input(0x9000, 1, 0), input(0x9002, 1, 0)]);
        // ldrh w8, [x1]; ldrh w9, [x1, #2]; orr w8, w8, w9, lsl #16; add w0, w8, #1
        let halves = |second: u32| win(&[(0x7940_0028, &[(1, 0x9000)]), (second, &[(8, 0x7e9)]), (0x2a09_4108, &[(9, 0xb04)]), (0x1100_0500, &[(8, DATE)]), (NOP, &[(0, DATE + 1)])]);
        let t = trace_back(&halves(0x7940_0429), 4, &[live(0)]);
        assert_eq!((t.inputs.as_slice(), t.joined.as_slice()), (&[input(0x9000, 4, 0)][..], &[][..]), "side by side, in the order of the number");
        // and the second from [x1, #4]: one operand, of two places
        let t = trace_back(&halves(0x7940_0829), 4, &[live(0)]);
        let (low, high) = (input(0x9000, 2, 0), input(0x9004, 2, 1));
        assert_eq!((t.inputs.as_slice(), t.joined.as_slice()), (&[high, low][..], &[Joined { at: 3, reg: 8, bits: 0xffff_ffff, of: vec![low, high], bytes: vec![] }][..]));
        // Nothing computed with it: what was asked about are the two.
        let t = trace_back(&halves(0x7940_0829), 3, &[live(8)]);
        assert_eq!((t.inputs.as_slice(), t.joined.as_slice()), (&[high, low][..], &[][..]));
    }

    #[test]
    fn a_part_of_an_operand_beside_all_of_it_is_no_other_input() {
        // ldr w8, [x1]; and w9, w8, #0xff; add w0, w8, w9
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1200_1d09, &[(8, 500)]), (0x0b09_0100, &[(9, 244)]), (NOP, &[(0, 744)])]);
        assert_eq!(trace_back(&w, 3, &[live(0)]).inputs, [input(0x9000, 4, 0)]);
        // and w9, w8, #0xff00ff00: what lies between the bits of a mask is the operand's too, as far as the last of them
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1208_9d00, &[(8, DATE)]), (NOP, &[(0, DATE & 0xff00_ff00)])]);
        assert_eq!(trace_back(&w, 2, &[live(0)]).inputs, [input(0x9001, 3, 0)]);
    }

    #[test]
    fn bits_that_are_not_whole_bytes_are_an_input_of_so_many() {
        // ldr w8, [x1]; ubfx w0, w8, #3, #29: 500 / 8; and w0, w8, #7: 500 % 8
        for (word, first, width, value) in [(0x5303_7d00, 3, 29, 62u64), (0x1200_0900, 0, 3, 4)] {
            let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (word, &[(8, 500)]), (NOP, &[(0, value)])]);
            let t = trace_back(&w, 2, &[live(0)]);
            let size = if first == 0 { 1 } else { 4 };
            assert_eq!((t.inputs.as_slice(), t.taken.as_slice()), (&[bits(0x9000, size, 0, first, width)][..], &[Take { at: 1, reg: 8, bits: Bits { first, width }.mask() }][..]));
            let there = 500u32.to_le_bytes()[..size as usize].to_vec();
            assert_eq!(crate::made::le(&t.inputs[0].value(there)), Some(value));
        }
    }

    #[test]
    fn a_part_of_a_constant_says_what_the_code_has() {
        // mov w0, #0x194; movk w0, #0x206, lsl #16: a struct of 404, 6 and 2, or the number 33948052
        let w = win(&[(0x5280_3280, &[]), (0x72a0_40c0, &[(0, 0x194)]), (NOP, &[(0, 0x0206_0194)])]);
        let of = |lo, hi| constants(&w, &trace_back(&w, 2, &[Live { reg: X(0), lo, hi }]));
        let part = |value, size, first, width| Constant { at: 1, value, size, float: false, place: 0, of: Some(OfWord { value: 0x0206_0194, size: 4, bits: Bits { first, width } }) };
        assert_eq!([of(2, 3), of(3, 4), of(0, 2)], [[part(6, 1, 16, 8)], [part(2, 1, 24, 8)], [part(404, 2, 0, 16)]]);
        assert_eq!(of(0, 4), [Constant { at: 1, value: 0x0206_0194, size: 4, float: false, place: 0, of: None }]);
        // Two of its members that are added are two constants: ubfx w8, w0, #16, #8; add w0, w8, w0, lsr #24
        let w = win(&[(0x5280_3280, &[]), (0x72a0_40c0, &[(0, 0x194)]), (0x5310_5c08, &[(0, 0x0206_0194)]), (0x0b40_6100, &[(8, 6)]), (NOP, &[(0, 8)])]);
        assert_eq!(constants(&w, &trace_back(&w, 4, &[live(0)])), [part(6, 1, 16, 8), part(2, 1, 24, 8)]);
        // Nothing but zeros is left out of a constant that is the whole of what the code has: mov w0, #201, of which the low byte is followed
        let w = win(&[(0x5280_1920, &[]), (NOP, &[(0, 201)])]);
        assert_eq!(constants(&w, &trace_back(&w, 1, &[Live { reg: X(0), lo: 0, hi: 1 }])), [Constant { at: 0, value: 201, size: 4, float: false, place: 0, of: None }]);
    }

    #[test]
    fn a_sum_that_was_put_in_a_word_beside_others_was_made_by_the_addition() {
        // ldr w8, [x1]; ldr w9, [x2]; add w8, w8, #2; bfi w9, w8, #3, #5, of which bits 3 to 7 are followed
        let w = win(&[(0xb940_0028, &[(1, 0x9000), (2, 0xa000)]), (0xb940_0049, &[(8, 9)]), (0x1100_0908, &[(9, 0x101)]), (0x331d_1109, &[(8, 11)]), (NOP, &[(9, 0x159)])]);
        let t = trace_bits(&w, 4, 9, 0xf8);
        assert_eq!((t.trail.as_slice(), t.kept.as_slice(), t.taken.as_slice()), (&[3, 2][..], &[3][..], &[][..]));
        assert_eq!((maker(&w, &t), t.inputs.as_slice()), (Some(2), &[bits(0x9000, 1, 0, 0, 5)][..]));
        // 3 is added to the third byte of a word, which is then taken out: ldr w8, [x1]; add w8, w8, #0x30, lsl #12; ubfx w0, w8, #16, #8
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1140_c108, &[(8, DATE)]), (0x5310_5d00, &[(8, 0x0b07_07e9)]), (NOP, &[(0, 7)])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((maker(&w, &t), t.aside.as_slice(), t.inputs.as_slice()), (Some(1), &[1][..], &[input(0x9002, 1, 0)][..]));
        // The same of a number that the sum itself shifts to its place: ldr w8, [x1]; ldr w9, [x2]; add w8, w8, w9, lsl #8; ubfx w8, w8, #8, #8. And of w8 and w8 << 8, whose bits
        // 8 to 15 are of a product.
        let of = |add: u32, sum: u64, left: u64| {
            let w = win(&[(0xb940_0028, &[(1, 0x9000), (2, 0xa000)]), (0xb940_0049, &[(8, 0x403)]), (add, &[(9, 7)]), (0x5308_3d00, &[(8, sum)]), (NOP, &[(0, left)])]);
            maker(&w, &trace_back(&w, 4, &[live(0)]))
        };
        assert_eq!([of(0x0b09_2108, 0xb03, 11), of(0x0b08_2108, 0x4_0703, 7)], [Some(2), Some(3)]);
        // Or multiplies there: ldr w8, [x1]; ldr w9, [x2]; mov w10, #0x300, or #0xa00; madd w8, w9, w10, w8; ubfx w8, w8, #8, #8. By 0x180 it begins below the member.
        let of = |by: u32, n: u64| {
            let sum = 0x403 + 7 * n;
            let w = win(&[(0xb940_0028, &[(1, 0x9000), (2, 0xa000)]), (0xb940_0049, &[(8, 0x403)]), (by, &[(9, 7)]), (0x1b0a_2128, &[(10, n)]), (0x5308_3d08, &[(8, sum)]), (NOP, &[(8, sum >> 8 & 0xff)])]);
            maker(&w, &trace_back(&w, 5, &[live(8)]))
        };
        assert_eq!([of(0x5280_600a, 0x300), of(0x5281_400a, 0xa00), of(0x5280_300a, 0x180)], [Some(3), Some(3), Some(4)]);
        // Twice a byte with a sign is made where it is doubled: ldr w8, [x1]; mov w9, #0x64000000; add w8, w9, w8, lsl #24; asr w0, w8, #23: 70 and 100, as i8, times 2
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x52ac_8009, &[(8, 70)]), (0x0b08_6128, &[(9, 0x6400_0000)]), (0x1317_7d00, &[(8, 0xaa00_0000)]), (NOP, &[(0, -172i32 as u32 as u64)])]);
        assert_eq!(maker(&w, &trace_back(&w, 4, &[live(0)])), Some(3));
        // Half of a number that 1 was added to is made by the division: add w8, w8, #1; lsr w0, w8, #1
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x1100_0508, &[(8, 401)]), (0x5301_7d00, &[(8, 402)]), (NOP, &[(0, 201)])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((maker(&w, &t), t.aside.as_slice()), (Some(2), &[][..]));
        // What was beside it only came through: bits 0 to 2
        let w = win(&[(0xb940_0028, &[(1, 0x9000), (2, 0xa000)]), (0xb940_0049, &[(8, 9)]), (0x1100_0908, &[(9, 0x101)]), (0x331d_1109, &[(8, 11)]), (NOP, &[(9, 0x159)])]);
        let t = trace_bits(&w, 4, 9, 7);
        assert_eq!((t.trail.as_slice(), t.inputs.as_slice()), (&[][..], &[bits(0xa000, 1, 1, 0, 3)][..]));
    }

    #[test]
    fn bits_that_a_store_wrote_back_are_known_by_the_load_that_read_them_there() {
        // A setter of the low byte: ldr w8, [x1]; bfi w8, w9, #0, #8; str w8, [x1]. It is asked about the second byte, and then about its own.
        let setter = |load: u32, set: u32| win(&[(load, &[(1, 0x9000), (2, 0xa000), (9, 7)]), (set, &[(8, 0x0506)]), (0xb900_0028, &[(8, 0x0507)]), (NOP, &[])]);
        let asked = |w: &[Step], bits: u128, place: Input| put_back(w, w.len() - 2, X(8), bits, &place);
        let (own, second) = (input(0x9000, 1, 0), input(0x9001, 1, 0));
        let w = setter(0xb940_0028, 0x3300_1d28);
        assert_eq!((asked(&w, 0xff00, second), asked(&w, 0xff, own)), (Ok(0), Err(End::Window(vec![]))), "the 7 was in w9 before the window");
        assert_eq!(asked(&setter(0xb940_0048, 0x3300_1d28), 0xff00, second), Err(End::Done), "ldr w8, [x2]: from another place");
        assert_eq!(asked(&setter(0xb940_0028, 0x1104_0108), 0xff00, second), Err(End::Done), "add w8, w8, #0x100, which changed it");
        // The setter of the byte ran just before, in the same window: str w10, [x1]; and the load is still the answer.
        let w = win(&[(0xb900_002a, &[(1, 0x9000), (9, 7), (10, 0x0506)]), (0xb940_0028, &[]), (0x3300_1d28, &[(8, 0x0506)]), (0xb900_0028, &[(8, 0x0507)]), (NOP, &[])]);
        assert_eq!(asked(&w, 0xff00, second), Ok(1));
        // Through the stack: ldr w8, [x1]; str w8, [x3]; ldr w8, [x3]; bfi w8, w9, #0, #8
        let w = win(&[(0xb940_0028, &[(1, 0x9000), (3, 0xb000), (9, 7)]), (0xb900_0068, &[(8, 0x0506)]), (0xb940_0068, &[]), (0x3300_1d28, &[]), (0xb900_0028, &[(8, 0x0507)]), (NOP, &[])]);
        assert_eq!(asked(&w, 0xff00, second), Ok(0));
        // Taken out and put in again where it was: ubfx w9, w8, #8, #8; bfi w8, w9, #8, #8. And four bits of it, moved up: bfi w8, w8, #12, #4
        let again = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x5308_3d09, &[(8, 0x0506)]), (0x3318_1d28, &[(9, 5)]), (0xb900_0028, &[]), (NOP, &[])]);
        assert_eq!(asked(&again, 0xff00, second), Ok(0));
        let moved = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x3314_0d08, &[(8, 0x0506)]), (0xb900_0028, &[(8, 0x6506)]), (NOP, &[])]);
        assert_eq!(asked(&moved, 0xf000, bits(0x9001, 1, 0, 4, 4)), Err(End::Done));
    }

    #[test]
    fn a_part_is_taken_out_where_the_number_changed() {
        // and w8, w8, #0x3fff of 12855, which has no more; lsr w0, w8, #1
        let w = win(&[(0x1200_3508, &[(8, 12855)]), (0x5301_7d00, &[(8, 12855)]), (NOP, &[(0, 6427)])]);
        let t = trace_back(&w, 2, &[live(0)]);
        assert_eq!(t.taken.iter().map(|t| (t.at, t.of(&w))).collect::<Vec<_>>(), [(1, Some(vec![0x37, 0x32, 0, 0])), (0, None)]);
        // sub w8, w8, #8 of 73; and w0, w8, #1: the subtraction left the bit as it was, and took nothing out
        let w = win(&[(0x5100_2108, &[(8, 73)]), (0x1200_0100, &[(8, 65)]), (NOP, &[(0, 1)])]);
        let t = trace_back(&w, 2, &[live(0)]);
        assert_eq!((t.taken.iter().map(|t| t.at).collect::<Vec<_>>(), t.kept), (vec![1], vec![1, 0]));
    }

    #[test]
    fn a_number_that_an_operation_reads_twice_is_one_input() {
        let of = |w: &[Step], hi: u64| trace_back(w, w.len() - 1, &[Live { reg: X(0), lo: 0, hi }]).inputs;
        // ldr w8, [x1]; add w8, w8, w8, lsl #1; ubfx w0, w8, #8, #8: the second byte of three times the number
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x0b08_0508, &[(8, 10378)]), (0x5308_3d00, &[(8, 31134)]), (NOP, &[(0, 121)])]);
        assert_eq!(of(&w, 4), [input(0x9000, 2, 0)]);
        // the same by lsl w9, w8, #1; add w8, w8, w9
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x531f_7909, &[(8, 10378)]), (0x0b09_0108, &[(9, 20756)]), (0x5308_3d00, &[(8, 31134)]), (NOP, &[(0, 121)])]);
        assert_eq!(of(&w, 4), [input(0x9000, 2, 0)]);
        // ldr w8, [x1]; add w8, w8, w8, lsr #31; asr w0, w8, #1: half of a number with a sign, of which a byte is followed
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x0b48_7d08, &[(8, 502)]), (0x1301_7d00, &[]), (NOP, &[(0, 251)])]);
        assert_eq!([of(&w, 1), of(&w, 4)], [[input(0x9000, 4, 0)]; 2]);
        // without the shift, a byte and a member that is the last bit are two
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x0b48_7d00, &[(8, 502)]), (NOP, &[(0, 502)])]);
        assert_eq!(of(&w, 1), [input(0x9000, 1, 0), bits(0x9003, 1, 0, 7, 1)]);
    }

    #[test]
    fn a_step_that_put_a_value_beside_others_did_not_make_it() {
        // ldr w8, [x1]; mov w9, #92; and w8, w8, w9; ldr w10, [x1]; bfi w10, w8, #8, #8; ubfx w0, w10, #8, #8: the mask made it, before it was put in the word
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x5280_0b89, &[(8, 107)]), (0x0a09_0108, &[(9, 92)]), (0xb940_002a, &[(8, 72)]), (0x3318_1d0a, &[(10, 107)]), (0x5308_3d40, &[(10, 0x486b)]), (NOP, &[(0, 72)])]);
        assert_eq!(maker(&w, &trace_back(&w, 6, &[live(0)])), Some(2));
        // and of a product of which the second byte is taken, the shift made it: mul w8, w8, w9; ubfx w0, w8, #8, #8
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x5280_0b89, &[(8, 107)]), (0x1b09_7d08, &[(9, 92)]), (0x5308_3d00, &[(8, 9844)]), (NOP, &[(0, 38)])]);
        assert_eq!(maker(&w, &trace_back(&w, 4, &[live(0)])), Some(3));
    }

    /// Two numbers that are both followed are one from the step that put them together, or from a later one that took some of its bits out.
    #[test]
    fn a_number_of_two_that_were_put_together_was_made_there() {
        // ldp w1, w2, [x7]; add w3, w1, #3; add w4, w2, #700; orr w0, w4, w3, lsl #16; and lsr w0, w0, #4 after that
        let all = 13 << 16 | 720;
        let put = [(0x2940_08e1u32, &[(7u8, 0x9000u64)][..]), (0x1100_0c23, &[(1, 10), (2, 20)]), (0x110a_f044, &[(3, 13)]), (0x2a03_4080, &[(4, 720)])];
        let made = |more: &[(u32, &[(u8, u64)])]| { let w = win(&[&put[..], more].concat()); maker(&w, &trace_back(&w, w.len() - 1, &[live(0)])) };
        assert_eq!(made(&[(NOP, &[(0, all)])]), Some(3));
        assert_eq!(made(&[(0x5304_7c00, &[(0, all)]), (NOP, &[(0, all >> 4)])]), Some(4));
    }

    #[test]
    fn a_step_that_put_the_halves_of_a_number_together_did_not_change_it() {
        // ldr w8, [x1]; ldrb w9, [x1, #4]; orr x0, x8, x9, lsl #32; ubfx x8, x0, #24, #16; add w0, w8, #59: a number of two bytes that lies across
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x3940_1029, &[(8, 0x3400_103b)]), (0xaa09_8100, &[(9, 3)]), (0xd358_9c08, &[(0, 0x3_3400_103b)]), (0x1100_ed00, &[(8, 0x334)]), (NOP, &[(0, 0x36f)])]);
        let t = trace_back(&w, 5, &[live(0)]);
        assert_eq!((maker(&w, &t), t.kept, t.inputs), (Some(4), vec![3, 2], vec![input(0x9003, 2, 0)]));
    }

    #[test]
    fn what_was_done_beside_a_value_did_not_change_it() {
        // ldr w8, [x1]; add w8, w8, w8; and w8, w8, #0xff; ldr w9, [x1, #4]; orr w8, w8, w9, lsl #8; ubfx w9, w8, #8, #3; add w0, w9, #3, of the member above
        // the low byte: a 5, which the mask of the low byte leaves no bits beside
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x0b08_0108, &[(8, 7)]), (0x1200_1d08, &[(8, 14)]), (0xb940_0429, &[(8, 14)]), (0x2a09_2108, &[(9, 5)]), (0x5308_2909, &[(8, 0x50e)]),
                      (0x1100_0d20, &[(9, 5)]), (NOP, &[(0, 8)])]);
        // The 14 went through the stack in between, and what it leaves free is not known: the traces of both are the value's.
        let parts: HashMap<usize, u64> = [(2, 0x700), (4, 0x700), (6, 0xff)].into();
        let change = |source: Cause| changed_at(&w, &[6, 2], &parts, 5, 8, 4, source);
        assert_eq!([change(Cause::Memory), change(Cause::Input(&input(0x9004, 1, 3)))], [Some(6); 2]);
        let parts: HashMap<usize, u64> = [(1, 0x700), (4, 0x700), (6, 0xff)].into();
        let change = |source: Cause| changed_at(&w, &[6, 1], &parts, 5, 8, 4, source);
        assert_eq!([change(Cause::Memory), change(Cause::Input(&input(0x9004, 1, 3)))], [Some(1), Some(6)], "a sum beside it");
    }

    #[test]
    fn bits_that_a_shift_leaves_empty_are_a_zero_of_the_code() {
        // lsl w0, w8, #16; lsl x0, x8, #16: the low byte is 0 whatever w8 has, and the word has no number that this is a part of
        for word in [0x5310_3d00u32, 0xd370_bd00] {
            let w = win(&[(word, &[(8, 0x1234)]), (NOP, &[(0, 0)])]);
            let t = trace_bits(&w, 1, 0, 0xff);
            let found: Vec<_> = constants(&w, &t).into_iter().map(|c| (c.value, c.of)).collect();
            assert!(found.iter().all(|c| *c == (0, None)), "{word:#x}: {found:?}");
        }
    }

    #[test]
    fn a_number_that_a_packed_struct_was_stored_with_in_pieces_is_one() {
        // A number of two bytes at x1 + 5, which is loaded, shifted and stored with what lies before it, and read whole at x2 + 5, of which the last bit is left out.
        let w = win(&[(0x7940_0825, &[(1, 0x9000), (2, 0xa000), (3, 7)]), (0x3940_1826, &[(5, 0x3e47)]), (0x2a06_40a8, &[(6, 0x98)]), (0xaa08_8068, &[(8, 0x98_3e47)]),
                      (0xd370_fd09, &[(8, 0x98_3e47_0000_0007)]), (0x3900_1849, &[(9, 0x98)]), (0xd360_fd08, &[]), (0x7900_0848, &[(8, 0x98_3e47)]), (0x7840_5040, &[]),
                      (0x5301_3c00, &[(0, 0x983e)]), (NOP, &[(0, 0x4c1f)])]);
        assert_eq!(trace_back(&w, 10, &[live(0)]).inputs, [bits(0x9005, 2, 0, 1, 15)]);
    }

    #[test]
    fn the_halves_of_a_number_that_waited_in_registers_are_one_number() {
        // ldrh w5, [x1, #4] and ldrb w6, [x1, #6], a long way off; orr w8, w5, w6, lsl #16; lsr w0, w8, #9: bits 9 to 23 of the number at x1 + 4, which are 15 bits of the one at x1 + 5.
        let far = |first: (u32, u64), second: u32| {
            let mut w = vec![(first.0, &[(1u8, 0x9000u64)][..], first.1), (second, &[][..], 0x98)];
            w.extend(std::iter::repeat_n((NOP, &[][..], 0), KNOWN_STEPS + 2));
            let regs = [(5u8, first.1), (6u8, 0x98u64)];
            let mut steps: Vec<(u32, Vec<(u8, u64)>)> = w.iter().enumerate().map(|(i, (word, x, _))| (*word, if i < 2 { x.to_vec() } else { regs.to_vec() })).collect();
            steps[1].1 = vec![(1, 0x9000), regs[0]];
            let whole = first.1 | 0x98 << 16;
            steps.extend([(0x2a06_40a8, regs.to_vec()), (0x5309_7d00, vec![(8, whole)]), (NOP, vec![(0, whole >> 9)])]);
            let steps: Vec<(u32, &[(u8, u64)])> = steps.iter().map(|(w, x)| (*w, x.as_slice())).collect();
            let w = win(&steps);
            trace_back(&w, w.len() - 1, &[live(0)])
        };
        let t = far((0x7940_0825, 0x3e47), 0x3940_1826);
        assert_eq!((t.inputs, t.joined), (vec![bits(0x9005, 2, 0, 1, 15)], vec![]));
        // ldrb w6, [x1, #16] is no more of the number, and the two are put together of two places
        let t = far((0x7940_0825, 0x3e47), 0x3940_4026);
        assert_eq!((t.inputs.len(), t.kept.len()), (2, 2));
        // ldr w5, [x1, #4] can have bits where the other one has: they are two numbers, and an `orr` of them is a computation
        let t = far((0xb940_0425, 0x98_3e47), 0x3940_4026);
        assert_eq!((t.inputs.len(), t.kept.len()), (2, 1));
    }

    #[test]
    fn of_two_zeros_that_are_put_together_the_one_that_was_read_is_what_the_value_came_from() {
        // str w7, [sp, #8], a 0 of the code's in a stack slot; ldr w9, [sp, #8]; ldr w6, [x1]; orr w0, w9, w6
        let saved = |w7: u32, held: u64| win(&[(w7, &[(31, 0x8000), (1, 0x9000)]), (0xb900_0be7, &[(31, 0x8000), (1, 0x9000), (7, held)]), (0xb940_0be9, &[(31, 0x8000), (1, 0x9000)]),
            (0xb940_0026, &[(1, 0x9000), (9, held)]), (0x2a06_0120, &[(9, held), (6, 0)]), (NOP, &[(0, held)])]);
        let w = saved(mov(7, 0), 0);
        let t = trace_back(&w, 5, &[live(0)]);
        assert_eq!((t.inputs, t.trail, t.kept), (vec![input(0x9000, 4, 3)], vec![4], vec![4]));
        // The code's 4 is an operand, though what was read is 0.
        let w = saved(mov(7, 4), 4);
        let t = trace_back(&w, 5, &[live(0)]);
        assert_eq!((t.inputs, t.trail), (vec![input(0x9000, 4, 3)], vec![4, 0]));
    }

    #[test]
    fn a_zero_that_was_added_is_nothing_and_one_that_a_number_was_subtracted_from_is() {
        // ldr w8, [x1]; sub w8, w8, #1; movi v0.2d, #0; str q0, [sp]; ldr w9, [sp]; add w0, w9, w8: the subtraction made it. And sub w0, w9, w8, which negates it.
        let last = |word: u32, to: u64| {
            let w = win(&[(0xb940_0028, &[(1, 0x9000), (31, 0x8000)]), (0x5100_0508, &[(8, 100)]), (0x6f00_e400, &[(8, 99)]), (0x3d80_03e0, &[]), (0xb940_03e9, &[]), (word, &[(9, 0)]), (NOP, &[(0, to)])]);
            let t = trace_back(&w, 6, &[live(0)]);
            (maker(&w, &t), t.trail, t.inputs)
        };
        assert_eq!(last(0x0b08_0120, 99), (Some(1), vec![5, 1], vec![input(0x9000, 4, 0)]));
        assert_eq!(last(0x4b08_0120, 0xffff_ff9d).0, Some(5));
    }

    #[test]
    fn what_a_neighbour_did_to_the_word_in_its_place_takes_nothing_out() {
        // ldr w8, [x1]; and w8, w8, #0xfffff0ff; orr w8, w8, #0x300; str w8, [x1]; ldr w9, [x1]; and w0, w9, #7: only the last took the three bits out.
        let regs = |r: u8, v: u64| [(1u8, 0x9000u64), (r, v)];
        let w = win(&[(0xb940_0028, &regs(8, 0)[..1]), (0x1214_6d08, &regs(8, 0x1f5)), (0x3218_0508, &regs(8, 0xf5)), (0xb900_0028, &regs(8, 0x3f5)), (0xb940_0029, &regs(8, 0x3f5)),
                      (0x1200_0920, &regs(9, 0x3f5)), (NOP, &regs(0, 5))]);
        let t = trace_back(&w, 6, &[live(0)]);
        assert_eq!((t.taken, t.inputs), (vec![Take { at: 5, reg: 9, bits: 7 }], vec![bits(0x9000, 1, 0, 0, 3)]));
        // The word was changed by each of them, whatever was taken out.
        assert_eq!(t.passed.iter().map(|t| t.at).collect::<Vec<_>>(), [5, 2, 1]);
    }

    #[test]
    fn a_number_that_a_select_read_the_sign_of_was_all_used() {
        // ldr w8, [x0, #4]; negs w9, w8; and w9, w9, #7; and w8, w8, #7; csneg w0, w8, w9, mi: `x % 8`, of a negative number
        let x = 0x8f6e_ce37u64;
        let w = win(&[(0xb940_0408, &[(0, 0x9000)]), (0x6b08_03e9, &[(8, x)]), (0x1200_0929, &[(9, 0x7091_31c9)]), (0x1200_0908, &[(9, 1)]), (0x5a89_4500, &[(8, 7)]), (NOP, &[(0, 0xffff_ffff)])]);
        assert_eq!(trace_back(&w, 5, &[live(0)]).inputs, [input(0x9004, 4, 0)]);
        // neg w9, w8, which sets no flags
        let w = win(&[(0xb940_0408, &[(0, 0x9000)]), (0x4b08_03e9, &[(8, x)]), (0x1200_0929, &[(9, 0x7091_31c9)]), (0x1200_0908, &[(9, 1)]), (0x5a89_4500, &[(8, 7)]), (NOP, &[(0, 0xffff_ffff)])]);
        assert_eq!(trace_back(&w, 5, &[live(0)]).inputs, [bits(0x9004, 1, 0, 0, 3)]);
    }

    #[test]
    fn the_words_that_set_the_flags_are_known() {
        // negs w9, w8; cmp w8, #0; adds x0, x1, #1; ands w0, w1, #7; tst w1, w2; bics w0, w1, w2; adcs w0, w1, w2; sbcs w0, w1, w2; ccmp w1, w2, #0, ne; ccmn w1, #3, #0, eq;
        // fcmp s0, s1; fcmp d0, #0.0; fccmp s0, s1, #0, ne
        for w in [0x6b08_03e9, 0x7100_011f, 0xb100_0420, 0x7200_0820, 0x6a02_003f, 0x6a22_0020, 0x3a02_0020, 0x7a02_0020, 0x7a42_1020, 0x3a43_0820, 0x1e21_2000, 0x1e60_2008, 0x1e21_1400] { assert!(sets_flags(w), "{w:#010x}"); }
        // neg; add; and; bic; adc; csel; fcsel; fadd; movz; ldr
        for w in [0x4b08_03e9, 0x0b02_0020, 0x1200_0820, 0x0a22_0020, 0x1a02_0020, 0x1a82_1020, 0x1e22_1c20, 0x1e22_2820, 0x5280_0020, 0xb940_0020] { assert!(!sets_flags(w), "{w:#010x}"); }
    }

    #[test]
    fn the_change_of_a_number_is_known_by_the_bits_of_it_that_were_used() {
        // ldr w1, [x1] (361); and w9, w1, #0x3fff; orr w8, w8, w9, lsl #9, beside others; ubfx w8, w8, #9, #14; mov w9, #0x5c; and w0, w8, w9, which leaves bit 5 out
        let others = 0x2d00_001fu64;
        let w = win(&[(0xb940_0021, &[(1, 0x9000), (8, others)]), (0x1200_3429, &[(1, 361)]), (0x2a09_2508, &[(9, 361)]), (0x5309_5908, &[(8, others | 361 << 9)]),
                      (0x5280_0b89, &[(8, 361)]), (0x0a09_0100, &[(9, 0x5c)]), (NOP, &[(0, 72)])]);
        let t = trace_back(&w, 6, &[live(0)]);
        assert_eq!((t.inputs.as_slice(), t.parts[&2]), (&[bits(0x9000, 1, 0, 2, 5)][..], 0x5c << 9));
        assert_eq!(changed_at(&w, &t.trail, &t.parts, 26, 72, 4, Cause::Input(&t.inputs[0])), Some(5));
    }

    #[test]
    fn a_mask_that_was_kept_in_the_frame_is_an_input_until_the_code_is_known_to_have_put_it_there() {
        // ldr w10, [sp, #12] (31); ldrb w8, [sp, #24]; and w8, w8, w10; ubfx w0, w8, #1, #4: bits 1 to 4 of the byte
        let regs: &[(u8, u64)] = &[(31, 0x8000)];
        let w = win(&[(0xb940_0fea, regs), (0x3940_63e8, &[(31, 0x8000), (10, 31)]), (0x0a0a_0108, &[(8, 0xc7)]), (0x5301_1100, &[(8, 7)]), (NOP, &[(0, 3)])]);
        let t = trace_back(&w, 4, &[live(0)]);
        assert_eq!((t.inputs.len(), t.masks), (2, vec![Spilled { at: 0, reg: 10, addr: 0x800c, size: 4 }]));
        let t = trace_by_code(&w, 4, Reg::X(0), 0xffff_ffff, HashSet::from([(0, 10)]));
        assert_eq!((t.inputs, t.masks), (vec![bits(0x8018, 1, 1, 1, 4)], vec![]));
        // One that is not in the frame, ldr w10, [x1], is the program's, and so is one that takes a bit out.
        let w = win(&[(0xb940_002a, &[(1, 0x9000), (31, 0x8000)]), (0x3940_63e8, &[(10, 31)]), (0x0a0a_0108, &[(8, 0xc7)]), (0x5301_1100, &[(8, 7)]), (NOP, &[(0, 3)])]);
        assert_eq!(trace_back(&w, 4, &[live(0)]).masks, []);
        let w = win(&[(0xb940_0fea, regs), (0x3940_63e8, &[(31, 0x8000), (10, 29)]), (0x0a0a_0108, &[(8, 0xc7)]), (0x5301_1100, &[(8, 5)]), (NOP, &[(0, 2)])]);
        assert_eq!(trace_back(&w, 4, &[live(0)]).masks, []);
    }

    #[test]
    fn a_step_that_put_a_number_beside_another_did_not_change_it() {
        // ldrb w0, [x1] (3); lsl x0, x0, #32: 0 at bit 16 and the number at bit 32; ubfx x8, x0, #32, #16; ubfx x9, x0, #16, #8; add w9, w9, #7; add x0, x8, x9
        let w = win(&[(0x3940_0020, &[(1, 0x9000)]), (0xd360_7c00, &[(0, 3)]), (0xd360_bc08, &[(0, 3 << 32)]), (0xd350_5c09, &[(8, 3)]), (0x1100_1d29, &[(9, 0)]),
                      (0x8b09_0100, &[(9, 7), (8, 3)]), (NOP, &[(0, 10)])]);
        let t = trace_back(&w, 6, &[live(0)]);
        assert_eq!((t.inputs.len(), t.parts[&1]), (1, 0xffff_00ff_0000));
        let trail: Vec<usize> = t.trail.iter().copied().filter(|i| !t.kept.contains(i)).collect();
        assert_eq!(changed_at(&w, &trail, &t.parts, 3, 10, 4, Cause::Input(&t.inputs[0])), Some(5));
    }

    #[test]
    fn a_move_of_the_lower_half_of_a_register_makes_the_upper_half_zeros() {
        // orr x9, xzr, #0x100000001; mov w8, w9; and mov x8, x9
        for (word, value) in [(0x2a09_03e8, 1), (0xaa09_03e8, 0x1_0000_0001)] {
            let w = win(&[(0xb200_03e9, &[]), (word, &[(9, 0x1_0000_0001)]), (NOP, &[(8, value)])]);
            assert_eq!(known_before(&w, 2, 8, KNOWN_DEPTH, &HashSet::new()), Known::word(value));
        }
    }

    #[test]
    fn a_zero_that_was_kept_in_the_frame_for_a_negation_is_an_input_until_the_code_is_known_to_have_put_it_there() {
        // ldr w8, [sp, #12] (0); ldrb w9, [sp, #24] (83); subs w0, w8, w9, uxth; and subs w0, w8, w9
        for word in [0x6b29_2100, 0x6b09_0100] {
            let w = win(&[(0xb940_0fe8, &[(31, 0x8000)]), (0x3940_63e9, &[(31, 0x8000), (8, 0)]), (word, &[(9, 83)]), (NOP, &[(0, 0xffff_ffad)])]);
            let t = trace_back(&w, 3, &[live(0)]);
            assert_eq!((t.inputs.len(), t.masks), (2, vec![Spilled { at: 0, reg: 8, addr: 0x800c, size: 4 }]), "{word:#x}");
            let t = trace_by_code(&w, 3, Reg::X(0), 0xffff_ffff, HashSet::from([(0, 8)]));
            assert_eq!((t.inputs, t.masks, t.end), (vec![input(0x8018, 1, 1)], vec![], End::Done), "{word:#x}");
        }
        // Any other number that something is taken away from is one of the two.
        let w = win(&[(0xb940_0fe8, &[(31, 0x8000)]), (0x3940_63e9, &[(31, 0x8000), (8, 90)]), (0x6b09_0100, &[(9, 83)]), (NOP, &[(0, 7)])]);
        assert_eq!(trace_back(&w, 3, &[live(0)]).masks, []);
    }

    #[test]
    fn a_mask_that_cleared_what_lies_beside_a_number_did_not_make_it() {
        // ldrh w0, [x1] (4); mov w9, #2; udiv w8, w0, w9; and w8, w8, #0xffffffc7; mov w10, #0; orr w8, w8, w10; strb w8, [x2]; ldrb w8, [x2]; and w8, w8, #7;
        // ldrb w9, [x2]; lsl w9, w9, #2; sbfx w9, w9, #5, #3; add w0, w8, w9, sxtb
        let w = win(&[(0x7940_0020, &[(1, 0x9000), (2, 0x9100)]), (0x5280_0049, &[(0, 4)]), (0x1ac9_0808, &[(9, 2)]), (0x121a_7108, &[(8, 2)]), (0x5280_000a, &[(8, 2)]), (0x2a0a_0108, &[(10, 0)]),
                      (0x3900_0048, &[(8, 2)]), (0x3940_0048, &[(8, 2)]), (0x1200_0908, &[(8, 2)]), (0x3940_0049, &[(8, 2)]), (0x531e_7529, &[(9, 2)]), (0x1305_1d29, &[(9, 8)]),
                      (0x0b29_8100, &[(9, 0)]), (NOP, &[(0, 2)])]);
        let t = trace_back(&w, 13, &[Live { reg: Reg::X(0), lo: 0, hi: 1 }]);
        assert_eq!(maker(&w, &t), Some(2));
    }

    #[test]
    fn an_instruction_that_sets_a_bit_of_a_number_in_its_place_is_told_from_one_that_copies_its_sign() {
        // ldr w8, [x1]; orr w8, w8, #8; lsr w0, w8, #3
        let w = win(&[(0xb940_0028, &[(1, 0x9000)]), (0x321d_0108, &[(8, 0x5a)]), (0x5303_7d00, &[(8, 0x5a)]), (NOP, &[(0, 11)])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((t.stays, t.sets), (vec![1], vec![Take { at: 1, reg: 8, bits: 8 }]));
        // ldrh w0, [x1]; sxth w8, w0; ubfx w0, w8, #28, #3
        let w = win(&[(0x7940_0020, &[(1, 0x9000)]), (0x1300_3c08, &[(0, 0x9f0c)]), (0x531c_7900, &[(8, 0xffff_9f0c)]), (NOP, &[(0, 7)])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!((t.stays, t.sets), (vec![1], vec![]));
    }

    #[test]
    fn a_number_that_an_instruction_put_in_a_cleared_place_is_a_constant_beside_another() {
        // ldrh w8, [x1]; and w8, w8, #0x1fff; orr w8, w8, #0x2000: a 1 from bit 13 up; mov w9, #0; sub w0, w9, w8, lsr #13
        let w = win(&[(0x7940_0028, &[(1, 0x9000)]), (0x1200_3108, &[(8, 7)]), (0x3213_0108, &[(8, 7)]), (0x5280_0009, &[(8, 0x2007)]), (0x4b48_3520, &[(9, 0)]), (NOP, &[(0, 0xffff_ffff)])]);
        let t = trace_back(&w, 5, &[Live { reg: Reg::X(0), lo: 0, hi: 4 }]);
        assert_eq!(t.inputs, []);
        let one = OfWord { value: 0x2000, size: 4, bits: Bits { first: 13, width: 19 } };
        assert_eq!(constants(&w, &t).iter().map(|c| (c.at, c.value, c.of)).collect::<Vec<_>>(), [(2, 1, Some(one)), (3, 0, None)]);
    }

    #[test]
    fn a_number_that_two_instructions_put_in_a_cleared_place_is_one_constant() {
        // ldr w8, [x1]; and w8, w8, #0xff807fff; eor w8, w8, #0xc000; eor w8, w8, #0x380000; ubfx w0, w8, #15, #8 (113)
        let (cleared, first, both) = (0x5000_0502u64, 0x5000_c502u64, 0x5038_c502u64);
        let made = [(0xb940_0028, vec![(1, 0x9000)]), (0x1209_5d08, vec![(8, 0x5055_0502)]), (0x5212_0508, vec![(8, cleared)]), (0x520d_0908, vec![(8, first)]), (0x530f_5900, vec![(8, both)])];
        let window = |more: &[(u32, Vec<(u8, u64)>)]| win(&made.iter().chain(more).map(|(w, x)| (*w, x.as_slice())).collect::<Vec<_>>());
        let of = |w: &[Step], end| constants(w, &trace_back(w, end, &[Live { reg: Reg::X(0), lo: 0, hi: 4 }])).iter().map(|c| c.value).collect::<Vec<_>>();
        assert_eq!(of(&window(&[(NOP, vec![(0, 113)])]), 5), [113]);
        // mov w9, #0; sub w0, w9, w0
        assert_eq!(of(&window(&[(0x5280_0009, vec![(0, 113)]), (0x4b00_0120, vec![(9, 0)]), (NOP, vec![(0, 0xffff_ff8f)])]), 7), [113, 0]);
    }

    #[test]
    fn numbers_that_were_put_in_one_after_another_with_a_branch_between_are_no_one_constant() {
        // mov w8, #0; orr w8, w8, #4; b.lo or a nop; add w8, w8, #1; mov w0, w8: the code has a 4 and a 1, and no 5
        let made = |between: u32| {
            let w = win(&[(0x5280_0008, &[(8, 9)]), (0x321e_0108, &[(8, 0)]), (between, &[(8, 4)]), (0x1100_0508, &[]), (0x2a08_03e0, &[(8, 5)]), (NOP, &[(0, 5)])]);
            constants(&w, &trace_back(&w, 5, &[Live { reg: Reg::X(0), lo: 0, hi: 4 }])).iter().map(|c| (c.at, c.value)).collect::<Vec<_>>()
        };
        assert_eq!(made(0x5400_0043), [(1, 4), (3, 1)]);
        assert_eq!(made(NOP), [(3, 5)], "one number, in two instructions");
        // And a character: add w0, w8, #0x30 after that
        let w = win(&[(0x5280_0008, &[(8, 9)]), (0x321e_0108, &[(8, 0)]), (0x5400_0043, &[(8, 4)]), (0x1100_0508, &[]), (0x1100_c100, &[(8, 5)]), (NOP, &[(0, 0x35)])]);
        assert_eq!(constants(&w, &trace_back(&w, 5, &[Live { reg: Reg::X(0), lo: 0, hi: 1 }])).iter().map(|c| c.value).collect::<Vec<_>>(), [4, 1, 0x30]);
    }

    #[test]
    fn a_zero_that_was_added_to_a_number_of_the_codes_is_one_of_the_two() {
        // mov w8, #0; str w8, [sp, #8]; mov w9, #500; ldr w8, [sp, #8]; add w0, w8, w9
        let w = win(&[(0x5280_0008, &[(31, 0x8000)]), (0xb900_0be8, &[(8, 0)]), (0x5280_3e89, &[(8, 0)]), (0xb940_0be8, &[(9, 500)]), (0x0b09_0100, &[(8, 0)]), (NOP, &[(0, 500)])]);
        assert_eq!(constants(&w, &trace_back(&w, 5, &[Live { reg: Reg::X(0), lo: 0, hi: 4 }])).iter().map(|c| c.value).collect::<Vec<_>>(), [0, 500]);
    }

    #[test]
    fn a_number_that_is_longer_than_its_member_was_so_when_it_was_put_there() {
        let from = |n: u64| (0xb940_0028, vec![(1, 0x9000), (2, 0x9100), (8, n)]);
        let longer = |of: &[(u32, Vec<(u8, u64)>)], i: usize, part: u64| was_longer(&win(&of.iter().map(|(w, x)| (*w, x.as_slice())).collect::<Vec<_>>()), i, part);
        // ldr w8, [x1]; lsl w8, w8, #5; add w8, w8, #32: 7 is counted up to 8 where it is a member of three bits, 5 to 7, and has a fourth. 6 stays in them.
        let count = |n: u64| vec![from(0), (0x531b_6908, vec![(8, n)]), (0x1100_8108, vec![(8, n << 5)]), (NOP, vec![(8, (n + 1) << 5)])];
        assert_eq!([7, 6].map(|n| longer(&count(n), 2, 0xe0)), [true, false]);
        // ldr w8, [x1]; add w8, w8, #32: a date, which has a day below the month and a year above it.
        assert!(!longer(&[from(0), (0x1100_8108, vec![(8, 1_037_687)]), (NOP, vec![(8, 1_037_719)])], 1, 0x1e0));
        // ldr w8, [x1]; ldr w9, [x2]; orr w0, w9, w8, lsl #5: 11 and 3 beside a 23. And the same where the shift is a step of its own.
        let put = |m: u64| vec![from(0), (0xb940_0049, vec![(8, m)]), (0x2a08_1520, vec![(9, 23)]), (NOP, vec![(0, m << 5 | 23)])];
        assert_eq!([11, 3].map(|m| longer(&put(m), 2, 0xe0)), [true, false]);
        let put = |m: u64| vec![from(0), (0xb940_0049, vec![(8, m)]), (0x531b_6908, vec![(9, 23)]), (0x2a09_0100, vec![(8, m << 5)]), (NOP, vec![(0, m << 5 | 23)])];
        assert_eq!([11, 3].map(|m| longer(&put(m), 3, 0xe0)), [true, false]);
        // ldr w8, [x1]; ldr w9, [x2]; lsr w8, w8, #5; bfi w9, w8, #5, #3: the month of a date has the year above it, which was never of it.
        let of_date = vec![from(0), (0xb940_0049, vec![(8, 1_037_687)]), (0x5305_7d08, vec![(9, 23)]), (0x331b_0909, vec![(8, 1_037_687 >> 5)]), (NOP, vec![(9, 3 << 5 | 23)])];
        assert!(!longer(&of_date, 3, 0xe0));
    }

    #[test]
    fn a_sum_of_8_bytes_is_longer_than_the_4_that_a_load_reads_of_it() {
        // ldr x8, [x1]; add x0, x8, #1, and the same in 4 bytes: add w0, w8, #1
        let made = |word: u32, n: u64, left: u64| {
            let w = win(&[(0xf940_0028, &[(1, 0x9000)]), (word, &[(8, n)]), (NOP, &[(0, left)])]);
            was_made_longer(&w, &trace_back(&w, 2, &[Live { reg: Reg::X(0), lo: 0, hi: 4 }]), 4)
        };
        assert!(made(0x9100_0500, 1_769_000_000_122, 1_769_000_000_123));
        assert!(!made(0x9100_0500, 299, 300), "with zeros above it");
        assert!(!made(0x9100_0500, -6i64 as u64, -5i64 as u64), "with its sign above it");
        assert!(!made(0x1100_0500, 299, 300));
    }

    #[test]
    fn a_load_that_counts_by_its_own_size_reads_entries_of_that_size() {
        let counts = |word: u32| counts_by_its_size(&win(&[(word, &[(9, 0x9000), (10, 1)])])[0]);
        assert!(counts(0xb86a_7928), "ldr w8, [x9, x10, lsl #2]");
        assert!(counts(0xb840_4528), "ldr w8, [x9], #4");
        assert!(!counts(0xb86a_6928), "ldr w8, [x9, x10]");
        assert!(!counts(0xb840_8528), "ldr w8, [x9], #8");
        assert!(!counts(0xb940_0128), "ldr w8, [x9]");
    }

    #[test]
    fn a_step_that_cleared_the_bits_beside_an_input_did_not_change_it() {
        // ldr w0, [x1] (0x107f); and w8, w0, #0xffffff00; lsr w0, w8, #7: twice the 16 in the second byte, by the shift
        let w = win(&[(0xb940_0020, &[(1, 0x9000)]), (0x1218_5c08, &[(0, 0x107f)]), (0x5307_7d00, &[(8, 0x1000)]), (NOP, &[(0, 32)])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!(t.sets, [Take { at: 1, reg: 0, bits: 0x80 }]);
        let of = |i: Input| Whence::Memory(bits_of(&i));
        assert_eq!([input(0x9001, 1, 0), input(0x9000, 1, 0)].map(|i| set_in(&w, &t, 1, &of(i))), [false, true]);
        // orr w8, w0, #0x100; lsr w0, w8, #8: it set a bit of the 16 itself
        let w = win(&[(0xb940_0020, &[(1, 0x9000)]), (0x3218_0008, &[(0, 0x107f)]), (0x5308_7d00, &[(8, 0x117f)]), (NOP, &[(0, 0x11)])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert!(set_in(&w, &t, 1, &of(input(0x9001, 1, 0))));
        // Two fields of one byte are told apart by their bits. and w8, w0, #0xfffffff8; ubfx w0, w8, #2, #9
        let w = win(&[(0xb940_0020, &[(1, 0x9000)]), (0x121d_7008, &[(0, 0x87)]), (0x5302_2900, &[(8, 0x80)]), (NOP, &[(0, 32)])]);
        let t = trace_back(&w, 3, &[live(0)]);
        assert_eq!([bits(0x9000, 2, 0, 3, 8), bits(0x9000, 1, 0, 0, 3)].map(|i| set_in(&w, &t, 1, &of(i))), [false, true]);
        // A number that the code made is known by the step. mov w9, #16; ldrb w8, [x1]; bfi w8, w9, #8, #8; and w8, w8, #0xffffff00; lsr w0, w8, #7
        let w = win(&[(0x5280_0209, &[(1, 0x9000)]), (0x3940_0028, &[(9, 16)]), (0x3318_1d28, &[(8, 0x7f)]), (0x1218_5d08, &[(8, 0x107f)]), (0x5307_7d00, &[(8, 0x1000)]), (NOP, &[(0, 32)])]);
        let t = trace_back(&w, 5, &[live(0)]);
        assert_eq!((t.sets.iter().map(|t| t.at).collect::<Vec<_>>(), set_in(&w, &t, 3, &Whence::Step(0)), set_in(&w, &t, 3, &of(input(0x9000, 1, 1)))), (vec![3], false, true));
    }

    fn signed_by(steps: &[Step], trace: &Trace, at: usize, of: &Whence, wider: bool) -> Option<bool> { Signs::of(steps, trace).signed_by(at, of, wider) }

    fn signed_in(steps: &[Step], trace: &Trace, at: usize, of: &Whence, own: u32, wider: bool) -> Option<bool> { Signs::of(steps, trace).signed_in(at, of, own, wider) }

    fn sign_width(steps: &[Step], trace: &Trace, at: usize, of: &Whence) -> Option<u32> { Signs::of(steps, trace).sign_width(at, of) }

    /// mov w8, #1; mov w10, #403; and then ldrb w9, [x1], #1; eor w8, w8, w9; mul w8, w8, w10, so many times: a checksum over bytes at 0x9000, each 200.
    fn a_checksum(numbers: u64) -> Vec<Step> {
        let mut spec: Vec<(u32, Vec<(u8, u64)>)> = vec![(0x5280_0028, vec![(1, 0x9000)]), (0x5280_326a, vec![(8, 1)])];
        let mut h = 1u32;
        for i in 0..numbers {
            spec.push((0x3840_1429, vec![(1, 0x9000 + i), (8, h.into()), (10, 403)]));
            spec.push((0x4a09_0108, vec![(1, 0x9001 + i), (9, 200)]));
            h ^= 200;
            spec.push((0x1b0a_7d08, vec![(8, h.into())]));
            h = h.wrapping_mul(403);
        }
        spec.push((NOP, vec![(8, h.into())]));
        win(&spec.iter().map(|(w, x)| (*w, x.as_slice())).collect::<Vec<_>>())
    }

    /// How many steps `ask` goes back.
    fn steps_back(ask: impl FnOnce()) -> u64 { may_go_back(1 << 40); ask(); (1 << 40) - GO_BACK.replace(u64::MAX) }

    #[test]
    fn what_is_asked_of_each_number_of_a_long_sum_goes_back_a_few_steps() {
        let w = a_checksum(400);
        let t = trace_back(&w, 1202, &[Live { reg: X(8), lo: 0, hi: 4 }]);
        assert_eq!((t.inputs.len(), t.end.clone()), (400, End::Done));
        let each = |ask: &dyn Fn(&Input)| steps_back(|| t.inputs.iter().for_each(ask)) / 400;
        let signs = Signs::of(&w, &t);
        assert!(each(&|i| assert_eq!(signs.signed_by(i.at, &Whence::Memory(bits_of(i)), true), Some(false))) < 100);
        assert!(each(&|i| assert!(!signs.made_no_more(i.at, &Whence::Memory(bits_of(i)), 8))) < 100);
        assert_eq!(steps_back(|| assert!(turned_operands(&w, &t).is_empty())), 0, "no step turned bytes round");
        // The addresses, from the first on: the walk for one ends where the walk for the one before it started.
        let mut pointers = Pointers::default();
        let load = |i: usize| 2 + 3 * i;
        let of = |i: usize| address_seed(&w[load(i)]);
        let (met, stood) = pointers.met(&w, 0, load(0), &of(0));
        assert!(!met);
        pointers.came_to_one(stood);
        assert_eq!(steps_back(|| for i in 1..400 { assert!(pointers.met(&w, 0, load(i), &of(i)).0, "{i}"); }), 3 * 399);
        // The one before it came to no pointer, or to it nobody knows what.
        let mut pointers = Pointers::default();
        assert_eq!([0, 1, 2].map(|i| pointers.met(&w, 0, load(i), &of(i)).0), [false; 3]);
    }

    #[test]
    fn a_counter_that_is_loaded_with_its_sign_in_each_round_is_asked_once() {
        // str wzr, [sp, #8]; mov w8, #1; and in each round ldrsw x9, [sp, #8]; ldrb w9, [x1, x9]; eor w8, w8, w9; ldr w10, [sp, #8]; add w10, w10, #1; str w10, [sp, #8]
        let rounds = 300;
        let mut spec: Vec<(u32, Vec<(u8, u64)>)> = vec![(0xb900_0bff, vec![(1, 0x9000)]), (0x5280_0028, vec![])];
        for i in 0..rounds {
            let h = if i % 2 == 0 { 1 } else { 201 };
            spec.extend([(0xb980_0be9, vec![(8, h)]), (0x3869_6829, vec![(9, i)]), (0x4a09_0108, vec![(9, 200)]), (0xb940_0bea, vec![(8, h ^ 200)]), (0x1100_054a, vec![(10, i)]), (0xb900_0bea, vec![(10, i + 1)])]);
        }
        // ldrb w11, [x1]; strb w11, [sp, #12]; ldrsb w12, [sp, #12]; eor w8, w8, w12: the first number once more, with its sign
        spec.extend([(0x3940_002b, vec![]), (0x3900_33eb, vec![(11, 200)]), (0x39c0_33ec, vec![]), (0x4a0c_0108, vec![(12, 0xffff_ffc8)]), (NOP, vec![(8, 0xffff_ffc8 ^ 1)])]);
        let w = win(&spec.iter().map(|(w, x)| (*w, x.as_slice())).collect::<Vec<_>>());
        let t = trace_back(&w, w.len() - 1, &[Live { reg: X(8), lo: 0, hi: 4 }]);
        assert_eq!((t.inputs.len(), t.end.clone()), (rounds as usize, End::Done));
        let signs = Signs::of(&w, &t);
        // As one walk back for each of them and each later load said it.
        let used = signs.last.unwrap();
        for of in [0x9000u64, 0x9001, 0x912b] {
            let own = 8 * of..8 * of + 8;
            for at in [0, 2, 900, 1799] {
                let slow = Signs::after(&signs.loads, at).iter().copied().filter(|&i| i < used).find(|&i| {
                    let Insn::Load { regs, .. } = decode(w[i].word) else { panic!() };
                    let &[(Reg::X(r), _, bytes)] = laid_out(&regs).as_slice() else { panic!() };
                    signs.made_of(i + 1, r, low(8 * bytes as u32), &Whence::Memory(own.clone()))
                });
                assert_eq!((signs.loaded_again(at, used, &own), slow.is_some()), (slow, of == 0x9000), "{of:#x} after {at}");
            }
        }
        let signs = Signs::of(&w, &t);
        let steps = steps_back(|| t.inputs.iter().for_each(|i| { signs.signed_by(i.at, &Whence::Memory(bits_of(i)), true); }));
        assert!(steps < 100 * rounds, "{steps}");
    }

    /// `Signs::told` asks no step that is not in the list: a rule that is added there needs its word here.
    #[test]
    fn each_rule_that_tells_a_sign_is_in_the_list() {
        // sxtb w8, w8; lsr w8, w8, #3; udiv and sdiv w0, w8, w9; lsr and asr w0, w8, w9; smaddl and smsubl x0, w8, w9, x10; smulh x0, x8, x9; umaddl, umsubl, umulh; add w0, w9, w8, sxtb;
        // sub w0, w9, w8, sxth; add x0, x9, w8, sxtw; add w0, w9, w8, asr #3
        let words = [0x1300_1d08, 0x5303_7d08, 0x1ac9_0900, 0x1ac9_0d00, 0x1ac9_2500, 0x1ac9_2900, 0x9b29_2900, 0x9b29_a900, 0x9b49_7d00, 0x9ba9_2900, 0x9ba9_a900, 0x9bc9_7d00, 0x0b28_8120, 0x4b28_a120, 0x8b28_c120, 0x0b88_0d20];
        assert!(words.iter().all(|&w| tells_a_sign(w)), "{:x?}", words.iter().filter(|&&w| !tells_a_sign(w)).collect::<Vec<_>>());
        // add, eor and mul of two; ldrb; and orr
        assert!([0x0b09_0100, 0x4a09_0108, 0x1b0a_7d08, 0x3840_1429, 0x2a09_0100].iter().all(|&w| !tells_a_sign(w)));
    }

    #[test]
    fn a_walk_goes_no_further_than_the_steps_that_are_left() {
        let w = a_checksum(10);
        let whole = || trace_back(&w, 32, &[Live { reg: X(8), lo: 0, hi: 4 }]);
        may_go_back(32);
        assert_eq!((whole().end, gone_back()), (End::Done, true), "the one that uses them up is whole");
        assert!(matches!(whole().end, End::Window(_)));
        assert!(!crate::check::stands(Some(true), String::new), "what is said then was not looked at to the end");
        may_go_back(u64::MAX);
        assert_eq!(whole().end, End::Done);
        assert!(crate::check::stands(Some(true), String::new));
    }

    /// A sign is read at the last bit of what an instruction takes for a number. One that has fewer bits, and zeros above them, is not below 0 there: 193 of a byte that was
    /// extended as an `int` is 193. A member at the top of its word has its own last bit there.
    #[test]
    fn a_sign_above_the_number_is_none_of_its_own() {
        // ldr w8, [x1] (0xc1b0_00c1), or a load of its first byte; the words; and add w0, w8, w9
        let told = |load: u32, words: &[u32], addr: u64| {
            let mut spec: Vec<(u32, &[(u8, u64)])> = vec![(load, &[(1, 0x9000), (9, 7)])];
            spec.extend(words.iter().map(|w| (*w, &[][..])));
            spec.extend([(0x0b09_0100u32, &[][..]), (NOP, &[])]);
            let w = win(&spec);
            let t = trace_back(&w, spec.len() - 1, &[Live { reg: X(0), lo: 0, hi: 4 }]);
            let of = t.inputs.iter().find(|i| i.addr == addr).unwrap_or_else(|| panic!("{t:?}"));
            signed_by(&w, &t, of.at, &Whence::Memory(bits_of(of)), true)
        };
        let (word, byte, signed) = (0xb940_0028, 0x3940_0028, 0xb980_0028);
        // sxtw x8, w8; asr w8, w8, #2: of a byte with zeros above it
        assert_eq!([0x9340_7d08, 0x1302_7d08].map(|w| told(byte, &[w], 0x9000)), [Some(false); 2]);
        // and w8, w8, #0xff; sxtw x8, w8
        assert_eq!(told(word, &[0x1200_1d08, 0x9340_7d08], 0x9000), Some(false));
        // sxtb w8, w8
        assert_eq!(told(byte, &[0x1300_1d08], 0x9000), Some(true));
        // asr w8, w8, #24; and asr x8, x8, #24 after ldrsw
        assert_eq!(told(word, &[0x1318_7d08], 0x9003), Some(true));
        assert_eq!(told(signed, &[0x9358_fd08], 0x9003), Some(true));
    }

    #[test]
    fn the_sign_of_an_operand_is_told_by_the_instruction_that_used_it() {
        // ldr w8, [x1]; ldr w9, [x2]; and the word that makes w0 of them
        let told = |load: u32, words: &[u32], size: u64, wider: bool| {
            let mut spec: Vec<(u32, &[(u8, u64)])> = vec![(load, &[(1, 0x9000), (2, 0xa000)]), (0xb940_0049, &[(8, 0xb2d0_5e00)])];
            spec.extend(words.iter().map(|w| (*w, &[(9, 7u64)][..])));
            spec.push((NOP, &[]));
            let w = win(&spec);
            let t = trace_back(&w, spec.len() - 1, &[Live { reg: X(0), lo: 0, hi: 4 }]);
            let of = t.inputs.iter().find(|i| i.addr & !3 == 0x9000).unwrap_or_else(|| panic!("{t:?}"));
            assert_eq!(of.size, size);
            signed_by(&w, &t, of.at, &Whence::Memory(bits_of(of)), wider)
        };
        let word = 0xb940_0028;
        // udiv, sdiv and add w0, w8, w9; lsr and asr w0, w8, #3
        assert_eq!([0x1ac9_0900, 0x1ac9_0d00, 0x0b09_0100].map(|w| told(word, &[w], 4, false)), [Some(false), Some(true), None]);
        assert_eq!(told(word, &[0x1303_7d08, 0x0b09_0100], 4, false), Some(true), "asr w8, w8, #3; add w0, w8, w9");
        // smull and umull x0, w8, w9, which take 4 bytes of each: -70 / 10 is one in an optimised build. Of a byte with zeros above it neither has a sign.
        assert_eq!([0x9b29_7d00, 0x9ba9_7d00].map(|w| told(word, &[w], 4, false)), [Some(true), Some(false)]);
        assert_eq!([0x9b29_7d00, 0x9ba9_7d00].map(|w| told(0x3940_0028, &[w], 1, true)), [Some(false); 2]);
        // smaddl x0, w9, w9, x8 and x0, w8, w9, x9, and the same as smsubl: what the product is added to is taken in 8 bytes, where a word with zeros above it has no sign
        assert_eq!([0x9b29_2120, 0x9b29_2500, 0x9b29_a120, 0x9b29_a500].map(|w| told(word, &[w], 4, false)), [Some(false), Some(true), Some(false), Some(true)]);
        // ldrsb w8, [x1]; ldrb w8, [x1]; and add w0, w9, w8, sxtb of a byte that was loaded with zeros above it
        assert_eq!([0x39c0_0028, 0x3940_0028].map(|load| told(load, &[0x0b09_0100], 1, true)), [Some(true), Some(false)]);
        assert_eq!(told(0x3940_0028, &[0x0b28_8120], 1, true), Some(true));
        // and w0, w8, #1 of that byte: nothing needs what is above it
        assert_eq!(told(0x3940_0028, &[0x1200_0100], 1, true), None);
        // and w0, w8, w9 with a 7 in w9
        assert_eq!(told(0x3940_0028, &[0x0a09_0100], 1, true), None);
        assert_eq!(told(0x3940_0028, &[0x0b09_0100], 1, false), None, "a sum of two bytes, of which only the byte is followed");
        // mov w8, #-5; sdiv w0, w8, w9: one of the code's
        let w = win(&[(0x1280_0088, &[]), (0x1ac9_0d00, &[(8, 0xffff_fffb), (9, 5)]), (NOP, &[])]);
        assert_eq!(signed_by(&w, &trace_back(&w, 2, &[Live { reg: X(0), lo: 0, hi: 4 }]), 0, &Whence::Step(0), false), Some(true));
        // As a byte of 251, with zeros above it, it has none.
        assert_eq!([32, 8].map(|own| signed_in(&w, &trace_back(&w, 2, &[Live { reg: X(0), lo: 0, hi: 4 }]), 0, &Whence::Step(0), own, false)), [Some(true), Some(false)]);
        // lsr w0, w8, #8 of it, and sxth w0, w0 after that: the member is of two bytes, and has a sign.
        assert_eq!([(&[0x5308_7d00][..], 3), (&[0x5308_7d08, 0x1300_3d00][..], 2)].map(|(words, size)| told(word, words, size, false)), [None, Some(true)]);
        // The first byte of a number from one register and the rest from another, as a packed struct is passed: ldr w8, [x1]; lsr w9, w8, #8; strb w8, [x2]; stur w9, [x2, #1]; ldr w0, [x2]
        let w = win(&[(0xb940_0028, &[(1, 0x9000), (2, 0xa000)]), (0x5308_7d09, &[(8, 0xb2d0_5e00)]), (0x3900_0048, &[(9, 0xb2_d05e)]), (0xb800_1049, &[]), (0xb940_0040, &[]), (NOP, &[(0, 0xb2d0_5e00)])]);
        let t = trace_back(&w, 5, &[Live { reg: X(0), lo: 0, hi: 4 }]);
        assert_eq!(signed_by(&w, &t, 0, &Whence::Memory(8 * 0x9000..8 * 0x9004), false), None, "{t:?}");
        // Half of an i16 in the optimised build, ldrh w8, [x1]; add w8, w8, w8, lsr #15; sxth w8, w8; lsr w0, w8, #1: the last shift is of the sum.
        assert_eq!(told(0x7940_0028, &[0x0b48_3d08, 0x1300_3d08, 0x5301_7d00], 2, true), Some(true));
        // A constant that was stored as a byte and loaded with its sign, mov w8, #236; strb w8, [x1]; ldrsb w8, [x1]; sub w0, w8, #1; and one that was loaded without
        let kept = |load: u32| win(&[(0x5280_1d88, &[(1, 0x9000)]), (0x3900_0028, &[(8, 236)]), (load, &[]), (0x5100_0500, &[(8, if load == 0x39c0_0028 { 0xffff_ffec } else { 236 })]), (NOP, &[])]);
        let width = |w: &[Step]| sign_width(w, &trace_back(w, 4, &[Live { reg: X(0), lo: 0, hi: 4 }]), 0, &Whence::Step(0));
        assert_eq!([width(&kept(0x39c0_0028)), width(&kept(0x3940_0028))], [Some(8), None]);
        // sxtb w8, w8 of it, and sbfx w8, w8, #1, #7: the last bit of the byte is the sign in both
        let of = |word: u32| win(&[(0x5280_1d88, &[]), (word, &[(8, 236)]), (0x5100_0500, &[(8, 0xffff_ffec)]), (NOP, &[])]);
        let width = |w: &[Step]| sign_width(w, &trace_back(w, 3, &[Live { reg: X(0), lo: 0, hi: 4 }]), 0, &Whence::Step(0));
        assert_eq!([width(&of(0x1300_1d08)), width(&of(0x1301_1d08))], [Some(8), Some(8)]);
        // sxth w8, w8 of the number, and after add w8, w8, w8, lsl #1: the sign of 3 times 40000 in 2 bytes is not that of 40000. sdiv takes all of the sum.
        assert_eq!([(&[0x1300_3d08, 0x0b09_0100][..], 2), (&[0x0b08_0508, 0x1300_3d08, 0x0b09_0100][..], 2), (&[0x0b08_0508, 0x1ac9_0d00][..], 4)].map(|(words, size)| told(word, words, size, false)), [Some(true), None, Some(true)]);
        // Nor is it known to have none then: ldrh w8, [x1]; add w8, w8, w8, lsl #1; sxth w8, w8; add w0, w8, w9
        assert_eq!(told(0x7940_0028, &[0x0b08_0508, 0x1300_3d08, 0x0b09_0100], 2, true), None);
        // add w8, w8, w8, lsr #1 halves nothing, but it had zeros above the number.
        assert_eq!([false, true].map(|wider| told(0x7940_0028, &[0x0b48_0508, 0x1300_3d08, 0x0b09_0100], 2, wider)), [None, Some(false)]);
        // Nor does add w8, w8, w8, lsr #15 before sxth w8, w8 without a shift by one after them.
        assert_eq!(told(0x7940_0028, &[0x0b48_3d08, 0x1300_3d08, 0x1100_0500], 2, false), None);
        // add w8, w8, w9; and then ubfx w0, w8, #1, #15 or lsr w0, w8, #1: half of the sum in 2 bytes says nothing of what went in, and the other has all 4 bytes of it.
        assert_eq!([0x5301_3d00, 0x5301_7d00].map(|w| told(0x7940_0028, &[0x0b09_0108, w], 2, true)), [None, Some(false)]);
        // add w9, w8, #1; sxth w9, w9; add w0, w9, w8, sxth: the last one read the number itself.
        assert_eq!(told(0x7940_0028, &[0x1100_0509, 0x1300_3d29, 0x0b28_a120], 2, true), Some(true));
        // sxth w8, w8; add w8, w8, #1; str w8, [x2]; ldrsw x8, [x2]; add w0, w8, #1: so did the first.
        assert_eq!(told(0x7940_0028, &[0x1300_3d08, 0x1100_0508, 0xb900_0048, 0xb980_0048, 0x1100_0500], 2, true), Some(true));
        // eor w8, w8, #0x8000, orr w8, w8, #1, mvn w8, w8, and w8, w8, w9 and lsl w8, w8, #1; sxth w0, w8: none of them is the number any more.
        assert_eq!([0x5211_0108, 0x3200_0108, 0x2a28_03e8, 0x0a09_0108, 0x531f_7908].map(|w| told(0x7940_0028, &[w, 0x1300_3d00], 2, false)), [None; 5]);
        // sbfx w0, w8, #2, #14 takes the sign of the number, and ldrb w8, [x1]; bfi w9, w8, #8, #8; sxth w0, w9 that of the two bytes.
        assert_eq!(told(0x7940_0028, &[0x1302_3d00], 2, false), Some(true));
        assert_eq!(told(0x3940_0028, &[0x3318_1d09, 0x1300_3d20], 1, false), None);
        // ldp w9, w8, [x1]; bfi w9, w8, #8, #8; sxth w0, w9: nor where one load read the byte and, below it in memory, the one that it was put above.
        let w = win(&[(0x2940_2029, &[(1, 0x9000)]), (0x3318_1d09, &[(9, 64), (8, 156)]), (0x1300_3d20, &[(9, 0x9c40)]), (NOP, &[(0, 0xffff_9c40)])]);
        let t = trace_back(&w, 3, &[Live { reg: X(0), lo: 0, hi: 4 }]);
        let sign = |byte: u64| { assert!(t.inputs.iter().any(|i| i.addr == byte), "{t:?}"); signed_by(&w, &t, 0, &Whence::Memory(8 * byte..8 * byte + 8), false) };
        assert_eq!([0x9000, 0x9004].map(sign), [None; 2]);
        // The same with asr w0, w9, #2 after sxth w9, w9: the register was changed after the load, and a quarter of both bytes gives the upper one no sign either.
        let w = win(&[(0x2940_2029, &[(1, 0x9000)]), (0x3318_1d09, &[(9, 64), (8, 156)]), (0x1300_3d29, &[(9, 0x9c40)]), (0x1302_7d20, &[(9, 0xffff_9c40)]), (NOP, &[(0, 0xffff_e710)])]);
        let t = trace_back(&w, 4, &[Live { reg: X(0), lo: 0, hi: 4 }]);
        assert!(t.inputs.iter().any(|i| i.addr == 0x9004), "{t:?}");
        assert_eq!(signed_by(&w, &t, 0, &Whence::Memory(8 * 0x9004..8 * 0x9004 + 8), false), None);
        // ldrh w8, [x1]; sxth w8, w8; asr w0, w8, #2: nor has the lower one of two that one load read.
        let w = win(&[(0x7940_0028, &[(1, 0x9000)]), (0x1300_3d08, &[(8, 0x9c40)]), (0x1302_7d00, &[(8, 0xffff_9c40)]), (NOP, &[(0, 0xffff_e710)])]);
        let t = trace_back(&w, 3, &[Live { reg: X(0), lo: 0, hi: 4 }]);
        assert_eq!(signed_by(&w, &t, 0, &Whence::Memory(8 * 0x9000..8 * 0x9000 + 8), false), None);
        // udiv w8, w8, w9; str w8, [x2]; ldrsw x8, [x2]; add w0, w8, #1: the division was first, and it takes the number without a sign.
        assert_eq!(told(word, &[0x1ac9_0908, 0xb900_0048, 0xb980_0048, 0x1100_0500], 4, false), Some(false));
        // mul w8, w8, w9; lsr w8, w8, #24 in place of it: the highest bit of what is loaded is a zero of the shift.
        assert_eq!(told(word, &[0x1b09_7d08, 0x5318_7d08, 0xb900_0048, 0xb980_0048, 0x1100_0500], 4, false), None);
        // Without the division the load is all that tells it.
        assert_eq!(told(word, &[0xb900_0048, 0xb980_0048, 0x1100_0500], 4, false), Some(true));
        // ldrh w8, [x1]; lsr w10, w8, #15; add w0, w10, w8, sxth; and ldr w8, [x1]; lsr w10, w8, #31; add x0, x10, w8, sxtw: the first took the highest bit alone.
        assert_eq!(told(0x7940_0028, &[0x530f_7d0a, 0x0b28_a140], 2, false), Some(true));
        assert_eq!(told(word, &[0x531f_7d0a, 0x8b28_c140], 4, false), Some(true));
        // sbfx w8, w8, #0, #12; str w8, [x2]; ldrsw x8, [x2]; add w0, w8, #1: 12 bits with their sign.
        assert_eq!(told(word, &[0x1300_2d08, 0xb900_0048, 0xb980_0048, 0x1100_0500], 2, false), Some(true));
        // ldr w8, [x1]; sxth w8, w8; asr w8, w8, #2; add w0, w8, #1: bits 2 to 15 of a number that the extension read, and their sign is its own.
        assert_eq!(told(word, &[0x1300_3d08, 0x1302_7d08, 0x1100_0500], 2, false), Some(true));
        // strh w8, [x2]; ldrsh w8, [x2]; add w0, w8, #1: the number was stored on the way, and then the sum.
        assert_eq!([&[0x7900_0048, 0x79c0_0048, 0x1100_0500][..], &[0x0b08_0508, 0x7900_0048, 0x79c0_0048, 0x1100_0500]].map(|words| told(0x7940_0028, words, 2, true)), [Some(true), None]);
        // add w9, w8, w8, lsl #1; sxth w9, w9; udiv w0, w8, w9: the program has the number without a sign, and three times it with one. And without the extension, or with the sum loaded with its sign.
        let taken = [&[0x0b08_0509, 0x1300_3d29, 0x1ac9_0900][..], &[0x0b08_0509, 0x1ac9_0900], &[0x0b08_0509, 0x7900_0049, 0x79c0_0049, 0x1ac9_0900]];
        assert_eq!(taken.map(|words| told(0x7940_0028, words, 2, true)), [None, Some(false), None]);
        // One that takes the number itself with a sign still tells: add w9, w8, w8, lsl #1; sxth w9, w9; sxth w8, w8; sdiv w0, w8, w9
        assert_eq!(told(0x7940_0028, &[0x0b08_0509, 0x1300_3d29, 0x1300_3d08, 0x1ac9_0d00], 2, true), Some(true));
    }

    /// `(a - b) as u32 / 2` says nothing of an `a` of -300, and `now.wrapping_sub(then) as i32 / 7` nothing of a `now` of 4000000123.
    #[test]
    fn a_sign_that_was_told_of_a_sum_is_not_that_of_its_numbers() {
        // ldr w8, [x1]; ldr w9, [x2]; the words; and for the number of the first load: its sign, and whether that is its own
        let told = |words: &[u32]| {
            let mut spec: Vec<(u32, &[(u8, u64)])> = vec![(0xb940_0028, &[(1, 0x9000), (2, 0xa000)]), (0xb940_0049, &[(8, 0xffff_fed4)])];
            spec.extend(words.iter().map(|w| (*w, &[(9, 7u64)][..])));
            spec.push((NOP, &[]));
            let w = win(&spec);
            let t = trace_back(&w, spec.len() - 1, &[Live { reg: X(0), lo: 0, hi: 4 }]);
            let of = t.inputs.iter().find(|i| i.addr == 0x9000).unwrap_or_else(|| panic!("{t:?}"));
            // All of the word is asked about: a shift to the right has no use for its lowest bit.
            let (signs, bits) = (Signs::of(&w, &t), Whence::Memory(bits_of(&input(0x9000, 4, of.at))));
            (signs.signed_by(of.at, &bits, false), signs.is_own(of.at, &bits, false))
        };
        // sub w8, w9, w8; and then lsr and asr w0, w8, #1, sdiv w0, w8, w9
        assert_eq!([0x5301_7d00, 0x1301_7d00, 0x1ac9_0d00].map(|w| told(&[0x4b08_0128, w])), [(Some(false), false), (Some(true), false), (Some(true), false)]);
        // The same of the number itself, and of it as it was stored on the way: str w8, [x2]; ldrsw x8, [x2]; add w0, w8, #1
        assert_eq!([0x5301_7d00, 0x1301_7d00, 0x1ac9_0d00].map(|w| told(&[w])), [(Some(false), true), (Some(true), true), (Some(true), true)]);
        assert_eq!(told(&[0xb900_0048, 0xb980_0048, 0x1100_0500]), (Some(true), true));
        // mov w8, #-5; with sub w8, w9, w8 and without; sdiv w0, w8, w9: one of the code's
        let own = |spec: &[(u32, &[(u8, u64)])]| {
            let w = win(spec);
            let t = trace_back(&w, spec.len() - 1, &[Live { reg: X(0), lo: 0, hi: 4 }]);
            Signs::of(&w, &t).is_own(0, &Whence::Step(0), false)
        };
        assert!(own(&[(0x1280_0088, &[(9, 5)]), (0x1ac9_0d00, &[(8, 0xffff_fffb)]), (NOP, &[])]));
        assert!(!own(&[(0x1280_0088, &[(9, 5)]), (0x4b08_0128, &[(8, 0xffff_fffb)]), (0x1ac9_0d00, &[(8, 10)]), (NOP, &[])]));
    }

    #[test]
    fn a_number_that_was_turned_back_was_made_before_it_was_turned() {
        // ldr w8, [x1]; add w8, w8, #21; rev w8, w8; rev w0, w8, of which the lowest two bytes are asked for: 7573 of 70000021
        let of = |more: &[(u32, u64)]| {
            let mut spec = vec![(0xb940_0028, (1, 0x9000)), (0x1100_5508, (8, 70_000_000)), (0x5ac0_0908, (8, 70_000_021)), (0x5ac0_0900, (8, 0x951d_2c04)), (NOP, (0, 70_000_021))];
            for (word, left) in more { spec.last_mut().unwrap().0 = *word; spec.push((NOP, (0, *left))); }
            let spec: Vec<(u32, [(u8, u64); 1])> = spec.into_iter().map(|(word, x)| (word, [x])).collect();
            let w = win(&spec.iter().map(|(word, x)| (*word, &x[..])).collect::<Vec<_>>());
            maker(&w, &trace_bits(&w, w.len() - 1, 0, low(if more.is_empty() { 16 } else { 32 })))
        };
        assert_eq!(of(&[]), Some(1));
        // Of the lowest 13 bits the sum is not the maker, whatever comes after the turn.
        let w = win(&[(0xb940_0028, &[(1, 0x9000)][..]), (0x1100_5508, &[(8, 70_000_000)]), (0x5ac0_0908, &[(8, 70_000_021)]), (0x5ac0_0900, &[(8, 0x951d_2c04)]), (NOP, &[(0, 70_000_021)])]);
        assert_ne!(maker(&w, &trace_bits(&w, w.len() - 1, 0, low(13))), Some(1));
        // and w0, w0, #0xffff, and and w0, w0, #0xff: the mask made the 7573, or the 149, of the longer number.
        assert_eq!([of(&[(0x1200_3c00, 7573)]), of(&[(0x1200_1c00, 149)])], [Some(4), Some(4)]);
    }

    #[test]
    fn a_number_that_was_turned_round_is_its_bytes_in_its_own_order() {
        // ldr w8, [x1] of the bytes 0, 0, 1, 44; rev w8, w8; and then the rest
        let win_of = |load: u32, round: u32, more: &[u32]| {
            let mut spec: Vec<(u32, &[(u8, u64)])> = vec![(load, &[(1, 0x9000)]), (round, &[(8, 0x2c01_0000)])];
            spec.extend(more.iter().map(|w| (*w, &[(8, 300u64)][..])));
            spec.push((NOP, &[]));
            win(&spec)
        };
        let places = |w: &[Step], bits| turned(w, w.len() - 1, 8, bits).map(|of| of.iter().map(|i| (i.addr - 0x9000, i.size)).collect::<Vec<_>>());
        assert_eq!(places(&win_of(0xb940_0028, 0x5ac0_0908, &[]), low(32)), Some(vec![(0, 1), (1, 1), (2, 1), (3, 1)]));
        // ldrh w8, [x1]; rev w8, w8; lsr w8, w8, #16; and rev16 w8, w8: two bytes, and zeros above them
        assert_eq!(places(&win_of(0x7940_0028, 0x5ac0_0908, &[0x5310_7d08]), low(32)), Some(vec![(0, 1), (1, 1)]));
        assert_eq!(places(&win_of(0x7940_0028, 0x5ac0_0508, &[]), low(16)), Some(vec![(0, 1), (1, 1)]));
        // and w8, w8, #0xffffff, and sbfx w8, w8, #0, #24: the three bytes that are left of it
        for cut in [0x1200_5d08, 0x1300_5d08] { assert_eq!(places(&win_of(0xb940_0028, 0x5ac0_0908, &[cut]), low(32)), Some(vec![(1, 1), (2, 1), (3, 1)]), "{cut:#x}"); }
        // Turned round twice it is in order again, a word that was loaded is one, and one that something was added to is another number.
        assert_eq!(places(&win_of(0xb940_0028, 0x5ac0_0908, &[0x5ac0_0908]), low(32)), None);
        assert_eq!(places(&win_of(0xb940_0028, NOP, &[]), low(32)), None);
        let w = win_of(0xb940_0028, 0x5ac0_0908, &[0x1100_0508]);
        assert_eq!(places(&w, low(32)), None);
        // It is an operand of the addition, 300 and not the word.
        let t = trace_bits(&w, 3, 8, low(32));
        let joined = turned_operands(&w, &t);
        assert_eq!(joined.iter().map(|j| (j.at, j.reg, j.bits, &j.of, j.places().len())).collect::<Vec<_>>(), [(2, 8, 0xffff_ffff, &t.inputs, 4)]);
        // ldrh w8, [x1] of 0x20 and 0xb9; rev w8, w8; lsr w8, w8, #13; and w8, w8, #0xfff8: 8 times 185, which are 13 bits of 8377, and none of 47392.
        let w = win(&[(0x7940_0028, &[(1, 0x9000)]), (0x5ac0_0908, &[(8, 0xb920)]), (0x530d_7d08, &[(8, 0x20b9_0000)]), (0x121d_3108, &[(8, 0x105c8)]), (NOP, &[(8, 1480)])]);
        let joined = turned_operands(&w, &trace_bits(&w, 4, 8, low(16)));
        assert_eq!(joined.iter().map(|j| (j.at, j.reg, j.bits, j.places().iter().map(|i| i.addr).collect::<Vec<_>>())).collect::<Vec<_>>(), [(2, 8, 0xffff_0000, vec![0x9000, 0x9001])]);
    }
}
