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
use crate::parsed::{read_by, Digits, Reader};
use crate::slice::Ends;
use crate::unwind::VA_MASK;

/// What can stand between the digits of a number: `1,234`, `1_234`.
const BETWEEN: &[u8] = b",_' ";
/// The longest text that a number has here.
const TEXT_MAX: u64 = 40;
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

/// How an entry of an array in a frame came there: `Copied` with the others from a table in the code, whose address was made at `of`, as a constant of the function that stored it,
/// or as anything else, `of` then being the function whose frame has the array, or that filled it. `None` where that is not known.
#[derive(Clone)]
pub(super) enum Array { Copied { of: Option<Place> }, Constant { of: Option<String> }, Value { of: Option<String> } }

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
    /// One of them went on with a number whose first digits were read before the window.
    pub goes_on: bool,
    /// The number of a text that the value itself is, which is said to be parsed.
    pub itself: Option<(String, u64)>,
}

impl Number {
    /// The word that it is a part of, where not all of it went into the value. A number below 0 without its first bits, which are all ones, is that number still.
    pub fn part(&self) -> Option<Word> {
        let whole = |bits: Bits| bits.first == 0 && self.num.neg && self.num.abs <= low(bits.width - 1) + 1;
        self.input.cut.filter(|bits| !whole(*bits)).and_then(|bits| Word::new(&self.word, bits, Some(self.num.neg), false))
    }

    /// The bits of it that did, as a number: with its sign where the text has none, and `signed` says whether one of so many bytes has one (`made::show`). A number below 0 that
    /// was cut to fewer bytes can be below 0 as well.
    pub fn shown(&self, signed: impl Fn(usize) -> Option<bool>) -> String {
        if self.part().is_some() {
            let bytes = self.input.value(self.word.clone());
            let is_number = self.input.cut.is_some_and(|bits| bits.first == 0 && bits.width == 8 * bytes.len() as u32);
            let signed = if is_number { signed(bytes.len()) } else { Some(false) };
            return made::show(&bytes, signed, false, false);
        }
        // Where those bytes are all of what the text says, the text decides: 4000000000 is that, though what was made of it has a sign.
        let spelled = self.text.parse::<u64>().ok().is_some_and(|n| made::le(&self.word) == Some(n));
        if self.num.neg || spelled { self.num.text() } else { made::show(&self.word, signed(self.word.len()), false, false) }
    }

    /// All of it where a step of `trace` calculated with that, and only what came of it lost some of the bits: 13 in `13 & !7` and in `(13 + 7) & !7`. Of one that the step had
    /// fewer bits of those: 144 of 400 in `400 as u8 * 10`, and 72 of 200 in `(200 & 0x7f) as u8 * 4`.
    pub fn widen(&mut self, steps: &[Step], trace: &Trace, index: bool) {
        let (Some(cut), Some(n), size) = (self.input.cut, made::le(&self.word), self.word.len() as u64) else { return };
        // What lies above those bits is nothing, or they reach up to it.
        let is_upper = cut.first > 0 && (u64::from(cut.first + cut.width) == 8 * size || n.checked_shr(cut.first + cut.width).unwrap_or(0) == 0);
        // Of one that a mask left nothing of beside others nothing went into the value.
        let is_left = cut.from(n) != 0 || trace.inputs.len() + trace.numbers.len() < 2;
        let cleared = is_upper && is_left && slice::cleared_below(steps, trace, self.input.at, (n, size), cut.first);
        let had = if cleared { Some(all_of(&self.word)) } else { slice::had_of(steps, trace, &self.input, (n, size), cut, index).map(|had| had.bits) };
        if had.is_some() { self.input.cut = had; }
    }

    /// What is said after its value and the word that it is a part of.
    pub fn said(&self) -> String { format!(", {} from the text {:?} ({})", if self.lost_its_minus() { "computed" } else { "parsed" }, self.text, at_place(self.input.size, self.input.addr)) }

    /// Whether the text has a `-` and the number doesn't: it was computed from the text then, and not parsed from it.
    pub fn lost_its_minus(&self) -> bool { self.text.starts_with('-') && !self.num.neg }
}

/// All the bits of the number in `word`.
fn all_of(word: &[u8]) -> Bits { Bits { first: 0, width: 8 * word.len() as u32 } }

/// The `bits` of the number in `word` that went into a value, or all of it where they do not lie side by side: what they are together was no number of the program's.
fn one_part(bits: u64, word: &[u8]) -> Bits { Some(Bits::of(bits)).filter(|part| part.mask() == bits).unwrap_or(all_of(word)) }

/// Whether nothing stands between the digits of the number that `text` has.
pub(super) fn is_plain(text: &str) -> bool { !text.bytes().any(|b| BETWEEN.contains(&b)) }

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

    /// The window has grown: a step that went on with a number from before it can have all of that number now, so each is asked again. What was found stays, as the numbers nearer to the value are the ones
    /// that a trace ends at.
    pub fn ask_again(&mut self) {
        self.not.clear();
        self.asked.clear();
        self.goes_on = false;
    }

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
            let both = one_part(bits(m) | bits(&n), &n.word);
            if m.input.at < n.input.at { n = m.clone(); }
            n.input.cut = Some(if whole { all_of(&n.word) } else { both });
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
            let input = Input { addr: had.addr, size: had.text.len() as u64, at: t.at, float: false, cut: Some(one_part(t.bits, &word)) };
            // What the register had: a number that went over it is not the text's.
            let num = Num::read(&word, Some(had.digits.neg))?;
            let mut number = Number { input, num, text: had.text.clone(), word, digits, code: had.code, optimised: had.optimised };
            // All of a number is its register, whichever bits of the zeros above it were used.
            if number.part().is_none() { number.input.cut = Some(all_of(&number.word)); }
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
    let read = |i: &Input| Some((slice::bits_of(i), made::le(&i.value(read_by(&w.steps, i)?.to_le_bytes()[..i.size as usize].to_vec()))?));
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
    !calculated.into_iter().any(|i| slice::sources(steps[i].word, steps[i].nzcv).is_none_or(|of| of.into_iter().any(|r| r != 31 && steps[i].x[usize::from(r)] & bits == value)))
}

/// The last store to the byte at `addr` before step `i`, where the window has one.
fn stored_at(w: &Window, i: usize, addr: u64) -> Option<usize> { (0..i).rev().find(|&i| slice::written(&w.steps[i]).is_some_and(|(lo, len)| lo <= addr && addr < lo + len)) }

/// Whether `text`, from the first of its `digits` to the last, is that number: with its sign, and one byte at the most in a place between them. Which of those places a number has
/// is asked of the steps (`Reader::held`).
fn is_text_of(digits: &Digits, text: &[u8]) -> bool {
    if digits.neg && text.first() != Some(&b'-') { return false; }
    let start = digits.of[0].0 - u64::from(digits.neg);
    let own = |i: usize| digits.of.iter().any(|d| d.0 == start + i as u64);
    let mut abs = 0u128;
    for (i, &b) in text.iter().enumerate().skip(digits.neg.into()) {
        if own(i) {
            if !b.is_ascii_digit() { return false; }
            abs = abs * 10 + u128::from(b - b'0');
        } else if !BETWEEN.contains(&b) || !own(i + 1) { return false; }
    }
    abs == digits.abs
}

/// Whether an instruction before step `i` read the byte at `addr` as it had read the one before it: what lies before `addr` is of the same text, and not what ends there by chance.
fn is_read_on_to(w: &Window, i: usize, addr: u64) -> bool {
    let by = |addr: u64| -> HashSet<u64> {
        let is_byte = |insn: &Insn| matches!(insn, Insn::Load { regs, .. } if regs.iter().map(|r| u64::from(r.1)).sum::<u64>() == 1);
        let reads = |s: &&Step| { let insn = decode(s.word); is_byte(&insn) && effective_address(&insn, &s.x) == Some(addr) };
        w.steps[..i].iter().filter(reads).map(|s| s.pc).collect()
    };
    !by(addr - 1).is_disjoint(&by(addr))
}

/// `digits` with the steps of their loads counted in the landmark and not in the window.
fn in_landmark(w: &Window, digits: Digits) -> Digits { Digits { of: digits.of.iter().map(|&(addr, at)| (addr, w.k(at) as usize)).collect(), ..digits } }

impl Exec {
    /// The steps of `trace` that have a number of a text are added to `numbers`. Whether there was a new one.
    pub(super) fn more_numbers(&mut self, w: &mut Window, trace: &Trace, numbers: &mut Numbers) -> Result<bool, String> {
        if trace.end != End::Done || trace.inputs.is_empty() { return Ok(false); }
        let mut new: Vec<usize> = trace.trail.iter().copied().filter(|&i| !numbers.had.contains_key(&w.k(i)) && numbers.asked.insert(w.k(i))).collect();
        // The first of them first: what a later one was made of is known by then.
        new.sort_unstable();
        // By their steps in the landmark: the window can grow.
        let mut reader = Reader::new(&w.steps);
        let mut found: Vec<(u64, Digits)> = Vec::new();
        for i in new {
            match reader.left(i) { Some(d) => found.push((w.k(i), in_landmark(w, d))), None => numbers.goes_on = numbers.goes_on || reader.goes_on(i) }
        }
        let trail: Vec<u64> = trace.trail.iter().map(|&i| w.k(i)).collect();
        let mut more = false;
        for (k, digits) in found {
            if digits.of.iter().any(|(addr, _)| numbers.not.contains(addr)) { continue; }
            let Some((addr, text)) = self.text_of(w, &digits)? else { continue };
            let (first, load) = digits.of[0];
            // Digits that something in memory chose from a table are how the program wrote a number of its own: `to_string`.
            let (of, what) = self.address(w, load as u64, &Numbers::default())?;
            let code = what != Address::Pointer && of.inputs.is_empty() && self.unwritten(w, load as u64, first, 1)?;
            // Of the steps nearer to the value than the number.
            let optimised = code && self.is_optimised(w, &trail.iter().copied().filter(|&i| i > k).collect::<Vec<_>>())?;
            numbers.had.insert(k, Had { digits, addr, text, code, optimised });
            more = true;
        }
        Ok(more)
    }

    /// Whether one of the `steps` is in code that was optimised, or that does not say. What a library did before the last of them is still the reading of the text.
    pub(super) fn is_optimised(&mut self, w: &Window, steps: &[u64]) -> Result<bool, String> {
        let last = steps.iter().max();
        for k in steps {
            let pc = w.steps[w.at(*k)].pc;
            if self.optimised(pc) != Some(false) && (Some(k) == last || self.is_programs(w.n, pc)) { return Ok(true); }
        }
        Ok(false)
    }

    /// The loads of `trace` that read an entry of an array in a frame, one that something from memory chose, are added to `numbers`. Whether there was a new one. Where the
    /// value `f` is the entry, it is followed to what the entry was made of.
    pub(super) fn more_arrays(&mut self, w: &mut Window, trace: &Trace, f: &Followed, numbers: &mut Numbers) -> Result<bool, String> {
        if trace.end != End::Done { return Ok(false); }
        let code = self.in_the_code(w.n);
        let mut reader = Reader::with(&w.steps, numbers.places(w));
        let new: Vec<usize> = trace.loads.iter().copied().filter(|&i| !numbers.arrays.contains_key(&w.k(i)) && numbers.asked.insert(w.k(i))).collect();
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

    /// How the entry came into its array that the load at `load` read, into `live`. `filled`: what is known of the array.
    fn array_of(&mut self, w: &mut Window, load: u64, live: Live, filled: &mut Filled) -> Result<Array, String> {
        let (size, step) = (live.hi, &w.steps[w.at(load)]);
        let Some(addr) = effective_address(&decode(step.word), &step.x) else { return Ok(Array::Value { of: None }) };
        let t = self.trace(w, load + 1, &[live])?;
        let before = matches!(t.inputs[..], [i] if (w.k(i.at), i.addr, i.size) == (load, addr, size));
        let copied = if before { self.copied_before(w, load, addr, size, filled)? } else { self.copied(w, &t, filled)?.map(|(_, of)| of) };
        if let Some(of) = copied { return Ok(Array::Copied { of }); }
        let i = w.at(load);
        let of = self.owner_of(w, i, addr)?;
        Ok(if self.is_a_constant(w, i, addr, &t)? { Array::Constant { of } } else { Array::Value { of } })
    }

    /// Whether the function that stored the entry at `addr`, which the load at step `i` read, had it as a constant: `t` is the trace of it. One that it was given is another's.
    fn is_a_constant(&mut self, w: &Window, i: usize, addr: u64, t: &Trace) -> Result<bool, String> {
        if t.end != End::Done || !slice::by_the_code(t) || !slice::arithmetic(&w.steps, t).is_empty() { return Ok(false); }
        let Some(store) = stored_at(w, i, addr) else { return Ok(false) };
        let function = self.place(w, w.k(store))?.symbol;
        for c in slice::constants(&w.steps, t) { if self.place(w, w.k(c.at))?.symbol != function { return Ok(false); } }
        Ok(true)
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

    /// The function whose array the load at step `i` read: the one that stored the entry, or else the one that read it, where the entry is in its frame. `None` where it is in
    /// that of neither.
    fn owner_of(&mut self, w: &Window, i: usize, addr: u64) -> Result<Option<String>, String> {
        for i in stored_at(w, i, addr).into_iter().chain([i]) {
            if !self.is_in_its_frame(w, i, addr)? { continue; }
            let by = self.place(w, w.k(i))?;
            // The frame is that of the function whose symbol holds the instruction, and not of one that was put into it, if that function is the program's.
            if by.own { return Ok(Some(if self.is_programs(w.n, w.steps[i].pc) { by.symbol } else { by.nearest })); }
        }
        Ok(None)
    }

    /// Whether `addr` is in the frame of the function of step `i`: above `sp`, and below where that was when the function was called, or below its frame record. One that has no
    /// record still has its caller's in `x29`, and then `x30`, which is where it returns to, is in the caller and is not what the record has.
    fn is_in_its_frame(&mut self, w: &Window, i: usize, addr: u64) -> Result<bool, String> {
        let Step { pc, ref x, .. } = w.steps[i];
        if addr < x[31] { return Ok(false); }
        let called = (0..i).rev().find(|&i| w.steps[i].x[30] != x[30]).map(|i| &w.steps[i + 1]);
        self.reseek(w.n, w.k(i))?;
        let back = self.sess().read_mem(x[29] + 8, 8).and_then(|b| made::le(&b));
        let (syms, lr) = (self.syms_at(w.n), x[30] & VA_MASK);
        let is_its = |at: u64| syms.resolve(at).is_some_and(|(symbol, _)| syms.resolve(pc).is_some_and(|(of, _)| of == symbol));
        if called.is_some_and(|step| addr < step.x[31] && is_its(step.pc)) { return Ok(true); }
        Ok(addr < x[29] && (back.is_some_and(|back| back & VA_MASK == lr) || is_its(lr)))
    }

    /// Whether the value in the lowest bytes of the register `live`, just before the step at `end`, is a number of a text, all of it.
    pub(super) fn is_a_number(&mut self, w: &Window, end: u64, live: Live, f: &Followed, numbers: &mut Numbers) -> Result<bool, String> {
        let (Reg::X(reg), 0, None, What::Number) = (live.reg, live.lo, &f.cut, &f.what) else { return Ok(false) };
        let Some(digits) = Reader::new(&w.steps).held(w.at(end), reg, f.bytes.len() as u64) else { return Ok(false) };
        numbers.itself = self.text_of(w, &in_landmark(w, digits))?.map(|(addr, text)| (text, addr));
        Ok(numbers.itself.is_some())
    }

    /// The text that a number was read from, and its address. `None` where what lies between the digits says that it is not the number's, or what the program read before them.
    fn text_of(&mut self, w: &Window, digits: &Digits) -> Result<Option<(u64, String)>, String> {
        let (&(first, load), &(last, _)) = (&digits.of[0], &digits.of[digits.of.len() - 1]);
        let start = first - u64::from(digits.neg);
        if last - start >= TEXT_MAX { return Ok(None); }
        self.reseek(w.n, load as u64)?;
        let Some(text) = self.sess().read_mem(start, (last + 1 - start) as usize) else { return Ok(None) };
        // A `-` after a letter or a digit is no sign: `5-3`, `x-5`.
        let follows = digits.neg && self.sess().read_mem(start - 1, 1).is_some_and(|b| b[0].is_ascii_alphanumeric());
        if follows && is_read_on_to(w, w.at(load as u64), start) { return Ok(None); }
        if !is_text_of(digits, &text) { return Ok(None); }
        let (text, start) = self.with_its_sign(w, w.at(load as u64), String::from_utf8_lossy(&text).into_owned(), start)?;
        Ok(Some((start, text)))
    }

    /// `text`, a number's digits at `addr`, with the `-` before them where that is a sign: no letter, digit or point comes before it, as in `made::digits_at`, and the function whose step `load` read
    /// the first digit had read it before. A program that reads the sign by itself leaves it out of the digits. A `-` that only lies there, as where the literals `"--"` and `"301"` are side by side,
    /// is not the number's. The session stands at `load`: for a sum of a file's numbers `text_of` has just gone there for each of them.
    pub(super) fn with_its_sign(&mut self, w: &Window, load: usize, text: String, addr: u64) -> Result<(String, u64), String> {
        if text.starts_with('-') || !activation(&w.steps, load).0.into_iter().any(|j| j < load && slice::loaded_with(&w.steps[j], addr - 1, 1).is_some()) { return Ok((text, addr)); }
        let minus = self.sess().read_mem(addr - 1, 1).is_some_and(|b| b[0] == b'-');
        let is_sign = minus && !self.sess().read_mem(addr - 2, 1).is_some_and(|b| b[0].is_ascii_alphanumeric() || b[0] == b'.');
        Ok(if is_sign { (format!("-{text}"), addr - 1) } else { (text, addr) })
    }

    /// On with the text of a number, as from one that was parsed.
    pub(super) fn on_to_the_text(&mut self, w: &Window, number: &Number, f: &mut Followed, went: &mut Went) -> Turn {
        went.named = None;
        if number.code { return Turn::End; }
        let text = number.text.as_bytes();
        // Of one with something between its digits nothing says how it was written.
        let (i, digit) = made::digit_to_follow(text, 0).filter(|_| is_plain(&number.text)).map_or((number.digits[0].0 - number.input.addr, None), |(i, num, place)| (i as u64, Some((num, place))));
        let addr = number.input.addr + i;
        let Some(&(_, k)) = number.digits.iter().find(|d| d.0 == addr) else { return Turn::End };
        *f = Followed::byte(text[i as usize], digit);
        Turn::On { n: w.n, k, addr, size: 1 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: u64 = 0x1000;
    const SP: u64 = 0x8000;

    /// The steps `words`, each with the register that it left and what it left there, and one more after them.
    fn window(words: &[(u32, Option<(usize, u64)>)]) -> Window {
        let mut x = [0u64; 32];
        (x[1], x[31]) = (TEXT, SP);
        let mut steps = Vec::new();
        for &(word, left) in words.iter().chain(&[(0xd503_201f /* nop */, None)]) {
            steps.push(Step { pc: 0x100 + 4 * steps.len() as u64, word, x, nzcv: 0 });
            if let Some((r, value)) = left { x[r] = value; }
        }
        Window { n: 1, thread: 0, k0: 0, steps, short: None, unwritten: HashMap::new() }
    }

    fn digits(neg: bool, abs: u128, at: &[u64]) -> Digits { Digits { neg, abs, of: at.iter().map(|at| (TEXT + at, 0)).collect() } }

    /// The number `text` that step `at` had, which lies so far into the text.
    fn number(text: &str, from: u64, at: usize) -> Number {
        let (abs, size) = (text.parse::<u64>().unwrap(), text.len() as u64);
        let input = Input { addr: TEXT + from, size, at, float: false, cut: None };
        Number { input, num: Num { neg: false, abs }, text: text.into(), word: (abs as u32).to_le_bytes().to_vec(), digits: (0..size).map(|i| (TEXT + from + i, 0)).collect(), code: false, optimised: false }
    }

    #[test]
    fn a_text_is_the_numbers_where_nothing_else_lies_between_its_digits() {
        assert!(is_text_of(&digits(false, 1234, &[0, 2, 3, 4]), b"1,234"));
        assert!(is_text_of(&digits(false, 5_000_000_000, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]), b"5000000000"));
        assert!(!is_text_of(&digits(false, 1235, &[0, 2, 3, 4]), b"1,234"), "another number");
        assert!(!is_text_of(&digits(false, 1234, &[0, 2, 3, 4]), b"1;234") && !is_text_of(&digits(false, 1234, &[0, 3, 4, 5]), b"1,,234"));
        // A `-` in front is the number's.
        assert_eq!([&b"-34"[..], b" 34"].map(|text| is_text_of(&digits(true, 34, &[1, 2]), text)), [true, false]);
    }

    #[test]
    fn a_number_is_shown_as_the_register_had_it() {
        let left = |text: &str, word: u32, neg: bool| Number { num: Num::read(&word.to_le_bytes(), Some(neg)).unwrap(), word: word.to_le_bytes().to_vec(), text: text.into(), ..number("0", 0, 0) };
        assert_eq!(left("5000000000", 705_032_704, false).shown(|_| None), "705032704");
        // Whether it has a sign is known where its type is.
        assert_eq!([None, Some(true), Some(false)].map(|signed| left("6442450944", 1 << 31, false).shown(|_| signed)), ["2147483648 (-2147483648 as i32)", "-2147483648", "2147483648"]);
        assert_eq!(left("-34", 34u32.wrapping_neg(), true).shown(|_| None), "-34");
        // What the text says of all the bytes stands, whether the type of the result has a sign or none is known.
        assert_eq!([Some(true), None].map(|signed| left("4000000000", 4_000_000_000, false).shown(|_| signed)), ["4000000000", "4000000000"]);
        // Two parts of 291 that do not lie side by side are no number of their own.
        assert_eq!((one_part(0b11_0011, &[0x23, 1, 0, 0]), one_part(0b1100, &[0x23, 1, 0, 0])), (Bits { first: 0, width: 32 }, Bits { first: 2, width: 2 }));
    }

    #[test]
    fn a_number_below_0_that_was_cut_has_a_sign_still() {
        let cut = |first, width| {
            let mut n = Number { word: (-5_000_000_000i64).to_le_bytes().to_vec(), num: Num { neg: true, abs: 5_000_000_000 }, ..number("5000000000", 0, 0) };
            n.input.cut = Some(Bits { first, width });
            n
        };
        assert_eq!([Some(true), Some(false), None].map(|signed| cut(0, 32).shown(|size| signed.filter(|_| size == 4))), ["-705032704", "3589934592", "3589934592 (-705032704 as i32)"]);
        // Its type is asked for a number of so many bytes, and other bits of it are none.
        assert_eq!(cut(0, 32).shown(|size| Some(size == 4)), "-705032704");
        assert_eq!((cut(1, 32).shown(|_| Some(true)), cut(0, 31).shown(|_| Some(true))), ("1794967296".into(), "1442450944".into()));
    }

    #[test]
    fn a_number_that_was_moved_up_went_in_with_all_of_it() {
        let used = |index: bool, n: u64, last: &[(u32, Option<(usize, u64)>)], width: u32| {
            let w = window(&[&[(0xb940_0028 /* ldr w8, [x1] */, Some((8, n)))], last].concat());
            let trace = slice::trace_back(&w.steps, w.steps.len() - 1, &[Live { reg: Reg::X(9), lo: 0, hi: 4 }]);
            let mut all = number(&n.to_string(), 0, 0);
            all.input.cut = Some(Bits { first: 0, width });
            all.widen(&w.steps, &trace, index);
            all.input.cut.unwrap().width
        };
        let widened = |n: u64, last: &[(u32, Option<(usize, u64)>)], width: u32| used(false, n, last, width);
        let (large, doubled) = (3_000_000_000, Some((9, 1_705_032_704)));
        assert_eq!(widened(large, &[(0x531f_7909 /* lsl w9, w8, #1 */, doubled)], 31), 32);
        assert_eq!(widened(300, &[(0x2a08_6149 /* orr w9, w10, w8, lsl #24 */, Some((9, 44 << 24)))], 8), 32);
        // eor w9, w10, w8, lsl #5: a hash. And what a mask left of 200: and w10, w8, #0x7f; lsl w9, w10, #2; and w9, w9, #0xff
        assert_eq!(widened(1_000_000_000, &[(0x4a08_1549, Some((9, 1_935_228_928)))], 27), 32);
        assert_eq!(widened(200, &[(0x1200_190a, Some((10, 72))), (0x531e_7549, Some((9, 288))), (0x1200_1d29, Some((9, 32)))], 6), 7);
        // and w9, w10, w8, lsl #5: the bits that the other register leaves of a product.
        assert_eq!(widened(1_000_000_000, &[(0x0a08_1549, Some((9, 0)))], 27), 32);
        // Beside others where the register still has every bit: orr w9, w10, w8, lsl #8; lsr w9, w9, #4; and w9, w9, #0xff
        assert_eq!(widened(100, &[(0x2a08_2149, Some((9, 100 << 8))), (0x5304_7d29, Some((9, 100 << 4))), (0x1200_1d29, Some((9, 64)))], 4), 4);
        // The upper half that was put above another number, as `parse` hands one back: lsl w9, w8, #16; lsr w9, w9, #24
        assert_eq!(widened(100, &[(0x5310_3d09, Some((9, 100 << 16))), (0x5318_7d29, Some((9, 0)))], 16), 16);
        // One instruction that shifts and cuts to 8 bits is a product in one byte. It can be `(n & 127) * 2` too, and then the byte is what the mask was of. An index is none.
        let ubfiz = [(0x531f_1909 /* ubfiz w9, w8, #1, #7 */, Some((9, 144)))];
        assert_eq!((widened(200, &ubfiz, 7), widened(456, &ubfiz, 7), used(true, 200, &ubfiz, 7)), (32, 8, 7));
        // To 9 bits it is of no number that a type has: ubfiz w9, w8, #2, #7
        assert_eq!(widened(456, &[(0x531e_1909, Some((9, 288)))], 7), 7);
        // With 1 added to it: mov w9, #1; bfi w9, w8, #1, #7. Into another number it is a member beside that: and w9, w8, #1; bfi w9, w8, #1, #7
        let bfi = 0x331f_1909;
        assert_eq!(widened(456, &[(0x5280_0029, Some((9, 1))), (bfi, Some((9, 145)))], 7), 8);
        assert_eq!(widened(457, &[(0x1200_0109, Some((9, 1))), (bfi, Some((9, 147)))], 7), 7);
        // The same in three steps: lsl w9, w8, #1; orr w9, w9, w10, where the code has a 1 in w10, or orr w9, w9, #1; and w9, w9, #0xff
        for or in [0x2a0a_0129, 0x3200_0129] {
            assert_eq!(widened(456, &[(0x5280_002a, Some((10, 1))), (0x531f_7909, Some((9, 912))), (or, Some((9, 913))), (0x1200_1d29, Some((9, 145)))], 7), 8);
        }
        // Another number there: and w10, w8, #1, of an odd one.
        assert_eq!(widened(201, &[(0x1200_010a, Some((10, 1))), (0x531f_7909, Some((9, 402))), (0x2a0a_0129, Some((9, 403))), (0x1200_1d29, Some((9, 147)))], 7), 7);
        // Put beside others, and taken out again: lsl w9, w8, #5; ubfx w9, w9, #5, #3
        assert_eq!(widened(11, &[(0x531b_6909, Some((9, 11 << 5))), (0x5305_1d29, Some((9, 3)))], 3), 3);
        // 144 of 400 is what one byte has: and w10, w8, #0xff; lsl w9, w10, #1; and w9, w9, #0xff
        assert_eq!(widened(400, &[(0x1200_1d0a, Some((10, 144))), (0x531f_7949, Some((9, 288))), (0x1200_1d29, Some((9, 32)))], 7), 8);
    }

    #[test]
    fn a_text_goes_on_to_a_byte_that_was_read_like_the_one_before() {
        // ldrb w8, [x1], twice, as a loop reads, and once by another instruction.
        let read = |at: &[(u64, u64)]| Window { steps: at.iter().map(|&(pc, to)| { let mut x = [0; 32]; x[1] = TEXT + to; Step { pc, word: 0x3940_0028, x, nzcv: 0 } }).collect(), ..window(&[]) };
        assert!(is_read_on_to(&read(&[(0x100, 0), (0x100, 1)]), 2, TEXT + 1));
        assert!(!is_read_on_to(&read(&[(0x200, 0), (0x100, 1)]), 2, TEXT + 1) && !is_read_on_to(&read(&[(0x100, 0), (0x100, 1)]), 1, TEXT + 1));
    }

    #[test]
    fn a_number_that_a_mask_cleared_bits_of_went_in_with_all_of_it() {
        // w8 has 13, from a step before; what of it went on is bits 3 to 31.
        let widened = |last: &[(u32, Option<(usize, u64)>)]| {
            let w = window(&[&[(0x5280_01a8 /* mov w8, #13 */, Some((8, 13)))], last].concat());
            let trace = slice::trace_back(&w.steps, w.steps.len() - 1, &[Live { reg: Reg::X(9), lo: 0, hi: 4 }]);
            let mut n = number("13", 0, 0);
            n.input.cut = Some(Bits { first: 3, width: 29 });
            n.widen(&w.steps, &trace, false);
            n.input.cut
        };
        let (all, part) = (Some(Bits { first: 0, width: 32 }), Some(Bits { first: 3, width: 29 }));
        assert_eq!(widened(&[(0x121d_7109 /* and w9, w8, #0xfffffff8 */, Some((9, 8)))]), all);
        assert_eq!(widened(&[(0x1100_210a /* add w10, w8, #8 */, Some((10, 21))), (0x121d_7149 /* and w9, w10, #0xfffffff8 */, Some((9, 16)))]), all);
        // Shifted down they are a part that the program had.
        assert_eq!(widened(&[(0x5303_7d09 /* lsr w9, w8, #3 */, Some((9, 1)))]), part);
        // The parser had it in 64 bits, and what the mask cleared above it was nothing.
        let mut n = Number { word: vec![13, 0, 0, 0, 0, 0, 0, 0], ..number("13", 0, 0) };
        n.input.cut = part;
        let w = window(&[(0xd280_01a8 /* mov x8, #13 */, Some((8, 13))), (0x121d_7109, Some((9, 8)))]);
        n.widen(&w.steps, &slice::trace_back(&w.steps, 2, &[Live { reg: Reg::X(9), lo: 0, hi: 4 }]), false);
        assert_eq!(n.input.cut, Some(Bits { first: 0, width: 64 }));
    }

    #[test]
    fn digits_that_went_in_some_other_way_too_are_no_number() {
        let left = |numbers: &[Number], read: &[u64]| {
            let had = |n: &Number| (n.input.at as u64, Had { digits: Digits { neg: false, abs: n.num.abs.into(), of: n.digits.iter().map(|d| (d.0, 0)).collect() }, addr: n.input.addr, text: n.text.clone(), code: false, optimised: false });
            let mut all = Numbers { had: numbers.iter().map(had).collect(), ..Numbers::default() };
            let inputs: Vec<Input> = read.iter().map(|at| Input { addr: TEXT + at, size: 1, at: 0, float: false, cut: None }).collect();
            (all.leave_out(numbers, &inputs), all.had.len())
        };
        let (twelve, other) = (|| number("12", 0, 1), || number("34", 3, 2));
        assert_eq!(left(&[twelve(), other()], &[2]), (false, 2));
        assert_eq!(left(&[twelve(), other()], &[1]), (true, 1), "the 2 was read as a character");
        assert_eq!(left(&[twelve(), number("1", 0, 2)], &[]), (true, 0), "a prefix by itself");
        assert_eq!((left(&[number("3", 0, 1), number("4", 1, 2)], &[]), left(&[number("3", 0, 1), number("4", 2, 2)], &[])), ((true, 0), (false, 2)));
    }

    #[test]
    fn a_word_of_text_is_one_that_nothing_calculated_with() {
        let text = u64::from_le_bytes(*b"200,100,");
        let is = |last: &[(u32, Option<(usize, u64)>)], word: &[u8]| {
            let w = window(&[&[(0xf940_0028 /* ldr x8, [x1] */, Some((8, text)))], last].concat());
            let trace = slice::trace_back(&w.steps, w.steps.len() - 1, &[Live { reg: Reg::X(10), lo: 0, hi: 4 }]);
            is_carried_text(&w.steps, &trace, 0, word)
        };
        // str x8, [sp, #16]; ldrb w9, [sp, #20]; add w10, w9, #2
        let copied = [(0xf900_0be8, None), (0x3940_53e9, Some((9, b'1'.into()))), (0x1100_092a, Some((10, 51)))];
        assert!(is(&copied, b"200,100,") && !is(&copied, b"200\x00100,"));
        // mov x0, x8; and w10, w9, #15: x0 is no operand of that
        assert!(is(&[copied[0], copied[1], (0xaa08_03e0, Some((0, text))), (0x1200_0d2a, Some((10, 1)))], b"200,100,"));
        // add x10, x8, #2
        assert!(!is(&[(0x9100_090a, Some((10, text + 2)))], b"200,100,"));
    }
}
