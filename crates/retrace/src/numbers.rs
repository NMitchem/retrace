//! Where the numbers that a value was made of are not simply memory: the numbers of a text (`parsed`), and the entries of arrays that a function has in its frame. `settle`
//! finds them and `tell` says them: `3, parsed from the text "3" (1 byte at 0x61022)`, and `80, an entry of a table in the code of f, chosen by 2`.
//!
//! The program calculated with the number, and not with the characters, so the number is the input: a trace of the value ends at the step that has it (`slice::trace_to`),
//! and what comes after that is all that was calculated. It is only that where everything of those characters that went into the value went through such a step.
//!
//! An array in a frame was filled by stores that a trace goes on through, and so to what one entry was made of, with nothing said of what chose that one. Where a value from
//! memory did, the trace ends at the load of the entry.

use std::ops::Range;

use super::*;
use crate::a64::effective_address;
use crate::parsed::{Digits, Reader};
use crate::slice::Ends;

/// What can stand between the digits of a number: `1,234`, `1_234`.
const BETWEEN: &[u8] = b",_' ";
/// The longest text that a number has here.
const TEXT_MAX: u64 = 40;
/// How many steps before an entry is read its index is compared with the number of entries, and how many of those are asked about.
const BOUND_STEPS: usize = 64;
const ENTRIES_MAX: u64 = 256;
/// Of how many entries of an array that was filled before the window it is searched for what wrote them.
const SEARCHES_MAX: usize = 2;

/// A number of a text that a value was made of. `input` stands for it among the value's inputs: the text in memory, the step that had the number, and which bits of the
/// register it left it in the value was made of. `word`: the bytes of that register. `code`: the text is the code's own, and `optimised`: so is what calculated with it, code
/// that was optimised, whose numbers are not listed (`whole`).
#[derive(Clone, Debug)]
pub(super) struct Number { pub input: Input, pub num: Num, pub text: String, pub word: Vec<u8>, pub digits: Vec<(u64, u64)>, pub code: bool, pub optimised: bool }

/// A step that has a number of a text.
#[derive(Clone)]
struct Had { digits: Digits, addr: u64, text: String, code: bool, optimised: bool }

/// How an array in a frame was filled: `Copied` from a table in the code, whose address was made at `of`, with constants alone, or with anything else, `of` then being the
/// function whose frame has it, or that filled it. `None` where that is not known.
#[derive(Clone)]
pub(super) enum Array { Copied { of: Option<Place> }, Constants { of: Option<String> }, Values { of: Option<String> } }

/// What is known of an array. Of one that was filled before the window: how many searches it took, and an entry that was copied from a table in the code, with where from and
/// with what `Array::Copied` says of it. And what that is by the steps that made the table's address, as each entry of one copy has the same.
#[derive(Default)]
struct Filled { searches: usize, copied: Option<(u64, u64, Option<Place>)>, homes: HashMap<Vec<(usize, u64)>, Option<Place>> }

/// The steps that the traces of one value end at, by their step in the landmark.
#[derive(Default)]
pub(super) struct Numbers {
    /// The loads of the entries of arrays, with the address that the place of the array was loaded from.
    pub arrays: HashMap<u64, (Array, Option<u64>)>,
    /// The arrays, by where they are.
    filled: HashMap<i128, Filled>,
    had: HashMap<u64, Had>,
    /// The bytes that also went into the value some other way.
    not: HashSet<u64>,
    /// The steps that were asked about.
    asked: HashSet<u64>,
    /// The number of a text that the value itself is, which is said to be parsed.
    pub itself: Option<(String, u64)>,
}

impl Number {
    /// The word that it is a part of, where not all of it went into the value. A number below 0 without its first bits, which are all ones, is that number still.
    pub fn part(&self) -> Option<Word> {
        let whole = |bits: Bits| bits.first == 0 && self.num.neg && self.num.abs <= low(bits.width - 1) + 1;
        self.input.cut.filter(|bits| !whole(*bits)).and_then(|bits| Word::new(&self.word, bits, Some(self.num.neg), false))
    }

    /// The bits of it that did, as a number.
    pub fn shown(&self) -> String {
        if self.part().is_none() { self.num.text() } else { made::show(&self.input.value(self.word.clone()), Some(false), false, false) }
    }

    /// What is said after its value and the word that it is a part of.
    pub fn said(&self) -> String { format!(", parsed from the text {:?} ({})", self.text, at_place(self.input.size, self.input.addr)) }
}

/// `4 bytes at 0x1000`, `1 byte at 0x1000`.
pub(super) fn at_place(size: u64, addr: u64) -> String { format!("{size} byte{} at {addr:#x}", if size == 1 { "" } else { "s" }) }

/// Whether the byte is the character of a digit or a letter, for one: nothing says that it is one, and it is said to be a byte.
pub(super) fn can_be_text(bytes: &[u8]) -> bool { matches!(bytes, [b] if b.is_ascii_alphanumeric()) }

impl Numbers {
    /// The steps to end at, by their index in a window whose step `at` is `end` in the landmark.
    pub fn ends(&self, end: u64, at: usize) -> Ends {
        let index = |&k: &u64| (at as u64).checked_sub(end.checked_sub(k)?).map(|i| i as usize);
        Ends { numbers: self.had.keys().filter_map(index).collect(), entries: self.arrays.keys().filter_map(index).collect() }
    }

    /// The same steps with where a `Reader` has their numbers.
    fn places(&self, w: &Window) -> HashMap<usize, u64> { self.had.iter().filter(|(k, _)| w.k0 <= **k).map(|(&k, had)| (w.at(k), place_of(had.addr))).collect() }

    pub fn is_empty(&self) -> bool { self.had.is_empty() && self.arrays.is_empty() }

    /// Those that `trace` ended at. One that was read of the same digits again is the same number, and is left out of the trace.
    pub fn of(&self, w: &Window, trace: &mut Trace) -> Vec<Number> {
        let mut found: Vec<Number> = Vec::new();
        for mut n in self.each(w, trace) {
            let same = |m: &Number| (&m.num, m.input.addr, m.input.size) == (&n.num, n.input.addr, n.input.size) && m.digits.iter().map(|d| d.0).eq(n.digits.iter().map(|d| d.0));
            let Some(i) = found.iter().position(same) else { found.push(n); continue };
            // The first of them is named, and what went in of either went in.
            let m = &found[i];
            let whole = [m, &n].iter().any(|n| n.part().is_none());
            let bits = |n: &Number| n.input.cut.map_or(u64::MAX, |bits| bits.mask());
            let both = Bits::of(bits(m) | bits(&n));
            if m.input.at < n.input.at { n = m.clone(); }
            n.input.cut = Some(if whole { Bits { first: 0, width: 8 * n.word.len() as u32 } } else { both });
            found[i] = n;
        }
        trace.numbers.retain(|t| found.iter().any(|n| n.input.at == t.at));
        found
    }

    fn each(&self, w: &Window, trace: &Trace) -> Vec<Number> {
        trace.numbers.iter().filter_map(|t| {
            let had = self.had.get(&w.k(t.at))?;
            let size = slice::width_of(w.steps[t.at].word);
            let word = slice::result(&w.steps, t.at)?.to_le_bytes()[..size as usize].to_vec();
            let digits = had.digits.of.iter().map(|&(addr, k)| (addr, k as u64)).collect();
            let input = Input { addr: had.addr, size: had.text.len() as u64, at: t.at, float: false, cut: Some(Bits::of(t.bits)) };
            let num = Num { neg: had.digits.neg && had.digits.abs != 0, abs: had.digits.abs };
            let mut number = Number { input, num, text: had.text.clone(), word, digits, code: had.code, optimised: had.optimised };
            // All of a number is its register, whichever bits of the zeros above it were used.
            if number.part().is_none() { number.input.cut = Some(Bits { first: 0, width: 8 * size as u32 }); }
            Some(number)
        }).collect()
    }

    /// Leave out what `inputs`, the memory that the traces ended at, or another one of the numbers has some of, and say whether there was any. Two digits that lie side by side
    /// and are a number each spell another one together, which no step had: a number of another base, or a sum of digits.
    pub fn leave_out(&mut self, numbers: &[Number], inputs: &[Input]) -> bool {
        let read = |addr: u64| inputs.iter().any(|i| i.addr <= addr && addr < i.addr + i.size);
        let had = self.not.len();
        for n in numbers {
            let in_another = |addr: u64| numbers.iter().any(|m| m.digits.iter().map(|d| d.0).ne(n.digits.iter().map(|d| d.0)) && m.digits.iter().any(|d| d.0 == addr));
            let beside = |m: &Number| matches!((&m.digits[..], &n.digits[..]), ([a], [b]) if a.0.abs_diff(b.0) == 1);
            if numbers.iter().any(beside) || n.digits.iter().any(|&(addr, _)| read(addr) || in_another(addr)) { self.not.extend(n.digits.iter().map(|d| d.0)); }
        }
        let not = &self.not;
        self.had.retain(|_, had| !had.digits.of.iter().any(|(addr, _)| not.contains(addr)));
        self.not.len() > had
    }
}

/// Whether what chose the entry that the load at step `load` read is `of`, inputs and `numbers`, and nothing else from memory: the entry's address is an address of the
/// program's with each of those so many times added. `address`: the trace of it.
pub(super) fn is_chosen_by(w: &Window, code: &Range<u64>, load: usize, address: &Trace, of: &[Input], numbers: &[Number], all: Option<&Numbers>) -> bool {
    let mut reader = Reader::with(&w.steps, all.map(|all| all.places(w)).unwrap_or_default());
    // A function that copies a block was given the address.
    let sum = if address.from == load { reader.entry(load, code).map(|e| e.sum).or_else(|| reader.address(load)) } else { match address.seed[..] { [Live { reg: Reg::X(r), .. }] => reader.pointer(address.from, r), _ => None } };
    let number = |n: &Number| {
        let (first, bits) = (place_of(n.input.addr), n.input.cut?);
        Some((first + u64::from(bits.first)..first + u64::from(bits.first + bits.width), made::le(&n.input.value(n.word.clone()))?))
    };
    let read = |i: &Input| {
        let step = &w.steps[i.at];
        let insn = decode(step.word);
        let (Insn::Load { regs, .. }, to) = (&insn, effective_address(&insn, &step.x)?) else { return None };
        let (r, from) = crate::explain::laid_out(regs).into_iter().find_map(|(r, by, size)| match r { Reg::X(r) if r != 31 && to + by <= i.addr && i.addr + i.size <= to + by + size => Some((r, to + by)), _ => None })?;
        let word = w.steps.get(i.at + 1)?.x[usize::from(r)] >> (8 * (i.addr - from));
        Some((slice::bits_of(i), made::le(&i.value(word.to_le_bytes()[..i.size as usize].to_vec()))?))
    };
    let parts: Option<Vec<(Range<u64>, u64)>> = numbers.iter().map(number).chain(of.iter().map(read)).collect();
    sum.zip(parts).is_some_and(|(sum, parts)| sum.is_made_of(&parts))
}

/// Where the first bit of the number of the text at `addr` is to a `Reader`: past all of memory.
fn place_of(addr: u64) -> u64 { 1 << 62 | addr << 6 }

/// Whether `word`, bytes that the load at step `load` read, is a piece of a text that a register only carried from one place in memory to another: they can all be characters,
/// and no step of `trace` calculated with the number that they would be.
pub(super) fn is_carried_text(steps: &[Step], trace: &Trace, load: usize, word: &[u8]) -> bool {
    let (Some(value), bits) = (made::le(word), low(8 * word.len() as u32)) else { return false };
    if !word.iter().all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace()) { return false; }
    let calculated = trace.trail.iter().copied().chain(trace.passed.iter().chain(&trace.taken).map(|t| t.at)).filter(|&i| i > load && matches!(decode(steps[i].word), Insn::Other));
    !calculated.into_iter().any(|i| [5, 16].iter().any(|at| match steps[i].word >> at & 31 { 31 => false, r => steps[i].x[r as usize] & bits == value }))
}

/// Whether the code stored a constant in each entry of the array that the load at step `i` read an entry of, `size` bytes at `addr`. How many it has is known where the index
/// was compared with that before.
fn is_of_constants(w: &Window, i: usize, addr: u64, size: u64) -> bool {
    let mut reader = Reader::new(&w.steps);
    let bound = (i.saturating_sub(BOUND_STEPS)..i).rev().find_map(|i| {
        let (word, x) = (w.steps[i].word, &w.steps[i].x);
        // cmp of an index with a number, and with a register
        let n = match word & 0x7f80_0000 { 0x7100_0000 => u64::from(word >> 10 & 0xfff), _ if word & 0x7fe0_fc00 == 0x6b00_0000 => x[(word >> 16 & 31) as usize], _ => return None };
        Some((x[(word >> 5 & 31) as usize], n)).filter(|&(index, n)| index < n && n <= ENTRIES_MAX)
    });
    bound.is_some_and(|(index, n)| {
        let from = addr.wrapping_sub(index * size);
        (0..n).all(|e| reader.is_the_codes(i, from + e * size, size))
    })
}

/// `digits` with the steps of their loads counted in the landmark and not in the window.
fn in_landmark(w: &Window, digits: Digits) -> Digits { Digits { of: digits.of.iter().map(|&(addr, at)| (addr, w.k(at) as usize)).collect(), ..digits } }

impl Exec {
    /// The steps of `trace` that have a number of a text are added to `numbers`. Whether there was a new one.
    pub(super) fn more_numbers(&mut self, w: &mut Window, trace: &Trace, numbers: &mut Numbers) -> Result<bool, String> {
        if trace.end != End::Done || trace.inputs.is_empty() { return Ok(false); }
        let mut new: Vec<usize> = trace.trail.iter().copied().filter(|&i| numbers.asked.insert(w.k(i))).collect();
        // The first of them first: what a later one was made of is known by then.
        new.sort_unstable();
        // By their steps in the landmark: the window can grow.
        let mut reader = Reader::new(&w.steps);
        let found: Vec<(u64, Digits)> = new.into_iter().filter_map(|i| reader.left(i).map(|d| (w.k(i), in_landmark(w, d)))).collect();
        // The steps nearer to the value than the number.
        let after = |w: &Window, k: u64| -> Vec<u64> { trace.trail.iter().map(|&i| w.k(i)).filter(|&i| i > k).collect() };
        let found: Vec<(u64, Digits, Vec<u64>)> = found.into_iter().map(|(k, d)| { let after = after(w, k); (k, d, after) }).collect();
        let mut more = false;
        for (k, digits, after) in found {
            if digits.of.iter().any(|(addr, _)| numbers.not.contains(addr)) { continue; }
            let Some((addr, text)) = self.text_of(w, &digits)? else { continue };
            let (first, load) = digits.of[0];
            let code = self.address(w, load as u64, &Numbers::default())?.1 != Address::Pointer && self.unwritten(w, load as u64, first, 1)?;
            let optimised = code && self.is_optimised(w, &after)?;
            numbers.had.insert(k, Had { digits, addr, text, code, optimised });
            more = true;
        }
        Ok(more)
    }

    /// Whether one of the `steps` is in code that was optimised, or that does not say. What a library did before the last of them is still the reading of the text.
    fn is_optimised(&mut self, w: &Window, steps: &[u64]) -> Result<bool, String> {
        let last = steps.iter().max();
        for k in steps { if self.optimised(w.steps[w.at(*k)].pc) != Some(false) && (Some(k) == last || self.place(w, *k)?.own) { return Ok(true); } }
        Ok(false)
    }

    /// The loads of `trace` that read an entry of an array in a frame, one that something from memory chose, are added to `numbers`. Whether there was a new one. Where the
    /// value `f` is the entry, it is followed to what the entry was made of.
    pub(super) fn more_arrays(&mut self, w: &mut Window, trace: &Trace, f: &Followed, numbers: &mut Numbers) -> Result<bool, String> {
        if trace.end != End::Done { return Ok(false); }
        let code = self.in_the_code(w.n);
        let mut reader = Reader::with(&w.steps, numbers.places(w));
        let new: Vec<usize> = trace.loads.iter().copied().filter(|&i| numbers.asked.insert(w.k(i))).collect();
        let found: Vec<(u64, Live, crate::parsed::Place)> = new.into_iter().filter_map(|i| {
            let Insn::Load { regs, .. } = decode(w.steps[i].word) else { return None };
            let [(Reg::X(r), size)] = regs[..] else { return None };
            let is = w.steps.get(i + 1)?.x[usize::from(r)] & low(8 * u32::from(size)) == f.word();
            let entry = reader.entry(i, &code).filter(|_| !is)?;
            Some((w.k(i), Live { reg: Reg::X(r), lo: 0, hi: size.into() }, entry))
        }).collect();
        for (k, live, entry) in &found {
            let array = if entry.in_code { Array::Copied { of: None } } else { self.array_of(w, *k, *live, numbers.filled.entry(entry.at()).or_default())? };
            numbers.arrays.insert(*k, (array, entry.pointer));
        }
        Ok(!found.is_empty())
    }

    /// How the array was filled that the load at `load` read an entry of, into `live`. `filled`: what is known of it.
    fn array_of(&mut self, w: &mut Window, load: u64, live: Live, filled: &mut Filled) -> Result<Array, String> {
        let (size, step) = (live.hi, &w.steps[w.at(load)]);
        let Some(addr) = effective_address(&decode(step.word), &step.x) else { return Ok(Array::Values { of: None }) };
        let t = self.trace(w, load + 1, &[live])?;
        let before = matches!(t.inputs[..], [i] if (w.k(i.at), i.addr, i.size) == (load, addr, size));
        let copied = if before { self.copied_before(w, load, addr, size, filled)? } else { self.copied(w, &t, filled)?.map(|(_, of)| of) };
        if let Some(of) = copied { return Ok(Array::Copied { of }); }
        let i = w.at(load);
        let of = self.owner_of(w, i, addr)?;
        Ok(if is_of_constants(w, i, addr, size) { Array::Constants { of } } else { Array::Values { of } })
    }

    /// The entry of a table in the code that `t`, a trace, ends at, with nothing computed on the way: its address, and where that of the table was made. `None` where it does
    /// not, and `Some((_, None))` where nothing says which function has the table.
    fn copied(&mut self, w: &mut Window, t: &Trace, filled: &mut Filled) -> Result<Option<(u64, Option<Place>)>, String> {
        let [input] = t.inputs[..] else { return Ok(None) };
        if t.end != End::Done || !slice::arithmetic(&w.steps, t).is_empty() { return Ok(None); }
        let at = w.k(input.at);
        let (address, what) = self.address(w, at, &Numbers::default())?;
        if what != Address::Literal || !self.unwritten(w, at, input.addr, input.size)? { return Ok(None); }
        let bases: Vec<(usize, u64)> = address.bases.iter().map(|&i| (w.n, w.k(i))).collect();
        if let Some(of) = filled.homes.get(&bases) { return Ok(Some((input.addr, of.clone()))); }
        let of = self.home(w, at, Some(&address.bases))?.of;
        filled.homes.insert(bases, of.clone());
        Ok(Some((input.addr, of)))
    }

    /// The same of the `size` bytes at `addr`, which were last written before the window, without the address.
    fn copied_before(&mut self, w: &mut Window, k: u64, addr: u64, size: u64, filled: &mut Filled) -> Result<Option<Option<Place>>, String> {
        // The table has the same beside the entry that is known to be a copy: a search would only say so again.
        if let Some((to, from, of)) = &filled.copied {
            let from = from.wrapping_add(addr.wrapping_sub(*to));
            let there = self.read_there(w, &[(k, addr, size), (k, from, size)]);
            if there.is_ok_and(|there| there[0] == there[1]) && self.unwritten(w, k, from, size)? { return Ok(Some(of.clone())); }
        }
        if filled.searches == SEARCHES_MAX { return Ok(None); }
        filled.searches += 1;
        let Ok(lw) = self.written_before(w.n, k, addr, size) else { return Ok(None) };
        let (Some((n, k)), Some(thread), Some("store")) = (position_of(&lw), thread_of(&lw), crate::explain::get_str(&lw, "kind")) else { return Ok(None) };
        let (step, word) = self.step_here(thread)?;
        let Some(live) = slice::stored(&Step { word: word.unwrap_or(0), ..step }, addr, size) else { return Ok(None) };
        let (k0, steps) = self.chase_window(n as usize, k, thread)?;
        let mut w = Window { n: n as usize, thread, k0, steps, short: None, unwritten: HashMap::new() };
        let t = self.trace(&mut w, k, &[live])?;
        let copied = self.copied(&mut w, &t, filled)?;
        Ok(copied.map(|(from, of)| { filled.copied = Some((addr, from, of.clone())); of }))
    }

    /// The function whose array the load at step `i` read: its own where the entry is in its frame, or else the one that stored the entry.
    fn owner_of(&mut self, w: &Window, i: usize, addr: u64) -> Result<Option<String>, String> {
        let step = &w.steps[i];
        let by = if (step.x[31]..step.x[29]).contains(&addr) { Some(i) } else { (0..i).rev().find(|&i| slice::written(&w.steps[i]).is_some_and(|(lo, len)| lo <= addr && addr < lo + len)) };
        Ok(match by { Some(i) => Some(self.place(w, w.k(i))?.nearest), None => None })
    }

    /// Whether the value in the lowest bytes of the register `live`, just before the step at `end`, is a number of a text, all of it.
    pub(super) fn is_a_number(&mut self, w: &Window, end: u64, live: Live, f: &Followed, numbers: &mut Numbers) -> Result<bool, String> {
        let (Reg::X(reg), 0, None, What::Number) = (live.reg, live.lo, &f.cut, &f.what) else { return Ok(false) };
        let Some(digits) = Reader::new(&w.steps).held(w.at(end), reg, f.bytes.len() as u64) else { return Ok(false) };
        numbers.itself = self.text_of(w, &in_landmark(w, digits))?.map(|(addr, text)| (text, addr));
        Ok(numbers.itself.is_some())
    }

    /// The text that a number was read from, and its address. `None` where what lies between the digits, or before them, says that it is not the number's.
    fn text_of(&mut self, w: &Window, digits: &Digits) -> Result<Option<(u64, String)>, String> {
        let (&(first, load), &(last, _)) = (&digits.of[0], &digits.of[digits.of.len() - 1]);
        let start = first - u64::from(digits.neg);
        if last - start >= TEXT_MAX { return Ok(None); }
        self.reseek(w.n, load as u64)?;
        let Some(text) = self.sess().read_mem(start, (last + 1 - start) as usize) else { return Ok(None) };
        // A `-` after a letter or a digit is no sign: `5-3`, `x-5`.
        let before = self.sess().read_mem(start - 1, 1).map_or(b' ', |b| b[0]);
        if digits.neg && (text[0] != b'-' || before.is_ascii_alphanumeric()) { return Ok(None); }
        let own = |addr: u64| digits.of.iter().any(|d| d.0 == addr);
        let from = (first - start) as usize;
        let mut abs = 0u64;
        for (i, &b) in text.iter().enumerate().skip(from) {
            if own(start + i as u64) {
                if !b.is_ascii_digit() { return Ok(None); }
                abs = abs.wrapping_mul(10).wrapping_add(u64::from(b - b'0'));
            } else if !BETWEEN.contains(&b) || !own(start + i as u64 + 1) { return Ok(None); }
        }
        Ok((abs == digits.abs).then(|| (start, String::from_utf8_lossy(&text).into_owned())))
    }

    /// On with the text of a number, as from one that was parsed.
    pub(super) fn on_to_the_text(&mut self, w: &Window, number: &Number, f: &mut Followed, went: &mut Went) -> Turn {
        went.named = None;
        if number.code { return Turn::End; }
        let text = number.text.as_bytes();
        // Of one with something between its digits nothing says how it was written.
        let (i, digit) = made::digit_to_follow(text, 0).filter(|(_, num, _)| *num == number.num).map_or((number.digits[0].0 - number.input.addr, None), |(i, num, place)| (i as u64, Some((num, place))));
        let addr = number.input.addr + i;
        let Some(&(_, k)) = number.digits.iter().find(|d| d.0 == addr) else { return Turn::End };
        *f = Followed::byte(text[i as usize], digit);
        Turn::On { n: w.n, k, addr, size: 1 }
    }
}
