//! Numbers that a program read from a text before it calculated with them.
//!
//! In a text a number is its digits, and a trace that goes back to memory ends at those: at the character `3`, which is 51, where the program calculated with 3. A step
//! has a number of a text where what it left is a sum of bytes that lie there as digits, each times its own power of ten and less its own `'0'`. That is how a number is
//! read, whoever reads it, and it tells one from a sum of digits, from a digit of another base, and from a number that is the same by chance.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use crate::a64::{decode, effective_address, lane_move, writes_back, Addr, Insn, Reg};
use crate::bits::{holds, logical_immediate, low};
use crate::explain::{computes_x, laid_out, Step};
use crate::slice::{destination, memory_effect, Input, names, result, sign_extended_width, width_of, written_otherwise, written_v, Effect};

/// How many steps are looked at, all in all, to say what the numbers of a trace are made of.
const LOOKS: usize = 4_000_000;
/// How many registers are asked about one inside another. What lies further back is asked about first, so that a long calculation needs no more of the stack.
const DEPTH: usize = 24;
/// How far above the stack pointer the stack can go.
const STACK_MAX: u64 = 8 << 20;
/// The most digits that a number has whose sum still fits: one that was read into too few bits can have more than any register holds.
const DIGITS: usize = 36;

/// Bytes of memory that have a number of a text: its digits, the first of them first, each with the step that loaded it. `neg`: the step had the number below 0. `abs` is what
/// the digits spell, of which a register that is too small has only the lowest bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Digits { pub neg: bool, pub abs: u128, pub of: Vec<(u64, usize)> }

/// What a register had: `own`, and each byte of memory so many times, and `cut`, some of the bits of a word of it. True of its lowest `bits`. `stack`: `own` is a place
/// on the stack.
#[derive(Clone, Debug)]
pub struct Sum { own: i128, of: BTreeMap<u64, Byte>, cut: Vec<Cut>, stack: bool, bits: u32 }

/// `width` bits of memory, so many times, which are the number `value`. `first`: the first of them, counted from address 0. `at`: the step that loaded them.
#[derive(Clone, Copy, Debug)]
struct Cut { first: u64, width: u32, times: i128, value: u64, at: usize }

#[derive(Clone, Copy, Debug)]
struct Byte { times: i128, value: u8, at: usize }

impl Sum {
    fn number(own: i128) -> Sum { Sum { own, of: BTreeMap::new(), cut: Vec::new(), stack: false, bits: 64 } }

    fn on_the_stack(at: u64) -> Sum { Sum { stack: true, ..Sum::number(at.into()) } }

    /// Whether nothing in memory went into it.
    fn is_own(&self) -> bool { self.of.is_empty() && self.cut.is_empty() }

    /// The `value` of so many bytes of memory from `addr` on, which step `at` loaded.
    fn loaded(addr: u64, size: u64, value: u64, at: usize) -> Sum {
        let byte = |i: u64| (addr.wrapping_add(i), Byte { times: 1 << (8 * i), value: (value >> (8 * i)) as u8, at });
        Sum { of: (0..size).map(byte).collect(), ..Sum::number(0) }
    }

    fn value(&self) -> Option<i128> {
        let parts = self.of.values().map(|b| (b.times, b.value.into())).chain(self.cut.iter().map(|c| (c.times, c.value)));
        parts.into_iter().try_fold(self.own, |sum, (times, value): (i128, u64)| sum.checked_add(times.checked_mul(value.into())?))
    }

    /// With so many times `other` added.
    fn plus(mut self, other: &Sum, times: i128) -> Option<Sum> {
        self.own = self.own.checked_add(other.own.checked_mul(times)?)?;
        for (&addr, b) in &other.of {
            let have = self.of.entry(addr).or_insert(Byte { times: 0, ..*b });
            have.times = have.times.checked_add(b.times.checked_mul(times)?)?;
        }
        self.of.retain(|_, b| b.times != 0);
        for c in &other.cut { self.cut.push(Cut { times: c.times.checked_mul(times)?, ..*c }); }
        self.stack |= other.stack;
        self.bits = self.bits.min(other.bits);
        Some(self)
    }

    fn times(&self, times: i128) -> Option<Sum> { Sum::number(0).plus(self, times) }

    /// Where it is a word as memory has it: how many bytes.
    fn word(&self) -> Option<u32> {
        let first = *self.of.keys().next()?;
        let is = |(i, (&addr, b)): (usize, (&u64, &Byte))| i < 8 && addr == first.wrapping_add(i as u64) && b.times == 1 << (8 * i);
        (self.own == 0 && self.cut.is_empty() && self.of.iter().enumerate().all(is)).then_some(self.of.len() as u32)
    }

    /// Bits `first` to `first + width - 1` of a register with `value`, as the lowest of another.
    fn part(&self, value: u64, first: u32, width: u32) -> Option<Sum> {
        if let Some(bytes) = self.word().filter(|_| first.is_multiple_of(8) && width.is_multiple_of(8)) {
            let of = self.of.iter().skip(first as usize / 8).take(width as usize / 8).map(|(&addr, b)| (addr, Byte { times: b.times >> first, ..*b })).collect();
            return (first < 8 * bytes).then_some(Sum { of, ..Sum::number(0) });
        }
        // What was left out was 0.
        if first == 0 && value & !low(width) == 0 { return Some(self.clone()); }
        // Some bits of what memory has.
        let place = match (self.word(), self.cut.as_slice()) {
            (Some(bytes), _) if first < 8 * bytes => self.of.iter().next().map(|(addr, b)| (8 * addr, 8 * bytes, b.at)),
            (None, &[c]) if self.own == 0 && self.of.is_empty() && c.times == 1 && first < c.width => Some((c.first, c.width, c.at)),
            _ => None,
        };
        if let Some((from, width_of, at)) = place {
            let width = width.min(width_of - first);
            return Some(Sum { cut: vec![Cut { first: from + u64::from(first), width, times: 1, value: value >> first & low(width), at }], ..Sum::number(0) });
        }
        // One of the numbers that a register has beside each other: of what was added, neither what lies below it nor what lies above.
        if let Some(one) = self.beside(value, first, width) { return Some(one); }
        // Or a copy of the sign, or it lies above what is known of it from here on.
        (first == 0).then(|| Sum { bits: self.bits.min(width), ..self.clone() })
    }

    fn beside(&self, value: u64, first: u32, width: u32) -> Option<Sum> {
        if first + width > self.bits { return None; }
        let is_up = |times: i128, by: u32| times & ((1 << by) - 1) == 0;
        let is = |times: i128| is_up(times, first) && !is_up(times, first + width);
        let is_below = |times: i128| !is_up(times, first);
        let part = |is: &dyn Fn(i128) -> bool, down: u32| Sum {
            of: self.of.iter().filter(|(_, b)| is(b.times)).map(|(&addr, b)| (addr, Byte { times: b.times >> down, ..*b })).collect(),
            cut: self.cut.iter().filter(|c| is(c.times)).map(|c| Cut { times: c.times >> down, ..*c }).collect(),
            ..Sum::number(0)
        };
        // What was added to each beside memory: none of them went over its own bits.
        let own = |sum: Sum, has: u64, width: u32| {
            let (without, has) = (sum.value()?, i128::from(has));
            let all = 1i128 << width;
            let own = [has, has - all].into_iter().map(|has| has - without).min_by_key(|own| own.abs()).filter(|own| own.abs() < all)?;
            Some(Sum { own, bits: if own == has - without { 64 } else { width }, ..sum })
        };
        if first > 0 { own(part(&is_below, 0), value & low(first), first)?; }
        own(part(&is, first), value >> first & low(width), width)
    }

    /// The digit whose character it is.
    fn digit(&self) -> Option<Sum> {
        let is = self.own == 0 && self.cut.is_empty() && self.of.len() == 1 && self.of.values().all(|b| b.times == 1 && b.value.is_ascii_digit());
        is.then(|| Sum { own: -i128::from(b'0'), ..self.clone() })
    }

    /// With the number that a step left in its register, of `width` bits and zeros above them. `None` where it is not that.
    fn left_as(self, left: u64, width: u32) -> Option<Sum> {
        let value = self.value()?;
        if value as u64 == left { return Some(Sum { bits: 64, ..self }); }
        let bits = width.min(self.bits);
        ((value as u64 ^ left) & low(bits) == 0).then_some(Sum { bits, ..self })
    }

    /// The digits that it is the number of. The bytes between them are for the caller to judge.
    fn digits(&self) -> Option<Digits> {
        // The last four bits of a digit's character are the digit, but those of one byte alone are no reason to call it one.
        let four = self.cut.iter().map(|c| (c.first % 8 == 0 && c.width == 4 && c.value < 10).then_some((c.first / 8, c.times, c.at, 0)));
        let whole = self.of.iter().map(|(&addr, b)| b.value.is_ascii_digit().then_some((addr, b.times, b.at, i128::from(b'0'))));
        let mut each = whole.chain(four).collect::<Option<Vec<_>>>().filter(|each| (1 + usize::from(!self.cut.is_empty())..=DIGITS).contains(&each.len()))?;
        each.sort_unstable();
        let neg = each.last()?.1 == -1;
        let sign = if neg { -1 } else { 1 };
        let (mut ten, mut zeros) = (sign, 0i128);
        for (_, times, _, zero) in each.iter().rev() {
            if *times != ten { return None; }
            zeros += ten * zero;
            ten = ten.checked_mul(10)?;
        }
        let abs = u128::try_from(self.value()? * sign).ok()?;
        (self.own == -zeros).then(|| Digits { neg, abs, of: each.iter().map(|&(addr, _, at, _)| (addr, at)).collect() })
    }

    /// Whether what came from memory is `parts`, each so many times and all of it: bits of memory, counted from address 0, or of a number of a text (`Reader::with`), with
    /// the number that they are.
    pub fn is_made_of(&self, parts: &[(Range<u64>, u64)]) -> bool {
        let bits = self.of.iter().map(|(&addr, b)| (8 * addr, 8, b.times, u64::from(b.value))).chain(self.cut.iter().map(|c| (c.first, c.width, c.times, c.value)));
        let mut each: Vec<(Option<i128>, u64)> = vec![(None, 0); parts.len()];
        for (first, width, times, value) in bits {
            if value == 0 { continue; }
            // What the byte or the word has above those bits was added as well.
            let is_in = |part: &Range<u64>| part.contains(&first) && first - part.start < 64 && (first + u64::from(width) <= part.end || value >> (part.end - first) == 0);
            let Some(i) = parts.iter().position(|(part, _)| is_in(part)) else { return false };
            let up = (first - parts[i].0.start) as u32;
            let (so_many, has) = &mut each[i];
            if times & ((1 << up) - 1) != 0 || so_many.is_some_and(|so_many| so_many != times >> up) { return false; }
            (*so_many, *has) = (Some(times >> up), *has | value << up);
        }
        each.iter().zip(parts).all(|((_, has), (_, number))| has == number)
    }
}

/// The address of an entry: `sum` without the place that the array is at, which was loaded from `pointer` where that is given.
pub struct Place { pub sum: Sum, pub pointer: Option<u64>, pub in_code: bool }

impl Place {
    /// Where the array is, as the code has it, which is the same for each of its entries.
    pub fn at(&self) -> i128 { self.sum.own }
}

/// What the load of `input` read there, as a number, all of the bytes that it is in.
pub fn read_by(steps: &[Step], input: &Input) -> Option<u64> {
    let step = &steps[input.at];
    let insn = decode(step.word);
    let (Insn::Load { regs, .. }, to) = (&insn, effective_address(&insn, &step.x)?) else { return None };
    let has = |(reg, by, size): (Reg, u64, u64)| match reg { Reg::X(r) if r != 31 && to + by <= input.addr && input.addr + input.size <= to + by + size => Some((r, to + by)), _ => None };
    let (r, from) = laid_out(regs).into_iter().find_map(has)?;
    Some(steps.get(input.at + 1)?.x[usize::from(r)] >> (8 * (input.addr - from)) & low(8 * input.size as u32))
}

/// What the registers and the memory of a window were made of.
pub struct Reader<'a> { steps: &'a [Step], numbers: HashMap<usize, u64>, had: HashMap<(usize, u8), Option<Sum>>, looks: usize, depth: usize, far: Option<(usize, u8)> }

impl<'a> Reader<'a> {
    pub fn new(steps: &'a [Step]) -> Self { Self::with(steps, HashMap::new()) }

    /// One to which what the steps `numbers` left is a number as if memory had it, each at the bit that is given.
    pub fn with(steps: &'a [Step], numbers: HashMap<usize, u64>) -> Self { Reader { steps, numbers, had: HashMap::new(), looks: 0, depth: 0, far: None } }

    /// What `ask` says, with every register that lay too far back for it asked about before it is asked again.
    fn ask<T>(&mut self, ask: impl Fn(&mut Self) -> Option<T>) -> Option<T> {
        loop {
            let said = ask(self);
            let Some(far) = self.far.take() else { return said };
            let mut far = vec![far];
            while let Some(&(i, r)) = far.last() {
                self.register(i, r);
                match self.far.take() { Some(further) => far.push(further), None => { far.pop(); } }
            }
        }
    }

    /// The number of a text that step `i` left in its register, all of it.
    pub fn left(&mut self, i: usize) -> Option<Digits> {
        let word = self.steps[i].word;
        self.held(i + 1, destination(word)?, width_of(word))
    }

    /// Whether step `i` added a digit of a text to a multiple of ten, for one of which `left` found no number: the 480, the ten or a copy of a digit was in memory when the window began.
    pub fn goes_on(&mut self, i: usize) -> bool {
        let (word, x) = (self.steps[i].word, self.steps[i].x);
        // add and sub of two registers, and madd
        let by: &[u32] = match word >> 24 & 0x1f { 0b0_1011 => &[5, 16], 0b1_1011 => &[10], _ => return false };
        let (Some(rd), Some(left)) = (destination(word), result(self.steps, i)) else { return false };
        let is_digits = |sum: &Sum| sum.cut.is_empty() && !sum.of.is_empty() && sum.of.values().all(|b| b.value.is_ascii_digit());
        // A sum of digits, as of an ISBN, is no number of a text: in one each of them is there 1, 10, 100 times and so on.
        if let Some(sum) = self.ask(|reader| reader.register(i + 1, rd)).filter(is_digits) {
            let mut times: Vec<i128> = sum.of.values().map(|b| b.times.abs()).collect();
            times.sort_unstable();
            if !times.iter().zip(std::iter::successors(Some(1i128), |ten| ten.checked_mul(10))).all(|(a, b)| *a == b) { return false; }
        }
        let bits = low(8 * width_of(word) as u32);
        by.iter().map(|at| (word >> at & 31) as u8).any(|r| {
            if !self.ask(|reader| reader.register(i, r)).is_some_and(|sum| sum.own == -48 && sum.of.len() == 1 && is_digits(&sum)) { return false; }
            let digit = x[usize::from(r)];
            let rest = bits & if word >> 30 & 1 == 1 { left.wrapping_add(digit) } else { left.wrapping_sub(digit) };
            [rest, rest.wrapping_neg() & bits].iter().any(|n| *n != 0 && n % 10 == 0)
        })
    }

    /// The number of a text that is in the lowest `size` bytes of register `r` just before step `i`. They have all of it, or what a calculation in as many bits left of it: where a
    /// register had more of it than they have, the number was in that one.
    pub fn held(&mut self, i: usize, r: u8, size: u64) -> Option<Digits> {
        let bits = 8 * size as u32;
        let sum = self.ask(|reader| reader.register(i, r)).filter(|sum| sum.bits >= bits)?;
        let (digits, value) = (sum.digits()?, sum.value()?);
        let fits = value >= -(1 << (bits - 1)) && value < 1 << bits;
        let of: Vec<u64> = digits.of.iter().map(|d| d.0).collect();
        ((fits || !self.had_number(&of, bits)) && self.is_one(&of)).then_some(digits)
    }

    /// Whether the digits at `of` are those of one number, where something lies between them: three after each such place, as in `1,234`, and no register had those three as a
    /// number, as one has of the seconds and thousandths of `12,345`.
    fn is_one(&self, of: &[u64]) -> bool { of.chunk_by(|a, b| a + 1 == *b).skip(1).all(|group| group.len() == 3 && !self.had_number(group, 0)) }

    /// Whether one of the registers that were asked about had the number of the digits at `of`, in more than so many bits.
    fn had_number(&self, of: &[u64], bits: u32) -> bool {
        let is = |sum: &Sum| sum.bits > bits && sum.of.len() + sum.cut.len() == of.len() && sum.digits().is_some_and(|d| d.of.iter().map(|d| d.0).eq(of.iter().copied()));
        self.had.values().flatten().any(is)
    }

    /// The address that the load at step `i` read.
    pub fn address(&mut self, i: usize) -> Option<Sum> { self.ask(|reader| reader.address_of(i)) }

    fn address_of(&mut self, i: usize) -> Option<Sum> {
        let step = &self.steps[i];
        let insn = decode(step.word);
        let Insn::Load { base, addr, .. } = &insn else { return None };
        let from = if *base == 31 { Sum::on_the_stack(step.x[31]) } else { self.operand(i, *base, 64)? };
        let own = |by: i64| from.clone().plus(&Sum::number(by.into()), 1);
        let sum = match *addr {
            Addr::Imm(by) | Addr::PreIndex(by) => own(by)?,
            Addr::PostIndex(_) => own(0)?,
            Addr::Reg { rm, shift, extend } => {
                let value = if rm == 31 { 0 } else { step.x[usize::from(rm)] };
                let by = if extend & 1 == 1 { self.operand(i, rm, 64)? } else { self.extended(i, rm, 32, value, extend >> 2 == 1, 64)? };
                from.plus(&by, 1 << shift)?
            }
        };
        (sum.value()? as u64 == effective_address(&insn, &step.x)?).then_some(sum)
    }

    /// The same address, where it is a place on the stack or in `code` with something from memory added to it, as that of an array's entry is. The place can have been kept in
    /// memory itself.
    pub fn entry(&mut self, i: usize, code: &Range<u64>) -> Option<Place> {
        let mut sum = self.address(i)?;
        let sp = self.steps[i].x[31];
        let (mut pointer, mut in_code) = (None, false);
        if !sum.stack {
            let word = |&at: &u64| (0..8).try_fold(0, |v, k| sum.of.get(&at.wrapping_add(k)).filter(|b| b.times == 1 << (8 * k)).map(|b| v | u64::from(b.value) << (8 * k)));
            let is_place = |v: &u64| (sp..sp.saturating_add(STACK_MAX)).contains(v) || code.contains(v);
            let (at, place) = sum.of.keys().find_map(|at| word(at).filter(is_place).map(|v| (*at, v)))?;
            sum.of.retain(|addr, _| !(at..at + 8).contains(addr));
            sum.own += i128::from(place);
            (pointer, in_code) = (Some(at), code.contains(&place));
        }
        (!sum.is_own()).then_some(Place { sum, pointer, in_code })
    }

    /// The address in register `r` just before step `i`.
    pub fn pointer(&mut self, i: usize, r: u8) -> Option<Sum> { self.ask(|reader| reader.operand(i, r, 64)) }

    /// The lowest `own` bits of register `r`, which has `value`, extended to `width`.
    fn extended(&mut self, i: usize, r: u8, own: u32, value: u64, signed: bool, width: u32) -> Option<Sum> {
        let part = self.operand(i, r, own.min(width))?.part(value, 0, own.min(width))?;
        let extended = if own >= width { value } else if signed { sext(value, own) } else { value & low(own) };
        part.left_as(extended, width).filter(|part| part.bits >= width)
    }

    /// Register `r` just before step `i`.
    fn register(&mut self, i: usize, r: u8) -> Option<Sum> {
        if r == 31 { return Some(Sum::number(0)); }
        if self.far.is_some() { return None; }
        let mut from = i;
        while from > 0 {
            from -= 1;
            self.looks += 1;
            if self.looks > LOOKS { return None; }
            let (step, next) = (&self.steps[from], self.steps.get(from + 1)?);
            if !names(step.word, r) && next.x[usize::from(r)] == step.x[usize::from(r)] { continue; }
            let insn = decode(step.word);
            let is = match &insn {
                Insn::Load { base, .. } | Insn::Store { base, .. } if writes_back(&insn) && *base == r => return None,
                Insn::Load { regs, .. } => regs.iter().any(|(reg, _)| *reg == Reg::X(r)),
                Insn::Store { .. } => false,
                Insn::Mov { rd, .. } => *rd == Reg::X(r),
                Insn::Other => {
                    if lane_move(step.word).is_some_and(|m| m.rd == Reg::X(r)) { return None; }
                    let computes = computes_x(step.word, r);
                    if !computes && written_otherwise(self.steps, from, r) { return None; }
                    computes
                }
            };
            if !is { continue; }
            if let Some(&first) = self.numbers.get(&from) { return Some(Sum { cut: vec![Cut { first, width: 8 * width_of(step.word) as u32, times: 1, value: next.x[usize::from(r)], at: from }], ..Sum::number(0) }); }
            if let Some(had) = self.had.get(&(from, r)) { return had.clone(); }
            if self.depth == DEPTH { self.far = Some((from + 1, r)); return None; }
            self.depth += 1;
            let made = self.made(from, r, &insn).and_then(|(sum, width)| sum.left_as(next.x[usize::from(r)], width));
            self.depth -= 1;
            // What was too far back is not known yet.
            if self.far.is_none() { self.had.insert((from, r), made.clone()); }
            return made;
        }
        // The frame pointer of a function that began before.
        (r == 29).then(|| Sum::on_the_stack(self.steps[i].x[29]))
    }

    /// Register `r` as an operand of `width` bits of step `i`. One of the code's own is below 0 where its last bit is set: what is added is then taken away.
    fn operand(&mut self, i: usize, r: u8, width: u32) -> Option<Sum> {
        let sum = self.register(i, r).filter(|sum| sum.bits >= width)?;
        if !sum.is_own() || sum.stack { return Some(sum); }
        let own = sum.own as u64 & low(width);
        Some(Sum::number(if own >> (width - 1) == 1 { i128::from(own) - (1 << width) } else { own.into() }))
    }

    /// What step `i`, `insn`, made register `r` of, and in how many bits.
    fn made(&mut self, i: usize, r: u8, insn: &Insn) -> Option<(Sum, u32)> {
        let step = &self.steps[i];
        let w = step.word;
        match insn {
            Insn::Load { regs, .. } => {
                let (_, offset, bytes) = laid_out(regs).into_iter().find(|&(reg, ..)| reg == Reg::X(r))?;
                let value = self.steps[i + 1].x[usize::from(r)] & low(8 * bytes as u32);
                let addr = effective_address(insn, &step.x)?.wrapping_add(offset);
                // The register has the sign of what was loaded above it, or zeros.
                Some((self.memory(i, addr, bytes, value, i)?, sign_extended_width(w).map_or(64, |width| 8 * width as u32)))
            }
            Insn::Mov { rm: Reg::X(31), bytes: 8, .. } => Some((Sum::on_the_stack(step.x[31]), 64)),
            Insn::Mov { rm: Reg::X(rm), bytes, .. } if *rm != 31 => {
                let width = 8 * u32::from(*bytes);
                Some((self.register(i, *rm)?.part(step.x[usize::from(*rm)], 0, width)?, width))
            }
            Insn::Other => self.calculated(i).map(|sum| (sum, 8 * width_of(w) as u32)),
            _ => None,
        }
    }

    /// So many bytes at `addr` just before step `i`, where step `at` loaded `value` from there.
    fn memory(&mut self, mut i: usize, addr: u64, size: u64, value: u64, at: usize) -> Option<Sum> {
        while i > 0 {
            i -= 1;
            self.looks += 1;
            if self.looks > LOOKS { return None; }
            let step = &self.steps[i];
            // Loads and stores, `dc zva` and `svc` are the only ones that write memory.
            if step.word >> 25 & 5 != 4 && step.word >> 24 & 0xff != 0xd5 && step.word >> 24 & 0xff != 0xd4 { continue; }
            let meets = |lo: u64, hi: u64| lo < addr.saturating_add(size) && addr < hi;
            match decode(step.word) {
                ref insn @ Insn::Store { ref regs, .. } => {
                    let to = effective_address(insn, &step.x)?;
                    let (mut sum, mut left) = (Sum::number(0), vec![(addr, addr + size)]);
                    for (reg, offset, bytes) in laid_out(regs) {
                        let (from, end) = (to.wrapping_add(offset), to.wrapping_add(offset).saturating_add(bytes));
                        if !meets(from, end) { continue; }
                        let (lo, hi) = (from.max(addr), end.min(addr + size));
                        let (first, bits, up) = (8 * (lo - from) as u32, 8 * (hi - lo) as u32, 8 * (lo - addr) as u32);
                        let has = value >> up & low(bits);
                        let part = match reg {
                            Reg::X(31) => Sum::number(0),
                            Reg::X(r) => self.register(i, r)?.part(step.x[usize::from(r)], first, bits)?,
                            Reg::V(v) => self.block(i, v, lo - from, hi - lo, has, at)?,
                        };
                        if (lo, hi) == (addr, addr + size) { return Some(part); }
                        sum = sum.plus(&part.left_as(has, 64).filter(|part| part.bits == 64)?, 1 << up)?;
                        left = left.into_iter().flat_map(|(from, to)| [(from, to.min(lo)), (from.max(hi), to)]).filter(|(from, to)| from < to).collect();
                    }
                    if left == [(addr, addr + size)] { continue; }
                    // What this store left as it was, an older one wrote.
                    for (lo, hi) in left {
                        let (bits, up) = (8 * (hi - lo) as u32, 8 * (lo - addr) as u32);
                        let has = value >> up & low(bits);
                        let part = self.memory(i, lo, hi - lo, has, at)?;
                        sum = sum.plus(&part.left_as(has, 64).filter(|part| part.bits == 64)?, 1 << up)?;
                    }
                    return Some(sum);
                }
                Insn::Load { .. } | Insn::Mov { .. } => {}
                Insn::Other => match memory_effect(step, self.steps.get(i + 1)) {
                    Effect::Nothing => {}
                    Effect::Wrote(lo, hi) | Effect::MayHave(lo, hi) => if meets(lo, hi) { return None; },
                    Effect::Anywhere => return None,
                },
            }
        }
        Some(Sum::loaded(addr, size, value, at))
    }

    /// The bytes from `lo` on of SIMD&FP register `v` just before step `i`, one that copied a block.
    fn block(&mut self, mut i: usize, mut v: u8, lo: u64, size: u64, value: u64, at: usize) -> Option<Sum> {
        while i > 0 {
            i -= 1;
            self.looks += 1;
            if self.looks > LOOKS { return None; }
            let step = &self.steps[i];
            match decode(step.word) {
                ref insn @ Insn::Load { ref regs, .. } => if let Some((_, offset, bytes)) = laid_out(regs).into_iter().find(|&(reg, ..)| reg == Reg::V(v)) {
                    let addr = effective_address(insn, &step.x)?.wrapping_add(offset + lo);
                    return if lo + size <= bytes { self.memory(i, addr, size, value, at) } else { None };
                },
                Insn::Mov { rd: Reg::V(rd), rm, bytes } if rd == v => match rm { Reg::V(rm) if lo + size <= bytes.into() => v = rm, _ => return None },
                Insn::Other if written_v(step.word, v) != 0 => return None,
                _ => {}
            }
        }
        None
    }

    /// What an instruction of integer arithmetic made of its registers.
    fn calculated(&mut self, i: usize) -> Option<Sum> {
        let (w, x) = (self.steps[i].word, &self.steps[i].x);
        let width = 8 * width_of(w) as u32;
        let (rn, rm, ra) = ((w >> 5 & 31) as u8, (w >> 16 & 31) as u8, (w >> 10 & 31) as u8);
        let in_width = |r: u8| if r == 31 { 0 } else { x[usize::from(r)] & low(width) };
        let taken = if w >> 30 & 1 == 1 { -1 } else { 1 };
        let left = result(self.steps, i)?;
        match w >> 23 & 0x3f {
            // adr and adrp
            0b10_0000 | 0b10_0001 => Some(Sum::number(left.into())),
            // add and sub of a number of its own
            0b10_0010 if rn == 31 => Some(Sum::on_the_stack(left)),
            0b10_0010 => {
                let own = i128::from(w >> 10 & 0xfff) << if w >> 22 & 1 == 1 { 12 } else { 0 };
                self.operand(i, rn, width)?.plus(&Sum::number(own), taken)
            }
            0b10_0100 => self.masked(i, rn, in_width(rn), logical_immediate(w) & low(width), left),
            // movz, movn, movk
            0b10_0101 => {
                if w >> 29 & 3 == 3 && !self.register(i, (w & 31) as u8)?.is_own() { return None; }
                Some(Sum::number(left.into()))
            }
            // sbfm and ubfm
            0b10_0110 if w >> 29 & 3 != 1 => {
                let (first, last) = (w >> 16 & 63, w >> 10 & 63);
                let (value, of) = (in_width(rn), self.operand(i, rn, if last < first { last + 1 } else { width.min(last + 1) })?);
                if last < first { of.part(value, 0, last + 1).filter(|_| value & !low(last + 1) == 0)?.times(1 << (width - first)) } else { of.part(value, first, last - first + 1) }
            }
            _ => match w >> 24 & 0x1f {
                0b0_1010 => {
                    let amount = w >> 10 & 63;
                    if w >> 21 & 7 != 0 { return None; }
                    let (a, b) = (self.register(i, rn)?, self.register(i, rm)?);
                    if a.is_own() && b.is_own() { return Some(Sum::number(left.into())); }
                    // An `orr` of two that have no bit in the same place adds them.
                    if w >> 29 & 3 == 1 && in_width(rn) & in_width(rm) << amount == 0 { return self.operand(i, rn, width)?.plus(&self.operand(i, rm, width)?, 1 << amount); }
                    if amount != 0 { return None; }
                    if b.is_own() { self.masked(i, rn, in_width(rn), in_width(rm), left) } else if a.is_own() { self.masked(i, rm, in_width(rm), in_width(rn), left) } else { None }
                }
                0b0_1011 if w >> 21 & 1 == 0 => {
                    let amount = w >> 10 & 63;
                    if amount != 0 && w >> 22 & 3 != 0 { return None; }
                    let (a, b) = (self.operand(i, rn, width)?, self.operand(i, rm, width)?);
                    a.plus(&b, taken.checked_mul(1 << amount)?)
                }
                // One of fewer bits, extended.
                0b0_1011 => {
                    let a = if rn == 31 { Sum::on_the_stack(x[31]) } else { self.operand(i, rn, width)? };
                    a.plus(&self.extended(i, rm, 8 << (w >> 13 & 3), in_width(rm), w >> 15 & 1 == 1, width)?, taken * (1 << (w >> 10 & 7)))
                }
                0b1_1011 => {
                    let taken = if w >> 15 & 1 == 1 { -1 } else { 1 };
                    let of = match w >> 21 & 7 { 0b000 => width, 0b001 | 0b101 => 32, _ => return None };
                    let signed = w >> 21 & 7 == 0b001;
                    let mut factor = |r: u8| {
                        let sum = self.operand(i, r, of)?;
                        // In a long product all of a number of 32 bits is read, by its sign or without.
                        let value = if r == 31 { 0 } else { x[usize::from(r)] & low(of) };
                        if of == width { Some(sum) } else { sum.left_as(if signed { sext(value, 32) } else { value }, 64).filter(|sum| sum.bits == 64) }
                    };
                    let (a, b) = (factor(rn)?, factor(rm)?);
                    let product = if b.is_own() { a.times(b.own)? } else if a.is_own() { b.times(a.own)? } else { return None };
                    self.operand(i, ra, width)?.plus(&product, taken)
                }
                // csel and its kin took one of the two.
                0b1_1010 if w >> 21 & 7 == 0b100 && w & 0x2000_0800 == 0 => {
                    if holds(w >> 12 & 15, self.steps[i].nzcv) { return self.operand(i, rn, width); }
                    let other = self.operand(i, rm, width)?;
                    match (w >> 30 & 1, w >> 10 & 1) { (0, 0) => Some(other), (0, _) => other.plus(&Sum::number(1), 1), (_, 1) => other.times(-1), _ => None }
                }
                // A shift to the left by a register.
                0b1_1010 if w & 0x7fe0_fc00 == 0x1ac0_2000 => {
                    let by = self.operand(i, rm, width).filter(Sum::is_own)?.own as u32 & (width - 1);
                    self.operand(i, rn, width)?.times(1 << by)
                }
                _ => None,
            },
        }
    }

    /// Register `r`, which has `value`, by a mask that left `left` of it: itself where that left it as it was, some of its bits, or a digit of its character.
    fn masked(&mut self, i: usize, r: u8, value: u64, mask: u64, left: u64) -> Option<Sum> {
        let sum = self.register(i, r)?;
        if sum.is_own() { return Some(Sum::number(left.into())); }
        if left == value { return Some(sum); }
        let and = matches!(self.steps[i].word >> 29 & 3, 0 | 3);
        if and { return if mask == low(mask.trailing_ones()) { sum.part(value, 0, mask.trailing_ones()) } else { None }; }
        // `b ^ 48` is what `b - 48` is for a digit.
        sum.digit().filter(|_| left == value.wrapping_sub(b'0'.into()) && mask == b'0'.into())
    }
}

/// The lowest `bits` of `v`, with their sign above them.
fn sext(v: u64, bits: u32) -> u64 { ((v << (64 - bits)) as i64 >> (64 - bits)) as u64 }

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `words` from the registers `x`, with the text at 0x1000, on what the few instructions that they are do.
    struct Ran { steps: Vec<Step> }

    const TEXT: u64 = 0x1000;

    fn ran(text: &[u8], words: &[u32]) -> Ran { ran_with(text, &[], words) }

    /// The same where memory has `there` from 0x2000 on, to which x2 points.
    fn ran_with(text: &[u8], there: &[u8], words: &[u32]) -> Ran {
        let mut x = [0u64; 32];
        (x[1], x[2], x[31]) = (TEXT, 0x2000, 0x8000);
        let mut memory: HashMap<u64, u8> = (0x2000..0x2400).chain(0x8000..0x8100).map(|at| (at, 0)).chain(text.iter().enumerate().map(|(i, &b)| (TEXT + i as u64, b))).chain(there.iter().enumerate().map(|(i, &b)| (0x2000 + i as u64, b))).collect();
        let mut steps = Vec::new();
        for (i, &word) in words.iter().enumerate() {
            steps.push(Step { pc: 0x100 + 4 * i as u64, word, x, nzcv: 0 });
            let insn = decode(word);
            let (rd, rn, rm, ra) = ((word & 31) as usize, (word >> 5 & 31) as usize, (word >> 16 & 31) as usize, (word >> 10 & 31) as usize);
            let of = |r: usize| if r == 31 { 0 } else { x[r] };
            let width = 8 * width_of(word) as u32;
            let imm = u64::from(word >> 10 & 0xfff);
            match &insn {
                Insn::Load { regs, .. } => { let at = effective_address(&insn, &x).unwrap(); let n = u64::from(regs[0].1); x[rd] = (0..n).fold(0, |v, i| v | u64::from(memory[&(at + i)]) << (8 * i)); }
                Insn::Store { regs, .. } => { let at = effective_address(&insn, &x).unwrap(); for i in 0..u64::from(regs[0].1) { memory.insert(at + i, (of(rd) >> (8 * i)) as u8); } }
                Insn::Mov { rm: Reg::X(m), bytes, .. } => x[rd] = x[usize::from(*m)] & low(8 * u32::from(*bytes)),
                _ => x[rd] = low(width) & match word >> 23 & 0x3f {
                    0b10_0010 => if word >> 30 & 1 == 1 { x[rn].wrapping_sub(imm) } else { x[rn].wrapping_add(imm) },
                    0b10_0100 => if word >> 29 & 3 == 0 { x[rn] & logical_immediate(word) } else { x[rn] ^ logical_immediate(word) },
                    0b10_0101 => u64::from(word >> 5 & 0xffff),
                    0b10_0110 => { let (r, s) = (word >> 16 & 63, word >> 10 & 63); if s < r { x[rn] << (width - r) } else { x[rn] >> r & low(s - r + 1) } }
                    _ if word >> 24 & 0x1f == 0b1_1011 => { let of_two = x[rn].wrapping_mul(x[rm]); if word >> 15 & 1 == 1 { of(ra).wrapping_sub(of_two) } else { of(ra).wrapping_add(of_two) } }
                    _ => { let b = of(rm) << (word >> 10 & 63); if word >> 30 & 1 == 1 { of(rn).wrapping_sub(b) } else { of(rn).wrapping_add(b) } }
                },
            }
        }
        steps.push(Step { pc: 0x5000, word: 0xd503_201f, x, nzcv: 0 });
        Ran { steps }
    }

    impl Ran {
        /// The number of a text that the last step left, as text, and how far into the text each digit is.
        fn left(&self) -> Option<(String, Vec<u64>)> {
            let d = Reader::new(&self.steps).left(self.steps.len() - 2)?;
            Some((format!("{}{}", if d.neg { "-" } else { "" }, d.abs), d.of.iter().map(|(at, _)| at - TEXT).collect()))
        }
    }

    fn ldrb(rd: u32, at: u32) -> u32 { 0x3940_0020 | at << 10 | rd }
    fn sub(rd: u32, rn: u32, n: u32) -> u32 { 0x5100_0000 | n << 10 | rn << 5 | rd }
    fn mov(rd: u32, n: u32) -> u32 { 0x5280_0000 | n << 5 | rd }
    fn madd(rd: u32, rn: u32, rm: u32, ra: u32) -> u32 { 0x1b00_0000 | rm << 16 | ra << 10 | rn << 5 | rd }
    fn msub(rd: u32, rn: u32, rm: u32, ra: u32) -> u32 { madd(rd, rn, rm, ra) | 1 << 15 }
    fn add(rd: u32, rn: u32, rm: u32, by: u32) -> u32 { 0x0b00_0000 | rm << 16 | by << 10 | rn << 5 | rd }

    /// w10, from the digits at each of `at`, as a loop makes it: 0, and then ten times what it was and the next one.
    fn read(at: &[u32]) -> Vec<u32> {
        let digit = |&at: &u32| [ldrb(8, at), sub(8, 8, 48), madd(10, 10, 9, 8)];
        [mov(9, 10), mov(10, 0)].into_iter().chain(at.iter().flat_map(digit)).collect()
    }

    #[test]
    fn the_digits_of_a_number_come_in_by_powers_of_ten() {
        let made = |text: &str, at: &[u32]| ran(text.as_bytes(), &read(at)).left();
        assert_eq!(made("30 ", &[0, 1]), Some(("30".into(), vec![0, 1])));
        assert_eq!(made("a7", &[1]), Some(("7".into(), vec![1])));
        // Zeros in front are digits, and what lies between is for the caller.
        assert_eq!(made("007", &[0, 1, 2]), Some(("7".into(), vec![0, 1, 2])));
        assert_eq!(made("1,234", &[0, 2, 3, 4]), Some(("1234".into(), vec![0, 2, 3, 4])));
        assert_eq!([made("3,4", &[0, 2]), made("1,23", &[0, 2, 3]), made("1,2345", &[0, 2, 3, 4, 5])], [None, None, None]);
        // Fewer than the text has are the number that was read.
        assert_eq!(made("1234", &[0, 1]), Some(("12".into(), vec![0, 1])));
        // Not in the text's order, and one that is no digit.
        assert_eq!([made("30", &[1, 0]), made("3a", &[0, 1])], [None, None]);
    }

    #[test]
    fn a_digit_that_goes_on_with_a_number_from_memory_is_told() {
        // What was read before the window lies in memory: 480, 10 and a copy of a digit.
        let there = [0xe0, 1, 0, 0, 10, 0, 0, 0, b'3'];
        let on = |text: &[u8], words: &[u32]| {
            let ran = ran_with(text, &there, words);
            let (mut reader, last) = (Reader::new(&ran.steps), ran.steps.len() - 2);
            reader.left(last).is_none() && reader.goes_on(last)
        };
        // ldr w10, [x2]; ldr w9, [x2, #4]; ldrb w10, [x2, #8]
        let (kept, ten, copy, digit) = (0xb940_004a, 0xb940_0449, 0x3940_204a, |at| [ldrb(8, at), sub(8, 8, 48), madd(10, 10, 9, 8)]);
        assert!(on(b"307", &[&[mov(9, 10), kept][..], &digit(0)].concat()));
        assert!(on(b"307", &[&[mov(9, 10), kept][..], &digit(0), &digit(1)].concat()));
        assert!(on(b"307", &[&[ten, kept][..], &digit(0)].concat()), "a product of two numbers from memory");
        assert!(on(b"307", &[&[mov(9, 10), copy, sub(10, 10, 48)][..], &digit(1)].concat()), "digits that don't lie side by side");
        // The digits of a number below 0 are taken away: sub w10, w10, w8.
        assert!(on(b"307", &[mov(9, 10), kept, ldrb(8, 0), sub(8, 8, 48), madd(10, 10, 9, 31), 0x4b08_014a]));
        // All of the number is in the window; the digit alone; and 7 + 3 + 5, of which the first two are ten.
        assert!(!on(b"307", &read(&[0, 1])));
        assert!(!on(b"307", &[ldrb(8, 0), sub(10, 8, 48)]));
        let next = |at| [ldrb(8, at), sub(8, 8, 48), add(10, 10, 8, 0)];
        assert!(!on(b"735", &[&[mov(10, 0)][..], &next(0), &next(1), &next(2)].concat()));
    }

    #[test]
    fn a_sum_of_digits_is_no_number_of_a_text() {
        let digits = [ldrb(8, 0), sub(8, 8, 48), ldrb(9, 1), sub(9, 9, 48)];
        let with = |last: &[u32]| ran(b"05", &[&digits[..], last].concat()).left();
        assert_eq!(with(&[add(10, 8, 9, 0)]), None);
        // Ten times the first one, as a compiler has it: five times and then twice.
        assert_eq!(with(&[add(8, 8, 8, 2), add(10, 9, 8, 1)]), Some(("5".into(), vec![0, 1])));
        // A digit of another base, some bits of the character, and the character.
        assert_eq!(with(&[add(10, 9, 8, 4)]), None);
        assert_eq!(ran(b"3", &[ldrb(8, 0), 0x5304_7d0a]).left(), None); // lsr w10, w8, #4
        assert_eq!(ran(b"3", &[ldrb(8, 0), add(10, 8, 31, 0)]).left(), None);
    }

    #[test]
    fn a_number_is_the_same_wherever_it_went_between() {
        // The first digit is kept in memory, and the second was loaded with the first as one word.
        let kept = [ldrb(8, 0), sub(8, 8, 48), 0xb900_0048 /* str w8, [x2] */, mov(8, 0), 0x7940_002b /* ldrh w11, [x1] */, 0x5308_7d6b /* lsr w11, w11, #8 */, sub(11, 11, 48),
                    0xb940_004c /* ldr w12, [x2] */, mov(9, 10), madd(10, 12, 9, 11)];
        assert_eq!(ran(b"42", &kept).left(), Some(("42".into(), vec![0, 1])));
        // `eor w10, w8, #48` is the digit of a character. `and w10, w8, #15` is some bits of a byte, whatever it is, and only two of them make a number of ten and one.
        let four = 0x1200_0d08; // and w8, w8, #15
        assert_eq!(ran(b"3", &[ldrb(8, 0), 0x521c_050a]).left(), Some(("3".into(), vec![0])));
        assert_eq!(ran(b"3", &[ldrb(8, 0), four]).left(), None);
        assert_eq!(ran(b"37", &[mov(9, 10), ldrb(8, 0), four, madd(10, 8, 9, 31), ldrb(8, 1), four, add(10, 10, 8, 0)]).left(), Some(("37".into(), vec![0, 1])));
        // The text was copied, and a byte was stored over it then.
        let copied = |over: &[u32]| ran(b"7", &[&[ldrb(8, 0), 0x3900_0048 /* strb w8, [x2] */][..], over, &[0x3940_0048 /* ldrb w8, [x2] */, sub(10, 8, 48)]].concat()).left();
        assert_eq!(copied(&[]), Some(("7".into(), vec![0])));
        assert_eq!(copied(&[mov(9, 56), 0x3900_0049]), None);
    }

    #[test]
    fn a_number_below_0_is_told_by_its_sign() {
        // A parser takes the digits away from ten times what it has.
        let below = [mov(9, 10), mov(10, 0), ldrb(8, 1), sub(8, 8, 48), msub(10, 10, 9, 31), sub(10, 10, 0), 0x4b08_014a /* sub w10, w10, w8 */];
        assert_eq!(ran(b"-3", &below).left(), Some(("-3".into(), vec![1])));
        // One that was taken away from 100.
        assert_eq!(ran(b"3", &[ldrb(8, 0), sub(8, 8, 48), mov(9, 100), 0x4b08_012a]).left(), None);
    }

    #[test]
    fn numbers_beside_each_other_in_a_register_are_two() {
        // w10 is 12 and w11 is 3; x13 has both, and w12 one of them.
        let two = [&read(&[0, 1])[..], &[ldrb(11, 3), sub(11, 11, 48), 0xaa0b_814d /* orr x13, x10, x11, lsl #32 */]].concat();
        let with = |last: &[u32]| ran(b"12:3", &[&two, last].concat()).left();
        assert_eq!(with(&[0xd360_fdac /* lsr x12, x13, #32 */]), Some(("3".into(), vec![3])));
        assert_eq!(with(&[0x2a0d_03ec /* mov w12, w13 */]), Some(("12".into(), vec![0, 1])));
        // Both together are no number of the text, and nor is one with something above it.
        assert_eq!([with(&[]), with(&[0xd35f_fdac /* lsr x12, x13, #31 */])], [None, None]);
        // The same in memory, where each was stored by itself.
        assert_eq!(ran(b"12:3", &[&two[..], &[0xb900_004a /* str w10, [x2] */, 0xb900_044b /* str w11, [x2, #4] */, 0xf940_004d /* ldr x13, [x2] */, 0xd360_fdac]].concat()).left(), Some(("3".into(), vec![3])));
    }

    #[test]
    fn the_address_of_an_entry_says_what_chose_it() {
        let bits = |at: u64, from: u64, to: u64, number: u64| (8 * at + from..8 * at + to, number);
        let made_of = |words: &[u32], of: &[(Range<u64>, u64)]| {
            let r = ran(b"\x0d\0\0\0\x02", &[&[0xd284_0002 /* mov x2, #0x2000 */], words, &[0xb868_7843 /* ldr w3, [x2, x8, lsl #2] */]].concat());
            Reader::new(&r.steps).address(words.len() + 1).map(|sum| sum.is_made_of(of))
        };
        let (byte, other, ands) = (|| bits(TEXT, 0, 8, 13), || bits(TEXT + 4, 0, 8, 2), 0x9240_0908 /* and x8, x8, #7 */);
        assert_eq!(made_of(&[ldrb(8, 0)], &[byte()]), Some(true));
        assert_eq!(made_of(&[ldrb(8, 0), ands], &[bits(TEXT, 0, 3, 5)]), Some(true));
        // One less than the byte is so much less for each of it.
        assert_eq!(made_of(&[ldrb(8, 4), sub(8, 8, 1)], &[other()]), Some(true));
        // Some bits are not the byte, and the byte is not some of its bits; the other one did not go in, or both did.
        assert_eq!(made_of(&[ldrb(8, 0), ands], &[byte()]), Some(false));
        assert_eq!(made_of(&[ldrb(8, 0)], &[bits(TEXT, 0, 3, 5)]), Some(false));
        assert_eq!(made_of(&[ldrb(8, 0)], &[other()]), Some(false));
        let both = [ldrb(8, 0), ldrb(9, 4), add(8, 8, 9, 0)];
        assert_eq!([made_of(&both, &[byte()]), made_of(&both, &[byte(), other()])], [Some(false), Some(true)]);
        assert_eq!(made_of(&[ldrb(8, 0)], &[byte(), other()]), Some(false), "it went into nothing");
        // A product of the byte with itself is no number of times the byte.
        assert_eq!(made_of(&[ldrb(8, 0), madd(8, 8, 8, 31)], &[byte()]), None);
    }

    #[test]
    fn an_array_is_on_the_stack_or_in_the_code() {
        let entry = |words: &[u32], code: Range<u64>| {
            let r = ran(b"\x02\0\0\0\0\0\0\0", &[words, &[0xb868_7843 /* ldr w3, [x2, x8, lsl #2] */]].concat());
            Reader::new(&r.steps).entry(words.len(), &code).map(|place| (place.pointer, place.in_code))
        };
        let on_stack = 0x9100_43e2; // add x2, sp, #16
        assert_eq!(entry(&[on_stack, ldrb(8, 0)], 0..0), Some((None, false)));
        assert_eq!(entry(&[on_stack, mov(8, 2)], 0..0), None, "the code chose it");
        assert_eq!(entry(&[0xd284_0002 /* mov x2, #0x2000 */, ldrb(8, 0)], 0..0), None, "not on the stack");
    }

    #[test]
    fn a_number_that_very_many_steps_made_needs_no_more_of_the_stack() {
        let add = [0x1100_054a /* add w10, w10, #1 */, sub(10, 10, 1)];
        let steps = |n: usize| ran(b"7", &[&read(&[0])[..], &add.repeat(n)].concat());
        assert_eq!([10, 5000].map(|n| steps(n).left()), [Some(("7".to_string(), vec![0])), Some(("7".to_string(), vec![0]))]);
    }

    #[test]
    fn two_numbers_with_something_between_are_not_one() {
        // w10 is the first number, w12 the second, and then w10 the first so many times, and the second added.
        let two = |text: &str, at: &[u32], times: u32| {
            let second: Vec<u32> = [mov(12, 0)].into_iter().chain(at.iter().flat_map(|&at| [ldrb(8, at), sub(8, 8, 48), madd(12, 12, 9, 8)])).collect();
            ran(text.as_bytes(), &[&read(&[0, 1])[..], &second, &[mov(13, times), madd(10, 10, 13, 12)]].concat()).left()
        };
        // Read digit by digit it is one, and no register had 345.
        assert_eq!(ran(b"12,345", &read(&[0, 1, 3, 4, 5])).left(), Some(("12345".into(), vec![0, 1, 3, 4, 5])));
        assert_eq!(two("12,345", &[3, 4, 5], 1000), None);
        assert_eq!(two("12 30", &[3, 4], 100), None);
        // With nothing between them no more is known.
        assert_eq!(two("1230", &[2, 3], 100), Some(("1230".into(), vec![0, 1, 2, 3])));
    }

    #[test]
    fn a_number_that_went_over_its_register_is_the_one_that_is_left_of_it() {
        let text = b"5000000000";
        let all: Vec<u32> = (0..10).collect();
        // What the digits spell; the register has 705032704.
        let r = ran(text, &read(&all));
        assert_eq!((r.left().map(|(n, _)| n), r.steps[r.steps.len() - 1].x[10]), (Some("5000000000".into()), 705_032_704));
        assert_eq!(Reader::new(&r.steps).held(r.steps.len() - 1, 10, 4).map(|d| d.abs), Some(5_000_000_000));
        // The lowest byte of that is one of it, and not of the text's.
        assert_eq!(Reader::new(&r.steps).held(r.steps.len() - 1, 10, 1), None);
        // Read into 64 bits (the same instructions with their first bit set), all of it was there before it was cut.
        let long: Vec<u32> = read(&all).into_iter().map(|w| if w >> 24 & 0x1f == 0b1_1011 { w | 1 << 31 } else { w }).collect();
        assert_eq!(ran(text, &long).left().map(|(n, _)| n), Some("5000000000".into()));
        let cut = ran(text, &[&long[..], &[0x2a0a_03ea /* mov w10, w10 */]].concat());
        assert_eq!((cut.left(), cut.steps[cut.steps.len() - 1].x[10]), (None, 705_032_704));
        // And more digits than 64 bits hold.
        let long: Vec<u32> = read(&(0..20).collect::<Vec<_>>()).into_iter().map(|w| if w >> 24 & 0x1f == 0b1_1011 { w | 1 << 31 } else { w }).collect();
        assert_eq!(ran(b"99999999999999999999", &long).left().map(|(n, _)| n), Some("99999999999999999999".into()));
    }

    #[test]
    fn a_register_has_all_of_a_number_or_it_does_not() {
        let r = ran(b"300", &read(&[0, 1, 2]));
        let mut reader = Reader::new(&r.steps);
        let end = r.steps.len() - 1;
        assert_eq!([4, 2, 1].map(|size| reader.held(end, 10, size).map(|d| d.abs)), [Some(300), Some(300), None]);
        // and w10, w10, #0xff
        let cast = |text: &[u8], at: &[u32]| ran(text, &[&read(at)[..], &[0x1200_1d4a]].concat()).left().map(|(n, _)| n);
        assert_eq!([cast(b"300", &[0, 1, 2]), cast(b"30", &[0, 1])], [None, Some("30".into())]);
    }
}
