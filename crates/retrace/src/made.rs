//! What a finished trace of a value means: the number it was made of, and where.
//!
//! `slice` traces a value backwards over the instructions that ran and lists what it found: memory it read, constants in the
//! code, steps it could not follow. This module judges that list. A value was copied from one input, computed from one or
//! several, parsed from text, a constant in the code, or its origin could not be followed and the answer says why. It never
//! calls two things the same because their values are equal: an answer may be "not known", but it is never a line the value did
//! not come from.

use crate::bits::low;
use crate::slice::{joined, Bits, Constant, End, Input, Trace};

/// A whole number as text has it: a sign and a magnitude that fits `u64`. Zero is never negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Num { pub neg: bool, pub abs: u64 }

impl Num {
    /// Whether the low `size` bytes of `v` are this number: a positive one as itself, a negative one by two's complement in that many
    /// bytes. A number that does not fit `size` bytes is not held by them.
    pub fn holds(&self, v: u64, size: u64) -> bool {
        size != 0 && size <= 8 && self.holds_bits(v, 8 * size as u32)
    }

    /// The same of the low `bits`, which are at least 1 and at most 64.
    pub fn holds_bits(&self, v: u64, bits: u32) -> bool {
        let mask = low(bits);
        if self.neg {
            self.abs <= (mask >> 1) + 1 && v & mask == self.abs.wrapping_neg() & mask
        } else {
            self.abs <= mask && v & mask == self.abs
        }
    }

    /// Whether it is the number that `show` shows as `168`, or as one of the two in `4294967266 (-30 as i32)`.
    pub fn is_shown(&self, shown: &str) -> bool {
        let own = if self.neg { -i128::from(self.abs) } else { self.abs.into() };
        shown.split(" (").take(2).filter_map(|n| n.split(' ').next()?.parse::<i128>().ok()).any(|n| n == own)
    }

    /// The integer in up to 8 little-endian bytes, by the rule that `show` shows it by.
    pub fn read(bytes: &[u8], signed: Option<bool>) -> Option<Num> {
        let v = le(bytes)?;
        let bits = 8 * bytes.len() as u32;
        let top = (v >> (bits - 1)) & 1 == 1;
        let neg = match signed { Some(s) => s && top, None => top && (bytes.len() == 4 || bytes.len() == 8) };
        Some(Num { neg, abs: if neg { (((v << (64 - bits)) as i64) >> (64 - bits)).unsigned_abs() } else { v } })
    }

    /// The number as decimal text.
    pub fn text(&self) -> String { format!("{}{}", if self.neg { "-" } else { "" }, self.abs) }
}

/// Where an input of a value came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Memory(Input),
    /// The constant that step `at` made, or the part of it from bit `first` up; and of one that it loaded, the bit of memory that it is from.
    Constant { at: usize, first: u64 },
    /// The number that was put together of several places in memory: the one of `Trace::joined` with this index.
    Joined(usize),
}

/// An input with what it held. `expected`: it equals the value the assert expected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Given { pub source: Source, pub bytes: Vec<u8>, pub shown: String, pub expected: bool }

/// What a word is called that may have been no number of the program's.
pub const LONGER: &str = "a longer value";

/// The word that an input is some `bits` of, as the program had it in a register or in its code. Whether it was one number that lost the others (`500 as u8`) or
/// a struct is not known, and not said. `value` is the word as a number, `all` its bits, and `size` its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Word { pub value: String, pub all: u64, pub size: u64, pub bits: Bits }

impl Word {
    /// `None` where the word is the same number as the part, which then is all there is to show. Where nothing says that they have a sign, the lowest 4 bytes of -2 in 8
    /// bytes are not the number: that can have been 18446744073709551614, and was never 4294967294.
    pub fn new(word: &[u8], bits: Bits, signed: Option<bool>, float: bool) -> Option<Word> {
        let (all, part) = (le(word)?, bits.from(le(word)?));
        let bytes = bits.first == 0 && bits.width.is_multiple_of(8);
        let same = part == all || signed.is_some() && bytes && Num::read(&part.to_le_bytes()[..bits.width as usize / 8], signed) == Num::read(word, signed);
        (!same || float).then(|| Word { value: show(word, signed, float, false), all, size: word.len() as u64, bits })
    }

    /// The number that its lowest `bits` are in a type of so many, with a sign or without, of which it has the same part. `None` where that has more bits, or all of them.
    pub fn in_a_type(&self, (bits, signed): (u32, bool)) -> Option<Word> {
        let there = self.bits.first + self.bits.width <= bits && u64::from(bits) <= 8 * self.size;
        there.then(|| Word::new(&self.all.to_le_bytes()[..bits as usize / 8], self.bits, Some(signed), false)).flatten()
    }

    /// `the low byte of 500`, `bits 16 to 23 of 3368601`.
    pub fn said(&self) -> String {
        let Bits { first, width } = self.bits;
        match (first, width) {
            (0, 8) => format!("the low byte of {}", self.value),
            (0, _) if width.is_multiple_of(8) => format!("the low {} bytes of {}", width / 8, self.value),
            (_, 1) => format!("bit {first} of {}", self.value),
            _ => format!("bits {first} to {} of {}", first + width - 1, self.value),
        }
    }

    /// The same where the word may have been no number of the program's, which is not to be named then: the low 2 bytes of a longer value.
    pub fn said_of_longer(&self) -> String { Word { value: LONGER.into(), ..self.clone() }.said() }

    /// Whether a constant of the code's, which this is a part of, can as well be several members of a struct or an array side by side, which the code has as one: 429496729600 is `0..100`, 50462983
    /// four bytes, and 70000 a 4464 and a 1. Only where the part is all of it but the zeros above can it not, and in one byte. Ones above it are
    /// no sign: 4294967290 is the colour 250, 255, 255 and 255 as well as -6. Code that isn't optimised is no exception. Apple clang 21.0.0 (-O0)
    /// and rustc 1.95.0 load a struct there and build only numbers by `mov` and `movk`, but rustc 1.100.0 builds a struct of three members so too.
    pub fn can_be_two(&self) -> bool { self.size > 1 && (self.bits.first > 0 || self.bits.from(self.all) != self.all) }

    /// The first and the last of the bits, where they are not the lowest bytes.
    pub fn range(&self) -> Option<(u32, u32)> {
        let Bits { first, width } = self.bits;
        (first != 0 || !width.is_multiple_of(8)).then_some((first, first + width - 1))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Made {
    /// The value itself is in the code: the step that makes it, `None` for the zero register.
    Constant { at: Option<usize> },
    /// The one input holds the value: nothing was computed.
    Same(Input),
    From(Given),
    /// The digits of `text` at `addr` spell the value.
    Parsed { text: String, addr: u64 },
    Several(Vec<Given>),
    Unfollowed(Why),
}

/// Why a value could not be followed to what made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// An instruction the trace does not follow; `float` when it is scalar floating point.
    Instruction { at: usize, float: bool },
    /// A select of two zero registers: its 0, 1 or -1 is the answer of a comparison.
    Comparison { at: usize },
    /// An address on the stack.
    StackAddress { at: usize },
    /// The window ended before every register was accounted for.
    Window,
    /// An instruction the trace does not follow may have made it, or have left it as it was.
    Unknown,
}

/// What is followed: a number, or one byte of text; and whether the number is signed, when that is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value { Number { num: Num, size: u64, signed: Option<bool> }, Byte(u8) }

/// Judge a finished trace of `value`. `inputs` are its memory inputs with the value of each (`Input::value`), in the order the caller wants
/// them listed; `constants` are the constants it reached, in running order; `expected` is the number the assert expected.
///
/// A memory input is what the value was computed from, and the constants beside it are not: a divisor or a mask is no input of the
/// number. Only a trace with no memory input has its constants as its inputs. A trace that did not end (`End::Window`) or ended at an
/// instruction that is not followed says so whatever it found, since what it found is not all there is.
pub fn judge(trace: &Trace, inputs: &[(Input, Vec<u8>)], constants: &[Constant], value: &Value, expected: Option<&Num>) -> Made {
    match &trace.end {
        End::Window(_) => return Made::Unfollowed(Why::Window),
        End::Unfollowed { at } => return Made::Unfollowed(Why::Instruction { at: *at, float: trace.float }),
        End::Unknown { .. } => return Made::Unfollowed(Why::Unknown),
        End::Done => {}
    }
    let (number, wide, signed, text_byte) = match value {
        Value::Number { num, size, signed } => (Some(num), *size > 1, *signed, false),
        Value::Byte(_) => (None, false, None, true),
    };
    // Whether an integer of `size` bytes is the number the assert expected. A byte of text is compared with no number, and nor is a byte beside a wider number,
    // which can be a character.
    let is_expected = |v: Option<u64>, bits: u32| number.is_some() && (bits > 8 || !wide) && expected.is_some_and(|e| v.is_some_and(|v| bits <= 64 && e.holds_bits(v, bits)));
    // The number that the assert expected has that number's sign.
    let sign = |expects: bool| expected.filter(|_| expects).map_or(signed, |e| Some(e.neg));
    let input_given = |(input, bytes): &(Input, Vec<u8>)| {
        let expected = !input.float && is_expected(le(bytes), input.width());
        Given { source: Source::Memory(*input), shown: show(bytes, sign(expected), input.float, text_byte), expected, bytes: bytes.clone() }
    };
    let constant_given = |c: &Constant| {
        let bytes = c.value.to_le_bytes()[..(c.size as usize).min(8)].to_vec();
        // A constant that can be a character (`'b'` for 98) is shown as one where the value traced is a byte of text.
        let shown_bytes = if text_byte && !c.float && c.value <= 0xff { &bytes[..1] } else { &bytes[..] };
        let first = c.place + c.of.map_or(0, |of| u64::from(of.bits.first));
        let expected = !c.float && is_expected(Some(c.value), 8 * c.size as u32);
        Given { source: Source::Constant { at: c.at, first }, shown: show(shown_bytes, sign(expected), c.float, text_byte), expected, bytes }
    };

    if !inputs.is_empty() {
        // What was made of a number of a text is not that text's.
        if let Some(num) = number.filter(|_| trace.numbers.is_empty()) {
            if let Some((text, addr)) = parsed(inputs, num) { return Made::Parsed { text, addr }; }
        }
        return match inputs {
            [(input, bytes)] if holds_input(value, input, bytes) && !signed_by_another(trace, value, input) => Made::Same(*input),
            [one] => Made::From(input_given(one)),
            many => Made::Several(many.iter().map(input_given).collect()),
        };
    }
    // No memory input. A value that came from the stack pointer or a flag is not made of constants, whatever else it was made of.
    if let Some(&at) = trace.others.first() {
        return Made::Unfollowed(if trace.compared.contains(&at) { Why::Comparison { at } } else { Why::StackAddress { at } });
    }
    match constants {
        [] if is_zero(value) => Made::Constant { at: None },
        // Nothing the trace lists made it: an address from the code, or a vector literal. Say where the trace last was.
        [] => match trace.trail.first().into_iter().chain(trace.bases.first()).max() {
            Some(&at) => Made::Unfollowed(Why::Instruction { at, float: false }),
            None => Made::Unfollowed(Why::Window),
        },
        [one] if !one.float && holds_constant(value, one) => Made::Constant { at: Some(one.at) },
        [one] => Made::From(constant_given(one)),
        many => Made::Several(many.iter().map(constant_given).collect()),
    }
}

fn is_zero(value: &Value) -> bool {
    match value { Value::Number { num, .. } => num.abs == 0, Value::Byte(b) => *b == 0 }
}

/// Whether an input is the value: a number as an integer of its width; a byte as that byte, or as a wider integer that is no more than it,
/// which is how a `char` or a two-byte character holds one.
fn holds_input(value: &Value, input: &Input, bytes: &[u8]) -> bool {
    match value {
        Value::Number { num, .. } => !input.float && le(bytes).is_some_and(|v| num.holds_bits(v, input.width())),
        Value::Byte(b) => !input.float && le(bytes) == Some(u64::from(*b)),
    }
}

/// Whether a number below 0 is in fewer bits than its own and was computed. They are it where an instruction extended their sign, which hands them on. After a
/// computation that they can be read as it is no reason: `x % 8` negates the last bits of `-x`, and those of `x` can look the same.
fn signed_by_another(trace: &Trace, value: &Value, input: &Input) -> bool {
    matches!(value, Value::Number { num, size, .. } if num.neg && u64::from(input.width()) < 8 * size) && trace.trail.iter().any(|i| !trace.kept.contains(i))
}

/// A constant is a whole register, so one that makes a byte of text (`movz w9, #0x62`) is 4 or 8 bytes wide: it is that byte when its value is.
fn holds_constant(value: &Value, c: &Constant) -> bool {
    match value {
        Value::Number { num, .. } => num.holds(c.value, c.size),
        Value::Byte(b) => c.value == u64::from(*b),
    }
}

/// Up to 8 bytes as a little-endian integer.
pub fn le(bytes: &[u8]) -> Option<u64> {
    (!bytes.is_empty() && bytes.len() <= 8).then(|| bytes.iter().rev().fold(0u64, |v, &b| (v << 8) | u64::from(b)))
}

/// The run of text among the inputs that spells `num`, and the address of its first byte. The inputs must be one contiguous run of
/// memory: text beside an unrelated input is a number computed from both, not a parse.
pub fn parsed(inputs: &[(Input, Vec<u8>)], num: &Num) -> Option<(String, u64)> {
    let runs = joined(&inputs.iter().map(|(i, _)| *i).collect::<Vec<_>>());
    let &[(start, len)] = runs.as_slice() else { return None };
    if len > 4096 { return None; }
    let mut text = vec![0u8; len as usize];
    for (input, bytes) in inputs {
        let at = (input.addr - start) as usize;
        let n = bytes.len().min(input.size as usize);
        text[at..at + n].copy_from_slice(&bytes[..n]);
    }
    (0..text.len()).find_map(|i| {
        let (from, to, found) = number_span(&text, i)?;
        (found == *num).then(|| (String::from_utf8_lossy(&text[from..to]).into_owned(), start + from as u64))
    })
}

/// How a value is shown. An integer by its sign; where nothing tells whether it has one and the top bit is set, as both: `4294967291 (-5 as i32)`. A float always with a decimal point. One byte of text as the string line of `chase` shows it, so the two agree on the same byte.
pub fn show(bytes: &[u8], signed: Option<bool>, float: bool, text_byte: bool) -> String {
    if text_byte && bytes.len() == 1 {
        let b = bytes[0];
        return if b.is_ascii() { format!("{:?}", b as char) } else { format!("{b:#04x}") };
    }
    if float && bytes.len() == 4 { return float_text(&format!("{:?}", f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))); }
    if float && bytes.len() == 8 {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(bytes);
        return float_text(&format!("{:?}", f64::from_le_bytes(raw)));
    }
    if let (None, Some(plain), Some(below)) = (signed, Num::read(bytes, Some(false)), Num::read(bytes, Some(true)).filter(|n| n.neg && bytes.len().is_power_of_two())) {
        return format!("{} ({} as i{})", plain.text(), below.text(), 8 * bytes.len());
    }
    // Wider than a register, or nothing: the bytes as one hexadecimal number, the last in memory first.
    Num::read(bytes, signed).map_or_else(|| format!("{:#x}", bytes.iter().rev().fold(0u128, |v, &b| (v << 8) | u128::from(b))), |n| n.text())
}

/// `value` of the JSON for a number that is shown as `shown`, and where the text has both readings the other one with its key: `as_signed`, or `as_unsigned` where the one below 0 comes first.
pub fn values(shown: &str) -> (&str, Option<(&'static str, &str)>) {
    let both = shown.split_once(" (").and_then(|(first, other)| {
        let (n, ty) = other.strip_suffix(')')?.split_once(" as ")?;
        let key = if ty.starts_with('i') && n.starts_with('-') { "as_signed" } else if ty.starts_with('u') && first.starts_with('-') { "as_unsigned" } else { return None };
        Some((first, Some((key, n))))
    });
    both.unwrap_or((shown, None))
}

/// A float's text with a decimal point: `7.0`, `1.0e21`. `NaN` and `inf` have none to give.
fn float_text(debug: &str) -> String {
    match debug.split_once('e') {
        Some((mantissa, exponent)) if !mantissa.contains('.') => format!("{mantissa}.0e{exponent}"),
        _ => debug.to_string(),
    }
}

/// The number the text spells around byte `i`, which must be a digit: where its text starts (at its `-` when it has a sign) and the
/// number.
///
/// `None` when the digits are next to a decimal point (`7.50`: neither 7 nor 50 is the number), or past `u64`. A `-` is a sign when
/// nothing alphanumeric comes before it (`-57` in `"id":"-57"`, not `5-3` or `x-5`).
pub fn digits_at(text: &[u8], i: usize) -> Option<(usize, Num)> {
    let (start, _, num) = number_span(text, i)?;
    Some((start, num))
}

/// `digits_at` with where the text ends too.
fn number_span(text: &[u8], i: usize) -> Option<(usize, usize, Num)> {
    if !text.get(i)?.is_ascii_digit() { return None; }
    let mut first = i;
    while first > 0 && text[first - 1].is_ascii_digit() { first -= 1; }
    let signed = first > 0 && text[first - 1] == b'-' && (first < 2 || !text[first - 2].is_ascii_alphanumeric() && text[first - 2] != b'.');
    let start = if signed { first - 1 } else { first };
    let (end, num) = number_from(text, start)?;
    Some((start, end, num))
}

/// The number whose text starts at `start`, which is its `-` or its first digit, and where that text ends.
fn number_from(text: &[u8], start: usize) -> Option<(usize, Num)> {
    let neg = *text.get(start)? == b'-';
    let first = start + usize::from(neg);
    if !text.get(first)?.is_ascii_digit() { return None; }
    // The text before it must not run into it: another digit would make it the tail of a longer number, a point a fraction.
    if start > 0 && (text[start - 1] == b'.' || text[start - 1].is_ascii_digit()) { return None; }
    let digits = text[first..].iter().take_while(|b| b.is_ascii_digit()).count();
    let end = first + digits;
    if digits > 20 || text.get(end) == Some(&b'.') { return None; }
    let abs = text[first..end].iter().try_fold(0u64, |v, &b| v.checked_mul(10)?.checked_add(u64::from(b - b'0')))?;
    Some((end, Num { neg: neg && abs != 0, abs }))
}

/// The number that byte `i` of `text` belongs to, the digit of it to follow, and that digit's place, counted from the number's last one. The digit is
/// byte `i` itself, or, where `i` is the number's sign, the first one: nothing makes a sign of the number's digits.
pub fn digit_to_follow(text: &[u8], i: usize) -> Option<(usize, Num, u32)> {
    let sign = text.get(i) == Some(&b'-') && digits_at(text, i + 1).is_some_and(|(start, _)| start == i);
    let digit = i + usize::from(sign);
    let (_, end, num) = number_span(text, digit)?;
    Some((digit, num, (end - 1 - digit) as u32))
}

/// The number that a byte is a digit of, and its place in it, counted from the number's last: `texts` are the memory around the byte where it lay on its way,
/// each with the byte's index. The longest run of digits says, as the byte may have been copied on alone or read while the number was being written; and
/// nothing does when two runs of that length differ.
pub fn longest_number(texts: &[(Vec<u8>, usize)]) -> Option<(Num, u32)> {
    let run = |(text, i): &(Vec<u8>, usize)| {
        let digits = |b: &&u8| b.is_ascii_digit();
        if text.get(*i).is_some_and(u8::is_ascii_digit) { text[..*i].iter().rev().take_while(digits).count() + text[*i..].iter().take_while(digits).count() } else { 0 }
    };
    let longest = texts.iter().map(run).max().filter(|&n| n > 0)?;
    let mut found = texts.iter().filter(|t| run(t) == longest).map(|(text, i)| digit_to_follow(text, *i).map(|(_, num, place)| (num, place)));
    let first = found.next()??;
    found.all(|other| other == Some(first)).then_some(first)
}

/// The number the right side of an assert has where the left side's digits are: the text of `right` that starts where the one
/// around byte `i` of `left` does. `7` against `x`, which has no digits there, gives `None`.
pub fn expected_in(left: &[u8], right: &[u8], i: usize) -> Option<Num> {
    let (start, _) = digits_at(left, i)?;
    number_from(right, start).map(|(_, num)| num)
}

/// Which byte of the text of a parsed number to follow: the first that differs from the expected number's text when both have the
/// same length, else the first.
pub fn byte_to_follow(text: &str, expected: Option<&Num>) -> usize {
    let Some(expected) = expected.map(Num::text) else { return 0 };
    if expected.len() != text.len() { return 0; }
    text.bytes().zip(expected.bytes()).position(|(a, b)| a != b).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bits 0 to 6 of 4294967295 are the same of the 255 that a `u8` has of it, and of the -1 of an `i8`. All of that is no part of it, and bits 6 to 9 are not in it.
    #[test]
    fn a_word_in_a_short_type_has_the_same_part() {
        let word = |first, width| Word::new(&[0xff; 4], Bits { first, width }, None, false).unwrap();
        let of = |first, width, ty| word(first, width).in_a_type(ty).map(|word| word.said());
        assert_eq!([of(0, 7, (8, false)), of(0, 7, (8, true)), of(4, 4, (8, false))], ["bits 0 to 6 of 255", "bits 0 to 6 of -1", "bits 4 to 7 of 255"].map(|said| Some(said.into())));
        assert_eq!([of(0, 8, (8, false)), of(6, 4, (8, false)), of(0, 7, (64, false))], [None, None, None]);
    }
    use crate::a64::Reg;
    use crate::explain::Step;
    use crate::slice::{constants, trace_back, Live};

    fn num(n: i64) -> Num { Num { neg: n < 0, abs: n.unsigned_abs() } }

    fn number(n: i64) -> Value { Value::Number { num: num(n), size: 4, signed: None } }

    fn input(addr: u64, size: u64, at: usize) -> Input { Input { addr, size, at, float: false, cut: None } }

    fn constant(at: usize, value: u64, size: u64) -> Constant { Constant { at, value, size, float: false, place: 0, of: None } }

    fn done() -> Trace {
        Trace {
            inputs: vec![], trail: vec![], bases: vec![], others: vec![], compared: vec![], zeros: vec![], cleared: vec![], float: false, seed: vec![], from: 0, asked: None, end: End::Done,
            parts: Default::default(), fixed: vec![], whole: vec![], packed: vec![], kept: vec![], joins: vec![], taken: vec![], passed: vec![], stays: vec![], sets: vec![], masks: vec![], aside: vec![], cut: vec![], joined: vec![], apart: Default::default(), memory: Default::default(), words: vec![], numbers: vec![], loads: vec![],
        }
    }

    /// An input with the bytes of an integer of `size` bytes.
    fn int(addr: u64, size: u64, at: usize, v: u64) -> (Input, Vec<u8>) { (input(addr, size, at), v.to_le_bytes()[..size as usize].to_vec()) }

    /// A one-byte input at `addr` holding `b`.
    fn byte(addr: u64, at: usize, b: u8) -> (Input, Vec<u8>) { (input(addr, 1, at), vec![b]) }

    fn given_memory(i: (Input, Vec<u8>), shown: &str, expected: bool) -> Given {
        Given { source: Source::Memory(i.0), bytes: i.1, shown: shown.to_string(), expected }
    }

    #[test]
    fn a_number_is_held_by_bytes_of_its_own_width() {
        assert!(num(201).holds(201, 4) && num(201).holds(0x1_0000_00c9, 4), "the low bytes only");
        assert!(!num(201).holds(201, 0) && !num(201).holds(201, 9) && !num(0).holds(0, 0));
        assert!(!num(300).holds(300, 1), "a number that does not fit is not held");
        assert!(num(-5).holds(0xffff_fffb, 4) && num(-5).holds(u64::MAX - 4, 8) && num(-5).holds(0xfb, 1));
        assert!(!num(-5).holds(5, 4) && !num(-5).holds(0xfb, 2), "two's complement in that many bytes");
        assert!(num(-128).holds(0x80, 1) && !num(-129).holds(0x7f, 1), "the most negative number of a width");
        assert!(num(0).holds(0, 1));
    }

    #[test]
    fn a_number_is_read_by_its_operands_sign_and_else_by_its_width() {
        let read = |v: u64, size: usize, signed| Num::read(&v.to_le_bytes()[..size], signed);
        assert_eq!([read(0xfb, 1, Some(true)), read(0xfb, 1, Some(false)), read(0xfb, 1, None)], [Some(num(-5)), Some(num(251)), Some(num(251))]);
        assert_eq!([read(0xfffb, 2, None), read(0xffff_fffb, 4, None), read(0xffff_fffb, 4, Some(false))], [Some(num(65531)), Some(num(-5)), Some(num(0xffff_fffb))]);
        assert_eq!(read(1 << 63, 8, None), Some(Num { neg: true, abs: 1 << 63 }));
        assert_eq!([read(7, 4, Some(true)), Num::read(&[], None), Num::read(&[1; 9], None)], [Some(num(7)), None, None]);
        assert_eq!([num(-5).text(), num(0).text(), num(201).text()], ["-5", "0", "201"]);
    }

    #[test]
    fn the_digit_of_a_number_to_follow_and_its_place() {
        assert_eq!(digit_to_follow(b"id 201", 3), Some((3, num(201), 2)));
        assert_eq!(digit_to_follow(b"id 201", 5), Some((5, num(201), 0)));
        assert_eq!(digit_to_follow(b"id -57", 3), Some((4, num(-57), 1)), "of a sign, the first digit");
        assert_eq!(digit_to_follow(b"id -57", 5), Some((5, num(-57), 0)));
        assert_eq!(digit_to_follow(b"5-3", 1), None, "a dash that is no sign");
        assert_eq!([digit_to_follow(b"id 201", 1), digit_to_follow(b"7.50", 2), digit_to_follow(b"-", 0), digit_to_follow(b"7", 1)], [None; 4]);
    }

    #[test]
    fn the_number_around_a_digit() {
        assert_eq!(digits_at(b"{\"id\":\"-57\"}", 8), Some((7, num(-57))));
        assert_eq!(digits_at(b"{\"id\":\"-57\"}", 9), Some((7, num(-57))), "any digit of it");
        assert_eq!(digits_at(b"{\"id\":\"-57\"}", 7), None, "the sign is no digit");
        assert_eq!(digits_at(b"{\"id\":\"57\"}", 7), Some((7, num(57))));
        assert_eq!(digits_at(b"5-3", 2), Some((2, num(3))), "after a digit, a dash is a minus, not a sign");
        assert_eq!(digits_at(b"x-5", 2), Some((2, num(5))), "and after a letter");
        assert_eq!(digits_at(b"7.50", 0), None);
        assert_eq!(digits_at(b"7.50", 1), None);
        assert_eq!(digits_at(b"7.50", 2), None);
        assert_eq!(digits_at(b"7.50", 3), None, "neither 7 nor 50 is the number of 7.50");
        assert_eq!(digits_at(b"abc", 1), None);
        assert_eq!(digits_at(b"57", 2), None, "past the end");
        let twenty = b"18446744073709551615";
        assert_eq!(digits_at(twenty, 0), Some((0, Num { neg: false, abs: u64::MAX })));
        assert_eq!(digits_at(b"18446744073709551616", 0), None, "past u64");
        assert_eq!(digits_at(b"123456789012345678901", 0), None, "21 digits");
        assert_eq!(digits_at(b"000000000000000000007", 0), None, "21 digits, though they fit");
        assert_eq!(digits_at(b"00000000000000000007", 0), Some((0, num(7))), "20");
        assert_eq!(digits_at(b"-0", 1), Some((0, Num { neg: false, abs: 0 })), "zero has no sign");
    }

    #[test]
    fn the_number_the_other_side_has_where_the_digits_are() {
        assert_eq!(expected_in(b"\"id\":\"7\"", b"\"id\":\"1\"", 6), Some(num(1)));
        assert_eq!(expected_in(b"1250", b"999", 2), Some(num(999)));
        assert_eq!(expected_in(b"7", b"x", 0), None);
        assert_eq!(expected_in(b"x", b"7", 0), None, "no digit to start from");
        assert_eq!(expected_in(b"id -7", b"id -9", 4), Some(num(-9)), "from where the sign starts");
        assert_eq!(expected_in(b"id 7", b"id 7.5", 3), None, "the right side's text is no number there");
        assert_eq!(expected_in(b"x5", b"95", 1), None, "the right side's digits run on from before");
    }

    #[test]
    fn the_byte_to_follow_is_the_first_that_differs() {
        assert_eq!(byte_to_follow("201", Some(&num(200))), 2);
        assert_eq!(byte_to_follow("1000", Some(&num(999))), 0, "another length: the first");
        assert_eq!(byte_to_follow("201", None), 0);
        assert_eq!(byte_to_follow("301", Some(&num(201))), 0);
        assert_eq!(byte_to_follow("-57", Some(&num(-58))), 2);
        assert_eq!(byte_to_follow("57", Some(&num(57))), 0, "equal: the first");
        assert_eq!(byte_to_follow("-57", Some(&num(57))), 0);
        assert_eq!(byte_to_follow("123", Some(&num(456))), 0, "the first of several that differ");
        assert_eq!(byte_to_follow("2010", Some(&num(200))), 0, "another length: the first, though they agree up to the end of the shorter");
    }

    #[test]
    fn one_input_is_the_value_or_what_it_came_from() {
        let mut t = done();
        let x = int(0x9000, 4, 3, 200);
        t.inputs = vec![input(0x9000, 4, 3)];
        // another value: it came from the input, and the expected one is marked
        assert_eq!(judge(&t, std::slice::from_ref(&x), &[], &number(201), Some(&num(200))), Made::From(given_memory(x.clone(), "200", true)));
        assert_eq!(judge(&t, std::slice::from_ref(&x), &[], &number(201), Some(&num(199))), Made::From(given_memory(x.clone(), "200", false)));
        assert_eq!(judge(&t, std::slice::from_ref(&x), &[], &number(201), None), Made::From(given_memory(x.clone(), "200", false)));
        // the same value: nothing was computed
        assert_eq!(judge(&t, &[int(0x9000, 4, 3, 201)], &[], &number(201), None), Made::Same(input(0x9000, 4, 3)));
        // the same bytes of another width are another value
        assert_eq!(judge(&t, &[int(0x9000, 2, 3, 201)], &[], &number(201), None), Made::Same(input(0x9000, 2, 3)));
        assert!(matches!(judge(&t, &[int(0x9000, 4, 3, 201)], &[], &number(-55), None), Made::From(_)));
        // a negative value is held by its two's complement
        assert_eq!(judge(&t, &[int(0x9000, 4, 3, 0xffff_fffb)], &[], &number(-5), None), Made::Same(input(0x9000, 4, 3)));
        // The last three bits of -9 are 7, which is -1 where the code extended their sign, and not where it computed a -1 (`x % 8`): a step that it kept, and one not
        let seven = (Input { cut: Some(Bits { first: 0, width: 3 }), ..input(0x9000, 1, 0) }, vec![7]);
        let mut by = done();
        (by.trail, by.kept) = (vec![4], vec![4]);
        assert!(matches!(judge(&by, std::slice::from_ref(&seven), &[], &number(-1), None), Made::Same(_)));
        by.kept.clear();
        assert!(matches!(judge(&by, std::slice::from_ref(&seven), &[], &number(-1), None), Made::From(_)));
        assert!(matches!(judge(&by, &[seven], &[], &number(7), None), Made::Same(_)), "without a sign it is the number");
        assert!(matches!(judge(&by, &[int(0x9000, 1, 0, 0xff)], &[], &number(-1), None), Made::From(_)), "the last byte of a longer number");
        assert!(matches!(judge(&by, &[int(0x9000, 4, 3, 0xffff_ffff)], &[], &number(-1), None), Made::Same(_)));
        // a float whose bits are a byte's is not that character
        let bits = |float| (Input { float, ..input(0x9000, 4, 3) }, vec![7, 0, 0, 0]);
        assert!(matches!(judge(&t, &[bits(false)], &[], &Value::Byte(7), None), Made::Same(_)) && matches!(judge(&t, &[bits(true)], &[], &Value::Byte(7), None), Made::From(_)));
        // the sign is the operand's: 0xfffffffb is -5, or 4294967291 where it is unsigned
        let signed = |s| Value::Number { num: num(4294967290), size: 4, signed: s };
        let Made::From(g) = judge(&t, &[int(0x9000, 4, 3, 0xffff_fffb)], &[], &signed(Some(false)), None) else { panic!() };
        assert_eq!(g.shown, "4294967291");
        let Made::From(g) = judge(&t, &[int(0x9000, 4, 3, 0xffff_fffb)], &[], &signed(Some(true)), None) else { panic!() };
        assert_eq!(g.shown, "-5");
    }

    #[test]
    fn text_that_spells_the_value_is_parsed() {
        let mut t = done();
        // three contiguous one-byte inputs, last loaded first
        let three = [byte(0x9002, 1, b'1'), byte(0x9001, 2, b'0'), byte(0x9000, 3, b'2')];
        t.inputs = three.iter().map(|i| i.0).collect();
        assert_eq!(judge(&t, &three, &[], &number(201), None), Made::Parsed { text: "201".into(), addr: 0x9000 });
        // the same bytes of a number that is not 201 are three inputs of it
        let Made::Several(parts) = judge(&t, &three, &[], &number(7), None) else { panic!() };
        assert_eq!(parts.iter().map(|g| g.shown.as_str()).collect::<Vec<_>>(), ["49", "48", "50"]);
        assert!(parts.iter().all(|g| !g.expected));
        // one eight-byte input that starts with the text
        let line = (input(0x9000, 8, 0), b"201 OK\r\n".to_vec());
        t.inputs = vec![line.0];
        assert_eq!(judge(&t, std::slice::from_ref(&line), &[], &number(201), None), Made::Parsed { text: "201".into(), addr: 0x9000 });
        assert!(matches!(judge(&t, std::slice::from_ref(&line), &[], &number(202), None), Made::From(_)));
        // the text is found wherever it is in the input, and its address is its own
        let mid = (input(0x9000, 8, 0), b"id=201\r\n".to_vec()[..8].to_vec());
        assert_eq!(judge(&t, &[mid], &[], &number(201), None), Made::Parsed { text: "201".into(), addr: 0x9003 });
        // a negative number
        let minus = [byte(0x9000, 1, b'-'), byte(0x9001, 2, b'5')];
        t.inputs = minus.iter().map(|i| i.0).collect();
        assert_eq!(judge(&t, &minus, &[], &number(-5), None), Made::Parsed { text: "-5".into(), addr: 0x9000 });
        // but the digits alone are not the number -5, and not 5 either once the minus is in the run
        assert!(matches!(judge(&t, &minus, &[], &number(5), None), Made::Several(_)));
        // text beside an unrelated input is a number computed from both, not a parse
        let apart = [byte(0x9000, 1, b'7'), byte(0xa000, 2, b'7')];
        t.inputs = apart.iter().map(|i| i.0).collect();
        assert!(matches!(judge(&t, &apart, &[], &number(7), None), Made::Several(_)));
    }

    #[test]
    fn two_inputs_are_listed_and_the_expected_one_is_marked() {
        let mut t = done();
        let (a, b) = (int(0x9000, 4, 1, 200), int(0xa000, 4, 2, 5));
        t.inputs = vec![a.0, b.0];
        assert_eq!(
            judge(&t, &[a.clone(), b.clone()], &[], &number(205), Some(&num(200))),
            Made::Several(vec![given_memory(a, "200", true), given_memory(b, "5", false)])
        );
    }

    #[test]
    fn a_number_is_known_by_how_it_is_shown() {
        let is = |neg, abs| ["168", "4294967266 (-30 as i32)", "-30"].map(|shown| Num { neg, abs }.is_shown(shown));
        assert_eq!([is(false, 168), is(true, 30), is(false, 4294967266), is(false, 30)], [[true, false, false], [false, true, true], [false, true, false], [false; 3]]);
    }

    /// A byte of a wider number is a character as often as a number, and '3' is 51. In a number of one byte it is a number too.
    #[test]
    fn a_byte_beside_a_wider_number_is_not_the_expected_one() {
        let (a, b) = (int(0x9000, 1, 1, 51), int(0xa000, 2, 2, 51));
        let mut t = done();
        t.inputs = vec![a.0, b.0];
        let several = |x, y| Made::Several(vec![given_memory(a.clone(), "51", x), given_memory(b.clone(), "51", y)]);
        assert_eq!(judge(&t, &[a.clone(), b.clone()], &[], &number(50), Some(&num(51))), several(false, true));
        let narrow = Value::Number { num: num(50), size: 1, signed: Some(false) };
        assert_eq!(judge(&t, &[a.clone(), b.clone()], &[], &narrow, Some(&num(51))), several(true, true));
        let Made::From(g) = judge(&done(), &[], &[constant(4, 51, 1)], &number(50), Some(&num(51))) else { panic!() };
        assert!(!g.expected, "a constant that a load of one byte read");
    }

    #[test]
    fn with_no_input_the_constants_are_the_inputs() {
        let t = done();
        // the value itself is a constant in the code
        assert_eq!(judge(&t, &[], &[constant(4, 201, 4)], &number(201), None), Made::Constant { at: Some(4) });
        // another value: it came from the constant, and the expected one is marked
        let from = |expected| Made::From(Given { source: Source::Constant { at: 4, first: 0 }, bytes: vec![200, 0, 0, 0], shown: "200".into(), expected });
        assert_eq!(judge(&t, &[], &[constant(4, 200, 4)], &number(201), Some(&num(200))), from(true));
        assert_eq!(judge(&t, &[], &[constant(4, 200, 4)], &number(201), None), from(false));
        // several, in the order they ran
        let Made::Several(parts) = judge(&t, &[], &[constant(1, 500, 4), constant(2, 400, 4), constant(5, 1, 4)], &number(99), None) else { panic!() };
        assert_eq!(parts.iter().map(|g| (g.source, g.shown.as_str())).collect::<Vec<_>>(), [
            (Source::Constant { at: 1, first: 0 }, "500"), (Source::Constant { at: 2, first: 0 }, "400"), (Source::Constant { at: 5, first: 0 }, "1"),
        ]);
        // a memory input is what the value was made of, and the constants beside it are a divisor or a mask
        let mut t = done();
        let x = int(0x9000, 4, 3, 200);
        t.inputs = vec![x.0];
        assert_eq!(judge(&t, std::slice::from_ref(&x), &[constant(1, 10, 4), constant(2, 3, 4)], &number(20), None), Made::From(given_memory(x, "200", false)));
        // a float constant is never the value, and is shown as a float
        let f = Constant { at: 0, value: 7.0f64.to_bits(), size: 8, float: true, place: 0, of: None };
        let Made::From(g) = judge(&done(), &[], &[f], &number(7), Some(&num(7))) else { panic!() };
        assert_eq!((g.shown.as_str(), g.expected), ("7.0", false));
        // two that one load read, side by side
        let read = |value, place| Constant { place, ..constant(4, value, 1) };
        let Made::Several(both) = judge(&t, &[], &[read(81, 8 * 0x5004), read(217, 8 * 0x5000)], &number(298), None) else { panic!("two constants") };
        assert_eq!(both.iter().map(|g| g.source).collect::<Vec<_>>(), [Source::Constant { at: 4, first: 8 * 0x5004 }, Source::Constant { at: 4, first: 8 * 0x5000 }]);
    }

    #[test]
    fn a_value_with_nothing_behind_it_is_zero_or_not_known() {
        let t = done();
        assert_eq!(judge(&t, &[], &[], &number(0), None), Made::Constant { at: None });
        assert_eq!(judge(&t, &[], &[], &Value::Byte(0), None), Made::Constant { at: None });
        assert_eq!(judge(&t, &[], &[], &number(7), None), Made::Unfollowed(Why::Window), "nothing says where it was made");
        // an address from the code or a vector literal: the last step the trace reached
        let mut t = done();
        t.trail = vec![5, 3];
        t.bases = vec![7, 1];
        assert_eq!(judge(&t, &[], &[], &number(7), None), Made::Unfollowed(Why::Instruction { at: 7, float: false }));
        t.bases = vec![4];
        assert_eq!(judge(&t, &[], &[], &number(7), None), Made::Unfollowed(Why::Instruction { at: 5, float: false }));
    }

    #[test]
    fn a_stack_address_or_a_comparison_is_no_constant() {
        let mut t = done();
        t.others = vec![6, 2];
        t.trail = vec![6, 2];
        assert_eq!(judge(&t, &[], &[constant(1, 4, 4)], &number(4), None), Made::Unfollowed(Why::StackAddress { at: 6 }));
        t.compared = vec![6];
        assert_eq!(judge(&t, &[], &[constant(1, 4, 4)], &number(4), None), Made::Unfollowed(Why::Comparison { at: 6 }));
        // the value is not made of constants alone even if it is 0
        assert_eq!(judge(&t, &[], &[], &number(0), None), Made::Unfollowed(Why::Comparison { at: 6 }));
        // with an input, the input is what it was made from
        let x = int(0x9000, 4, 3, 1);
        assert_eq!(judge(&t, std::slice::from_ref(&x), &[], &number(1), None), Made::Same(x.0));
    }

    #[test]
    fn a_trace_that_did_not_finish_says_why_whatever_it_found() {
        let x = int(0x9000, 4, 3, 200);
        let mut t = done();
        t.inputs = vec![x.0];
        t.end = End::Unfollowed { at: 9 };
        assert_eq!(judge(&t, std::slice::from_ref(&x), &[], &number(200), None), Made::Unfollowed(Why::Instruction { at: 9, float: false }));
        t.float = true;
        assert_eq!(judge(&t, std::slice::from_ref(&x), &[], &number(200), None), Made::Unfollowed(Why::Instruction { at: 9, float: true }));
        t.float = false;
        t.end = End::Unknown { at: 9 };
        assert_eq!(judge(&t, std::slice::from_ref(&x), &[], &number(200), None), Made::Unfollowed(Why::Unknown), "and names no step");
        t.end = End::Window(vec![]);
        assert_eq!(judge(&t, &[x], &[constant(1, 200, 4)], &number(200), None), Made::Unfollowed(Why::Window));
    }

    #[test]
    fn a_byte_of_text_is_compared_with_a_byte() {
        let mut t = done();
        let b = byte(0x9000, 1, b'b');
        t.inputs = vec![b.0];
        assert_eq!(judge(&t, std::slice::from_ref(&b), &[], &Value::Byte(b'b'), None), Made::Same(b.0));
        assert_eq!(judge(&t, std::slice::from_ref(&b), &[], &Value::Byte(b'c'), Some(&num(98))), Made::From(given_memory(b, "'b'", false)), "a byte is not an expected number");
        assert_eq!(judge(&done(), &[], &[constant(2, 98, 1)], &Value::Byte(b'b'), None), Made::Constant { at: Some(2) });
        assert_eq!(judge(&done(), &[], &[constant(2, 98, 4)], &Value::Byte(b'b'), None), Made::Constant { at: Some(2) }, "a constant is a whole register");
        assert!(matches!(judge(&done(), &[], &[constant(2, 98, 8)], &Value::Byte(b'c'), None), Made::From(_)), "another byte");
        assert!(matches!(judge(&done(), &[], &[constant(2, 0x162, 4)], &Value::Byte(b'b'), None), Made::From(_)), "a value that is more than a byte is not one");
        // what a constant that is not the byte is shown as: a character where it could be one, and a number where it could not
        let shown = |c: Constant, b: u8| match judge(&done(), &[], &[c], &Value::Byte(b), None) { Made::From(g) => g.shown, other => panic!("{other:?}") };
        assert_eq!(shown(constant(2, 0x62, 4), b'c'), "'b'");
        assert_eq!(shown(constant(2, 0x162, 4), b'b'), "354");
        // and a number is a number: the constant 98 that is not the number 99 is 98, and the constant 200 of a signed number is not a byte
        let Made::From(g) = judge(&done(), &[], &[constant(2, 98, 4)], &number(99), None) else { panic!("not the number") };
        assert_eq!(g.shown, "98");
        let signed = Value::Number { num: num(5), size: 4, signed: Some(true) };
        let Made::From(g) = judge(&done(), &[], &[constant(2, 200, 4)], &signed, None) else { panic!("not the number") };
        assert_eq!(g.shown, "200");
        let float = Constant { at: 2, value: 0x62, size: 4, float: true, place: 0, of: None };
        assert_eq!(shown(float, b'b'), float_text(&format!("{:?}", f32::from_bits(0x62))), "a float is no character");
    }

    #[test]
    fn a_byte_of_text_made_by_a_constant_in_the_code_is_that_constant() {
        // movz w9, #0x62 (`'b'`), then a step that reads w9: the constants the trace of its one byte lists are what `constants` makes of the window.
        let word = |x9: u64| { let mut x = [0u64; 32]; x[9] = x9; x };
        let window = [
            Step { pc: 0x4000, word: 0x5280_0c49, x: word(0), nzcv: 0 },
            Step { pc: 0x4004, word: 0xd503_201f, x: word(0x62), nzcv: 0 },
        ];
        let seed = Live { reg: Reg::X(9), lo: 0, hi: 1 };
        let t = trace_back(&window, 1, &[seed]);
        let found = constants(&window, &t);
        assert_eq!(found, vec![Constant { at: 0, value: 0x62, size: 4, float: false, place: 0, of: None }]);
        assert_eq!(judge(&t, &[], &found, &Value::Byte(b'b'), None), Made::Constant { at: Some(0) });
        // A different byte was made from it, and the constant is shown as the character the code names.
        let Made::From(g) = judge(&t, &[], &found, &Value::Byte(b'c'), None) else { panic!("not the byte") };
        assert_eq!((g.shown.as_str(), g.source), ("'b'", Source::Constant { at: 0, first: 0 }));
    }

    #[test]
    fn values_are_shown_in_their_signedness_floats_with_a_point_and_text_bytes_as_characters() {
        let int = |v: u64, size: usize, signed| show(&v.to_le_bytes()[..size], signed, false, false);
        // an integer in the operand's signedness
        assert_eq!(int(0xffff_fffe, 4, Some(true)), "-2");
        assert_eq!(int(0xffff_fffe, 4, Some(false)), "4294967294");
        assert_eq!(int(0xfffe, 2, Some(true)), "-2");
        assert_eq!(int(0x80, 1, Some(true)), "-128");
        assert_eq!(int(0x80, 1, Some(false)), "128");
        assert_eq!(int(7, 4, Some(true)), "7");
        // where nothing tells the sign and the top bit is set, both
        assert_eq!(int(0xffff_fffe, 4, None), "4294967294 (-2 as i32)");
        assert_eq!(int(u64::MAX - 1, 8, None), "18446744073709551614 (-2 as i64)");
        assert_eq!(int(0xfffe, 2, None), "65534 (-2 as i16)");
        assert_eq!(int(0x80, 1, None), "128 (-128 as i8)");
        assert_eq!(int(0x7fff_ffff, 4, None), "2147483647");
        // and the JSON has them apart
        assert_eq!([values("4294967294 (-2 as i32)"), values("-2"), values("'('"), values("7.0")], [("4294967294", Some(("as_signed", "-2"))), ("-2", None), ("'('", None), ("7.0", None)]);
        assert_eq!(values("-2 (4294967294 as u32)"), ("-2", Some(("as_unsigned", "4294967294"))));
        // wider than a register: hexadecimal
        let sixteen: Vec<u8> = (1..=16).collect();
        assert_eq!(show(&sixteen, None, false, false), "0x100f0e0d0c0b0a090807060504030201", "the last byte in memory first");
        // a float always has a decimal point
        assert_eq!(show(&7.0f32.to_le_bytes(), None, true, false), "7.0");
        assert_eq!(show(&7.0f64.to_le_bytes(), None, true, false), "7.0");
        assert_eq!(show(&0.5f64.to_le_bytes(), None, true, false), "0.5");
        assert_eq!(show(&1e21f64.to_le_bytes(), None, true, false), "1.0e21");
        assert_eq!(show(&(-2.5f32).to_le_bytes(), Some(false), true, false), "-2.5");
        // the float input of 4 bytes through `judge`
        let mut t = done();
        let f = (Input { addr: 0x9000, size: 4, at: 0, float: true, cut: None }, 7.0f32.to_le_bytes().to_vec());
        t.inputs = vec![f.0];
        let Made::From(g) = judge(&t, &[f], &[], &number(7), Some(&num(7))) else { panic!("a float is never the integer") };
        assert_eq!((g.shown.as_str(), g.expected), ("7.0", false));
        // a byte of a string as the string line shows it: a character, or hexadecimal where it is not ASCII
        let text = |b: u8| show(&[b], None, false, true);
        assert_eq!(text(b'b'), "'b'");
        assert_eq!(text(b' '), "' '");
        assert_eq!(text(b'\n'), "'\\n'");
        assert_eq!(text(0x1b), "'\\u{1b}'");
        assert_eq!(text(0xe9), "0xe9");
        // and a byte that is not alone in its input is a number
        assert_eq!(show(&[b'a', 0], None, false, true), "97");
    }

    #[test]
    fn a_float_is_never_the_integer_its_bits_are() {
        let bits = i64::from(7.0f32.to_bits());
        let mut t = done();
        let f = (Input { addr: 0x9000, size: 4, at: 0, float: true, cut: None }, 7.0f32.to_le_bytes().to_vec());
        t.inputs = vec![f.0];
        let Made::From(g) = judge(&t, std::slice::from_ref(&f), &[], &number(bits), Some(&num(bits))) else { panic!("an input that is a float is not the same integer") };
        assert_eq!((g.shown.as_str(), g.expected), ("7.0", false));
        let c = Constant { at: 3, value: 7.0f64.to_bits(), size: 8, float: true, place: 0, of: None };
        let bits = 7.0f64.to_bits() as i64;
        let Made::From(g) = judge(&done(), &[], &[c], &number(bits), Some(&num(bits))) else { panic!("a float constant is not the same integer") };
        assert_eq!((g.shown.as_str(), g.expected, g.source), ("7.0", false, Source::Constant { at: 3, first: 0 }));
    }

    #[test]
    fn a_constant_is_compared_in_its_own_width() {
        // movn w1, #4: 0xfffffffb is -5 in a word
        let c = constant(2, 0xffff_fffb, 4);
        assert_eq!(judge(&done(), &[], &[c], &number(-5), None), Made::Constant { at: Some(2) });
        let Made::From(g) = judge(&done(), &[], &[c], &number(7), Some(&num(-5))) else { panic!() };
        assert_eq!((g.shown.as_str(), g.expected), ("-5", true), "the sign is the expected number's");
        // and a constant of a byte is a byte of text
        assert_eq!(judge(&done(), &[], &[constant(2, 98, 1)], &Value::Byte(b'b'), None), Made::Constant { at: Some(2) });
    }

    #[test]
    fn constants_beside_an_input_do_not_decide_whether_it_is_the_value() {
        let mut t = done();
        let x = int(0x9000, 4, 3, 201);
        t.inputs = vec![x.0];
        assert_eq!(judge(&t, &[x], &[constant(1, 10, 4)], &number(201), None), Made::Same(input(0x9000, 4, 3)));
    }

    #[test]
    fn text_is_parsed_up_to_a_size_and_by_the_bytes_the_input_covers() {
        let mut t = done();
        // a run of 4096 bytes is parsed, one of 4097 is not
        let mut big = b"201".to_vec();
        big.resize(4096, b' ');
        let run = (input(0x9000, 4096, 0), big.clone());
        t.inputs = vec![run.0];
        assert_eq!(judge(&t, std::slice::from_ref(&run), &[], &number(201), None), Made::Parsed { text: "201".into(), addr: 0x9000 });
        big.push(b' ');
        let run = (input(0x9000, 4097, 0), big);
        t.inputs = vec![run.0];
        assert!(matches!(judge(&t, std::slice::from_ref(&run), &[], &number(201), None), Made::From(_)));
        // a load that read more bytes than the input covers: only the covered ones are text
        let wide = (input(0x9000, 1, 0), b"2010".to_vec());
        t.inputs = vec![wide.0];
        assert_eq!(judge(&t, &[wide], &[], &number(2), None), Made::Parsed { text: "2".into(), addr: 0x9000 });
    }

    #[test]
    fn the_longest_number_a_byte_is_a_digit_of_is_the_one_it_was_written_for() {
        let of = |texts: &[(&[u8], usize)]| longest_number(&texts.iter().map(|&(t, i)| (t.to_vec(), i)).collect::<Vec<_>>());
        assert_eq!(of(&[(b"n=107;", 4)]), Some((num(107), 0)));
        // Alone in one place, and half written in another
        assert_eq!(of(&[(b"\0\x017\0", 2), (b"\x00\x00\x0007", 4), (b"n=107;", 4)]), Some((num(107), 0)));
        assert_eq!(of(&[(b"x-57 ", 2), (b"7", 0)]), Some((num(57), 1)));
        assert_eq!(of(&[(b"n=107", 4), (b"107", 2)]), Some((num(107), 0)), "one number in two places");
        assert_eq!(of(&[(b"107", 2), (b"177", 2)]), None, "two of a length that differ");
        assert_eq!(of(&[(b"7.50", 2), (b"5", 0)]), None, "a digit of a fraction is no digit of a number, though alone it looks like one");
        assert_eq!(of(&[(b"abc", 1)]), None);
        assert_eq!(of(&[]), None);
    }

    /// 244 of 500 in one byte, 2025 of a date in two, and half of 8 bytes in four.
    #[test]
    fn an_input_is_the_low_bytes_of_the_word_it_was_in() {
        let of = |word: u64, size: usize, low: u32, signed| Word::new(&word.to_le_bytes()[..size], Bits { first: 0, width: 8 * low }, signed, false);
        let said = |word, size, low| of(word, size, low, None).map(|b| b.said());
        assert_eq!(said(500, 4, 1).as_deref(), Some("the low byte of 500"));
        assert_eq!(said(0x0b04_07e9, 4, 2).as_deref(), Some("the low 2 bytes of 184813545"));
        assert_eq!(said(0x7_0000_0005, 8, 4).as_deref(), Some("the low 4 bytes of 30064771077"));
        assert_eq!([said(500, 2, 1), said(500, 8, 1)], [Some("the low byte of 500".to_string()), Some("the low byte of 500".to_string())]);
        // The word is shown with the sign that is known of it, and where none is, with both.
        let minus = 0xffff_fe0c;
        assert_eq!([None, Some(true), Some(false)].map(|signed| of(minus, 4, 1, signed).unwrap().value), ["4294966796 (-500 as i32)", "-500", "4294966796"]);
        assert_eq!(of(500, 4, 1, None), Some(Word { value: "500".into(), all: 500, size: 4, bits: Bits { first: 0, width: 8 } }));
    }

    /// Anywhere else it is some of the word's bits, by the first and the last of them.
    #[test]
    fn an_input_that_is_not_the_low_bytes_of_its_word_is_said_by_its_bits() {
        let of = |word: u64, size: usize, first, width| Word::new(&word.to_le_bytes()[..size], Bits { first, width }, None, false).unwrap();
        assert_eq!(of(3_368_601, 4, 16, 8).said(), "bits 16 to 23 of 3368601");
        assert_eq!([of(500, 4, 0, 3).said(), of(500, 4, 8, 24).said(), of(500, 4, 5, 1).said()], ["bits 0 to 2 of 500", "bits 8 to 31 of 500", "bit 5 of 500"]);
        assert_eq!([of(500, 4, 0, 3), of(500, 4, 5, 1), of(500, 4, 0, 8)].map(|w| w.range()), [Some((0, 2)), Some((5, 5)), None]);
        let float = Word::new(&(-2.0f32).to_le_bytes(), Bits { first: 31, width: 1 }, None, true).unwrap();
        assert_eq!(float.said(), "bit 31 of -2.0");
    }

    /// Bits that are followed in a constant tell nothing of whether it is one number, but where there are no others in it.
    #[test]
    fn a_constant_of_which_a_part_was_taken_can_be_two_numbers() {
        let two = |n: u64, size: usize, first, width| Word::new(&n.to_le_bytes()[..size], Bits { first, width }, None, false).map(|word| word.can_be_two());
        // The end of 0..100, each number of the two in 700 | 5 << 16, the first of the bytes 168 and 4, and a byte of an odd place; and the first of 250, 255, 255 and 255, which are no -6.
        assert_eq!([two(100 << 32, 8, 32, 32), two(328_380, 4, 0, 16), two(328_380, 4, 16, 16), two(1192, 4, 0, 8), two(1192, 2, 0, 8), two(80, 4, 4, 8), two(0xffff_fffa, 4, 0, 8)], [Some(true); 7]);
        assert_eq!([two(700, 4, 0, 16), two(700, 8, 0, 32), two(255, 1, 0, 1)], [None, None, Some(false)]);
    }

    /// Where the part is all that the word holds, there is one number to show.
    #[test]
    fn an_input_that_is_the_number_in_its_word_is_not_said_to_be_the_bottom_of_it() {
        let of = |word: u64, size: usize, low: u32, signed| Word::new(&word.to_le_bytes()[..size], Bits { first: 0, width: 8 * low }, signed, false);
        assert_eq!([of(244, 4, 1, None), of(2025, 8, 2, None), of(0, 4, 1, None), of(500, 4, 4, None)], [None, None, None, None]);
        assert_eq!([of(0xffff_fff4, 4, 1, Some(true)), of(0xffff_fff4, 8, 4, None)], [None, None], "-12 in both, and the same bits with zeros above them");
        assert!(of(0xffff_fff4, 4, 1, Some(false)).is_some(), "244 and 4294967284 are two numbers");
        let five = Word::new(&5u32.to_le_bytes(), Bits { first: 0, width: 3 }, None, false);
        // Without a sign -2 in 8 bytes is another number than its lowest 4, and 5 is not.
        assert_eq!((of(!1, 8, 4, None).map(|w| w.said()), of(5, 8, 4, None)), (Some("the low 4 bytes of 18446744073709551614 (-2 as i64)".into()), None));
        assert_eq!((of(!1, 8, 4, Some(true)), of(!1, 8, 4, Some(false)).map(|w| w.said())), (None, Some("the low 4 bytes of 18446744073709551614".into())));
        assert_eq!(five, None, "5 is all of 5");
    }

    /// A field of three bits is a number of three bits: 5 with its sign is -3, and a field that is no wider than a byte is not what an assert expected.
    #[test]
    fn an_input_of_some_bits_is_the_value_by_those_bits() {
        let field = Input { cut: Some(Bits { first: 2, width: 3 }), ..input(0x9000, 1, 3) };
        let there = vec![0b101 << 2 | 0b10_0011];
        let given = (field, field.value(there));
        assert_eq!(given.1, [5]);
        assert_eq!(judge(&done(), std::slice::from_ref(&given), &[], &number(-3), None), Made::Same(field));
        assert_eq!(judge(&done(), std::slice::from_ref(&given), &[], &number(5), None), Made::Same(field));
        let Made::From(g) = judge(&done(), &[given], &[], &number(40), Some(&num(5))) else { panic!("40 is not 5") };
        assert!(!g.expected);
    }
}
