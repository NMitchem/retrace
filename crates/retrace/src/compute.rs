//! What `explain` does where copying ends: an instruction computed the value, or a load read it from memory that nothing wrote. The value is traced back over
//! the instructions that ran (`slice`), what the trace found is judged (`made`), and this module gets the two what they ask for from the recording (the
//! window of instructions, the bytes a load read, whether anything wrote them), says the answer as text and as a step of the JSON, and gives the chase the
//! place in memory to go on from, where there is one.
//!
//! A child of `chase`, whose legs it goes between, in a file of its own because it needs only a leg's end and gives back only a place.

use super::*;
use crate::bits::low;
use crate::a64::{decode, Insn, Reg};
use crate::cuts;
use crate::explain::Step;
use crate::made::{self, Given, Made, Num, Source, Value, Why, Word};
use crate::whole;
use crate::slice::{self, address_seed, trace_back, trace_by_code, trace_some, Bits, Cause, Constant, Take, End, HeldIn, Input, Live, Of, OfWord, Part, Trace};
use std::collections::{BTreeSet, HashMap, HashSet};

#[path = "numbers.rs"]
mod numbers;
use numbers::{at_place, can_be_text, is_carried_text, is_chosen_by, Array, Number, Numbers};

/// The most times one `explain` says that a value was computed.
const COMPUTED_MAX: usize = 8;
/// The most inputs the text lists.
const INPUTS_SHOWN: usize = 8;
/// The most lines of the program that a step of the JSON lists.
const LINES_MAX: usize = 4;

/// Where a leg's copies ended at something that is not a copy: the instruction at `(n, k)` on `thread`, which stored the `size` bytes at `addr` that were
/// computed before it, or (`read`) loaded them from there, where nothing wrote them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Point { pub n: usize, pub k: u64, pub thread: u32, pub addr: u64, pub size: u64, pub read: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    Number,
    /// An IEEE float; the number the judge compares is its bits.
    Float,
    /// A byte of text. `digit`: the number its digits spell, and which of them the byte is, counted from the last.
    Text { digit: Option<(Num, u32)> },
}

/// The value the chase follows, and what is known of it.
#[derive(Clone, Debug)]
pub(crate) struct Followed {
    /// The value, of 1 to 8 bytes: as it lies in memory, unless it is `cut`.
    bytes: Vec<u8>,
    /// Where it is some of the bits of the bytes it lies in: those bytes, and its bits of them.
    cut: Option<(Vec<u8>, Bits)>,
    shown: String,
    /// The Rust type a write of it is shown as.
    pub(super) ty: String,
    signed: Option<bool>,
    what: What,
    /// What the assert expected, while the value is still the assert's own number.
    expected: Option<Num>,
    /// How many bits it can have, where its bytes are only the fewest that hold it, as nothing has said its type yet.
    most: Option<u32>,
    /// `signed` goes by the value and not by a type: it says nothing of another number.
    guessed: bool,
    /// The bytes are those of the number in the other order, as they lay in memory, the highest first. Only what stored them is looked for.
    round: bool,
    /// For the sign of a number in a text: where its first digit is, and that digit. No digit's arithmetic made the sign, so the chase goes on with the
    /// digit, from the text itself.
    pub(super) sign: Option<(u64, u8)>,
    /// A number of a text, or what one was computed from, whose size neither a type nor the formatter's code said: the bytes are those that a load read, and
    /// some of them can be another value's.
    of_text: bool,
}

impl Followed {
    /// The left operand of an assert, `bytes` of the type `ty`, whose message shows both sides.
    pub(super) fn operand(ty: &str, bytes: Vec<u8>, message: Option<&str>) -> Self {
        let (signed, what) = match ty.trim() {
            "f32" | "f64" => (None, What::Float),
            t => (Some(t.starts_with('i')), What::Number),
        };
        let integer = matches!(ty.trim().as_bytes(), [b'i' | b'u', rest @ ..] if rest == b"size" || rest.iter().all(u8::is_ascii_digit));
        let shown = if integer || what == What::Float { made::show(&bytes, signed, what == What::Float, false) } else { crate::explain::decode_value(&bytes, ty).unwrap_or_default() };
        let expected = message.filter(|_| integer).and_then(crate::explain::right_value).filter(|e| Num::read(&bytes, signed) != Some(*e));
        Followed { bytes, cut: None, shown, ty: ty.to_string(), signed, what, expected, most: None, guessed: false, round: false, sign: None, of_text: false }
    }

    /// The same number, where its type is not known and its bytes are the fewest that hold it.
    pub(super) fn of_any_width(self) -> Self { Followed { most: Some(64), guessed: true, ..self } }

    /// The number in the lowest `size` bytes of `word`, by the fewest bytes that hold it where it can have up to `most` bits.
    fn wide(word: u64, size: u64, most: Option<u32>, signed: Option<bool>) -> Self {
        let mut of = Self::number(word.to_le_bytes()[..size as usize].to_vec(), signed, false);
        if most.is_some() { of.narrowed(of.sizes(size).last().copied().unwrap_or(size)); }
        Followed { most, ..of }
    }

    /// Byte `i` of the text `left`, at `addr`, which the assert compared with `right`.
    pub(super) fn text(left: &[u8], right: &[u8], i: usize, addr: u64) -> Self {
        let digit = made::digit_to_follow(left, i);
        let expected = digit.and_then(|(d, num, _)| made::expected_in(left, right, d).filter(|e| *e != num));
        let sign = digit.filter(|(d, ..)| *d != i).map(|(d, ..)| (addr + (d - i) as u64, left[d]));
        Followed { expected, sign, ..Self::byte(left[i], digit.map(|(_, num, place)| (num, place))) }
    }

    fn byte(b: u8, digit: Option<(Num, u32)>) -> Self {
        Followed { bytes: vec![b], cut: None, shown: made::show(&[b], None, false, true), ty: "u8".into(), signed: None, what: What::Text { digit }, expected: None, most: None, guessed: false, round: false, sign: None, of_text: false }
    }

    /// The number after its sign, which `sign` said where to find.
    pub(super) fn after_sign(&self, digit: u8) -> Self {
        Followed { expected: self.expected, ..Self::byte(digit, self.digit()) }
    }

    /// The number in `bytes`, for a test of what looks for its last write.
    #[cfg(test)]
    pub(super) fn seen(bytes: Vec<u8>) -> Self { Followed { of_text: true, ..Self::number(bytes, Some(false), false) } }

    /// The value in `bytes`, an input's or a constant's.
    fn number(bytes: Vec<u8>, signed: Option<bool>, float: bool) -> Self {
        let mut f = Followed { shown: made::show(&bytes, signed, float, false), bytes, cut: None, ty: String::new(), signed, what: if float { What::Float } else { What::Number }, expected: None, most: None, guessed: false, round: false, sign: None, of_text: false };
        f.ty = f.type_of(f.bytes.len());
        f
    }

    /// The value of an `input`, in whose memory the bytes `there` lie.
    fn input(input: &Input, there: Vec<u8>, signed: Option<bool>) -> Self {
        let value = Self::number(input.value(there.clone()), signed, input.float);
        Followed { cut: input.cut.map(|bits| (there, bits)), ..value }
    }

    /// The number `num` of a text, in the `bytes` of the register that a formatter held it in. One that had only the magnitude goes on with that. `told`: the
    /// formatter's code says that the number is these bytes, all of them.
    fn held(num: &Num, bytes: &[u8], told: bool) -> Self {
        let signed = Num::read(bytes, Some(true)).is_some_and(|n| n.neg);
        let sign = match (signed, num.neg && num.holds(made::le(bytes).unwrap_or(0), bytes.len() as u64)) { (true, holds) => Some(holds), _ => None };
        Followed { of_text: !told, ..Self::number(bytes.to_vec(), sign, false) }
    }

    /// Whether the lowest `width` bits of `word` are the number with nothing more above it than zeros, or copies of its sign.
    fn is_all_of(&self, word: u64, width: u32) -> bool {
        let (above, own) = (word >> self.width(), self.width());
        above == 0 || above == low(width - own) && self.word() >> (own - 1) & 1 == 1
    }

    /// The same number in the `bytes`, of which its own are the first, where all of them are that number too.
    pub(super) fn in_more(&self, bytes: &[u8]) -> Option<Self> {
        let wide = Followed { of_text: true, ty: self.type_of(bytes.len()), bytes: bytes.to_vec(), ..self.clone() };
        (bytes.starts_with(&self.bytes) && wide.bytes().holds(self.size())).then_some(wide)
    }

    /// The Rust type of `size` bytes that hold the value.
    fn type_of(&self, size: usize) -> String {
        let letter = match self.what { What::Float => 'f', _ if self.shown.starts_with('-') => 'i', _ => 'u' };
        format!("{letter}{}", 8 * size.next_power_of_two())
    }

    fn digit(&self) -> Option<(Num, u32)> { match self.what { What::Text { digit } => digit, _ => None } }

    /// How many bytes it lies in.
    pub(super) fn size(&self) -> u64 { self.cut.as_ref().map_or(&self.bytes, |(there, _)| there).len() as u64 }

    /// The bytes that are followed, as they lie in memory, and which of their bits.
    pub(super) fn bytes(&self) -> Kept<'_> {
        match &self.cut {
            Some((there, bits)) => Kept { cut: Some(*bits), ..Kept::from(there.as_slice()) },
            None => Kept { of_text: self.of_text.then_some(self.signed == Some(true)), plain: self.what == What::Number && self.signed == Some(false), ..Kept::from(self.bytes.as_slice()) },
        }
    }

    /// Whether a number of `size` bytes that it was made of has a sign, as far as its own type tells: not where that has another size.
    fn signed_as(&self, size: usize) -> Option<bool> { self.signed.filter(|&signed| size == self.bytes.len() && (signed || !self.guessed)) }

    /// How many bits it has.
    fn width(&self) -> u32 { self.cut.as_ref().map_or(8 * self.bytes.len() as u32, |(_, bits)| bits.width) }

    /// It, to be held against what a step had or made.
    fn as_bits(&self) -> check::Number { check::Number::new(self.word(), self.width()) }

    /// The bits of `live`, which holds the bytes it lies in, that are its own.
    fn bits_in(&self, live: Live) -> u128 {
        match &self.cut { Some((_, bits)) => u128::from(bits.mask()) << (8 * live.lo), None => slice::span(live.lo, live.hi) }
    }

    /// `lw`, the last write to the bytes it lies in, with what the write made of its own bits.
    pub(super) fn written(&self, lw: J) -> J {
        if self.round { return match lw { J::Obj(v) => J::Obj(overlay(v, vec![("network_order", J::Bool(true))])), lw => lw }; }
        // Three bytes are no number that a type has, and are shown as bits too.
        let odd = Some(Bits { first: 0, width: self.width() }).filter(|_| !self.bytes.len().is_power_of_two());
        let (Some(bits), J::Obj(v)) = (self.cut.as_ref().map(|(_, bits)| *bits).or(odd), &lw) else { return lw };
        let below = self.shown.starts_with('-');
        let of = |s: &str| crate::explain::bytes_of_hex(s).and_then(|b| made::le(&b)).map_or(J::Null, |word| {
            let part = bits.from(word);
            let part = if below && part >> (bits.width - 1) == 1 { part | !low(bits.width) } else { part };
            J::Str(part.to_le_bytes()[..bits.bytes() as usize].iter().map(|b| format!("{b:02x}")).collect())
        });
        let mut v: Vec<(&'static str, J)> = v.iter().map(|(key, value)| match (*key, value) { (key @ ("value_before" | "value_after"), J::Str(s)) => (key, of(s)), (key, value) => (key, value.clone()) }).collect();
        v.push(("bits", J::Arr(vec![J::UInt(bits.first.into()), J::UInt((bits.first + bits.width - 1).into())])));
        J::Obj(v)
    }

    /// Whether the bytes are a number's in the other order.
    pub(super) fn is_round(&self) -> bool { self.round }

    fn is_text(&self) -> bool { matches!(self.what, What::Text { .. }) }

    /// The value for the judge. A float is the number its bits are, which a copy of it holds.
    fn value(&self) -> Value {
        match self.what {
            What::Text { .. } => Value::Byte(self.bytes[0]),
            What::Float => Value::Number { num: Num { neg: false, abs: self.word() }, size: self.bytes.len() as u64, signed: Some(false) },
            What::Number => Value::Number { num: Num::read(&self.bytes, self.signed).unwrap_or(Num { neg: false, abs: 0 }), size: self.bytes.len() as u64, signed: self.signed },
        }
    }

    fn word(&self) -> u64 { made::le(&self.bytes).unwrap_or(0) }

    /// The sizes the value can be looked for in: `size` bytes, and where nothing says that all of them are the value's, down to the fewest that hold it.
    fn sizes(&self, size: u64) -> Vec<u64> {
        let held = self.bytes();
        std::iter::once(size).chain(held.fewer().into_iter().filter(|&s| s < size)).collect()
    }

    /// Whether its first `size` bytes are the same number.
    fn fits(&self, size: u64) -> bool {
        let number = |bytes: &[u8]| Num::read(bytes, self.signed);
        self.what == What::Number && self.cut.is_none() && number(&self.bytes).is_some_and(|n| self.bytes.get(..size as usize).and_then(number) == Some(n))
    }

    /// The value in the `size` first of its bytes.
    fn narrowed(&mut self, size: u64) {
        if let Some((there, _)) = &mut self.cut { there.truncate(size as usize); return; }
        if size as usize == self.bytes.len() { return; }
        self.bytes.truncate(size as usize);
        self.ty = self.type_of(size as usize);
    }

    /// What is left of it to follow after a leg that ended with `less`.
    pub(super) fn only(&mut self, less: Option<Less>) {
        match less { Some(Less::Whole(size)) => self.narrowed(size), Some(Less::First) => self.first_byte(), None => {} }
    }

    /// Only the first of its bytes is followed on, a number of its own, which is no longer the assert's.
    fn first_byte(&mut self) {
        if let Some((there, bits)) = &self.cut {
            // The bits of it that lie there, or of a value that has none there the ones beside it, which are no more than the first byte's.
            let bits = Bits { width: bits.width.min(8 - bits.first), ..*bits };
            *self = Self::input(&Input { addr: 0, size: 1, at: 0, float: false, cut: Some(bits) }, vec![there[0]], Some(false));
        } else if self.bytes.len() > 1 { *self = Self::number(vec![self.bytes[0]], Some(false), false); }
    }
}

/// Where the chase goes on.
pub(super) enum Turn {
    /// At the last write, before the instruction at `(n, k)`, to the `size` bytes at `addr`, which that instruction read.
    On { n: usize, k: u64, addr: u64, size: u64 },
    End,
}

/// What `Exec::made_another` found.
enum Another {
    None,
    /// The chase goes on with the lowest `size` bytes of `reg`, just before the step at `k`.
    Of { k: u64, reg: u8, size: u64 },
    /// It was computed too often, or the other number is the one that the assert expected.
    End,
}

/// A step that kept the lowest `kept` bits of a number.
struct Narrow { n: usize, thread: u32, at: Place, kept: u32 }

/// The instructions that ran on one thread up to a point, one landmark's at the most, and what was asked of the recording about them. A trace that wants
/// more of them makes the window longer, so a step is known by its position and not by its index.
struct Window { n: usize, thread: u32, k0: u64, steps: Vec<Step>, short: Option<String>, unwritten: HashMap<(u64, u64), bool> }

impl Window {
    fn at(&self, k: u64) -> usize { (k - self.k0) as usize }
    fn k(&self, i: usize) -> u64 { self.k0 + i as u64 }
}

/// What the address of a load was made of, which is what tells apart the memory it read where nothing wrote that.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Address {
    /// Constants of the code alone: a literal, a number the program has in its data.
    Literal,
    /// The same and something computed: an entry of a table.
    Table,
    /// Anything else, a pointer read from memory above all, and what is not known.
    Pointer,
}

/// An entry of a table or of an array in a frame among the inputs, and what is known of it. `of`: what chose it, each with the bytes that it lies in. `untold`: something in
/// memory did, and that is not all of it.
struct Chosen { input: Input, of: Vec<(Input, Vec<u8>)>, untold: bool, array: Option<Array> }

/// An entry of a table in the code that went into a number: the load of it, and what chose it, which did not. `of`: the memory that its index came from, however many
/// tables that went through. None where the code counted up to it, or had the index too. `told`: that is all that its address was made of. `array`: it is one of an array in a frame.
struct Entry { input: Input, of: Vec<Input>, told: bool, array: Option<Array> }

/// A trace with each of its inputs settled: `inputs` are memory that something wrote (or that a pointer led to), with the bytes each load read, and the entries of tables
/// that such memory chose.
struct Settled {
    trace: Trace,
    inputs: Vec<(Input, Vec<u8>)>,
    /// The bytes that each of them lies in, which are its own but for one that is some of their bits.
    there: Vec<Vec<u8>>,
    constants: Vec<Constant>,
    /// Of each input that is a part of the word it was in: the word.
    words: Vec<(Source, Word)>,
    /// The inputs of the trace that came from `inputs`: those, and the entries of tables whose index did.
    through: Vec<Input>,
    /// The entries among `inputs`.
    chosen: Vec<Chosen>,
    /// The numbers and the text that were loaded from the code's own data, and the text that chose one of them, with their bytes.
    loaded: Vec<(Input, Vec<u8>)>,
    /// The value is an entry of a table in the code, which the load at this step read.
    table: Option<usize>,
    /// For the load of each constant and of `table`: the steps that made its address of the code's (`adrp`).
    bases: HashMap<usize, Vec<usize>>,
    /// The loads of constants that are less than what the load read (`in_a_block`).
    blocks: HashSet<usize>,
    /// The numbers of a text among `inputs` and among what chose the entries (`numbers`), and the text whose number the value itself is.
    numbers: Vec<Number>,
    itself: Option<(String, u64)>,
    /// Numbers of the code's own text went into it that are not among `inputs`: optimised code calculated with them.
    hidden: bool,
    /// What chose an entry and is some of the bits of a word: that word, its address and its bytes.
    wider: Vec<(Input, Word, u64, Vec<u8>)>,
    /// The bytes that the value is, the highest first, where they lay in memory in another order (`slice::turned`).
    turned: Vec<Given>,
}

/// Whether the load at `step` read the `size` bytes at `addr` into a register that is wider than a number, with what lies beside them, as one that copies a
/// struct or an array does. How many of the bytes are one number is then not known: they can be the upper ones of a longer one.
fn in_a_block(step: &Step, addr: u64, size: u64) -> bool { size < 8 && slice::loaded_with(step, addr, size).is_some_and(|(_, bytes)| bytes > 8) }

/// What the code has of a value, `a constant`, or `in a block of constants`.
fn in_code(block: bool) -> &'static str { if block { "in a block of constants" } else { "a constant" } }

/// What is said where constants that were loaded went into a number beside memory, and are not listed; and in the JSON, there and where no input is.
const AND_CONSTANTS: &str = ", and constants in the code";
const UNLISTED: (&str, J) = ("unlisted_constants", J::Bool(true));

impl Settled {
    /// Whether step `i` made the value `f`, by itself or as a member of a word, which it is not where a longer number was put there: 11, of which three bits went on, was cut later.
    fn made(&self, steps: &[Step], i: usize, f: &Followed) -> Option<bool> {
        // One that put the bits in where they were, beside others, is no step that moved them.
        let put = || self.trace.passed.iter().find(|take| take.at == i && cuts::inserts(steps[i].word)).map(|take| take.bits);
        let part = self.trace.parts.get(&i).copied().or_else(put);
        let below = || f.shown.starts_with('-') && check::made_below(steps, i, f.as_bits(), part);
        check::made(steps, i, f.as_bits(), part).map(|did| did || below() || check::made_member(steps, i, f.as_bits(), part) && !part.is_some_and(|part| slice::was_longer(steps, i, part)))
    }

    /// The input is `all`, which has more bits of the number than `input` and lies in the bytes `there`.
    fn take_as(&mut self, input: &Input, all: Input, there: Vec<u8>) {
        let Some(n) = self.inputs.iter().position(|(i, _)| i == input) else { return };
        self.inputs[n] = (all, all.value(there.clone()));
        self.there[n] = there;
        for i in self.trace.inputs.iter_mut().chain(&mut self.through).chain(self.chosen.iter_mut().map(|e| &mut e.input)) { if i == input { *i = all; } }
        self.words.retain(|(source, _)| *source != Source::Memory(*input));
    }

    /// The input is a part of another one, and is not listed by itself.
    fn leave_out(&mut self, input: &Input) {
        let Some(n) = self.inputs.iter().position(|(i, _)| i == input) else { return };
        self.inputs.remove(n);
        self.there.remove(n);
        for list in [&mut self.trace.inputs, &mut self.through] { list.retain(|i| i != input); }
        self.chosen.retain(|e| e.input != *input);
        self.words.retain(|(source, _)| *source != Source::Memory(*input));
    }

    /// The number of a text that `input` stands for.
    fn number(&self, input: &Input) -> Option<&Number> { self.numbers.iter().find(|n| n.input == *input) }

    /// What is known of `input`, where that is an entry of a table or an array.
    fn entry(&self, input: &Input) -> Option<&Chosen> { self.chosen.iter().find(|e| e.input == *input) }

    /// Whether `input` is an entry that the code has: what chose it is then all that can be followed.
    fn is_the_codes(&self, input: &Input) -> bool { self.entry(input).is_some_and(|e| !matches!(e.array, Some(Array::Value { .. }))) }

    /// Whether every input is a number of a text that the code has, or an entry of a table that nothing but such a number chose.
    fn is_of_the_codes_text(&self) -> bool {
        let text = |i: &Input| self.number(i).is_some_and(|n| n.code);
        let entry = |i: &Input| self.is_the_codes(i) && self.entry(i).is_some_and(|e| e.of.iter().all(|(i, _)| text(i)));
        !self.inputs.is_empty() && self.inputs.iter().all(|(i, _)| text(i) || entry(i))
    }

    /// The memory that the value came from, and that the entries of tables were chosen by, with its bytes.
    fn memory_inputs(&self) -> Vec<(Input, Vec<u8>)> {
        let itself = self.inputs.iter().filter(|(i, _)| !self.is_the_codes(i)).cloned();
        let mut all: Vec<(Input, Vec<u8>)> = itself.chain(self.chosen.iter().flat_map(|e| &e.of).map(|(i, there)| (*i, i.value(there.clone())))).collect();
        all.sort_by_key(|(i, _)| (i.at, i.addr, i.cut));
        // Memory that was read twice is listed once, as it is in a trace.
        let mut seen: Vec<Input> = Vec::new();
        all.retain(|(i, _)| { let new = !seen.iter().any(|other| other.is_at(i)); if new { seen.push(*i); } new });
        all
    }

    /// The text in memory, or else in the code, whose digits spell the number that is followed, and its address: a parser can look each digit up in a table. An entry that is
    /// anything else than the digit of its character is a number of its own, as a count is.
    fn spelled(&self, f: &Followed) -> Option<(String, u64)> {
        let Value::Number { num, .. } = f.value() else { return None };
        if self.itself.is_some() || !self.numbers.is_empty() { return self.itself.clone(); }
        let digit = |b: u8| (b as char).to_digit(36).map(u64::from);
        let is_digit = |e: &Chosen| {
            let entry = self.inputs.iter().find(|(i, _)| *i == e.input).and_then(|(_, b)| made::le(b));
            let by = match &e.of[..] { [(i, there)] => match i.value(there.clone())[..] { [b] => digit(b), _ => None }, _ => None };
            entry.is_some() && entry == by && matches!(e.array, None | Some(Array::Copied { .. }))
        };
        if !self.chosen.iter().all(is_digit) { return None; }
        let memory = self.memory_inputs();
        if memory.is_empty() { made::parsed(&self.loaded, &num) } else if self.chosen.is_empty() { None } else { made::parsed(&memory, &num) }
    }

    /// On with what chose the entries of tables that a number was made of, where that is all it had from memory: a wrong index is as often the fault as a wrong entry.
    fn to_the_index(&self, exec: &mut Exec, w: &Window, f: &mut Followed, went: &mut Went) -> Turn {
        let (Some((index, there)), [_]) = (self.chosen.first().and_then(|e| e.of.first()), self.memory_inputs().as_slice()) else { return Turn::End };
        if self.chosen.iter().any(|e| e.untold) { return Turn::End; }
        if let Some(number) = self.number(index) { return exec.on_to_the_text(w, number, f, went); }
        went.named = None;
        // The program had the word, and took the index out of it.
        if let Some((_, word, addr, there)) = self.wider.iter().find(|(i, ..)| i == index) {
            let all = Input { addr: *addr, size: word.size, at: index.at, float: false, cut: None };
            *f = Followed::input(&all, there.clone(), None);
            return Turn::On { n: w.n, k: w.k(index.at), addr: *addr, size: word.size };
        }
        *f = Followed::input(index, there.clone(), None);
        Turn::On { n: w.n, k: w.k(index.at), addr: index.addr, size: index.size }
    }

    /// It, to be held against what a step had.
    fn as_bits(&self, given: &Given) -> check::Number {
        let width = match given.source { Source::Memory(i) => i.width(), _ => self.word(given).map_or(8 * given.bytes.len() as u32, |word| word.bits.width) };
        check::Number::new(made::le(&given.bytes).unwrap_or(0), width)
    }

    /// The word that `given` is a part of.
    fn word(&self, given: &Given) -> Option<&Word> { self.words.iter().find(|(source, _)| *source == given.source).map(|(_, word)| word) }

    /// What a memory input or a constant is known by.
    fn origin(&self, steps: &[Step], given: &Given) -> slice::Whence {
        match given.source {
            Source::Memory(input) => slice::Whence::Memory(slice::bits_of(&input)),
            // A constant that was loaded is known by its bits too, and one that an instruction made by that.
            Source::Constant { at, first } if matches!(crate::a64::decode(steps[at].word), crate::a64::Insn::Load { .. }) => {
                let width = self.word(given).map_or(8 * given.bytes.len() as u64, |word| word.bits.width.into());
                slice::Whence::Memory(first..first + width)
            }
            Source::Constant { at, .. } => slice::Whence::Step(at),
            Source::Joined(i) => slice::Whence::Step(self.trace.joined[i].at),
        }
    }

    /// What the text says of an input after its value. What the assert expected comes first, as it is said of the input and not of the word it is in.
    fn notes(&self, given: &Given) -> String {
        let expected = if given.expected { ", the value the assert expected" } else { "" };
        let joined = match given.source { Source::Joined(i) => format!(", put together of {} places in memory", self.trace.joined[i].places().len()), _ => String::new() };
        let number = match given.source { Source::Memory(input) => self.number(&input).map(Number::said), _ => None };
        format!("{expected}{joined}{}{}", self.word(given).map_or(String::new(), |word| format!(", {}", word.said())), number.unwrap_or_default())
    }

    /// `given`, which is not what the assert expected where it is some bits of a longer number: that 45 without its lowest three is 5 is chance, and the line that made 45 is still
    /// to be found. Whole bytes are a field of a struct, a number by itself.
    fn of_chance(&self, given: Given) -> Given {
        let some_bits = |word: &Word| !word.bits.is_bytes();
        let part = self.word(&given).is_some_and(some_bits) || matches!(given.source, Source::Memory(input) if self.number(&input).and_then(Number::part).as_ref().is_some_and(some_bits));
        Given { expected: given.expected && !part, ..given }
    }

    /// `made`, of numbers that the code's own text has, with the code's other numbers beside them.
    fn with_constants(&self, made: Made, f: &Followed) -> Made {
        let numbers = match made { Made::From(given) => vec![given], Made::Several(givens) => givens, made => return made };
        let constants = match made::judge(&self.trace, &[], &self.constants, &f.value(), f.expected.as_ref()) { Made::From(given) => vec![given], Made::Several(givens) => givens, _ => vec![] };
        let mut all: Vec<Given> = numbers.into_iter().chain(constants).map(|given| self.of_chance(given)).collect();
        if all.len() == 1 { Made::From(all.remove(0)) } else { Made::Several(all) }
    }

    /// Whether the number that `input` is has a sign: by the instruction that used it, or else by the type of what was made of it. Some of the bits of a word have none.
    fn sign_of(&self, steps: &[Step], input: &Input, f: &Followed) -> Option<bool> { self.sign_told(steps, input, f).or(input.cut.map(|_| false)) }

    /// The same of a number that can have been one of its own where it was written, though it was read as a part of a word.
    fn sign_told(&self, steps: &[Step], input: &Input, f: &Followed) -> Option<bool> {
        // An instruction that read one byte of it without a sign says nothing of the number that was loaded. Above it can be other members that are all ones, as 255 of a white is: the number
        // that was made of it says that it has a sign, where that has no more bits, or got them after the calculation: `(a + b) as i8` in an `i32`.
        let of = slice::Whence::Memory(slice::bits_of(input));
        let no_more = f.width() <= input.width() || slice::made_no_more(steps, &self.trace, input.at, &of, input.width());
        if f.signed == Some(true) && no_more && self.is_below_ones(steps, input) { return Some(true); }
        slice::signed_by(steps, &self.trace, input.at, &of, f.width() > input.width() && input.cut.is_none()).or(f.signed_as(input.size as usize))
    }

    /// Whether `input` is the lowest bytes of a longer number below 0 that its load read, whose others only have its sign: the 236 of an i32 of -20.
    fn is_below_ones(&self, steps: &[Step], input: &Input) -> bool {
        let part = self.trace.cut.iter().find(|part| part.input == *input && part.addr == input.addr && part.size > input.size && input.cut.is_none());
        let Some((part, (reg, lo))) = part.zip(slice::read_into(&steps[input.at], input.addr, input.size)) else { return false };
        let from = 8 * input.size as u32 - 1;
        let left = steps.get(input.at + 1).map_or(0, |after| after.x[usize::from(reg)].checked_shr(8 * lo as u32 + from).unwrap_or(0));
        let bits = low(8 * part.size as u32 - from);
        left & bits == bits
    }

    /// Whether the lowest bits of a number of a text, which are all of it that went into the value `f`, have a sign: where an instruction filled what is above them with the last of
    /// them, or a number with more bits was made of them and none did. Of one that was below 0 the latter says nothing.
    fn sign_of_part(&self, steps: &[Step], n: &Number, f: &Followed) -> Option<bool> {
        let bits = n.part()?.bits;
        match slice::sign_width(steps, &self.trace, n.input.at, &slice::Whence::Step(n.input.at)) {
            Some(width) => (width == bits.width).then_some(true),
            None => (f.width() > bits.width && !n.num.neg).then_some(false),
        }
    }

    /// The memory inputs that `judge` found, with one in the place of those that are pieces of one number: it was put together before what computed with it.
    fn operands(&self, steps: &[Step], made: Made, f: &Followed) -> Made {
        let shown = |g: Given| match g.source {
            // Its sign is the expected number's.
            _ if g.expected => g,
            Source::Memory(input) if self.number(&input).is_some() => Given { shown: self.number(&input).map(|n| n.shown(|size| self.sign_of_part(steps, n, f).or(f.signed_as(size)))).unwrap_or_default(), ..g },
            Source::Memory(input) if !f.is_text() => Given { shown: made::show(&g.bytes, self.sign_of(steps, &input, f).or(self.word(&g).map(|_| false)), input.float, false), ..g },
            Source::Constant { at, .. } if !f.is_text() && f.what != What::Float && !self.constants.iter().any(|c| c.at == at && c.float) => {
                let (value, all) = (made::le(&g.bytes).unwrap_or(0), 8 * g.bytes.len() as u32);
                // A byte of 205 that is divided as an `i32` has zeros above it there.
                let told = slice::signed_in(steps, &self.trace, at, &self.origin(steps, &g), all, false);
                // `mov w8, #236` is -20 where it is taken for a byte with a sign.
                if let Some(width) = slice::sign_width(steps, &self.trace, at, &self.origin(steps, &g)).filter(|&width| width < all && value >> (width - 1) == 1) {
                    return Given { shown: made::show(&(value | !low(width)).to_le_bytes()[..g.bytes.len()], Some(true), false, false), ..g };
                }
                // The code has an i16 of -29006 as 36530, and that can be what the program has: it is as wide as the number that was made of it, or as what went on of it.
                let short = |own: u32| matches!(own, 8 | 16 | 32) && own < all && value >> (own - 1) == 1;
                let went_on = self.trace.parts.get(&at).filter(|&&bits| bits != 0).map(|&bits| Bits::of(bits)).filter(|bits| bits.first == 0).map(|bits| bits.width);
                if let Some(own) = [Some(f.width()).filter(|_| f.signed == Some(true)), went_on].into_iter().flatten().find(|&own| told.is_none() && short(own)) {
                    return Given { shown: made::show(&g.bytes[..own as usize / 8], None, false, false), ..g };
                }
                Given { shown: made::show(&g.bytes, told.or(f.signed_as(g.bytes.len())).or(self.word(&g).map(|_| false)), false, false), ..g }
            }
            _ => g,
        };
        let mut givens = match made { Made::Several(givens) => givens.into_iter().map(|g| shown(self.of_chance(g))).collect::<Vec<_>>(), Made::From(given) => vec![shown(self.of_chance(given))], made => return made };
        for (i, joined) in self.trace.joined.iter().enumerate() {
            let is_piece = |g: &Given| match g.source { Source::Memory(input) => joined.of.contains(&input), Source::Constant { at, .. } => joined.of.iter().any(|i| i.at == at), Source::Joined(_) => false };
            let Some(first) = givens.iter().position(&is_piece).filter(|_| givens.iter().filter(|g| is_piece(g)).count() == joined.of.len()) else { continue };
            let bits = Bits::of(joined.bits);
            let bytes = bits.from(steps[joined.at].x[usize::from(joined.reg)]).to_le_bytes()[..bits.bytes() as usize].to_vec();
            let expected = bits.width > 8 && f.expected.is_some_and(|e| e.holds_bits(made::le(&bytes).unwrap_or(0), bits.width));
            let one = Given { source: Source::Joined(i), shown: made::show(&bytes, f.signed_as(bytes.len()), false, false), bytes, expected };
            givens.retain(|g| !is_piece(g));
            givens.insert(first.min(givens.len()), one);
        }
        if givens.len() == 1 { Made::From(givens.remove(0)) } else { Made::Several(givens) }
    }
}

/// Whether two numbers as they are shown, `-64314` and `4294902982 (-64314 as i32)`, are the same bits: one of them can be shown with a sign that it is known to have.
fn same_bits(a: &str, b: &str) -> bool {
    let read = |s: &str| -> Option<i128> { s.split(|c: char| !c.is_ascii_digit() && c != '-').find_map(|n| n.parse().ok()) };
    // A width that both fit in, with a sign or without, and in which they are the same.
    let same = |(x, y): (i128, i128)| [8, 16, 32, 64].iter().any(|n| (x - y) % (1 << n) == 0 && [x, y].iter().all(|v| (-(1 << (n - 1))..1 << n).contains(v)));
    a == b || read(a).zip(read(b)).is_some_and(same)
}

/// Where a step of the answer is.
#[derive(Clone)]
struct Place {
    k: u64,
    /// `{function, file, line}` of the program: of the instruction, where its line is one to go by, or of the nearest call in the program's code when the
    /// instruction is not in it. A call's own line always is.
    line: Option<J>,
    /// The function whose symbol holds the instruction, and whether it is the program's own.
    function: String,
    own: bool,
    /// The program's nearest function, else the instruction's own. Empty where nobody knows which step it was.
    nearest: String,
}

/// Where a value of the code's is: in the function at `of`, when it is known which one has it, and read at `read`.
struct Home { of: Option<Place>, read: Place }

impl Home {
    fn place(&self) -> &Place { self.of.as_ref().unwrap_or(&self.read) }

    /// `function` of the JSON, and `read_in` when the function that read the value is another one, or the only one known.
    fn fields(&self) -> Vec<(&'static str, J)> {
        let read_in = self.of.as_ref().is_none_or(|p| p.function != self.read.function).then(|| ("read_in", J::Str(self.read.function.clone())));
        [("function", J::Str(self.place().function.clone()))].into_iter().chain(read_in).collect()
    }
}

impl Place {
    /// ` at FILE:LINE`, or ` in F` where the program has no line.
    fn at(&self) -> String {
        match self.line.as_ref().and_then(crate::explain::frame_loc) { Some(at) => format!(" at {at}"), None if self.nearest.is_empty() => String::new(), None => format!(" in {}", self.nearest) }
    }

    /// The place of a step that isn't known, which was after the one at `k`.
    fn unknown(k: u64) -> Place { Place { k, line: None, function: String::new(), own: false, nearest: String::new() } }

    /// ` in F`, F the instruction's own function, and how the program got there. `what` is the words before F.
    fn within(&self, what: &str) -> String {
        let at = self.line.as_ref().and_then(crate::explain::frame_loc);
        match (at, self.own) {
            (Some(at), true) => format!(" {what} {} at {at}", self.function),
            (Some(at), false) => format!(" {what} {}, called from {} at {at}", self.function, self.nearest),
            (None, _) => format!(" {what} {}", self.function),
        }
    }
}

/// Memory just before a step: the landmark and the step, and the address.
type Spot = ((usize, u64), u64);

/// Whether a function, by its name in the C library or a variant's (`_platform_memmove`, `memcpy$VARIANT$Zva`), copies a block: as many bytes as its third
/// argument says, from the address in its second. It reads some of them at an address that it makes of that number. The functions that copy a string
/// (`strcpy`, `memccpy`) are told a limit at the most.
fn copies_a_block(function: &str) -> bool {
    let bare = function.trim_start_matches('_');
    let bare = bare.strip_prefix("platform_").unwrap_or(bare);
    matches!(bare.split('$').next(), Some("memmove" | "memcpy"))
}

/// How far around a byte its number is looked for: the digits of a `u64`, a sign, and what is before that.
const AROUND: u64 = 22;

/// Where to read the text that a byte was written into: the block that was copied first after it was written, whose ends are known and which is all that
/// the formatter wrote; and where no block was copied, every place the byte lay, whose neighbours can be of another variable.
fn texts_of(seen: &[Seen]) -> &[Seen] {
    match seen.iter().rposition(|s| s.block.is_some()) { Some(i) => &seen[i..=i], None => seen }
}

/// Whether a source file is the Rust distribution's, a dependency's, or a header of Apple's SDK or of the compiler, as `htons` of C has its shifts in, and not the program's.
fn of_a_library(file: &str) -> bool {
    ["/rustc/", "/rustlib/", "/.cargo/registry/", "/.cargo/git/", ".sdk/usr/", ".xctoolchain/usr/", "/CommandLineTools/usr/"].iter().any(|dir| file.contains(dir))
}

/// Whether the function of `frame` is the program's own, by its symbol: its image, and `source`, the file the function itself is in, where that is known, and
/// its name where it is not. A method of a primitive (`<u16>::from_str_radix`, `<str>::parse`, `<[u8]>::to_vec`) has no crate in its name.
///
/// Never by the frame's own `file`, which is what the debug info gives for the instruction the frame is at: for one that makes a constant that can be a
/// neighbour's, and a library's.
fn programs(frame: &J, source: Option<&str>) -> bool {
    use crate::explain::{get_str, is_own_frame};
    const PRIMITIVES: [&str; 18] = ["u8>", "u16>", "u32>", "u64>", "u128>", "usize>", "i8>", "i16>", "i32>", "i64>", "i128>", "isize>", "f32>", "f64>", "bool>", "char>", "str>", "["];
    let Some(name) = get_str(frame, "function") else { return false };
    if get_of(frame, "library").is_some_and(|l| *l != J::Null) { return false; }
    if let Some(file) = source { return !of_a_library(file); }
    let of_a_primitive = name.strip_prefix('<').is_some_and(|f| !f.contains(" as ") && PRIMITIVES.iter().any(|p| f.starts_with(p)));
    is_own_frame(&J::Obj(vec![("function", J::Str(name.into()))])) && !of_a_primitive
}

/// `{function, file, line}` of a frame.
fn line_of(frame: &J) -> J {
    J::Obj(["function", "file", "line"].into_iter().map(|k| (k, get_of(frame, k).cloned().unwrap_or(J::Null))).collect())
}

/// What memory that nothing wrote is, by the finished trace `t` of the address it was read at.
fn address_of_what(steps: &[Step], t: &Trace) -> Address {
    let stack = t.others.iter().any(|i| !t.compared.contains(i));
    if t.end != End::Done || t.bases.is_empty() || stack { return Address::Pointer; }
    if t.inputs.is_empty() && t.numbers.is_empty() && t.compared.is_empty() && slice::constants(steps, t).is_empty() { Address::Literal } else { Address::Table }
}

/// Of the `constants` of a byte of text, the bytes that a load read from the program's data (`bases` has those): the text was made of them, as a capital is of its
/// letter, and the constants beside them are masks. Empty for a number, whose constants are all alike.
fn bytes_read(f: &Followed, constants: &[Constant], bases: &HashMap<usize, Vec<usize>>) -> Vec<Constant> {
    constants.iter().filter(|c| f.is_text() && c.size == 1 && bases.contains_key(&c.at)).copied().collect()
}

/// Whether a byte of text was `made` of constants alone, by arithmetic, and none of them is the byte. No number went into it, then: which of the constants
/// were added was decided by the branches that ran, as where a digit is found by taking 8, 4, 2 and 1 times a power of ten away.
fn by_branches(f: &Followed, made: &Made) -> bool {
    let beside = |g: &Given| matches!(g.source, Source::Constant { .. }) && made::le(&g.bytes) != Some(f.word());
    f.is_text() && match made { Made::From(g) => beside(g), Made::Several(all) => all.iter().all(beside), _ => false }
}

/// Which of the `size` bytes that one load read are the number that the bits `own` are a piece of, where it was used in several: the first of them and how many. They are the
/// fewest, of a size that a number has, that hold it, that the pieces `some` fill and whose edge none of `all` crosses. One load can have read two numbers; and the lowest 15
/// bits of 70000 and the next fill two bytes too, where `x << 17 | x >> 15` turned it.
fn fewest(own: u64, some: &[u64], all: &[u64], size: u64) -> Option<(u64, u64)> {
    let filled = some.iter().fold(0, |all, bits| all | bits);
    [1u64, 2, 4, 8].into_iter().filter(|n| *n <= size).find_map(|n| {
        let from = u64::from(own.trailing_zeros() / 8) / n * n;
        let bits = if from + n <= size { low(8 * n as u32) << (8 * from) } else { 0 };
        let whole = |piece: &u64| piece & bits == 0 || piece & !bits == 0;
        (bits != 0 && own & !bits == 0 && bits & !filled == 0 && all.iter().all(whole)).then_some((from, n))
    })
}

/// `value` in the JSON, and `as_signed`, where nothing tells whether the number has a sign and it would be below 0.
fn value_of(shown: &str) -> Vec<(&'static str, J)> {
    let (plain, below) = made::values(shown);
    std::iter::once(("value", J::Str(plain.into()))).chain(below.map(|below| ("as_signed", J::Str(below.into())))).collect()
}

/// `of` in the JSON, the word that a value is a part of, and `bits`, the first and the last of the part's where it is not the lowest bytes.
fn of_word(word: Option<&Word>) -> Vec<(&'static str, J)> {
    let Some(word) = word else { return Vec::new() };
    let bits = word.range().map(|(lo, hi)| ("bits", J::Arr(vec![J::UInt(lo.into()), J::UInt(hi.into())])));
    [("of", J::Obj(value_of(&word.value).into_iter().chain([("size", J::UInt(word.size))]).collect()))].into_iter().chain(bits).collect()
}

/// That a value was taken out of a word, as text and as a step of the JSON, to be said now or when the word is named. `right`: the word is what the assert expected, so that
/// is where the number went wrong.
pub(super) struct Taken { text: String, step: J, ask: (Rc<Path>, (u64, u64)), thread: u32, named: (String, String, u32), size: u64, right: bool }

impl Taken {
    /// The part, the word, and the bit of the word that the part starts at.
    pub(super) fn named(&self) -> &(String, String, u32) { &self.named }
    /// Whether it says what `named` does, of the same bits of the same word: with its sign or without.
    pub(super) fn says(&self, (part, of, first): &(String, String, u32)) -> bool { (part, *first) == (&self.named.0, self.named.2) && same_bits(of, &self.named.1) }
    /// The bytes that the word has, and the bit of it that the part starts at.
    pub(super) fn place(&self) -> (u64, u32) { (self.size, self.named.2) }
}

impl Went {
    pub(super) fn say_taken<W: Write>(&mut self, out: &mut W) -> Result<(), String> {
        for taken in std::mem::take(&mut self.taken) {
            for l in taken.text.lines() { line(out, format_args!("{l}"))?; }
            self.steps.push(taken.step);
            (self.ask, self.thread, self.named, self.right) = (Some(taken.ask), Some(taken.thread), Some(taken.named), taken.right);
            if self.right { break; }
        }
        Ok(())
    }
}

impl Exec {
    /// Whether the store at `p` wrote what is followed as a part of a longer word, and the word that was loaded at `load` with it there is not known to be put together:
    /// by several stores, or by one of a register that had been. Of a load of more than a number has, the word has so many bytes, and the part starts at that bit of it.
    pub(super) fn part_of_more(&mut self, p: Point, load: Point, (size, first): (u64, u32)) -> Result<bool, String> {
        if p.read { return Ok(false); }
        self.cmd_goto(p.n, p.k, &mut std::io::sink())?;
        let (step, word) = self.step_here(p.thread)?;
        if slice::stored_word(&Step { word: word.unwrap_or(0), ..step }, p.addr, p.size).is_none_or(|bytes| bytes <= p.size) { return Ok(false); }
        self.cmd_goto(load.n, load.k, &mut std::io::sink())?;
        let (step, word) = self.step_here(load.thread)?;
        let Some((mut lo, mut bytes)) = slice::loaded_with(&Step { word: word.unwrap_or(0), ..step }, load.addr, 1) else { return Ok(true) };
        if bytes > 8 { (lo, bytes) = (load.addr - u64::from(first / 8), size); }
        if !(load.size + 1..=8).contains(&bytes) { return Ok(true); }
        Ok(self.written_as((load.n, load.k), (lo, bytes), low(8 * load.size as u32) << (8 * (load.addr - lo)), 64)? != cuts::How::Apart)
    }

    /// The value `f` was computed at `p`, or read there from memory that nothing wrote: say what it was made of, put that in `went`, and give the place
    /// to go on from, where it was made of one value in memory or parsed from text. `f` becomes what is followed there. `seen` is where the value lay on
    /// its way from there.
    pub(super) fn compute<W: Write>(&mut self, p: Point, seen: &[Seen], f: &mut Followed, went: &mut Went, out: &mut W) -> Result<Turn, String> {
        let mut w = Window { n: p.n, thread: p.thread, k0: 0, steps: Vec::new(), short: None, unwritten: HashMap::new() };
        match self.chase_window(p.n, p.k, p.thread) {
            Ok((k0, steps)) => (w.k0, w.steps) = (k0, steps),
            Err(why) => return self.stop(went, why, None, out),
        }
        // The step after what is traced, and the bytes of the register it is traced in.
        let (mut end, mut seed) = (p.k, None);
        if !p.read {
            let Some(live) = slice::stored(&w.steps[w.at(p.k)], p.addr, p.size) else { return self.stop(went, super::IN_PARTS.into(), None, out) };
            seed = Some(live);
        }
        // The register nearest to the text that had all of the number which is written there. What made the number can lie before a step that cut it.
        let mut text = None;
        // A byte read from a table can be a character whatever its type is; `held_entry` says whether the table is one of digits.
        let lone = p.read && f.what == What::Number && f.size() == 1 && f.bytes[0].is_ascii_digit();
        if let Some((num, place)) = if lone { self.spelled(seen)? } else { f.digit() } {
            let held = match seed { Some(live) => self.held_character(&mut w, p.k, live, &num, place)?, None => self.held_entry(&mut w, p.k, p.addr, &num, place)?.map(|h| (h, p.k)) };
            if let Some((next, live, at, told, near)) = held.and_then(|(h, at)| h.seed(&w.steps, &num).map(|(next, live)| (next, live, at, h.bits.is_some(), h.near))) {
                let whole = match live.reg { Reg::X(r) => w.steps[next].x[usize::from(r)] >> (8 * live.lo) & low(8 * (live.hi - live.lo) as u32), Reg::V(_) => return Ok(Turn::End) };
                // A formatter has only the magnitude of one below zero.
                let all = 8 * (live.hi - live.lo) as u32;
                if !check::stands(Some(num.holds_bits(whole, all) || Num { neg: false, ..num }.holds_bits(whole, all)), || format!("{} was written as text, of {whole:#x}", num.text())) {
                    return self.stop(went, MAY_NOT_BE.into(), None, out);
                }
                let at = self.place(&w, at)?;
                line(out, format_args!("retrace:   {} was written as text{}", num.text(), at.within("in")))?;
                let lines = at.line.iter().cloned().collect();
                self.step(went, "formatted", vec![("value", J::Str(num.text()))], &w, &at, lines);
                let bits = w.steps[next].x[match live.reg { Reg::X(r) => usize::from(r), crate::a64::Reg::V(_) => return Ok(Turn::End) }] >> (8 * live.lo);
                // What the assert expected of a lone character is a character, and not a number.
                let expected = f.expected.filter(|_| f.is_text());
                *f = Followed { expected, ..Followed::held(&num, &bits.to_le_bytes()[..(live.hi - live.lo) as usize], told) };
                (end, seed) = (w.k(next), Some(live));
                text = near.map(|(i, reg)| (w.k(i), Live { reg: Reg::X(reg), lo: 0, hi: live.hi - live.lo }, None));
            }
        }
        let Some(mut live) = seed else { return self.read_from_nowhere(&mut w, p, f, went, out) };
        // The store that wrote the value, until a number is followed that was in a register before that.
        let mut stored = Some(p.addr).filter(|_| end == p.k);
        loop {
            let s = match self.settle(&mut w, end, live, f) {
                Ok(s) => s,
                // Its searches are what can find the budget spent.
                Err(e) if e.starts_with(super::TOO_FAR) => return self.stop(went, e, None, out),
                Err(e) => return Err(e),
            };
            if s.trace.end != End::Done { return self.tell(w, end, s, f, went, out); }
            match self.made_another(&w, text.take().unwrap_or((end, live, stored)), s.inputs.is_empty() || s.is_of_the_codes_text(), seen, f, went, out)? {
                Another::None => return self.tell(w, end, s, f, went, out),
                Another::End => return Ok(Turn::End),
                Another::Of { k, reg, size } => (end, live, stored) = (k, Live { reg: Reg::X(reg), lo: 0, hi: size }, None),
            }
        }
    }

    /// The first step, going back from `end`, that made the number of another one whose lowest bits it handed on (`cuts::walk`): say so, and where the chase goes on
    /// with that one. `f` becomes it. Of a number that was cut out of a word which was not one, or is not known to have been, what was cut out is followed on. `by_code`: no
    /// memory went into it, and what it was divided by, or what was taken from it, is as much of the answer as the number itself.
    #[allow(clippy::too_many_arguments)]
    fn made_another<W: Write>(&mut self, w: &Window, (end, live, stored): (u64, Live, Option<u64>), by_code: bool, seen: &[Seen], f: &mut Followed, went: &mut Went, out: &mut W) -> Result<Another, String> {
        let from = match (stored, live.reg) {
            (Some(addr), Reg::X(_)) => cuts::From::Memory { addr, narrow: true },
            (None, Reg::X(reg)) if live.lo == 0 => cuts::From::Register(reg),
            _ => { f.most = None; return Ok(Another::None); }
        };
        if f.what != What::Number { f.most = None; return Ok(Another::None); }
        // Some bits of a word, or all of the number.
        let own = f.cut.as_ref().map_or(Bits { first: 0, width: f.width() }, |(_, bits)| *bits);
        let walk = |from| cuts::walk(&w.steps, w.at(end) + usize::from(stored.is_some()), from, f.word(), own, f.most.unwrap_or(own.width));
        let (mut met, mut loaded) = walk(from);
        let mut narrow = None;
        // Whether what is followed was said to be the bits from `first` on of the lowest `size` bytes of `word`.
        let (shown, width) = (f.shown.clone(), f.width());
        let said = |named: Option<&(String, String, u32)>, word: u64, size: u64, first: u32| Word::new(&word.to_le_bytes()[..size as usize], Bits { first, width }, None, false)
            .zip(named).is_some_and(|(word, (part, of, at))| (part, *at) == (&shown, first) && same_bits(of, &word.value));
        if let (Some(cuts::Met { at: cuts::At::LaterLoad, word, size, bits, first, round, .. }), Some(addr)) = (met, stored) {
            // Another number can lie above it there.
            let own = low(bits.min(8 * size as u32));
            narrow = match round {
                Some((from, bytes)) => { let turned = |v: u64| v.swap_bytes() >> (64 - 8 * bytes); self.narrow_load(seen, (turned(word), turned(own), bytes), 8 * from as u32 + first % 8, f.width())? }
                None => self.narrow_load(seen, (word, own, size), first, f.width())?,
            };
            // Where no load read fewer bytes, nothing above the number was dropped after the store.
            if first == 0 && narrow.is_none() && !said(went.named.as_ref(), word, size, 0) { (met, loaded) = walk(cuts::From::Memory { addr, narrow: false }); }
            // How much it left is known by the load itself.
            else if let Some(met) = met.as_mut().filter(|_| first == 0) { met.kept = narrow.as_ref().map_or(f.width(), |narrow| narrow.kept); }
        }
        // Whole bytes that were taken out of a word are not said to be until the word is named.
        if let Some(met) = met { if went.taken.iter().any(|taken| said(Some(taken.named()), met.word, met.size, met.first)) { went.say_taken(out)?; } }
        if went.right { return Ok(Another::End); }
        let most = f.most;
        f.most = f.most.and(loaded.map(|(_, most)| most));
        // The step that had another number first, after the one that had made it, where that is in this window.
        let mut cut = None;
        let met = match (met, live.reg) {
            (Some(met), _) => met,
            // It was computed as some bits of a longer number. Where one line did both, that line computed it.
            (None, Reg::X(reg)) => match cuts::more_of(&w.steps, w.at(end), reg, (8 * live.lo as u32 + own.first, own.width), f.word()) {
                Some((met, Some(by))) if !self.on_its_makers_line(w, &met, by)? => { cut = Some(by); met }
                // What was said of the register that is followed, before the same step, leads no further.
                Some((met, None)) if (w.k(met.from) < end || !said(went.named.as_ref(), met.word, met.size, met.first)) && self.cut_later(w, end, stored, &met, f.width()) => met,
                _ => return Ok(Another::None),
            },
            _ => return Ok(Another::None),
        };
        let said = said(went.named.as_ref(), met.word, met.size, met.first);
        let on = Another::Of { k: w.k(met.from), reg: met.reg, size: met.size };
        let expected = f.expected.is_some_and(|e| e.holds_bits(met.word, 8 * met.size as u32));
        if let cuts::Met { did: cuts::Did::Changed, at: cuts::At::Step(i), .. } = met {
            let word = w.steps[i].word;
            // What it was divided by, or what was taken from it, is in a register.
            let second = by_code && !expected && slice::sources(word, w.steps[i].nzcv).is_none_or(|of| of.iter().filter(|r| **r != 31).count() > 1);
            if second {
                // The value can be followed by the fewest bytes that hold it, 88 of 600 - 512 by one. What it was made of is all of what the step read, for all that it made:
                // by that one byte, 300 would be 44, and the 512 nothing.
                let (size, rd, all) = (met.size, slice::destination(word), 8 * slice::width_of(word) as u32);
                if let (true, Some(left), Some(reg)) = (f.cut.is_none() && 8 * size as u32 > f.width(), slice::result(&w.steps, i), rd) {
                    // All that it made has to be the value: of a longer number, 344 for one, no line made 88 before something cut it.
                    if !f.is_all_of(left & low(all), all) { self.stop(went, MAY_NOT_BE.into(), None, out)?; return Ok(Another::End); }
                    *f = Followed { shown: f.shown.clone(), expected: f.expected, ..Followed::wide(left & low(8 * size as u32), size, None, f.signed.filter(|&signed| signed || !f.guessed)) };
                    return Ok(Another::Of { k: w.k(i + 1), reg, size });
                }
                return Ok(Another::None);
            }
            if cuts::divides(word) && self.on_its_makers_line(w, &met, i)? { return Ok(Another::None); }
        }
        if met.did == cuts::Did::Changed {
            let cuts::At::Step(i) = met.at else { return Ok(Another::None) };
            let before = check::Number::new(met.word, met.bits.min(8 * met.size as u32));
            let did = check::both(check::had(&w.steps, i, before), check::changed(&w.steps, i, before));
            // One that was right is wrong from that step on, whatever later ones made of it.
            let did = if expected { did } else { check::both(did, check::made(&w.steps, i, f.as_bits(), None)) };
            if !check::stands(did, || format!("{} was computed from {}: {}", f.shown, met.word, check::at(&w.steps, i))) { return self.struck(went, out); }
            if self.one_more(went, out)?.is_some() { return Ok(Another::End); }
            let of = Followed::wide(met.word, met.size, most, f.signed.filter(|&signed| signed || !f.guessed));
            let at = self.place(w, w.k(i))?;
            line(out, format_args!("retrace:   {} was computed from {}{}{}", f.shown, of.shown, if expected { ", the value the assert expected," } else { "" }, at.at()))?;
            self.under(w, &at, out)?;
            let input = J::Obj(value_of(&of.shown).into_iter().chain([("expected", J::Bool(expected))]).collect());
            self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(vec![input]))]).collect(), w, &at, at.line.iter().cloned().collect());
            if expected { return Ok(Another::End); }
            let size = of.size();
            *f = of;
            return Ok(match on { Another::Of { k, reg, .. } => Another::Of { k, reg, size }, on => on });
        }
        let cuts::Did::Cut(how) = met.did else { return Ok(Another::None) };
        let bytes = &met.word.to_le_bytes()[..met.size as usize];
        let of = |kept: u32| Word::new(bytes, Bits { first: met.first, width: kept }, met.signed.then_some(true), false);
        let Some(word) = of(met.kept) else { return Ok(Another::None) };
        // `x << 8 | x >> 8` in 4 bytes has one of the 2 bytes twice: the cast that leaves it out cuts nothing of the number, and the 4 bytes are none.
        if met.first == 0 && met.kept < 64 && met.word >> met.kept != 0 {
            let again = met.word >> met.kept;
            let t = slice::trace_bits(&w.steps, met.from, met.reg, low(met.bits));
            if again == f.word() & low(64 - again.leading_zeros()) && t.trail.first().is_some_and(|i| t.joins.contains(i)) { return Ok(Another::None); }
        }
        if met.first == 0 && cuts::is_shifted_turn(&w.steps, met.from, met.reg, met.bits) { return Ok(Another::None); }
        if let Some(word) = cuts::goes_back(&w.steps, met.from, met.reg).filter(|_| met.first == 0) { if !self.are_numbers(w, &[word], met.kept)? { return Ok(Another::None); } }
        // So it does for `(s->seq + 1) & 0xfff`, which puts nothing back. A cast of what was calculated with whole words is one of a number. No type has 24 bits.
        let masked = !matches!(met.kept, 8 | 16 | 32 | 64);
        let calculated = cuts::calculated_of(&w.steps, met.from, met.reg, met.bits).filter(|(_, whole)| met.first == 0 && (masked || !whole));
        if let Some((of, _)) = calculated.as_ref().filter(|_| self.optimised(w.steps[met.from].pc) != Some(false)) {
            if !self.are_numbers(w, of, met.kept)? {
                // The mask is the line that made it, unless it came after a system call: the calculation made the longer number then.
                if met.at != cuts::At::LaterLoad && (met.at != cuts::At::Nowhere || cut.is_some() && !masked) { return Ok(Another::None); }
                self.stop(went, format!("{} may have been a number of its own in {}", f.shown, word.value), None, out)?;
                return Ok(Another::End);
            }
        }
        // A load left out what lies beside a member, of which fewer bits are followed than it has.
        if met.at == cuts::At::LaterLoad && met.first == 0 && met.kept > f.width() && !f.is_all_of(met.word & low(met.kept), met.kept) { return Ok(Another::None); }
        // What was kept, with its sign in more bits, is another number than that, which the step made of it.
        if met.kept < f.width() && f.word() >> met.kept != 0 && f.signed != Some(true) { return Ok(Another::None); }
        let how = match how {
            // Two numbers of which the word was counted up are named with it, but the second of them is no part of that.
            cuts::How::Counted { load, addr, by } => match (self.was_one(w, load, addr, Bits { first: met.first, width: met.kept }, met.bits)?, by) {
                (cuts::How::One, _) => cuts::How::One,
                // Two numbers of which the word was counted up are named with it, but the second of them is no part of that.
                (cuts::How::Apart, cuts::By::Sum) if met.first == 0 => cuts::How::Unknown,
                (cuts::How::Apart, _) => cuts::How::Apart,
                (_, cuts::By::All) => cuts::How::One,
                // What is read from a file, a date for one, can be two that one instruction changed.
                (_, cuts::By::Bits) if met.first == 0 => cuts::How::Apart,
                _ => cuts::How::Unknown,
            },
            how => how,
        };
        // A mask of 13 bits is no cast: the number that it cut is the program's where a calculation of whole numbers made it, `(a + b) & 0x1fff`.
        let masked = masked && calculated.is_some_and(|(_, whole)| whole || self.optimised(w.steps[met.from].pc) != Some(false));
        let how = if how == cuts::How::Unknown && met.first == 0 && (masked || self.is_a_sum(w, &met)?) { cuts::How::One } else { how };
        // So did a division by a constant, which is a product and a shift.
        if let (cuts::At::Step(i), false) = (met.at, met.first == 0 || said) { if self.on_its_makers_line(w, &met, i)? { return Ok(Another::None); } }
        let (all, own) = (check::Number::new(met.word, 8 * met.size as u32), check::Number::new(f.word(), f.width().min(met.kept)));
        // A step that left the number there with the rest of its bits took nothing out of it, as a mask of what lies above a struct in its register: the one after it that did is named.
        let at = match met.at {
            cuts::At::Step(i) if check::left_there(&w.steps, i, all, own, met.first) => {
                let came = slice::trace_some(&w.steps, w.at(end), live.reg, f.bits_in(live));
                let mut by: Vec<usize> = came.trail.iter().chain(&came.kept).copied().filter(|&j| j > i).collect();
                by.sort_unstable();
                by.into_iter().find(|&j| check::took(&w.steps, j, all, own, met.first)).map_or(met.at, cuts::At::Step)
            }
            at => at,
        };
        let met = cuts::Met { at, ..met };
        let had = match met.at { cuts::At::Step(i) => check::had_whole(&w.steps, i, check::Number::new(met.word, met.bits), own, met.first), _ => None };
        if !check::stands(check::both(Some(check::part_of(own, all, met.first)), had), || format!("{} is {}: {}", f.shown, word.said(), match met.at { cuts::At::Step(i) => check::at(&w.steps, i), _ => "no step that is known".into() })) {
            return self.struck(went, out);
        }
        let place = match met.at {
            _ if said => None,
            // No load is known that took them out of this word, so neither is the function.
            cuts::At::LaterLoad => match narrow {
                None if met.first > 0 => Some(Narrow { n: w.n, thread: w.thread, at: Place::unknown(w.k(met.from)), kept: met.kept }),
                narrow => narrow,
            },
            cuts::At::Step(i) => Some(Narrow { n: w.n, thread: w.thread, at: self.place(w, w.k(i))?, kept: met.kept }),
            cuts::At::Nowhere => {
                // The step that left the bits by themselves took them out, and not one that put the number beside another or turned it round.
                let took = cut.filter(|&i| slice::result(&w.steps, i).is_some_and(|left| f.as_bits().is_alone(left & low(8 * slice::width_of(w.steps[i].word) as u32))));
                let at = match took { Some(i) => Place { line: None, ..self.place(w, w.k(i))? }, None => Place::unknown(w.k(met.from)) };
                Some(Narrow { n: w.n, thread: w.thread, at, kept: met.kept })
            }
        };
        let taken = place.map(|p| self.part_at(p.n, p.thread, &p.at, f, &word));
        match how {
            cuts::How::Apart => return Ok(Another::None),
            // How the word was written says whether it was one number.
            cuts::How::Loaded(_) => { went.wider = taken; return Ok(Another::None); }
            _ => if let Some(taken) = taken { went.taken = vec![taken]; went.say_taken(out)?; }
        }
        if went.right { return Ok(Another::End); }
        if how == cuts::How::Unknown && met.first > 0 {
            // Where nothing below the member had a part in the calculation, it made the member of what it was given in that place, also where the word is one number.
            let own = Bits { first: met.first, width: met.kept };
            // The -1 of a `w >> 8` with a sign is there as the 16777215 that 24 bits hold, which is no number of the program's.
            let below = f.signed == Some(true) && f.word() >> (f.width() - 1) & 1 == 1;
            if !below && cuts::is_made_in_place(&w.steps, met.from, met.reg, own.mask()) {
                let part = Input { addr: 0, size: met.size, at: 0, float: false, cut: Some(own) };
                *f = Followed { expected: f.expected, ..Followed::input(&part, bytes.to_vec(), f.signed.filter(|signed| !signed)) };
                return Ok(on);
            }
            // What made the word is no answer for a number of its own that lay in it, and the other way round.
            self.stop(went, format!("{} may have been a number of its own in {}", f.shown, word.value), None, out)?;
            return Ok(Another::End);
        }
        // The lowest `width` bits of the word, which can be fewer than its bytes have.
        let lowest = |width: u32, signed| {
            let bits = Bits { first: 0, width };
            let part = Input { addr: 0, size: bits.bytes(), at: 0, float: false, cut: (width != 8 * bits.bytes() as u32).then_some(bits) };
            Followed::input(&part, met.word.to_le_bytes()[..bits.bytes() as usize].to_vec(), signed)
        };
        if how == cuts::How::Unknown {
            // What was kept can be more than the number needs.
            if met.kept != f.width() || f.cut.is_some() {
                // With zeros above its highest bit it was no number below 0, whatever sign the wider one can have.
                let positive = met.kept < f.width() && f.word() >> (met.kept - 1) == 1;
                *f = Followed { expected: f.expected, ..lowest(met.kept, if positive { Some(false) } else { f.signed }) };
            }
            // What was cut out of the word has got its sign after that, or by its type. It says nothing of what the word was made of: the lowest byte of an i32 of 156 is no -100.
            (f.most, f.signed) = (None, f.signed.filter(|signed| !signed));
            return Ok(Another::Of { k: w.k(met.from), reg: met.reg, size: f.size() });
        }
        // A number that has another one above it in the word.
        if met.bits < 8 * met.size as u32 || met.signed {
            *f = lowest(met.bits, met.signed.then_some(true));
            return Ok(Another::Of { k: w.k(met.from), reg: met.reg, size: f.size() });
        }
        *f = Followed { expected: None, ..Followed::wide(met.word, met.size, None, None) };
        Ok(on)
    }

    /// The answer ends where a step does not bear out what the walk said of it. The trace of the value would go the same way, and name that step for a number that it did not make.
    fn struck<W: Write>(&mut self, went: &mut Went, out: &mut W) -> Result<Another, String> {
        self.stop(went, MAY_NOT_BE.into(), None, out)?;
        Ok(Another::End)
    }

    /// Whether each of the words that a calculation read was one number where it was written, of which `kept` bits went on: nothing else tells a number from the word of a bitfield, of
    /// which optimised code calculates with all, for `(s->seq + 1) & 0xfff` too.
    fn are_numbers(&mut self, w: &Window, words: &[Input], kept: u32) -> Result<bool, String> {
        // Of what the calculation had of the word: a member that was shifted down first has lost what lay below it, and the number in a `Result` lies above another one.
        for word in words {
            let own = low(kept) << word.cut.map_or(0, |cut| cut.first) & low(8 * word.size as u32);
            let (at, lies) = ((w.n, w.k(word.at)), (word.addr, word.size));
            if !self.was_one_number(at, lies, own)? || self.written_as(at, lies, own, 64)? != cuts::How::One { return Ok(false); }
        }
        Ok(true)
    }

    /// Whether the word that `met` is in was one number, which a sum had made. A compiler can count up one of two members in the register that has both, unless how that was written
    /// says that it was one. Code that is not optimised does so only where a function was given both in one register: it loads a number of 4 bytes by itself, and stores one of 2.
    fn is_a_sum(&mut self, w: &Window, met: &cuts::Met) -> Result<bool, String> {
        let made = cuts::maker(&w.steps, met.from, met.reg, met.bits).filter(|&i| slice::calculates(w.steps[i].word));
        let Some(i) = made.filter(|&i| slice::result(&w.steps, i).is_some_and(|all| (all ^ met.word) & low(met.bits) == 0)) else { return Ok(false) };
        let plain = self.optimised(w.steps[i].pc) == Some(false);
        if plain && met.size == 2 && met.at != cuts::At::Step(met.from) && matches!(decode(w.steps[met.from].word), Insn::Store { .. }) { return Ok(true); }
        Ok(match cuts::added_to(&w.steps, met.from, met.reg, met.kept, met.bits) {
            Some(cuts::How::One) => true,
            Some(cuts::How::Counted { load, addr, .. }) => {
                let function = |i: usize| self.pc_name(w.n, w.steps[i].pc).function;
                // Not from the frame of the function, where a register is put away with all that it has.
                let itself = matches!(decode(w.steps[load].word), Insn::Load { base: 0..=28 | 30, .. }) && slice::loaded_with(&w.steps[load], addr, 1).is_some_and(|(_, bytes)| bytes == 4);
                plain && itself && function(load) == function(i) || self.was_one(w, load, addr, Bits { first: 0, width: met.kept }, met.bits)? == cuts::How::One
            }
            _ => false,
        })
    }

    /// Whether the `width` bits of `met` that are followed were cut out of it after this window, in which it stood as a step had made it: no type has so many bits, or the store
    /// at `end` wrote all of it, by code that isn't optimised, which stores no more bytes than a number has. An optimising compiler leaves what is above one in its register.
    fn cut_later(&mut self, w: &Window, end: u64, stored: Option<u64>, met: &cuts::Met, width: u32) -> bool {
        if !matches!(width, 8 | 16 | 32 | 64) { return true; }
        let Some(step) = stored.map(|_| w.at(end)).filter(|&i| self.optimised(w.steps[i].pc) == Some(false)) else { return false };
        let Some((addr, bytes)) = slice::written(&w.steps[step]).filter(|(_, bytes)| *bytes <= 8 && 8 * *bytes as u32 > width) else { return false };
        slice::stored_word(&w.steps[step], addr, bytes) == Some(bytes) && matches!(slice::stored(&w.steps[step], addr, bytes), Some(Live { reg: Reg::X(r), lo: 0, .. }) if w.steps[step].x[usize::from(r)] & low(8 * bytes as u32) == met.word)
    }

    /// Whether step `i` is on the line that made the number it had: one line that calculates and then takes a part, as `(a + b) >> 1` does, computed the part.
    fn on_its_makers_line(&mut self, w: &Window, met: &cuts::Met, i: usize) -> Result<bool, String> {
        let Some(maker) = cuts::maker(&w.steps, met.from, met.reg, 8 * met.size as u32) else { return Ok(false) };
        let (at, of) = (self.place(w, w.k(i))?, self.place(w, w.k(maker))?);
        Ok(at.line == of.line && at.nearest == of.nearest)
    }

    /// Of the loads that read the value on its way from where it was written (`seen`, the last first), the first in time that left out what `word` had above its `width` bits
    /// from bit `first` on, or below them where there are any, and how many bits it read. `word` is that, the bits `own` that are its own, and its size. `None` once memory has
    /// another one there: a store that left the part as it was has changed the rest of it.
    fn narrow_load(&mut self, seen: &[Seen], (word, own, size): (u64, u64, u64), first: u32, width: u32) -> Result<Option<Narrow>, String> {
        for s in seen.iter().rev() {
            self.reseek(s.n, s.k)?;
            let thread = self.sess().current_thread();
            let (step, insn) = self.step_here(thread)?;
            let step = Step { word: insn.unwrap_or(0), ..step };
            let Some((lo, bytes)) = slice::loaded_with(&step, s.addr, u64::from(width).div_ceil(8)) else { continue };
            if self.sess().read_mem(s.addr.wrapping_sub(u64::from(first / 8)), size as usize).is_some_and(|there| made::le(&there).is_none_or(|there| (there ^ word) & own != 0)) { return Ok(None); }
            // It read what lies below the number too, and a step after it left that out. Some bits of a byte are never what a load leaves out.
            if !first.is_multiple_of(8) || first > 0 && lo < s.addr { continue; }
            // How many bits of the number it read, which can have another one below it.
            let kept = 8 * (lo + bytes - s.addr) as u32;
            if first == 0 && word & low(kept) == word { continue; }
            let w = Window { n: s.n, thread, k0: s.k, steps: vec![step], short: None, unwritten: HashMap::new() };
            return Ok(Some(Narrow { n: s.n, thread, at: self.place(&w, s.k)?, kept: if first == 0 { kept } else { width } }));
        }
        Ok(None)
    }

    /// How the word that the load at step `load` read, some of it at `addr`, was written: the bits `part` of it, which are followed, and the others of its lowest `of`. As one number is by one
    /// store of a register in which one instruction had made both.
    fn was_one(&mut self, w: &Window, load: usize, addr: u64, part: Bits, of: u32) -> Result<cuts::How, String> {
        let Some(lo) = slice::loaded_with(&w.steps[load], addr, 1).filter(|(_, bytes)| *bytes <= 8) else { return Ok(cuts::How::Unknown) };
        // What lies above all that was read is made by the load, of the last bit of that, or it is 0. No row is red without this.
        let (read, of) = (8 * lo.1 as u32, of.min(8 * lo.1 as u32));
        let part = if part.first >= read { Bits { first: read - 1, width: 1 } } else { part };
        self.written_as((w.n, w.k(load)), lo, part.mask(), of)
    }

    /// Where the store of the last write `lw`, to some of the bytes at an address, is in a function that copies a block: the call, and where those bytes were then. `Some` of `None` where that
    /// isn't known.
    fn moved_from(&mut self, lw: &J, (lo, bytes): (u64, u64)) -> Result<Option<Option<Spot>>, String> {
        let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(lw, "kind"), position_of(lw), thread_of(lw)) else { return Ok(None) };
        let (k0, steps) = self.chase_window(n as usize, k, thread)?;
        let i = (k - k0) as usize;
        let name = self.pc_name(n as usize, steps[i].pc);
        let Some((_, offset)) = name.function.as_deref().filter(|f| copies_a_block(f)).zip(name.offset) else { return Ok(None) };
        Ok(Some(steps[..=i].iter().rposition(|s| s.pc == steps[i].pc - offset).and_then(|called| {
            let [to, from, len, ..] = steps[called].x;
            let first = lo.checked_sub(to).filter(|first| first + bytes <= len)?;
            Some(((n as usize, k0 + called as u64), from.checked_add(first)?))
        })))
    }

    /// Where the bytes of the value lay, when they are all of it, were read side by side with the highest first, and had been stored one by one: the step before which, and the address. What only
    /// copied a block of them there did not store them.
    fn turned_in_parts(&mut self, w: &Window, s: &Settled) -> Result<Option<Spot>, String> {
        let of: Vec<(Input, u8)> = s.turned.iter().filter_map(|g| match (&g.source, g.bytes.as_slice()) { (Source::Memory(i), &[b]) if i.size == 1 && i.cut.is_none() => Some((*i, b)), _ => None }).collect();
        let Some(&(first, _)) = of.first().filter(|_| of.len() == s.turned.len() && (2..=8).contains(&of.len())) else { return Ok(None) };
        if of.iter().enumerate().any(|(n, (i, _))| i.addr != first.addr + n as u64) { return Ok(None); }
        let bytes: Vec<u8> = of.iter().map(|(_, b)| *b).collect();
        // One by one they can have been read as well, and were all there when the last of them was. What was stored in the place of one after that was read is not of the number, and
        // it can be the same byte again: `mem::take` leaves a 0 where a 0 was.
        let (from, to) = of.iter().fold((first.at, first.at), |(from, to), (i, _)| (from.min(i.at), to.max(i.at)));
        let again = |s: usize| slice::written(&w.steps[s]).is_some_and(|(addr, size)| of.iter().any(|(i, _)| i.at < s && addr <= i.addr && i.addr < addr + size));
        if (from..to).any(again) { return Ok(None); }
        let k = w.k(to);
        if self.read_there(w, &[(k, first.addr, bytes.len() as u64)])?.remove(0) != bytes { return Ok(None); }
        let (mut at, mut lo) = ((w.n, k), first.addr);
        let mut on = (at, lo);
        for _ in 0..CHASE_HOPS {
            match self.last_to(at, lo, super::Kept::from(bytes.as_slice())) {
                Ok((lw, Some(part))) => match self.moved_from(&lw, (lo, bytes.len() as u64))? {
                    // How much a system call wrote is not known where it wrote what was there already, as the zeros of a number that is read into a zeroed buffer are: the line that
                    // zeroed it would be named. There, and where nothing can be said of the other bytes, the line that put them together is the answer.
                    None => {
                        let store = |lw: &J| crate::explain::get_str(lw, "kind") == Some("store");
                        let said = self.in_parts(lw, part, lo, bytes.as_slice().into())?;
                        return Ok(said.filter(|lw| store(lw) && get_of(lw, "rest").is_some_and(store)).map(|_| on));
                    }
                    Some(Some(from)) => { (at, lo) = from; on = from; }
                    Some(None) => return Ok(None),
                },
                Ok((lw, None)) => match self.stored_from(&lw, (lo, bytes.len() as u64), 0xff, 64)? { Ok(from) => (at, lo) = from, Err(_) => return Ok(None) },
                Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                Err(_) => return Ok(None),
            }
        }
        Ok(None)
    }

    /// How the word that was loaded at `at`, so many bytes from an address on, was made: the bits `own` of it and the others of its lowest `of`. It was
    /// stored in parts, or by one store of a register.
    fn written_as(&mut self, mut at: (usize, u64), (mut lo, bytes): (u64, u64), own: u64, of: u32) -> Result<cuts::How, String> {
        self.reseek(at.0, at.1)?;
        let Some(word) = self.sess().read_mem(lo, bytes as usize) else { return Ok(cuts::How::Unknown) };
        // Through the copies of it.
        for _ in 0..CHASE_HOPS {
            let lw = match self.last_to(at, lo, super::Kept::from(word.as_slice())) {
                Ok((lw, None)) => lw,
                Ok((_, Some(_))) => return Ok(cuts::How::Apart),
                Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                Err(_) => return Ok(cuts::How::Unknown),
            };
            match self.stored_from(&lw, (lo, bytes), own, of)? { Ok(from) => (at, lo) = from, Err(how) => return Ok(how) }
        }
        Ok(cuts::How::Unknown)
    }

    /// Whether the word of `bytes` bytes at `lo`, as the step at `at` read it, was one number in the program, and not the members of a bitfield, with all of which optimised code calculates.
    /// `own`: the bits of it that went on. Nothing says so of a word from the kernel, of a constant of the code's or of one that was put together, whoever did that. This is the only place
    /// that answers it.
    fn was_one_number(&mut self, at: (usize, u64), (lo, bytes): (u64, u64), own: u64) -> Result<bool, String> {
        if own == 0 || self.written_as(at, (lo, bytes), own, 64)? == cuts::How::Apart { return Ok(false); }
        let mut words = vec![(at, lo, bytes)];
        for _ in 0..CHASE_HOPS {
            let Some((at, lo, bytes)) = words.pop() else { return Ok(true) };
            self.reseek(at.0, at.1)?;
            let Some(word) = self.sess().read_mem(lo, bytes as usize) else { return Ok(false) };
            let lw = match self.last_to(at, lo, super::Kept::from(word.as_slice())) {
                Ok((lw, None)) => lw,
                Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                _ => return Ok(false),
            };
            let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(&lw, "kind"), position_of(&lw), thread_of(&lw)) else { return Ok(false) };
            let (mut k0, mut steps) = self.chase_window(n as usize, k, thread)?;
            let made = loop {
                let i = (k - k0) as usize;
                let Some(live) = slice::stored(&steps[i], lo, bytes) else { return Ok(false) };
                let t = trace_back(&steps, i, &[live]);
                if matches!(t.end, End::Window(_)) && k0 > 0 && self.grow_window(n as usize, thread, &mut k0, &mut steps).is_ok() { continue; }
                break slice::words_in(&steps, &t, bytes, self.optimised(steps[i].pc) == Some(false));
            };
            let Some(made) = made else { return Ok(false) };
            words.extend(made.into_iter().map(|(i, lo, bytes)| ((n as usize, k0 + i as u64), lo, bytes)));
        }
        Ok(false)
    }

    /// Where the word that the last write `lw` stored, so many bytes at an address, was loaded, by the step and the address, when it only copied it: or how it was made, the
    /// bits `own` of it and the others of its lowest `of`.
    fn stored_from(&mut self, lw: &J, (lo, bytes): (u64, u64), own: u64, of: u32) -> Result<Result<Spot, cuts::How>, String> {
        let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(lw, "kind"), position_of(lw), thread_of(lw)) else { return Ok(Err(cuts::How::Unknown)) };
        let (k0, steps) = self.chase_window(n as usize, k, thread)?;
        let (i, of) = ((k - k0) as usize, of.min(8 * bytes as u32));
        let live = slice::stored(&steps[i], lo, bytes);
        let Some(Live { reg: Reg::X(reg), lo: up, .. }) = live else {
            // A copy by way of a SIMD&FP register, as one of a long struct is.
            return Ok(match live.map(|live| slice::word_in(&steps, i, live, own, low(of) & !own)) {
                Some(slice::WordIn::Loaded(load, from)) => Ok(((n as usize, k0 + load as u64), from)),
                Some(slice::WordIn::Apart) => Err(cuts::How::Apart),
                _ => Err(cuts::How::Unknown),
            });
        };
        // It can be the upper half of a register: `parse` gives a number of 4 bytes back there, with whether it is one in the lower half.
        let (own, of) = (own << (8 * up), low(of) << (8 * up));
        // Nothing says that a constant of the code's is one number, and two that an insert put into one word are not. One that was calculated of constants is a number like another.
        let all = slice::trace_bits(&steps, i, reg, low(8 * bytes as u32) << (8 * up));
        if all.end == End::Done && slice::by_the_code(&all) && !all.trail.iter().any(|&i| slice::calculates(steps[i].word)) {
            return Ok(Err(if all.kept.iter().any(|&i| cuts::inserts(steps[i].word)) { cuts::How::Apart } else { cuts::How::Unknown }));
        }
        // One load read all of it, by itself or beside another in a longer word, and it only came to another place of a register after that, as the number of a `Result` does.
        if let (End::Done, &[of]) = (all.end, all.inputs.as_slice()) {
            let read = slice::read_into(&steps[of.at], of.addr, of.size).map(|(r, lo)| steps[of.at + 1].x[usize::from(r)] >> (8 * lo) & low(8 * bytes as u32));
            let moved = all.trail.iter().all(|i| all.kept.contains(i)) && of.cut.is_none() && of.size == bytes;
            if moved && read == Some(steps[i].x[usize::from(reg)] >> (8 * up) & low(8 * bytes as u32)) { return Ok(Ok(((n as usize, k0 + of.at as u64), of.addr))); }
        }
        Ok(match cuts::came_in(&steps, i, reg, own, of) {
            cuts::How::Loaded(load) => {
                let of = slice::trace_bits(&steps, i, reg, own).inputs;
                let from = of.first().and_then(|input| slice::loaded_with(&steps[load], input.addr, 1)).filter(|(_, read)| up + bytes == *read || up == 0 && bytes <= *read);
                from.map(|(from, _)| ((n as usize, k0 + load as u64), from + up)).ok_or(cuts::How::Unknown)
            }
            // A byte of a text less 48 is the number that the digit spells.
            cuts::How::Counted { by: cuts::By::All, .. } if cuts::is_a_digit(&steps, i, reg, low(8 * bytes as u32) << (8 * up)) => Err(cuts::How::One),
            how => Err(how),
        })
    }

    /// Whether the store at `p` wrote the `width` bits that are followed with more above them, which were not put there apart from them.
    pub(super) fn wrote_as_one(&mut self, p: Point, width: u32) -> Result<bool, String> {
        if p.read { return Ok(false); }
        let (k0, steps) = self.chase_window(p.n, p.k, p.thread)?;
        let i = (p.k - k0) as usize;
        let (Some(bytes), Some(Live { reg: Reg::X(reg), lo: 0, .. })) = (slice::stored_word(&steps[i], p.addr, p.size), slice::stored(&steps[i], p.addr, p.size)) else { return Ok(false) };
        Ok(8 * bytes as u32 > width && cuts::came_with(&steps, i, reg, low(width), 8 * bytes as u32) != cuts::How::Apart)
    }

    /// `f is the low byte of W, at FILE:LINE`, with its step of the JSON. Where W is the number that the assert expected, f was computed from it there.
    fn part_at(&self, n: usize, thread: u32, at: &Place, f: &Followed, of: &Word) -> Taken {
        let right = !f.is_text() && f.expected.is_some_and(|e| e.is_shown(&of.value));
        let said = if right { format!("was computed from {}, the value the assert expected,", of.value) } else { format!("is {}", of.said()) };
        let under = if at.nearest.is_empty() { String::new() } else { format!("\nretrace:     in {} on thread {thread}, ({n}, {})", at.nearest, at.k) };
        let text = format!("retrace:   {} {said}{}{under}", f.shown, at.at());
        let mut fields = vec![("kind", J::Str(if right { "computed" } else { "part" }.into()))];
        fields.extend(value_of(&f.shown));
        if right { fields.push(("inputs", J::Arr(vec![J::Obj(value_of(&of.value).into_iter().chain([("expected", J::Bool(true))]).collect())]))); } else { fields.extend(of_word(Some(of))); }
        fields.extend(self.whereabouts_of(n, thread, at));
        fields.push(("lines", J::Arr(at.line.iter().cloned().collect())));
        Taken { text, step: J::Obj(fields), ask: (self.trace.clone(), (n as u64, at.k)), thread, named: (f.shown.clone(), of.value.clone(), of.bits.first), size: of.size, right }
    }

    /// The number that a byte is a digit of, and its place in it, by the text around the byte where it lay (`texts_of`).
    fn spelled(&mut self, seen: &[Seen]) -> Result<Option<(Num, u32)>, String> {
        let mut texts = Vec::new();
        for s in texts_of(seen) {
            self.reseek(s.n, s.k)?;
            let byte = |at: Option<u64>| at.filter(|at| s.block.is_none_or(|(lo, hi)| (lo..hi).contains(at))).and_then(|at| self.sess().read_mem(at, 1)).map(|b| b[0]);
            let mut text: Vec<u8> = (1..=AROUND).map_while(|d| byte(s.addr.checked_sub(d))).collect();
            text.reverse();
            let i = text.len();
            text.extend((0..=AROUND).map_while(|d| byte(s.addr.checked_add(d))));
            texts.push((text, i));
        }
        Ok(made::longest_number(&texts))
    }

    /// From where to where the function of step `i` was copying, when it is one of the C library's that copy a block: its second and third arguments.
    pub(super) fn block_copied(&self, n: usize, steps: &[Step], i: usize) -> Option<(u64, u64)> {
        let name = self.pc_name(n, steps[i].pc);
        let (_, offset) = name.function.as_deref().filter(|f| copies_a_block(f)).zip(name.offset)?;
        let called = steps[..=i].iter().rev().find(|s| s.pc == steps[i].pc - offset)?;
        Some((called.x[1], called.x[1].checked_add(called.x[2])?))
    }

    /// The load at `p` read the value from memory that nothing wrote. A table's entry is the answer. A literal is one, which the copies already named for a
    /// byte of text. Where a pointer led to the memory, no function is known to have the value, and what it holds is a constant only in the program's own
    /// `__TEXT`, which nothing can write: elsewhere it is not explained, as it never was.
    fn read_from_nowhere<W: Write>(&mut self, w: &mut Window, p: Point, f: &Followed, went: &mut Went, out: &mut W) -> Result<Turn, String> {
        let (address, what) = self.address(w, p.k, &Numbers::default())?;
        let handed = what == Address::Pointer && self.in_the_code(w.n).contains(&p.addr);
        let bases = if handed { &Vec::new() } else { &address.bases };
        // The part was followed by itself, and the code has all that the load read.
        let block = in_a_block(&w.steps[w.at(p.k)], p.addr, f.size());
        let word = if what == Address::Pointer && !handed || f.is_text() { None } else if block { f.cut.as_ref().and_then(|(there, bits)| Word::new(there, *bits, f.signed_as(there.len()), false)) } else { self.read_with(w, p, f)? };
        match what {
            Address::Table => self.say(w, p.k, "table", Some(&address.bases), word.as_ref(), false, f, went, out),
            Address::Literal | Address::Pointer if !f.is_text() && (handed || what == Address::Literal) => self.say(w, p.k, "constant", Some(bases), word.as_ref(), block, f, went, out),
            // Where the window could not be made long enough to tell, that is said.
            _ => match w.short.take() { Some(why) => self.stop(went, why, None, out), None => Ok(Turn::End) },
        }
    }

    /// The word that the load at `p` read into one register, where what is followed is a part of it.
    fn read_with(&mut self, w: &Window, p: Point, f: &Followed) -> Result<Option<Word>, String> {
        let Some((lo, bytes)) = slice::loaded_with(&w.steps[w.at(p.k)], p.addr, f.size()).filter(|(_, bytes)| *bytes <= 8) else { return Ok(None) };
        let word = self.read_there(w, &[(p.k, lo, bytes)])?.remove(0);
        let bits = f.cut.as_ref().map_or(Bits { first: 0, width: f.width() }, |(_, bits)| *bits);
        Ok(Word::new(&word, Bits { first: bits.first + 8 * (p.addr - lo) as u32, ..bits }, f.signed_as(word.len()), false))
    }

    /// Say what the settled trace `s` of the value, in a register just before the step at `end`, was made of.
    fn tell<W: Write>(&mut self, mut w: Window, end: u64, s: Settled, f: &mut Followed, went: &mut Went, out: &mut W) -> Result<Turn, String> {
        if let Some(i) = s.table { return self.say(&w, w.k(i), "table", s.bases.get(&i), None, false, f, went, out); }
        // What the value was put beside after it had been made is none of its numbers.
        let mut s = s;
        if !f.is_text() { for input in slice::put_beside(&w.steps, &s.trace) { s.leave_out(&input); } }
        let read = bytes_read(f, &s.constants, &s.bases);
        let made = made::judge(&s.trace, &s.inputs, if read.is_empty() { &s.constants } else { &read }, &f.value(), f.expected.as_ref());
        if let Some(((n, k), addr)) = self.turned_in_parts(&w, &s)? {
            // What stored them is the answer: each by itself is no number of the program's.
            let bytes: Vec<u8> = s.turned.iter().flat_map(|g| g.bytes.iter().copied()).collect();
            let size = bytes.len() as u64;
            *f = Followed { bytes, cut: None, round: true, most: None, of_text: false, ty: f.type_of(size as usize), ..f.clone() };
            return Ok(Turn::On { n, k, addr, size });
        }
        let made = if s.turned.is_empty() { s.operands(&w.steps, made, f) } else { Made::Several(s.turned.clone()) };
        // Beside numbers of the code's own text its other numbers are listed too.
        let made = if s.is_of_the_codes_text() { s.with_constants(made, f) } else { made };
        // A number is spelled by text that chose the entries of a table, too, and by text in the code.
        let made = match (s.spelled(f), made) {
            (Some((text, addr)), Made::From(_) | Made::Several(_) | Made::Constant { .. } | Made::Unfollowed(Why::Comparison { .. })) => Made::Parsed { text, addr },
            (_, made) => made,
        };
        let computing = slice::arithmetic(&w.steps, &s.trace);
        // A constant that nothing computed with is the value's, which can be a part of it. And a float is its input when the bits are the same.
        let copied = |g: &Given| g.bytes == f.bytes || computing.is_empty() && matches!(g.source, Source::Constant { .. });
        let made = match made {
            Made::From(g) if copied(&g) => match g.source { Source::Memory(i) => Made::Same(i), Source::Constant { at, .. } => Made::Constant { at: Some(at) }, Source::Joined(_) => Made::From(g) },
            made => made,
        };
        if read.is_empty() && by_branches(f, &made) {
            let at = self.made_at(&w, &s, &computing)?;
            return self.stop(went, format!("it was decided by which branches ran,{}", at.at()), Some((&w, &at)), out);
        }
        // Numbers of the code's own alone are listed where they are all, and where they are the program's: an optimising compiler works some out, and divides by a product with
        // others. The one that the assert expected is not of those. Nor is one that a character was made of.
        if (s.inputs.is_empty() || !f.is_text() && s.is_of_the_codes_text()) && (s.hidden || !computing.is_empty()) {
            let listed: Option<Vec<u64>> = match &made {
                Made::From(given) => Some(std::slice::from_ref(given)),
                Made::Several(givens) => Some(givens.as_slice()),
                Made::Constant { .. } => Some(&[][..]),
                _ if s.hidden => Some(&[][..]),
                _ => None,
            }.map(|givens| givens.iter().map(|g| made::le(&g.bytes).unwrap_or(0)).chain(matches!(made, Made::Constant { .. }).then_some(f.word())).collect());
            // A 0 that is a part of a number says which.
            let parts = match &made { Made::From(given) => s.word(given).is_some(), Made::Several(givens) => givens.iter().any(|g| s.word(g).is_some()), _ => false };
            let known = match &made { Made::Constant { .. } => true, Made::From(given) if given.expected => true, _ => false };
            let of_compiler = !known && if f.is_text() { matches!(made, Made::Several(_)) } else { listed.is_some() };
            // What a library did before the last step is no sign of an optimised program.
            let steps: Vec<u64> = computing.iter().map(|&i| w.k(i)).collect();
            if !f.is_text() && listed.is_some_and(|listed| s.hidden || !whole::is_whole(&w.steps, &s.trace, &listed, parts || f.word() == 0))
                || of_compiler && self.is_optimised(&w, &steps)? {
                let moved = || s.trace.taken.last().or(s.trace.passed.last()).map(|t| t.at);
                let Some(made) = self.last_made(&w, &s, f, made_by(&w.steps, &s.trace, &computing).or_else(moved)).filter(|&i| self.bears_out(&w, &s, i, f)) else { return self.stop(went, MAY_NOT_BE.into(), None, out) };
                if let Some(end) = self.one_more(went, out)? { return Ok(end); }
                let at = self.place(&w, w.k(made))?;
                line(out, format_args!("retrace:   {} was computed from constants in the code{}", f.shown, at.at()))?;
                self.under(&w, &at, out)?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(vec![])), UNLISTED]).collect(), &w, &at, lines);
                return Ok(Turn::End);
            }
        }
        // Beside memory they are not listed. One that was loaded is not in sight at the line, as the number of an instruction is.
        let unlisted = !f.is_text() && !s.inputs.is_empty() && (s.hidden || !s.loaded.is_empty() && !s.is_of_the_codes_text());
        match made {
            Made::Constant { at } => {
                // With no constant that it is, it is what the last step that computed made of them; or a zero above what a step copied or loaded, or the zero
                // register's, where it was stored.
                let k = at.or_else(|| computing.first().or(s.trace.cleared.first()).copied()).map_or(end.min(w.k(w.steps.len() - 1)), |i| w.k(i));
                let word = s.words.iter().find(|(source, _)| matches!(source, Source::Constant { at: of, .. } if Some(*of) == at)).map(|(_, word)| word);
                if let Some(word) = word { went.taken = self.taken_out(&w, &s, word, true, f, went.named.as_ref())?; went.say_taken(out)?; }
                if went.right { return Ok(Turn::End); }
                // Of a literal of a SIMD&FP register nothing says how the code has it, and a part that was followed is of the bytes that it was a part of.
                let literal = at.filter(|&i| slice::literal(&w.steps, &s.trace) == Some(i) && word.is_none());
                // Nor is it of fewer bytes, which were loaded with their sign: what the code has is then the number with that sign, of which these are some bits.
                let widened = at.filter(|&i| word.is_none() && s.constants.iter().any(|c| c.at == i && c.value != f.word()));
                let part = literal.or(widened).and(f.cut.as_ref()).and_then(|(there, bits)| Word::new(there, *bits, f.signed_as(there.len()), false));
                let block = literal.is_some() && part.is_some() || at.is_some_and(|i| s.blocks.contains(&i));
                self.say(&w, k, "constant", at.and_then(|i| s.bases.get(&i)), part.as_ref().or(word), block, f, went, out)
            }
            // The value is a number of a text, or some bits of one: that number was parsed.
            Made::Same(input) if s.number(&input).is_some() => {
                let Some(number) = s.number(&input).cloned() else { return Ok(Turn::End) };
                // A word that has more than the number in it is the compiler's.
                let mut s = s;
                s.trace.passed.retain(|t| t.of(&w.steps).is_some_and(|of| of.starts_with(&number.word) && of[number.word.len()..].iter().all(|&b| b == 0)));
                if let Some(word) = number.part() {
                    went.taken = self.taken_out(&w, &s, &word, false, f, went.named.as_ref())?;
                    // A step put other numbers beside it, and nothing took the part out of it alone.
                    if went.taken.is_empty() {
                        let at = Place { line: None, ..self.place(&w, w.k(s.trace.passed.last().map_or(input.at, |t| t.at)))? };
                        went.taken = vec![self.part_at(w.n, w.thread, &at, f, &word)];
                    }
                    went.say_taken(out)?;
                }
                let (end, size) = (w.k(input.at) + 1, number.word.len() as u64);
                let Some(reg) = slice::destination(w.steps[input.at].word) else { return Ok(Turn::End) };
                *f = Followed { expected: f.expected.filter(|_| number.part().is_none()), ..Followed::number(number.word.clone(), Some(number.num.neg), false) };
                let of = self.settle(&mut w, end, Live { reg: Reg::X(reg), lo: 0, hi: size }, f)?;
                if of.itself.is_some() { return self.tell(w, end, of, f, went, out); }
                // The step has the number, and nothing more is known of how.
                let at = self.place(&w, end - 1)?;
                line(out, format_args!("retrace:   parsed from the text {:?}{}", number.text, at.within("in")))?;
                self.step(went, "parsed", vec![("text", J::Str(number.text.clone())), ("address", hex(number.input.addr))], &w, &at, vec![]);
                Ok(self.on_to_the_text(&w, &number, f, went))
            }
            Made::Same(input) if s.is_the_codes(&input) => self.say(&w, w.k(input.at), "table", s.bases.get(&input.at), None, false, f, went, out),
            Made::Same(input) => {
                if went.quiet >= CHASE_HOPS { return self.stop(went, format!("it was copied more than {CHASE_HOPS} times"), None, out); }
                went.quiet += 1;
                let there = s.inputs.iter().position(|(i, _)| *i == input).map(|i| s.there[i].clone()).unwrap_or_default();
                // Clearing the sign of a float that has none leaves the float as it was, and it is one still.
                let input = if f.what == What::Float && f.cut.is_none() && there == f.bytes { Input { cut: None, float: true, ..input } } else { input };
                if let Some((_, word)) = s.words.iter().find(|(source, _)| *source == Source::Memory(input)) {
                    // Whole bytes are followed in memory by themselves, and are said to be a part once what comes next names the word.
                    went.taken = self.taken_out(&w, &s, word, false, f, went.named.as_ref())?;
                    if input.cut.is_some() || went.taken.iter().any(|taken| taken.right) { went.say_taken(out)?; }
                    if went.right { return Ok(Turn::End); }
                }
                if !f.is_text() {
                    let float = f.what == What::Float && input.cut.is_none();
                    let there = Followed::input(&Input { float, ..input }, there, f.signed);
                    // The same bits, and a number that is below 0 is so by the last of them.
                    let shown = if there.cut.is_some() && f.shown.starts_with('-') { f.shown.clone() } else { there.shown.clone() };
                    *f = Followed { expected: f.expected, shown, most: f.most.filter(|_| input.cut.is_none()), guessed: f.guessed, of_text: f.of_text && there.cut.is_none(), ..there };
                    f.ty = f.type_of(f.bytes.len());
                }
                // Of a character held in more bytes than it has, the first is the byte that is followed.
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: input.addr, size: if f.is_text() { f.size() } else { input.size } })
            }
            Made::Parsed { text, addr } => {
                let spells = s.itself.is_none().then(|| made::digits_at(text.as_bytes(), text.bytes().position(|b| b.is_ascii_digit()).unwrap_or(0)).map(|(_, n)| n).map(|n| f.what == What::Float || n.holds_bits(f.word(), f.width()) || Num { neg: false, ..n }.holds_bits(f.word(), f.width()))).flatten();
                if !check::stands(spells, || format!("{} was parsed from {text:?}", f.shown)) { return self.stop(went, MAY_NOT_BE.into(), None, out); }
                let at = self.made_at(&w, &s, &computing)?;
                line(out, format_args!("retrace:   parsed from the text {text:?}{}", at.within("in")))?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "parsed", vec![("text", J::Str(text.clone())), ("address", hex(addr))], &w, &at, lines);
                let Some((i, num, place)) = made::digit_to_follow(text.as_bytes(), made::byte_to_follow(&text, f.expected.as_ref())) else { return Ok(Turn::End) };
                // Of a number with something between its digits nothing says how it was written.
                let digit = Some((num, place)).filter(|_| numbers::is_plain(&text));
                let byte = addr + i as u64;
                // Text that the code has was written by nothing.
                let Some((input, _)) = s.memory_inputs().into_iter().find(|(i, _)| i.addr <= byte && byte < i.addr + i.size) else { return Ok(Turn::End) };
                *f = Followed { expected: f.expected, ..Followed::byte(text.as_bytes()[i], digit) };
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: byte, size: 1 })
            }
            Made::From(given) => {
                // A number that the code has in memory went through none of the program's, and `changed_at` asks each step whether it is of it.
                let trail = if s.through.len() == s.trace.inputs.len() + s.trace.numbers.len() || matches!(given.source, Source::Constant { .. }) { s.trace.trail.clone() }
                            else { s.trace.trail.iter().copied().filter(|&i| slice::came_from(&w.steps, i, &s.trace.parts, &s.through)).collect() };
                // A step that only handed the bits on changed the word they are in, and not them; one that set or cleared some of the input's made another number.
                let parsed = match given.source { Source::Memory(input) => s.number(&input).cloned(), _ => None };
                let own = (parsed.is_none() && !matches!(given.source, Source::Joined(_))).then(|| s.origin(&w.steps, &given));
                let set = |i: &usize| s.trace.sets.iter().any(|t| t.at == *i) && own.as_ref().is_none_or(|own| slice::set_in(&w.steps, &s.trace, *i, own));
                let in_place = |i: &usize| s.trace.stays.contains(i) && !set(i) && s.trace.parts.get(i).is_some_and(|part| part & 1 == 0);
                let trail: Vec<usize> = trail.into_iter().filter(|i| !s.trace.kept.contains(i) && !in_place(i)).collect();
                let number = made::le(&given.bytes).unwrap_or(0);
                let changed_in = |trail: &[usize], cause| slice::changed_at(&w.steps, trail, &s.trace.parts, number, f.word() & low(f.width()), f.bytes.len() as u64, cause);
                let changed = |cause| changed_in(&trail, cause);
                // What made a constant did not change it, and where nothing ran after that but what handed it on, nothing did.
                let made = match given.source { Source::Constant { at, .. } => Some(at), _ => None };
                let handed = trail.iter().all(|&i| Some(i) <= made);
                // Of a constant, a step after it that computed, where none is known to be of it.
                let after = |at: usize| trail.iter().copied().filter(|&i| i > at && !slice::makes_constant(&w.steps, i)).collect::<Vec<_>>();
                let changed = match &given.source {
                    _ if handed => None,
                    Source::Constant { at, .. } => changed(Cause::Constant(*at)).or_else(|| changed_in(&after(*at), Cause::Code)),
                    // An index of a table is not what the value's own steps were traced to.
                    Source::Memory(i) if s.trace.inputs.contains(i) => changed(Cause::Input(i)),
                    _ => changed(Cause::Memory),
                };
                // Where nothing on the way changed it, it became another number by the place it was taken out at: a byte at bit 8 of a word, shifted down by 7, is twice the byte.
                let by_place = || s.trace.taken.iter().rfind(|t| handed && !s.trace.stays.contains(&t.at)).map(|t| t.at);
                // `computed from` needs a step that computed.
                let maker = self.last_made(&w, &s, f, made_by(&w.steps, &s.trace, &computing));
                let Some(changed) = changed.or_else(by_place).or(maker) else { return self.stop(went, MAY_NOT_BE.into(), None, out) };
                // The last line that changed the number made the value. A number that the assert expected was right, and is wrong from the line on that comes after the last one that
                // still had it.
                let made = if given.expected { changed } else { maker.map_or(changed, |by| by.max(changed)) };
                if given.expected {
                    let of = s.as_bits(&given);
                    let did = match given.source {
                        // Its pieces were in as many registers.
                        Source::Joined(_) => None,
                        Source::Constant { at, .. } if at == made => check::gave(&w.steps, at, of),
                        _ => check::both(check::had(&w.steps, made, of), check::changed(&w.steps, made, of)),
                    };
                    if !check::stands(did, || format!("{} was computed from {} at {}", f.shown, given.shown, check::at(&w.steps, made))) { return self.stop(went, MAY_NOT_BE.into(), None, out); }
                }
                if !self.shows_all(&w, &s, std::slice::from_ref(&given), f) || !given.expected && !self.bears_out(&w, &s, made, f) {
                    return self.stop(went, MAY_NOT_BE.into(), None, out);
                }
                if let Some(end) = self.one_more(went, out)? { return Ok(end); }
                let at = self.place(&w, w.k(made))?;
                let (said, input) = self.input(&w, &s, &given)?;
                let entry = matches!(given.source, Source::Memory(i) if s.entry(&i).is_some());
                // A byte that can be a character is said to be one of memory's, with its place.
                let byte = said.starts_with("the byte ");
                let shown = if byte { "the byte " } else { "" };
                let notes = format!("{}{}", if entry { said[given.shown.len()..].to_string() } else if byte { said[shown.len() + given.shown.len()..].to_string() } else { s.notes(&given) }, if unlisted { AND_CONSTANTS } else { "" });
                line(out, format_args!("retrace:   {} was computed from {shown}{}{notes}{}{}", f.shown, given.shown, if notes.is_empty() || byte && !unlisted { "" } else { "," }, at.at()))?;
                self.under(&w, &at, out)?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(vec![input]))]).chain(unlisted.then_some(UNLISTED)).collect(), &w, &at, lines);
                went.named = s.words.iter().find(|(source, _)| *source == given.source).map(|(_, word)| (given.shown.clone(), word.value.clone(), word.bits.first));
                let Source::Memory(input) = given.source else { return Ok(Turn::End) };
                // The input was right and the value is wrong: this is where it went wrong, and what made the input is not the answer.
                if given.expected { return Ok(Turn::End); }
                if entry && s.is_the_codes(&input) { return Ok(s.to_the_index(self, &w, f, went)); }
                if let Some(number) = parsed { return Ok(self.on_to_the_text(&w, &number, f, went)); }
                let there = s.inputs.iter().position(|(i, _)| *i == input).map(|i| s.there[i].clone()).unwrap_or_default();
                *f = if f.is_text() && given.bytes.len() == 1 && input.cut.is_none() { Followed::byte(given.bytes[0], None) }
                     else { Followed { of_text: f.of_text && !input.float && input.cut.is_none(), ..Followed::input(&input, there, s.sign_told(&w.steps, &input, f)) } };
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: input.addr, size: input.size })
            }
            Made::Several(givens) => {
                let Some(made) = self.last_made(&w, &s, f, made_by(&w.steps, &s.trace, &computing)).filter(|&i| self.bears_out(&w, &s, i, f)) else { return self.stop(went, MAY_NOT_BE.into(), None, out) };
                if !self.shows_all(&w, &s, &givens, f) { return self.stop(went, MAY_NOT_BE.into(), None, out); }
                if let Some(end) = self.one_more(went, out)? { return Ok(end); }
                let at = self.place(&w, w.k(made))?;
                line(out, format_args!("retrace:   {} was computed from {} values{}{}:", f.shown, givens.len(), if unlisted { &AND_CONSTANTS[1..] } else { "" }, at.at()))?;
                let mut inputs = Vec::new();
                for (i, given) in givens.iter().enumerate() {
                    if i == INPUTS_SHOWN { line(out, format_args!("retrace:     and {} more", givens.len() - INPUTS_SHOWN))?; }
                    let (said, input) = self.input(&w, &s, given)?;
                    if i < INPUTS_SHOWN { line(out, format_args!("retrace:     {said}"))?; }
                    inputs.push(input);
                }
                self.under(&w, &at, out)?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(inputs))]).chain(unlisted.then_some(UNLISTED)).collect(), &w, &at, lines);
                Ok(s.to_the_index(self, &w, f, went))
            }
            Made::Unfollowed(why) => {
                let (at, said) = match why {
                    Why::Window => return self.stop(went, w.short.take().unwrap_or_else(|| "the value came from before the last system call".into()), None, out),
                    Why::StackAddress { .. } => return self.stop(went, "it is an address on the stack".into(), None, out),
                    Why::Unknown => return self.stop(went, MAY_NOT_BE.into(), None, out),
                    Why::Comparison { at } => (at, "it was decided by a comparison"),
                    Why::Instruction { at, float: true } => (at, "it was computed in floating point"),
                    Why::Instruction { at, float: false } => (at, "it came from an instruction retrace does not follow,"),
                };
                let k = w.k(at);
                let at = self.place(&w, k)?;
                self.stop(went, format!("{said}{}", at.at()), Some((&w, &at)), out)
            }
        }
    }

    /// The answer: the value is in the code, a `kind` ("constant" or "table"), a part of `word` where it is not all that the code has, and the function that has it is named and no line of its own. The step at `k` made it, or
    /// read it at an address that the steps `bases` made.
    #[allow(clippy::too_many_arguments)]
    fn say<W: Write>(&mut self, w: &Window, k: u64, kind: &str, bases: Option<&Vec<usize>>, word: Option<&Word>, block: bool, f: &Followed, went: &mut Went, out: &mut W) -> Result<Turn, String> {
        let has = |n| w.steps.get(w.at(k)).and(check::gave(&w.steps, w.at(k), n));
        let there = match word { Some(word) => check::both(Some(word.bits.from(word.all) == f.word() & low(word.bits.width)), has(check::Number::new(word.all, 8 * word.size as u32)).map(|all| all || has(f.as_bits()) == Some(true))), None => has(f.as_bits()) };
        if !check::stands(there.map(|there| there || f.word() == 0), || format!("{} is a {kind}: {}", f.shown, check::at(&w.steps, w.at(k)))) { return self.stop(went, MAY_NOT_BE.into(), None, out); }
        let home = self.home(w, k, bases)?;
        let (said, within) = match (kind, home.of.is_some()) {
            ("table", known) => (format!("{}was read from a table", word.map_or(String::new(), |w| format!("is {}, and ", w.said()))), if known { "in the code of" } else { "in" }),
            (_, known) => (format!("is {}{}{}", word.map_or(String::new(), |w| format!("{}, ", w.said())), in_code(block), if known { "" } else { "," }), if known { "in the code of" } else { "read in" }),
        };
        // A part of a word has no sign.
        let shown = if word.is_some() { f.shown.split(" (").next().unwrap_or(&f.shown) } else { &f.shown };
        line(out, format_args!("retrace:   {shown} {said}{}", home.place().within(within)))?;
        self.under(w, &home.read, out)?;
        let lines = home.place().line.iter().cloned().collect();
        let mut fields = value_of(shown);
        fields.extend(of_word(word));
        if block { fields.push(("block", J::Bool(true))); }
        fields.extend(home.fields());
        self.step(went, kind, fields, w, &home.read, lines);
        Ok(Turn::End)
    }

    /// The value was handed on out of a `word` that it is a part of, and nothing was computed: where it became another number than the one it was read of. Each is the number that
    /// the first of the instructions of a line had, as a shift and a mask are one expression. The line nearest to the value is one, and the one that took it
    /// out of `word` itself is another. The code has a constant for itself, with no line, so `constant` leaves only the last of those.
    fn taken_out(&mut self, w: &Window, s: &Settled, word: &Word, constant: bool, f: &Followed, named: Option<&(String, String, u32)>) -> Result<Vec<Taken>, String> {
        let mut found: Vec<(Place, Word)> = Vec::new();
        // A number that was loaded into a wider register is still the number that was loaded: 253 there is an `i8` of -3.
        let had = |take: &Take| {
            let (mut of, bits, size) = (take.of(&w.steps)?, Bits::of(take.bits), word.size as usize);
            let loaded = size < of.len() && (bits.first + bits.width) as usize <= 8 * size && of[size..].iter().all(|&b| b == 0);
            let is_word = size < of.len() && made::show(&of[..size], f.signed_as(size), false, false) == word.value;
            if loaded && is_word { of.truncate(size); }
            // A constant of one byte lies below others in its register, until a step leaves some of its bits out.
            else if constant && is_word && bits == word.bits {
                if slice::result(&w.steps, take.at).is_some_and(|after| after.to_le_bytes()[..size] == of[..size]) { return None; }
                of.truncate(size);
            }
            Some(of)
        };
        for take in &s.trace.passed {
            // An instruction that only moved the bits is one of the line's where a later one took them out: a number is shifted up and down again.
            let took = s.trace.taken.iter().any(|t| (t.at, t.reg) == (take.at, take.reg));
            if !took && found.is_empty() { continue; }
            // Bits that are not the value's were changed after they were taken out.
            let bits = Bits::of(take.bits);
            let is_value = |of: &Vec<u8>| made::le(of).is_some_and(|of| (bits.from(of) ^ f.word()) & low(bits.width) == 0);
            let Some(of) = had(take).filter(is_value).and_then(|of| Word::new(&of, bits, f.signed_as(of.len()), false)) else { continue };
            let at = self.place(w, w.k(take.at))?;
            match found.last_mut() {
                Some(last) if last.0.line == at.line && last.0.function == at.function => *last = (at, of),
                _ if took => found.push((at, of)),
                _ => {}
            }
        }
        let is_word = |of: &Word| of.value == word.value;
        let last = found.iter().rposition(|(_, of)| is_word(of)).filter(|&i| i > 0 || constant);
        let mut said: Vec<(Place, Word)> = found.into_iter().enumerate().filter(|(i, _)| *i == 0 && !constant || Some(*i) == last).map(|(_, x)| x).collect();
        // It became another where its other bits were changed, or it lost them where a part of it was stored or loaded. The same bits of the same number are no news.
        let same = f.cut.as_ref().is_some_and(|(of, bits)| *bits == word.bits && made::show(of, f.signed_as(of.len()), false, false) == word.value)
            || named.is_some_and(|(part, of, first)| (part, *first) == (&f.shown, word.bits.first) && same_bits(of, &word.value));
        if said.is_empty() && !constant && !same {
            let changed = |t: &&Take| had(t).and_then(|of| Word::new(&of, Bits::of(t.bits), f.signed_as(of.len()), false)).is_some_and(|of| is_word(&of));
            let at = match s.trace.passed.iter().rfind(changed) {
                // What changed the others where they are is a statement about them, and not about the value.
                Some(t) if s.trace.stays.contains(&t.at) => return Ok(Vec::new()),
                Some(t) => self.place(w, w.k(t.at))?,
                // A load of fewer bytes took it out, and a line that then calculated with the number left the part as it was.
                None if made_by(&w.steps, &s.trace, &[]).is_some() => Place { line: None, ..self.made_at(w, s, &[])? },
                None => self.made_at(w, s, &[])?,
            };
            said.push((at, word.clone()));
        }
        let mut parts = Vec::new();
        for (mut at, of) in said {
            let (all, own) = (check::Number::new(of.all, 8 * of.size as u32), check::Number::new(f.word(), f.width().min(of.bits.width)));
            let mut had = check::had_whole(&w.steps, w.at(at.k), all, own, of.bits.first);
            // One that only handed it on after a load of fewer bytes had taken it out: that load did.
            if had == Some(false) && at.line.is_some() {
                let load = s.inputs.iter().map(|(i, _)| i.at).find(|&i| i < w.at(at.k) && check::had_whole(&w.steps, i, all, own, of.bits.first) == Some(true));
                if let Some(load) = load {
                    let by = self.place(w, w.k(load))?;
                    if by.at() != at.at() { at = by; }
                    had = Some(true);
                }
            }
            let stands = check::both(Some(check::part_of(own, all, of.bits.first)), had.filter(|_| at.line.is_some()));
            if check::stands(stands, || format!("{} is {}{}: {}", f.shown, of.said(), at.at(), check::at(&w.steps, w.at(at.k)))) { parts.push(self.part_at(w.n, w.thread, &at, f, &of)); }
        }
        Ok(parts)
    }

    /// Whether step `i` made the value `f` that `s` is of.
    fn bears_out(&self, w: &Window, s: &Settled, i: usize, f: &Followed) -> bool {
        let made = check::both(s.made(&w.steps, i, f), check::shows(&f.shown, f.as_bits()));
        check::stands(made, || format!("{} was made at ({}, {}), {}, of it {:#x?}", f.shown, w.n, w.k(i), check::at(&w.steps, i), s.trace.parts.get(&i)))
    }

    /// Whether each of `givens` was there at the step that loaded or made it, and is shown as that number.
    fn shows_all(&self, w: &Window, s: &Settled, givens: &[Given], f: &Followed) -> bool {
        givens.iter().all(|given| {
            let n = s.as_bits(given);
            let (at, held) = match &given.source {
                Source::Memory(i) => (Some(i.at), check::read(&w.steps, i, n)),
                Source::Constant { at, .. } => (Some(*at), check::gave(&w.steps, *at, n)),
                Source::Joined(_) => (None, None),
            };
            // The word that it is said to be a part of has it there.
            let part = s.word(given).map(|word| check::part_of(n, check::Number::new(word.all, 8 * word.size as u32), word.bits.first));
            let there = check::both(check::both(held, part), check::shows(&given.shown, n));
            check::stands(there, || format!("{} was computed from {} of {} at {}", f.shown, given.shown, given.bytes.len(), at.map_or(String::new(), |at| check::at(&w.steps, at))))
        })
    }

    /// Where the code has the value that the step at `k` made, or that it read at an address the steps `bases` made: in the function of those, when it is one.
    fn home(&mut self, w: &Window, k: u64, bases: Option<&Vec<usize>>) -> Result<Home, String> {
        let read = self.place_in_code(w, k)?;
        let Some(bases) = bases else { return Ok(Home { of: Some(read.clone()), read }) };
        let mut of: Option<Place> = None;
        for &i in bases {
            let at = self.place_in_code(w, w.k(i))?;
            if of.as_ref().is_some_and(|p| p.function != at.function) { return Ok(Home { of: None, read }); }
            of = Some(at);
        }
        Ok(Home { of, read })
    }

    /// One more value that was computed, or the end when there were too many.
    fn one_more<W: Write>(&mut self, went: &mut Went, out: &mut W) -> Result<Option<Turn>, String> {
        if went.computed >= COMPUTED_MAX { return self.stop(went, format!("it was computed more than {COMPUTED_MAX} times"), None, out).map(Some); }
        went.computed += 1;
        Ok(None)
    }

    /// The chase ends here and says why; `at` when the reason names a place.
    fn stop<W: Write>(&self, went: &mut Went, why: String, at: Option<(&Window, &Place)>, out: &mut W) -> Result<Turn, String> {
        line(out, format_args!("retrace:   could not follow it further: {why}"))?;
        went.stopped = Some(why);
        if let Some((w, at)) = at {
            let mut v = match at.line.clone() { Some(J::Obj(v)) => v, _ => vec![("function", J::Str(at.nearest.clone())), ("file", J::Null), ("line", J::Null)] };
            v.extend(self.whereabouts(w, at));
            went.stopped_at = Some(J::Obj(v));
            went.ask = Some((self.trace.clone(), (w.n as u64, at.k)));
            went.thread = Some(w.thread);
        }
        Ok(Turn::End)
    }

    /// `position` and `thread` of a step, and its recording when that is not the one the user opened.
    fn whereabouts(&self, w: &Window, at: &Place) -> Vec<(&'static str, J)> { self.whereabouts_of(w.n, w.thread, at) }

    fn whereabouts_of(&self, n: usize, thread: u32, at: &Place) -> Vec<(&'static str, J)> {
        let mut v = vec![("position", J::Arr(vec![J::UInt(n as u64), J::UInt(at.k)])), ("thread", J::UInt(u64::from(thread)))];
        if self.beside { v.push(("recording", J::Str(self.trace.to_string_lossy().into_owned()))); }
        v
    }

    fn step(&self, went: &mut Went, kind: &str, fields: Vec<(&'static str, J)>, w: &Window, at: &Place, lines: Vec<J>) {
        let mut v = vec![("kind", J::Str(kind.into()))];
        v.extend(fields);
        v.extend(self.whereabouts(w, at));
        v.push(("lines", J::Arr(lines)));
        went.steps.push(J::Obj(v));
        went.ask = Some((self.trace.clone(), (w.n as u64, at.k)));
        went.thread = Some(w.thread);
    }

    /// The line under an answer: the function, thread and position of the step it names.
    fn under<W: Write>(&self, w: &Window, at: &Place, out: &mut W) -> Result<(), String> {
        line(out, format_args!("retrace:     in {} on thread {}, ({}, {})", at.nearest, w.thread, w.n, at.k))
    }

    /// An input as the text lists it, with its notes, and as the JSON does.
    fn input(&mut self, w: &Window, s: &Settled, given: &Given) -> Result<(String, J), String> {
        let mut v = value_of(&given.shown);
        v.push(("expected", J::Bool(given.expected)));
        v.extend(of_word(s.word(given)));
        match given.source {
            Source::Memory(i) => {
                v.splice(0..0, [("address", hex(i.addr)), ("size", J::UInt(i.size))]);
                v.extend(s.number(&i).map(|number| ("text", J::Str(number.text.clone()))));
                if let Some(entry) = s.entry(&i) {
                    let home = match &entry.array {
                        Some(Array::Copied { of }) => Home { of: of.clone(), read: self.place_in_code(w, w.k(i.at))? },
                        _ => self.home(w, w.k(i.at), s.bases.get(&i.at))?,
                    };
                    let of = if entry.untold { &Vec::new() } else { &entry.of };
                    let part = |i: &Input| s.number(i).map_or_else(|| s.wider.iter().find(|(of, ..)| of == i).map(|(_, word, ..)| word.clone()), Number::part);
                    let shown = |i: &Input, there: &Vec<u8>| s.number(i).map_or_else(|| made::show(&i.value(there.clone()), i.cut.map(|_| false), i.float, false), |n| n.shown(|_| n.part().filter(|_| !n.num.neg).map(|_| false)));
                    let of: Vec<(String, &Input)> = of.iter().map(|(i, there)| (shown(i, there), i)).collect();
                    let index = |(shown, i): &(String, &Input)| {
                        let word = part(i).map_or(String::new(), |word| format!(", {}", word.said()));
                        match s.number(i) {
                            Some(number) => format!("{shown}{word}{}", number.said()),
                            None if word.is_empty() && i.cut.is_none() && i.size == 1 && shown.parse().is_ok_and(|b: u8| can_be_text(&[b])) => format!("the byte {shown} at {:#x}", i.addr),
                            None => format!("{shown}{word} ({})", at_place(i.size, i.addr)),
                        }
                    };
                    let said = match of.as_slice() {
                        [] if entry.untold => " that a value in memory chose".to_string(),
                        [] => String::new(),
                        few if few.len() <= 2 => format!(", chosen by {}", few.iter().map(index).collect::<Vec<_>>().join(" and ")),
                        many => format!(", chosen by {} values in memory", many.len()),
                    };
                    let array = entry.array.as_ref().filter(|array| !matches!(array, Array::Copied { .. }));
                    v.push((if array.is_some() { "array" } else { "table" }, J::Bool(true)));
                    v.push(("chosen_by", J::Arr(of.iter().map(|(shown, i)| J::Obj([("address", hex(i.addr)), ("size", J::UInt(i.size))].into_iter().chain(value_of(shown)).chain(of_word(part(i).as_ref())).chain(s.number(i).map(|number| ("text", J::Str(number.text.clone())))).collect())).collect())));
                    if entry.untold { v.push(("chosen_by_memory", J::Bool(true))); }
                    if let Some(Array::Constant { of } | Array::Value { of }) = array {
                        v.push(("function", of.as_ref().map_or(J::Null, |of| J::Str(of.clone()))));
                        let of = of.as_ref().map_or(String::new(), |of| format!(" in {of}"));
                        return Ok((format!("{}{}, an entry of an array{of}{said}", given.shown, s.notes(given)), J::Obj(v)));
                    }
                    v.extend(home.fields());
                    // What the entry is a part of comes first, as it is said of the entry and not of its index.
                    return Ok((format!("{}{}, an entry of a table{}{said}", given.shown, s.notes(given), home.place().within(if home.of.is_some() { "in the code of" } else { "read in" })), J::Obj(v)));
                }
                if s.number(&i).is_some() { return Ok((format!("{}{}", given.shown, s.notes(given)), J::Obj(v))); }
                if i.cut.is_none() && !given.expected && s.word(given).is_none() && can_be_text(&given.bytes) && given.shown.parse() == Ok(given.bytes[0]) {
                    return Ok((format!("the byte {} at {:#x}", given.shown, i.addr), J::Obj(v)));
                }
                Ok((format!("{} ({}){}", given.shown, at_place(i.size, i.addr), s.notes(given)), J::Obj(v)))
            }
            Source::Joined(i) => {
                let pieces = s.trace.joined[i].places().iter().map(|i| J::Obj(vec![("address", hex(i.addr)), ("size", J::UInt(i.size))])).collect();
                v.push(("pieces", J::Arr(pieces)));
                Ok((format!("{}{}", given.shown, s.notes(given)), J::Obj(v)))
            }
            Source::Constant { at, .. } => {
                let home = self.home(w, w.k(at), s.bases.get(&at))?;
                let block = s.blocks.contains(&at);
                v.insert(0, ("constant", J::Bool(true)));
                if block { v.push(("block", J::Bool(true))); }
                v.extend(home.fields());
                Ok((format!("{}, {}{}{}", given.shown, in_code(block), home.place().within(if home.of.is_some() { "in the code of" } else { "read in" }), s.notes(given)), J::Obj(v)))
            }
        }
    }

    /// The step that made the value `f`, where `by` was the last that computed: that, or a mask or a cast after it which left another number than it was given. In optimised code a
    /// step that takes a member out of a register can look like that, and is it only where what `by` made is not the value: 11, of which `& 7` left 3. It is none
    /// that found the number by itself in its register, as `sxtw` does where it only widens it. A mask that left the number as it was did not make it (`slice::made_before`), from
    /// however many values it was computed.
    fn last_made(&self, w: &Window, s: &Settled, f: &Followed, by: Option<usize>) -> Option<usize> {
        let by = by?;
        let made = |i: usize| check::made(&w.steps, i, f.as_bits(), s.trace.parts.get(&i).copied()) != Some(false);
        let put = |i: usize| cuts::inserts(w.steps[i].word) && s.made(&w.steps, i, f) == Some(true);
        // Of those that left the same number the first: `as u16` made 4485 of 70021, and the cast inside of `ntohs` found it so.
        let same = |a: usize, b: usize| slice::result(&w.steps, a).is_some_and(|left| slice::result(&w.steps, b) == Some(left));
        let (mut cut, mut end) = (None, w.steps.len());
        while let Some(i) = slice::last_cut(&w.steps, &s.trace, by..end, f.signed != Some(false)) {
            if self.optimised(w.steps[i].pc) == Some(false) && made(i) && cut.is_none_or(|last| same(last, i)) { cut = Some(i); }
            end = i;
        }
        let given = |take: &Take| w.steps[take.at].x[usize::from(take.reg)] & !take.bits == 0 || slice::left_as_it_was(&w.steps, take);
        // Or it put the two halves of a turned one together, `x << 17 | x >> 15`, of which `by` made one. One that had the number already put nothing together: 12 less 0.
        let joined = || s.trace.trail.iter().rev().copied().find(|&i| i > by && s.made(&w.steps, i, f) == Some(true) && check::is_new(&w.steps, i, f.as_bits()));
        let after = || s.trace.passed.iter().rev().filter(|take| !given(take)).map(|take| take.at).find(|&i| i > by && (made(i) || put(i))).or_else(joined);
        // Code that is not optimised can leave a part of a number out by a load of fewer bytes, which is no step of the trace.
        let load = || s.trace.cleared.iter().rev().copied().find(|&i| i > by && matches!(decode(w.steps[i].word), Insn::Load { .. }) && check::gave(&w.steps, i, f.as_bits()) == Some(true));
        let there = s.made(&w.steps, by, f) != Some(false);
        let cut = cut.or_else(|| if there { None } else { after() });
        if let (None, false) = (cut, there) { if let Some(i) = load() { return Some(i); } }
        let mut made = slice::made_before(&w.steps, &s.trace, cut.unwrap_or(by));
        // Nor did a calculation that took nothing away from it, `n % 1000` of 12.
        let below = f.shown.starts_with('-');
        while let Some(i) = slice::made_before_a_part_of_it(&w.steps, &s.trace, made, below) { made = slice::made_before(&w.steps, &s.trace, i); }
        Some(made)
    }

    /// Where the value was made (`made_by`), or, for one that no step computed, where it was read whole: the place of a line that says no more than that the value
    /// was there.
    fn made_at(&mut self, w: &Window, s: &Settled, computing: &[usize]) -> Result<Place, String> {
        let i = made_by(&w.steps, &s.trace, computing).unwrap_or(s.trace.from.min(w.steps.len() - 1));
        self.place(w, w.k(i))
    }

    /// `{function, file, line}` of the program for each of `at`'s instructions that is in the program's own code and has a line to go by, by its pc.
    fn own_lines(&self, w: &Window, at: &[usize]) -> HashMap<u64, J> {
        let pcs: Vec<u64> = at.iter().filter(|&&i| self.has_line(&w.steps, i)).map(|&i| w.steps[i].pc).collect::<BTreeSet<_>>().into_iter().collect();
        let (located, _) = self.source_lines(&pcs);
        let frames: Vec<J> = pcs.iter().zip(located).map(|(&pc, loc)| {
            let name = self.pc_name(w.n, pc);
            let (file, l) = loc.map_or((J::Null, J::Null), |(file, l)| (J::Str(file), J::UInt(u64::from(l))));
            J::Obj(vec![("pc", hex(pc)), ("function", name.function.map_or(J::Null, J::Str)), ("offset", name.offset.map_or(J::Null, J::UInt)),
                        ("library", name.library.map_or(J::Null, J::Str)), ("file", file), ("line", l)])
        }).collect();
        let own = self.are_programs(&frames);
        pcs.iter().zip(frames.iter().zip(own)).filter(|(_, (f, own))| *own && crate::explain::frame_loc(f).is_some()).map(|(&pc, (f, _))| (pc, line_of(f))).collect()
    }

    /// `programs` for each frame. The file a function is in is that of its first instruction, which its symbol names.
    fn are_programs(&self, frames: &[J]) -> Vec<bool> {
        let starts: Vec<u64> = frames.iter().map(|f| address_of(f, "pc").unwrap_or(0).saturating_sub(crate::explain::get_u64(f, "offset").unwrap_or(0))).collect();
        let (files, _) = self.source_lines(&starts);
        frames.iter().zip(files).map(|(f, file)| programs(f, file.as_ref().map(|(file, _)| file.as_str()))).collect()
    }

    /// Whether the line that the debug info gives for the instruction of step `i` is one to go by. It has none of its own for one that makes a constant, and one
    /// that compares or selects has its own only in code that was not optimised.
    pub(super) fn has_line(&self, steps: &[Step], i: usize) -> bool {
        !slice::makes_constant(steps, i) && (!slice::is_comparison(steps[i].word) || self.optimised(steps[i].pc) == Some(false))
    }

    /// Where the step at `k` is. Leaves the cursor there.
    fn place(&mut self, w: &Window, k: u64) -> Result<Place, String> {
        let lined = self.has_line(&w.steps, w.at(k));
        self.place_with(w, k, lined)
    }

    /// Where the step at `k` is, which made a constant or read what is in the code: whatever line the debug info gives for it is not one to go by.
    fn place_in_code(&mut self, w: &Window, k: u64) -> Result<Place, String> { self.place_with(w, k, false) }

    /// `lined`: the instruction's own line is one to go by.
    fn place_with(&mut self, w: &Window, k: u64, lined: bool) -> Result<Place, String> {
        use crate::explain::{frame_loc, get_str};
        self.cmd_goto(w.n, k, &mut std::io::sink())?;
        let bt = self.cmd_bt(Some(w.thread), &mut std::io::sink())?;
        let frames = match bt.into_iter().find(|(k, _)| *k == "frames") { Some((_, J::Arr(f))) => f, _ => Vec::new() };
        let name = |f: Option<&J>| f.and_then(|f| get_str(f, "function")).unwrap_or("an unknown function").to_string();
        let nearest = self.are_programs(&frames).iter().position(|&own| own);
        let frame = nearest.map(|i| &frames[i]);
        Ok(Place {
            k,
            line: frame.filter(|f| (lined || nearest != Some(0)) && frame_loc(f).is_some()).map(line_of),
            function: name(frames.first()),
            own: nearest == Some(0),
            nearest: name(frame.or(frames.first())),
        })
    }

    /// The program's own lines among the steps that computed the value, in the order they ran: those nearest to it, at most `LINES_MAX`, with the line of
    /// `at`, which the text names. The steps beside the value, which made a number it was computed with, are not among them, nor is one that took it out from above
    /// another number as it was, which is a copy.
    fn lines(&self, w: &Window, s: &Settled, computing: &[usize], at: &Place) -> Vec<J> {
        let own = self.own_lines(w, computing);
        let mut found: Vec<(u64, J)> = at.line.iter().map(|l| (at.k, l.clone())).collect();
        let copied = |i: usize| s.trace.taken.iter().filter(|t| t.at == i).any(|t| {
            let first = Bits::of(t.bits).first;
            first > 0 && cuts::came(&w.steps, i, t.reg, t.bits, low(first)) == cuts::How::Apart
        });
        for &i in computing {
            if found.len() >= LINES_MAX { break; }
            if copied(i) { continue; }
            let Some(l) = own.get(&w.steps[i].pc) else { continue };
            if found.iter().any(|(_, have)| have == l) || !(s.through.is_empty() || slice::came_from(&w.steps, i, &s.trace.parts, &s.through)) { continue; }
            found.push((w.k(i), l.clone()));
        }
        found.sort_by_key(|(k, _)| *k);
        found.into_iter().map(|(_, l)| l).collect()
    }

    /// `seed` traced back from just before the step at `end`, over a window made longer, from the start of the landmark at the most, until every register is
    /// accounted for. A window that could not be made as long as the trace wanted says why in `short`.
    fn trace(&mut self, w: &mut Window, end: u64, seed: &[Live]) -> Result<Trace, String> { self.trace_by(w, end, |steps, end| trace_back(steps, end, seed)) }

    fn trace_by(&mut self, w: &mut Window, end: u64, trace: impl Fn(&[Step], usize) -> Trace) -> Result<Trace, String> {
        loop {
            let t = trace(&w.steps, w.at(end));
            if !matches!(t.end, End::Window(_)) || w.k0 == 0 || w.short.is_some() { return Ok(t); }
            if let Err(why) = self.grow_window(w.n, w.thread, &mut w.k0, &mut w.steps) { w.short = Some(why); }
        }
    }

    /// What `reads` found, each `(step, address, length)`, in one pass over the window: a load's bytes are read where the load ran.
    fn read_there(&mut self, w: &Window, reads: &[(u64, u64, u64)]) -> Result<Vec<Vec<u8>>, String> {
        let mut order: Vec<usize> = (0..reads.len()).collect();
        order.sort_by_key(|&i| reads[i].0);
        let mut found = vec![Vec::new(); reads.len()];
        let mut here = None;
        for i in order {
            let (k, addr, len) = reads[i];
            match here {
                None => self.reseek(w.n, k)?,
                Some(at) if at < k => { self.sess_mut().step_insns(k - at)?; self.budget.borrow_mut().charge(k - at); }
                Some(_) => {}
            }
            let (there, stepped) = self.loaded(addr, len as usize)?;
            here = Some(here.map_or(k, |at: u64| at.max(k)) + stepped);
            found[i] = there.ok_or_else(|| bug(format_args!("the {len} bytes at {addr:#x} that a load read are not readable")))?;
        }
        // The session was stepped, and the cursor says where it was sought to.
        if let Some(k) = here { self.reseek(w.n, k)?; }
        Ok(found)
    }

    /// How the address of the load at `load` was made, and the trace of it. In a function of the C library that copies a block, the load's own address is
    /// the source's plus a count of what is copied, which is no index, so the trace is of the source the function was called with.
    fn address(&mut self, w: &mut Window, load: u64, numbers: &Numbers) -> Result<(Trace, Address), String> {
        let step = &w.steps[w.at(load)];
        let name = self.pc_name(w.n, step.pc);
        let (end, seed) = match name.function.as_deref().filter(|f| copies_a_block(f)).zip(name.offset) {
            None => (load, address_seed(step)),
            Some((_, offset)) => {
                let start = step.pc - offset;
                loop {
                    if let Some(i) = (0..=w.at(load)).rev().find(|&i| w.steps[i].pc == start) { break (w.k(i), vec![Live { reg: Reg::X(1), lo: 0, hi: 8 }]); }
                    let more = if w.k0 == 0 { Err(None) } else { self.grow_window(w.n, w.thread, &mut w.k0, &mut w.steps).map_err(Some) };
                    if let Err(why) = more {
                        w.short = why.or(w.short.take());
                        return Ok((trace_back(&w.steps, 0, &[]), Address::Pointer));
                    }
                }
            }
        };
        let t = if numbers.is_empty() { self.trace(w, end, &seed)? } else { self.trace_by(w, end, |steps, at| slice::trace_back_to(steps, at, &seed, numbers.ends(end, at)))? };
        let what = address_of_what(&w.steps, &t);
        Ok((t, what))
    }

    /// Whether the code put a number of its own in the `size` bytes at `addr`, where they were last written before `(n, k)`: a mask, or the 0 of a negation, that a
    /// build without optimisation keeps in the function's frame over a call.
    fn put_by_the_code(&mut self, n: usize, k: u64, addr: u64, size: u64) -> Result<bool, String> {
        let lw = self.written_before(n, k, addr, size)?;
        let (Some((n, k)), Some(thread), Some("store")) = (position_of(&lw), thread_of(&lw), crate::explain::get_str(&lw, "kind")) else { return Ok(false) };
        let (step, word) = self.step_here(thread)?;
        let Some(live) = slice::stored(&Step { word: word.unwrap_or(0), ..step }, addr, size) else { return Ok(false) };
        let (mut k0, mut steps) = self.chase_window(n as usize, k, thread)?;
        loop {
            let t = trace_back(&steps, (k - k0) as usize, &[live]);
            match t.end {
                End::Done => return Ok(slice::by_the_code(&t)),
                End::Window(_) if k0 > 0 => self.grow_window(n as usize, thread, &mut k0, &mut steps)?,
                _ => return Ok(false),
            }
        }
    }

    /// Where the program's own `__TEXT` is: its code, and the constants in it.
    fn in_the_code(&mut self, n: usize) -> std::ops::Range<u64> { retrace_core::EXE_BASE..self.syms_at(n).exe().map_or(0, |t| t.text_end()) }

    /// Whether nothing wrote the `size` bytes at `addr` before the step at `k`, so that they are as the program was loaded. The program's own `__TEXT` is
    /// never written; anything else is searched, in pieces a watchpoint can hold.
    fn unwritten(&mut self, w: &mut Window, k: u64, addr: u64, size: u64) -> Result<bool, String> {
        if let Some(&known) = w.unwritten.get(&(addr, size)) { return Ok(known); }
        let text = self.in_the_code(w.n);
        let mut unwritten = true;
        let mut at = addr;
        while unwritten && at < addr + size && !text.contains(&at) {
            let piece = [8, 4, 2, 1].into_iter().find(|&p| at.is_multiple_of(p) && at + p <= addr + size).unwrap_or(1);
            unwritten = get_of(&self.written_before(w.n, k, at, piece)?, "found") == Some(&J::Bool(false));
            at += piece;
        }
        w.unwritten.insert((addr, size), unwritten);
        Ok(unwritten)
    }

    /// The last write to the `size` bytes at `addr` before `(n, k)`. Leaves the cursor at it.
    pub(super) fn written_before(&mut self, n: usize, k: u64, addr: u64, size: u64) -> Result<J, String> {
        self.cmd_goto(n, k, &mut std::io::sink())?;
        let found = self.cmd_last_write(&Operand::Addr(addr), Some(size), &mut std::io::sink())?;
        Ok(J::Obj(overlay(self.state_fields(), found)))
    }

    /// The last write to the value `f`, which the instruction at `(n, k)` read in `size` bytes at `addr`. Where nothing says that all of them are the value's, the
    /// last write to what lies beside it did not write it: a store that does not cover the bytes looked for is passed over for the last one to fewer of them, as
    /// long as those hold the value.
    pub(super) fn wrote(&mut self, n: usize, k: u64, addr: u64, size: u64, f: &mut Followed) -> Result<J, String> {
        let sizes = f.sizes(size);
        // How much a call wrote is asked of a watch, which holds no three bytes, and none of five to seven.
        let watched = sizes.iter().copied().rfind(|size| size.is_power_of_two());
        let (read, mut refused, mut later) = (size, None, None);
        if let [only] = sizes[..] {
            // All of these bytes are the value.
            return match self.last_to((n, k), addr, f.bytes().first(only as usize))? {
                (mut found, None) => {
                    // Two registers of one store wrote a half each: where the upper is only zeros or the sign, the lower had the number.
                    let mut by_one = f.cut.is_some() || crate::explain::get_str(&found, "kind") != Some("store") || self.stored_by_one(&found, addr, only)?;
                    let mut size = only;
                    for less in [4, 2, 1] {
                        if by_one || less >= only || !f.fits(less) { continue; }
                        by_one = self.stored_by_one(&found, addr, less)?;
                        if by_one { size = less; }
                    }
                    if size < only { found = self.last_to((n, k), addr, f.bytes().first(size as usize))?.0; }
                    f.narrowed(size);
                    self.holds(&found, f.bytes()).map(|()| found)
                }
                (last, Some(part)) => self.in_parts(last, part, addr, f.bytes())?.ok_or_else(|| super::NOT_COVERED.into()),
            };
        }
        for &size in &sizes {
            let held = f.bytes();
            let found = match self.last_to((n, k), addr, held.first(size as usize)) {
                Ok((found, None)) => found,
                Ok((part, Some(_))) => { later = later.or(position_of(&part)); refused.get_or_insert_with(|| super::NOT_COVERED.into()); continue }
                // The budget is the reason there is, whatever a search before this one found.
                Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                Err(why) => { refused.get_or_insert(why); continue }
            };
            let whole = match (crate::explain::get_str(&found, "kind"), watched) {
                (None, _) => true,
                (Some("store"), _) => f.cut.is_some() || self.stored_by_one(&found, addr, size)?,
                // How much a system call wrote is not known here: it wrote the value when the fewest bytes that hold it have the same last write.
                (Some(_), Some(least)) if least < size => match self.written_before(n, k, addr, least) {
                    Ok(l) => position_of(&l) == position_of(&found),
                    Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                    Err(_) => false,
                },
                _ => true,
            };
            if whole { f.narrowed(size); return self.holds(&found, f.bytes()).map(|()| super::of_the_low(found, later, size, read)); }
            later = later.or(position_of(&found));
            refused = Some(super::NOT_COVERED.into());
        }
        Err(refused.unwrap_or_else(|| bug("no size to look for a write by")))
    }

    /// Whether one register of the store `lw` wrote all of the `size` bytes at `addr`: a pair can have written half of them with each. One that `decode` does
    /// not know is taken to have.
    fn stored_by_one(&mut self, lw: &J, addr: u64, size: u64) -> Result<bool, String> {
        let (Some((n, k)), Some(thread)) = (position_of(lw), thread_of(lw)) else { return Ok(true) };
        self.cmd_goto(n as usize, k, &mut std::io::sink())?;
        let (step, word) = self.step_here(thread)?;
        let step = Step { word: word.unwrap_or(0), ..step };
        Ok(!matches!(decode(step.word), Insn::Store { .. }) || slice::stored(&step, addr, size).is_some())
    }

    /// Where the number `n` was held, whose digit at `place` the store at `end` wrote from `live`, and the step that made the character. A character that the
    /// store had from a table is not among them: the copies end at the table, which `held_entry` is asked about.
    fn held_character(&mut self, w: &mut Window, end: u64, live: Live, n: &Num, place: u32) -> Result<Option<(HeldIn, u64)>, String> {
        let t = self.trace(w, end, &[live])?;
        Ok(slice::held(&w.steps, &t, n, place, Of::Character).map(|held| (held, w.k(slice::maker(&w.steps, &t).unwrap_or(t.from)))))
    }

    /// Where the number `n` was held, whose digit at `place` the load at `load` read at `addr`, when that is an entry of a table of digits in the code. The
    /// table's own bytes say what it is a table of, and `held` whether the code has its address.
    fn held_entry(&mut self, w: &mut Window, load: u64, addr: u64, n: &Num, place: u32) -> Result<Option<HeldIn>, String> {
        let seed = address_seed(&w.steps[w.at(load)]);
        let t = self.trace(w, load, &seed)?;
        self.reseek(w.n, load)?;
        let sess = self.sess();
        let of = slice::table_of(&mut |va, len| sess.read_mem(va, len), addr, n, place);
        Ok(of.and_then(|of| slice::held(&w.steps, &t, n, place, of)))
    }

    /// For each input that is less than its load read: the word it was in, as a general register had it, by its address, its size and whether it is a float. A
    /// block that is copied by a SIMD&FP register is not a word: that is what a general register had of it, where one did.
    fn words_of(w: &Window, trace: &Trace) -> Vec<(Input, (u64, u64, bool))> {
        let of = |part: &Part| if part.size <= 8 { Some((part.addr, part.size)) } else { slice::word_of(&w.steps, trace, part) };
        trace.cut.iter().filter_map(|part| of(part).map(|(addr, size)| (part.input, (addr, size, part.float)))).collect()
    }

    /// Trace `live` back from just before the step at `end`, and settle each input: read what its load read; take memory that nothing wrote at an address
    /// from the code for the constant it is; and keep apart from an entry of a table what
    /// chose it, which is none of the numbers that a number was made of. For text the index stands in the entry's place: a digit is made of its number.
    fn settle(&mut self, w: &mut Window, end: u64, live: Live, f: &Followed) -> Result<Settled, String> {
        // The loads, by their step in the landmark and their register, that read a number of the code's own, and those that were asked about.
        let (mut by_code, mut asked) = (HashSet::<(u64, u8)>::new(), HashSet::<(u64, u8)>::new());
        // Of what a character of a text was made is the character's own affair.
        let mut numbers = (!f.is_text()).then(Numbers::default);
        'longer: loop {
            let mut trace = match f.cut {
                _ if numbers.as_ref().is_some_and(|numbers| !numbers.is_empty()) => {
                    let (numbers, seed) = (numbers.get_or_insert_default(), [live]);
                    let by_code = |at: usize| by_code.iter().filter_map(|&(k, reg): &(u64, u8)| (at as u64).checked_sub(end - k).map(|i| (i as usize, reg))).collect();
                    let t = self.trace_by(w, end, |steps, at| slice::trace_to(steps, at, live.reg, f.bits_in(live), by_code(at), numbers.ends(end, at)))?;
                    if f.cut.is_none() { Trace { seed: seed.to_vec(), ..t } } else { t }
                }
                None if by_code.is_empty() => self.trace(w, end, &[live])?,
                _ if by_code.is_empty() => self.trace_by(w, end, |steps, end| trace_some(steps, end, live.reg, f.bits_in(live)))?,
                _ => self.trace_by(w, end, |steps, at| trace_by_code(steps, at, live.reg, f.bits_in(live), by_code.iter().filter_map(|&(k, reg)| (at as u64).checked_sub(end - k).map(|i| (i as usize, reg))).collect()))?,
            };
            if trace.end == End::Done && trace.masks.len() < trace.inputs.len() {
                let mut found = false;
                for m in &trace.masks {
                    let load = (w.k(m.at), m.reg);
                    if asked.insert(load) && self.put_by_the_code(w.n, load.0, m.addr, m.size)? { found = by_code.insert(load); }
                }
                if found { continue; }
            }
            if let Some(numbers) = numbers.as_mut().filter(|_| trace.end == End::Done) {
                if numbers.is_empty() && numbers.itself.is_none() { self.is_a_number(w, end, live, f, numbers)?; }
                if numbers.itself.is_none() && (self.more_numbers(w, &trace, numbers)? || self.more_arrays(w, &trace, f, numbers)?) { continue; }
            }
            let mut s = Settled { hidden: false, numbers: vec![], itself: numbers.as_ref().and_then(|numbers| numbers.itself.clone()), wider: vec![], inputs: vec![], there: vec![], constants: vec![], words: vec![], through: vec![], table: None, chosen: vec![], loaded: vec![], bases: HashMap::new(), blocks: HashSet::new(), turned: vec![], trace: trace.clone() };
            if trace.end != End::Done { return Ok(s); }
            let mut words = Self::words_of(w, &trace);
            let k0 = w.k0;
            let alone = trace.inputs.len() == 1;
            let mut todo = trace.inputs.clone();
            let mut seen: Vec<Input> = todo.clone();
            // The numbers of a text that the traces ended at.
            let mut given: Vec<Number> = numbers.as_ref().map(|numbers| numbers.of(w, &mut trace)).unwrap_or_default();
            // A field that has bits of a number as they were is a part of it, whatever a mask cleared beside the field.
            let is_field = |n: &Number| f.cut.as_ref().is_some_and(|(_, bits)| bits.first > 0) && made::le(&n.input.value(n.word.clone())) == Some(f.word());
            for n in given.iter_mut().filter(|n| !is_field(n)) { n.widen(&w.steps, &trace, false); }
            let (mut memory, mut literals, mut entries) = (Vec::new(), Vec::new(), Vec::new());
            // Of a number: the entries of tables with what their addresses were made of, and those that a comparison chose.
            let (mut chosen, mut by_comparison) = (Vec::<Entry>::new(), Vec::<Trace>::new());
            while let Some(input) = todo.pop() {
                let load = w.k(input.at);
                let (mut address, what) = self.address(w, load, numbers.as_ref().unwrap_or(&Numbers::default()))?;
                // The indices of `trace` are those of the window it was made over.
                if w.k0 != k0 { continue 'longer; }
                if let Some(numbers) = numbers.as_mut().filter(|numbers| (what == Address::Table || numbers.arrays.contains_key(&load)) && numbers.itself.is_none()) {
                    if self.more_numbers(w, &address, numbers)? || self.more_arrays(w, &address, f, numbers)? || w.k0 != k0 { continue 'longer; }
                }
                let array = numbers.as_ref().and_then(|numbers| numbers.arrays.get(&load)).cloned();
                if let Some((array, pointer)) = &array {
                    // Where the array is chose none of its entries.
                    address.inputs.retain(|i| Some(i.addr) != *pointer);
                    if matches!(array, Array::Value { .. }) { memory.push(input); }
                    // How it was filled says what it is, and not what its address was made of.
                } else if what == Address::Pointer || !self.unwritten(w, load, input.addr, input.size)? { memory.push(input); continue; }
                if array.is_none() && what == Address::Literal && input.size <= 8 { s.bases.insert(input.at, address.bases); literals.push(input); continue; }
                if array.is_none() && what == Address::Literal { memory.push(input); continue; }
                if array.is_none() && alone && (f.is_text() || trace.inputs.contains(&input)) {
                    let bytes = input.value(self.read_there(w, &[(load, input.addr, input.size)])?.remove(0));
                    // The value is the entry, by its bits: the table is the answer, and its index is not followed.
                    if matches!(made::judge(&trace, &[(Input { float: false, ..input }, bytes)], &[], &f.value(), None), Made::Same(_)) {
                        s.table = Some(input.at);
                        s.bases.insert(input.at, address.bases);
                        return Ok(s);
                    }
                }
                // An index is none of the numbers that a number was made of.
                if !f.is_text() {
                    s.bases.insert(input.at, address.bases.clone());
                    for i in &address.inputs { if !seen.contains(i) { seen.push(*i); todo.push(*i); } }
                    words.extend(Self::words_of(w, &address));
                    let mut index = numbers.as_ref().map(|numbers| numbers.of(w, &mut address)).unwrap_or_default();
                    let told = is_chosen_by(w, &self.in_the_code(w.n), input.at, &address, &address.inputs, &index, numbers.as_ref());
                    for n in &mut index { n.widen(&w.steps, &address, true); }
                    // In the order in which they were read.
                    index.sort_by_key(|n| n.digits[0].1);
                    chosen.push(Entry { input, told, array: array.map(|(array, _)| array), of: address.inputs.iter().copied().chain(index.iter().filter(|n| !n.optimised).map(|n| n.input)).collect() });
                    for n in index { if !given.iter().any(|g| g.input == n.input) { given.push(n); } }
                    if !address.compared.is_empty() { by_comparison.push(address); }
                    continue;
                }
                words.extend(Self::words_of(w, &address));
                entries.push((input, address.inputs.clone()));
                for (i, bits) in address.parts { *trace.parts.entry(i).or_insert(0) |= bits; }
                for i in address.inputs { if !seen.contains(&i) { seen.push(i); todo.push(i); } }
                for (all, more) in [(&mut trace.trail, address.trail), (&mut trace.bases, address.bases), (&mut trace.others, address.others), (&mut trace.compared, address.compared), (&mut trace.zeros, address.zeros)] {
                    for i in more { if !all.contains(&i) { all.push(i); } }
                    all.sort_unstable_by(|a, b| b.cmp(a));
                }
            }
            // A character that went into the value some other way too is no digit of a number that did.
            if let Some(numbers) = numbers.as_mut() { if numbers.leave_out(&given, &seen) { continue; } }
            let is_given = |i: &Input| given.iter().any(|n| n.input == *i);
            // The tables that an index came through, and what chose from those.
            loop {
                let more = |e: &Entry| e.of.iter().find_map(|i| chosen.iter().find(|t| t.input == *i && !memory.contains(i))).map(|t| (t.input, t.of.clone(), t.told));
                let Some((e, (table, of, told))) = chosen.iter().enumerate().find_map(|(n, e)| more(e).map(|t| (n, t))) else { break };
                chosen[e].told &= told;
                let e = &mut chosen[e].of;
                e.retain(|i| *i != table);
                for i in of { if i != table && !e.contains(&i) { e.push(i); } }
            }
            // What the value itself was made of. An index is not, but for one that was used as a number too.
            let (indices, mut texts): (Vec<Input>, Vec<Input>) = (memory.clone(), literals.clone());
            memory.retain(|i| f.is_text() || trace.inputs.contains(i));
            literals.retain(|i| f.is_text() || trace.inputs.contains(i));
            texts.retain(|i| !literals.contains(i));
            chosen.retain(|e| trace.inputs.contains(&e.input));
            for e in &mut chosen { e.of.retain(|i| indices.contains(i) || is_given(i)); }
            let (by_memory, by_code): (Vec<Entry>, Vec<Entry>) = chosen.into_iter().partition(|e| !e.of.is_empty() || e.input.size > 8 || e.array.is_some());
            for e in &by_memory { if !memory.contains(&e.input) { memory.push(e.input); } }
            literals.extend(by_code.iter().map(|e| e.input));
            // Nothing in memory chose those, and the answer of a comparison can have.
            for address in by_comparison.iter().filter(|_| !by_code.is_empty()) {
                for (all, more) in [(&mut trace.others, &address.others), (&mut trace.compared, &address.compared)] {
                    for &i in more { if !all.contains(&i) { all.push(i); } }
                    all.sort_unstable_by(|a, b| b.cmp(a));
                }
            }
            memory.sort_by_key(|i| (i.at, i.addr, i.cut));
            // Numbers have words, and a character has none to speak of.
            words.retain(|(i, _)| !f.is_text() && (memory.contains(i) || literals.contains(i) || by_memory.iter().any(|e| e.of.contains(i))));
            let reads: Vec<(u64, u64, u64)> = memory.iter().chain(&literals).map(|i| (w.k(i.at), i.addr, i.size)).chain(words.iter().map(|(i, (addr, size, _))| (w.k(i.at), *addr, *size))).collect();
            let mut bytes = self.read_there(w, &reads)?;
            if !f.is_text() {
                let mut asked: Vec<Input> = by_memory.iter().flat_map(|e| &e.of).chain(&texts).copied().filter(|i| !is_given(i)).collect();
                asked.sort_by_key(|i| (i.at, i.addr, i.cut));
                asked.dedup();
                let there = self.read_there(w, &asked.iter().map(|i| (w.k(i.at), i.addr, i.size)).collect::<Vec<_>>())?;
                let read: Vec<(Input, Vec<u8>)> = asked.into_iter().zip(there).collect();
                let index = |e: &Entry| read.iter().cloned().chain(given.iter().map(|n| (n.input, n.word.clone()))).filter(|(i, _)| e.of.contains(i)).collect();
                s.chosen = by_memory.iter().map(|e| Chosen { input: e.input, of: index(e), untold: !e.told && !e.of.is_empty(), array: e.array.clone() }).collect();
                s.loaded = literals.iter().zip(&bytes[memory.len()..]).map(|(i, bytes)| (*i, i.value(bytes.clone()))).chain(read.into_iter().filter(|(i, _)| texts.contains(i)).map(|(i, there)| (i, i.value(there)))).collect();
            }
            for ((i, (addr, size, float)), word) in words.iter().zip(bytes.split_off(memory.len() + literals.len())) {
                // Of a text the byte that some bits are of is all there is to say, and no word of eight characters.
                let (addr, size, float, word) = if !literals.contains(i) && *size > i.size && is_carried_text(&w.steps, &trace, i.at, &word) {
                    let from = (i.addr - addr) as usize;
                    if i.cut.is_none() { continue; }
                    (&i.addr, &i.size, &false, word[from..from + i.size as usize].to_vec())
                } else { (addr, size, float, word) };
                if literals.contains(i) && in_a_block(&w.steps[i.at], *addr, *size) { s.blocks.insert(i.at); }
                let first = i.cut.map_or(0, |c| c.first);
                let bits = Bits { first: 8 * (i.addr - addr) as u32 + first, width: i.width() };
                // Of what only chose an entry the word is said there.
                if !memory.contains(i) && !literals.contains(i) { s.wider.extend(Word::new(&word, bits, None, *float).map(|of| (*i, of, *addr, word))); continue; }
                let source = if literals.contains(i) { Source::Constant { at: i.at, first: 8 * addr + u64::from(bits.first) } } else { Source::Memory(*i) };
                s.words.extend(Word::new(&word, bits, f.signed_as(word.len()), *float).map(|word| (source, word)));
                if let (Source::Constant { .. }, Some(value)) = (source, made::le(&word)) { s.constants.push(Constant { at: i.at, value: bits.from(value), size: bits.bytes(), float: false, place: 8 * addr, of: Some(OfWord { value, size: word.len() as u64, bits }) }); }
            }
            let is_the_codes = |i: &Input| given.iter().any(|n| n.code && n.input == *i);
            let of_the_code = given.iter().all(|n| n.code) && memory.iter().all(|i| by_memory.iter().any(|e| e.input == *i && e.of.iter().all(is_the_codes)));
            let factors = if f.is_text() || !of_the_code { vec![] } else { whole::factors(&w.steps, &trace) };
            for c in slice::constants(&w.steps, &trace).into_iter().chain(factors) {
                // What an instruction put above a part that is the part's own sign (`mov w8, #-56` for 200) is how the compiler has it, and no number of the program's.
                if let Some(of) = c.of.filter(|of| !f.is_text() && !slice::is_shortened(&w.steps, c.at, of)) {
                    let word = Word::new(&of.value.to_le_bytes()[..of.size as usize], of.bits, f.signed_as(of.size as usize), false);
                    s.words.extend(word.map(|word| (Source::Constant { at: c.at, first: of.bits.first.into() }, word)));
                }
                s.constants.push(c);
            }
            for (i, b) in literals.iter().zip(bytes.split_off(memory.len())) {
                // One that is a part of what its load read is among them already.
                if words.iter().any(|(of, _)| of == i) { continue; }
                if in_a_block(&w.steps[i.at], i.addr, i.size) { s.blocks.insert(i.at); }
                let b = i.value(b);
                s.constants.push(Constant { at: i.at, value: made::le(&b).unwrap_or(0), size: b.len() as u64, float: i.float, place: 8 * i.addr, of: None });
            }
            if let (true, Some(at)) = (s.constants.is_empty(), slice::literal(&w.steps, &trace)) {
                s.constants.push(Constant { at, value: f.word(), size: f.bytes.len() as u64, float: f.what == What::Float, place: 0, of: None });
            }
            // Some bits of a number that was calculated with are not what the program had: 13 in `(13 + 7) & !7`, of which the lowest three made the carry. Several parts of it
            // are one number.
            let mut of_word: Vec<usize> = Vec::new();
            for take in trace.passed.iter().filter(|_| !f.is_text()) {
                let Some(word) = cuts::goes_back(&w.steps, take.at, take.reg).filter(|word| !of_word.contains(&word.at)) else { continue };
                if !self.are_numbers(w, &[word], take.bits.count_ones())? { of_word.push(word.at); }
            }
            let mut had: HashSet<(usize, u64)> = s.constants.iter().filter(|c| c.of.is_none()).map(|c| (c.at, c.value)).collect();
            // No store says of a constant whether it is one number. Optimised code calculates with all of a struct that it has as one.
            s.constants.retain_mut(|c| {
                let Some(of) = c.of.filter(|of| !f.is_text() && !of_word.contains(&c.at) && self.optimised(w.steps[c.at].pc) == Some(false) && !slice::is_shortened(&w.steps, c.at, of) && c.place == 0 && slice::calculated_with(&w.steps, &trace, c.at, (of.value, of.size))) else { return true };
                s.words.retain(|(source, _)| *source != Source::Constant { at: c.at, first: of.bits.first.into() });
                *c = Constant { value: of.value, size: of.size, of: None, ..*c };
                had.insert((c.at, c.value))
            });
            s.constants.sort_by_key(|c| (c.at, c.of.map(|of| of.bits.first)));
            // An entry whose index came from memory is on the way of that memory to the value.
            s.through = memory.clone();
            loop {
                let more: Vec<Input> = entries.iter().filter(|(e, from)| !s.through.contains(e) && from.iter().any(|i| s.through.contains(i))).map(|(e, _)| *e).collect();
                if more.is_empty() { break; }
                s.through.extend(more);
            }
            s.inputs = memory.iter().zip(&bytes).map(|(i, there)| (*i, i.value(there.clone()))).collect();
            s.there = bytes;
            s.trace = trace;
            // The same of memory, where all of it was written as one number: some bits of it that were calculated with whole, or all of its bits in several pieces, as it is when
            // it was turned.
            for input in s.inputs.iter().map(|(i, _)| *i).collect::<Vec<_>>() {
                // Another piece can have taken this one in.
                if s.inputs.iter().all(|(i, _)| *i != input) { continue; }
                let Some(cut) = input.cut.filter(|_| !f.is_text() && !of_word.contains(&input.at) && s.trace.joined.iter().all(|j| !j.of.contains(&input))) else { continue };
                let word_of = |input: &Input| words.iter().find(|(i, _)| i == input).map_or((input.addr, input.size), |(_, (addr, size, _))| (*addr, *size));
                let (addr, size) = word_of(&input);
                let place = |i: &Input, cut: Bits| cut.mask() << (8 * (i.addr - addr));
                let pieces: Vec<Input> = s.inputs.iter().map(|(i, _)| *i).filter(|i| i.at == input.at && word_of(i) == (addr, size)).collect();
                let (own, some) = (place(&input, cut), pieces.iter().filter_map(|i| Some(place(i, i.cut?))).collect::<Vec<_>>());
                let all: Vec<u64> = pieces.iter().map(|i| place(i, i.cut.unwrap_or(Bits { first: 0, width: 8 * i.size as u32 }))).collect();
                // Whole bytes can be members of a struct that lie side by side.
                let fewest = fewest(own, &some, &all, size).filter(|_| pieces.len() > 1 && !cut.is_bytes()).map(|(from, n)| (addr + from, n));
                // Fewer bytes than were read are no number where what was read was written as one.
                if fewest.is_some_and(|(_, n)| n < size) && self.written_as((w.n, w.k(input.at)), (addr, size), own, 64)? == cuts::How::One { continue; }
                let (all_of_it, (addr, size)) = (fewest.is_some(), fewest.unwrap_or((addr, size)));
                let place = |i: &Input, cut: Bits| cut.mask() << (8 * (i.addr - addr));
                let pieces: Vec<Input> = pieces.into_iter().filter(|i| (addr..addr + size).contains(&i.addr)).collect();
                let there = self.read_there(w, &[(w.k(input.at), addr, size)])?.remove(0);
                let Some(number) = made::le(&there) else { continue };
                let all = Input { addr, size, cut: None, ..input };
                let is_whole = all_of_it || slice::calculated_with(&w.steps, &s.trace, input.at, (number, size));
                // Or as many of its bits as it was cut to before that: 200 of 456 in `456 as u8 * 2`.
                let whole = Bits { first: 0, width: 8 * size as u32 };
                let own = Bits::of(place(&input, cut));
                let part = || slice::had_of(&w.steps, &s.trace, &all, (number, size), own, false).filter(|had| had.bits != own);
                let Some(slice::HadOf { bits: had, uncut }) = is_whole.then_some(slice::HadOf { bits: whole, uncut: true }).or_else(part) else { continue };
                // What was only turned is one number to the code that turned it, but not where its bits were put there as members of a bitfield. Code that wasn't optimised turns it by
                // two shifts, and what the line then makes of that is another matter.
                let turned = all_of_it && (!s.trace.trail.iter().any(|&i| slice::calculates(w.steps[i].word)) || slice::is_turned(&w.steps, &s.trace, &pieces, (number, size)));
                // Of several that fill it each can be the one that was put there apart from the others: of the three that `a | b << 4 | c << 12` puts together one can have been longer.
                let mut hows = Vec::new();
                for own in std::iter::once(place(&input, cut)).chain(pieces.iter().filter(|piece| all_of_it && **piece != input).filter_map(|piece| Some(place(piece, piece.cut?)))) {
                    hows.push(self.written_as((w.n, w.k(input.at)), (addr, size), own, 64)?);
                    if hows.contains(&cuts::How::Apart) { break; }
                }
                if hows.contains(&cuts::How::Apart) { continue; }
                match hows[0] { _ if turned => {} cuts::How::One => {} _ if all_of_it || cut.is_bytes() => continue, _ => {} }
                // Without the types nothing tells a number that lost bits in a shift or after a sum from a C bitfield and its neighbours. The part is true of both, and says the word too.
                // Nor where the load read more than the step had of it: whole bytes are only a copy of some, and say nothing of what they were copied from.
                let copied = !uncut && had.is_bytes() && matches!(had.width, 8 | 16 | 32);
                // Optimised code shifts a member down with all that lies above it: 300 with a 1234 above it, of `s->id * n & 0xfff`. Bits that reach that end themselves have none above them.
                let from_above = own.first + own.width < had.first + had.width && had.ends_with_a_register(whole.width) && self.optimised(w.steps[input.at].pc) != Some(false);
                let asked = if copied { (addr + u64::from(had.first / 8), u64::from(had.width / 8)) } else { (addr, size) };
                if (uncut || copied || from_above) && !turned && !self.was_one_number((w.n, w.k(input.at)), asked, low(8 * asked.1 as u32))? { continue; }
                let (first, last) = (had.first / 8, (had.first + had.width).div_ceil(8));
                let cut = Some(Bits { first: had.first % 8, width: had.width }).filter(|cut| !cut.is_bytes());
                let all = Input { addr: addr + u64::from(first), size: u64::from(last - first), cut, ..input };
                if s.inputs.iter().any(|(i, _)| *i == all) { s.leave_out(&input); } else { s.take_as(&input, all, there[first as usize..last as usize].to_vec()); }
                if had != whole { s.words.extend(Word::new(&there, had, f.signed_as(there.len()), false).map(|word| (Source::Memory(all), word))); }
                for piece in pieces.iter().filter(|&piece| all_of_it && *piece != input) { s.leave_out(piece); }
            }
            // Several members of a struct that one load read are numbers of their own, and all that it read is none, if the program did not write it as one.
            let mut read: Vec<(usize, u64, u64)> = words.iter().filter(|(i, (_, _, float))| memory.contains(i) && !float).map(|(i, (addr, size, _))| (i.at, *addr, *size)).collect();
            read.sort_unstable();
            read.dedup();
            for (at, addr, size) in read.into_iter().filter(|_| !f.is_text()) {
                let of: Vec<Input> = s.inputs.iter().map(|(i, _)| *i).filter(|i| i.at == at && (addr..addr + size).contains(&i.addr)).collect();
                let whole = |i: &&Input| i.cut.is_none() && i.size < size && i.size.is_power_of_two() && (i.addr - addr).is_multiple_of(i.size);
                let Some(one) = of.iter().find(whole).filter(|_| of.iter().filter(whole).count() > 1) else { continue };
                if self.written_as((w.n, w.k(at)), (addr, size), low(8 * one.size as u32) << (8 * (one.addr - addr)), 64)? == cuts::How::One { continue; }
                s.words.retain(|(source, _)| !matches!(source, Source::Memory(i) if of.iter().filter(whole).any(|of| of == i)));
                // One of which fewer bits were asked for is all of its bytes where the others are 0 and no other's: the seven bits of a 21 that go on below two members.
                for input in of.iter().filter(|i| i.cut.is_some()) {
                    let Some(bytes) = [1u64, 2, 4].into_iter().find(|n| input.addr / n * n + n >= input.addr + input.size).filter(|n| *n < size) else { continue };
                    let all = Input { addr: input.addr / bytes * bytes, size: bytes, cut: None, ..*input };
                    if of.iter().any(|i| i != input && i.meets(&all)) { continue; }
                    let there = self.read_there(w, &[(w.k(at), all.addr, all.size)])?.remove(0);
                    if s.inputs.iter().any(|(i, value)| i == input && made::le(value) == made::le(&there)) { s.take_as(input, all, there); }
                }
            }
            // Some bits of a number that went in whole as well are no other number.
            let of_it = |(all, number): &(Input, Vec<u8>), (input, value): &(Input, Vec<u8>)| {
                let (bits, own) = (slice::bits_of(all), slice::bits_of(input));
                let same = || made::le(number).zip(made::le(value)).is_some_and(|(number, v)| number.checked_shr((own.start - bits.start) as u32).unwrap_or(0) & low(input.width()) == v);
                all.cut.is_none() && input.cut.is_some() && !input.float && !all.float && bits.start <= own.start && own.end <= bits.end && same()
            };
            let again: Vec<Input> = s.inputs.iter().filter(|input| !f.is_text() && s.trace.joined.iter().all(|j| !j.of.contains(&input.0)) && s.inputs.iter().any(|all| of_it(all, input))).map(|(i, _)| *i).collect();
            for input in &again { s.leave_out(input); }
            // A mask that cleared the lowest bits of a number calculated with all of it.
            for n in 0..s.inputs.len() {
                let (input, there) = (s.inputs[n].0, s.there[n].clone());
                let Some(cut) = input.cut.filter(|cut| cut.first > 0 && u64::from(cut.first + cut.width) == 8 * input.size && s.trace.joined.iter().all(|j| !j.of.contains(&input))) else { continue };
                if !made::le(&there).is_some_and(|number| slice::cleared_below(&w.steps, &s.trace, input.at, (number, input.size), cut.first)) { continue; }
                if !self.was_one_number((w.n, w.k(input.at)), (input.addr, input.size), cut.mask())? { continue; }
                let all = Input { cut: None, ..input };
                s.take_as(&input, all, there);
                // It can have been a part of a word itself.
                if let Some((_, (addr, size, float))) = words.iter().find(|(i, (_, size, _))| *i == input && *size > input.size) {
                    let word = self.read_there(w, &[(w.k(input.at), *addr, *size)])?.remove(0);
                    let bits = Bits { first: 8 * (input.addr - addr) as u32, width: 8 * input.size as u32 };
                    s.words.extend(Word::new(&word, bits, f.signed_as(word.len()), *float).map(|word| (Source::Memory(all), word)));
                }
            }
            // The numbers of a text are inputs like the others, and in their order.
            let of_value: Vec<&Number> = given.iter().filter(|n| s.trace.numbers.iter().any(|t| t.at == n.input.at)).collect();
            // One that the value is, or that the value is a part of, was not calculated with.
            let is_value = |n: &Number| s.inputs.is_empty() && of_value.len() == 1 && made::le(&n.input.value(n.word.clone())) == Some(f.word());
            s.hidden = of_value.iter().any(|n| n.optimised && !is_value(n));
            // In a sum the first of them is there once more when it was added to 0, after the others were read.
            let read_at = |i: &Input| (given.iter().find(|n| n.input == *i).map_or(i.at, |n| w.at(n.digits[0].1)), i.addr);
            for n in of_value.into_iter().filter(|n| !s.hidden || !n.code) {
                let at = s.inputs.iter().position(|(i, _)| read_at(i) > read_at(&n.input)).unwrap_or(s.inputs.len());
                s.inputs.insert(at, (n.input, n.input.value(n.word.clone())));
                s.there.insert(at, n.word.clone());
                s.through.push(n.input);
                s.words.extend(n.part().map(|word| (Source::Memory(n.input), word)));
            }
            s.numbers = given;
            if let (Reg::X(reg), 0, What::Number) = (live.reg, live.lo, &f.what) {
                let bits = f.cut.as_ref().map_or(low(f.width()), |(_, bits)| low(bits.width) << bits.first);
                let of = slice::turned(&w.steps, w.at(end), reg, bits).unwrap_or_default();
                let bytes = self.read_there(w, &of.iter().map(|i| (w.k(i.at), i.addr, 1)).collect::<Vec<_>>())?;
                s.turned = of.into_iter().zip(bytes).map(|(i, bytes)| Given { source: Source::Memory(i), shown: made::show(&bytes, Some(false), false, false), bytes, expected: false }).collect();
            }
            // A word that was turned round is no number of its own, and what computed with it had the number.
            s.trace.joined.retain(|j| !slice::turns_round(w.steps[j.at].word));
            s.trace.joined.extend(slice::turned_operands(&w.steps, &s.trace));
            return Ok(s);
        }
    }
}

/// The step that made the value which `trace` is of: its `maker`, else the last step that computed, which every other one leads to. `None` where none did, as for
/// a value that was only read.
fn made_by(steps: &[Step], trace: &slice::Trace, computing: &[usize]) -> Option<usize> { slice::maker(steps, trace).or(computing.first().copied()) }

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of `function` whose instruction the debug info gives `file` for.
    fn frame(function: &str, file: Option<&str>, library: Option<&str>) -> J {
        let mut v = vec![("function", J::Str(function.into())), ("file", file.map_or(J::Null, |f| J::Str(f.into())))];
        if let Some(l) = library { v.push(("library", J::Str(l.into()))); }
        J::Obj(v)
    }

    /// The bytes of a number that was used in pieces are the fewest that they fill, and none of them goes on beyond those.
    #[test]
    fn a_number_that_was_used_in_pieces_is_all_of_its_bytes() {
        let of = |pieces: &[u64], size| fewest(pieces[0], pieces, pieces, size);
        // The first of two numbers of 4 bytes, turned left by 5, and the second one too, turned by 3.
        assert_eq!(of(&[0xf800_0000, 0x07ff_ffff], 8), Some((0, 4)));
        assert_eq!(of(&[0xe000_0000 << 32, 0x1fff_ffff << 32, 0xf800_0000, 0x07ff_ffff], 8), Some((4, 4)));
        // Turned left by 17, and by 33 in 8 bytes: the first piece is in 2 bytes, or in 4, that the two fill.
        assert_eq!([of(&[0x7fff, 0xffff_8000], 4), of(&[0x7fff_ffff, !0 << 31], 8)], [Some((0, 4)), Some((0, 8))]);
        // One that is not all of a number, and one of which another piece has more than its bytes.
        assert_eq!([of(&[0x7fff], 4), fewest(0x0f, &[0x0f, 0xf0], &[0x0f, 0xf0, 0xffff], 4)], [None, None]);
    }

    /// A number that was only read, moved or cut has no step that made it, and nothing it could be computed at: without one, `computed from` is not said. The place
    /// where a trace begins stood in for it.
    #[test]
    fn a_number_that_no_step_computed_was_made_by_none() {
        // ldr w8, [x1]; <word>; str w8, [x2]
        for (word, made, asm) in [
            (0x1100_0508u32, Some(1), "add w8, w8, #1"), (0x1b08_7d08, Some(1), "mul w8, w8, w8"), (0x2a08_03e8, None, "mov w8, w8"), (0x1200_1d08, None, "and w8, w8, #0xff"), (0xd503_201f, None, "nop"),
        ] {
            let steps: Vec<Step> = [0xb940_0028, word, 0xb900_0048].iter().enumerate().map(|(i, &word)| {
                let mut x = [0; 32];
                (x[1], x[2], x[8]) = (0x9000, 0x7000, if i > 0 { 5 } else { 0 });
                Step { pc: 0x4000 + 4 * i as u64, word, x, nzcv: 0 }
            }).collect();
            let trace = trace_back(&steps, 2, &[Live { reg: Reg::X(8), lo: 0, hi: 1 }]);
            assert_eq!(made_by(&steps, &trace, &slice::arithmetic(&steps, &trace)), made, "{asm}");
        }
    }

    /// A function is the program's by its symbol: the file its first instruction is in, or its name. The file of the instruction asked about is never used.
    #[test]
    fn a_function_is_the_programs_by_its_symbol_and_not_by_the_line_of_an_instruction() {
        let (own, std) = ("/w/src/main.rs", "/rustc/59807616/library/core/src/num/mod.rs");
        for of_the_instruction in [None, Some(own), Some(std)] {
            let is = |function: &str, source: Option<&str>| programs(&frame(function, of_the_instruction, None), source);
            assert!(is("app::choose", Some(own)) && is("app::choose", None) && is("main", Some("/w/a.c")));
            assert!(!is("app::choose", Some(std)), "a library's generic function, by where it is written");
            assert!(!is("hyper::io::write", Some("/Users/u/.cargo/registry/src/hyper-1/io.rs")) && !is("dep::f", Some("/Users/u/.cargo/git/checkouts/dep/f.rs")));
            let sdk = "/Applications/Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX27.0.sdk/usr/include/libkern/arm/_OSByteOrder.h";
            assert!(!is("_OSSwapInt16", Some(sdk)) && !is("_mm_f", Some("/Library/Developer/CommandLineTools/usr/lib/clang/21/include/f.h")) && is("swap", Some("/w/usr/swap.h")));
            assert!(!is("<u16>::from_str_radix", None) && !is("<[u8]>::to_vec", None) && !is("core::fmt::write", None), "by its name, where its file is not known");
            assert!(is("<app::Reply as core::fmt::Display>::fmt", Some(own)) && is("<app::Reply>::new", None));
            assert!(!programs(&frame("write", of_the_instruction, Some("libsystem_kernel.dylib")), Some(own)), "another image");
        }
        assert!(!programs(&J::Obj(vec![("function", J::Null)]), Some(own)), "no symbol");
    }

    /// The letter of a capital was read from the program's data, by a load, and the mask beside it was not.
    #[test]
    fn of_the_constants_of_a_byte_of_text_the_bytes_that_were_read_are_what_it_was_made_of() {
        let constant = |at, value, size| Constant { at, value, size, float: false, place: 0, of: None };
        let (mask, letter, tens) = (constant(1, 32, 4), constant(2, 0x6f, 1), constant(3, 10_000_000, 8));
        let bases = HashMap::from([(2, vec![0]), (3, vec![0])]);
        let (text, number) = (Followed::byte(b'O', None), Followed::number(vec![79, 0, 0, 0], None, false));
        assert_eq!(bytes_read(&text, &[mask, letter, tens], &bases), [letter], "a power of ten is no byte of a text");
        assert!(bytes_read(&text, &[mask, letter], &HashMap::new()).is_empty(), "an instruction made it");
        assert!(bytes_read(&number, &[mask, letter], &bases).is_empty());
    }

    /// A byte of text with nothing but constants behind it, none the byte itself, was put together by the branches that ran.
    #[test]
    fn a_byte_of_text_made_of_constants_alone_was_decided_by_branches() {
        let of = |source: Source, bytes: &[u8]| Given { source, bytes: bytes.to_vec(), shown: String::new(), expected: false };
        let constant = |v: u32| of(Source::Constant { at: 0, first: 0 }, &v.to_le_bytes());
        let memory = || of(Source::Memory(Input { addr: 0x9000, size: 1, at: 0, float: false, cut: None }), &[5]);
        let (text, number) = (Followed::byte(b'5', None), Followed::number(vec![5, 0, 0, 0], None, false));
        assert!(by_branches(&text, &Made::From(constant(0))) && by_branches(&text, &Made::Several(vec![constant(0), constant(4)])));
        assert!(!by_branches(&text, &Made::Several(vec![constant(0), constant(0x35)])), "one of them is the byte");
        assert!(!by_branches(&text, &Made::From(memory())) && !by_branches(&text, &Made::Several(vec![constant(0), memory()])), "data made it");
        assert!(!by_branches(&number, &Made::From(constant(0))), "a number is computed from its constants");
        assert!(!by_branches(&text, &Made::Constant { at: Some(0) }));
    }

    #[test]
    fn a_digits_text_is_the_block_copied_first_or_else_wherever_the_byte_lay() {
        let at = |k, block| Seen { n: 1, k, addr: 0x9000, block };
        // The chase comes to the last place first
        let (alone, joined, written) = (at(90, None), at(60, Some((0x8ff0, 0x9010))), at(30, Some((0x9000, 0x9003))));
        assert_eq!(texts_of(&[alone, joined, written]), [written]);
        assert_eq!(texts_of(&[alone, joined, at(20, None)]), [joined]);
        assert_eq!(texts_of(&[alone, at(20, None)]), [alone, at(20, None)]);
        assert!(["_platform_memmove", "memcpy$VARIANT$Zva", "memcpy"].into_iter().all(copies_a_block));
        assert!(!["_platform_strcpy", "app::memcpy", "memcpy_checked"].into_iter().any(copies_a_block));
    }

    /// `address_of_what` for the load that is the last of `words`, each with the registers that are not 0 before it.
    fn what_was_read(words: &[(u32, &[(usize, u64)])]) -> Address {
        let steps: Vec<Step> = words.iter().enumerate().map(|(i, &(word, regs))| {
            let mut x = [0; 32];
            for &(r, v) in regs { x[r] = v; }
            Step { pc: 0x1_0000_0000 + 4 * i as u64, word, x, nzcv: 0 }
        }).collect();
        let load = steps.len() - 1;
        address_of_what(&steps, &trace_back(&steps, load, &address_seed(&steps[load])))
    }

    #[test]
    fn what_memory_that_nothing_wrote_is_goes_by_how_its_address_was_made() {
        let (adrp, table) = (0x9000_0008, 0x1_0000_4000); // adrp x8
        let (at, indexed) = (&[(8, table)][..], &[(8, table), (9, 2)][..]);
        let (plain, entry) = (0xb940_0100, 0xb869_7900); // ldr w0, [x8]; ldr w0, [x8, x9, lsl #2]
        let is = |what: Address, words: &[(u32, &[(usize, u64)])]| what_was_read(words) == what;
        assert!(is(Address::Literal, &[(adrp, &[]), (0x9100_4108, at), (plain, &[(8, table + 16)])]), "adrp and add");
        assert!(is(Address::Table, &[(adrp, &[]), (0x5280_0049, at), (entry, indexed)]), "an index the code has: mov w9, #2");
        assert!(is(Address::Table, &[(adrp, &[]), (0x1a9f_17e9, at), (entry, indexed)]), "an index a comparison gave: cset w9, eq");
        assert!(is(Address::Table, &[(adrp, &[]), (0xf940_0029, &[(8, table), (1, 0x9000)]), (entry, indexed)]), "an index from memory: ldr x9, [x1]");
        assert!(is(Address::Pointer, &[(0xf940_0028, &[(1, 0x9000)]), (plain, at)]), "a pointer from memory: ldr x8, [x1]");
        assert!(is(Address::Pointer, &[(adrp, &[]), (0x9100_03e9, &[(8, table), (31, 2)]), (entry, indexed)]), "the stack pointer went into it: add x9, sp, #0");
        assert!(is(Address::Pointer, &[(adrp, &[]), (entry, indexed)]), "x9 is from before the window");
    }

    #[test]
    fn what_the_assert_expected_is_known_only_of_an_integer_that_differs() {
        let expected = |ty: &str, bytes: &[u8], right: &str| Followed::operand(ty, bytes.to_vec(), Some(&format!("assertion failed\n  left: x\n right: {right}"))).expected.map(|n| n.text());
        assert_eq!(expected("u32", &[201, 0, 0, 0], "200").as_deref(), Some("200"));
        assert_eq!(expected("i64", &[0xfb, 255, 255, 255, 255, 255, 255, 255], "-1").as_deref(), Some("-1"));
        assert_eq!(expected("usize", &[9, 0, 0, 0, 0, 0, 0, 0], "10").as_deref(), Some("10"));
        assert_eq!(expected("u32", &[200, 0, 0, 0], "200"), None, "assert_ne! prints two equal sides");
        for ty in ["app::Cents", "bool", "f64", "char"] { assert_eq!(expected(ty, &[201, 0, 0, 0], "200"), None, "{ty}: what it prints need not be what it holds"); }
        let text = |left: &str, right: &str, i| Followed::text(left.as_bytes(), right.as_bytes(), i, 0x9000).expected.map(|n| n.text());
        assert_eq!(text("id=107", "id=101", 5).as_deref(), Some("101"));
        assert_eq!(text("07", "7", 0), None, "the same number in other words");
    }

    #[test]
    fn a_number_that_was_formatted_has_the_sign_its_text_has() {
        let held = |n: &str, bytes: &[u8]| {
            let num = Num { neg: n.starts_with('-'), abs: n.trim_start_matches('-').parse().unwrap() };
            let f = Followed::held(&num, bytes, false);
            (f.shown, f.ty)
        };
        let is = |n: &str, bytes: &[u8], shown: &str, ty: &str| assert_eq!(held(n, bytes), (shown.to_string(), ty.to_string()), "{n} in {bytes:?}");
        is("107", &[107, 0, 0, 0], "107", "u32");
        is("-5", &(-5i32).to_le_bytes(), "-5", "i32");
        is("-5", &5u32.to_le_bytes(), "5", "u32"); // the magnitude
        is("-2147483648", &0x8000_0000u32.to_le_bytes(), "-2147483648", "i32");
        is("4294967291", &(-5i32).to_le_bytes(), "4294967291", "u32"); // the same bits, not negative
        is("18446744073709551615", &[255; 8], "18446744073709551615", "u64");
        is("200", &[200], "200", "u8");
    }

    #[test]
    fn a_value_is_looked_for_in_the_bytes_that_hold_it() {
        let of = |ty: &str, bytes: &[u8]| Followed { of_text: true, ..Followed::operand(ty, bytes.to_vec(), None) }.sizes(bytes.len() as u64);
        assert_eq!(of("u64", &[201, 0, 0, 0, 0, 0, 0, 0]), [8, 4, 2, 1]);
        assert_eq!(Followed::operand("u64", vec![201, 0, 0, 0, 0, 0, 0, 0], None).sizes(8), [8], "a type says that all of them are its");
        assert_eq!(of("u64", &[201, 0, 0, 0, 1, 0, 0, 0]), [8, 5], "it needs five of them");
        assert_eq!(of("u64", &[0, 1, 0, 0, 0, 0, 0, 0]), [8, 4, 2]);
        assert_eq!(of("i32", &[0xfb, 255, 255, 255]), [4, 2, 1], "-5 in every width");
        assert_eq!(of("i32", &[201, 0, 0, 0]), [4, 2], "201 is no i8");
        assert_eq!(Followed::operand("f64", vec![0, 0, 0, 0, 0, 0, 0x1c, 0x40], None).sizes(8), [8], "a float is its bits");
        let mut f = Followed::operand("u64", vec![201, 0, 0, 0, 0, 0, 0, 0], None);
        f.narrowed(4);
        assert_eq!((f.bytes.as_slice(), f.ty.as_str(), f.shown.as_str()), (&[201u8, 0, 0, 0][..], "u32", "201"));
    }

    /// What is followed of a member of a bitfield is its own bits, and a write of its bytes is shown by those.
    #[test]
    fn a_value_of_some_bits_is_what_those_bits_are() {
        let field = Input { addr: 0x9000, size: 2, at: 0, float: false, cut: Some(Bits { first: 6, width: 5 }) };
        let f = Followed::input(&field, vec![0x40, 0x03], Some(false));
        assert_eq!((f.shown.as_str(), f.ty.as_str(), f.size(), f.width(), f.word()), ("13", "u8", 2, 5, 13));
        assert_eq!((f.bits_in(Live { reg: Reg::X(8), lo: 2, hi: 4 }), f.sizes(2)), (0x1f << 22, vec![2]));
        let write = J::Obj(vec![("value_before", J::Str("ffff".into())), ("value_after", J::Str("4003".into())), ("thread", J::UInt(0))]);
        let bits = J::Arr(vec![J::UInt(6), J::UInt(10)]);
        assert_eq!(f.written(write), J::Obj(vec![("value_before", J::Str("1f".into())), ("value_after", J::Str("0d".into())), ("thread", J::UInt(0)), ("bits", bits)]));
    }
}
