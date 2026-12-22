//! What `explain` does where copying ends: an instruction computed the value, or a load read it from memory that nothing wrote. The value is traced back over
//! the instructions that ran (`slice`), what the trace found is judged (`made`), and this module gets the two what they ask for from the recording (the
//! window of instructions, the bytes a load read, whether anything wrote them), says the answer as text and as a step of the JSON, and gives the chase the
//! place in memory to go on from, where there is one.
//!
//! A child of `chase`, whose legs it goes between, in a file of its own because it needs only a leg's end and gives back only a place.

use super::*;
use crate::bits::low;
use crate::explain::Step;
use crate::made::{self, Bottom, Given, Made, Num, Source, Value, Why};
use crate::slice::{self, address_seed, trace_back, trace_bits, Constant, End, Held, Input, Live, Of, Part, Trace, Whole};
use std::collections::{BTreeSet, HashMap};

/// The most times one `explain` says that a value was computed.
const COMPUTED_MAX: usize = 8;
/// The most inputs the text lists.
const INPUTS_SHOWN: usize = 8;
/// The most words, of which only a part is followed, that are looked into for what they were.
const CUT_MAX: usize = 8;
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
    /// As it lies in memory: 1, 2, 4 or 8 bytes.
    bytes: Vec<u8>,
    shown: String,
    /// The Rust type a write of it is shown as.
    pub(super) ty: String,
    signed: Option<bool>,
    what: What,
    /// What the assert expected, while the value is still the assert's own number.
    expected: Option<Num>,
    /// For the sign of a number in a text: where its first digit is, and that digit. No digit's arithmetic made the sign, so the chase goes on with the
    /// digit, from the text itself.
    pub(super) sign: Option<(u64, u8)>,
    /// The number of a text, whose type nothing said: the bytes are those that a load read, and some of them can be another value's.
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
        Followed { bytes, shown, ty: ty.to_string(), signed, what, expected, sign: None, of_text: false }
    }

    /// Byte `i` of the text `left`, at `addr`, which the assert compared with `right`.
    pub(super) fn text(left: &[u8], right: &[u8], i: usize, addr: u64) -> Self {
        let digit = made::digit_to_follow(left, i);
        let expected = digit.and_then(|(d, num, _)| made::expected_in(left, right, d).filter(|e| *e != num));
        let sign = digit.filter(|(d, ..)| *d != i).map(|(d, ..)| (addr + (d - i) as u64, left[d]));
        Followed { expected, sign, ..Self::byte(left[i], digit.map(|(_, num, place)| (num, place))) }
    }

    fn byte(b: u8, digit: Option<(Num, u32)>) -> Self {
        Followed { bytes: vec![b], shown: made::show(&[b], None, false, true), ty: "u8".into(), signed: None, what: What::Text { digit }, expected: None, sign: None, of_text: false }
    }

    /// The number after its sign, which `sign` said where to find.
    pub(super) fn after_sign(&self, digit: u8) -> Self {
        Followed { expected: self.expected, ..Self::byte(digit, self.digit()) }
    }

    /// The number in `bytes`, for a test of what looks for its last write.
    #[cfg(test)]
    pub(super) fn seen(bytes: Vec<u8>) -> Self { Self::number(bytes, Some(false), false) }

    /// The value in `bytes`, an input's or a constant's.
    fn number(bytes: Vec<u8>, signed: Option<bool>, float: bool) -> Self {
        let mut f = Followed { shown: made::show(&bytes, signed, float, false), bytes, ty: String::new(), signed, what: if float { What::Float } else { What::Number }, expected: None, sign: None, of_text: false };
        f.ty = f.type_of(f.bytes.len());
        f
    }

    /// The number `num` of a text, in the `bytes` of the register that a formatter held it in. One that had only the magnitude goes on with that.
    fn held(num: &Num, bytes: &[u8]) -> Self {
        let signed = Num::read(bytes, Some(true)).is_some_and(|n| n.neg);
        let sign = match (signed, num.neg && num.holds(made::le(bytes).unwrap_or(0), bytes.len() as u64)) { (true, holds) => Some(holds), _ => None };
        Followed { of_text: true, ..Self::number(bytes.to_vec(), sign, false) }
    }

    /// The Rust type of `size` bytes that hold the value.
    fn type_of(&self, size: usize) -> String {
        let letter = match self.what { What::Float => 'f', _ if self.shown.starts_with('-') => 'i', _ => 'u' };
        format!("{letter}{}", 8 * size)
    }

    fn digit(&self) -> Option<(Num, u32)> { match self.what { What::Text { digit } => digit, _ => None } }

    pub(super) fn size(&self) -> u64 { self.bytes.len() as u64 }

    /// The bytes that are followed, as they lie in memory.
    pub(super) fn bytes(&self) -> &[u8] { &self.bytes }

    /// The same, for the chase of its copies.
    pub(super) fn kept(&self) -> Kept<'_> { Kept { bytes: &self.bytes, of_text: self.of_text.then_some(self.signed == Some(true)) } }

    fn is_text(&self) -> bool { matches!(self.what, What::Text { .. }) }

    /// The value for the judge. A float is the number its bits are, which a copy of it holds.
    fn value(&self) -> Value {
        match self.what {
            What::Text { .. } => Value::Byte(self.bytes[0]),
            What::Float => Value::Number { num: Num { neg: false, abs: self.word() }, size: self.size(), signed: Some(false) },
            What::Number => Value::Number { num: Num::read(&self.bytes, self.signed).unwrap_or(Num { neg: false, abs: 0 }), size: self.size(), signed: self.signed },
        }
    }

    fn word(&self) -> u64 { made::le(&self.bytes).unwrap_or(0) }

    /// The sizes the value can be looked for in, from `size` bytes that hold it down to the fewest that do.
    /// A part of a word can be 3 bytes, which is no size to look for.
    fn sizes(&self, size: u64) -> Vec<u64> {
        let whole = Num::read(&self.bytes, self.signed);
        let narrower = |s: u64| self.what == What::Number && whole.is_some() && Num::read(&self.bytes[..s as usize], self.signed) == whole;
        std::iter::once(size).filter(|s| s.is_power_of_two()).chain([4, 2, 1].into_iter().filter(|&s| s < size && narrower(s))).collect()
    }

    /// The value in the `size` first of its bytes.
    fn narrowed(&mut self, size: u64) {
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
        if self.bytes.len() > 1 { *self = Self::number(vec![self.bytes[0]], Some(false), false); }
    }
}

/// Where the chase goes on.
pub(super) enum Turn {
    /// At the last write, before the instruction at `(n, k)`, to the `size` bytes at `addr`, which that instruction read.
    On { n: usize, k: u64, addr: u64, size: u64 },
    End,
}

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

/// A trace with each of its inputs settled: `inputs` are memory that something wrote (or that a pointer led to), with the bytes each load read.
struct Settled {
    trace: Trace,
    inputs: Vec<(Input, Vec<u8>)>,
    constants: Vec<Constant>,
    /// Of each input that is the lowest bytes of a word that is not known to have been one number: the word.
    bottoms: Vec<(Source, Bottom)>,
    /// The inputs of the trace that came from `inputs`: those, and the entries of tables whose index did.
    through: Vec<Input>,
    /// The value is an entry of a table in the code, which the load at this step read.
    table: Option<usize>,
    /// For the load of each constant and of `table`: the steps that made its address of the code's (`adrp`).
    bases: HashMap<usize, Vec<usize>>,
    /// Bits of the value share a byte with others, and whether those are of the same number is not known: nothing is said of what it was made of.
    shared: bool,
}

impl Settled {
    /// The word that `given` is the lowest bytes of. Two constants that one instruction loaded are not told apart, and then neither is said to be of one.
    fn bottom(&self, given: &Given) -> Option<&Bottom> {
        if let Source::Constant { at } = given.source { if self.constants.iter().filter(|c| c.at == at).count() > 1 { return None; } }
        self.bottoms.iter().find(|(source, _)| *source == given.source).map(|(_, b)| b)
    }

    /// What the text says of an input after its value. What the assert expected comes first, as it is said of the input and not of the word it is in.
    fn notes(&self, given: &Given) -> String {
        let expected = if given.expected { ", the value the assert expected" } else { "" };
        format!("{expected}{}", self.bottom(given).map_or(String::new(), |b| format!(", {}", b.said())))
    }
}

/// What was found, or `None` where it could not be, unless the budget is why: then that is what the chase has to say.
fn unless_refused<T>(found: Result<T, String>) -> Result<Option<T>, String> {
    match found { Ok(found) => Ok(Some(found)), Err(why) if why.starts_with(super::TOO_FAR) => Err(why), Err(_) => Ok(None) }
}

/// The value that `c` has in `bits`, which are not none, and how many of its lowest bytes those are, where they are those.
fn taken(c: Constant, bits: u64) -> (Constant, Option<usize>) {
    let (first, last) = (bits.trailing_zeros(), 64 - bits.leading_zeros());
    let part = Constant { value: (c.value & bits) >> first, size: u64::from((last - first).div_ceil(8)).next_power_of_two(), ..c };
    (part, (bits == low(last) && last % 8 == 0).then_some(last as usize / 8))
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
    /// The program's nearest function, else the instruction's own.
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
        match self.line.as_ref().and_then(crate::explain::frame_loc) { Some(at) => format!(" at {at}"), None => format!(" in {}", self.nearest) }
    }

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

/// Whether a source file is the Rust distribution's or a dependency's, and not the program's.
fn of_a_library(file: &str) -> bool { ["/rustc/", "/rustlib/", "/.cargo/registry/", "/.cargo/git/"].iter().any(|dir| file.contains(dir)) }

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
    if t.inputs.is_empty() && t.compared.is_empty() && slice::constants(steps, t).is_empty() { Address::Literal } else { Address::Table }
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

impl Exec {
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
            let Some(live) = slice::stored(&w.steps[w.at(p.k)], p.addr, p.size) else { return Ok(Turn::End) };
            seed = Some(live);
        }
        // A byte read from a table can be a character whatever its type is; `held_entry` says whether the table is one of digits.
        let lone = p.read && f.what == What::Number && f.size() == 1 && f.bytes[0].is_ascii_digit();
        if let Some((num, place)) = if lone { self.spelled(seen)? } else { f.digit() } {
            let held = match seed { Some(live) => self.held_character(&mut w, p.k, live, &num, place)?, None => self.held_entry(&mut w, p.k, p.addr, &num, place)?.map(|h| (h, p.k)) };
            if let Some((next, live, at)) = held.and_then(|(h, at)| h.seed(&w.steps, &num).map(|(next, live)| (next, live, at))) {
                let at = self.place(&w, at)?;
                line(out, format_args!("retrace:   {} was written as text{}", num.text(), at.within("in")))?;
                let lines = at.line.iter().cloned().collect();
                self.step(went, "formatted", vec![("value", J::Str(num.text()))], &w, &at, lines);
                let bits = w.steps[next].x[match live.reg { crate::a64::Reg::X(r) => usize::from(r), crate::a64::Reg::V(_) => return Ok(Turn::End) }] >> (8 * live.lo);
                // What the assert expected of a lone character is a character, and not a number.
                let expected = f.expected.filter(|_| f.is_text());
                *f = Followed { expected, ..Followed::held(&num, &bits.to_le_bytes()[..(live.hi - live.lo) as usize]) };
                (end, seed) = (w.k(next), Some(live));
            }
        }
        let Some(live) = seed else { return self.read_from_nowhere(&mut w, p, f, went, out) };
        let s = match self.settle(&mut w, end, live, f) {
            Ok(s) => s,
            // Its searches are what can find the budget spent.
            Err(e) if e.starts_with(super::TOO_FAR) => return self.stop(went, e, None, out),
            Err(e) => return Err(e),
        };
        self.tell(w, end, s, f, went, out)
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
    /// byte of text; and where a pointer led to the memory, what it holds is not explained, as it never was.
    fn read_from_nowhere<W: Write>(&mut self, w: &mut Window, p: Point, f: &Followed, went: &mut Went, out: &mut W) -> Result<Turn, String> {
        let (address, what) = self.address(w, p.k)?;
        match what {
            Address::Table => self.say(w, p.k, "table", Some(&address.bases), f, went, out),
            Address::Literal if !f.is_text() => self.say(w, p.k, "constant", Some(&address.bases), f, went, out),
            // Where the window could not be made long enough to tell, that is said.
            _ => match w.short.take() { Some(why) => self.stop(went, why, None, out), None => Ok(Turn::End) },
        }
    }

    /// Say what the settled trace `s` of the value, in a register just before the step at `end`, was made of.
    fn tell<W: Write>(&mut self, mut w: Window, end: u64, s: Settled, f: &mut Followed, went: &mut Went, out: &mut W) -> Result<Turn, String> {
        if let Some(i) = s.table { return self.say(&w, w.k(i), "table", s.bases.get(&i), f, went, out); }
        if s.shared { return self.stop(went, "it shares a byte with another value".into(), None, out); }
        let read = bytes_read(f, &s.constants, &s.bases);
        let made = made::judge(&s.trace, &s.inputs, if read.is_empty() { &s.constants } else { &read }, &f.value(), f.expected.as_ref());
        let computing = slice::arithmetic(&w.steps, &s.trace);
        // A constant that nothing computed with is the value's, which can be a part of it. And a float is its input when the bits are the same.
        let copied = |g: &Given| g.bytes == f.bytes || computing.is_empty() && matches!(g.source, Source::Constant { .. });
        let made = match made {
            Made::From(g) if copied(&g) => match g.source { Source::Memory(i) => Made::Same(i), Source::Constant { at } => Made::Constant { at: Some(at) } },
            made => made,
        };
        if read.is_empty() && by_branches(f, &made) {
            let at = self.made_at(&w, &s, &computing)?;
            return self.stop(went, format!("it was decided by which branches ran,{}", at.at()), Some((&w, &at)), out);
        }
        match made {
            Made::Constant { at } => {
                // With no constant that it is, it is what the last step that computed made of them; or a zero above what a step copied or loaded, or the zero
                // register's, where it was stored.
                let k = at.or_else(|| computing.first().or(s.trace.cleared.first()).copied()).map_or(end.min(w.k(w.steps.len() - 1)), |i| w.k(i));
                self.say(&w, k, "constant", at.and_then(|i| s.bases.get(&i)), f, went, out)
            }
            Made::Same(input) => {
                if went.quiet >= CHASE_HOPS { return self.stop(went, format!("it was copied more than {CHASE_HOPS} times"), None, out); }
                went.quiet += 1;
                let bytes = s.inputs.iter().find(|(i, _)| *i == input).map(|(_, b)| b.clone()).unwrap_or_default();
                if !f.is_text() { *f = Followed { expected: f.expected, of_text: f.of_text, ..Followed::number(bytes, f.signed, f.what == What::Float) }; }
                // Of a character held in more bytes than it has, the first is the byte that is followed.
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: input.addr, size: if f.is_text() { f.size() } else { input.size } })
            }
            Made::Parsed { text, addr } => {
                let at = self.made_at(&w, &s, &computing)?;
                line(out, format_args!("retrace:   parsed from the text {text:?}{}", at.within("in")))?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "parsed", vec![("text", J::Str(text.clone())), ("address", hex(addr))], &w, &at, lines);
                let Some((i, num, place)) = made::digit_to_follow(text.as_bytes(), made::byte_to_follow(&text, f.expected.as_ref())) else { return Ok(Turn::End) };
                let byte = addr + i as u64;
                let Some((input, _)) = s.inputs.iter().find(|(i, _)| i.addr <= byte && byte < i.addr + i.size) else { return Ok(Turn::End) };
                *f = Followed { expected: f.expected, ..Followed::byte(text.as_bytes()[i], Some((num, place))) };
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: byte, size: 1 })
            }
            Made::From(given) => {
                if let Some(end) = self.one_more(went, out)? { return Ok(end); }
                let trail = if s.through.len() == s.trace.inputs.len() { s.trace.trail.clone() }
                            else { s.trace.trail.iter().copied().filter(|&i| slice::came_from(&w.steps, i, &s.trace.parts, &s.through)).collect() };
                let constant = matches!(given.source, Source::Constant { .. });
                let changed = slice::changed_at(&w.steps, &trail, &s.trace.parts, made::le(&given.bytes).unwrap_or(0), f.word(), f.bytes.len() as u64, constant);
                let at = match changed { Some(i) => { let k = w.k(i); self.place(&w, k)? } None => self.made_at(&w, &s, &computing)? };
                let notes = s.notes(&given);
                line(out, format_args!("retrace:   {} was computed from {}{notes}{}{}", f.shown, given.shown, if notes.is_empty() { "" } else { "," }, at.at()))?;
                self.under(&w, &at, out)?;
                let input = self.input(&w, &s, &given)?.1;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "computed", vec![("value", J::Str(f.shown.clone())), ("inputs", J::Arr(vec![input]))], &w, &at, lines);
                let Source::Memory(input) = given.source else { return Ok(Turn::End) };
                // The input was right and the value is wrong: this is where it went wrong, and what made the input is not the answer.
                if given.expected { return Ok(Turn::End); }
                *f = if f.is_text() && given.bytes.len() == 1 { Followed::byte(given.bytes[0], None) } else { Followed::number(given.bytes, f.signed, input.float) };
                Ok(Turn::On { n: w.n, k: w.k(input.at), addr: input.addr, size: input.size })
            }
            Made::Several(givens) => {
                if let Some(end) = self.one_more(went, out)? { return Ok(end); }
                let at = self.made_at(&w, &s, &computing)?;
                line(out, format_args!("retrace:   {} was computed from {} values{}:", f.shown, givens.len(), at.at()))?;
                let mut inputs = Vec::new();
                for (i, given) in givens.iter().enumerate() {
                    if i == INPUTS_SHOWN { line(out, format_args!("retrace:     and {} more", givens.len() - INPUTS_SHOWN))?; }
                    let (said, input) = self.input(&w, &s, given)?;
                    if i < INPUTS_SHOWN { line(out, format_args!("retrace:     {said}{}", s.notes(given)))?; }
                    inputs.push(input);
                }
                self.under(&w, &at, out)?;
                let lines = self.lines(&w, &s, &computing, &at);
                self.step(went, "computed", vec![("value", J::Str(f.shown.clone())), ("inputs", J::Arr(inputs))], &w, &at, lines);
                Ok(Turn::End)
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

    /// The answer: the value is in the code, a `kind` ("constant" or "table"), and the function that has it is named and no line of its own. The step at `k` made it, or
    /// read it at an address that the steps `bases` made.
    #[allow(clippy::too_many_arguments)]
    fn say<W: Write>(&mut self, w: &Window, k: u64, kind: &str, bases: Option<&Vec<usize>>, f: &Followed, went: &mut Went, out: &mut W) -> Result<Turn, String> {
        let home = self.home(w, k, bases)?;
        let (said, within) = match (kind, home.of.is_some()) {
            ("table", true) => ("was read from a table", "in the code of"),
            ("table", false) => ("was read from a table", "in"),
            (_, true) => ("is a constant", "in the code of"),
            (_, false) => ("is a constant,", "read in"),
        };
        line(out, format_args!("retrace:   {} {said}{}", f.shown, home.place().within(within)))?;
        self.under(w, &home.read, out)?;
        let lines = home.place().line.iter().cloned().collect();
        let mut fields = vec![("value", J::Str(f.shown.clone()))];
        fields.extend(home.fields());
        self.step(went, kind, fields, w, &home.read, lines);
        Ok(Turn::End)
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
    fn whereabouts(&self, w: &Window, at: &Place) -> Vec<(&'static str, J)> {
        let mut v = vec![("position", J::Arr(vec![J::UInt(w.n as u64), J::UInt(at.k)])), ("thread", J::UInt(u64::from(w.thread)))];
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

    /// An input as the text lists it and as the JSON does.
    fn input(&mut self, w: &Window, s: &Settled, given: &Given) -> Result<(String, J), String> {
        let mut v = vec![("value", J::Str(given.shown.clone())), ("expected", J::Bool(given.expected))];
        if let Some(b) = s.bottom(given) { v.push(("of", J::Obj(vec![("value", J::Str(b.value.clone())), ("size", J::UInt(b.size))]))); }
        match given.source {
            Source::Memory(i) => {
                v.splice(0..0, [("address", hex(i.addr)), ("size", J::UInt(i.size))]);
                Ok((format!("{} ({} bytes at {:#x})", given.shown, i.size, i.addr), J::Obj(v)))
            }
            Source::Constant { at } => {
                let home = self.home(w, w.k(at), s.bases.get(&at))?;
                v.insert(0, ("constant", J::Bool(true)));
                v.extend(home.fields());
                Ok((format!("{}, a constant{}", given.shown, home.place().within(if home.of.is_some() { "in the code of" } else { "read in" })), J::Obj(v)))
            }
        }
    }

    /// Where the value was made: at its `maker`; else at the last step that computed, which every other one leads to; else, for a value put together of parts
    /// of memory and not computed, where it was read whole.
    fn made_at(&mut self, w: &Window, s: &Settled, computing: &[usize]) -> Result<Place, String> {
        let i = slice::maker(&w.steps, &s.trace).or(computing.first().copied()).unwrap_or(s.trace.from.min(w.steps.len() - 1));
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
    /// `at`, which the text names. The steps beside the value, which made a number it was computed with, are not among them.
    fn lines(&self, w: &Window, s: &Settled, computing: &[usize], at: &Place) -> Vec<J> {
        let own = self.own_lines(w, computing);
        let mut found: Vec<(u64, J)> = at.line.iter().map(|l| (at.k, l.clone())).collect();
        for &i in computing {
            if found.len() >= LINES_MAX { break; }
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
    fn address(&mut self, w: &mut Window, load: u64) -> Result<(Trace, Address), String> {
        let step = &w.steps[w.at(load)];
        let name = self.pc_name(w.n, step.pc);
        let (end, seed) = match name.function.as_deref().filter(|f| copies_a_block(f)).zip(name.offset) {
            None => (load, address_seed(step)),
            Some((_, offset)) => {
                let start = step.pc - offset;
                loop {
                    if let Some(i) = (0..=w.at(load)).rev().find(|&i| w.steps[i].pc == start) { break (w.k(i), vec![Live { reg: crate::a64::Reg::X(1), lo: 0, hi: 8 }]); }
                    let more = if w.k0 == 0 { Err(None) } else { self.grow_window(w.n, w.thread, &mut w.k0, &mut w.steps).map_err(Some) };
                    if let Err(why) = more {
                        w.short = why.or(w.short.take());
                        return Ok((trace_back(&w.steps, 0, &[]), Address::Pointer));
                    }
                }
            }
        };
        let t = self.trace(w, end, &seed)?;
        let what = address_of_what(&w.steps, &t);
        Ok((t, what))
    }

    /// Whether nothing wrote the `size` bytes at `addr` before the step at `k`, so that they are as the program was loaded. The program's own `__TEXT` is
    /// never written; anything else is searched, in pieces a watchpoint can hold.
    fn unwritten(&mut self, w: &mut Window, k: u64, addr: u64, size: u64) -> Result<bool, String> {
        if let Some(&known) = w.unwritten.get(&(addr, size)) { return Ok(known); }
        let text = self.syms_at(w.n).exe().map_or(0, |t| t.text_end());
        let mut unwritten = true;
        let mut at = addr;
        while unwritten && at < addr + size && !(retrace_core::EXE_BASE..text).contains(&at) {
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

    /// The last write to the value `f`, which the instruction at `(n, k)` read in `size` bytes at `addr`, and how many of them were looked for. A load can
    /// read more than the variable, and the last write to what lies beside it did not write the value: a store that does not cover the bytes looked for
    /// is passed over for the last one to fewer of them, as long as those hold the value.
    pub(super) fn wrote(&mut self, n: usize, k: u64, addr: u64, size: u64, f: &mut Followed) -> Result<(J, u64), String> {
        let sizes = f.sizes(size);
        let mut refused = None;
        for &size in &sizes {
            let found = match self.written_before(n, k, addr, size) {
                Ok(found) => found,
                // The budget is the reason there is, whatever a search before this one found.
                Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                Err(why) => { refused.get_or_insert(why); continue }
            };
            let whole = match crate::explain::get_str(&found, "kind") {
                Some("store") => self.covers(addr, size)?,
                // How much a system call wrote is not known here: it wrote the value when the fewest bytes that hold it have the same last write.
                Some(_) => match sizes.last() {
                    Some(&least) if least < size => match self.written_before(n, k, addr, least) {
                        Ok(l) => position_of(&l) == position_of(&found),
                        Err(why) if why.starts_with(super::TOO_FAR) => return Err(why),
                        Err(_) => false,
                    },
                    _ => true,
                },
                None => true,
            };
            if whole { f.narrowed(size); return self.holds(&found, &f.bytes).map(|()| (found, size)); }
            refused = Some("the store does not cover the value".into());
        }
        Err(refused.unwrap_or_else(|| format!("it is {size} bytes long, and a write is looked for by 1, 2, 4 or 8")))
    }

    /// Whether the instruction at the cursor, a store, writes all of the `size` bytes at `addr`. One that `decode` does not know is taken to: the chase
    /// from it stops there and says so.
    pub(super) fn covers(&mut self, addr: u64, size: u64) -> Result<bool, String> {
        let t = self.sess().current_thread();
        let (step, word) = self.step_here(t)?;
        let step = Step { word: word.unwrap_or(0), ..step };
        Ok(!matches!(crate::a64::decode(step.word), crate::a64::Insn::Store { .. }) || slice::stored(&step, addr, size).is_some())
    }

    /// Where the number `n` was held, whose digit at `place` the store at `end` wrote from `live`, and the step that made the character. A character that the
    /// store had from a table is not among them: the copies end at the table, which `held_entry` is asked about.
    fn held_character(&mut self, w: &mut Window, end: u64, live: Live, n: &Num, place: u32) -> Result<Option<(Held, u64)>, String> {
        let t = self.trace(w, end, &[live])?;
        Ok(slice::held(&w.steps, &t, n, place, Of::Character).map(|held| (held, w.k(slice::maker(&w.steps, &t).unwrap_or(t.from)))))
    }

    /// Where the number `n` was held, whose digit at `place` the load at `load` read at `addr`, when that is an entry of a table of digits in the code. The
    /// table's own bytes say what it is a table of, and `held` whether the code has its address.
    fn held_entry(&mut self, w: &mut Window, load: u64, addr: u64, n: &Num, place: u32) -> Result<Option<Held>, String> {
        let seed = address_seed(&w.steps[w.at(load)]);
        let t = self.trace(w, load, &seed)?;
        self.reseek(w.n, load)?;
        let sess = self.sess();
        let of = slice::table_of(&mut |va, len| sess.read_mem(va, len), addr, n, place);
        Ok(of.and_then(|of| slice::held(&w.steps, &t, n, place, of)))
    }

    /// Whether the word of `size` bytes at `addr`, of which `bits` are followed, is known to have been one number just before `(n, k)`, and not several values
    /// side by side: one instruction computed all of it, or it was made longer from no more than those bits. A constant is one in code that was not optimised,
    /// where each member of a struct is stored by itself. A word that was copied is what it was copied from. An error where the budget refused to look: that
    /// says nothing of the word.
    pub(super) fn was_a_number(&mut self, (mut n, mut k): (usize, u64), (mut addr, mut size): (u64, u64), mut bits: u64) -> Result<bool, String> {
        for _ in 0..CHASE_HOPS {
            let Some(found) = unless_refused(self.written_before(n, k, addr, size))? else { break };
            let (Some("store"), Some((at, last)), Some(thread)) = (crate::explain::get_str(&found, "kind"), position_of(&found), crate::explain::get_u64(&found, "thread")) else { break };
            (n, k) = (at as usize, last);
            let mut w = Window { n, thread: thread as u32, k0: 0, steps: Vec::new(), short: None, unwritten: HashMap::new() };
            let Some((k0, steps)) = unless_refused(self.chase_window(n, k, w.thread))? else { break };
            (w.k0, w.steps) = (k0, steps);
            let Some(Live { reg: crate::a64::Reg::X(reg), lo, .. }) = slice::stored(&w.steps[w.at(k)], addr, size) else { break };
            // All of it is 0, whatever it holds.
            if reg == 31 { return Ok(true); }
            let [word, part] = [low(8 * size as u32), bits].map(|b| b << (8 * lo));
            let traced = self.trace_by(&mut w, k, |steps, end| trace_bits(steps, end, reg, word))?;
            // A window that could not be made long enough has the reason.
            if traced.end != End::Done { return unless_refused(w.short.map_or(Ok(false), Err)).map(|_| false); }
            match slice::whole(&w.steps, w.at(k), reg, word, part, &|i| !self.is_rust(n, w.steps[i].pc)) {
                Whole::Number => return Ok(true),
                Whole::Constant(i) => return Ok(self.optimised(w.steps[i].pc) == Some(false)),
                Whole::Copied(of) => (k, addr, size, bits) = (w.k(of.input.at), of.addr, of.size, of.bits as u64),
                Whole::Unknown => break,
            }
        }
        Ok(false)
    }

    /// Whether the instruction at `pc`, run after `n` landmarks, is of Rust, which has no member of a struct that is less than a byte: bits taken out of one are
    /// the program's arithmetic. By the file its line is in, or its function's symbol where it has no line.
    fn is_rust(&self, n: usize, pc: u64) -> bool {
        match self.source_lines(&[pc]).0.first() {
            Some(Some((file, _))) => file.ends_with(".rs"),
            _ => self.syms_at(n).resolve(pc).is_some_and(|(raw, _)| crate::demangle::is_rust(raw)),
        }
    }

    /// Make the inputs of `trace` that are less than their load read what they are of: all of the word where that was one number (a sum that was made shorter by
    /// `as u16`), and otherwise the part. `false` where a part shares a byte with bits that can be another value's. The parts that are the lowest bytes of their
    /// word go to `bottoms`, with its size.
    fn uncut(&mut self, w: &mut Window, trace: &mut Trace, bottoms: &mut Vec<(Input, u64)>) -> Result<bool, String> {
        let mut looked = 0;
        for part in std::mem::take(&mut trace.cut) {
            let Part { input, .. } = part;
            // A block that is copied by a SIMD&FP register is not a word: that is what a general register had of it, or else the input itself.
            let (addr, size) = if part.size <= 8 { (part.addr, part.size) } else { slice::word_of(&w.steps, trace, &part).unwrap_or((input.addr, input.size)) };
            let bits = part.bits >> (8 * (input.addr - part.addr)); // from the input's first
            let apart = bits == u128::MAX >> (128 - 8 * input.size) || self.is_rust(w.n, w.steps[input.at].pc);
            if apart && input.size == size { continue; }
            if size > 8 { return Ok(false); }
            let bits = bits << (8 * (input.addr - addr));
            // A register that arithmetic read as a float has one, whichever bits of it are followed: the sign of `copysign`.
            let number = input.float || looked < CUT_MAX && { looked += 1; self.was_a_number((w.n, w.k(input.at)), (addr, size), bits as u64)? };
            if !number && !apart { return Ok(false); }
            if number { for have in trace.inputs.iter_mut().filter(|have| **have == input) { (have.addr, have.size) = (addr, size); } }
            else if input.addr == addr { bottoms.push((input, size)); }
        }
        let mut seen = std::collections::HashSet::new();
        trace.inputs.retain(|i| seen.insert((i.addr, i.size)));
        Ok(true)
    }

    /// The part of constant `c` that the value was made of, where the code can have put several values in it: 500 of the 0x601f4 that is a struct of two. `None`
    /// where it shares a byte with bits that can be another value's. With it, how many of the lowest bytes of `c` it is, where it is those.
    fn part_of(&self, w: &Window, trace: &Trace, c: Constant) -> Option<(Constant, Option<usize>)> {
        let word = low(8 * c.size as u32);
        // What an instruction set in its place (`orr w8, w8, #0x50`) is the part already, and not all that is in the register.
        let whole = !c.float && slice::result(&w.steps, c.at).is_some_and(|v| v & word == c.value);
        let Some(part) = trace.parts.get(&c.at).map(|p| p & word).filter(|&p| p != 0 && whole) else { return Some((c, None)) };
        let first = part.trailing_zeros();
        if c.value & !part == 0 && first == 0 { return Some((c, None)); }
        let pc = w.steps[c.at].pc;
        let bytes = (0..8).map(|b| 0xff << (8 * b)).filter(|b| part & b != 0).sum::<u64>();
        let rust = self.is_rust(w.n, pc);
        // It was put beside others on its way, and is a member of a struct or, but for Rust, of a bitfield.
        if (part == bytes || !rust) && !trace.packed.is_empty() { return Some(taken(c, part)); }
        if self.optimised(pc) == Some(false) { return Some((c, None)); }
        (part == bytes || rust).then(|| taken(c, bytes))
    }

    /// Trace `live` back from just before the step at `end`, and settle each input: read what its load read; take memory that nothing wrote at an address
    /// from the code for the constant it is; and put in the place of an entry of a table the trace of its index, which chose it.
    fn settle(&mut self, w: &mut Window, end: u64, live: Live, f: &Followed) -> Result<Settled, String> {
        'longer: loop {
            let mut trace = self.trace(w, end, &[live])?;
            let mut s = Settled { inputs: vec![], constants: vec![], bottoms: vec![], through: vec![], table: None, bases: HashMap::new(), shared: false, trace: trace.clone() };
            if trace.end != End::Done { return Ok(s); }
            let mut bottoms = Vec::new();
            if !self.uncut(w, &mut trace, &mut bottoms)? { return Ok(Settled { shared: true, ..s }); }
            let k0 = w.k0;
            let alone = trace.inputs.len() == 1;
            let mut todo = trace.inputs.clone();
            let mut seen: Vec<Input> = todo.clone();
            let (mut memory, mut literals, mut entries) = (Vec::new(), Vec::new(), Vec::new());
            while let Some(input) = todo.pop() {
                let load = w.k(input.at);
                let (mut address, what) = self.address(w, load)?;
                // The indices of `trace` are those of the window it was made over.
                if w.k0 != k0 { continue 'longer; }
                if what == Address::Pointer || !self.unwritten(w, load, input.addr, input.size)? { memory.push(input); continue; }
                if what == Address::Literal && input.size <= 8 { s.bases.insert(input.at, address.bases); literals.push(input); continue; }
                if what == Address::Literal { memory.push(input); continue; }
                if alone {
                    let bytes = self.read_there(w, &[(load, input.addr, input.size)])?.remove(0);
                    // The value is the entry, by its bits: the table is the answer, and its index is not followed.
                    if matches!(made::judge(&trace, &[(Input { float: false, ..input }, bytes)], &[], &f.value(), None), Made::Same(_)) {
                        s.table = Some(input.at);
                        s.bases.insert(input.at, address.bases);
                        return Ok(s);
                    }
                }
                if !self.uncut(w, &mut address, &mut bottoms)? { return Ok(Settled { shared: true, ..s }); }
                entries.push((input, address.inputs.clone()));
                for (i, bits) in address.parts { *trace.parts.entry(i).or_insert(0) |= bits; }
                for i in address.inputs { if !seen.contains(&i) { seen.push(i); todo.push(i); } }
                for (all, more) in [(&mut trace.trail, address.trail), (&mut trace.bases, address.bases), (&mut trace.others, address.others), (&mut trace.compared, address.compared), (&mut trace.zeros, address.zeros)] {
                    for i in more { if !all.contains(&i) { all.push(i); } }
                    all.sort_unstable_by(|a, b| b.cmp(a));
                }
            }
            memory.sort_by_key(|i| (i.at, i.addr));
            bottoms.retain(|(i, _)| memory.contains(i) || literals.contains(i));
            let reads: Vec<(u64, u64, u64)> = memory.iter().chain(&literals).map(|i| (i, i.size)).chain(bottoms.iter().map(|(i, size)| (i, *size))).map(|(i, size)| (w.k(i.at), i.addr, size)).collect();
            let mut bytes = self.read_there(w, &reads)?;
            for ((i, _), word) in bottoms.iter().zip(bytes.split_off(memory.len() + literals.len())) {
                let source = if literals.contains(i) { Source::Constant { at: i.at } } else { Source::Memory(*i) };
                s.bottoms.extend(Bottom::new(&word, i.size as usize, f.signed).map(|b| (source, b)));
            }
            for c in slice::constants(&w.steps, &trace) {
                let Some((part, lowest)) = self.part_of(w, &trace, c) else { return Ok(Settled { shared: true, ..s }) };
                s.constants.push(part);
                let word = &c.value.to_le_bytes()[..c.size as usize];
                s.bottoms.extend(lowest.and_then(|low| Bottom::new(word, low, f.signed)).map(|b| (Source::Constant { at: c.at }, b)));
            }
            for (i, b) in literals.iter().zip(bytes.split_off(memory.len())) {
                s.constants.push(Constant { at: i.at, value: made::le(&b).unwrap_or(0), size: i.size, float: i.float });
            }
            if let (true, Some(at)) = (s.constants.is_empty(), slice::literal(&w.steps, &trace)) {
                s.constants.push(Constant { at, value: f.word(), size: f.size(), float: f.what == What::Float });
            }
            s.constants.sort_by_key(|c| c.at);
            // An entry whose index came from memory is on the way of that memory to the value.
            s.through = memory.clone();
            loop {
                let more: Vec<Input> = entries.iter().filter(|(e, from)| !s.through.contains(e) && from.iter().any(|i| s.through.contains(i))).map(|(e, _)| *e).collect();
                if more.is_empty() { break; }
                s.through.extend(more);
            }
            s.inputs = memory.into_iter().zip(bytes).collect();
            s.trace = trace;
            return Ok(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of `function` whose instruction the debug info gives `file` for.
    fn frame(function: &str, file: Option<&str>, library: Option<&str>) -> J {
        let mut v = vec![("function", J::Str(function.into())), ("file", file.map_or(J::Null, |f| J::Str(f.into())))];
        if let Some(l) = library { v.push(("library", J::Str(l.into()))); }
        J::Obj(v)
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
            assert!(!is("<u16>::from_str_radix", None) && !is("<[u8]>::to_vec", None) && !is("core::fmt::write", None), "by its name, where its file is not known");
            assert!(is("<app::Reply as core::fmt::Display>::fmt", Some(own)) && is("<app::Reply>::new", None));
            assert!(!programs(&frame("write", of_the_instruction, Some("libsystem_kernel.dylib")), Some(own)), "another image");
        }
        assert!(!programs(&J::Obj(vec![("function", J::Null)]), Some(own)), "no symbol");
    }

    /// The letter of a capital was read from the program's data, by a load, and the mask beside it was not.
    #[test]
    fn of_the_constants_of_a_byte_of_text_the_bytes_that_were_read_are_what_it_was_made_of() {
        let constant = |at, value, size| Constant { at, value, size, float: false };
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
        let constant = |v: u32| of(Source::Constant { at: 0 }, &v.to_le_bytes());
        let memory = || of(Source::Memory(Input { addr: 0x9000, size: 1, at: 0, float: false }), &[5]);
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
            let f = Followed::held(&num, bytes);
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
        let of = |ty: &str, bytes: &[u8]| Followed::operand(ty, bytes.to_vec(), None).sizes(bytes.len() as u64);
        assert_eq!(of("u64", &[201, 0, 0, 0, 0, 0, 0, 0]), [8, 4, 2, 1]);
        assert_eq!(of("u64", &[201, 0, 0, 0, 1, 0, 0, 0]), [8], "it needs them all");
        assert_eq!(of("u64", &[0, 1, 0, 0, 0, 0, 0, 0]), [8, 4, 2]);
        assert_eq!(of("i32", &[0xfb, 255, 255, 255]), [4, 2, 1], "-5 in every width");
        assert_eq!(of("i32", &[201, 0, 0, 0]), [4, 2], "201 is no i8");
        assert_eq!(of("f64", &[0, 0, 0, 0, 0, 0, 0x1c, 0x40]), [8], "a float is its bits");
        let mut f = Followed::operand("u64", vec![201, 0, 0, 0, 0, 0, 0, 0], None);
        f.narrowed(4);
        assert_eq!((f.bytes.as_slice(), f.ty.as_str(), f.shown.as_str()), (&[201u8, 0, 0, 0][..], "u32", "201"));
    }

    /// Four bytes that one constant fills: only what starts at its first byte, and is whole bytes, is the bottom of it.
    #[test]
    fn a_part_of_a_constant_is_its_lowest_bytes_only_where_it_starts_there() {
        let c = Constant { at: 3, value: 0x0b04_07e9, size: 4, float: false };
        let of = |bits| { let (part, lowest) = taken(c, bits); (part.value, part.size, lowest) };
        assert_eq!([of(0xff), of(0xffff), of(0xff_ffff)], [(0xe9, 1, Some(1)), (0x7e9, 2, Some(2)), (0x4_07e9, 4, Some(3))]);
        assert_eq!([of(0xff00), of(0xff_0000), of(0xffff_0000)], [(7, 1, None), (4, 1, None), (0xb04, 2, None)]);
        assert_eq!([of(0xf), of(0xff_00ff)], [(9, 1, None), (0x4_00e9, 4, None)], "a member of a bitfield, and two bytes that are not beside each other");
    }
}
