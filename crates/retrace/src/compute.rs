//! What `explain` does where copying ends: an instruction computed the value, or a load read it from memory that nothing wrote. The value is traced back over
//! the instructions that ran (`slice`), what the trace found is judged (`made`), and this module gets the two what they ask for from the recording (the
//! window of instructions, the bytes a load read, whether anything wrote them), says the answer as text and as a step of the JSON, and gives the chase the
//! place in memory to go on from, where there is one.
//!
//! A child of `chase`, whose legs it goes between, in a file of its own because it needs only a leg's end and gives back only a place.

use super::*;
use crate::bits::low;
use crate::source::of_a_library;
use crate::a64::{decode, Addr, Insn, Reg};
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
/// The most questions of one kind that one step of a chain asks beside it (`Exec::ask_beside`). Each is a search of the recording back to a last write, or to its start, or several, and a sum over an
/// array can have one or more for every entry. Past that the answer claims less: a place counts as written, and a part of a longer number is said to be one without the number.
const ASKED_MAX: usize = 16;
/// How many searches one whole `explain` makes for such questions, whatever recording they are of, before only the first `INPUTS_SHOWN` of each kind at a step are asked, which are those that the text
/// can show. A search takes about a quarter of a second. What finds the next step of a chain is not among them, and is never refused.
const BESIDE_SEARCHES: u32 = 40;
/// The most inputs the text lists.
const INPUTS_SHOWN: usize = 8;
/// How far the walks back may go for what is asked beside a chain (`Exec::beside_the_chain`).
const BACK_BESIDE: u64 = 2_000_000;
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
    /// How many bits its type has, by the name of the assert's function, where its bytes go by the value. Only the sentences ask it.
    typed: Option<u32>,
}

/// `bytes`, the word that a load read from `at`, as a number below 0 where an instruction took all of it for a number with a sign, as `sxth` does after an `ldrh`. `None` where none did, or it isn't below 0.
fn signed_there<'a>(signs: &std::cell::OnceCell<slice::Signs<'a>>, (steps, trace): (&'a [Step], &'a Trace), at: &Input, bytes: &[u8]) -> Option<String> {
    let width = 8 * bytes.len() as u32;
    let below = matches!(width, 8 | 16 | 32 | 64) && bytes.last().is_some_and(|&top| top >= 0x80);
    (below && signs.get_or_init(|| slice::Signs::of(steps, trace)).sign_width(at.at, &slice::Whence::Memory(slice::bits_of(at))) == Some(width)).then(|| made::show(bytes, Some(true), false, false))
}

/// `word` with the value that `told` has for it, where it has one.
fn with_sign(word: Word, told: &Option<String>) -> Word { match told { Some(value) => Word { value: value.clone(), ..word }, None => word } }

impl Followed {
    /// The assert's own value, of a type of `bytes` bytes where its function's name says one.
    pub(super) fn of_a_type_of(self, bytes: Option<u64>) -> Self { Followed { typed: bytes.map(|bytes| 8 * bytes as u32), ..self } }

    /// `word`, with no more of its bits than the value's type has: what lies above them is a neighbour's.
    fn no_wider(&self, word: &Word) -> Word { Word { bits: Bits { width: word.bits.width.min(self.typed.unwrap_or(u32::MAX)), ..word.bits }, ..word.clone() } }

    /// The left operand of an assert, `bytes` of the type `ty`, whose message shows both sides.
    pub(super) fn operand(ty: &str, bytes: Vec<u8>, message: Option<&str>) -> Self {
        let (signed, what) = match ty.trim() {
            "f32" | "f64" => (None, What::Float),
            t => (Some(t.starts_with('i')), What::Number),
        };
        let integer = matches!(ty.trim().as_bytes(), [b'i' | b'u', rest @ ..] if rest == b"size" || rest.iter().all(u8::is_ascii_digit));
        let shown = if integer || what == What::Float { made::show(&bytes, signed, what == What::Float, false) } else { crate::explain::decode_value(&bytes, ty).unwrap_or_default() };
        let expected = message.filter(|_| integer).and_then(crate::explain::right_value).filter(|e| Num::read(&bytes, signed) != Some(*e));
        Followed { bytes, cut: None, shown, ty: ty.to_string(), signed, what, expected, most: None, guessed: false, round: false, sign: None, of_text: false, typed: None }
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
        Followed { bytes: vec![b], cut: None, shown: made::show(&[b], None, false, true), ty: "u8".into(), signed: None, what: What::Text { digit }, expected: None, most: None, guessed: false, round: false, sign: None, of_text: false, typed: None }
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
        let mut f = Followed { shown: made::show(&bytes, signed, float, false), bytes, cut: None, ty: String::new(), signed, what: if float { What::Float } else { What::Number }, expected: None, most: None, guessed: false, round: false, sign: None, of_text: false, typed: None };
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
        let own = self.width();
        // Nothing is above it there.
        if own >= width.min(64) { return (word ^ self.word()) & low(width) == 0; }
        let above = word >> own;
        above == 0 || above == low(width - own) && self.word() >> (own - 1) & 1 == 1
    }

    /// The same number in the `bytes`, of which its own are the first, where all of them are that number too.
    pub(super) fn in_more(&self, bytes: &[u8]) -> Option<Self> {
        let wide = Followed { of_text: true, ty: self.type_of(bytes.len()), bytes: bytes.to_vec(), ..self.clone() };
        (bytes.starts_with(&self.bytes) && wide.bytes().holds(self.size())).then_some(wide)
    }

    /// The Rust type of `size` bytes that hold the value.
    fn type_of(&self, size: usize) -> String {
        let letter = match self.what { What::Float => 'f', _ if self.is_below() => 'i', _ => 'u' };
        format!("{letter}{}", 8 * size.next_power_of_two())
    }

    fn digit(&self) -> Option<(Num, u32)> { match self.what { What::Text { digit } => digit, _ => None } }

    /// How many bytes it lies in.
    pub(super) fn size(&self) -> u64 { self.cut.as_ref().map_or(&self.bytes, |(there, _)| there).len() as u64 }

    /// The bytes that are followed, as they lie in memory, and which of their bits.
    pub(super) fn bytes(&self) -> Kept<'_> {
        match &self.cut {
            Some((there, bits)) => Kept { cut: Some(*bits), typed: self.typed, ..Kept::from(there.as_slice()) },
            None => Kept { of_text: self.of_text.then_some(self.signed == Some(true)), plain: self.what == What::Number && self.signed == Some(false), below: self.what == What::Number && self.is_below(), typed: self.typed, ..Kept::from(self.bytes.as_slice()) },
        }
    }

    /// Whether a number of `size` bytes that it was made of has a sign, as far as its own type tells: not where that has another size.
    fn signed_as(&self, size: usize) -> Option<bool> { self.signed.filter(|&signed| size == self.bytes.len() && (signed || !self.guessed)) }

    /// `word`, of which it is `bits`, as its own type has it, and both ways where that is all that tells its sign: `(hash >> 16) as i32` is of a `u32`, and `(n & 0xfff) as u32` can be of an `i32`.
    fn word_of(&self, word: &[u8], bits: Bits, float: bool) -> Option<Word> {
        Word::new(word, bits, self.signed_as(word.len()), float).map(|of| Word { value: if float { of.value } else { self.as_word(word) }, ..of })
    }

    /// How that word is shown. Nor does the instruction tell it that took the bits out: `(n >> 8) as u8` of an `i16` is an `ubfx`, which leaves the copies of the sign out as the program does.
    fn as_word(&self, word: &[u8]) -> String {
        let signed = self.signed_as(word.len());
        both_ways(made::show(word, signed, false, false), word.len(), signed)
    }

    /// How it is said to be some bits of `of`: with its sign alone where it has more bits than those, as the step that took them out filled the others with it.
    fn as_part(&self, of: &Word) -> &str { if of.bits.width < self.width() { self.as_below() } else { &self.shown } }

    /// Whether `word`, a constant of the code's that it is a part of, is to be named: it can't be two numbers.
    fn is_of_one(&self, word: &Word) -> bool { !word.can_be_two() }

    /// How many bits it has.
    fn width(&self) -> u32 { self.cut.as_ref().map_or(8 * self.bytes.len() as u32, |(_, bits)| bits.width) }

    /// It, to be held against what a step had or made.
    fn as_bits(&self) -> check::Number { check::Number::new(self.word(), self.width()) }

    /// The bits of `live`, which holds the bytes it lies in, that are its own.
    fn bits_in(&self, live: Live) -> u128 {
        match &self.cut { Some((_, bits)) => u128::from(bits.mask()) << (8 * live.lo), None => slice::span(live.lo, live.hi) }
    }

    /// Whether it is some bits of its bytes that are not whole bytes: they hold another number then.
    pub(super) fn is_some_bits(&self) -> bool { self.cut.as_ref().is_some_and(|(_, bits)| !bits.is_bytes()) }

    /// `lw`, the last write to the bytes it lies in, with what the write made of its own bits. Where those are not whole bytes it has no `value_after`, which is what the bytes hold, but
    /// `bits_after`, the number that the `bits` are. They are counted as in the sentence after this one, from the lowest bit of the register that was stored, which has `under` more below the bytes.
    /// Where that is not known neither the number nor the bits are said.
    pub(super) fn written(&self, lw: J, under: Option<u32>) -> J {
        if self.round { return match lw { J::Obj(v) => J::Obj(overlay(v, vec![("network_order", J::Bool(true))])), lw => lw }; }
        // Three bytes are no number that a type has, and are shown as bits too.
        let odd = Some(Bits { first: 0, width: self.width() }).filter(|_| !self.bytes.len().is_power_of_two());
        let (Some(bits), J::Obj(v)) = (self.cut.as_ref().map(|(_, bits)| *bits).or(odd), &lw) else { return lw };
        let (below, whole) = (self.is_below(), bits.is_bytes());
        let Some(first) = (if whole { Some(0) } else { under }).map(|under| under + bits.first) else {
            return J::Obj(v.iter().filter(|(key, _)| !matches!(*key, "value_before" | "value_after")).cloned().collect());
        };
        let of = |s: &str| crate::explain::bytes_of_hex(s).and_then(|b| made::le(&b)).map_or(J::Null, |word| {
            let part = bits.from(word);
            let part = if below && part >> (bits.width - 1) == 1 { part | !low(bits.width) } else { part };
            if !whole { return J::Str(if below { (part as i64).to_string() } else { part.to_string() }); }
            J::Str(part.to_le_bytes()[..bits.bytes() as usize].iter().map(|b| format!("{b:02x}")).collect())
        });
        let named = |key: &'static str| match key { "value_before" if !whole => "bits_before", "value_after" if !whole => "bits_after", key => key };
        let mut v: Vec<(&'static str, J)> = v.iter().map(|(key, value)| match (*key, value) { (key @ ("value_before" | "value_after"), J::Str(s)) => (named(key), of(s)), (key, value) => (named(key), value.clone()) }).collect();
        v.push(("bits", J::Arr(vec![J::UInt(first.into()), J::UInt((first + bits.width - 1).into())])));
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
    /// The step made the value in its own short type of so many bits: 61 as a `u8`, though its register has 4669, which is nobody's number.
    Made(usize, u32),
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

/// How a register came to have what it has, where more of that is to be said than went on (`Exec::register_came`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Came {
    /// As one number.
    One,
    /// As a load read it: this word.
    Read(slice::Asked),
    /// The code has it as it is.
    Code,
    /// The program put it together, as a struct.
    Together,
    /// The code made it of several members at once, for a few bits of it: no number and no struct of the program's.
    Never,
    /// It comes from before the window, or from where the trace doesn't follow it.
    Unknown,
}

/// A sentence that named more of a word than went on: its words, and the word with the position that it was read at. No word where the rest is of a number that the code has. `moved`: nothing
/// was calculated with it, so it needn't have been a number, but it has to have been there (`Exec::word_was_there`).
pub(crate) struct Named { said: String, word: Option<((usize, u64), slice::Asked)>, moved: bool }

/// A trace with each of its inputs settled: `inputs` are memory that something wrote (or that a pointer led to), with the bytes each load read, and the entries of tables
/// that such memory chose.
struct Settled {
    trace: Trace,
    /// The shift in front of a division that one of `inputs` lost its lowest bits to (`cuts::shifted_for_a_division`).
    divided: Option<usize>,
    /// The step that made the value in its own short type, though it left more in its register, and how many bits that type has (`Another::Made`).
    maker: Option<(usize, u32)>,
    /// For the tests: the word of each of `inputs` that has more of it than went on, and whether it is only named as what the input is a part of (`Exec::came_with`).
    came: Vec<(Input, slice::Asked, bool)>,
    inputs: Vec<(Input, Vec<u8>)>,
    /// The bytes that each of them lies in, which are its own but for one that is some of their bits.
    there: Vec<Vec<u8>>,
    constants: Vec<Constant>,
    /// Of each input that is a part of the word it was in: the word.
    words: Vec<(Source, Word)>,
    /// The inputs in memory whose word nothing shows to have been one number (`Exec::is_one`), where a sentence lists them: it is a longer value there.
    several: Vec<Source>,
    /// The inputs in memory of which nothing shows whether they were numbers of their own: they can be parts of longer ones (`Exec::name_the_longer`).
    unsure: Vec<Source>,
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
    /// How many questions of each kind were asked beside the chain (`Exec::ask_beside`).
    asked: std::cell::RefCell<HashMap<&'static str, usize>>,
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
        let below = || f.is_below() && check::made_below(steps, i, f.as_bits(), part);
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

    /// `more`, which lies in the bytes `there`, is an input of its own after `input`.
    fn put_after(&mut self, input: &Input, more: Input, there: Vec<u8>) {
        let Some(n) = self.inputs.iter().position(|(i, _)| i == input) else { return };
        self.inputs.insert(n + 1, (more, there.clone()));
        self.there.insert(n + 1, there);
        for list in [&mut self.trace.inputs, &mut self.through] { list.push(more); }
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

    /// How many questions of this kind were asked before this one.
    fn nth(&self, what: &'static str) -> usize {
        let mut asked = self.asked.borrow_mut();
        let n = asked.entry(what).or_default();
        *n += 1;
        *n - 1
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

    /// How a value is said to be computed whose numbers are not listed: `from constants in the code` only where nothing else can have gone into it or decided it, and `from numbers in a text of the code` where one of
    /// those is known. A number of a text that wasn't found, how often a loop ran and what a comparison chose are none of the two: then it is only said to be computed. `followed`: whether all of it was.
    fn unlisted(&self, steps: &[Step], followed: bool) -> (&'static str, (&'static str, J)) {
        let went_in = |n: &Number| n.code && self.trace.numbers.iter().any(|t| t.at == n.input.at);
        if !followed || self.trace.chosen { return ("", ("unlisted", J::Bool(true))); }
        if self.numbers.iter().any(went_in) { return (" from numbers in a text of the code", ("unlisted", J::Bool(true))); }
        let else_is = !self.inputs.is_empty() || !self.numbers.is_empty() || self.trace.trail.iter().any(|&i| slice::is_digit(&steps[i])) || whole::counts(steps, &self.trace);
        if else_is { ("", ("unlisted", J::Bool(true))) } else { (" from constants in the code", UNLISTED) }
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
        (went.named, went.known) = (None, false);
        // The program had the word, and took the index out of it, unless that is a member beside others.
        if let Some((_, word, addr, there)) = self.wider.iter().find(|(i, word, ..)| i == index && exec.is_one_word(w, i, word).unwrap_or(false)) {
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

    /// Whether `given` is a part of a constant or of a word in memory that can be several numbers, which is not named then.
    fn is_of_several(&self, given: &Given) -> bool { self.several.contains(&given.source) || matches!(given.source, Source::Constant { .. }) && self.word(given).is_some_and(Word::can_be_two) }

    /// Whether `given` is all that a load read of memory, an integer that no longer number is known of.
    fn is_held(&self, given: &Given) -> bool { matches!(given.source, Source::Memory(i) if i.cut.is_none() && !i.float) && self.word(given).is_none() && !given.shown.starts_with('\'') }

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
        let word = self.word(given).map_or(String::new(), |word| format!(", {}", if self.is_of_several(given) { word.said_of_longer() } else if is_in_doubt(word.all) { word.said() + &may_be_part() } else { word.said() }));
        let unsure = if self.unsure.contains(&given.source) { may_be_part() } else { String::new() };
        format!("{expected}{joined}{word}{unsure}{}", number.unwrap_or_default())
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
    fn sign_of(&self, signs: &slice::Signs, steps: &[Step], input: &Input, f: &Followed) -> (Option<bool>, bool) {
        let (told, by_type) = self.sign_told(signs, steps, input, f);
        (told.or(input.cut.map(|_| false)), by_type)
    }

    /// The same of a number that can have been one of its own where it was written, though it was read as a part of a word; and whether only what was made of it says so: the type of that, or an
    /// instruction that took a sum of it, as the one of `(a - b) as u32 / 2`.
    fn sign_told(&self, signs: &slice::Signs, steps: &[Step], input: &Input, f: &Followed) -> (Option<bool>, bool) {
        // An instruction that read one byte of it without a sign says nothing of the number that was loaded. Above it can be other members that are all ones, as 255 of a white is: the number
        // that was made of it says that it has a sign, where that has no more bits, or got them after the calculation: `(a + b) as i8` in an `i32`.
        let of = slice::Whence::Memory(slice::bits_of(input));
        let no_more = f.width() <= input.width() || signs.made_no_more(input.at, &of, input.width());
        if f.signed == Some(true) && no_more && self.is_below_ones(steps, input) { return (Some(true), false); }
        let wider = f.width() > input.width() && input.cut.is_none();
        let told = signs.signed_by(input.at, &of, wider);
        // Where nothing else tells, a byte of 200 that was read in an `i32` is not -56 because what was made of it has a sign: both are said.
        if told.is_none() && f.signed == Some(true) && self.is_below_zeros(steps, input) { return (None, false); }
        let by_type = f.signed_as(input.size as usize);
        let of_what_was_made = if told.is_some() { !signs.is_own(input.at, &of, wider) } else { by_type.is_some() };
        (told.or(by_type), of_what_was_made && !input.float)
    }

    /// Whether `input` has its highest bit set and is the lowest bytes of a longer number that its load read, whose others are zeros: the 200 of an i32 of 200.
    fn is_below_zeros(&self, steps: &[Step], input: &Input) -> bool {
        let part = self.trace.cut.iter().find(|part| part.input == *input && part.addr == input.addr && part.size > input.size && input.cut.is_none());
        let Some((part, (reg, lo))) = part.zip(slice::read_into(&steps[input.at], input.addr, input.size)) else { return false };
        let from = 8 * input.size as u32 - 1;
        let left = steps.get(input.at + 1).map_or(0, |after| after.x[usize::from(reg)].checked_shr(8 * lo as u32 + from).unwrap_or(0));
        left & low(8 * part.size as u32 - from) == 1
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
    fn sign_of_part(&self, signs: &slice::Signs, n: &Number, f: &Followed) -> Option<bool> {
        let bits = n.part()?.bits;
        match signs.sign_width(n.input.at, &slice::Whence::Step(n.input.at)) {
            Some(width) => (width == bits.width).then_some(true),
            None => (f.width() > bits.width && !n.num.neg).then_some(false),
        }
    }

    /// `input` as a number below 0, where it is some bits of a word and an instruction has the last of them as its sign: `b >> 1` of an `i16` of -500 is -250, and bits 1 to 15 of that are 32518.
    fn below_in_a_word(signs: &slice::Signs, input: &Input, bytes: &[u8]) -> Option<String> {
        let width = input.cut.filter(|_| !input.float)?.width;
        let n = made::le(bytes).filter(|n| n >> (width - 1) & 1 == 1)?;
        let told = signs.sign_width(input.at, &slice::Whence::Memory(slice::bits_of(input))) == Some(width);
        told.then(|| made::show(&(n | !low(width)).to_le_bytes()[..bytes.len()], Some(true), false, false))
    }

    /// The memory inputs that `judge` found, with one in the place of those that are pieces of one number: it was put together before what computed with it.
    fn operands(&self, steps: &[Step], made: Made, f: &Followed) -> Made {
        let signs = slice::Signs::of(steps, &self.trace);
        let shown = |g: Given| match g.source {
            Source::Memory(input) if self.number(&input).is_some() => {
                // How many bytes it has, where the type is asked for them.
                let asked = std::cell::Cell::new(0);
                let by_type = |size: usize| { asked.set(size); f.signed_as(size) };
                let shown = self.number(&input).map(|n| n.shown(|size| self.sign_of_part(&signs, n, f).or_else(|| by_type(size)))).unwrap_or_default();
                Given { shown: both_ways(shown, asked.get(), f.signed_as(asked.get())), ..g }
            }
            Source::Memory(input) if !f.is_text() && Self::below_in_a_word(&signs, &input, &g.bytes).is_some() => {
                Given { shown: Self::below_in_a_word(&signs, &input, &g.bytes).unwrap_or_default(), ..g }
            }
            // A number whose top bit is 0 is the same one with a sign and without.
            Source::Memory(input) if !f.is_text() && !input.float && g.bytes.last().is_none_or(|&top| top < 0x80) => Given { shown: made::show(&g.bytes, None, false, false), ..g },
            Source::Memory(input) if !f.is_text() => {
                let (told, by_type) = self.sign_of(&signs, steps, &input, f);
                let shown = made::show(&g.bytes, told.or(self.word(&g).map(|_| false)), input.float, false);
                Given { shown: if by_type { both_ways(shown, g.bytes.len(), told) } else { shown }, ..g }
            }
            Source::Constant { at, .. } if !f.is_text() && f.what != What::Float && !self.constants.iter().any(|c| c.at == at && c.float) => {
                let (value, all) = (made::le(&g.bytes).unwrap_or(0), 8 * g.bytes.len() as u32);
                // A byte of 205 that is divided as an `i32` has zeros above it there.
                let told = signs.signed_in(at, &self.origin(steps, &g), all, false);
                // `mov w8, #236` is -20 where it is taken for a byte with a sign.
                if let Some(width) = signs.sign_width(at, &self.origin(steps, &g)).filter(|&width| width < all && value >> (width - 1) == 1) {
                    let shown = made::show(&(value | !low(width)).to_le_bytes()[..g.bytes.len()], Some(true), false, false);
                    // Its bits are those of the width that the sign was read in: what a step had of it is held against them.
                    let bytes = if width.is_multiple_of(8) { g.bytes[..width as usize / 8].to_vec() } else { g.bytes.clone() };
                    return Given { shown, bytes, ..g };
                }
                // The code has an i16 of -29006 as 36530, and that can be what the program has: it is as wide as the number that was made of it, or as what went on of it.
                let short = |own: u32| matches!(own, 8 | 16 | 32) && own < all && value >> (own - 1) == 1;
                let went_on = self.trace.parts.get(&at).filter(|&&bits| bits != 0).map(|&bits| Bits::of(bits)).filter(|bits| bits.first == 0).map(|bits| bits.width);
                if let Some(own) = [Some(f.width()).filter(|_| f.signed == Some(true)), went_on].into_iter().flatten().find(|&own| told.is_none() && short(own)) {
                    return Given { shown: made::show(&g.bytes[..own as usize / 8], None, false, false), ..g };
                }
                let by_type = if told.is_none() { f.signed_as(g.bytes.len()) } else { told.filter(|_| !signs.is_own(at, &self.origin(steps, &g), false)) };
                Given { shown: both_ways(made::show(&g.bytes, told.or(by_type).or(self.word(&g).map(|_| false)), false, false), g.bytes.len(), by_type), ..g }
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
            let by_type = f.signed_as(bytes.len());
            let one = Given { source: Source::Joined(i), shown: both_ways(made::show(&bytes, by_type, false, false), bytes.len(), by_type), bytes, expected };
            givens.retain(|g| !is_piece(g));
            givens.insert(first.min(givens.len()), one);
        }
        if givens.len() == 1 { Made::From(givens.remove(0)) } else { Made::Several(givens) }
    }
}

/// A number of `size` bytes, `shown` as the type of what was made of it has it, `signed` or not, where no instruction tells its sign: both ways where its highest bit is set. A sum and a
/// difference are the same instruction for both, so that type says nothing of it: `(a - b) as u32` can be of two `i32`. But of 1 or 2 bytes a type without a sign is believed. Of 4 and
/// 8 bytes the reading by that type comes first, `-300 (4294966996 as u32)`: `(base as isize + step) as usize` is of a `step` of -2 as well.
fn both_ways(shown: String, size: usize, signed: Option<bool>) -> String {
    match (signed, size, first_number(&shown)) {
        (Some(true), 4, Some(n)) if n < 0 => format!("{n} ({} as u32)", n as u32),
        (Some(true), 8, Some(n)) if n < 0 => format!("{n} ({} as u64)", n as u64),
        (Some(true), 1 | 2, Some(n)) | (Some(false), 4 | 8, Some(n)) => made::show(&(n as u64).to_le_bytes()[..size], None, false, false),
        _ => shown,
    }
}

/// What a load read of memory: a number of its own, the lowest bytes of a longer one, which is given with all its bytes, or bytes of which nothing shows that (`Exec::stored_longer`).
enum Stood { Alone, In(Vec<u8>), Unknown }

thread_local! {
    /// The numbers of which the budget ended before it was known whether they were made of parts of longer ones (`Exec::is_of_parts`), of one chain.
    static IN_DOUBT: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn put_in_doubt(v: u64) { IN_DOUBT.with_borrow_mut(|all| all.push(v)); }

fn is_in_doubt(v: u64) -> bool { IN_DOUBT.with_borrow(|all| all.contains(&v)) }

/// A chain begins, and nothing is known of its numbers.
pub(super) fn none_in_doubt() { IN_DOUBT.with_borrow_mut(Vec::clear); }

/// `, which may be part of a longer value`.
fn may_be_part() -> String { format!(", which may be part of {}", made::LONGER) }

/// `text` with those words after the number `of` that it says a part is of: `44 is the low byte of 300, which may be part of a longer value, at main.rs:5`.
fn with_doubt(text: &str, of: &str) -> String {
    let Some(end) = text.find(&format!(" of {of}")).map(|at| at + 4 + of.len()) else { return text.to_string() };
    let (said, rest) = text.split_at(end);
    format!("{said}{}{}{rest}", may_be_part(), if rest.starts_with(' ') { "," } else { "" })
}

/// The first number of a text, `-16777216` of `-16777216 as i32`.
fn first_number(s: &str) -> Option<i128> { s.split(|c: char| !c.is_ascii_digit() && c != '-').find_map(|n| n.parse().ok()) }

/// Whether the step stored the lowest `width` bits of `all` by themselves.
fn keeps_short(step: &Step, all: u64, width: u32) -> bool {
    matches!(decode(step.word), Insn::Store { ref regs, .. } if regs.iter().any(|&(r, bytes)| matches!(r, Reg::X(r) if r != 31 && 8 * u32::from(bytes) == width
        && step.x[usize::from(r)] & low(width) == all & low(width))))
}

/// Where a cut's line is (`Exec::cut_proof`).
enum Proof {
    Step(usize),
    No,
}

/// Whether the step adds or subtracts the lowest 1 or 2 bytes of a register that had more above them: `add w8, w8, w9, uxtb`.
fn extends_longer(step: &Step) -> bool {
    let option = (step.word >> 13) & 7;
    let rm = ((step.word >> 16) & 31) as usize;
    let len = if option & 1 == 0 { 8 } else { 16 };
    step.word & 0x1fe0_0000 == 0x0b20_0000 && matches!(option, 0 | 1 | 4 | 5) && rm != 31 && step.x[rm] & low(32) & !low(len) != 0
}

/// How many instructions an unoptimised function has from the mask of what it returns to its `ret`, at the most.
const EPILOGUE: usize = 6;

/// The steps of the function that step `i` is in, without those of what it called, and the stack pointer above its frame.
fn activation(steps: &[Step], i: usize) -> (Vec<usize>, Option<u64>) {
    let (mut own, mut deep, mut entry) = (Vec::new(), 0u32, None);
    for k in (0..i).rev() {
        if slice::returns(steps[k].word) { deep += 1; }
        else if slice::links(steps[k].word) { if deep == 0 { own.push(k); entry = Some(steps[k + 1].x[31]); break; } deep -= 1; }
        if deep == 0 { own.push(k); }
    }
    // The call that entered it is the caller's.
    if entry.is_some() { own.remove(own.iter().position(|&k| steps.get(k + 1).map(|s| s.x[31]) == entry && slice::links(steps[k].word)).unwrap_or(0)); }
    own.reverse();
    let mut deep = 0u32;
    for (k, step) in steps.iter().enumerate().skip(i) {
        if deep == 0 { own.push(k); }
        if slice::links(step.word) { deep += 1; }
        else if slice::returns(step.word) { if deep == 0 { break; } deep -= 1; }
    }
    (own, entry)
}

/// Whether the word adds or subtracts and sets the flags, as the look for an overflow does.
fn compares(word: u32) -> bool { matches!(word & 0x3f00_0000, 0x2b00_0000 | 0x3100_0000) }

/// The register of which the step stored `bytes`, where its lowest 4 bytes are `all`, and the address.
fn stores_of(step: &Step, bytes: u32, all: u64) -> Option<(u8, u64)> {
    let insn = decode(step.word);
    let Insn::Store { ref regs, .. } = insn else { return None };
    let [(Reg::X(r), size)] = regs[..] else { return None };
    if r == 31 || u32::from(size) != bytes || step.x[usize::from(r)] & low(32) != all { return None; }
    Some((r, crate::a64::effective_address(&insn, &step.x)?))
}

/// What made the lowest 4 bytes of `reg` just before step `k`: two registers that only have the same value differ in it.
#[allow(clippy::type_complexity)]
fn made_of(steps: &[Step], k: usize, reg: u8) -> (Vec<usize>, Vec<(u64, u64)>, Vec<usize>, slice::End) {
    let t = slice::trace_bits(steps, k, reg, low(32));
    (t.trail, t.inputs.iter().map(|input| (input.addr, input.size)).collect(), t.fixed, t.end)
}

/// Where the slot is at this step of its function.
fn slot_at(slot: &crate::slots::Slot, step: &Step) -> u64 { step.x[if slot.from_fp { 29 } else { 31 }].wrapping_add_signed(slot.at) }

/// Whether the step stored a register with at least `size` bytes, and left nothing of a word of so many out.
fn stores_all(step: &Step, size: u64) -> bool { matches!(decode(step.word), Insn::Store { ref regs, .. } if regs.iter().any(|&(_, bytes)| u64::from(bytes) >= size)) }

/// Whether two numbers as they are shown, `-64314` and `4294902982 (-64314 as i32)`, are the same bits: one of them can be shown with a sign that it is known to have.
fn same_bits(a: &str, b: &str) -> bool {
    // A width that both fit in, with a sign or without, and in which they are the same.
    let same = |(x, y): (i128, i128)| [8, 16, 32, 64].iter().any(|n| (x - y) % (1 << n) == 0 && [x, y].iter().all(|v| (-(1 << (n - 1))..1 << n).contains(v)));
    a == b || first_number(a).zip(first_number(b)).is_some_and(same)
}

/// A sum in a type of fewer bits than its register has: whether that type has a sign, and what the sum left, with how many bits (`Exec::in_its_type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Short { signed: bool, left: (u64, u32) }

/// What a sum or a product left in the lowest `bits` of `reg` that is more than the value: `all`, of which the value is the bits `part`.
struct Left { all: u64, bits: u32, reg: u8, part: u64 }

impl Left {
    /// `None` where step `i` is none, only handed the value on beside what it changed, as one that counts up the upper of two `u32` in a register does, or left the value and no more.
    /// `plain`: in code that isn't optimised, where `n * 4096` is a shift that has one number.
    fn by(w: &Window, s: &Settled, i: usize, f: &Followed, plain: bool) -> Option<Left> {
        let word = w.steps.get(i).map(|step| step.word).filter(|&word| (slice::adds_up(word) || plain && cuts::shifts_up(word)) && !s.trace.kept.contains(&i))?;
        let bits = 8 * slice::width_of(word) as u32;
        let part = s.trace.parts.get(&i).copied().unwrap_or(0) & low(bits);
        let part = if part == 0 { low(f.width().min(bits)) } else { part };
        (part != low(bits) && !f.is_left_by(&w.steps, i)).then_some(Left { all: slice::result(&w.steps, i)? & low(bits), bits, reg: slice::destination(word)?, part })
    }
}

impl Followed {
    /// How it is said.
    pub(super) fn said(&self) -> &str { &self.shown }

    /// Whether it is known not to be below 0: it is shown as that, and in no second way, or its type has no sign.
    fn is_positive(&self) -> bool { self.shown.split(" (").next().filter(|_| self.signed == Some(false) || !self.shown.contains(" (")).is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) }

    /// Whether it is below 0 by its sign, or by the type of what was made of it, which has it followed as such a number also where it is said both ways.
    fn is_below(&self) -> bool { self.shown.starts_with('-') || self.signed == Some(true) && self.is_both() }

    /// How it is said where only the reading below 0 can be meant, if it is followed as such a number: 12 bits are an `i16` of -300 with their sign, and never 65236.
    fn as_below(&self) -> &str {
        if !self.is_below() { return &self.shown; }
        self.shown.split(" (").filter_map(|n| n.split(' ').next()).find(|n| n.starts_with('-')).unwrap_or(&self.shown)
    }

    /// Whether it is said both ways though the type of what was made of it has a sign or none (`both_ways`).
    fn is_both(&self) -> bool { self.signed.is_some() && self.shown.contains(" (") }

    /// The same number, of which only that type says whether it has a sign.
    pub(super) fn untold(self) -> Self {
        let shown = both_ways(self.shown.clone(), self.bytes.len(), self.signed);
        self.shown_as(&shown)
    }

    /// The same number, which is said so.
    fn shown_as(mut self, shown: &str) -> Self {
        self.shown = shown.to_string();
        self.ty = self.type_of(self.bytes.len());
        self
    }

    /// Whether it is the number that the lowest `n` bits of `left` are, all of them, with a sign or without.
    fn is_the_lowest(&self, left: u64, n: u32) -> bool {
        let (left, width) = (left & low(n), self.width());
        let above = self.word().checked_shr(n).unwrap_or(0);
        (left ^ self.word()) & low(n.min(width)) == 0 && if width <= n { self.is_all_of(left, n) } else { above == 0 || above == low(width - n) && left >> (n - 1) & 1 == 1 }
    }

    /// Whether step `i` left the number and no more. 237 is not -19, though its lowest byte is.
    fn is_left_by(&self, steps: &[Step], i: usize) -> bool {
        let Some(left) = slice::result(steps, i) else { return false };
        let bits = 8 * slice::width_of(steps[i].word) as u32;
        let left = left & low(bits);
        self.width() <= bits && (left ^ self.word()) & low(self.width()) == 0 && self.is_all_of(left, bits) && !(self.is_below() && self.width() < bits && left >> self.width() == 0)
    }
}

/// Whether a register has more above its lowest 4 bytes than zeros, or copies of the last bit of those.
fn has_more(all: u64) -> bool { all >> 32 != 0 && all as i64 != i64::from(all as i32) }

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
    /// That function by the symbol, where `function` is one that was put into it: two instructions of one such are of one function.
    symbol: String,
    /// The program's nearest function, else the instruction's own. Empty where nobody knows which step it was.
    nearest: String,
    /// Where `line` is none because no proof says that the number was cut there: the line of the instruction, by which it had been cut, there or earlier (T5-ee).
    by: Option<J>,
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
    /// ` at FILE:LINE`, ` near FILE:LINE` in optimised code, or ` in F` where the program has no line.
    fn at(&self) -> String {
        match self.line.as_ref().and_then(at_or_near) { Some(at) => at, None if self.nearest.is_empty() => String::new(), None => format!(" in {}", self.nearest) }
    }

    /// Whether its line is one of optimised code.
    fn is_near(&self) -> bool { self.line.as_ref().is_some_and(is_near) }

    /// Whether another one is on the same line of the program, `near` it or `at` it, or in the same function where neither has one.
    fn is_beside(&self, other: &Place) -> bool {
        let line = |p: &Place| p.line.as_ref().and_then(crate::explain::frame_loc);
        line(self) == line(other) && (line(self).is_some() || self.nearest == other.nearest)
    }

    /// The place of a step that isn't known, which was after the one at `k`.
    fn unknown(k: u64) -> Place { Place { k, line: None, function: String::new(), own: false, nearest: String::new(), symbol: String::new(), by: None } }

    /// ` in F`, F the instruction's own function, and how the program got there. `what` is the words before F.
    fn within(&self, what: &str) -> String {
        match (self.line.as_ref().and_then(at_or_near), self.own) {
            (Some(at), true) => format!(" {what} {}{at}", self.function),
            (Some(at), false) => format!(" {what} {}, called from {}{at}", self.function, self.nearest),
            (None, _) => format!(" {what} {}", self.function),
        }
    }
}

/// The line under a statement: the function, and where it is. None where no function is known, as for a cut that no line is proven for.
fn under_line(at: &Place, thread: u32, n: usize) -> Option<String> { Some(()).filter(|_| !at.nearest.is_empty()).map(|_| format!("retrace:     in {} on thread {thread}, ({n}, {})", at.nearest, at.k)) }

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

/// The general registers that the instruction of `step` reads. `None` for one of which that isn't known.
fn reads_of(step: &Step) -> Option<Vec<u8>> {
    let word = step.word;
    let (low, mid, high) = ((word & 31) as u8, (word >> 5 & 31) as u8, (word >> 16 & 31) as u8);
    let index = |addr: &Addr| match addr { Addr::Reg { rm, .. } => Some(*rm), _ => None };
    Some(match decode(word) {
        Insn::Load { base, ref addr, .. } => [Some(base), index(addr)].into_iter().flatten().collect(),
        Insn::Store { ref regs, base, ref addr } => regs.iter().filter_map(|&(r, _)| match r { Reg::X(r) => Some(r), _ => None }).chain([Some(base), index(addr)].into_iter().flatten()).collect(),
        Insn::Mov { rm: Reg::X(rm), .. } => vec![rm],
        // `cbz`, `tbz`; `br`, `blr`; `ccmp`, `ccmn`, of which one form has a number where the other has a register.
        _ if word & 0x7c00_0000 == 0x3400_0000 => vec![low],
        _ if word & 0xff9f_fc1f == 0xd61f_0000 => vec![mid],
        _ if word & 0x3fe0_0410 == 0x3a40_0000 => if word & 0x800 == 0 { vec![mid, high] } else { vec![mid] },
        // `b`, `bl`, `b.cond`, `ret`, a hint: no register that could be followed.
        _ if word & 0x7c00_0000 == 0x1400_0000 || word & 0xff00_0010 == 0x5400_0000 || word & 0xffff_f01f == 0xd503_201f || slice::returns(word) => Vec::new(),
        _ => return slice::sources(word, step.nzcv),
    })
}

/// The instructions that read the register into which step `i` made a constant, until it is written again. A call reads what is in `x0` to `x7`, and ends the search. `None` where nothing reads it,
/// where one moves it into another register, which can be read on any line, or where it isn't known what one reads.
fn readers(steps: &[Step], i: usize) -> Option<Vec<u64>> {
    // A 0 that is stored is made and read by one instruction.
    if matches!(decode(steps[i].word), Insn::Store { ref regs, .. } if regs.iter().any(|&(r, _)| r == Reg::X(31))) { return Some(vec![steps[i].pc]); }
    let rd = slice::destination(steps[i].word)?;
    let mut read = Vec::new();
    for step in &steps[i + 1..] {
        let word = step.word;
        let reads = reads_of(step)?.contains(&rd);
        if slice::links(word) {
            // One that the call keeps can be read after it.
            if rd >= 19 { return None; }
            if reads || rd < 8 { read.push(step.pc); }
            break;
        }
        if reads {
            if matches!(decode(word), Insn::Mov { .. }) { return None; }
            read.push(step.pc);
        }
        // `movk` goes on with the same constant.
        if slice::returns(word) || word & 0x7f80_0000 != 0x7280_0000 && slice::writes(word, rd) { break; }
    }
    (!read.is_empty()).then_some(read)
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

/// The step that calculated the lowest `width` bits of `reg`, just before step `at`, and that these are `f` since: from bit 0 of its register, where whatever lies above can't have changed them. With all
/// that it left there. Where a mask or a join after it changed one of those bits, the step left other ones. A turn is one that made the value as it is, though it cut nothing.
/// `logic`: for the line alone, where the answer ends in a longer value. A sum or a product made that whatever it was given (T5-ep): numbers of the code's, what a register had since before the last
/// system call, or a factor of 1, which leaves the lowest bits of the other as they were.
fn made_the_lowest(steps: &[Step], (at, reg): (usize, u8), f: &Followed, width: u32, logic: bool) -> Option<(usize, u64)> {
    let t = slice::trace_bits(steps, at, reg, low(width));
    // `c & !b` whose lowest bits are those of `c` made them on its line all the same, though the trace keeps it as a step that changed nothing: for the line alone.
    let last = t.trail.iter().copied().filter(|&i| logic && !matches!(decode(steps[i].word), Insn::Load { .. } | Insn::Store { .. } | Insn::Mov { .. })).max();
    // `(a + b) / 4` is a shift down after the sum, which made the value on its line. One by whole bytes can take a member out, or the number out of a `Result`, and a bitfield lies among others.
    let down = |i: usize| t.packed.is_empty() && t.trail.iter().any(|j| !t.kept.contains(j)) && !cuts::ends_a_turn(steps, i)
        && crate::bits::taken(steps[i].word, steps[i].nzcv, &steps[i].x).is_some_and(|run| !run.first.is_multiple_of(8));
    if let Some(i) = last.filter(|&i| (cuts::is_joining(steps[i].word) || down(i)) && !slice::by_the_code(&t)) {
        let left = slice::result(steps, i)? & low(8 * slice::width_of(steps[i].word) as u32);
        if !slice::gone_back() && f.what == What::Number && (left ^ f.word()) & low(width) == 0 { return Some((i, left)); }
    }
    let made = |i: usize| slice::adds_up(steps[i].word) && (logic || !slice::by_the_code(&t)) || (cuts::flips(steps, i, width) || (1..width).contains(&cuts::places_up(steps[i].word))) && !slice::by_the_code(&t)
        || slice::turns_round(steps[i].word)
        // `b ^ c`, `b | c`, `c & !b`, `!b`, `if f { b + 1 } else { b }`: for the line alone, where the answer ends in a longer value.
        || logic && (cuts::is_joining(steps[i].word) || cuts::turns_all(steps[i].word) || cuts::selects_changed(steps[i].word)) && !slice::by_the_code(&t);
    let i = t.trail.iter().copied().find(|i| !t.kept.contains(i)).filter(|&i| made(i))?;
    let left = slice::result(steps, i)? & low(8 * slice::width_of(steps[i].word) as u32);
    let from_bit_0 = t.parts.get(&i).is_some_and(|part| part & 1 == 1) && (left ^ f.word()) & low(width) == 0;
    let new = || check::is_new(steps, i, check::Number::new(f.word() & low(width), width)) || logic && cuts::multiplies_two(steps[i].word) && cuts::has_no_constant(steps, i);
    (!slice::gone_back() && f.what == What::Number && from_bit_0 && new()).then_some((i, left))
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

/// `value` in the JSON, and where nothing tells whether the number has a sign and it would be below 0, the other reading, `as_signed` or `as_unsigned`.
fn value_of(shown: &str) -> Vec<(&'static str, J)> {
    let (first, other) = made::values(shown);
    std::iter::once(("value", J::Str(first.into()))).chain(other.map(|(key, n)| (key, J::Str(n.into())))).collect()
}

/// `of` in the JSON, the word that a value is a part of, and `bits`, the first and the last of the part's where it is not the lowest bytes.
fn of_word(word: Option<&Word>) -> Vec<(&'static str, J)> { of_a_word(word, true) }

/// The same where the word may have been no number of the program's: without its value.
fn of_longer(word: Option<&Word>) -> Vec<(&'static str, J)> { of_a_word(word, false) }

fn of_a_word(word: Option<&Word>, named: bool) -> Vec<(&'static str, J)> {
    let Some(word) = word else { return Vec::new() };
    let bits = word.range().map(|(lo, hi)| ("bits", J::Arr(vec![J::UInt(lo.into()), J::UInt(hi.into())])));
    [("of", J::Obj(value_of(&word.value).into_iter().filter(|_| named).chain([("size", J::UInt(word.size))]).collect()))].into_iter().chain(bits).collect()
}

/// That a value was taken out of a word, as text and as a step of the JSON, to be said now or when the word is named. `longer`: the text and the step where the word may have been no number, if a line is known.
pub(super) struct Taken { text: String, step: J, longer: Option<(String, J)>, ask: (Rc<Path>, (u64, u64)), thread: u32, named: (String, String, u32), size: u64, known: bool,
    /// Whether the step took the part out of a parameter of its function, which takes no short number: its line is that of a cut, whatever the register had above the part.
    cut: bool, masked: bool,
    /// Whether it says a line.
    lined: bool,
    /// Whether a line it says is one of optimised code, and whether what that means was said.
    near: (bool, Rc<Cell<bool>>) }

impl Taken {
    /// The part, the word, and the bit of the word that the part starts at.
    pub(super) fn named(&self) -> &(String, String, u32) { &self.named }
    /// Whether it says what `named` does, of the same bits of the same word: with its sign or without.
    pub(super) fn says(&self, (part, of, first): &(String, String, u32)) -> bool { (part, *first) == (&self.named.0, self.named.2) && same_bits(of, &self.named.1) }
    /// Whether the word is known to have been a number of the program's. It is said to be a longer value otherwise.
    pub(super) fn is_known(&self) -> bool { self.known }
    /// Says where the word was read, where no line is known that cut it. The step's `lines` are those that made its value, and this one is none.
    fn read_at(&mut self, at: &Place) {
        if self.lined || self.text.contains('\n') { return; }
        self.text = format!("{},{}", self.text, at.within("read in"));
        self.near.0 |= at.is_near();
        if let J::Obj(fields) = &mut self.step { fields.extend(at.line.iter().map(|line| ("read_at", line.clone()))); }
    }
    /// The same sentence of a longer value, where the word is `v`, which is no number of the program's, or some whole bytes of that; `None` where no line is known. As it is, where it is another one.
    pub(super) fn not_of(self, v: u64) -> Option<Taken> { if !self.is_of(v) { Some(self) } else { self.of_longer() } }
    /// Whether its word is `v`, or some whole bytes of that.
    fn is_of(&self, v: u64) -> bool { [1, 2, 4, 8].iter().any(|size| (0..=8 - size).any(|from| same_bits(&self.named.1, &(v >> (8 * from) & low(8 * size)).to_string()))) }
    /// Whether its word is a number of so many bits, with its sign or without.
    fn fits(&self, bits: u32) -> bool { first_number(&self.named.1).is_some_and(|v| (-(1 << (bits - 1))..1 << bits).contains(&v)) }
    /// The same sentence of a longer value, where a line is known. It can have been of one before.
    fn of_longer(self) -> Option<Taken> {
        if !self.known { return Some(self).filter(|taken| taken.lined); }
        let (text, step) = self.longer?;
        Some(Taken { text, step, longer: None, known: false, ..self })
    }
    /// The same whatever the word is, where the line is that of a cut in the source.
    pub(super) fn of_a_cut(self) -> Option<Taken> { if self.cut { self.of_longer() } else { None } }
    /// The same where `v` is one number of the program's: as it is, if that is the word, with its sign or without. Half of a number is none.
    pub(super) fn of_one(self, v: u64) -> Option<Taken> { if same_bits(&self.named.1, &v.to_string()) { Some(if is_in_doubt(v) { self.in_doubt() } else { self }) } else { self.not_of(v) } }
    /// The same sentence, where the word may itself be part of a longer number.
    fn in_doubt(mut self) -> Taken {
        if !self.known || self.text.contains(&may_be_part()) { return self; }
        self.text = with_doubt(&self.text, &self.named.1);
        if let J::Obj(fields) = &mut self.step {
            for (name, of) in fields.iter_mut() { if let ("of", J::Obj(of)) = (*name, of) { of.push(("may_be_part", J::Bool(true))); } }
        }
        self
    }
    /// Whether the line that it names is that of a mask which is proven to have cut the number (`Exec::is_masked_off`).
    pub(super) fn is_masked(&self) -> bool { self.masked }
    /// The bytes that the word has, and the bit of it that the part starts at.
    pub(super) fn place(&self) -> (u64, u32) { (self.size, self.named.2) }
}

/// How a store wrote what is followed with more above it (`Exec::wrote_as_one`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wrote {
    /// The rest was put beside it, or there is none.
    Apart,
    /// A sum left it, in a type of no more bits than are followed: the rest is nothing of the program's, and no line cut the value out of it.
    Short,
    /// All of it, this, was one number.
    One(u64),
    /// Nothing shows that this, which it wrote, is one number of the program's (`Exec::is_one`).
    Longer(u64),
    /// A sum left it, or the register had been saved: the part of the program before the store has to be asked.
    Unsure,
}

impl Went {
    pub(super) fn say_taken<W: Write>(&mut self, out: &mut W) -> Result<(), String> {
        // Whether the word was one number was asked with no more steps to go back.
        if slice::gone_back() { self.taken.clear(); }
        for taken in std::mem::take(&mut self.taken) {
            for l in taken.text.lines() { line(out, format_args!("{l}"))?; }
            say_near(out, taken.near.0, &taken.near.1)?;
            self.steps.push(taken.step);
            (self.ask, self.thread, self.named, self.known) = (Some(taken.ask), Some(taken.thread), Some(taken.named), taken.known);
        }
        Ok(())
    }

    /// Says a line of a longer value that isn't named. Nothing after the sentence changes because of it: what was named before stays named.
    pub(super) fn say_line<W: Write>(&mut self, taken: Taken, out: &mut W) -> Result<(), String> {
        let (before, named, known) = (std::mem::take(&mut self.taken), self.named.clone(), self.known);
        self.taken = vec![taken];
        self.say_taken(out)?;
        (self.taken, self.named, self.known) = (before, named, known);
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

    /// How many bits the register that the store `lw` wrote has below the `size` bytes at `addr`. `None` where `lw` is no store, or none that says so: not all of the bytes are of one register, or
    /// they lie above the first 8 of a vector register, where a number has its own first bit. The answer has one line less then, or where the store can't be reached. What is looked at for that
    /// line alone takes nothing from the budget of the chase, which goes on as without it.
    pub(super) fn bits_under(&mut self, lw: &J, addr: u64, size: u64) -> Result<Option<u32>, String> {
        let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(lw, "kind"), position_of(lw), thread_of(lw)) else { return Ok(None) };
        let (at, counting) = ((self.n, self.k, self.phase), std::mem::replace(&mut self.budget.borrow_mut().counting, false));
        let there = self.reach(n as usize, k).and_then(|_| self.step_here(thread));
        let back = if there.is_err() { self.recover(at) } else { Ok(()) };
        self.budget.borrow_mut().counting = counting;
        if let Err(why) = &there { check::stands(Some(false), || format!("which bits the store at ({n}, {k}) wrote: {why}")); }
        back?;
        let Ok((step, word)) = there else { return Ok(None) };
        Ok(slice::stored(&Step { word: word.unwrap_or(0), ..step }, addr, size).filter(|live| live.hi <= 8).map(|live| 8 * live.lo as u32))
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
                say_near(out, at.is_near(), &self.near)?;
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
            let mut s = match self.settle(&mut w, end, live, f) {
                Ok(s) => s,
                // Its searches are what can find the budget spent.
                Err(e) if e.starts_with(super::TOO_FAR) => return self.stop(went, e, None, out),
                Err(e) => return Err(e),
            };
            if s.trace.end != End::Done {
                if matches!(s.trace.end, End::Window(_)) { self.say_the_cut_before(&w, text.take().unwrap_or((end, live, stored)), f, went, out)?; }
                return self.tell(w, end, s, f, went, out);
            }
            let mut found = self.made_another(&w, text.take().unwrap_or((end, live, stored)), &s, seen, f, went, out)?;
            if let Another::None = found { found = self.left_more(&w, (end, stored), &s, f, went, out)?; }
            if let Another::None = found { found = self.only_widened(&w, &s, f, went, out)?; }
            match found {
                // What a sum left above the value can be nobody's number, and then no other line cut it. In a type of as many bits as the value has, the sum made that.
                Another::None if went.held.as_ref().is_some_and(|held| same_bits(&held.named().0, &f.shown))
                    && cuts::sum_of(&w.steps, &s.trace).or_else(|| cuts::logic_of(&w.steps, &s.trace).filter(|&i| self.is_shortened(&w, i, f.width()))).is_some_and(|i| self.optimised(w.steps[i].pc) != Some(false) || self.type_of_sum(&w, i) != Some(f.width())) => {
                    let made = cuts::sum_of(&w.steps, &s.trace).and_then(|i| Some((i + 1, slice::destination(w.steps[i].word)?)));
                    self.stop_where_it_waited(&w, (end, made), f, went, out)?;
                    return Ok(Turn::End);
                }
                Another::None if self.is_cut_on_no_line(&w, &s, f)? => {
                    let made = self.last_made(&w, &s, f, made_by(&w.steps, &s.trace, &slice::arithmetic(&w.steps, &s.trace)));
                    self.stop_in_longer(&w, made.and_then(|i| Some((i + 1, slice::destination(w.steps[i].word)?))), f, went, out)?;
                    return Ok(Turn::End);
                }
                Another::None => {
                    if let Some(at) = self.cut_in_a_callee(&w, &s, f, went)? { return self.stop(went, format!("{} was cut from {}{}", f.shown, made::LONGER, at.at()), Some((&w, &at)), out); }
                    return self.tell(w, end, s, f, went, out);
                }
                Another::Made(i, bits) if s.trace.trail.contains(&i) && self.is_on_its_line(&w, &s, (i, bits), f)? => {
                    s.maker = Some((i, bits));
                    return self.tell(w, end, s, f, went, out);
                }
                // The line of what only cut its register is no answer.
                Another::Made(..) => return self.stop(went, MAY_NOT_BE.into(), None, out),
                Another::End => return Ok(Turn::End),
                Another::Of { k, reg, size } => (end, live, stored) = (k, Live { reg: Reg::X(reg), lo: 0, hi: size }, None),
            }
        }
    }

    /// The first step, going back from `end`, that made the number of another one whose lowest bits it handed on (`cuts::walk`): say so, and where the chase goes on
    /// with that one. `f` becomes it. Of a number that was cut out of a word which was not one, or is not known to have been, what was cut out is followed on. `s`: its trace.
    #[allow(clippy::too_many_arguments)]
    fn made_another<W: Write>(&mut self, w: &Window, (end, live, stored): (u64, Live, Option<u64>), s: &Settled, seen: &[Seen], f: &mut Followed, went: &mut Went, out: &mut W) -> Result<Another, String> {
        let from = match (stored, live.reg) {
            (Some(addr), Reg::X(_)) => cuts::From::Memory { addr, narrow: true },
            (None, Reg::X(reg)) if live.lo == 0 => cuts::From::Register(reg),
            _ => { f.most = None; return Ok(Another::None); }
        };
        if f.what != What::Number { f.most = None; return Ok(Another::None); }
        // Where no memory went into it, what it was divided by, or what was taken from it, is as much of the answer as the number itself.
        let by_code = s.inputs.is_empty() || s.is_of_the_codes_text();
        // Some bits of a word, or all of the number.
        let own = f.cut.as_ref().map_or(Bits { first: 0, width: f.width() }, |(_, bits)| *bits);
        let mut waits = None;
        let mut walk = |from| cuts::walk_on(&w.steps, w.at(end) + usize::from(stored.is_some()), from, f.word(), own, f.most.unwrap_or(own.width), f.is_positive(), &mut waits);
        let (met, mut loaded) = walk(from);
        // A sum in a short type left more than its number: bits 0 to 6 of 0 less 1 in a `u8` are of 255, which a sentence can have named.
        let (mut met, mut short) = self.in_its_type(w, met, f.width());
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
            if first == 0 && narrow.is_none() && !said(went.named.as_ref(), word, size, 0) {
                let found;
                (found, loaded) = walk(cuts::From::Memory { addr, narrow: false });
                (met, short) = self.in_its_type(w, found, f.width());
            }
            // How much it left is known by the load itself.
            else if let Some(met) = met.as_mut().filter(|_| first == 0) { met.kept = narrow.as_ref().map_or(f.width(), |narrow| narrow.kept); }
        }
        // Whole bytes that were taken out of a word are not said to be until the word is named.
        if let Some(met) = met { if went.taken.iter().any(|taken| said(Some(taken.named()), met.word, met.size, met.first)) { went.say_taken(out)?; } }
        let most = f.most;
        f.most = f.most.and(loaded.map(|(_, most)| most));
        // The step that had another number first, after the one that had made it, where that is in this window.
        let (mut cut, mut waited) = (None, false);
        let met = match (met, live.reg) {
            (Some(met), _) => met,
            // It was computed as some bits of a longer number. Where one line did both, that line computed it.
            (None, Reg::X(reg)) => match cuts::more_of(&w.steps, w.at(end), reg, (8 * live.lo as u32 + own.first, own.width), f.word()) {
                Some((met, Some(by))) if !self.on_its_makers_line(w, &met, by)? => { cut = Some(by); let (own, of) = self.in_its_type(w, Some(met), f.width()); short = of; own.unwrap_or(met) }
                // What was said of the register that is followed, before the same step, leads no further.
                Some((met, None)) if (w.k(met.from) < end || !self.in_its_type(w, Some(met), f.width()).0.is_some_and(|met| said(went.named.as_ref(), met.word, met.size, met.first))) && self.cut_later(w, end, stored, &met, f.width()) => {
                    let (own, of) = self.in_its_type(w, Some(met), f.width());
                    short = of;
                    own.unwrap_or(met)
                }
                // Some higher bits of a register that was put away before the window: the step that took them out is known (T5-ds).
                // Not where these steps show what put them there: that line can have had more, the 11 of `(11 << 5 | 23) >> 5 & 7`, and the 3 was made where it was taken out.
                _ => match waits.filter(|met: &cuts::Met| matches!(met.at, cuts::At::Step(i) if self.optimised(w.steps[i].pc) != Some(false))
                    && !cuts::is_made_in_place(&w.steps, met.from, met.reg, Bits { first: met.first, width: met.kept }.mask())) { Some(met) => { waited = true; met } None => return Ok(Another::None) },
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
                    *f = Followed { shown: f.shown.clone(), expected: f.expected, typed: f.typed, ..Followed::wide(left & low(8 * size as u32), size, None, f.signed.filter(|&signed| signed || !f.guessed)) };
                    return Ok(Another::Of { k: w.k(i + 1), reg, size });
                }
                return Ok(Another::None);
            }
            if cuts::divides(word) && self.on_its_makers_line(w, &met, i)? { return Ok(Another::None); }
        }
        if met.did == cuts::Did::Changed {
            let cuts::At::Step(i) = met.at else { return Ok(Another::None) };
            // `t & 0xff0` of a `t` that is `s->id * n`: the mask had all that the product left. What the value came from is said by its trace then.
            if !self.was_a_number(w, &met, i, f.width())? { return self.past_longer(w, (end, live), i, f, went, out); }
            let before = check::Number::new(met.word, met.bits.min(8 * met.size as u32));
            let did = check::both(check::had(&w.steps, i, before), check::changed(&w.steps, i, before));
            // One that was right is wrong from that step on, whatever later ones made of it.
            let did = if expected { did } else { check::both(did, check::made(&w.steps, i, f.as_bits(), None)) };
            if !check::stands(did, || format!("{} was computed from {}: {}", f.shown, met.word, check::at(&w.steps, i))) { return self.struck(went, out); }
            if self.one_more(went, out)?.is_some() { return Ok(Another::End); }
            let made = 8 * slice::width_of(w.steps[i].word) as u32;
            // All that the step made needs all that it was made of.
            if check::asked_for() && !slice::result(&w.steps, i).is_some_and(|left| f.is_all_of(left & low(made), made)) {
                self.keep_named(w, &met, slice::trace_some(&w.steps, w.at(end), live.reg, f.bits_in(live)), format!("{} was computed from {}", f.shown, met.word));
            }
            let of = Followed::wide(met.word, met.size, most, f.signed.filter(|&signed| signed || !f.guessed)).untold();
            self.say_its_line(w, s, f, Some(i), went, out)?;
            let at = self.place_of_claim(w, i)?;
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
        // `a as u8 + b` leaves 4669 of 4660 and 9 in its register, and the number was 61.
        let plain = self.optimised(w.steps[met.from].pc) == Some(false);
        let sum = cuts::maker(&w.steps, met.from, met.reg, met.bits).filter(|&i| met.first == 0 && matches!(met.kept, 8 | 16) && short.is_none() && slice::adds_up(w.steps[i].word) && slice::width_of(w.steps[i].word) == 4);
        match sum.map(|i| (i, self.whole_operands(w, i, plain, (met.kept, f.signed == Some(true))))) {
            // Of fewer bits than the sum has in its type, another step made the number.
            Some((i, cuts::Operands::Cut)) => return Ok(if met.kept <= f.width() || f.is_all_of(met.word & low(met.kept), met.kept) { Another::Made(i, met.kept) } else { Another::None }),
            // 70001 is no number of the program's, and the sum's line didn't make the 113 of the 4465 either, but for one line that did both. In optimised code nothing shows whether a result
            // below 0 was one: 56 of the -200 that `a - b * 3` made in C.
            Some((i, cuts::Operands::Short | cuts::Operands::Below)) => {
                if let cuts::At::Step(j) = met.at { if self.on_one_line(w, i, j)? { return Ok(Another::None); } }
                return self.stop_at_cut(w, Some(end), i, match met.at { cuts::At::Step(j) => Some(j), _ => None }, f, went, out);
            }
            _ => {}
        }
        let bytes = &met.word.to_le_bytes()[..met.size as usize];
        let of = |kept: u32| Word::new(bytes, Bits { first: met.first, width: kept }, met.signed.then_some(true), false);
        let Some(mut word) = of(cuts::told(&w.steps, &met)) else { return Ok(Another::None) };
        let made = cuts::maker(&w.steps, met.from, met.reg, met.bits).filter(|&i| met.first == 0 && slice::adds_up(w.steps[i].word) && 8 * slice::width_of(w.steps[i].word) as u32 == met.bits);
        let by_type = short.map(|short| made::show(bytes, Some(short.signed), false, false)).or_else(|| made.and_then(|i| self.shown_by_type(w, i, (met.word, met.bits))));
        if let Some(shown) = &by_type { word.value = shown.clone(); }
        // `x << 8 | x >> 8` in 4 bytes has one of the 2 bytes twice: the cast that leaves it out cuts nothing of the number, and the 4 bytes are none.
        if met.first == 0 && met.kept < 64 && met.word >> met.kept != 0 {
            let again = met.word >> met.kept;
            let t = slice::trace_bits(&w.steps, met.from, met.reg, low(met.bits));
            if again == f.word() & low(64 - again.leading_zeros()) && t.trail.first().is_some_and(|i| t.joins.contains(i)) { return Ok(Another::None); }
        }
        if met.first == 0 && cuts::is_shifted_turn(&w.steps, met.from, met.reg, met.bits) { return Ok(Another::None); }
        // Code that is not optimised shifts the number that the program has.
        if met.first == 0 && self.optimised(w.steps[met.from].pc) != Some(false) && cuts::is_shifted_below_zero(&w.steps, met.from, met.reg, f.width().min(met.kept)) { return Ok(Another::None); }
        if let Some(word) = cuts::goes_back(&w.steps, met.from, met.reg).filter(|_| met.first == 0) { if !self.are_numbers(w, &[word], met.kept)? { return Ok(Another::None); } }
        // So it does for `(s->seq + 1) & 0xfff`, which puts nothing back. A cast of what was calculated with whole words is one of a number. No type has 24 bits.
        let masked = !matches!(met.kept, 8 | 16 | 32 | 64);
        let calculated = cuts::calculated_of(&w.steps, met.from, met.reg, met.bits).filter(|(_, whole)| met.first == 0 && (masked || !whole));
        if let Some((of, _)) = calculated.as_ref().filter(|_| self.optimised(w.steps[met.from].pc) != Some(false)) {
            if !self.are_numbers(w, of, met.kept)? {
                // The mask is the line that made it, unless it came after a system call: the calculation made the longer number then.
                if met.at != cuts::At::LaterLoad && (met.at != cuts::At::Nowhere || cut.is_some() && !masked) { return Ok(Another::None); }
                // The characters of a text are no words, and the number that was parsed from them is one.
                let alone = self.came_alone(w, &met)?;
                if alone { self.stop(went, format!("{} may have been a number of its own in {}", f.shown, word.value), None, out)?; } else { self.stop_in_longer(w, Some((met.from, met.reg)), f, went, out)?; }
                return Ok(Another::End);
            }
        }
        // A load left out what lies beside a member, of which fewer bits are followed than it has.
        if met.at == cuts::At::LaterLoad && met.first == 0 && met.kept > f.width() && !f.is_all_of(met.word & low(met.kept), met.kept) { return Ok(Another::None); }
        // What was kept, with its sign in more bits, is another number than that, which the step made of it.
        if met.kept < f.width() && f.word() >> met.kept != 0 && f.signed != Some(true) { return Ok(Another::None); }
        let how = match how {
            // All that a sum in a short type left of its own is one number.
            _ if short.is_some() => cuts::How::One,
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
        // In code that isn't optimised a step calculates with one number, `^` and `|` too: 821 of 308 and 513, as long as it stays in its register, or is what its function returned. A bitfield's word is stored.
        let joined = Some(()).filter(|_| met.first == 0 && how == cuts::How::Apart).and_then(|_| cuts::maker(&w.steps, met.from, met.reg, met.bits)).filter(|&i| cuts::is_logic(w.steps[i].word) || plain && cuts::turns_all(w.steps[i].word));
        let how = match (joined, met.at) {
            (Some(i), _) if plain => if cuts::held(&w.steps, met.from, met.reg).1 == Some(i) || cuts::is_returned(&w.steps, i) { cuts::How::One } else { how },
            // In optimised code it can be `x as u8 ^ y as u8`, which the caller only widened. `low(x ^ y)` cut its parameter. Of the caller's, neither line is known to have made the byte.
            (Some(i), cuts::At::Step(j)) if matches!(met.kept, 8 | 16) && cuts::returned_to(&w.steps, i, j).is_some() => {
                // The line that made the byte is said all the same: `b.rotate_left(1)` is one `orr`, and whether that was cut before it or after, it made those bits.
                self.say_the_line_that_made_it(w, (met.from, met.reg), f, went, out)?;
                self.stop(went, format!("{} may have been a number of its own in {}", f.shown, made::LONGER), None, out)?;
                return Ok(Another::End);
            }
            _ => how,
        };
        // What `x + 1000` left is no number of the program's where optimised code needed only a byte of it. A member that was counted up is one by itself. A load of fewer bytes than were stored
        // shows that all of the number lay in memory. One that a sentence named had been asked about.
        let stored = met.at == cuts::At::LaterLoad && narrow.is_some();
        let shortened = Some(()).filter(|_| !(plain || stored || said && went.known)).and_then(|_| cuts::maker(&w.steps, met.from, met.reg, met.bits)).filter(|&i| how != cuts::How::Apart || cuts::is_logic_with_the_codes(&w.steps, i))
            .filter(|&i| self.is_shortened(w, i, met.first + met.kept));
        if let Some(i) = shortened {
            if let cuts::At::Step(j) = met.at {
                if self.on_one_line(w, i, j)? { return Ok(Another::Made(i, met.kept)); }
                if (cuts::stays(&w.steps, i, met.from) || self.is_the_sources_cut(w, &met)) && !self.is_said_where_it_was_made(w, &met, f)? {
                    let at = self.place_of_cut(w, j)?;
                    if at.line.is_some() { went.taken = vec![self.part_at(w.n, w.thread, &at, f, &word, false)]; went.say_taken(out)?; }
                }
            }
            self.stop_in_longer(w, Some((met.from, met.reg)).filter(|_| met.first == 0), f, went, out)?;
            return Ok(Another::End);
        }
        // A mask of 13 bits is no cast: the number that it cut is the program's where a calculation of whole numbers made it, `(a + b) & 0x1fff`.
        let masked = masked && calculated.is_some_and(|(_, whole)| whole || self.optimised(w.steps[met.from].pc) != Some(false));
        let how = if how == cuts::How::Unknown && met.first == 0 && (masked || self.is_a_sum(w, &met)?) { cuts::How::One } else { how };
        // What optimised code calculated for a few bits can have had all of a word with several members in it: `t >> 3 & 0xff` of a `t` that is `s->id * n`. That is no number of the program's
        // then, and the calculation made the bits. A cast took them out on its own line, of a value that is not to be named. One to 32 bits is not asked: it is mostly one of a number.
        let cast = met.first == 0 && matches!(met.kept, 8 | 16 | 32);
        // The net asks how each word that went in was written, and doesn't know that all of the sum was needed.
        let needed = how == cuts::How::One && !plain && met.first == 0 && cuts::maker(&w.steps, met.from, met.reg, met.bits)
            .is_some_and(|i| 8 * slice::width_of(w.steps[i].word) as u32 == met.bits && cuts::is_with_the_codes(&w.steps, i) && self.was_needed_whole(w, i));
        let proven = match how {
            // It was said to be a part of this word, which was known to be the program's where it was read.
            _ if said && went.known || needed || short.is_some() => true,
            cuts::How::One | cuts::How::Unknown => self.came_alone(w, &met)?,
            _ => true,
        };
        // The walk ended at the load that read all of the number, and nothing is left to ask: the trace says this cut with its line, and goes on from there.
        if waited && proven && how == cuts::How::Unknown { return Ok(Another::None); }
        let (was_one, how) = (how == cuts::How::One, if proven { how } else { cuts::How::Unknown });
        if !proven && was_one && !cast {
            // After a system call no line is known that made them, and the word is not to be named.
            if met.at != cuts::At::LaterLoad { return Ok(Another::None); }
            self.stop_in_longer(w, Some((met.from, met.reg)).filter(|_| met.first == 0), f, went, out)?;
            return Ok(Another::End);
        }
        // So did a division by a constant, which is a product and a shift.
        if let (cuts::At::Step(i), false) = (met.at, met.first == 0 || said) { if self.on_its_makers_line(w, &met, i)? { return Ok(Another::None); } }
        let (all, own) = (check::Number::new(met.word, 8 * met.size as u32), check::Number::new(f.word(), f.width().min(met.kept)));
        // A step that left the number there with the rest of its bits took nothing out of it, as a mask of what lies above a struct in its register: the one after it that did is named.
        let at = match met.at {
            cuts::At::Step(i) if check::left_there(&w.steps, i, all, own, met.first) => {
                let came = slice::trace_some(&w.steps, w.at(end), live.reg, f.bits_in(live));
                let mut by: Vec<usize> = came.trail.iter().chain(&came.kept).copied().filter(|&j| j > i).collect();
                by.sort_unstable();
                by.into_iter().find(|&j| check::took(&w.steps, j, all, own, met.first) && !cuts::ends_a_turn(&w.steps, j)).map_or(met.at, cuts::At::Step)
            }
            at => at,
        };
        // Some bits of what a later step read are followed, and that step left out the rest of them. One that only moved the number took nothing out of it.
        let at = match at { cuts::At::Step(i) if f.cut.is_some() && met.first == 0 && check::left_whole(&w.steps, i, all, own) => cuts::At::Nowhere, at => at };
        // Nor did a mask that found the number by itself in its register: `& 0x1fff` of 4485.
        let at = match at { cuts::At::Step(i) if met.first == 0 && (self.had_alone(w, i, own)? || f.signed == Some(true) && check::had_signed(&w.steps, i, own)) => cuts::At::Nowhere, at => at };
        let met = cuts::Met { at, ..met };
        let had = match met.at { cuts::At::Step(i) => {
            // The step had all that the sum had left.
            let (word, bits) = short.map_or((met.word, met.bits), |short| short.left);
            check::had_whole(&w.steps, i, check::Number::new(word, bits), own, met.first)
        }, _ => None };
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
            // A caller that only widens what a function returned didn't cut it. The function did, and no step says where.
            cuts::At::Step(i) => {
                let whole = self.only_unpacked(w, i, f)?;
                let at = if whole || matches!(how, cuts::How::One | cuts::How::Unknown) && self.is_said_where_it_was_made(w, &met, f)? { Place::unknown(w.k(i)) } else { self.place_of_cut_of(w, i, if proven && met.size == 8 && slice::width_of(w.steps[i].word) == 8 { 64 } else { 32 })? };
                Some(Narrow { n: w.n, thread: w.thread, at, kept: met.kept })
            }
            cuts::At::Nowhere => {
                // The step that left the bits by themselves took them out, and not one that put the number beside another or turned it round.
                let took = cut.filter(|&i| slice::result(&w.steps, i).is_some_and(|left| f.as_bits().is_alone(left & low(8 * slice::width_of(w.steps[i].word) as u32))));
                // The upper half of what a function was given comes to the lower one's place in one step, which is the line of `(n >> 32) as u32`.
                let halved = took.is_some_and(|i| cuts::swaps_halves(w.steps[i].word) && f.width() == 32 && met.first == 32);
                let at = match took { Some(i) if halved => self.place(w, w.k(i))?, Some(i) => Place { line: None, ..self.place(w, w.k(i))? }, None => Place::unknown(w.k(met.from)) };
                Some(Narrow { n: w.n, thread: w.thread, at, kept: met.kept })
            }
        };
        // A word that a load read has to have been there as the program's.
        let there = match how {
            cuts::How::Loaded(_) => match slice::trace_bits(&w.steps, met.from, met.reg, low(met.kept) << met.first).inputs.first().copied() { Some(input) => self.was_there(w, &input, None)?, None => false },
            _ => true,
        };
        // Where the line that cut the number which the assert expected calculated it too, what it calculated with says more than that the number was right there. That is so where each of
        // those is said whole. Of `(993 - 1000) as u8` they would be said as their low bytes, which don't add up to anything: there the cut comes first.
        if met.first == 0 && f.expected.is_some_and(|e| e.is_shown(&word.value)) {
            if let (Some(p), Some(i)) = (place.as_ref().filter(|p| p.at.line.is_some()), cuts::maker(&w.steps, met.from, met.reg, met.bits)) {
                let by = self.place(w, w.k(i))?;
                if by.line == p.at.line && by.nearest == p.at.nearest && takes_whole(&w.steps, i, met.kept, f.signed == Some(true)) { return Ok(Another::None); }
            }
        }
        // The one that waited (`Went::held`) knows the line that took it.
        let held = if place.is_some() && proven && there { went.held.take_if(|held| held.says(&(f.shown.clone(), word.value.clone(), met.first))) } else { None };
        let cut = self.is_the_sources_cut(w, &met) || matches!(met.at, cuts::At::Step(i) if self.cuts_what_it_had(w, i));
        // A register that was put away for a call comes back whole, and the mask after that can have made a short number longer, which was cut before.
        let put_away = !plain && matches!(how, cuts::How::Loaded(_)) && slice::trace_bits(&w.steps, met.from, met.reg, low(met.kept) << met.first).inputs.first().is_some_and(|input| cuts::restores(&w.steps[input.at], input.addr));
        let place = place.map(|p| if put_away && !cut { Narrow { at: Place { line: None, ..p.at }, ..p } } else { p });
        let mut taken = held.or_else(|| place.as_ref().map(|p| Taken { cut, lined: p.at.line.is_some(), ..self.part_at(p.n, p.thread, &p.at, f, &word, proven && there) }));
        if let (Some(taken), cuts::At::Step(j)) = (&mut taken, met.at) { taken.masked = proven && met.first == 0 && place.as_ref().is_some_and(|p| self.is_masked_off(w, j, &p.at)); }
        if let (Some(taken), cuts::How::Loaded(load), true) = (&mut taken, how, plain && proven && there && met.first == 0) {
            if let Some(at) = self.place_of_read(w, load, &met)? { taken.read_at(&at); }
        }
        // A cast to 32 bits is not asked about above, and neither is it here.
        if check::asked_for() && proven && !needed && taken.is_some() && !matches!(how, cuts::How::Apart | cuts::How::Loaded(_)) && !(cast && met.kept == 32) {
            self.keep_named(w, &met, slice::trace_some(&w.steps, w.at(end), live.reg, f.bits_in(live)), format!("{} is {}", f.shown, word.said()));
        }
        match how {
            cuts::How::Apart => return Ok(Another::None),
            // How the word was written says whether it was one number.
            cuts::How::Loaded(_) => {
                went.wider = taken.filter(|taken| there || met.first == 0 || taken.cut);
                return Ok(Another::None);
            }
            _ => if let Some(taken) = taken {
                // A line after the one that cut it can have taken it out of the word that it was put into.
                self.say_its_line(w, s, f, Some(if let cuts::At::Step(j) = met.at { j.max(met.from) } else { met.from }), went, out)?;
                went.taken = vec![taken];
                went.say_taken(out)?;
            }
        }
        // The line that calculated the longer number didn't make the bits that a cast took out of it on another one.
        if !proven && met.first == 0 && self.is_of_another_line(w, &met)? {
            self.stop_in_longer(w, Some((met.from, met.reg)), f, went, out)?;
            return Ok(Another::End);
        }
        if how == cuts::How::Unknown && met.first > 0 {
            // Where nothing below the member had a part in the calculation, it made the member of what it was given in that place, also where the word is one number.
            let own = Bits { first: met.first, width: met.kept };
            // The -1 of a `w >> 8` with a sign is there as the 16777215 that 24 bits hold, which is no number of the program's.
            let below = f.signed == Some(true) && f.word() >> (f.width() - 1) & 1 == 1;
            if !below && cuts::is_made_in_place(&w.steps, met.from, met.reg, own.mask()) {
                let part = Input { addr: 0, size: met.size, at: 0, float: false, cut: Some(own) };
                *f = Followed { expected: f.expected, typed: f.typed, ..Followed::input(&part, bytes.to_vec(), f.signed.filter(|signed| !signed)) };
                return Ok(on);
            }
            // What made the word is no answer for a number of its own that lay in it, and the other way round.
            self.stop(went, format!("{} may have been a number of its own in {}", f.shown, if proven { &word.value } else { made::LONGER }), None, out)?;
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
                let next = lowest(met.kept, if positive { Some(false) } else { f.signed });
                // One that is said both ways stays so.
                *f = Followed { expected: f.expected, typed: f.typed, ..if f.is_both() && next.cut.is_none() { next.untold() } else { next } };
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
        if let Some(shown) = by_type { f.shown = shown; }
        Ok(on)
    }

    /// Where step `load` read all of the word that `met` is of, in a function that returned it and whose type has no more bits than were kept: `*n as u8`, for which unoptimised code has no instruction.
    /// It can have read more bytes, with zeros above the word: a `u64` whose lowest 4 bytes the caller put away.
    fn place_of_read(&mut self, w: &Window, load: usize, met: &cuts::Met) -> Result<Option<Place>, String> {
        let input = slice::trace_bits(&w.steps, met.from, met.reg, low(met.kept)).inputs.first().copied().filter(|input| input.at == load);
        let read = |input: &Input| Some((slice::loaded_with(&w.steps[load], input.addr, 1)?, slice::read_into(&w.steps[load], input.addr, input.size)?, w.steps.get(load + 1)?));
        let whole = input.and_then(|input| read(&input).map(|read| (input.addr, read)))
            .is_some_and(|(from, ((addr, size), (reg, lo), next))| (addr, lo) == (from, 0) && size >= met.size && size <= 8 && next.x[usize::from(reg)] & low(8 * size as u32) == met.word);
        let (Some(input), Some(ret)) = (input.filter(|_| whole), cuts::returned_by(&w.steps, load)) else { return Ok(None) };
        // What was put away in the function's own frame for a call has the line of the call when it comes back. The frame ends where `sp` is at the `ret`, and can begin 128 bytes under it.
        let own = w.steps[load].x[31].saturating_sub(128)..w.steps[ret].x[31];
        if own.contains(&input.addr) || matches!(decode(w.steps[load].word), Insn::Load { base: 29 | 31, .. }) { return Ok(None); }
        if !matches!(self.returns(w.steps[ret].pc), crate::source::Returned::Bits(bits) if bits <= met.kept) { return Ok(None); }
        Ok(Some(self.place(w, w.k(load))?).filter(|at| at.line.is_some()))
    }

    /// `check::had_alone`, but where a mask of 4 bytes found the number by itself in a longer one: it left out what lay above that too. Something above the 4 bytes of a shorter number is nothing of it.
    fn had_alone(&mut self, w: &Window, i: usize, n: check::Number) -> Result<bool, String> {
        if !check::had_alone(&w.steps, i, n) { return Ok(false); }
        let step = &w.steps[i];
        let had = |run: &crate::bits::Run| step.x[usize::from(run.reg)];
        // With copies of its sign above it, it is a number of 4 bytes.
        let Some(run) = crate::bits::taken(step.word, step.nzcv, &step.x).filter(|run| run.first == 0 && had(run) >> 32 != 0 && had(run) >> 31 != 0x1_ffff_ffff) else { return Ok(true) };
        self.had_no_more((w.n, w.k0, w.thread), &w.steps, i, (run.reg, 32), true)
    }

    /// Whether step `i` took bits out of a number that its function had been given whole, or had back whole (`given_whole`, which `place_of_cut` asked for): its line cut it, in optimised code too.
    fn cuts_what_it_had(&self, w: &Window, i: usize) -> bool {
        let step = &w.steps[i];
        let had = self.given_whole.contains(&(w.n, w.k(i))) && crate::bits::taken(step.word, step.nzcv, &step.x).is_some();
        // A function in C widens what it returns, on the line of its `return`.
        had && self.optimised(step.pc) != Some(false) && self.returns(step.pc) != crate::source::Returned::Widened
    }

    /// Whether step `k`, in code known to be unoptimised, took bits down out of its register as only a line of the program does there: a shift, or a mask that is no type's.
    fn takes_bits_out(&self, w: &Window, k: u64) -> bool {
        k.checked_sub(w.k0).map(|i| i as usize).filter(|&i| i < w.steps.len()).is_some_and(|i| self.step_takes_bits_out(&w.steps, i))
    }

    /// The same of step `i` of `steps`.
    pub(super) fn step_takes_bits_out(&self, steps: &[Step], i: usize) -> bool {
        let step = &steps[i];
        crate::bits::taken(step.word, step.nzcv, &step.x).is_some_and(|run| run.first > 0 || !matches!(run.len, 1 | 8 | 16 | 32))
            && self.optimised(step.pc) == Some(false) && !cuts::divides(step.word) && !cuts::ends_a_turn(steps, i) && !cuts::is_of_a_product(steps, i) && !cuts::lays_out(steps, i)
    }

    /// The step nearest to the value that took it out of a register with other numbers beside it, of a longer value, or the first such step on its line: `w >> 5 & 7` takes the value out in two. `after`: the step that
    /// the next sentence names, and then only later ones on other lines are asked. `None` where the word is said with its number below, or no line is known.
    fn taken_out_of_several(&mut self, w: &Window, s: &Settled, f: &Followed, after: Option<usize>) -> Result<Option<Taken>, String> {
        if f.what != What::Number || !s.turned.is_empty() { return Ok(None); }
        let mut found: Option<(usize, Place, Word)> = None;
        for take in s.trace.taken.iter().filter(|take| after.is_none_or(|after| take.at > after)) {
            if !self.takes_bits_out(w, w.k(take.at)) || after.is_some() && cuts::is_of_a_turn(&w.steps, take.at) { continue; }
            if let Some((i, ..)) = &found { if !self.on_one_line(w, *i, take.at)? { break; } }
            let bits = Bits::of(take.bits);
            let Some((of, all)) = take.of(&w.steps).and_then(|of| { let all = made::le(&of)?; Some((of, all)) }) else { continue };
            let own = check::Number::new(f.word(), f.width().min(bits.width));
            let whole = f.word() & !low(bits.width) == 0 || f.is_below();
            if !whole || !check::part_of(own, check::Number::new(all, 8 * of.len() as u32), bits.first) { continue; }
            // That word is said below, or was one number. What a calculation made as some bits of it is neither.
            if after.is_none() {
                if s.words.iter().any(|(_, word)| word.all == all) || s.numbers.iter().filter_map(Number::part).any(|word| word.all == all) { return Ok(None); }
                // The digits of a number that a text spells were calculated with, so every word that it was put into looks like one number, and the answer goes on with the text and not with the word.
                // The one digit of a text that was read here is taken out of its character, which is no such word.
                let digit = (0x30..=0x39).contains(&all);
                let of_a_text = s.itself.is_some() && !digit || s.inputs.iter().any(|(input, _)| s.number(input).is_some());
                if !of_a_text && self.is_one((w.n, w.k0, &w.steps), (take.at, take.reg), (take.bits, low(8 * of.len() as u32)), false)? { return Ok(None); }
            }
            let at = self.place_of_cut(w, take.at)?;
            if at.line.is_none() || !at.own { continue; }
            if let Some(word) = f.word_of(&of, bits, false) { found = Some((take.at, at, word)); }
        }
        let Some((i, at, word)) = found else { return Ok(None) };
        if let Some(after) = after { if self.on_one_line(w, after, i)? { return Ok(None); } }
        Ok(Some(self.part_at(w.n, w.thread, &at, f, &word, false)))
    }

    /// Whether the line of the step where `met` was cut is that of a cut in the source, whatever the number was, so that it can wait for the answer to stop (T5-ds): a mask, a field or a shift took bits out, and
    /// not a store, a load, a move or the end of a turn. The lowest 8, 16 or 32 bits can be a short type that is made longer, by its function too; there the function has to have cut a parameter of its own, and
    /// takes no short number. The shift after a product can be a division's.
    fn is_the_sources_cut(&self, w: &Window, met: &cuts::Met) -> bool {
        let cuts::At::Step(i) = met.at else { return false };
        if crate::bits::taken(w.steps[i].word, w.steps[i].nzcv, &w.steps[i].x).is_none() || cuts::ends_a_turn(&w.steps, i) { return false; }
        if met.first > 0 || !matches!(met.kept, 1 | 8 | 16 | 32) { return !cuts::is_of_a_product(&w.steps, i); }
        self.cuts_a_parameter(w, 0, i) && self.returns(w.steps[i].pc) != crate::source::Returned::Widened
    }

    /// `f` came from before the window: a register had it over a system call, and nothing tells what made it. The step after that which cut it out of the register is known, and its line is said.
    fn say_the_cut_before<W: Write>(&mut self, w: &Window, (end, live, stored): (u64, Live, Option<u64>), f: &Followed, went: &mut Went, out: &mut W) -> Result<(), String> {
        let from = match (stored, live.reg) {
            (Some(addr), Reg::X(_)) => cuts::From::Memory { addr, narrow: true },
            (None, Reg::X(reg)) if live.lo == 0 => cuts::From::Register(reg),
            _ => return Ok(()),
        };
        if f.what != What::Number || went.named.as_ref().is_some_and(|named| same_bits(&named.0, &f.shown)) { return Ok(()); }
        let own = f.cut.as_ref().map_or(Bits { first: 0, width: f.width() }, |(_, bits)| *bits);
        let mut waits = None;
        let (met, _) = cuts::walk_on(&w.steps, w.at(end) + usize::from(stored.is_some()), from, f.word(), own, f.most.unwrap_or(own.width), f.is_positive(), &mut waits);
        let Some(met) = met.or(waits) else { return Ok(()) };
        let cuts::At::Step(i) = met.at else { return Ok(()) };
        if self.optimised(w.steps[i].pc) == Some(false) || met.first == 0 && self.had_alone(w, i, check::Number::new(f.word(), f.width().min(met.kept)))? { return Ok(()); }
        // `f` has the width of its type here, and a later step can have cut it: of a `u32` of 44 the walk found 8 bits, where `n as u8` had left them of 300.
        if self.only_unpacked_to(w, i, f, f.width().min(met.kept)) { return Ok(()); }
        let in_c = || stored.and_then(|addr| self.cut_in_c(&w.steps[..=w.at(end)], addr, f.size())) == Some(i);
        let cut = self.is_the_sources_cut(w, &met) || in_c();
        let at = self.place_of_cut(w, i)?;
        if !cut && !self.cuts_what_it_had(w, i) { return Ok(()); }
        let own = Bits { first: met.first, width: cuts::told(&w.steps, &met) };
        let Some(word) = Word::new(&met.word.to_le_bytes()[..met.size as usize], own, None, false).filter(|_| at.line.is_some()) else { return Ok(()) };
        went.taken = vec![self.part_at(w.n, w.thread, &at, f, &word, false)];
        went.say_taken(out)
    }

    /// How many bits the type has that step `i` calculated in, in code that isn't optimised, where that is known.
    fn type_of_sum(&self, w: &Window, i: usize) -> Option<u32> { self.type_in(&w.steps, i) }
    fn type_in(&self, steps: &[Step], i: usize) -> Option<u32> { crate::cast::checked_in(steps, i).or_else(|| self.wraps_in(steps[i].pc).map(|(bits, _)| bits)) }

    /// How many of the lowest bits of `word` are a number of the program's, and whether its type has a sign, where the sum of step `i` left all of its lowest `bits` and something else is above that
    /// number: 8 of 0 less 1 in a `u8`, which leaves 4294967295. In code that isn't optimised, by the debug info of core's `wrapping_...`. A word that was cut to its type since, 255, is a number. What a
    /// sum of whole numbers left is their sum, 300 of 200 and 100 (T5-cr).
    fn short_of(&self, steps: &[Step], i: usize, (word, bits): (u64, u32)) -> Option<(u32, bool)> {
        let all = low(bits.min(32));
        if slice::result(steps, i).is_none_or(|left| (left ^ word) & all != 0) || !cuts::is_not_its_sum(steps, i) || self.optimised(steps[i].pc) != Some(false) { return None; }
        self.wraps_in(steps[i].pc).filter(|&(own, _)| own < bits.min(32) && word & all & !low(own) != 0)
    }

    /// `met` with no more of its word than the type has in which a sum left it, where fewer bits than that are followed or were kept, and what the sum left. One that is followed by all of its bits is asked about by itself.
    fn in_its_type(&self, w: &Window, met: Option<cuts::Met>, width: u32) -> (Option<cuts::Met>, Option<Short>) {
        let cut = met.filter(|met| matches!(met.did, cuts::Did::Cut(_)) && met.round.is_none());
        let made = cut.and_then(|met| Some((met, cuts::maker(&w.steps, met.from, met.reg, met.bits)?)));
        let Some((met, bits, signed)) = made.and_then(|(met, i)| self.short_of(&w.steps, i, (met.word, met.bits)).map(|(bits, signed)| (met, bits, signed))) else { return (met, None) };
        // The 2 of `d & 0x0f` is a `u8` and followed by 8 bits, of which the mask kept 4.
        let width = width.min(met.kept);
        if met.first + width > bits || (met.first, width) == (0, bits) { return (Some(met), None); }
        let own = cuts::Met { word: met.word & low(bits), size: u64::from(bits) / 8, bits, kept: met.kept.min(bits - met.first), ..met };
        (Some(own), Some(Short { signed, left: (met.word, met.bits) }))
    }

    /// The same of the word that `input` lies in, as its load read it, where one store wrote all of it as a sum had left it.
    fn short_there(&mut self, w: &Window, input: &Input) -> Result<Option<(u32, bool)>, String> {
        let Some((lo, size)) = slice::loaded_with(&w.steps[input.at], input.addr, 1).filter(|(_, size)| *size <= 8) else { return Ok(None) };
        if self.optimised(w.steps[input.at].pc) != Some(false) { return Ok(None); }
        let at = (w.n, w.k(input.at));
        self.reseek(at.0, at.1)?;
        let Some(word) = self.sess().read_mem(lo, size as usize) else { return Ok(None) };
        // Where that is too far to look, the word isn't named, and the chase goes on.
        let Ok((lw, None)) = self.last_to(at, lo, super::Kept::from(word.as_slice())) else { return Ok(None) };
        let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(&lw, "kind"), position_of(&lw), thread_of(&lw)) else { return Ok(None) };
        let Ok((k0, steps)) = self.chase_window(n as usize, k, thread) else { return Ok(None) };
        let i = (k - k0) as usize;
        let Some(Live { reg: Reg::X(reg), lo: 0, .. }) = slice::stored(&steps[i], lo, size) else { return Ok(None) };
        Ok(cuts::maker(&steps, i, reg, 8 * size as u32).and_then(|by| self.short_of(&steps, by, (made::le(&word).unwrap_or(0), 8 * size as u32))))
    }

    /// `all`, which step `i` left in a type of so many bits, as that type shows it: 3 less 10 is 18446744073709551609 in a `u64` and -7 in an `i64`. `None` where nothing says which, and both
    /// are shown. Two functions of the same instructions are one in optimised code, and the debug info has the type of only one of them.
    fn shown_by_type(&self, w: &Window, i: usize, (all, bits): (u64, u32)) -> Option<String> {
        if all >> (bits - 1) & 1 == 0 || self.optimised(w.steps[i].pc) != Some(false) { return None; }
        let (_, signed) = self.wraps_in(w.steps[i].pc).filter(|&(n, _)| n == bits)?;
        Some(made::show(&all.to_le_bytes()[..bits as usize / 8], Some(signed), false, false))
    }

    /// Whether step `i` calculated in an `int` or a longer type because C does so, in code that isn't optimised: all that its register has is the number then.
    fn sums_in_ints(&self, w: &Window, i: usize) -> bool { self.optimised(w.steps[i].pc) == Some(false) && self.is_c(w.steps[i].pc) }

    /// Whether the number `n` lay whole in memory where a load read only the bits `had` of it: optimised code loads no more than the calculation needs, 4 bytes of a `u64` for a difference that is cut to them.
    fn lay_whole(&mut self, w: &Window, trace: &Trace, n: &Number, had: Bits) -> Result<bool, String> {
        for &i in trace.loads.iter().filter(|&&i| i > n.input.at) {
            let Some(addr) = crate::a64::effective_address(&decode(w.steps[i].word), &w.steps[i].x) else { continue };
            if slice::loaded_with(&w.steps[i], addr, 1) != Some((addr, had.bytes())) { continue; }
            self.reseek(w.n, w.k(i))?;
            // The rest of it can lie where nothing is readable.
            if self.sess().read_mem(addr.wrapping_sub(u64::from(had.first / 8)), n.word.len()).is_some_and(|there| there == n.word) { return Ok(true); }
        }
        Ok(false)
    }

    /// How many bits step `i` read of the registers that it calculated with, in code that isn't optimised, where that is known: all of 8 bytes and of an `int` in C, and else those of its type. Of a
    /// shift that is known only where it is a product of core's.
    fn bits_read(&self, w: &Window, i: usize) -> Option<u32> {
        let Step { pc, word, .. } = w.steps[i];
        if self.optimised(pc) != Some(false) { return None; }
        if !slice::calculates(word) { return self.wraps_in(pc).map(|(bits, _)| bits); }
        if slice::width_of(word) == 8 { Some(64) } else if self.is_c(pc) { Some(32) } else { self.type_of_sum(w, i) }
    }

    /// `cuts::are_whole` of what step `i` calculated with. `plain`: in code that isn't optimised.
    fn whole_operands(&self, w: &Window, i: usize, plain: bool, ends: (u32, bool)) -> cuts::Operands {
        let types = |j: usize| self.type_of_sum(w, j);
        let found = cuts::are_whole(&w.steps, i, if plain { Some(&types) } else { None }, ends);
        // A 206 that was read with zeros above it is a `uint8_t` in C, and no -50: an `int8_t` is read with its sign.
        if found == cuts::Operands::Cut && self.sums_in_ints(w, i) { cuts::Operands::Whole } else { found }
    }

    /// Where the step that would be named as the one that computed `f` left more than that, and another line took `f` out of it: `f` is said to be a part of what it left, and the chase
    /// goes on with that, where it was one number. It ends where that isn't known. `(a + b) as u8` on one line made the byte. `stored`: where the store at `end` wrote it, if one did.
    fn left_more<W: Write>(&mut self, w: &Window, (end, stored): (u64, Option<u64>), s: &Settled, f: &mut Followed, went: &mut Went, out: &mut W) -> Result<Another, String> {
        if f.what != What::Number || s.table.is_some() || s.itself.is_some() || !s.turned.is_empty() { return Ok(Another::None); }
        let computing = slice::arithmetic(&w.steps, &s.trace);
        let Some(i) = self.last_made(w, s, f, made_by(&w.steps, &s.trace, &computing)) else { return Ok(Another::None) };
        let Some(Left { all, bits, reg, part }) = Left::by(w, s, i, f, self.optimised(w.steps[i].pc) == Some(false)) else { return Ok(Another::None) };
        let Bits { first, width } = Bits::of(part);
        // Of a sum in a short type only its own bits are a number. All of those are asked about below.
        let short = self.short_of(&w.steps, i, (all, bits)).map(|(own, _)| own).filter(|&own| first + width <= own && (first, width) != (0, own));
        let (all, bits) = short.map_or((all, bits), |own| (all & low(own), own));
        // All of the value has to be that part, with zeros above it or copies of its last bit: of two halves that were put together, the sum made only one.
        let (own, longer) = (Bits::of(part).from(all), low(f.width()) & !low(width));
        if f.word() != own && !(own >> (width - 1) & 1 == 1 && f.word() == own | longer) { return Ok(Another::None); }
        let size = u64::from(bits) / 8;
        let (word, plain) = (&all.to_le_bytes()[..size as usize], self.optimised(w.steps[i].pc) == Some(false));
        // 237 isn't -19, which its low byte is as an `i8`: a sum in a longer type made that one.
        let signed = plain && f.is_below() && first == 0 && width == f.width() && own == all && (self.type_of_sum(w, i).is_some_and(|n| n > width) || bits > width && self.sums_in_ints(w, i));
        let of = Word::new(word, Bits { first, width }, None, false).or_else(|| signed.then(|| Word { value: made::show(word, None, false, false), all, size, bits: Bits { first, width } }));
        let Some(mut of) = of else { return Ok(Another::None) };
        // A shift of a number below 0 that put zeros above, as in `(a / 1000) as i32`: what the whole register has is no number of the program's.
        if first == 0 && !plain && cuts::is_shifted_below_zero(&w.steps, i + 1, reg, width) { return Ok(Another::None); }
        let by_type = self.shown_by_type(w, i, (all, bits));
        if let Some(shown) = &by_type { of.value = shown.clone(); }
        // The steps after it that left the value by itself, or put it in a word. On its own line, or where that line stored only the value, that line made it, whatever was said before. So it
        // did where the member went back to the word that it was read from.
        let after = |takes: &[Take]| takes.iter().map(|take| take.at).filter(|&j| j > i).collect::<Vec<_>>();
        let mut took = after(&s.trace.passed);
        // A mask that found the number by itself in its register took nothing out of it: `& 0x1fff` of 4485.
        let own_number = check::Number::new(f.word(), f.width());
        let mut alone = Vec::new();
        for &j in took.iter().filter(|_| first == 0) { if self.had_alone(w, j, own_number)? { alone.push(j); } }
        took.retain(|&j| f.is_left_by(&w.steps, j) && !cuts::ends_a_turn(&w.steps, j) && !alone.contains(&j) || cuts::inserts(w.steps[j].word) && s.made(&w.steps, j, f) == Some(true));
        for &j in &took { if cuts::goes_back(&w.steps, j, (w.steps[j].word >> 5 & 31) as u8).is_some() || self.on_one_line(w, i, j)? { went.held = None; return Ok(Another::None); } }
        for j in i + 1..w.at(end) + 1 { if cuts::stored_of(&w.steps[j], f.word(), f.width()) && self.on_one_line(w, i, j)? { went.held = None; return Ok(Another::None); } }
        // A step that put it in a word took it out of nothing.
        let alone_at = took.iter().copied().filter(|&j| f.is_left_by(&w.steps, j)).min();
        let cut = took.into_iter().min();
        // Another line is known to have taken it out: a sentence said that it is a part, a step did it, or a load read fewer bytes than were stored. A cast to 4 bytes can have no
        // instruction, and what a step of 8 bytes left is a number of 8.
        let was_part = went.named.as_ref().filter(|(part, ..)| same_bits(part, &f.shown));
        let said = was_part.is_some_and(|(_, word, at)| *at == first && same_bits(word, &of.value));
        let part_said = was_part.is_some();
        let read_less = stored.is_some_and(|addr| slice::stored_word(&w.steps[w.at(end)], addr, f.size()).is_some_and(|bytes| bytes > f.size()));
        let half = bits == 64 && first == 0 && f.width() <= 32 && has_more(all);
        // One that waited for this part of the program (`Went::held`).
        let held = went.held.as_ref().is_some_and(|held| held.says(&(f.shown.clone(), of.value.clone(), first)));
        // The sum made no number below 0 in its longer type, so what did can have no instruction: C stores the byte and reads it with its sign. One line can have done both.
        let mut elsewhere = was_part.is_some() || held || read_less || half || cut.is_some() || signed && !self.on_one_line(w, i, w.at(end))?;
        let less = |j: &usize| matches!(decode(w.steps[*j].word), Insn::Load { .. }) && check::gave(&w.steps, *j, f.as_bits()) == Some(true);
        for j in after(&s.trace.taken).into_iter().chain(s.trace.cleared.iter().copied().filter(|&j| j > i).filter(less)) {
            if elsewhere { break; }
            elsewhere = !self.on_one_line(w, i, j)?;
        }
        if !elsewhere { return Ok(Another::None); }
        let plain = self.optimised(w.steps[i].pc) == Some(false);
        // A member that lies apart from others, or was calculated above them: `state + (n << 8)`. The bits of a constant of the code's are no sign of one: 40 has none of the 448 that is added to it.
        // In code that isn't optimised a sum has one number.
        let own_place = !plain && first > 0;
        let apart = || cuts::came_in(&w.steps, i + 1, reg, part, low(bits)) == cuts::How::Apart || own_place && cuts::is_made_in_place(&w.steps, i + 1, reg, part);
        if !plain && cuts::has_no_constant(&w.steps, i) && apart() { return Ok(Another::None); }
        let met = cuts::Met { at: cut.map_or(cuts::At::Nowhere, cuts::At::Step), from: i + 1, reg, word: all, size, bits, first, kept: width, signed: false, round: None, did: cuts::Did::Cut(cuts::How::One) };
        // A line that a sentence named already isn't said twice. One that said the whole number had asked about it.
        if !(said && went.known) && self.is_shortened(w, i, first + width) { return self.stop_at_cut(w, Some(end), i, alone_at.filter(|_| !part_said), f, went, out); }
        // 300 of 200 and 100 is a number that shows what didn't fit in a `u8`. 4669 of `a as u8 + b`, with 4660 and 9, is none: the 4660 was cut before, with no instruction.
        let whole = if bits == 64 || short.is_some() { cuts::Operands::Whole } else { self.whole_operands(w, i, plain, (first + width, first == 0 && f.signed == Some(true))) };
        // The sum made the value in its short type, and the register has more. Of some bits higher up it did not make those.
        if whole == cuts::Operands::Cut && first == 0 { return Ok(Another::Made(i, width)); }
        // `x + 448` leaves bits 6 to 8 of a number, or counts up a member that begins at bit 6: by the instruction it can be either. A member's word was no number before.
        let counted = own_place && cuts::counts_in_place(&w.steps, i, part);
        let alone = plain || (whole == cuts::Operands::Whole || counted) && self.came_alone(w, &met)?;
        if counted && !alone { return Ok(Another::None); }
        // A sentence said what the value is the lowest bits of, which nothing shows to be one number: `w + 1` of two that were put together. The step made those bits of the lowest ones that it read.
        if said && went.known && first == 0 && whole == cuts::Operands::Whole && !alone { return Ok(Another::None); }
        // The longer number was said to be a longer value, which is not followed by its number: 800 of `(200 & 0x7f) as u8 * 4`, which only the register had.
        if said && !went.known && whole == cuts::Operands::Whole && alone {
            // The step made the value itself only in a type of so many bits: `uint32_t t = *m << 4;` made 4800 of the 300, and not the 704 that a mask on the next line left of it.
            if plain && first == 0 && self.type_of_sum(w, i) == Some(width) && takes_whole(&w.steps, i, width, f.signed == Some(true)) { return Ok(Another::Made(i, width)); }
            self.stop_in_longer(w, Some((i + 1, reg)).filter(|_| first == 0), f, went, out)?;
            return Ok(Another::End);
        }
        // With only zeros below, nothing tells them apart where nobody knows how the word came to be.
        if whole != cuts::Operands::Whole || !alone || counted && all & low(first) == 0 { return self.stop_at_cut(w, Some(end), i, if first == 0 { cut } else { alone_at }, f, went, out); }
        if !said {
            let at = match cut { Some(j) => self.place_of_claim(w, j)?, None => Place::unknown(w.k(i + 1)) };
            // The other net asks about it once more, as about every number that is named.
            if check::asked_for() { self.keep_named(w, &met, slice::trace_bits(&w.steps, i + 1, reg, part), format!("{} is {}", f.shown, of.said())); }
            // The line of the mask that was found before stays with the sentence, unless a store in this part of the program had kept the bits.
            let found = went.masked.take().filter(|found| found.says(&(f.shown.clone(), of.value.clone(), first)) && !(i + 1..w.at(end) + 1).any(|j| keeps_short(&w.steps[j], all, width)));
            went.taken = vec![went.held.take().filter(|_| held).or(found).unwrap_or_else(|| self.part_at(w.n, w.thread, &at, f, &of, true))];
            went.say_taken(out)?;
        }
        *f = Followed { expected: None, ..Followed::wide(all, size, None, None) };
        // What it was made of can have another type: `5i32.wrapping_sub_unsigned(4_000_000_000)`.
        if let Some(shown) = by_type { f.shown = shown; }
        Ok(Another::Of { k: w.k(i + 1), reg, size })
    }

    /// Whether the line of step `j` is that of a mask that is proven to have cut the number, in code known to be unoptimised: `place_of_cut` gave it a line only then.
    fn is_masked_off(&self, w: &Window, j: usize, at: &Place) -> bool {
        at.line.is_some() && self.optimised(w.steps[j].pc) == Some(false) && keeps_fewer(&w.steps, j).is_some() && !matches!(decode(w.steps[j].word), Insn::Store { .. })
    }

    /// Whether step `i`, or one before it that its number was made by, calculated with a number of the code's in optimised code, and nothing shows that more than the lowest `ends` bits of what it
    /// left were needed: then the compiler can have made a shorter one of it.
    fn is_shortened(&self, w: &Window, i: usize, ends: u32) -> bool {
        let bits = 8 * slice::width_of(w.steps[i].word) as u32;
        if ends >= bits || self.optimised(w.steps[i].pc) == Some(false) { return false; }
        let Some(rd) = slice::destination(w.steps[i].word) else { return false };
        let made = slice::trace_bits(&w.steps, i + 1, rd, low(bits));
        let digits = made.trail.iter().any(|&j| slice::is_digit(&w.steps[j]));
        if self.was_needed_whole(w, i) { return false; }
        if cuts::can_be_shorter(&w.steps, i, ends, digits) { return true; }
        // Whether a step calculated with registers only had a number of the code's is asked by going back over the window: a sum of 60000 numbers has as many such steps. Where the trace reached
        // none in all of it, no step had one. Where that is asked for too long, it isn't known, and the longer number is not to be named.
        let (kept, none, mut back) = (made.kept.iter().copied().collect::<HashSet<_>>(), made.fixed.is_empty() && made.end == End::Done, 0);
        for &j in made.trail.iter().filter(|j| **j != i && !kept.contains(*j)) {
            if cuts::is_of_registers(w.steps[j].word) {
                if none { continue; }
                back += 3 * j;
                if back > cuts::ASKED_BACK { return true; }
            }
            // The number of the code's was one of the unoptimised function's, where that was built so.
            if cuts::can_be_shorter(&w.steps, j, ends, digits) && self.optimised(w.steps[j].pc) != Some(false) && !self.was_needed_whole(w, j) { return true; }
        }
        false
    }

    /// Whether all of what step `i` left was needed: it was stored or compared, or came back as a type of as many bits.
    fn was_needed_whole(&self, w: &Window, i: usize) -> bool { self.all_was_needed(&w.steps, i, 8 * slice::width_of(w.steps[i].word) as u32) }

    /// The same of the lowest `bits` bits of it.
    fn all_was_needed(&self, steps: &[Step], i: usize, bits: u32) -> bool {
        cuts::is_needed_whole(steps, i) || cuts::returned_by(steps, i).is_some_and(|ret| match self.returns(steps[ret].pc) {
            crate::source::Returned::Bits(of) => of >= bits,
            // To 4 bytes.
            crate::source::Returned::Widened => bits <= 32,
            crate::source::Returned::Unknown => false,
        })
    }

    /// The answer ends where `f` may have been a number by itself. A sentence that waited (`Went::held`) has the line that took `f` out of its register, whatever that had above it. In code that
    /// isn't optimised that line did cut: a byte is stored as a byte there, and no mask only widens it. In optimised code it did where it took other bits than the lowest, or cut what its function was given.
    fn stop_where_it_waited<W: Write>(&mut self, w: &Window, (end, made): (u64, Option<(usize, u8)>), f: &Followed, went: &mut Went, out: &mut W) -> Result<(), String> {
        let plain = self.optimised(w.steps[w.at(end)].pc) == Some(false);
        self.say_what_waited(plain, f, went, out)?;
        self.stop_in_longer(w, made, f, went, out)
    }

    /// The sentence that waited, of a longer value, where its line is that of a cut. `plain`: in code that isn't optimised.
    fn say_what_waited<W: Write>(&self, plain: bool, f: &Followed, went: &mut Went, out: &mut W) -> Result<(), String> {
        let Some(held) = went.held.take().filter(|held| (plain || held.cut) && same_bits(&held.named.0, &f.shown)) else { return Ok(()) };
        // One of a longer value has that as its text.
        let Some((text, step)) = (if held.known { held.longer } else { Some((held.text, held.step)) }) else { return Ok(()) };
        for l in text.lines() { line(out, format_args!("{l}"))?; }
        say_near(out, held.near.0, &held.near.1)?;
        went.steps.push(step);
        (went.ask, went.thread) = (Some(held.ask), Some(held.thread));
        Ok(())
    }

    /// The answer ends in a longer value, of which `f` is the lowest bits of a register just before a step, `made`, where that is known.
    fn stop_in_longer<W: Write>(&mut self, w: &Window, made: Option<(usize, u8)>, f: &Followed, went: &mut Went, out: &mut W) -> Result<(), String> {
        self.say_what_waited(false, f, went, out)?;
        if let Some(made) = made { self.say_the_line_that_made_it(w, made, f, went, out)?; }
        self.stop(went, format!("{} may have been a number of its own in {}", f.shown, made::LONGER), None, out)?;
        Ok(())
    }

    /// The line of the last step that calculated, where `f` is the lowest bits of what it left and it changed those: it made `f`, whatever lay above it (T5-dr). `(3 << 32 | 4) + 1` is one `u64`, or two numbers
    /// of which the lower was counted up, and the step made the 5 of both. Neither the longer value is said nor what it was made of. Bits further up can change by what is carried into them.
    fn say_the_line_that_made_it<W: Write>(&mut self, w: &Window, (at, reg): (usize, u8), f: &Followed, went: &mut Went, out: &mut W) -> Result<(), String> {
        // A byte that was made longer after it was cut has zeros above it, which the longer value hasn't.
        let mut widths = [f.width(), 32, 16, 8].into_iter().filter(|&width| width <= f.width() && (width == f.width() || f.word() >> width == 0));
        let Some((i, left, width)) = widths.find_map(|width| made_the_lowest(&w.steps, (at, reg), f, width, true).map(|(i, left)| (i, left, width))) else { return Ok(()) };
        let Some(word) = Word::new(&left.to_le_bytes()[..slice::width_of(w.steps[i].word) as usize], Bits { first: 0, width }, None, false) else { return Ok(()) };
        let at = self.place_of_claim(w, i)?;
        if at.line.is_none() { return Ok(()); }
        line(out, format_args!("retrace:   {} is {}, computed{} on thread {}, ({}, {})", f.shown, f.no_wider(&word).said_of_longer(), at.within("in"), w.thread, w.n, at.k))?;
        say_near(out, at.is_near(), &self.near)?;
        let lines = at.line.iter().cloned().collect();
        self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(vec![])), ("of_a_longer_value", J::Bool(true))]).collect(), w, &at, lines);
        Ok(())
    }

    /// The same where the trace `t` of `f`, from a register just before the step at `end`, ended before the window: what the step calculated with came from there. True where the line was said. A step
    /// that left the value alone has it with the last write, and what a number below 0 has above it are copies of its sign, and no longer value.
    fn say_the_line_after_the_call<W: Write>(&mut self, w: &Window, end: u64, t: &Trace, f: &Followed, went: &mut Went, out: &mut W) -> Result<bool, String> {
        let [Live { reg: Reg::X(reg), lo: 0, .. }] = t.seed[..] else { return Ok(false) };
        let (at, width) = (w.at(end), f.width());
        let longer = made_the_lowest(&w.steps, (at, reg), f, width, true).is_some_and(|(i, left)| {
            let above = low(8 * slice::width_of(w.steps[i].word) as u32) & !low(width);
            left & above != 0 && left & above != above
        });
        if !longer { return Ok(false); }
        let said = went.steps.len();
        self.say_the_line_that_made_it(w, (at, reg), f, went, out)?;
        Ok(went.steps.len() > said)
    }

    /// Whether the number that `met` cut 8, 16 or 32 bits out of was made in the same call of the function, on another line, in optimised code (T5-ds, b): the cast can have been on that line, which left no
    /// step for it, and the one that stored the bits, or made them longer, is on the next. That line is said (`say_the_line_that_made_it`), or the one that calculated the number, and no line of a cut.
    fn is_said_where_it_was_made(&mut self, w: &Window, met: &cuts::Met, f: &Followed) -> Result<bool, String> {
        let cuts::At::Step(j) = met.at else { return Ok(false) };
        if met.first > 0 || !matches!(met.kept, 8 | 16 | 32) || self.optimised(w.steps[j].pc) == Some(false) { return Ok(false); }
        // A shift down made it as much as a sum did, but for one that only puts turned bytes in their place.
        let t = slice::trace_bits(&w.steps, met.from, met.reg, low(met.kept));
        let down = |&i: &usize| crate::bits::taken(w.steps[i].word, w.steps[i].nzcv, &w.steps[i].x).is_some_and(|run| run.first > 0) && !cuts::ends_a_turn(&w.steps, i);
        let down = t.trail.iter().chain(&t.kept).copied().filter(down).max();
        let Some(i) = made_the_lowest(&w.steps, (met.from, met.reg), f, met.kept, false).map(|(i, _)| i).max(down).filter(|&i| cuts::in_one_call(&w.steps, i, j)) else { return Ok(false) };
        // `F(out) = t; return (uint8_t)t;`: a number that was stored whole was cut after that, by the step that made what the function returned.
        if cuts::is_returned(&w.steps, j) && self.was_needed_whole(w, i) { return Ok(false); }
        Ok(self.place(w, w.k(i))?.line.is_some() && !self.on_one_line(w, i, j)?)
    }

    /// Whether step `j` is the mask that Rust's `extern "C"` function puts before its `ret` (T5-ds, d; T5-dk): the function returns no more bits than that keeps, and both have the line of the closing brace, which isn't
    /// the one that the function begins on.
    fn widens_its_own_result(&self, w: &Window, j: usize) -> bool {
        let step = &w.steps[j];
        let Some(run) = crate::bits::taken(step.word, step.nzcv, &step.x).filter(|run| run.first == 0 && matches!(run.len, 8 | 16)) else { return false };
        let Some(ret) = cuts::returned_by(&w.steps, j) else { return false };
        if !matches!(self.returns(step.pc), crate::source::Returned::Bits(bits) if bits <= run.len) { return false; }
        let lines = self.source_lines(&[step.pc, w.steps[ret].pc]).0;
        let [Some((_, line)), Some(_)] = lines.as_slice() else { return false };
        lines[0] == lines[1] && self.begins_on(step.pc).is_none_or(|begins| begins != *line)
    }

    /// The same of what the store at `p` wrote, before the answer ends there.
    pub(super) fn say_the_line_before(&mut self, p: Point, f: &Followed, went: &mut Went, out: &mut impl Write) -> Result<(), String> {
        let Ok((k0, steps)) = self.chase_window(p.n, p.k, p.thread) else { return Ok(()) };
        let w = Window { n: p.n, thread: p.thread, k0, steps, short: None, unwritten: HashMap::new() };
        let i = w.at(p.k);
        match slice::stored(&w.steps[i], p.addr, p.size) {
            Some(Live { reg: Reg::X(reg), lo: 0, .. }) if !p.read => self.say_the_line_that_made_it(&w, (i, reg), f, went, out),
            _ => Ok(()),
        }
    }

    /// The end of an answer at a number that a step `i` left in a longer one: the line of the cut is said where step `j`, which is on the value's own way, is proven to be it.
    #[allow(clippy::too_many_arguments)]
    fn stop_at_cut<W: Write>(&mut self, w: &Window, end: Option<u64>, i: usize, j: Option<usize>, f: &Followed, went: &mut Went, out: &mut W) -> Result<Another, String> {
        if let Some(j) = j {
            if self.is_the_cut(w, i, j)? {
                let at = self.place_of_claim(w, j)?;
                if at.line.is_some() {
                    if let Some(rd) = slice::destination(w.steps[i].word) { self.say_the_line_that_made_it(w, (i + 1, rd), f, went, out)?; }
                    self.stop(went, format!("{} was cut from {}{}", f.shown, made::LONGER, at.at()), Some((w, &at)), out)?;
                    return Ok(Another::End);
                }
            }
        }
        // Unoptimised code cuts where it stores fewer bytes, but for what a function returned.
        let lowest = |j: usize| crate::bits::taken(w.steps[j].word, w.steps[j].nzcv, &w.steps[j].x).is_none_or(|run| run.first == 0);
        if let Some(j) = j.filter(|&j| self.optimised(w.steps[j].pc) == Some(false) && lowest(j)) {
            let at = self.place_of_cut(w, j)?;
            let of = slice::result(&w.steps, i).and_then(|all| Word::new(&all.to_le_bytes()[..slice::width_of(w.steps[i].word) as usize], Bits { first: 0, width: f.width() }, None, false));
            if let Some(of) = of.filter(|_| at.line.is_some()) { (went.held, went.taken) = (None, vec![self.part_at(w.n, w.thread, &at, f, &of, false)]); went.say_taken(out)?; }
        }
        // A sentence that waited is said here too.
        let made = slice::destination(w.steps[i].word).map(|rd| (i + 1, rd));
        match end {
            Some(end) => self.stop_where_it_waited(w, (end, made), f, went, out)?,
            None => self.stop_in_longer(w, made, f, went, out)?,
        }
        Ok(Another::End)
    }

    /// Whether the line of step `j`, which left only the lowest bits of its register, is that of a cut in the source, of what step `i` calculated. It is where `j` stands in a
    /// function that was called with the number after the calculation and takes no short one: `w & 0xff` of an `i32`. A mask that stands after a call widens what came back, on
    /// the line that uses it, and one of a `u8` that a function was given widens that.
    fn is_the_cut(&mut self, w: &Window, i: usize, j: usize) -> Result<bool, String> { Ok(i < j && self.cuts_a_parameter(w, i + 1, j)) }

    /// The same of what the function was given in a call at `from` or after it.
    fn cuts_a_parameter(&self, w: &Window, from: usize, j: usize) -> bool {
        // The last call before `j` whose function had not returned.
        let mut returns = 0u32;
        let call = (from..j).rev().find(|&k| {
            let word = w.steps[k].word;
            // ret, retaa and retab
            if word & 0xffff_fc1f == 0xd65f_0000 || word | 0x400 == 0xd65f_0fff { returns += 1; return false; }
            // bl, blr and the forms of it that authenticate
            let called = word & 0xfc00_0000 == 0x9400_0000 || word & 0xfeff_f000 == 0xd63f_0000;
            if called && returns > 0 { returns -= 1; return false; }
            called
        });
        let Some(c) = call else { return false };
        let reg = (w.steps[j].word >> 5 & 31) as usize;
        // In a register that carries an argument, and as it was when the function began.
        reg < 8 && w.steps[c + 1].x[reg] == w.steps[j].x[reg] && self.takes_no_short_number(w.steps[j].pc)
    }

    /// Whether step `i`, which made the value in a type of so many bits, left it as its lowest ones, or each shift after it that took it from higher up is on its line.
    fn is_on_its_line(&mut self, w: &Window, s: &Settled, (i, bits): (usize, u32), f: &Followed) -> Result<bool, String> {
        if slice::result(&w.steps, i).is_none_or(|left| f.is_the_lowest(left, bits)) { return Ok(true); }
        for &j in s.trace.trail.iter().filter(|&&j| j > i) {
            let step = &w.steps[j];
            if crate::bits::taken(step.word, step.nzcv, &step.x).is_some_and(|run| run.first > 0) && !self.on_one_line(w, i, j)? { return Ok(false); }
        }
        Ok(true)
    }

    /// Whether step `i` only took a member of 4 bytes whole out of its pair (`cuts::took_a_longer_half`), and its function returned that in a type with more bits than `f` has: what cut it comes later. Anywhere else
    /// the line stays, since `let a = (id >> 32) as u8;` leaves no step but the shift.
    fn only_unpacked(&self, w: &Window, i: usize, f: &Followed) -> Result<bool, String> { Ok(self.only_unpacked_to(w, i, f, f.width())) }

    /// The same, where only the lowest `width` bits of `f` are known to have come from that step. What the function returned counts in its own type: `(id >> 32) as u16` leaves the
    /// rest of 65580 above its 44, and nothing after it cut that.
    fn only_unpacked_to(&self, w: &Window, i: usize, f: &Followed, width: u32) -> bool {
        let is_other = |bits: u32| slice::result(&w.steps, i).is_some_and(|left| (left ^ f.word()) & low(bits.min(32)) != 0);
        cuts::took_a_longer_half(&w.steps, i, f.word(), width) && cuts::is_returned(&w.steps, i)
            && matches!(self.returns(w.steps[i].pc), crate::source::Returned::Bits(bits) if bits > width && is_other(bits))
    }

    /// Whether a later step of the line of step `i`, in the same call, left `f` by itself or stored it. Not of a step without a line: two of those are not on one.
    fn is_cut_later_on_its_line(&mut self, w: &Window, i: usize, f: &Followed) -> Result<bool, String> {
        if self.place(w, w.k(i))?.line.is_none() { return Ok(false); }
        for j in i + 1..w.steps.len() {
            let cut = f.is_left_by(&w.steps, j) || cuts::stored_of(&w.steps[j], f.word(), f.width());
            if cut && cuts::in_one_call(&w.steps, i, j) && self.on_one_line(w, i, j)? { return Ok(true); }
        }
        Ok(false)
    }

    /// Whether the steps `a` and `b` are on one line of the program.
    fn on_one_line(&mut self, w: &Window, a: usize, b: usize) -> Result<bool, String> {
        let (a, b) = (self.place(w, w.k(a))?, self.place(w, w.k(b))?);
        Ok(a.line == b.line && a.nearest == b.nearest)
    }

    /// Where the step that would be named only took away the rest of the register after a sum in 4 bytes on another line: a caller's `and w0, w0, #0xff`, which widens the `u8` that 0 less 1
    /// made. The sum made the value where what it was made of shows that its type ended there, and the answer stops where it may have.
    fn only_widened<W: Write>(&mut self, w: &Window, s: &Settled, f: &Followed, went: &mut Went, out: &mut W) -> Result<Another, String> {
        if f.what != What::Number || s.table.is_some() || s.itself.is_some() || !s.turned.is_empty() { return Ok(Another::None); }
        let Some(j) = self.last_made(w, s, f, made_by(&w.steps, &s.trace, &slice::arithmetic(&w.steps, &s.trace))) else { return Ok(Another::None) };
        let cut = &w.steps[j];
        let Some(run) = crate::bits::taken(cut.word, cut.nzcv, &cut.x).filter(|run| run.first == 0 && matches!(run.len, 8 | 16)) else { return Ok(Another::None) };
        // The step that made what it read, and the value is all that it kept of that.
        let Some(i) = cuts::maker(&w.steps, j, run.reg, 32).filter(|i| s.trace.trail.contains(i) && !s.trace.kept.contains(i)) else { return Ok(Another::None) };
        let (sum, all) = (&w.steps[i], cut.x[usize::from(run.reg)] & low(32));
        if !slice::adds_up(sum.word) || slice::width_of(sum.word) != 4 || slice::result(&w.steps, i).map(|left| left & low(32)) != Some(all) { return Ok(Another::None); }
        if !f.is_the_lowest(all, run.len) || self.on_one_line(w, i, j)? { return Ok(Another::None); }
        let plain = self.optimised(sum.pc) == Some(false);
        match self.whole_operands(w, i, plain, (run.len, run.signed || f.signed == Some(true))) {
            cuts::Operands::Cut => Ok(Another::Made(i, run.len)),
            cuts::Operands::Short | cuts::Operands::Below => self.stop_at_cut(w, None, i, Some(j), f, went, out),
            _ => Ok(Another::None),
        }
    }

    /// Whether the step that would be named for `f` left more than that, in optimised code, and no line is known that took the rest away: `left_beside`, where nothing that the step
    /// calculated with had anything there. 300 of 200 and 100 is one number, and the 44 of it was made by that sum's type or by another line. So is the 237 of a -19.
    fn is_cut_on_no_line(&mut self, w: &Window, s: &Settled, f: &Followed) -> Result<bool, String> {
        if f.what != What::Number || s.maker.is_some() || s.table.is_some() || s.itself.is_some() || !s.turned.is_empty() { return Ok(false); }
        let Some(i) = self.last_made(w, s, f, made_by(&w.steps, &s.trace, &slice::arithmetic(&w.steps, &s.trace))) else { return Ok(false) };
        // Some bits higher up can be a member that was counted up in its place. Of numbers of the code's alone nothing says that they were one.
        let above = Bits::of(s.trace.parts.get(&i).copied().unwrap_or(1)).first > 0;
        if self.optimised(w.steps[i].pc) == Some(false) || above && !s.inputs.is_empty() { return Ok(false); }
        let Some((all, bits)) = self.left_beside(w, s, i, f)? else { return Ok(false) };
        Ok(above || f.is_below() && all & low(bits) & !low(f.width()) == 0 || cuts::has_nothing_above(&w.steps, i, f.width(), bits))
    }

    /// Where a function took `f` out of a number that it was given whole, after the step that would be named for `f` had left more than that (`is_the_cut`): that step made the number, or put
    /// it in a word, and not `f`. In optimised code, where no sentence has named a line for the cut yet.
    fn cut_in_a_callee(&mut self, w: &Window, s: &Settled, f: &Followed, went: &Went) -> Result<Option<Place>, String> {
        if f.what != What::Number || s.maker.is_some() || s.table.is_some() || s.itself.is_some() || !s.turned.is_empty() { return Ok(None); }
        if went.named.as_ref().is_some_and(|(part, ..)| same_bits(part, &f.shown)) { return Ok(None); }
        let Some(i) = self.last_made(w, s, f, made_by(&w.steps, &s.trace, &slice::arithmetic(&w.steps, &s.trace))) else { return Ok(None) };
        if self.optimised(w.steps[i].pc) == Some(false) || f.is_left_by(&w.steps, i) { return Ok(None); }
        let took = |j: &usize| *j > i && f.is_left_by(&w.steps, *j) && crate::bits::taken(w.steps[*j].word, w.steps[*j].nzcv, &w.steps[*j].x).is_some();
        let Some(j) = s.trace.passed.iter().chain(&s.trace.taken).map(|take| take.at).filter(took).min() else { return Ok(None) };
        if !self.is_the_cut(w, i, j)? { return Ok(None); }
        Ok(Some(self.place(w, w.k(j))?).filter(|at| at.line.is_some()))
    }

    /// The net of the tests for that: the step `i`, which is about to be named as the one that computed `f`, left all of it and no more, or a later step of the same line did, stored it or put
    /// it in a word. It is asked right before the sentence, whatever way led there, and knows nothing of the exceptions in `left_more`. It says nothing where the sentence itself says that
    /// its line cut (`check::net_speaks`). `words`: of each input that the sentence names as a part of a number, that number.
    fn ask_what_it_left(&mut self, w: &Window, s: &Settled, i: usize, f: &Followed, words: &[u64]) -> Result<(), String> {
        if !check::asked_for() { return Ok(()); }
        let Some((all, bits)) = self.left_beside(w, s, i, f)? else { return Ok(()) };
        let Some(Left { part, reg, .. }) = Left::by(w, s, i, f, self.optimised(w.steps[i].pc) == Some(false)) else { return Ok(()) };
        // What a shift of a number below 0 left above it is nobody's number.
        if self.optimised(w.steps[i].pc) != Some(false) && cuts::is_shifted_below_zero(&w.steps, i + 1, reg, f.width()) { return Ok(()); }
        let mut same_line = Vec::new();
        for j in i + 1..w.steps.len() {
            if check::stores_in_member(&w.steps[j], f.word(), f.width()) && self.on_one_line(w, i, j)? { same_line.push(&w.steps[j]); }
        }
        if check::net_speaks((all & low(bits), part | !low(bits)), words, f.word(), f.width(), &same_line) { check::left_more(&format!("{} was computed, of the {} at {}", f.shown, all & low(bits), check::at(&w.steps, i))); }
        Ok(())
    }

    /// What step `i` left in so many of its register's bits, where that is more than `f` and no later step of the same line left `f` by itself, stored it or put it in a word.
    fn left_beside(&mut self, w: &Window, s: &Settled, i: usize, f: &Followed) -> Result<Option<(u64, u32)>, String> {
        if f.is_text() { return Ok(None); }
        let Some(Left { all, bits, .. }) = Left::by(w, s, i, f, self.optimised(w.steps[i].pc) == Some(false)) else { return Ok(None) };
        // 5164 is all that a `u16` holds of the 70700 that `n as u16 + 700` leaves.
        if self.optimised(w.steps[i].pc) == Some(false) && self.type_of_sum(w, i).is_some_and(|n| n < 32 && f.is_the_lowest(all, n)) { return Ok(None); }
        // Optimised code has no types to ask, but 65486 that was read with 2 bytes shows one, and is -50.
        let shows = |bits: u32| s.inputs.iter().any(|(_, bytes)| 8 * bytes.len() as u32 == bits && bytes.last().is_some_and(|last| last >> 7 == 1));
        if s.maker.is_some_and(|(by, bits)| by == i && shows(bits)) && self.optimised(w.steps[i].pc) != Some(false) { return Ok(None); }
        // So does one that lay in the middle of what its load read: the program took a byte out of a word there. And -50 of two bytes for a number below 0 of as many.
        let inside = |input: &Input| 8 * input.size as u32 == f.width() && slice::loaded_with(&w.steps[input.at], input.addr, 1).is_some_and(|(lo, _)| input.addr > lo);
        let below = f.is_below() && shows(f.width()) && all & low(bits) & !low(f.width()) == 0;
        if (below || s.inputs.iter().any(|(input, _)| inside(input))) && self.optimised(w.steps[i].pc) != Some(false) { return Ok(None); }
        for j in i + 1..w.steps.len() {
            let word = w.steps[j].word;
            let put = cuts::inserts(word) && s.made(&w.steps, j, f) == Some(true);
            if (put || f.is_left_by(&w.steps, j) || cuts::stored_of(&w.steps[j], f.word(), f.width())) && self.on_one_line(w, i, j)? { return Ok(None); }
        }
        Ok(Some((all, bits)))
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
            if !self.was_one_number(at, lies, (own, word.cut.map_or(low(8 * word.size as u32), Bits::mask)))? || self.written_as(at, lies, own, 64)? != cuts::How::One { return Ok(false); }
        }
        Ok(true)
    }

    /// How what is in register `reg` just before step `at` came to be, where its bits `named` are to be said and only `needed` of them went on. Optimised code calculates with all
    /// of a word, also for one member of it, and shifts a member down with what lies above it: what is left in the register is no number then (`Never`), unless each word that more came along
    /// of was one (`slice::along`), or an instruction had taken out of it what went in.
    fn register_came(&mut self, (n, k0, steps): (usize, u64, &[Step]), (at, reg): (usize, u8), (needed, named): (u64, u64)) -> Result<Came, String> {
        if self.optimised(steps[at].pc) == Some(false) { return Ok(Came::One); }
        let (t, went) = (slice::trace_bits(steps, at, reg, named), slice::trace_bits(steps, at, reg, needed & named));
        if t.end != End::Done || went.end != End::Done { return Ok(Came::Unknown); }
        if let Some(word) = slice::as_read(steps, (&t, &went), (at, reg), named) { return Ok(Came::Read(word)); }
        if t.inputs.is_empty() && t.trail.iter().all(|&i| t.kept.contains(&i) || slice::leaves_constant(steps, i)) { return Ok(Came::Code); }
        if slice::is_stored_as_one(steps, &t, (at, reg), named) { return Ok(Came::One); }
        let parsed = t.trail.iter().any(|&i| slice::is_digit(&steps[i]));
        // A struct that the program put together in its register is one of the program's, where each part went in without another member of the word that it came from.
        // What was only shifted up by a few bits is still one number, `n << 4`, if its lowest bits went on. By whole bytes, or by 16 bits and more, it can be a member above others that are 0.
        let up = slice::shifted_up(steps, &t);
        let together = slice::has_parts(steps, &t) || up > 0 && (needed & 1 == 0 || up % 8 == 0 || up >= 16 || went.inputs.is_empty());
        // Where nothing that memory had went on, as of the 44 in {44, n}, no word is beside it, and all are asked.
        let words = if together && !went.inputs.is_empty() { slice::words_beside(steps, &t, &went, parsed) } else { slice::words_of(steps, &t, &went, parsed, false) };
        let Some(words) = words else { return Ok(Came::Never) };
        for word in words {
            // `u16::from_be(x) + 1`: how the bytes were stored says nothing of the number.
            if cuts::is_a_turned_load(steps, &t, word.load) { continue; }
            if !self.was_one_number((n, k0 + word.load as u64), (word.addr, word.size), (word.needed, word.named))? { return Ok(Came::Never); }
        }
        Ok(if together { Came::Together } else { Came::One })
    }

    /// The same of a register in the window `w`. What a load read into it was there if it was in memory as the program's.
    fn came(&mut self, w: &Window, (at, reg): (usize, u8), (needed, named): (u64, u64)) -> Result<Came, String> {
        let came = self.register_came((w.n, w.k0, &w.steps), (at, reg), (needed, named))?;
        if let Came::Read(word) = came { if !self.word_was_there((w.n, w.k(word.load)), word)? { return Ok(Came::Never); } }
        Ok(came)
    }

    /// Whether the word that the step at `at` read lay in memory as a number or a struct of the program's. It didn't where optimised code put a register away in its frame with what it had made
    /// of several members at once: `t` of `s->id * n`, which a call saved, and of which `t & 0xfff` is used. What is stored elsewhere, or comes from the kernel, has all its bits by the program.
    /// Where it isn't known what the register had, the word isn't said to have been there.
    fn word_was_there(&mut self, mut at: (usize, u64), mut word: slice::Asked) -> Result<bool, String> {
        for _ in 0..CHASE_HOPS {
            self.reseek(at.0, at.1)?;
            let Some(there) = self.sess().read_mem(word.addr, word.size as usize) else { return Ok(false) };
            if made::le(&there).is_none_or(|v| slice::along(v, word.needed, word.named, false) == 0) { return Ok(true); }
            let (lw, in_parts) = match self.last_to(at, word.addr, super::Kept::from(there.as_slice())) {
                Ok((lw, part)) => (lw, part.is_some()),
                Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                Err(_) => return Ok(true),
            };
            let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(&lw, "kind"), position_of(&lw), thread_of(&lw)) else { return Ok(true) };
            let (mut k0, mut steps) = self.chase_window(n as usize, k, thread)?;
            let came = loop {
                let i = (k - k0) as usize;
                // A register is put away with four bytes or more. One byte is the program's, wherever it lies, and has no neighbour in it.
                let put_away = slice::in_frame(&steps[i], word.addr) && !(0..word.size).any(|b| slice::stored_word(&steps[i], word.addr + b, 1).is_some_and(|bytes| bytes == 1)) && !slice::through_a_pointer(&steps, i) && !self.went_through_a_pointer(at)?;
                if in_parts { return Ok(!put_away); }
                let Some(Live { reg: Reg::X(reg), lo: up, .. }) = slice::stored(&steps[i], word.addr, word.size).filter(|_| put_away) else { return Ok(true) };
                let [needed, named] = [word.needed, word.named].map(|bits| bits << (8 * up));
                let ends = slice::trace_bits(&steps, i, reg, named).end;
                if matches!(ends, End::Window(_)) && k0 > 0 && !slice::gone_back() && self.grow_window(n as usize, thread, &mut k0, &mut steps).is_ok() { continue; }
                break self.register_came((n as usize, k0, &steps), (i, reg), (needed, named))?;
            };
            // Of a copy, where it was read.
            let Came::Read(from) = came else { return Ok(!matches!(came, Came::Never | Came::Unknown)) };
            (at, word) = ((n as usize, k0 + from.load as u64), from);
        }
        Ok(false)
    }

    /// The one question that is asked of every longer number before it is named (T5-dq): whether the bits `named` of `reg`, just before step `at` of a window, are one number of the program's, of which
    /// `needed` went on. One step made it, or one store wrote it, and that is asked back through every copy. A constant is none, as `{7, 1, 2, 3}` has the bits of one, nor is what was put together,
    /// what has a number several times, what has its bytes turned round, or what comes from before the window. `stored`: a store at `at` wrote those bits, and no more of the register counts.
    fn is_one(&mut self, (n, k0, steps): (usize, u64, &[Step]), (at, reg): (usize, u8), (needed, named): (u64, u64), stored: bool) -> Result<bool, String> {
        let v = steps[at].x[usize::from(reg)];
        // A step on 4 bytes of a register that has more above them, which are no copies of its sign: half of a `u64`, or a `u32` with something left above it.
        if !stored && named == low(32) && !matches!((v >> 32, v >> 31 & 1), (0, _) | (0xffff_ffff, 1)) { return Ok(false); }
        let t = slice::trace_bits(steps, at, reg, named);
        if cuts::is_round(steps, &t, stored) || cuts::is_half_turned(steps, &t, v & named) || cuts::is_repeated(steps, &t) { return Ok(false); }
        let words = if self.optimised(steps[at].pc) == Some(false) {
            // What a step made of a variable of a byte or two, in a register that had not been cut to it, is above those no number of the program's.
            if t.trail.iter().any(|&i| self.calculates_with_uncut(steps, i)) { return Ok(false); }
            // It calculates with one number, with `|` and `^` too. A bitfield's word is stored.
            let makes = |i: &usize| slice::calculates(steps[*i].word) || !stored && cuts::is_joining(steps[*i].word) && !slice::makes_constant(steps, *i);
            // But no more of it than its type has.
            if let Some(i) = t.trail.iter().copied().find(|i| !t.kept.contains(i) && makes(i)) { return Ok(self.short_of(steps, i, (v, 64 - named.leading_zeros())).is_none()); }
            let went = slice::trace_bits(steps, at, reg, needed & named);
            match slice::words_in(steps, &t, &went, u64::from(named.count_ones().div_ceil(8)), true) { Ok(words) => words, Err(_) => return Ok(false) }
        } else {
            // Where only a part of the word is needed and it has more above that, the number that a calculation made is said only where something shows it to be the program's.
            if v & named & !needed != 0 && !self.is_shown_whole(steps, &t, named) { return Ok(false); }
            match self.register_came((n, k0, steps), (at, reg), (needed, named)) {
                Ok(Came::One) => {
                    // What a store wrote through a pointer in 4 bytes is a number of 4 bytes, whatever it was made of.
                    if needed & named != named && named == low(32) && !(stored && slice::through_a_pointer(steps, at)) {
                        match self.beside_the_chain(|e| e.is_of_parts((n, k0, steps), &t))? { Some(true) => return Ok(false), Some(false) => {} None => put_in_doubt(v & named) }
                    }
                    // `(n & 0x7f) as u8 * 4` is `n << 2` for the byte that is needed, with bits above it that the program had cut, unless all of it was stored or compared.
                    let up = t.trail.iter().chain(&t.kept).copied().find(|&i| cuts::places_up(steps[i].word) > 0).filter(|_| slice::shifted_up(steps, &t) > 0);
                    return Ok(needed & named == named || up.is_none_or(|i| cuts::is_needed_whole(steps, i)));
                }
                Ok(Came::Read(word)) => vec![word],
                Err(why) if !why.starts_with(super::TOO_FAR) => return Err(why),
                _ => return Ok(false),
            }
        };
        for word in words {
            if cuts::is_a_turned_load(steps, &t, word.load) { continue; }
            if !self.is_one_there((n, k0 + word.load as u64), word)? { return Ok(false); }
        }
        Ok(true)
    }

    /// Whether the bits `named` that `t` traced, of which only some went on, are shown to be a number of the program's, in optimised code. That calculates with registers that have more than the
    /// program's numbers (`!b`, `b * 3`, `b ^ c` after `let b = n as u8`), so a kind of step that nobody has thought of says less, and not a number that nobody had. Shown they are where nothing was
    /// calculated, and where all of the result was used, stored or given back. Or by what went in: a division needs all of its
    /// numbers, and the number of a text is one. The 300 of 200 and 100 isn't shown to be one, though it can be: a loop that counts a byte up 100 times is the same `add` (T5-ei).
    fn is_shown_whole(&self, steps: &[Step], t: &Trace, named: u64) -> bool {
        let made: Vec<usize> = t.trail.iter().copied().filter(|&i| !matches!(decode(steps[i].word), Insn::Load { .. } | Insn::Store { .. })).collect();
        // The last step that calculated, and those after it that only moved what it left.
        let Some(at) = made.iter().position(|i| !t.kept.contains(i)) else { return true };
        let (i, bits) = (made[at], 64 - named.leading_zeros());
        if made[..=at].iter().any(|&j| self.all_was_needed(steps, j, bits)) { return true; }
        let w = steps[i].word;
        // The upper half of a product of 8 bytes needs all of both numbers too: a division by a constant is one.
        let far = || made[..at].iter().any(|&j| crate::bits::taken(steps[j].word, steps[j].nzcv, &steps[j].x).is_some_and(|run| run.first >= 32));
        if cuts::needs_all(w) || cuts::is_a_long_product(w) && far() { return true; }
        t.trail.iter().any(|&j| slice::is_digit(&steps[j])) && crate::parsed::Reader::new(steps).left(i).is_some()
    }

    /// Whether step `i` calculates with a register of which the function had just put a byte or two into a variable, with more above them there: `strb w0, [b]; lsl w0, w0, #1`. That is how
    /// Rust code that isn't optimised calculates with `b` after `let b = n as u8`, and 600 is then a number that nobody had (T5-cr). A line that calculates with `n` itself after `r.low = n as u8`
    /// is other code. After a `let low = n as u8` it is the same code, and nothing tells the two apart. A mask or a sign extension cuts the register and is no such step.
    fn calculates_with_uncut(&self, steps: &[Step], i: usize) -> bool {
        let step = &steps[i];
        if matches!(decode(step.word), Insn::Load { .. } | Insn::Store { .. } | Insn::Mov { .. }) || keeps_fewer(steps, i).is_some() { return false; }
        let Some(read) = slice::sources(step.word, step.nzcv) else { return false };
        let Some(fun) = self.slots(step.pc) else { return false };
        let (own, entry) = activation(steps, i);
        let uncut = read.into_iter().filter(|&r| r < 31).any(|mut r| {
            let all = step.x[usize::from(r)] & low(32);
            for &k in own.iter().rev().filter(|&&k| k < i) {
                let at = &steps[k];
                let insn = decode(at.word);
                if slice::links(at.word) { return false; }
                match insn {
                    Insn::Store { ref regs, .. } => {
                        let [(Reg::X(stored), bytes @ (1 | 2))] = regs[..] else { continue };
                        let above = all >> (8 * u32::from(bytes));
                        // The copies of a sign are no number that was cut off.
                        if stored != r || above == 0 || above == low(32 - 8 * u32::from(bytes)) && all >> (8 * u32::from(bytes) - 1) & 1 == 1 { continue; }
                        let Some(addr) = crate::a64::effective_address(&insn, &at.x) else { continue };
                        if addr < at.x[31] || entry.is_some_and(|entry| addr >= entry) { continue; }
                        // A variable of as many bytes, or one that isn't listed: rustc writes no entry for some (T5-do). Not a struct that starts there, nor a wider number.
                        if fun.slots.iter().all(|slot| slot_at(slot, at) != addr || slot.integer && slot.bytes == Some(u64::from(bytes))) { return true; }
                    }
                    Insn::Load { ref regs, .. } if regs.iter().any(|&(x, _)| x == Reg::X(r)) => return false,
                    Insn::Mov { rd: Reg::X(rd), rm: Reg::X(rm), .. } if rd == r => r = rm,
                    _ if slice::destination(at.word) == Some(r) || steps[k + 1].x[usize::from(r)] != at.x[usize::from(r)] => return false,
                    _ => {}
                }
            }
            false
        });
        // What the program then stores whole into a number of 4 or 8 bytes of its own is that long. The type says so, not the store: a compiler can put a shorter number away in a whole register.
        uncut && !slice::result(steps, i).is_some_and(|made| own.iter().filter(|&&k| k > i).any(|&k| {
            let at = &steps[k];
            let insn = decode(at.word);
            let Insn::Store { ref regs, .. } = insn else { return false };
            let [(Reg::X(stored), bytes @ (4 | 8))] = regs[..] else { return false };
            stored != 31 && at.x[usize::from(stored)] & low(32) == made & low(32)
                && crate::a64::effective_address(&insn, &at.x).is_some_and(|addr| fun.slots.iter().any(|slot| slot_at(slot, at) == addr && slot.integer && slot.bytes == Some(u64::from(bytes))))
        }))
    }

    /// The same of a word in memory, as the step at `at` read it. What the kernel or another program put there has no store that says it, and is not named.
    fn is_one_there(&mut self, at: (usize, u64), word: slice::Asked) -> Result<bool, String> {
        match self.was_written_as_one(at, (word.addr, word.size), (word.needed, word.named), true) { Err(why) if why.starts_with(super::TOO_FAR) => Ok(false), one => one }
    }

    /// The same of `word`, which `input` is said to be a part of.
    fn is_one_word(&mut self, w: &Window, input: &Input, word: &Word) -> Result<bool, String> {
        let addr = input.addr - u64::from(word.bits.first / 8);
        self.is_one_there((w.n, w.k(input.at)), slice::Asked { load: input.at, addr, size: word.size, needed: word.bits.mask(), named: low(8 * word.size as u32) })
    }

    /// The same of the word that `input` lies in, as its load read it.
    fn is_one_read(&mut self, w: &Window, input: &Input) -> Result<bool, String> {
        let Some((addr, size)) = slice::loaded_with(&w.steps[input.at], input.addr, 1).filter(|(_, size)| *size <= 8) else { return Ok(false) };
        self.is_one_there((w.n, w.k(input.at)), slice::Asked { load: input.at, addr, size, needed: slice::place_in(input, addr), named: low(8 * size as u32) })
    }

    /// Whether the `size` bytes at `lo`, all that the load read into its register, were a number of their own, or the lowest bytes of a longer one. A cast to 4 bytes of a sum of two u64 is
    /// compiled to two loads of 4, and 3768441467 of 1769000000123 is no number of the program's. They are one of their own where a store wrote just them, or where they were put beside another,
    /// as two members of a struct are that one register copied. `TOO_FAR` where the budget ended before that was known. `below`: they are known to be a number below 0, which says it with copies of its sign above it too. Code that isn't
    /// optimised loads all of a number.
    fn stored_longer(&mut self, (n, k0, steps): (usize, u64, &[Step]), load: usize, (mut lo, size): (u64, u64), below: bool) -> Result<Stood, String> {
        if size > 4 || !lo.is_multiple_of(2 * size) || self.optimised(steps[load].pc) == Some(false) || slice::loaded_with(&steps[load], lo, size) != Some((lo, size)) { return Ok(Stood::Alone); }
        let (mut at, own) = ((n, k0 + load as u64), low(8 * size as u32));
        self.reseek(at.0, at.1)?;
        let Some(near) = self.sess().read_mem(lo & !7, 8) else { return Ok(Stood::Unknown) };
        let (there, above) = near[(lo % 8) as usize..].split_at(size as usize);
        if above.iter().all(|&b| b == 0) || below && above.iter().all(|&b| b == 0xff) { return Ok(Stood::Alone); }
        // Nothing writes the program's own code and the tables in it, so there is no store to look for.
        if self.in_the_code(n).contains(&lo) { return Ok(Stood::Unknown); }
        for _ in 0..CHASE_HOPS {
            let lw = match self.last_to(at, lo, super::Kept::from(there)) { Ok((lw, None)) => lw, Ok((lw, Some(_))) => return Ok(if crate::explain::get_str(&lw, "kind") == Some("store") { Stood::Alone } else { Stood::Unknown }), Err(why) if why.starts_with(super::TOO_FAR) => return Err(why), Err(_) => return Ok(Stood::Unknown) };
            // What the kernel wrote, or nothing did, no store tells of.
            let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(&lw, "kind"), position_of(&lw), thread_of(&lw)) else { return Ok(Stood::Unknown) };
            let (k0, steps) = self.chase_window(n as usize, k, thread)?;
            let step = &steps[(k - k0) as usize];
            let Some(long) = slice::stored_word(step, lo, size) else { return Ok(Stood::Unknown) };
            if long == size { return Ok(Stood::Alone); }
            // Through the copies of it, which can take more along.
            if let Ok(from) = self.stored_from(&lw, (lo, size), own, 64)? { (at, lo) = from; continue; }
            if long > 8 || !matches!(slice::stored(step, lo, size), Some(Live { reg: Reg::X(_), lo: 0, .. })) { return Ok(Stood::Unknown); }
            if self.written_as(at, (lo, long), own, 64)? == cuts::How::Apart { return Ok(Stood::Alone); }
            let one = self.is_one_there(at, slice::Asked { load: 0, addr: lo, size: long, needed: own, named: low(8 * long as u32) })?;
            // The walks back went as far as they may, and what they said since is no answer.
            if slice::gone_back() { return Err(super::TOO_FAR.into()); }
            if !one { return Ok(Stood::Unknown); }
            self.reseek(at.0, at.1)?;
            return Ok(self.sess().read_mem(lo, long as usize).map_or(Stood::Unknown, Stood::In));
        }
        Err(super::TOO_FAR.into())
    }

    /// The same for `given`, an operand: the word that it is known to be a part of, or `None` in place of that where nothing shows whether it is one.
    fn is_part_of_longer(&mut self, w: &Window, s: &Settled, given: &Given) -> Result<Option<Option<Word>>, String> {
        let Source::Memory(input) = given.source else { return Ok(None) };
        if input.float || given.expected || s.number(&input).is_some() || s.entry(&input).is_some() && slice::counts_by_its_size(&w.steps[input.at]) { return Ok(None); }
        let (bits, size) = match s.word(given) { Some(word) => (word.bits, word.size), None if input.cut.is_none() => (Bits { first: 0, width: 8 * input.size as u32 }, input.size), None => return Ok(None) };
        // The reading below 0 comes first where the type of what was made of it has a sign.
        let below = given.shown.starts_with('-') && s.word(given).is_none();
        let stood = match self.stored_longer((w.n, w.k0, &w.steps), input.at, (input.addr - u64::from(bits.first / 8), size), below) { Err(why) if why.starts_with(super::TOO_FAR) => Stood::Unknown, longer => longer? };
        Ok(match stood {
            // What says that the bytes that were loaded have a sign says nothing of the longer number.
            Stood::In(there) => Word::new(&there, bits, None, false).map(Some),
            // Of a byte nothing is said then: each character of a text that was read would have it. And of a word that it is known to be some bits of the list says already what is known.
            Stood::Unknown if size > 1 && s.word(given).is_none() && s.entry(&input).is_none() => Some(None),
            _ => None,
        })
    }

    /// What `ask` finds. The chain has the budget, the checkpoints and the walks back afterwards that it had before, so that it ends no earlier for what is asked beside it.
    fn beside_the_chain<T>(&mut self, ask: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        let (budget, pins, back) = (self.budget.replace(super::Budget::beside()), self.pins.clone(), slice::may_go_back(BACK_BESIDE));
        let found = ask(self);
        slice::may_go_back(back);
        self.pins = pins;
        *self.budget.borrow_mut() = budget;
        found
    }

    /// What `ask` finds of one of many inputs, or `less`, which claims less, where enough were asked about: `before` it at this step, and in the whole `explain`. The chain goes on either way.
    fn ask_beside<T>(&mut self, before: usize, less: T, ask: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        if before >= ASKED_MAX || before >= INPUTS_SHOWN && self.beside_searches.get() >= BESIDE_SEARCHES { return Ok(less); }
        let was = std::mem::replace(&mut self.asks_beside, true);
        let found = ask(self);
        self.asks_beside = was;
        found
    }

    /// Whether what `t` traced was calculated from a part of a longer number, of which optimised code had loaded no more: 3301102108, the sum of two halves, is no number of the program's either.
    /// `None` where the budget ended before that was known.
    fn is_of_parts(&mut self, (n, k0, steps): (usize, u64, &[Step]), t: &Trace) -> Result<Option<bool>, String> {
        let mut known = true;
        for input in t.inputs.iter().filter(|input| input.cut.is_none() && !input.float).take(INPUTS_SHOWN) {
            match self.stored_longer((n, k0, steps), input.at, (input.addr, input.size), false) {
                Ok(Stood::In(_)) => return Ok(Some(true)),
                Err(why) if why.starts_with(super::TOO_FAR) => known = false,
                Err(why) => return Err(why),
                Ok(Stood::Alone | Stood::Unknown) => {}
            }
        }
        Ok(known.then_some(false))
    }

    /// Say with the operands `givens` which of them are parts of longer numbers that optimised code loaded no more of, and of which that isn't known. It is asked last. A part of a word has no sign.
    fn name_the_longer(&mut self, w: &Window, s: &mut Settled, givens: &mut [Given], f: &Followed) -> Result<(), String> {
        if f.is_text() { return Ok(()); }
        let mut found = Vec::new();
        for given in givens.iter().take(INPUTS_SHOWN) {
            if let Some(word) = self.beside_the_chain(|e| e.is_part_of_longer(w, s, given))? { found.push((given.source, word)); }
        }
        for (source, word) in found {
            let Some(word) = word else { s.unsure.push(source); continue };
            for given in givens.iter_mut().filter(|given| given.source == source) {
                // Some bits that an instruction read with their sign keep it.
                if !(given.shown.starts_with('-') && matches!(source, Source::Memory(input) if input.cut.is_some())) { given.shown = word.bits.from(word.all).to_string(); }
            }
            s.words.retain(|(of, _)| *of != source);
            s.words.push((source, word));
            s.several.retain(|of| *of != source);
        }
        Ok(())
    }

    /// On from a value that was computed from what is not to be named: to the members of that, by its trace. Where the trace reaches nothing, this is all there is to say.
    fn past_longer<W: Write>(&mut self, w: &Window, (end, live): (u64, Live), i: usize, f: &Followed, went: &mut Went, out: &mut W) -> Result<Another, String> {
        let t = slice::trace_some(&w.steps, w.at(end), live.reg, f.bits_in(live));
        if !t.inputs.is_empty() || matches!(t.end, End::Window(_)) { return Ok(Another::None); }
        // Step `i` took the value out of it: the line stays where the number isn't named.
        let at = self.place_of_claim(w, i)?;
        self.stop(went, format!("{} was computed from {}{}", f.shown, made::LONGER, at.at()), Some((w, &at)), out)?;
        Ok(Another::End)
    }

    /// Whether what `met` is of, which step `i` made a number of `width` bits of, was a number itself. All of it was, if the step needed all of it, as a quotient does. Of `t & 0xff0` it needs a
    /// few bits, and optimised code can have had more in the register then than the program did.
    fn was_a_number(&mut self, w: &Window, met: &cuts::Met, i: usize, width: u32) -> Result<bool, String> {
        let named = low(met.bits);
        let Some(needed) = slice::read_for(&w.steps, i, met.reg, low(width)).map(|bits| bits & named) else { return Ok(false) };
        if slice::along(met.word, needed, named, false) == 0 { return Ok(true); }
        let asked = match self.came(w, (met.from, met.reg), (needed, named)) {
            Ok(Came::Read(word)) => self.was_one_number((w.n, w.k(word.load)), (word.addr, word.size), (word.needed, word.named)),
            came => came.map(|came| matches!(came, Came::One | Came::Code)),
        };
        match asked { Err(why) if why.starts_with(super::TOO_FAR) => Ok(false), asked => asked }
    }

    /// Whether the word that `met` cut was calculated on another line than the one that took the bits out of it, or than is known.
    fn is_of_another_line(&mut self, w: &Window, met: &cuts::Met) -> Result<bool, String> {
        let t = slice::trace_bits(&w.steps, met.from, met.reg, low(met.bits));
        let Some(maker) = t.trail.iter().copied().find(|&i| slice::calculates(w.steps[i].word)) else { return Ok(false) };
        let cuts::At::Step(i) = met.at else { return Ok(true) };
        let (at, of) = (self.place(w, w.k(i))?, self.place(w, w.k(maker))?);
        Ok(at.line != of.line || at.nearest != of.nearest)
    }

    /// Whether the word that `met` cut can be named as the number that a calculation made. Of a value from before the window nothing is known here, and nor is it where the search goes too far.
    fn came_alone(&mut self, w: &Window, met: &cuts::Met) -> Result<bool, String> {
        self.is_one((w.n, w.k0, &w.steps), (met.from, met.reg), (low(met.kept) << met.first, low(met.bits)), false)
    }

    /// Whether the step at `at` loaded through a pointer (`slice::through_a_pointer`).
    fn went_through_a_pointer(&mut self, at: (usize, u64)) -> Result<bool, String> {
        self.reseek(at.0, at.1)?;
        let thread = self.sess().current_thread();
        let (k0, steps) = self.chase_window(at.0, at.1, thread)?;
        Ok(slice::through_a_pointer(&steps, (at.1 - k0) as usize))
    }

    /// Whether the word that `input` lies in, as its load read it, was there (`word_was_there`), and can be named with the input. `beside`: it is one of many, of this kind, and what to say of
    /// it where that isn't known (`ask_beside`).
    fn was_there(&mut self, w: &Window, input: &Input, beside: Option<(&Settled, &'static str, bool)>) -> Result<bool, String> {
        if self.optimised(w.steps[input.at].pc) == Some(false) { return Ok(true); }
        let Some((lo, size)) = slice::loaded_with(&w.steps[input.at], input.addr, 1).filter(|(_, size)| *size <= 8) else { return Ok(true) };
        let word = slice::Asked { load: input.at, addr: lo, size, needed: slice::place_in(input, lo), named: low(8 * size as u32) };
        let less = beside.is_some_and(|(.., less)| less);
        let ask = |e: &mut Self| match e.word_was_there((w.n, w.k(input.at)), word) { Err(why) if why.starts_with(super::TOO_FAR) => Ok(less), there => there };
        match beside { Some((s, what, _)) => self.ask_beside(s.nth(what), less, ask), None => ask(self) }
    }

    /// Keep that `said` named the number that `met` has, of which what `went` traced went on, to be asked about after the answer.
    fn keep_named(&mut self, w: &Window, met: &cuts::Met, went: Trace, said: String) {
        if self.beside || self.optimised(w.steps[met.from].pc) == Some(false) { return; }
        let t = slice::trace_bits(&w.steps, met.from, met.reg, low(met.bits));
        if t.end != End::Done || went.end != End::Done { return; }
        // It is known by its store, and not by each of the words that went into it (T5-cz).
        if slice::is_stored_as_one(&w.steps, &t, (met.from, met.reg), low(met.bits)) { return; }
        let moved = t.trail.iter().all(|&i| t.kept.contains(&i) || slice::leaves_constant(&w.steps, i));
        let parsed = t.trail.iter().any(|&i| slice::is_digit(&w.steps[i]));
        match slice::words_of(&w.steps, &t, &went, parsed, false) {
            None if moved => {}
            None => self.named.push(Named { said, word: None, moved }),
            Some(words) => self.named.extend(words.into_iter().map(|word| Named { said: said.clone(), word: Some(((w.n, w.k(word.load)), word)), moved })),
        }
    }

    /// The same of the operands that a sentence lists.
    fn keep_operands(&mut self, w: &Window, s: &Settled, givens: &[Given], f: &Followed) {
        if self.beside { return; }
        for &(input, word, moved) in &s.came {
            let Some(given) = givens.iter().find(|given| matches!(given.source, Source::Memory(i) if i == input)) else { continue };
            self.named.push(Named { said: format!("{} was computed from {}", f.shown, given.shown), word: Some(((w.n, w.k(input.at)), word)), moved });
        }
    }

    /// The same of the word that the value was cut out of after the load at `at`, of which it lay at `addr` (`Went::wider`).
    pub(super) fn keep_wider(&mut self, at: (usize, u64), addr: u64, f: &Followed, wider: &Taken) {
        if !check::asked_for() || self.beside || !wider.known { return; }
        let (size, first) = wider.place();
        let word = slice::Asked { load: 0, addr: addr - u64::from(first / 8), size, needed: low(f.width()) << first, named: low(8 * size as u32) };
        self.named.push(Named { said: format!("{} is a part of {}", wider.named.0, wider.named.1), word: Some((at, word)), moved: true });
    }

    /// What came along with each operand: more of the word that its load read than `went` has, which is what the value was made of. `ends`: those that an instruction had taken out before.
    /// And the word that an operand is said to be a part of.
    fn came_with(&self, w: &Window, s: &Settled, went: &[Input], ends: &[Input]) -> Vec<(Input, slice::Asked, bool)> {
        let word_of = |input: &Input| {
            let (addr, size) = slice::loaded_with(&w.steps[input.at], input.addr, 1).filter(|(_, size)| *size <= 8)?;
            let word = slice::Asked { load: input.at, addr, size, needed: slice::place_in(input, addr), named: low(8 * size as u32) };
            let more = slice::along(slice::word_read(&w.steps, input.at, (addr, size))?, word.needed, word.named, false) != 0;
            (more && self.optimised(w.steps[input.at].pc) != Some(false)).then_some((*input, word, true))
        };
        let of = |input: &Input| {
            let (addr, size) = slice::loaded_with(&w.steps[input.at], input.addr, 1).filter(|(_, size)| *size <= 8)?;
            let needed = went.iter().filter(|i| i.at == input.at && (addr..addr + size).contains(&i.addr)).fold(0, |all, i| all | slice::place_in(i, addr));
            let word = slice::Asked { load: input.at, addr, size, needed, named: slice::place_in(input, addr) };
            let more = needed != 0 && slice::along(slice::word_read(&w.steps, input.at, (addr, size))?, needed, word.named, ends.contains(input)) != 0;
            (more && self.optimised(w.steps[input.at].pc) != Some(false)).then_some((*input, word, false))
        };
        let parts = s.words.iter().filter_map(|(source, _)| match source { Source::Memory(input) => word_of(input), _ => None });
        s.inputs.iter().filter(|(i, _)| !i.float && s.numbers.iter().all(|n| n.input != *i)).filter_map(|(i, _)| of(i)).chain(parts).collect()
    }

    /// The net of the tests. Each word of which a sentence named more than went on has to have been one number, as `came_alone` and `settle` ask before they name it: here all sentences are
    /// asked, whatever way led to them, and one whose word was none is said on stderr. That comes after the answer and changes none. It is asked only of the recording that the `explain` is
    /// of, and not of a caller's or a sender's. A search that fails is said too, and the command goes on.
    pub(super) fn ask_what_was_named(&mut self) {
        let at = (self.n, self.k, self.phase);
        let mut asked: Vec<((usize, u64), slice::Asked, bool, bool)> = Vec::new();
        for Named { said, word, moved } in std::mem::take(&mut self.named) {
            let known = word.and_then(|(at, word)| asked.iter().find(|(a, w, m, _)| (*a, *w, *m) == (at, word, moved)).map(|(.., one)| *one));
            let one = match (word, known) {
                (None, _) => false,
                (_, Some(one)) => one,
                (Some((at, word)), None) => {
                    let one = if moved { self.word_was_there(at, word) } else { self.was_one_number(at, (word.addr, word.size), (word.needed, word.named)) };
                    let one = one.unwrap_or_else(|why| {
                        if !why.starts_with(super::TOO_FAR) { eprintln!("retrace: what {said} names could not be asked about: {why}"); }
                        true
                    });
                    asked.push((at, word, moved, one));
                    one
                }
            };
            if !one { check::names_more(&said); }
        }
        if let Err(why) = self.recover(at) { eprintln!("retrace: the position before the tests' questions was not found again: {why}"); }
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
        Ok(at.is_beside(&of) && at.nearest == of.nearest)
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
    /// Of it `needed` went on, and `named` is to be said. One that was put together, or written in parts, is none, whoever did that. Where nothing says how it came to be, as of one from the
    /// kernel or a constant of the code's, it is one if no other member can have come along (`slice::along`), as all of it is needed then. This is the only place that answers it.
    fn was_one_number(&mut self, at: (usize, u64), lies: (u64, u64), bits: (u64, u64)) -> Result<bool, String> { self.was_written_as_one(at, lies, bits, false) }

    /// `named_by`: for a sentence that names the word (`is_one`). One that unoptimised code calculated is one, whatever it was made of.
    fn was_written_as_one(&mut self, at: (usize, u64), (lo, bytes): (u64, u64), (needed, named): (u64, u64), named_by: bool) -> Result<bool, String> {
        let mut words = vec![(at, slice::Asked { load: 0, addr: lo, size: bytes, needed, named })];
        // 448 + 40 share no bit, as two members do. A sum of code that isn't optimised is one number all the same.
        let mut apart = false;
        for hop in 0..CHASE_HOPS {
            let Some((at, slice::Asked { addr: lo, size: bytes, needed, named, .. })) = words.pop() else { return Ok(!apart) };
            self.reseek(at.0, at.1)?;
            let Some(word) = self.sess().read_mem(lo, bytes as usize) else { return Ok(false) };
            let alone = made::le(&word).is_some_and(|word| slice::along(word, needed, named, false) == 0);
            // A word of which nothing went on is another member.
            if needed == 0 { if alone { continue; } return Ok(false); }
            if hop == 0 && self.written_as(at, (lo, bytes), needed, 64)? == cuts::How::Apart { apart = true; if !named_by { return Ok(false); } }
            let lw = match self.last_to(at, lo, super::Kept::from(word.as_slice())) {
                Ok((lw, None)) => lw,
                Ok(_) => return Ok(false),
                Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                Err(_) if alone => continue,
                Err(_) => return Ok(false),
            };
            let (Some("store"), Some((n, k)), Some(thread)) = (crate::explain::get_str(&lw, "kind"), position_of(&lw), thread_of(&lw)) else {
                // What nothing wrote is a constant like those in the code: `{7, 1, 2, 3}` of a static has the bits of one number. So has the head of a file, a length of 12 bits and a version.
                if alone { continue; }
                return Ok(false);
            };
            let (mut k0, mut steps) = self.chase_window(n as usize, k, thread)?;
            // Optimised code can't show that it was a sum all the same.
            if apart && self.optimised(steps[(k - k0) as usize].pc) == Some(true) { return Ok(false); }
            let mut round = false;
            let made = loop {
                let i = (k - k0) as usize;
                let Some(live) = slice::stored(&steps[i], lo, bytes) else { break Err(cuts::How::Unknown) };
                let of = |bits: u64| slice::trace_some(&steps, i, live.reg, u128::from(bits) << (8 * live.lo));
                let (t, went) = (of(named), of(needed));
                if matches!(t.end, End::Window(_)) && k0 > 0 && !slice::gone_back() && self.grow_window(n as usize, thread, &mut k0, &mut steps).is_ok() { continue; }
                if named_by && cuts::is_repeated(&steps, &t) { break Err(cuts::How::Apart); }
                // Optimised code loads 4 bytes of 1769000000123 where fewer are kept of it, and those 4 are no number.
                if named_by && slice::stored_word(&steps[i], lo, bytes).is_some_and(|all| all > bytes) && slice::was_made_longer(&steps, &t, bytes) { break Err(cuts::How::Apart); }
                let plain = self.optimised(steps[i].pc) == Some(false);
                round = cuts::is_round(&steps, &t, true);
                // Where the word came apart, the sum has to have left all of it: {2025, 4, 11 + 14} has a sum too, of one member.
                let all_of_it = |i: usize| !apart || slice::result(&steps, i).zip(made::le(&word)).is_some_and(|(left, word)| (left ^ word) & named == 0);
                if named_by && plain && !slice::has_parts(&steps, &t) {
                    let made = |i: &usize| !t.kept.contains(i) && slice::calculates(steps[*i].word) && all_of_it(*i);
                    if let Some(i) = t.trail.iter().copied().find(made) {
                        // No more of it than its type has.
                        if live.lo == 0 && self.short_of(&steps, i, (made::le(&word).unwrap_or(0), 64 - named.leading_zeros())).is_some() { return Ok(false); }
                        apart = false;
                        break Ok(vec![]);
                    }
                }
                let made = slice::words_in(&steps, &t, &went, bytes, plain);
                break made.map(|words| words.into_iter().filter(|word| !cuts::is_a_turned_load(&steps, &t, word.load)).collect());
            };
            // Its bytes were turned round for memory.
            if round && (named_by || !alone) { return Ok(false); }
            let made = match made { Ok(made) => made, Err(cuts::How::Unknown) if alone => continue, Err(_) => return Ok(false) };
            words.extend(made.into_iter().map(|word| ((n as usize, k0 + word.load as u64), word)));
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

    /// Whether the store at `p` wrote the `width` bits that are followed with more above them, which were not put there apart from them. `read`: the load of them after it, and where it read them.
    pub(super) fn wrote_as_one(&mut self, p: Point, width: u32, read: (usize, u64, u64)) -> Result<Wrote, String> {
        if p.read { return Ok(Wrote::Apart); }
        let (k0, steps) = self.chase_window(p.n, p.k, p.thread)?;
        let i = (p.k - k0) as usize;
        let (Some(bytes), Some(Live { reg: Reg::X(reg), lo: 0, .. })) = (slice::stored_word(&steps[i], p.addr, p.size), slice::stored(&steps[i], p.addr, p.size)) else { return Ok(Wrote::Apart) };
        // In code that isn't optimised a sum has one number, also of bytes that were widened before. In a type of no more bits than are followed it made those, and no line after it cut them.
        let sum = cuts::maker(&steps, i, reg, 8 * bytes as u32).filter(|&made| slice::adds_up(steps[made].word) && self.optimised(steps[made].pc) == Some(false));
        if sum.and_then(|made| self.type_in(&steps, made)).is_some_and(|bits| bits <= width) { return Ok(Wrote::Short); }
        // Of a longer one, that number is known: 66 is the low byte of the 65346 that 10 less 200 is in a `u16`.
        let (v, stored) = (steps[i].x[usize::from(reg)], 8 * bytes as u32);
        if let Some((own, _)) = sum.and_then(|made| self.short_of(&steps, made, (v, stored))).filter(|&(own, _)| own > width) { return Ok(Wrote::One(v & low(own))); }
        let summed = || sum.is_some();
        if self.optimised(steps[i].pc) != Some(false) && cuts::is_shifted_below_zero(&steps, i, reg, width) { return Ok(Wrote::Apart); }
        if 8 * bytes as u32 <= width || cuts::came_with(&steps, i, reg, low(width), 8 * bytes as u32) == cuts::How::Apart && !summed() { return Ok(Wrote::Apart); }
        let word = low(8 * bytes as u32);
        let t = slice::trace_bits(&steps, i, reg, word);
        // What was in the register from before the window is looked for in a longer one.
        let (mut k0, mut long): (u64, Option<Vec<Step>>) = (k0, None);
        while k0 > 0 && !slice::gone_back() && matches!(slice::trace_bits(long.as_deref().unwrap_or(&steps), (p.k - k0) as usize, reg, word).end, End::Window(_)) {
            let mut more = long.take().unwrap_or_else(|| steps.clone());
            if self.grow_window(p.n, p.thread, &mut k0, &mut more).is_err() { long = Some(more); break; }
            long = Some(more);
        }
        let all = long.as_deref().unwrap_or(&steps);
        let one = if self.is_one((p.n, k0, all), ((p.k - k0) as usize, reg), (low(width), word), true)? { Wrote::One(steps[i].x[usize::from(reg)] & word) } else { Wrote::Longer(steps[i].x[usize::from(reg)] & word) };
        // All of a product that went into memory is one number (T5-cz), and nothing else is asked.
        if slice::is_stored_as_one(&steps, &t, (i, reg), word) { return Ok(one); }
        let logic = || cuts::logic_of(&steps, &t).is_some_and(|made| self.optimised(steps[made].pc) != Some(false));
        if !cuts::may_have_more(&steps, i, reg, 8 * bytes as u32) && !logic() { return Ok(one); }
        // A register that was put away comes back whole. Where less was read of it, the frame had the number itself, and all of a product is one.
        Ok(if slice::is_a_product(&steps, &t, (i, reg), word) && self.read_less(read, bytes)? { one } else { Wrote::Unsure })
    }

    /// `wider`, what is left of it after the store that wrote `v` was asked (`Taken::of_one`, `Taken::not_of`). That store can have written another word than the load at `at` read, 700 as a `u64` that was
    /// cut before it went into {700, 5}: it says nothing of the 328380 then, which is asked about by itself. `f` lies at `addr` in it.
    pub(super) fn as_read(&mut self, at: (usize, u64), addr: u64, f: &Followed, v: u64, wider: Taken) -> Result<Option<Taken>, String> {
        if !wider.known || wider.is_of(v) { return Ok(Some(wider)); }
        self.reseek(at.0, at.1)?;
        let thread = self.sess().current_thread();
        let (step, insn) = self.step_here(thread)?;
        let Some((lo, read)) = slice::loaded_with(&Step { word: insn.unwrap_or(0), ..step }, addr, 1) else { return Ok(wider.of_longer()) };
        let (size, first) = wider.place();
        let start = addr - u64::from(first / 8);
        // It can be some bytes of what the load read. Of one with more than the load read nothing is known, unless that is all 0 or its sign, as above a short number in its register.
        let asked = match size.cmp(&read) {
            std::cmp::Ordering::Equal => Some((lo, read)),
            std::cmp::Ordering::Less => Some((start, size)).filter(|_| start >= lo && start + size <= lo + read),
            std::cmp::Ordering::Greater => Some((lo, read)).filter(|_| start == lo && wider.fits(8 * read as u32)),
        };
        let Some((lo, size)) = asked else { return Ok(wider.of_longer()) };
        let own = f.cut.as_ref().map_or(low(f.width()), |(_, bits)| bits.mask());
        let word = slice::Asked { load: 0, addr: lo, size, needed: own << (8 * (addr - lo)), named: low(8 * size as u32) };
        Ok(if self.is_one_there(at, word)? { Some(wider) } else { wider.of_longer() })
    }

    /// Whether the load at step `k` of interval `n` read the byte at `addr` with fewer than `bytes`.
    fn read_less(&mut self, (n, k, addr): (usize, u64, u64), bytes: u64) -> Result<bool, String> {
        self.reseek(n, k)?;
        let thread = self.sess().current_thread();
        let (step, insn) = self.step_here(thread)?;
        Ok(slice::loaded_with(&Step { word: insn.unwrap_or(0), ..step }, addr, 1).is_some_and(|(_, size)| size < bytes))
    }

    /// `f is the low byte of W, at FILE:LINE`, with its step of the JSON. Where W is the number that the assert expected, that is said of it, and the chase goes on to what made it.
    /// Not `proven`: W may have been no number of the program's, and is not said.
    fn part_at(&self, n: usize, thread: u32, at: &Place, f: &Followed, of: &Word, proven: bool) -> Taken {
        let expected = proven && !f.is_text() && f.expected.is_some_and(|e| e.is_shown(&of.value));
        let sized = f.no_wider(of);
        let said = match expected {
            true => format!("is {}, the value the assert expected,", sized.said()),
            false => format!("is {}", if proven { sized.said() } else { sized.said_of_longer() }),
        };
        let under = if at.nearest.is_empty() { String::new() } else { format!("\nretrace:     in {} on thread {thread}, ({n}, {})", at.nearest, at.k) };
        // Its comma is for the place.
        let said = if at.at().is_empty() { said.trim_end_matches(',').to_string() } else { said };
        // `by` is never a line of optimised code, nor of code that does not say: `cut_by` gives it where the code is known to be unoptimised (`place_of_cut_of`), of the step's own instruction.
        let near = at.is_near();
        let by = at.by.as_ref().filter(|_| at.line.is_none()).and_then(crate::explain::frame_loc).map(|by| format!(", cut before or when {by} ran")).unwrap_or_default();
        let shown = f.as_part(of);
        let text = format!("retrace:   {shown} {said}{}{by}{under}", at.at());
        let mut fields = vec![("kind", J::Str("part".into()))];
        fields.extend(value_of(shown));
        if proven { fields.extend(of_word(Some(&sized))); }
        if expected { fields.push(("expected", J::Bool(true))); }
        // Its own field: not the proven line, which `lines` holds.
        fields.extend(at.by.clone().filter(|_| at.line.is_none()).map(|by| ("cut_before_or_when", by)));
        fields.extend(self.whereabouts_of(n, thread, at));
        fields.push(("lines", J::Arr(at.line.iter().cloned().collect())));
        let longer = Some(()).filter(|_| proven && at.line.is_some()).map(|_| { let t = self.part_at(n, thread, at, f, of, false); (t.text, t.step) });
        let taken = Taken { text, step: J::Obj(fields), longer, ask: (self.trace.clone(), (n as u64, at.k)), thread, named: (f.shown.clone(), of.value.clone(), of.bits.first), size: of.size, known: proven, cut: false, masked: false, lined: at.line.is_some(), near: (near, self.near.clone()) };
        if is_in_doubt(of.all) { taken.in_doubt() } else { taken }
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
        let word = if what == Address::Pointer && !handed || f.is_text() { None } else if block { f.cut.as_ref().and_then(|(there, bits)| f.word_of(there, *bits, false)) } else { self.read_with(w, p, f)? };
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
        Ok(f.word_of(&word, Bits { first: bits.first + 8 * (p.addr - lo) as u32, ..bits }, false))
    }

    /// Says the line that took the value out of several numbers in one register, where no sentence that waits to be said has one: one step gets one sentence. `after`: the step that the next sentence names.
    fn say_its_line<W: Write>(&mut self, w: &Window, s: &Settled, f: &Followed, after: Option<usize>, went: &mut Went, out: &mut W) -> Result<(), String> {
        if after.is_none() && went.taken.iter().any(|taken| taken.lined) { return Ok(()); }
        if let Some(taken) = self.taken_out_of_several(w, s, f, after)? { went.say_line(taken, out)?; }
        Ok(())
    }

    /// `parsed from the text "300" in F at FILE:LINE`, with its step; or, of `computed`, a value that the text's number is only without its minus, that it was computed from the text.
    #[allow(clippy::too_many_arguments)]
    fn say_of_the_text<W: Write>(&mut self, w: &Window, at: &Place, (text, addr): (&str, u64), computed: Option<&str>, lines: Vec<J>, went: &mut Went, out: &mut W) -> Result<(), String> {
        let said = computed.map_or("parsed".into(), |value| format!("{value} was computed"));
        line(out, format_args!("retrace:   {said} from the text {text:?}{}", at.within("in")))?;
        say_near(out, at.is_near(), &self.near)?;
        let mut fields = vec![("text", J::Str(text.to_string())), ("address", hex(addr))];
        if let Some(value) = computed { fields.extend(value_of(value).into_iter().chain([("inputs", J::Arr(vec![]))])); }
        self.step(went, if computed.is_some() { "computed" } else { "parsed" }, fields, w, at, lines);
        Ok(())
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
            *f = Followed { bytes, cut: None, round: true, most: None, of_text: false, typed: None, ty: f.type_of(size as usize), ..f.clone() };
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
        // Bits that a mask took of the bytes as they lie in memory, before those were turned round, are of no number (T5-dp 2).
        if !f.round && s.turned.is_empty() && matches!(made, Made::From(_) | Made::Several(_)) && cuts::is_masked_before_a_turn(&w.steps, &s.trace) {
            return self.stop(went, format!("{} was made of bytes that lie in memory in the other order", f.shown), None, out);
        }
        // The line is that of the last step that made the value, which can be a later one than the division's.
        if s.divided.is_some() && !f.is_text() && matches!(made, Made::From(_) | Made::Several(_)) {
            let at = self.made_at(&w, &s, &computing)?;
            return self.stop(went, format!("{} was computed from {}{}", f.shown, made::LONGER, at.at()), Some((&w, &at)), out);
        }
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
            let words: Vec<u64> = match &made { Made::From(given) => s.word(given).map(|word| word.all).into_iter().collect(), Made::Several(givens) => givens.iter().filter_map(|g| s.word(g)).map(|word| word.all).collect(), _ => Vec::new() };
            let parts = !words.is_empty();
            let known = match &made { Made::Constant { .. } => true, Made::From(given) if given.expected => true, _ => false };
            let of_compiler = !known && if f.is_text() { matches!(made, Made::Several(_)) } else { listed.is_some() };
            // What a library did before the last step is no sign of an optimised program.
            let steps: Vec<u64> = computing.iter().map(|&i| w.k(i)).collect();
            if !f.is_text() && listed.is_some_and(|listed| s.hidden || !whole::is_whole(&w.steps, &s.trace, &listed, parts || f.word() == 0))
                || of_compiler && self.is_optimised(&w, &steps)? {
                let (from, how) = s.unlisted(&w.steps, !matches!(made, Made::Unfollowed(_)));
                let moved = || s.trace.taken.last().or(s.trace.passed.last()).map(|t| t.at);
                let Some(made) = self.last_made(&w, &s, f, made_by(&w.steps, &s.trace, &computing).or_else(moved)).filter(|&i| self.bears_out(&w, &s, i, f)) else { return self.stop(went, MAY_NOT_BE.into(), None, out) };
                if let Some(end) = self.one_more(went, out)? { return Ok(end); }
                self.ask_what_it_left(&w, &s, made, f, &words)?;
                self.say_its_line(&w, &s, f, Some(made), went, out)?;
                let at = self.place(&w, w.k(made))?;
                line(out, format_args!("retrace:   {} was computed{from}{}", f.shown, at.at()))?;
                self.under(&w, &at, out)?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(vec![])), how]).collect(), &w, &at, lines);
                return Ok(Turn::End);
            }
        }
        // What a list says that an operand is a part of has to have been one number too: {2025, 4, 11} was read as one word, and is none.
        for given in match &made { Made::From(given) => std::slice::from_ref(given), Made::Several(givens) => &givens[..], _ => &[] } {
            let (Source::Memory(input), Some(word)) = (given.source, s.word(given)) else { continue };
            if s.number(&input).is_none() && !self.ask_beside(s.nth("operand"), false, |e| e.is_one_word(&w, &input, word))? { s.several.push(given.source); }
        }
        // Beside memory they are not listed. One that was loaded is not in sight at the line, as the number of an instruction is.
        let unlisted = !f.is_text() && !s.inputs.is_empty() && (s.hidden || !s.loaded.is_empty() && !s.is_of_the_codes_text());
        match made {
            // What a saturating sum left where its number has no room is nothing that the code has.
            Made::Constant { at: Some(i) } if self.optimised(w.steps[i].pc) == Some(false) && slice::saturated(&w.steps, i) == Some(f.size()) => {
                if let Some(end) = self.one_more(went, out)? { return Ok(end); }
                let at = self.place(&w, w.k(i))?;
                line(out, format_args!("retrace:   {} was computed{}", f.shown, at.at()))?;
                self.under(&w, &at, out)?;
                let lines = self.lines(&w, &s, &[i], &at);
                self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(vec![])), ("unlisted", J::Bool(true))]).collect(), &w, &at, lines);
                Ok(Turn::End)
            }
            Made::Constant { at } => {
                // With no constant that it is, it is what the last step that computed made of them; or a zero above what a step copied or loaded, or the zero
                // register's, where it was stored. Of a member whose 0 is the upper half of the number beside it (`mov w8, #4`, all 8 bytes of which a struct is), the step that made that number.
                let k = at.or_else(|| computing.first().or(s.trace.cleared.first()).or(s.trace.trail.last()).copied()).map_or(end.min(w.k(w.steps.len() - 1)), |i| w.k(i));
                let word = s.words.iter().find(|(source, _)| matches!(source, Source::Constant { at: of, .. } if Some(*of) == at)).map(|(_, word)| word);
                if let Some(word) = word { went.taken = self.taken_out(&w, &s, word, (true, f.is_of_one(word)), f, went.named.as_ref())?; }
                self.say_its_line(&w, &s, f, None, went, out)?;
                if word.is_some() { went.say_taken(out)?; }
                // Of a literal of a SIMD&FP register nothing says how the code has it, and a part that was followed is of the bytes that it was a part of.
                let literal = at.filter(|&i| slice::literal(&w.steps, &s.trace) == Some(i) && word.is_none());
                // Nor is it of fewer bytes, which were loaded with their sign: what the code has is then the number with that sign, of which these are some bits.
                let widened = at.filter(|&i| word.is_none() && s.constants.iter().any(|c| c.at == i && c.value != f.word()));
                let part = literal.or(widened).and(f.cut.as_ref()).and_then(|(there, bits)| f.word_of(there, *bits, false));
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
                    went.taken = self.taken_out(&w, &s, &word, (false, true), f, went.named.as_ref())?;
                    // A step put other numbers beside it, and nothing took the part out of it alone.
                    if went.taken.is_empty() {
                        // Of a number that was said with its cut already, the function that parsed it took nothing out.
                        let was_said = went.named.as_ref().is_some_and(|(part, of, first)| (part, *first) == (&f.shown, word.bits.first) && same_bits(of, &word.value));
                        // No step shows where that was, and the function that parsed the number had all of it.
                        let at = Place::unknown(w.k(s.trace.passed.last().map_or(input.at, |t| t.at)));
                        if !(was_said && went.known) { went.taken = vec![self.part_at(w.n, w.thread, &at, f, &word, true)]; }
                    }
                }
                self.say_its_line(&w, &s, f, None, went, out)?;
                if number.part().is_some() { went.say_taken(out)?; }
                let (end, size) = (w.k(input.at) + 1, number.word.len() as u64);
                let Some(reg) = slice::destination(w.steps[input.at].word) else { return Ok(Turn::End) };
                *f = Followed { expected: f.expected.filter(|_| number.part().is_none()), ..Followed::number(number.word.clone(), Some(number.num.neg), false) };
                let of = self.settle(&mut w, end, Live { reg: Reg::X(reg), lo: 0, hi: size }, f)?;
                if of.itself.is_some() { return self.tell(w, end, of, f, went, out); }
                if slice::gone_back() { return self.stop(went, MAY_NOT_BE.into(), None, out); }
                // The step has the number, and nothing more is known of how.
                let at = self.place(&w, end - 1)?;
                self.say_of_the_text(&w, &at, (&number.text, number.input.addr), number.lost_its_minus().then_some(f.shown.as_str()), vec![], went, out)?;
                Ok(self.on_to_the_text(&w, &number, f, went))
            }
            Made::Same(input) if s.is_the_codes(&input) => {
                self.say_its_line(&w, &s, f, None, went, out)?;
                self.say(&w, w.k(input.at), "table", s.bases.get(&input.at), None, false, f, went, out)
            }
            Made::Same(input) => {
                if went.quiet >= CHASE_HOPS { return self.stop(went, format!("it was copied more than {CHASE_HOPS} times"), None, out); }
                went.quiet += 1;
                let there = s.inputs.iter().position(|(i, _)| *i == input).map(|i| s.there[i].clone()).unwrap_or_default();
                // Clearing the sign of a float that has none leaves the float as it was, and it is one still.
                let input = if f.what == What::Float && f.cut.is_none() && there == f.bytes { Input { cut: None, float: true, ..input } } else { input };
                if let Some((_, word)) = s.words.iter().find(|(source, _)| *source == Source::Memory(input)) {
                    // Whole bytes are followed in memory by themselves, and are said to be a part once what comes next names the word.
                    let one = self.is_one_read(&w, &input)?;
                    // Where a sum in a short type left it, it is the number that this type has.
                    let short = if one { None } else { self.short_there(&w, &input)?.and_then(|of| word.in_a_type(of)) };
                    let (word, one) = short.as_ref().map_or((word, one), |short| (short, true));
                    went.taken = self.taken_out(&w, &s, word, (false, one), f, went.named.as_ref())?;
                    for taken in &mut went.taken { taken.cut = taken.lined && self.takes_bits_out(&w, taken.ask.1.1); }
                    self.say_its_line(&w, &s, f, None, went, out)?;
                    if input.cut.is_some() {
                        let of = Given { source: Source::Memory(input), shown: word.value.clone(), bytes: Vec::new(), expected: false };
                        if check::asked_for() && !went.taken.is_empty() { self.keep_operands(&w, &s, &[of], f); }
                        went.say_taken(out)?;
                    }
                } else {
                    self.say_its_line(&w, &s, f, None, went, out)?;
                }
                if !f.is_text() {
                    let float = f.what == What::Float && input.cut.is_none();
                    // A value that isn't below 0 has zeros above the bytes that were read, and says nothing of a sign that those have: 255 of an `i64`.
                    let (own, all) = (input.width(), f.width());
                    let signed = f.signed.filter(|&signed| !(signed && input.cut.is_none() && all > own && f.word().checked_shr(own - 1) == Some(1)));
                    let there = Followed::input(&Input { float, ..input }, there, signed);
                    // The same bits, and a number that is below 0 is so by the last of them: of 12 bits that are -300 in two bytes, 65236 is no reading.
                    // But 200 is one of the 8 bits of a byte. One that is said both ways stays so.
                    let shown = if there.cut.is_some() && f.is_below() { if there.width() < f.width() { f.as_below().to_string() } else { f.shown.clone() } } else if f.is_both() && there.bytes == f.bytes { f.shown.clone() } else { there.shown.clone() };
                    *f = Followed { expected: f.expected, shown, most: f.most.filter(|_| input.cut.is_none()), guessed: f.guessed, of_text: f.of_text && there.cut.is_none(), typed: f.typed, ..there };
                    f.ty = f.type_of(f.bytes.len());
                }
                // Of a character held in more bytes than it has, the first is the byte that is followed.
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: input.addr, size: if f.is_text() { f.size() } else { input.size } })
            }
            Made::Parsed { text, addr } => {
                let loaded = s.memory_inputs().into_iter().find(|(i, _)| i.addr <= addr && addr < i.addr + i.size).map(|(input, _)| input.at);
                let (text, addr) = match loaded { Some(load) => { self.reseek(w.n, w.k(load))?; self.with_its_sign(&w, load, text, addr)? } None => (text, addr) };
                self.say_its_line(&w, &s, f, None, went, out)?;
                let spells = s.itself.is_none().then(|| made::digits_at(text.as_bytes(), text.bytes().position(|b| b.is_ascii_digit()).unwrap_or(0)).map(|(_, n)| n).map(|n| f.what == What::Float || n.holds_bits(f.word(), f.width()) || Num { neg: false, ..n }.holds_bits(f.word(), f.width()))).flatten();
                let at = self.made_at(&w, &s, &computing)?;
                if !check::stands(spells, || format!("{} was parsed from {text:?}", f.shown)) { return self.stop(went, MAY_NOT_BE.into(), None, out); }
                let lines = self.lines(&w, &s, &computing, &at);
                // Only without its minus is the text's number the value: it was computed from it. A float has that in its sign bit.
                let digits = text.chars().filter(char::is_ascii_digit).collect::<String>().parse::<u64>().ok();
                let lost = text.starts_with('-') && if f.what == What::Float { f.word() >> (f.width() - 1) & 1 == 0 } else { digits.is_some_and(|n| n != 0 && f.word() & low(f.width()) == n) };
                self.say_of_the_text(&w, &at, (&text, addr), lost.then_some(f.shown.as_str()), lines, went, out)?;
                let Some((i, num, place)) = made::digit_to_follow(text.as_bytes(), usize::from(lost) + made::byte_to_follow(&text[usize::from(lost)..], f.expected.as_ref())) else { return Ok(Turn::End) };
                // Of a number with something between its digits nothing says how it was written.
                let digit = Some((num, place)).filter(|_| numbers::is_plain(&text));
                let byte = addr + i as u64;
                // Text that the code has was written by nothing.
                let Some((input, _)) = s.memory_inputs().into_iter().find(|(i, _)| i.addr <= byte && byte < i.addr + i.size) else { return Ok(Turn::End) };
                *f = Followed { expected: f.expected, ..Followed::byte(text.as_bytes()[i], digit) };
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: byte, size: 1 })
            }
            Made::From(mut given) => {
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
                let made = if given.expected { changed } else { s.maker.map_or(maker.map_or(changed, |by| by.max(changed)), |(i, _)| i) };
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
                if !given.expected { self.ask_what_it_left(&w, &s, made, f, &s.word(&given).map(|word| word.all).into_iter().collect::<Vec<_>>())?; }
                self.say_its_line(&w, &s, f, Some(made), went, out)?;
                let at = self.place_of_claim(&w, made)?;
                let shown_as = given.shown.clone();
                self.name_the_longer(&w, &mut s, std::slice::from_mut(&mut given), f)?;
                let mut near = false;
                let (said, input) = self.input(&w, &s, &given, made, &mut near)?;
                let entry = matches!(given.source, Source::Memory(i) if s.entry(&i).is_some());
                // A byte that can be a character, and what optimised code loaded, are said to be memory's, with their place.
                let placed = said.starts_with("the ");
                let notes = format!("{}{}", if entry { said[given.shown.len()..].to_string() } else { s.notes(&given) }, if unlisted { AND_CONSTANTS } else { "" });
                let shown = if placed { said.strip_suffix(s.notes(&given).as_str()).unwrap_or(&said) } else { &given.shown };
                let in_4 = in_4_bytes(&w.steps, &s, made, f.width());
                line(out, format_args!("retrace:   {} was computed{in_4} from {shown}{notes}{}{}", f.shown, if notes.is_empty() { "" } else { "," }, at.at()))?;
                self.keep_operands(&w, &s, std::slice::from_ref(&given), f);
                self.under(&w, &at, out)?;
                say_near(out, near, &self.near)?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(vec![input]))]).chain(unlisted.then_some(UNLISTED)).collect(), &w, &at, lines);
                went.known = false;
                went.named = s.words.iter().find(|(source, _)| *source == given.source).map(|(_, word)| (shown_as, word.value.clone(), word.bits.first));
                let Source::Memory(input) = given.source else { return Ok(Turn::End) };
                // The input was right and the value is wrong: this is where it went wrong, and what made the input is not the answer.
                if given.expected { return Ok(Turn::End); }
                if entry && s.is_the_codes(&input) { return Ok(s.to_the_index(self, &w, f, went)); }
                if let Some(number) = parsed { return Ok(self.on_to_the_text(&w, &number, f, went)); }
                let there = s.inputs.iter().position(|(i, _)| *i == input).map(|i| s.there[i].clone()).unwrap_or_default();
                *f = if f.is_text() && given.bytes.len() == 1 && input.cut.is_none() { Followed::byte(given.bytes[0], None) }
                     else {
                         let (told, by_type) = s.sign_told(&slice::Signs::of(&w.steps, &s.trace), &w.steps, &input, f);
                         let next = Followed { of_text: f.of_text && !input.float && input.cut.is_none(), ..Followed::input(&input, there, told) };
                         // Some bits of a word that are below 0 by the instruction that took them out are followed as that.
                         if by_type { next.untold() } else if input.cut.is_some() && given.shown.starts_with('-') { next.shown_as(&given.shown) } else { next }
                     };
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: input.addr, size: input.size })
            }
            Made::Several(mut givens) => {
                let Some(made) = self.last_made(&w, &s, f, made_by(&w.steps, &s.trace, &computing)).filter(|&i| self.bears_out(&w, &s, i, f)) else { return self.stop(went, MAY_NOT_BE.into(), None, out) };
                if !self.shows_all(&w, &s, &givens, f) { return self.stop(went, MAY_NOT_BE.into(), None, out); }
                if let Some(end) = self.one_more(went, out)? { return Ok(end); }
                self.ask_what_it_left(&w, &s, made, f, &givens.iter().filter_map(|given| s.word(given)).map(|word| word.all).collect::<Vec<_>>())?;
                self.say_its_line(&w, &s, f, Some(made), went, out)?;
                let at = self.place_of_claim(&w, made)?;
                let in_4 = in_4_bytes(&w.steps, &s, made, f.width());
                line(out, format_args!("retrace:   {} was computed{in_4} from {} values{}{}:", f.shown, givens.len(), if unlisted { &AND_CONSTANTS[1..] } else { "" }, at.at()))?;
                self.keep_operands(&w, &s, &givens, f);
                self.name_the_longer(&w, &mut s, &mut givens, f)?;
                let mut near = false;
                let mut inputs = Vec::new();
                for (i, given) in givens.iter().enumerate() {
                    if i == INPUTS_SHOWN { line(out, format_args!("retrace:     and {} more", givens.len() - INPUTS_SHOWN))?; }
                    let mut line_near = false;
                    let (said, input) = self.input(&w, &s, given, made, &mut line_near)?;
                    if i < INPUTS_SHOWN { line(out, format_args!("retrace:     {said}"))?; near |= line_near; }
                    inputs.push(input);
                }
                self.under(&w, &at, out)?;
                say_near(out, near, &self.near)?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "computed", value_of(&f.shown).into_iter().chain([("inputs", J::Arr(inputs))]).chain(unlisted.then_some(UNLISTED)).collect(), &w, &at, lines);
                Ok(s.to_the_index(self, &w, f, went))
            }
            Made::Unfollowed(why) => {
                let (at, said) = match why {
                    Why::Window => {
                        let why = w.short.take().unwrap_or_else(|| "the value came from before the last system call".into());
                        // The step that calculated with it can be after the call, and its line is known then.
                        let why = if self.say_the_line_after_the_call(&w, end, &s.trace, f, went, out)? { why.replacen("the value came", "what it was computed from came", 1) } else { why };
                        return self.stop(went, why, None, out);
                    }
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
        // Of two numbers that the code has as one constant, or as one entry of a table, only the part is known, and not which number it is of.
        let proven = word.is_none_or(|word| f.is_of_one(word));
        let sized = word.map(|word| f.no_wider(word));
        let of = sized.as_ref().map(|w| if proven { w.said() } else { w.said_of_longer() });
        // One that isn't named may be a number of its own.
        let is = if proven { "is" } else { "may be" };
        let (said, within) = match (kind, home.of.is_some()) {
            ("table", known) => (format!("{}was read from a table", of.map_or(String::new(), |of| format!("{is} {of}, and "))), if known { "in the code of" } else { "in" }),
            (_, known) => (format!("{is} {}{}{}", of.map_or(String::new(), |of| format!("{of}, ")), in_code(block), if known { "" } else { "," }), if known { "in the code of" } else { "read in" }),
        };
        // A part of a word has no sign.
        let shown = if word.is_some() { f.shown.split(" (").next().unwrap_or(&f.shown) } else { &f.shown };
        line(out, format_args!("retrace:   {shown} {said}{}", home.place().within(within)))?;
        say_near(out, home.place().is_near(), &self.near)?;
        // Not `under`, which would say what `near` means of a line that the sentence may not have: what it names is `home.place()`.
        if let Some(under) = under_line(&home.read, w.thread, w.n) { line(out, format_args!("{under}"))?; }
        let lines = home.place().line.iter().cloned().collect();
        let mut fields = value_of(shown);
        fields.extend(if proven { of_word(sized.as_ref()) } else { of_longer(sized.as_ref()) });
        if block { fields.push(("block", J::Bool(true))); }
        fields.extend(home.fields());
        self.step(went, kind, fields, w, &home.read, lines);
        Ok(Turn::End)
    }

    /// Where step `i` made what a sentence says of it. A cut to 1 or 2 bytes in code known to be unoptimised has a line only where `place_of_cut` proves one, and a sum that extends
    /// such a part of a longer register cut it with no instruction of its own.
    fn place_of_claim(&mut self, w: &Window, i: usize) -> Result<Place, String> {
        if self.optimised(w.steps[i].pc) == Some(false) {
            if extends_longer(&w.steps[i]) { return Ok(Place::unknown(w.k(i))); }
            if keeps_fewer(&w.steps, i).is_some() { return self.place_of_cut(w, i); }
        }
        self.place(w, w.k(i))
    }

    /// Where step `i` took a part out of its register. A caller that only widens or stores what a function returned didn't: the function did, and no step says where.
    /// In code known to be unoptimised a cut to 1 or 2 bytes has a line only with a proof (rulings T5-df to T5-dk): `cut_proof`, and `cast_before` where a function returned the bytes.
    fn place_of_cut(&mut self, w: &Window, i: usize) -> Result<Place, String> { self.place_of_cut_of(w, i, 32) }

    /// The same, where the lower `bits` of that register are known to be the number's. What lies above a number of 4 bytes is nothing of it.
    fn place_of_cut_of(&mut self, w: &Window, i: usize, bits: u32) -> Result<Place, String> {
        let plain = self.optimised(w.steps[i].pc) == Some(false);
        let kept = keeps_fewer(&w.steps, i);
        // A mask that found the number and left it took nothing out (T5-dn 1).
        let step = &w.steps[i];
        if plain && crate::bits::taken(step.word, step.nzcv, &step.x).is_some_and(|run| run.first == 0 && run.len < 32 && step.x[usize::from(run.reg)] & low(if matches!(run.len, 1 | 8 | 16) { 32 } else { bits }) & !low(run.len) == 0)
            && !matches!(decode(step.word), Insn::Store { .. }) {
            return Ok(Place::unknown(w.k(i)));
        }
        if self.only_widens((w.n, w.k0, w.thread), &w.steps, i)? || self.widens_its_own_result(w, i) {
            if let Some(made) = kept.filter(|_| plain).and_then(|(reg, len)| self.cast_before(w, i, reg, len)) { return self.place(w, w.k(made)); }
            return if plain && kept.is_some() { self.cut_by(w, i) } else { Ok(Place::unknown(w.k(i))) };
        }
        // The chase's window starts after the last system call, and the function can have been entered before it.
        let mut whole = None;
        if plain && kept.is_some() && activation(&w.steps, i).1.is_none() {
            let (mut k0, mut steps) = (w.k0, w.steps.clone());
            while activation(&steps, (w.k(i) - k0) as usize).1.is_none() && k0 > 0 && self.grow_window(w.n, w.thread, &mut k0, &mut steps).is_ok() {}
            self.reseek(w.n, w.k0 + w.steps.len() as u64 - 1)?;
            whole = Some(Window { n: w.n, thread: w.thread, k0, steps, short: None, unwritten: HashMap::new() });
        }
        // `j` below is a step of the longer window, where one was made.
        let (i, w) = whole.as_ref().map_or((i, w), |long| (long.at(w.k(i)), long));
        match kept.filter(|_| plain).map(|(reg, len)| self.cut_proof(w, i, reg, len)) {
            None => self.place(w, w.k(i)),
            Some(Proof::No) => self.cut_by(w, i),
            Some(Proof::Step(j)) => self.place(w, w.k(j)),
        }
    }

    /// Where the line is, that cut the register `reg`, which step `i` kept `len` bits of, in code that isn't optimised. Two proofs:
    /// c) The store on the value's way is the cut, through a pointer or into a variable of the function, whole and as wide: its line.
    /// e) The mask is how a function returns its short type: the line that made what it returns. A mask of what had more bits just before, with no earlier short store, is its own line. No other line is proven.
    fn cut_proof(&self, w: &Window, i: usize, reg: u8, len: u32) -> Proof {
        let Some(fun) = self.slots(w.steps[i].pc).filter(|fun| !fun.slots.is_empty()) else { return Proof::No };
        let all = w.steps[i].x[usize::from(reg)] & low(32);
        // Without the function's entry in the window its frame isn't known.
        let (own, Some(entry)) = activation(&w.steps, i) else { return Proof::No };
        let step = &w.steps[i];
        // A short store of the same number into the frame before step `i` cut it there, listed or not: what comes after only hands it on.
        let followed = made_of(&w.steps, i, reg);
        let earlier = own.iter().filter(|&&k| k < i).any(|&k| stores_of(&w.steps[k], len / 8, all)
            .is_some_and(|(from, at)| (w.steps[k].x[31]..entry).contains(&at) && made_of(&w.steps, k, from) == followed));
        if matches!(decode(step.word), Insn::Store { .. }) {
            let Some((_, addr)) = stores_of(step, len / 8, all) else { return Proof::No };
            if earlier { return Proof::No; }
            if !(step.x[31]..entry).contains(&addr) { return Proof::Step(i); }
            let there = fun.one(step.pc, |slot| slot_at(slot, step) == addr).flatten();
            let own_variable = there.is_some_and(|slot| !slot.parameter && slot.call.is_none() && slot.bytes == Some(u64::from(len / 8)));
            return if own_variable { Proof::Step(i) } else { Proof::No };
        }
        let Some(at) = own.iter().position(|&k| k == i) else { return Proof::No };
        // A mask before `ret`, of no more bits than the function returns, is the calling convention's: `extern "C"` in Rust.
        let returns = own[at + 1..].iter().any(|&k| slice::returns(w.steps[k].word)) && own.len() - at <= EPILOGUE
            && matches!(self.returns(w.steps[i].pc), crate::source::Returned::Bits(bits) if bits <= len);
        if returns { return self.made_in(w, &own, entry, all, len).map_or(Proof::No, Proof::Step); }
        // A mask of what had more bits just before cut it here, unless an earlier store had.
        let had_more = at.checked_sub(1).map(|at| &w.steps[own[at]]).is_some_and(|before| slice::links(before.word) || slice::calculates(before.word) && slice::destination(before.word) == Some(reg)
            || matches!(decode(before.word), Insn::Load { ref regs, .. } | Insn::Store { ref regs, .. } if regs.iter().any(|&(r, bytes)| r == Reg::X(reg) && 8 * u32::from(bytes) > len)));
        if had_more && !earlier { Proof::Step(i) } else { Proof::No }
    }

    /// The step that made the number whose lowest `len` bits the register `reg` has just before step `i`, in the function that returned them, where it returns no more bits and its return
    /// register had more: the cast has no instruction of its own.
    fn cast_before(&self, w: &Window, i: usize, reg: u8, len: u32) -> Option<usize> {
        self.cast_in(w, cuts::result_of(&w.steps, i, reg, 32).ok().flatten()?, len)
    }

    /// `cast_before` of the function that returned by step `ret`.
    fn cast_in(&self, w: &Window, ret: usize, len: u32) -> Option<usize> {
        if self.optimised(w.steps[ret].pc) != Some(false) || !matches!(self.returns(w.steps[ret].pc), crate::source::Returned::Bits(bits) if bits <= len) { return None; }
        let all = w.steps[ret].x[0] & low(32);
        if all >> len == 0 || self.slots(w.steps[ret].pc).is_none_or(|fun| fun.slots.is_empty()) { return None; }
        let (own, Some(entry)) = activation(&w.steps, ret) else { return None };
        self.made_in(w, &own, entry, all, len)
    }

    /// The step of the function whose steps are `own` that made `all`, or the call that brought it: `None` where the number was stored whole into a variable or through a pointer on the way,
    /// since then the cast can stand in a later statement.
    fn made_in(&self, w: &Window, own: &[usize], entry: u64, all: u64, len: u32) -> Option<usize> {
        let fun = self.slots(w.steps[own[0]].pc)?;
        // Into a variable or a parameter, or through a pointer. rustc has no entry for every `let`, so a second store of the number in the frame counts too: a checked sum is stored
        // once, right before it is compared.
        let mut spills = 0;
        let kept = own.iter().enumerate().any(|(at, &k)| {
            let step = &w.steps[k];
            let insn = decode(step.word);
            let Insn::Store { ref regs, .. } = insn else { return false };
            let whole = regs.iter().any(|&(r, bytes)| 8 * u32::from(bytes) > len && matches!(r, Reg::X(r) if r != 31 && step.x[usize::from(r)] & low(32) == all));
            let Some(addr) = crate::a64::effective_address(&insn, &step.x).filter(|_| whole) else { return false };
            spills += 1;
            !(step.x[31]..entry).contains(&addr) || fun.slots.iter().any(|slot| (slot_at(slot, step)..slot_at(slot, step).saturating_add(slot.bytes.unwrap_or(16))).contains(&addr))
                || spills > 1 || !own.get(at + 1).is_some_and(|&next| compares(w.steps[next].word))
        });
        if kept { return None; }
        // What the return register was made of, not what has the same value: a load that was only compared can have it too.
        let ret = own.iter().copied().find(|&k| slice::returns(w.steps[k].word))?;
        let way = slice::trace_bits(&w.steps, ret, 0, low(32));
        let had = |k: usize| slice::result(&w.steps, k).is_some_and(|v| v & low(32) == all);
        own.iter().copied().find(|&k| (way.trail.contains(&k) || way.inputs.iter().any(|input| input.at == k)) && had(k)).or_else(|| {
            // The call that brought it: the function had it in its return register when it came back. Only the last call before the `ret` is asked: an earlier one can have had the whole number there.
            own.windows(2).rev().find(|pair| slice::links(w.steps[pair[0]].word)).filter(|pair| w.steps[pair[1]].x[0] & low(32) == all).and_then(|pair| match self.returns(w.steps[pair[1] - 1].pc) {
                // A function that gives back no more bits than are left had cut the number itself, and this one only hands on: its own line, or none.
                crate::source::Returned::Bits(bits) if bits <= len => self.cast_in(w, pair[1] - 1, len),
                // Several numbers, or nothing says what: the function that hands on is not named.
                crate::source::Returned::Unknown => None,
                _ => Some(pair[0]),
            })
        })
    }

    /// The value was handed on out of a `word` that it is a part of, and nothing was computed: where it became another number than the one it was read of. Each is the number that
    /// the first of the instructions of a line had, as a shift and a mask are one expression. The line nearest to the value is one, and the one that took it
    /// out of `word` itself is another. The code has a constant for itself, with no line, so `constant` leaves only the last of those.
    /// `one`: whether the word is one number (`is_one`).
    fn taken_out(&mut self, w: &Window, s: &Settled, word: &Word, (constant, one): (bool, bool), f: &Followed, named: Option<&(String, String, u32)>) -> Result<Vec<Taken>, String> {
        let mut found: Vec<(Place, Word)> = Vec::new();
        // The line and the function of the last of them, whether they may be named or not: the mask of `s->id` has no line that is proven, and is of the shift's all the same. Not the other way round:
        // where the shift has its line and a mask before it has none, as of an argument that was cut by the caller, what the mask had is no number of that line.
        let mut on: Option<(Option<J>, String)> = None;
        // What a text spells has the text's sign, and what is found here has the one of the value's type: 3232235777 can be said both ways then. It is the same number, and said as the text has it. (In more bytes -300 is it by its text.)
        let spelled = s.numbers.iter().filter_map(Number::part).any(|n| (n.all, n.size, n.bits) == (word.all, word.size, word.bits));
        let in_type = if spelled || word.value.starts_with('-') { f.as_word(&word.all.to_le_bytes()[..word.size as usize]) } else { word.value.clone() };
        let spell = |of: Word| if of.value == in_type { Word { value: word.value.clone(), ..of } } else { of };
        // A number that was loaded into a wider register is still the number that was loaded: 253 there is an `i8` of -3.
        let had = |take: &Take| {
            let (mut of, bits, size) = (take.of(&w.steps)?, Bits::of(take.bits), word.size as usize);
            let loaded = size < of.len() && (bits.first as usize) < 8 * size && of[size..].iter().all(|&b| b == 0);
            let is_word = size < of.len() && f.as_word(&of[..size]) == in_type;
            if loaded && is_word { of.truncate(size); }
            // A constant of one byte lies below others in its register, until a step leaves some of its bits out.
            else if constant && is_word && bits == word.bits {
                if slice::result(&w.steps, take.at).is_some_and(|after| after.to_le_bytes()[..size] == of[..size]) { return None; }
                of.truncate(size);
            }
            Some(of)
        };
        // `lsl x19, x9, #32` puts a number beside its tag and leaves all of it: the line has cut nothing.
        let moved = |i: usize, of: &Word| check::left_all(&w.steps, i, check::Number::new(of.all, 8 * of.size as u32));
        for take in &s.trace.passed {
            // An instruction that only moved the bits is one of the line's where a later one took them out: a number is shifted up and down again.
            let took = s.trace.taken.iter().any(|t| (t.at, t.reg) == (take.at, take.reg));
            if !took && found.is_empty() { continue; }
            // The shift after a `rev` puts a shorter number back in its place: what the register had between the two is none (T5-dp 2).
            if cuts::ends_a_turn(&w.steps, take.at) { continue; }
            // Bits that are not the value's were changed after they were taken out.
            let bits = Bits::of(take.bits);
            let is_value = |of: &Vec<u8>| made::le(of).is_some_and(|of| (bits.from(of) ^ f.word()) & low(bits.width) == 0);
            // A shift to the right of 2 bytes that were loaded has none of the zeros above them.
            let there = |of: &[u8]| Bits { width: bits.width.min((8 * of.len() as u32).saturating_sub(bits.first)), ..bits };
            let Some(of) = had(take).filter(is_value).and_then(|of| f.word_of(&of, there(&of), false)).map(&spell) else { continue };
            // The word itself was asked about when it was read.
            if !constant && of.value != word.value && !self.is_one((w.n, w.k0, &w.steps), (take.at, take.reg), (take.bits, low(8 * of.size as u32)), false)? { continue; }
            let own = self.place(w, w.k(take.at))?;
            let at = if self.only_unpacked(w, take.at, f)? { Place::unknown(w.k(take.at)) } else { self.place_of_cut(w, take.at)? };
            let own = Some((own.line, own.function));
            match found.last_mut() {
                Some(last) if last.0.line == at.line && last.0.function == at.function || last.0.line.is_none() && on == own => { on = own; *last = (at, of); }
                _ if took => { on = own; found.push((at, of)); }
                _ => {}
            }
        }
        let is_word = |of: &Word| of.value == word.value;
        let last = found.iter().rposition(|(_, of)| is_word(of)).filter(|&i| i > 0 || constant);
        let mut said: Vec<(Place, Word)> = found.into_iter().enumerate().filter(|(i, _)| *i == 0 && !constant || Some(*i) == last).map(|(_, x)| x).collect();
        // It became another where its other bits were changed, or it lost them where a part of it was stored or loaded. The same bits of the same number are no news.
        let same = f.cut.as_ref().is_some_and(|(of, bits)| *bits == word.bits && [&word.value, &in_type].contains(&&f.as_word(of)))
            || named.is_some_and(|(part, of, first)| (part, *first) == (&f.shown, word.bits.first) && same_bits(of, &word.value));
        if said.is_empty() && !constant && !same {
            let changed = |t: &&Take| had(t).and_then(|of| f.word_of(&of, Bits::of(t.bits), false)).map(&spell).is_some_and(|of| is_word(&of));
            // The upper half comes to the lower one's place in one step, which is the line of `(n >> 32) as u32`.
            // Of an `i32` that was made longer it is the sign.
            let upper = (word.size, word.bits.first) == (8, 32) || word.size == 4 && word.bits == Bits { first: 31, width: 1 };
            let halved = made_by(&w.steps, &s.trace, &[]).filter(|&i| cuts::swaps_halves(w.steps[i].word) && f.width() == 32 && upper);
            let cast = self.cast_from_8(w, s, word, f)?;
            let at = match s.trace.passed.iter().rfind(changed) {
                None if halved.is_some() => self.place(w, w.k(halved.unwrap_or_default()))?,
                None if cast.is_some() => self.place_of_cut(w, cast.unwrap_or_default())?,
                // What changed the others where they are is a statement about them, and not about the value.
                Some(t) if s.trace.stays.contains(&t.at) => return Ok(Vec::new()),
                // `n << 16 >> 24` moved it and cut it on one line.
                Some(t) if moved(t.at, word) && !self.is_cut_later_on_its_line(w, t.at, f)? || self.only_unpacked(w, t.at, f)? => Place::unknown(w.k(t.at)),
                Some(t) => self.place_of_cut(w, t.at)?,
                // The whole word was stored, and what came after that took it out.
                None if made_by(&w.steps, &s.trace, &[]).is_none() && stores_all(&w.steps[s.trace.from.min(w.steps.len() - 1)], word.size) => Place::unknown(w.k(s.trace.from.min(w.steps.len() - 1))),
                // A load of fewer bytes took it out, and a line that then calculated with the number left the part as it was.
                None if made_by(&w.steps, &s.trace, &[]).is_some() => Place { line: None, ..self.made_at(w, s, &[])? },
                None => self.made_at(w, s, &[])?,
            };
            said.push((at, word.clone()));
        }
        let mut parts = Vec::new();
        for (mut at, of) in said {
            let proven = one || !is_word(&of);
            let (all, own) = (check::Number::new(of.all, 8 * of.size as u32), check::Number::new(f.word(), f.width().min(of.bits.width)));
            let mut had = check::had_whole(&w.steps, w.at(at.k), all, own, of.bits.first);
            // One that only handed it on after a load of fewer bytes had taken it out: that load did.
            if had == Some(false) && at.line.is_some() {
                let load = s.inputs.iter().map(|(i, _)| i.at).find(|&i| i < w.at(at.k) && check::had_whole(&w.steps, i, all, own, of.bits.first) == Some(true));
                if let Some(load) = load {
                    let by = self.place(w, w.k(load))?;
                    if !by.is_beside(&at) { at = by; }
                    had = Some(true);
                }
            }
            let stands = check::both(Some(check::part_of(own, all, of.bits.first)), had.filter(|_| at.line.is_some()));
            if check::stands(stands, || format!("{} is {}{}: {}", f.shown, of.said(), at.at(), check::at(&w.steps, w.at(at.k)))) { parts.push(self.part_at(w.n, w.thread, &at, f, &of, proven)); }
        }
        Ok(parts)
    }

    /// The mask of 4 bytes that took `f` out of the 8 of `word`, of which `f` is the lowest bits: `(h & 0x7ff) as u32`. In the 4 bytes that it read `f` can have been by itself.
    fn cast_from_8(&mut self, w: &Window, s: &Settled, word: &Word, f: &Followed) -> Result<Option<usize>, String> {
        if (word.size, word.bits.first) != (8, 0) || word.all >> 32 == 0 { return Ok(None); }
        let n = check::Number::new(f.word(), f.width().min(word.bits.width));
        for &i in s.trace.trail.iter().chain(&s.trace.kept) {
            let step = &w.steps[i];
            let run = crate::bits::taken(step.word, step.nzcv, &step.x).filter(|run| run.first == 0 && run.len < 32 && slice::width_of(step.word) == 4);
            if run.is_some_and(|run| step.x[usize::from(run.reg)] == word.all) && check::had_alone(&w.steps, i, n) && !self.had_alone(w, i, n)? { return Ok(Some(i)); }
        }
        Ok(None)
    }

    /// Whether step `i` made the value `f` that `s` is of.
    fn bears_out(&self, w: &Window, s: &Settled, i: usize, f: &Followed) -> bool {
        // 61 in the 8 bits of its type: the register has 4669. A shift after it, on the same line, took them from higher up: 7707 of `(uint16_t)((n + 4095) / 4096)`.
        let higher = || check::made_member(&w.steps, i, f.as_bits(), s.trace.parts.get(&i).copied());
        let did = match s.maker { Some((by, bits)) if by == i => slice::result(&w.steps, i).map(|left| f.is_the_lowest(left, bits) || higher()), _ => s.made(&w.steps, i, f) };
        let made = check::both(did, check::shows(&f.shown, f.as_bits()));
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
        // Then nobody looked to the end, whatever the search said.
        let why = if slice::gone_back() { super::TOO_MANY.into() } else { why };
        line(out, format_args!("retrace:   could not follow it further: {why}"))?;
        say_near(out, at.is_some_and(|(_, at)| at.is_near() && why.contains(&at.at())), &self.near)?;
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
        if let Some(under) = under_line(at, w.thread, w.n) { line(out, format_args!("{under}"))?; }
        say_near(out, at.is_near(), &self.near)
    }

    /// An input as the text lists it, with its notes, and as the JSON does.
    /// `made`: the step that calculated with it. `near`: set where the text names a line of optimised code.
    fn input(&mut self, w: &Window, s: &Settled, given: &Given, made: usize, near: &mut bool) -> Result<(String, J), String> {
        let held = matches!(given.source, Source::Memory(i) if !given.expected && s.is_held(given) && s.number(&i).is_none() && s.entry(&i).is_none() && self.optimised(w.steps[made].pc) != Some(false));
        let mut v = value_of(&given.shown);
        v.push(("expected", J::Bool(given.expected)));
        v.extend(if s.is_of_several(given) { of_longer(s.word(given)) } else { of_word(s.word(given)) });
        if s.unsure.contains(&given.source) { v.push(("may_be_part", J::Bool(true))); }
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
                    let mut several = Vec::new();
                    for (i, _) in of { if let (None, Some(word)) = (s.number(i), part(i)) { if !self.ask_beside(s.nth("index"), false, |e| e.is_one_word(w, i, &word))? { several.push(*i); } } }
                    let of: Vec<(String, &Input)> = of.iter().map(|(i, there)| (shown(i, there), i)).collect();
                    let index = |(shown, i): &(String, &Input)| {
                        let word = part(i).map_or(String::new(), |word| format!(", {}", if several.contains(i) { word.said_of_longer() } else { word.said() }));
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
                    v.push(("chosen_by", J::Arr(of.iter().map(|(shown, i)| J::Obj([("address", hex(i.addr)), ("size", J::UInt(i.size))].into_iter().chain(value_of(shown)).chain(of_a_word(part(i).as_ref(), !several.contains(i))).chain(s.number(i).map(|number| ("text", J::Str(number.text.clone())))).collect())).collect())));
                    if entry.untold { v.push(("chosen_by_memory", J::Bool(true))); }
                    if let Some(Array::Constant { of } | Array::Value { of }) = array {
                        v.push(("function", of.as_ref().map_or(J::Null, |of| J::Str(of.clone()))));
                        let of = of.as_ref().map_or(String::new(), |of| format!(" in {of}"));
                        return Ok((format!("{}{}, an entry of an array{of}{said}", given.shown, s.notes(given)), J::Obj(v)));
                    }
                    v.extend(home.fields());
                    *near |= home.place().is_near();
                    // What the entry is a part of comes first, as it is said of the entry and not of its index.
                    return Ok((format!("{}{}, an entry of a table{}{said}", given.shown, s.notes(given), home.place().within(if home.of.is_some() { "in the code of" } else { "read in" })), J::Obj(v)));
                }
                if s.number(&i).is_some() { return Ok((format!("{}{}", given.shown, s.notes(given)), J::Obj(v))); }
                // Optimised code loads two numbers side by side as one too, and calculates with both: `p[1] / 3` divides all of a `[u16; 2]`. So only what the memory held is said.
                if held {
                    v.push(("as_one_number", J::Bool(true)));
                    let (first, other) = made::values(&given.shown);
                    let other = other.map_or(String::new(), |(_, other)| format!(" or {other}"));
                    return Ok((format!("the {} ({first}{other} as one number){}", at_place(i.size, i.addr).replace("1 byte ", "byte "), s.notes(given)), J::Obj(v)));
                }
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
                *near |= home.place().is_near();
                Ok((format!("{}, {}{}{}", given.shown, in_code(block), home.place().within(if home.of.is_some() { "in the code of" } else { "read in" }), s.notes(given)), J::Obj(v)))
            }
        }
    }

    /// The step that made the value `f`, where `by` was the last that computed: that, or a mask or a cast after it which left another number than it was given. In optimised code a
    /// step that takes a member out of a register can look like that, and is it only where what `by` made is not the value: 11, of which `& 7` left 3. It is none
    /// that found the number by itself in its register, as `sxtw` does where it only widens it. A mask that left the number as it was did not make it (`slice::made_before`), from
    /// however many values it was computed.
    fn last_made(&self, w: &Window, s: &Settled, f: &Followed, by: Option<usize>) -> Option<usize> {
        // What took the rest of its register away after a sum in a short type only ended that type.
        if let Some((i, _)) = s.maker { return Some(i); }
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
        let below = f.is_below();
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
        let frames: Vec<J> = pcs.iter().zip(self.told(w.n, &pcs).0).map(|(&pc, told)| {
            let (file, l) = told.loc.map_or((J::Null, J::Null), |(file, l)| (J::Str(file), J::UInt(u64::from(l))));
            let mut v = vec![("pc", hex(pc)), ("function", told.name.function.map_or(J::Null, J::Str)), ("offset", told.name.offset.map_or(J::Null, J::UInt)),
                             ("library", told.name.library.map_or(J::Null, J::Str)), ("file", file), ("line", l)];
            if let Some(of) = told.inlined_into { v.push(("inlined_into", J::Str(of))); }
            J::Obj(v)
        }).collect();
        let own = self.are_programs(&frames);
        pcs.iter().zip(frames.iter().zip(own)).filter(|(_, (f, own))| *own && crate::explain::frame_loc(f).is_some()).map(|(&pc, (f, _))| (pc, self.line_at(pc, f))).collect()
    }

    /// Whether the instruction at `pc` is in the program's own code: `Place::own` of a step there, which is the same for each of them and needs no look at the program as it was then.
    pub(super) fn is_programs(&self, n: usize, pc: u64) -> bool {
        let name = self.pc_name(n, pc);
        let frame = J::Obj(vec![("pc", hex(pc)), ("function", name.function.map_or(J::Null, J::Str)), ("offset", name.offset.map_or(J::Null, J::UInt)), ("library", name.library.map_or(J::Null, J::Str))]);
        self.are_programs(&[frame])[0]
    }

    /// `programs` for each frame. The file a function is in is that of its first instruction, which its symbol names.
    fn are_programs(&self, frames: &[J]) -> Vec<bool> {
        let starts: Vec<u64> = frames.iter().map(|f| address_of(f, "pc").unwrap_or(0).saturating_sub(crate::explain::get_u64(f, "offset").unwrap_or(0))).collect();
        let (files, _) = self.source_lines(&starts);
        // A function that was put into another one is named only where it is the program's.
        frames.iter().zip(files).map(|(f, file)| get_of(f, "inlined_into").is_some() || programs(f, file.as_ref().map(|(file, _)| file.as_str()))).collect()
    }

    /// Whether the line that the debug info gives for the instruction of step `i` is one to go by. It has none of its own for one that makes a constant. A compare or a select
    /// has one even where it takes the zero register (`old && member` is `csel w0, w8, wzr, ne`): it is that of the statement which compares.
    pub(super) fn has_line(&self, steps: &[Step], i: usize) -> bool { slice::is_comparison(steps[i].word) || !slice::makes_constant(steps, i) || self.constant_has_line(steps, i) }

    /// A constant has its line in code that is known not to be optimised, and nowhere else (Task 5m): where the instruction that made it and every one that reads its register have one line, which is
    /// neither the one that the function is declared on nor that of one of its `ret`s. A function on one line has all of them there. One `mov` can serve two statements, so the first reader is not enough.
    /// One that is loaded from the code's data has none: the line of its address can be the statement's before.
    fn constant_has_line(&self, steps: &[Step], i: usize) -> bool {
        let Some(step) = steps.get(i) else { return false };
        if !slice::holds_constant(steps, i) || self.optimised(step.pc) != Some(false) { return false; }
        let Some(read) = readers(steps, i) else { return false };
        let Some(begins) = self.begins_on(step.pc) else { return false };
        // Every `ret` that the function has, whether the run came to it or not: a test that panics never does to its own.
        let backs = self.returns_of(step.pc);
        if backs.is_empty() { return false; }
        let lines = self.source_lines(&[&[step.pc], &read[..], &backs[..]].concat()).0;
        let Some(lines) = lines.iter().map(Option::as_ref).collect::<Option<Vec<_>>>() else { return false };
        let (made, rest) = (lines[0], &lines[1..]);
        let (read, backs) = rest.split_at(read.len().min(rest.len()));
        read.iter().all(|&of| of == made) && (backs.iter().all(|back| back.1 == begins) || made.1 != begins && !backs.contains(&made))
    }

    /// Whether the line of the instruction at `pc` can be another statement's: its code is optimised, or nothing says that it isn't.
    pub(super) fn is_near(&self, pc: u64) -> bool { self.optimised(pc) != Some(false) }

    /// `line_of` the frame of the instruction at `pc`, which is the frame's own or its call, and says where that is one of optimised code.
    fn line_at(&self, pc: u64, frame: &J) -> J { if self.is_near(pc) { with_near(line_of(frame)) } else { line_of(frame) } }

    /// Where the step at `k` is. Leaves the cursor there.
    fn place(&mut self, w: &Window, k: u64) -> Result<Place, String> {
        let lined = self.has_line(&w.steps, w.at(k));
        self.place_with(w, k, lined)
    }

    /// Where the step at `k` is, which made a constant or read what is in the code: whatever line the debug info gives for it is not one to go by.
    fn place_in_code(&mut self, w: &Window, k: u64) -> Result<Place, String> {
        let lined = self.constant_has_line(&w.steps, w.at(k));
        self.place_with(w, k, lined)
    }

    /// `lined`: the instruction's own line is one to go by.
    fn place_with(&mut self, w: &Window, k: u64, lined: bool) -> Result<Place, String> {
        use crate::explain::{frame_loc, get_str};
        self.cmd_goto(w.n, k, &mut std::io::sink())?;
        let bt = self.cmd_bt(Some(w.thread), &mut std::io::sink())?;
        let mut frames = match bt.into_iter().find(|(k, _)| *k == "frames") { Some((_, J::Arr(f))) => f, _ => Vec::new() };
        // A constant is the code of the function whose symbol holds it: the innermost function that was put into it is the wrong one often.
        let symbol = frames.first().and_then(|f| get_str(f, "function").map(str::to_string));
        let symbol = frames.first().and_then(|f| get_str(f, "inlined_into").map(str::to_string)).or(symbol);
        if let Some(top) = frames.first_mut().filter(|f| !lined && get_of(f, "inlined_into").is_some()) {
            let pc = w.steps[w.at(k)].pc;
            let name = self.pc_name(w.n, pc);
            *top = J::Obj(vec![("pc", hex(pc)), ("function", name.function.map_or(J::Null, J::Str)), ("offset", name.offset.map_or(J::Null, J::UInt))]);
        }
        let name = |f: Option<&J>| f.and_then(|f| get_str(f, "function")).unwrap_or("an unknown function").to_string();
        let nearest = self.are_programs(&frames).iter().position(|&own| own);
        let frame = nearest.map(|i| &frames[i]);
        // A call can have been inlined with the function it is in, and the line is that of the call of that then.
        let ran = |f: &J| if nearest == Some(0) { w.steps[w.at(k)].pc } else { address_of(f, "pc").unwrap_or(0).saturating_sub(4) };
        Ok(Place {
            k,
            line: frame.filter(|f| (lined || nearest != Some(0)) && frame_loc(f).is_some()).map(|f| self.line_at(ran(f), f)),
            function: name(frames.first()),
            own: nearest == Some(0),
            nearest: name(frame.or(frames.first())),
            symbol: symbol.unwrap_or_default(),
            by: None,
        })
    }

    /// The place of a cut at step `i` whose line isn't proven: the number was cut when that instruction ran, there or before, and its line is said as that. Not where the line of the instruction is
    /// not one of the statement that it is part of: a store into a parameter or into a variable of a function that was put there can have the line of the statement before (T5-dg).
    fn cut_by(&mut self, w: &Window, i: usize) -> Result<Place, String> {
        let step = &w.steps[i];
        let insn = decode(step.word);
        let own_variable = |fun: &crate::slots::Slots, addr: u64| fun.one(step.pc, |slot| slot_at(slot, step) == addr).flatten().is_some_and(|slot| !slot.parameter && slot.call.is_none());
        let unsure = match insn {
            Insn::Store { base: 29 | 31, .. } => !crate::a64::effective_address(&insn, &step.x).zip(self.slots(step.pc)).is_some_and(|(addr, fun)| own_variable(&fun, addr)),
            _ => false,
        };
        let there = self.place(w, w.k(i))?;
        Ok(Place { by: there.line.filter(|_| there.own && !unsure), ..Place::unknown(w.k(i)) })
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
            let Some(l) = own.get(&w.steps[i].pc) else { continue };
            // In a loop nearly every step is at a line that is listed, and whether one took the value out is asked by many walks back.
            if found.iter().any(|(_, have)| have == l) || copied(i) || !(s.through.is_empty() || slice::came_from(&w.steps, i, &s.trace.parts, &s.through)) { continue; }
            if slice::gone_back() { break; }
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
            if !matches!(t.end, End::Window(_)) || w.k0 == 0 || w.short.is_some() || slice::gone_back() { return Ok(t); }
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
                End::Window(_) if k0 > 0 && !slice::gone_back() => self.grow_window(n as usize, thread, &mut k0, &mut steps)?,
                _ => return Ok(false),
            }
        }
    }

    /// Where the program's own `__TEXT` is: its code, and the constants in it.
    fn in_the_code(&mut self, n: usize) -> std::ops::Range<u64> { retrace_core::EXE_BASE..self.syms_at(n).exe().map_or(0, |t| t.text_end()) }

    /// Whether nothing wrote the `size` bytes at `addr` before the step at `k`, so that they are as the program was loaded. The program's own `__TEXT` is
    /// never written; anything else is searched, in pieces a watchpoint can hold, and counts as written where it isn't asked any more, which says no more than that it is memory.
    fn unwritten(&mut self, w: &mut Window, k: u64, addr: u64, size: u64) -> Result<bool, String> {
        if self.in_the_code(w.n).contains(&addr) { return Ok(true); }
        if let Some(&known) = w.unwritten.get(&(addr, size)) { return Ok(known); }
        let found = self.ask_beside(w.unwritten.len(), None, |e| {
            let mut at = addr;
            while at < addr + size {
                let piece = [8, 4, 2, 1].into_iter().find(|&p| at.is_multiple_of(p) && at + p <= addr + size).unwrap_or(1);
                if get_of(&e.written_before(w.n, k, at, piece)?, "found") != Some(&J::Bool(false)) { return Ok(Some(false)); }
                at += piece;
            }
            Ok(Some(true))
        })?;
        if let Some(known) = found { w.unwritten.insert((addr, size), known); }
        Ok(found == Some(true))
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
            if whole { f.narrowed(size); return self.holds(&found, f.bytes()).map(|()| super::of_the_low(found, later, size, read.min(f.typed.map_or(u64::MAX, |bits| u64::from(bits / 8))))); }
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
        // Where the window began when those were asked about, and whether it was made longer for one of them, which is done once.
        let (mut from, mut longer) = (w.k0, false);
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
            if std::mem::replace(&mut from, w.k0) != w.k0 { if let Some(numbers) = numbers.as_mut() { numbers.ask_again(); } }
            if trace.end == End::Done && trace.masks.len() < trace.inputs.len() {
                let mut found = false;
                for m in &trace.masks {
                    let load = (w.k(m.at), m.reg);
                    if asked.insert(load) && self.ask_beside(asked.len() - 1, false, |e| e.put_by_the_code(w.n, load.0, m.addr, m.size))? { found = by_code.insert(load); }
                }
                if found { continue; }
            }
            if let Some(numbers) = numbers.as_mut().filter(|_| trace.end == End::Done) {
                if numbers.is_empty() && numbers.itself.is_none() { self.is_a_number(w, end, live, f, numbers)?; }
                if numbers.itself.is_none() {
                    let more = self.more_numbers(w, &trace, numbers)?;
                    if numbers.goes_on && w.k0 > 0 && !std::mem::replace(&mut longer, true) && self.grow_window(w.n, w.thread, &mut w.k0, &mut w.steps).is_ok() { continue; }
                    if more || self.more_arrays(w, &trace, f, numbers)? { continue; }
                }
            }
            let divided = if trace.end == End::Done { cuts::shifted_for_a_division(&w.steps, &trace) } else { None };
            let mut s = Settled { divided, maker: None, came: vec![], hidden: false, several: vec![], asked: Default::default(), unsure: vec![], numbers: vec![], itself: numbers.as_ref().and_then(|numbers| numbers.itself.clone()), wider: vec![], inputs: vec![], there: vec![], constants: vec![], words: vec![], through: vec![], table: None, chosen: vec![], loaded: vec![], bases: HashMap::new(), blocks: HashSet::new(), turned: vec![], trace: trace.clone() };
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
            let mut more: Vec<Number> = Vec::new();
            for n in given.iter_mut().filter(|n| !is_field(n)) {
                n.widen(&w.steps, &trace, false);
                let (Some(cut), Some(word)) = (n.input.cut, made::le(&n.word)) else { continue };
                // The library's code that read the text is optimised in every build. What calculated with the number says how it was built.
                let plain = !trace.trail.iter().any(|&i| i > n.input.at && slice::calculates(w.steps[i].word) && self.optimised(w.steps[i].pc) != Some(false));
                let bits = |i: usize| self.bits_read(w, i);
                let had = slice::read_as(&w.steps, &trace, &n.input, (word, n.word.len() as u64), cut, plain.then_some(&bits as &dyn Fn(usize) -> Option<u32>));
                let Some((one, others)) = had.split_first() else { continue };
                n.input.cut = Some(if !plain && self.lay_whole(w, &trace, n, *one)? { Bits { first: 0, width: 8 * n.word.len() as u32 } } else { *one });
                more.extend(others.iter().map(|had| Number { input: Input { cut: Some(*had), ..n.input }, ..n.clone() }));
            }
            given.extend(more);
            let (mut memory, mut literals, mut entries) = (Vec::new(), Vec::new(), Vec::new());
            // Of a number: the entries of tables with what their addresses were made of, and those that a comparison chose.
            let (mut chosen, mut by_comparison) = (Vec::<Entry>::new(), Vec::<Trace>::new());
            let mut pointers = slice::Pointers::default();
            while let Some(input) = todo.pop() {
                let load = w.k(input.at);
                // An address can end at a number of a text, which another one that comes to the same place need not.
                let (met, stood) = if numbers.as_ref().is_none_or(Numbers::is_empty) { pointers.met(&w.steps, w.k0, input.at, &address_seed(&w.steps[input.at])) } else { Default::default() };
                if met { memory.push(input); continue; }
                let (mut address, what) = self.address(w, load, numbers.as_ref().unwrap_or(&Numbers::default()))?;
                // The indices of `trace` are those of the window it was made over.
                if w.k0 != k0 { continue 'longer; }
                if what == Address::Pointer { pointers.came_to_one(stood); }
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
            // The tables that an index came through, and what chose from those: of the entries that the value itself was made of, as nothing is said of the others. In a checksum with a table
            // every entry was chosen by the one before it.
            let of_it: HashSet<Input> = trace.inputs.iter().copied().collect();
            let in_memory: HashSet<Input> = memory.iter().copied().collect();
            let mut tables = HashMap::new();
            for (n, t) in chosen.iter().enumerate().filter(|(_, t)| !in_memory.contains(&t.input)) { tables.entry(t.input).or_insert(n); }
            for e in 0..chosen.len() {
                if !of_it.contains(&chosen[e].input) { continue; }
                let (mut todo, mut met) = (chosen[e].of.clone(), HashSet::new());
                let (mut of, mut told) = (Vec::new(), chosen[e].told);
                while let Some(i) = todo.pop() {
                    if !met.insert(i) { continue; }
                    let Some(&t) = tables.get(&i) else { of.push(i); continue };
                    told &= chosen[t].told;
                    todo.extend(&chosen[t].of);
                }
                (chosen[e].of, chosen[e].told) = (of, told);
            }
            // What the value itself was made of. An index is not, but for one that was used as a number too.
            let (indices, mut texts): (Vec<Input>, Vec<Input>) = (memory.clone(), literals.clone());
            memory.retain(|i| f.is_text() || of_it.contains(i));
            literals.retain(|i| f.is_text() || of_it.contains(i));
            texts.retain(|i| !literals.contains(i));
            chosen.retain(|e| of_it.contains(&e.input));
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
            let in_words = bytes.split_off(memory.len() + literals.len());
            // What a long sum's numbers ask of the whole window is made once for all of them, and only where one can be below 0.
            let all_told: Vec<Option<String>> = {
                let signs = std::cell::OnceCell::new();
                let there = |(i, (addr, size, _)): &(Input, (u64, u64, bool)), word: &Vec<u8>| signed_there(&signs, (&w.steps, &trace), &Input { addr: *addr, size: *size, cut: None, ..*i }, word);
                words.iter().zip(&in_words).map(|(of, word)| if of.1.2 || f.is_text() || !memory.contains(&of.0) { None } else { there(of, word) }).collect()
            };
            for (((i, (addr, size, float)), word), told) in words.iter().zip(in_words.clone()).zip(all_told) {
                // Of a text the byte that some bits are of is all there is to say, and no word of eight characters.
                let (addr, size, float, word, told) = if !literals.contains(i) && *size > i.size && is_carried_text(&w.steps, &trace, i.at, &word) {
                    let from = (i.addr - addr) as usize;
                    if i.cut.is_none() { continue; }
                    let word = word[from..from + i.size as usize].to_vec();
                    let told = if f.is_text() { None } else { signed_there(&Default::default(), (&w.steps, &trace), &Input { cut: None, ..*i }, &word) };
                    (&i.addr, &i.size, &false, word, told)
                } else { (addr, size, float, word, told) };
                if literals.contains(i) && in_a_block(&w.steps[i.at], *addr, *size) { s.blocks.insert(i.at); }
                let first = i.cut.map_or(0, |c| c.first);
                let bits = Bits { first: 8 * (i.addr - addr) as u32 + first, width: i.width() };
                // Of what only chose an entry the word is said there.
                if !memory.contains(i) && !literals.contains(i) {
                    if self.was_there(w, i, Some((&s, "chose", true)))? { s.wider.extend(Word::new(&word, bits, None, *float).map(|of| (*i, of, *addr, word))); }
                    continue;
                }
                let source = if literals.contains(i) { Source::Constant { at: i.at, first: 8 * addr + u64::from(bits.first) } } else { Source::Memory(*i) };
                let told = told.filter(|_| matches!(source, Source::Memory(_)));
                s.words.extend(f.word_of(&word, bits, *float).map(|of| (source, with_sign(of, &told))));
                if let (Source::Constant { .. }, Some(value)) = (source, made::le(&word)) { s.constants.push(Constant { at: i.at, value: bits.from(value), size: bits.bytes(), float: false, place: 8 * addr, of: Some(OfWord { value, size: word.len() as u64, bits }) }); }
            }
            let is_the_codes = |i: &Input| given.iter().any(|n| n.code && n.input == *i);
            let of_the_code = given.iter().all(|n| n.code) && memory.iter().all(|i| by_memory.iter().any(|e| e.input == *i && e.of.iter().all(is_the_codes)));
            let factors = if f.is_text() || !of_the_code { vec![] } else { whole::factors(&w.steps, &trace) };
            for c in slice::constants(&w.steps, &trace).into_iter().chain(factors) {
                // What an instruction put above a part that is the part's own sign (`mov w8, #-56` for 200) is how the compiler has it, and no number of the program's.
                if let Some(of) = c.of.filter(|of| !f.is_text() && !slice::is_shortened(&w.steps, c.at, of)) {
                    let word = f.word_of(&of.value.to_le_bytes()[..of.size as usize], of.bits, false);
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
                if !self.ask_beside(s.nth("take"), false, |e| e.are_numbers(w, &[word], take.bits.count_ones()))? { of_word.push(word.at); }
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
            let (went, mut ends) = (s.trace.inputs.clone(), Vec::new());
            // Code that isn't optimised calculated with more of a number than went on: that is what the program had.
            for ((input, (addr, size, _)), there) in words.iter().zip(&in_words).filter(|((_, (_, _, float)), _)| !f.is_text() && !float) {
                if s.inputs.iter().all(|(i, _)| i != input) || s.trace.joined.iter().any(|j| j.of.contains(input)) { continue; }
                let own = Bits::of(slice::place_in(input, *addr));
                let of = Input { addr: *addr, size: *size, ..*input };
                let had = made::le(there).map(|n| slice::read_as(&w.steps, &s.trace, &of, (n, *size), own, Some(&|i: usize| self.bits_read(w, i)))).filter(|had| *had != [own]).unwrap_or_default();
                let mut before = None;
                for had in had {
                    let (first, last) = (had.first / 8, (had.first + had.width) / 8);
                    let all = Input { addr: addr + u64::from(first), size: u64::from(last - first), cut: None, ..*input };
                    if s.inputs.iter().any(|(i, _)| *i == all) { if before.is_none() { s.leave_out(input); } before = Some(all); continue; }
                    let bytes = there[first as usize..last as usize].to_vec();
                    match before { None => s.take_as(input, all, bytes), Some(before) => s.put_after(&before, all, bytes) }
                    s.words.extend(f.word_of(there, had, false).filter(|_| all.size < *size).map(|word| (Source::Memory(all), word)));
                    before = Some(all);
                }
            }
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
                if fewest.is_some_and(|(_, n)| n < size) && self.ask_beside(s.nth("fewer"), cuts::How::One, |e| e.written_as((w.n, w.k(input.at)), (addr, size), own, 64))? == cuts::How::One { continue; }
                let (all_of_it, (addr, size)) = (fewest.is_some(), fewest.unwrap_or((addr, size)));
                let place = |i: &Input, cut: Bits| cut.mask() << (8 * (i.addr - addr));
                let pieces: Vec<Input> = pieces.into_iter().filter(|i| (addr..addr + size).contains(&i.addr)).collect();
                // The bytes of its word were read above, those of all numbers in one pass.
                let there = match words.iter().zip(&in_words).find(|((i, _), _)| *i == input) {
                    Some(((_, (from, ..)), word)) => word[(addr - from) as usize..][..size as usize].to_vec(),
                    None => self.read_there(w, &[(w.k(input.at), addr, size)])?.remove(0),
                };
                let Some(number) = made::le(&there) else { continue };
                let all = Input { addr, size, cut: None, ..input };
                let is_whole = all_of_it || slice::calculated_with(&w.steps, &s.trace, input.at, (number, size));
                // Or as many of its bits as it was cut to before that: 200 of 456 in `456 as u8 * 2`.
                let whole = Bits { first: 0, width: 8 * size as u32 };
                let own = Bits::of(place(&input, cut));
                let part = || slice::had_of(&w.steps, &s.trace, &all, (number, size), own, false).filter(|had| had.bits != own);
                let Some(slice::HadOf { bits: had, uncut, ended }) = is_whole.then_some(slice::HadOf { bits: whole, uncut: true, ended: false }).or_else(part) else { continue };
                // What was only turned is one number to the code that turned it, but not where its bits were put there as members of a bitfield. Code that wasn't optimised turns it by
                // two shifts, and what the line then makes of that is another matter.
                let turned = all_of_it && (!s.trace.trail.iter().any(|&i| slice::calculates(w.steps[i].word)) || slice::is_turned(&w.steps, &s.trace, &pieces, (number, size)));
                // Of several that fill it each can be the one that was put there apart from the others: of the three that `a | b << 4 | c << 12` puts together one can have been longer.
                let (mut hows, nth) = (Vec::new(), s.nth("piece"));
                for own in std::iter::once(place(&input, cut)).chain(pieces.iter().filter(|piece| all_of_it && **piece != input).filter_map(|piece| Some(place(piece, piece.cut?)))) {
                    hows.push(self.ask_beside(nth, cuts::How::Apart, |e| e.written_as((w.n, w.k(input.at)), (addr, size), own, 64))?);
                    if hows.contains(&cuts::How::Apart) { break; }
                }
                if hows.contains(&cuts::How::Apart) { continue; }
                match hows[0] { _ if turned => {} cuts::How::One => {} _ if all_of_it || cut.is_bytes() => continue, _ => {} }
                // Without the types nothing tells a number that lost bits in a shift or after a sum from a C bitfield and its neighbours. The part is true of both, and says the word too.
                // Nor where the load read more than the step had of it: whole bytes are only a copy of some, and say nothing of what they were copied from.
                let copied = !uncut && had.is_bytes() && matches!(had.width, 8 | 16 | 32);
                // Optimised code shifts a member down with all that lies above it: 300 with a 1234 above it, of `s->id * n & 0xfff`.
                let needed = pieces.iter().fold(place(&input, cut), |all, piece| all | place(piece, piece.cut.unwrap_or(Bits { first: 0, width: 8 * piece.size as u32 })));
                let more = self.optimised(w.steps[input.at].pc) != Some(false) && slice::along(number, needed, had.mask(), ended) != 0;
                let asked = if copied { (addr + u64::from(had.first / 8), u64::from(had.width / 8)) } else { (addr, size) };
                let [needed, named] = [needed, had.mask()].map(|bits| bits >> (8 * (asked.0 - addr)) & low(8 * asked.1 as u32));
                if (uncut || copied || more) && !turned && !self.ask_beside(s.nth("whole"), false, |e| e.was_one_number((w.n, w.k(input.at)), asked, (needed, named)))? { continue; }
                let (first, last) = (had.first / 8, (had.first + had.width).div_ceil(8));
                let cut = Some(Bits { first: had.first % 8, width: had.width }).filter(|cut| !cut.is_bytes());
                let all = Input { addr: addr + u64::from(first), size: u64::from(last - first), cut, ..input };
                if s.inputs.iter().any(|(i, _)| *i == all) { s.leave_out(&input); } else { s.take_as(&input, all, there[first as usize..last as usize].to_vec()); }
                if ended { ends.push(all); }
                if had != whole { s.words.extend(f.word_of(&there, had, false).map(|word| (Source::Memory(all), word))); }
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
                if self.ask_beside(s.nth("members"), cuts::How::One, |e| e.written_as((w.n, w.k(at)), (addr, size), low(8 * one.size as u32) << (8 * (one.addr - addr)), 64))? == cuts::How::One { continue; }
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
                if !self.ask_beside(s.nth("cleared"), false, |e| e.was_one_number((w.n, w.k(input.at)), (input.addr, input.size), (cut.mask(), low(8 * input.size as u32))))? { continue; }
                let all = Input { cut: None, ..input };
                s.take_as(&input, all, there);
                // It can have been a part of a word itself.
                if let Some((_, (addr, size, float))) = words.iter().find(|(i, (_, size, _))| *i == input && *size > input.size) {
                    let word = self.read_there(w, &[(w.k(input.at), *addr, *size)])?.remove(0);
                    let bits = Bits { first: 8 * (input.addr - addr) as u32, width: 8 * input.size as u32 };
                    let told = (!*float && !f.is_text()).then(|| signed_there(&Default::default(), (&w.steps, &s.trace), &Input { addr: *addr, size: *size, cut: None, ..input }, &word)).flatten();
                    s.words.extend(f.word_of(&word, bits, *float).map(|of| (Source::Memory(all), with_sign(of, &told))));
                }
            }
            // An arithmetic shift by a count in a register took the lowest bits of a number below 0: above the rest is its sign, and the rest alone is no number of the program's: -100, and not 2147483598.
            for n in 0..s.inputs.len() {
                let (input, there) = (s.inputs[n].0, s.there[n].clone());
                let Some(cut) = input.cut.filter(|cut| cut.first > 0 && u64::from(cut.first + cut.width) == 8 * input.size && !input.float && s.trace.joined.iter().all(|j| !j.of.contains(&input))) else { continue };
                if there.last().is_none_or(|&top| top < 0x80) || !made::le(&there).is_some_and(|number| cuts::is_shifted_with_the_sign(&w.steps, &s.trace.trail, (number, input.size), cut.first)) { continue; }
                s.take_as(&input, Input { cut: None, ..input }, there);
                s.words.retain(|(source, _)| *source != Source::Memory(input));
            }
            // A word that was never there is not to be named with the part of it. One that isn't asked about stays: whether it was one number isn't asked any more either, and it is not named.
            for input in s.words.iter().filter_map(|(source, _)| match source { Source::Memory(input) if !f.is_text() => Some(*input), _ => None }).collect::<Vec<_>>() {
                if !self.was_there(w, &input, Some((&s, "named", true)))? { s.words.retain(|(source, _)| *source != Source::Memory(input)); }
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
            if check::asked_for() && !f.is_text() { s.came = self.came_with(w, &s, &went, &ends); }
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

/// " in 4 bytes", where step `made` calculated in 4 bytes what is followed, which has as many, and a number that went in was read with 8: `(secs * 1000 + ms) as u32` needs no
/// more, and nothing on its line says what was cut off. A register that was only put back after a call shows no type.
fn in_4_bytes(steps: &[Step], s: &Settled, made: usize, width: u32) -> &'static str {
    let word = steps[made].word;
    let long = |input: &Input| !cuts::restores(&steps[input.at], input.addr) && matches!(decode(steps[input.at].word), Insn::Load { regs, .. } if regs.iter().any(|&(r, bytes)| bytes == 8 && matches!(r, Reg::X(r) if r != 31)));
    if width == 32 && slice::calculates(word) && slice::width_of(word) == 4 && s.trace.inputs.iter().any(long) { " in 4 bytes" } else { "" }
}

/// Whether each number that step `i` calculated with is one of `kept` bits, with the sign that it would be said with. Where the number that is followed has a sign (`signed`), so has
/// each of them, and 200 in a byte would be -56. Where it has none, one that is below 0 is said as its low bytes with what they are the low bytes of.
fn takes_whole(steps: &[Step], i: usize, kept: u32, signed: bool) -> bool {
    let (step, all) = (&steps[i], low(8 * slice::width_of(steps[i].word) as u32));
    slice::sources(step.word, step.nzcv).is_some_and(|read| read.into_iter().filter(|&r| r != 31).all(|r| {
        let v = step.x[usize::from(r)] & all;
        v <= low(if signed { kept - 1 } else { kept }) || v | low(kept - 1) == all
    }))
}

/// The step that made the value which `trace` is of: its `maker`, else the last step that computed, which every other one leads to. `None` where none did, as for
/// a value that was only read.
///
/// Bytes that were turned round after a calculation are what that made.
fn made_by(steps: &[Step], trace: &slice::Trace, computing: &[usize]) -> Option<usize> {
    slice::maker(steps, trace).or_else(|| cuts::turned_after(steps, trace)).or(computing.first().copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_that_is_not_known_has_no_line_under_a_statement() {
        assert_eq!(under_line(&Place::unknown(361), 0, 424), None);
        let at = Place { nearest: "castcut::plus".into(), ..Place::unknown(361) };
        assert_eq!(under_line(&at, 0, 424).as_deref(), Some("retrace:     in castcut::plus on thread 0, (424, 361)"));
    }

    #[test]
    fn a_calculation_is_taken_whole_where_each_number_in_it_fits() {
        // subs w8, w8, w9
        let fits = |a: u64, b: u64, signed: bool| { let mut x = [0; 32]; (x[8], x[9]) = (a, b); takes_whole(&[Step { pc: 0x4000, word: 0x6b09_0108, x, nzcv: 0 }], 0, 8, signed) };
        // 21 less 18 and 18 less 21 are what a sensor reads.
        assert!(fits(17, 22, false) && fits(21, 18, false) && fits(18, 21, false) && fits(255, 0, false) && fits(0xffff_ff80, 1, false));
        assert!(!fits(993, 1000, false) && !fits(256, 1, false) && !fits(0xffff_ff00, 1, false));
        // As numbers with a sign, -56 fits in a byte and 200 doesn't.
        assert!(fits(0xffff_ffc8, 127, true) && !fits(0xffff_ffc8, 200, true) && !fits(128, 0, true) && fits(0xffff_ff80, 1, true));
    }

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
    fn a_number_that_may_be_a_part_itself_is_said_to_be_one_before_its_place() {
        let said = with_doubt("retrace:   53788 is the low 2 bytes of 3301102108 (-993865188 as i32) at a.rs:3\nretrace:     in f", "3301102108 (-993865188 as i32)");
        assert_eq!(said, "retrace:   53788 is the low 2 bytes of 3301102108 (-993865188 as i32), which may be part of a longer value, at a.rs:3\nretrace:     in f");
        assert_eq!(with_doubt("retrace:   44 is the low byte of 300, cut before or when a.rs:5 ran", "300"), "retrace:   44 is the low byte of 300, which may be part of a longer value, cut before or when a.rs:5 ran");
    }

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
    fn a_sum_or_a_product_made_the_number_whatever_it_was_given() {
        // `word` on w1, w2 and w3, which nothing in the window wrote, or which `ldr w1, [x9]` and `ldr w2, [x9, #4]` read: it left `left` in w0, of which the lowest `width` bits are followed.
        let made = |read: bool, word: u32, [a, b, c]: [u64; 3], left: u64, width: u32, logic: bool| {
            let mut x = [0u64; 32];
            (x[3], x[9]) = (c, 0x9000);
            if !read { (x[1], x[2]) = (a, b); }
            let mut steps = vec![Step { pc: 0x4000, word: if read { 0xb940_0121 } else { 0xd503_201f }, x, nzcv: 0 }];
            x[1] = a;
            steps.push(Step { pc: 0x4004, word: if read { 0xb940_0522 } else { 0xd503_201f }, x, nzcv: 0 });
            x[2] = b;
            steps.push(Step { pc: 0x4008, word, x, nzcv: 0 });
            x[0] = left;
            steps.push(Step { pc: 0x400c, word: 0xd503_201f, x, nzcv: 0 });
            let f = Followed::operand(if width == 8 { "u8" } else { "u16" }, left.to_le_bytes()[..width as usize / 8].to_vec(), None);
            made_the_lowest(&steps, (3, 0), &f, width, logic).map(|(i, _)| i)
        };
        // madd w0, w1, w2, w3: 300 * 200 + 9000. For the line alone only.
        assert_eq!([true, false].map(|logic| made(false, 0x1b02_0c20, [300, 200, 9000], 69000, 16, logic)), [Some(2), None]);
        // add w0, w1, w2, which left the 4464 as it was, and which made another one
        assert_eq!([[4464, 65536, 0], [50000, 20000, 0]].map(|of| made(false, 0x0b02_0020, of, 70000, 16, true)), [None, Some(2)]);
        // mul w0, w1, w2: 300 * 513, of whose lowest bytes 44 and 1 the 44 is; the same with numbers that can be the code's
        assert_eq!([true, false].map(|read| made(read, 0x1b02_7c20, [300, 513, 0], 153_900, 8, true)), [Some(2), None]);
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

    /// A number that is said both ways has the type of the one that it is followed as. Where that is below 0, so are the 12 bits that it can have come from, and what a write made of them.
    #[test]
    fn a_number_said_both_ways_is_followed_as_the_one_of_its_type() {
        let f = Followed::number(vec![0xd4, 0xfe], Some(true), false).untold();
        assert_eq!((f.shown.as_str(), f.ty.as_str(), f.as_below()), ("65236 (-300 as i16)", "i16", "-300"));
        let field = Input { addr: 0x9000, size: 2, at: 0, float: false, cut: Some(Bits { first: 0, width: 12 }) };
        let few = Followed { shown: f.as_below().to_string(), ..Followed::input(&field, vec![0xd4, 0x0e], Some(true)) };
        assert_eq!([&few.shown, &f.shown].map(|shown| check::shows(shown, few.as_bits())), [Some(true), Some(false)]);
        let write = J::Obj(vec![("value_before", J::Str("0000".into())), ("value_after", J::Str("d40e".into()))]);
        assert_eq!(few.written(write, Some(0)), J::Obj(vec![("bits_before", J::Str("0".into())), ("bits_after", J::Str("-300".into())), ("bits", J::Arr(vec![J::UInt(0), J::UInt(11)]))]));
        // Nothing tells the sign of this one, and it is followed as neither.
        let neither = Followed::number(vec![0xd4, 0xfe], None, false);
        assert_eq!((neither.shown.as_str(), neither.ty.as_str(), neither.as_below()), ("65236 (-300 as i16)", "u16", "65236 (-300 as i16)"));
        // A `u32` that is said both ways is one still.
        let whole = Followed::number(vec![0xd4, 0xfe, 0xff, 0xff], Some(false), false).untold();
        assert_eq!((whole.ty.as_str(), whole.as_below()), ("u32", whole.shown.as_str()));
        // Of 8 bytes too, and the reading by the type comes first.
        let two = |signed| { let f = Followed::number((-2i64).to_le_bytes().to_vec(), Some(signed), false).untold(); (f.shown.clone(), f.ty.clone(), f.as_below().to_string()) };
        let said = |of: [&str; 3]| (of[0].to_string(), of[1].to_string(), of[2].to_string());
        assert_eq!(two(true), said(["-2 (18446744073709551614 as u64)", "i64", "-2"]));
        assert_eq!(two(false), said(["18446744073709551614 (-2 as i64)", "u64", "18446744073709551614 (-2 as i64)"]));
    }

    /// What is followed of a member of a bitfield is its own bits, and a write of its bytes is shown by those: as what the bytes hold only where they are whole bytes.
    #[test]
    fn a_value_of_some_bits_is_what_those_bits_are() {
        let field = Input { addr: 0x9000, size: 2, at: 0, float: false, cut: Some(Bits { first: 6, width: 5 }) };
        let f = Followed::input(&field, vec![0x40, 0x03], Some(false));
        assert_eq!((f.shown.as_str(), f.ty.as_str(), f.size(), f.width(), f.word()), ("13", "u8", 2, 5, 13));
        assert_eq!((f.bits_in(Live { reg: Reg::X(8), lo: 2, hi: 4 }), f.sizes(2)), (0x1f << 22, vec![2]));
        let write = J::Obj(vec![("value_before", J::Str("ffff".into())), ("value_after", J::Str("4003".into())), ("thread", J::UInt(0))]);
        let bits = J::Arr(vec![J::UInt(6), J::UInt(10)]);
        let said = |before: &str, after: &str, bits: J| J::Obj(vec![("bits_before", J::Str(before.into())), ("bits_after", J::Str(after.into())), ("thread", J::UInt(0)), ("bits", bits)]);
        assert_eq!(f.written(write.clone(), Some(0)), said("31", "13", bits.clone()));
        assert_eq!(f.written(write.clone(), None), J::Obj(vec![("thread", J::UInt(0))]), "nothing says where the bytes were in the register");
        assert_eq!(f.written(write.clone(), Some(16)), said("31", "13", J::Arr(vec![J::UInt(22), J::UInt(26)])), "the store was of a register with 2 bytes more below");
        let below = Followed { shown: "-3".into(), ..f.clone() };
        let to = J::Obj(vec![("value_before", J::Str("0001".into())), ("value_after", J::Str("4007".into())), ("thread", J::UInt(0))]);
        assert_eq!(below.written(to, Some(0)), said("4", "-3", bits));
        let byte = Followed::input(&Input { cut: Some(Bits { first: 8, width: 8 }), ..field }, vec![0x40, 0x03], Some(false));
        assert!(f.is_some_bits() && !byte.is_some_bits());
        assert_eq!(byte.written(write, None), J::Obj(vec![("value_before", J::Str("ff".into())), ("value_after", J::Str("03".into())), ("thread", J::UInt(0)), ("bits", J::Arr(vec![J::UInt(8), J::UInt(15)]))]));
    }
}
