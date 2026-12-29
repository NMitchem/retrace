// A dynamically-linked program whose failing assert is on a value that shares a register or a word with others, or that the code has at an address. It is built
// both ways, and its C parts (c/fields_kind.c, c/fields_pick.c) one way each.
//
//   fields kind     a bitfield of C's, 5 (KIND), in the same bytes as the fields beside it, which are of other numbers
//   fields pick     a value that a comparison of C's chose, in a compile unit that is optimised and does not say so
//   fields status   a struct of three fields that is returned in one register: `code` is 500, `level` was computed (LEVEL)
//   fields octet    the last number of an address that the standard library parsed from text
//   fields date     a struct of three fields that is returned in one register: 2 is added to a month (MONTH)
//   fields same     201, behind a reference that the caller made (SAME)
//   fields entry    an entry of a table (TABLE) behind a reference that the caller made
//   fields apart    the same, by an index that is the distance between two references that another function made
//   fields pending  a sum with an entry of an array of zeros (PENDING), which leaves the number that was computed (BALANCE)
//   fields upper    a string's letters as capitals
//   fields commas   the sum of the numbers in a text (COMMAS)
//   fields answered one of two numbers of the code, which an optimised build takes by a select
//   fields crossed  the bitfield of `kind`, with a system call between the function that fills it in and the one that reads it
//   fields eighth   a number (EIGHTHFROM) that C shifts right (EIGHTH), with a system call before that
//   fields level    `level` of the struct of `status`, with a system call after it is returned
//   fields cast     a sum (TOTAL) that loses its upper bytes (CAST, and SHORTER, which has the store of the byte), with a system call before that
//   fields digit    the last hexadecimal digit (DIGIT) of a number that was read from text
//   fields lower    `a` of a struct of two that is returned in one register: it is 7, and `b` is a sum
//   fields nextkind one more (NEXTKIND) than a member of the bitfield of `kind`, which is 1
//   fields block    one more than a member of the bitfield of `kind`, which is copied with 12 bytes beside it before that
//   fields rest     one more (REST) than the first four of those 12 bytes
//   fields year     a struct of three fields that is passed in one register: 1 is added to a year (YEAR), which is the lower half of it
//   fields years    the same, where the years of two structs are added
//   fields months   the same, and the assert is on the month
//   fields major    a sum of the lower of two bytes that an optimised build has in one constant of the code (0xb04)
//   fields minor    the same of the higher
//   fields risen    a member of a bitfield of C's that is passed in a register, changed there (RISEN) and multiplied; `kind` was set to 5 before that
//   fields green    a struct of four bytes that is passed in one register, one of them changed there (GREENER), which is then multiplied
//   fields teal     one less (BLUE) than the third of four bytes that are packed by hand in one constant of the code, with a system call after that
//   fields due      a struct whose day is 14 later than another's (DUE), and then the year after it (YEAR), with a system call between
//   fields gray     a byte (GRAY) four times in one register, and one more (BRIGHTER) than the third of them, with a system call between
//   fields alpha    the last of four bytes in one register, which is 255 in the code, beside three that were computed
//   fields red      bits 16 to 23 of a number (RED), with a system call before that
//   fields hundreds a number divided by 256 (HUNDREDS), the same
//   fields tall     the upper half of a number of 8 bytes (TALL), the same
//   fields packed   four bits and eight that are packed by hand in one word, by setters: the eight (SETKIND), with a system call before they are read (GETKIND)
//   fields tinted   the same of two bytes: the lower one (SETGREEN), where the other one was set after it (SETBLUE)
//   fields added    the sum (ADDED) of the first two members of the bitfield of `kind`
//   fields flipped  the last bit (LASTBIT) of a byte of which others were changed (FLIPPED, SETBIT) before it was copied, with a system call before each
//   fields words    one more (AFTERWORD) than the third of eight numbers of the code (WORDS), with a system call before that
//   fields thrice   the second byte of three times a number (THRICE), the same
//   fields modulo   the remainder of a negative number by 8 (MODULO), the same
//   fields handed   the number of `same`, whose address was in memory over a system call
//   fields repeated the last bit of a number (REPEATED), which was one of four that are the same
//   fields negated  a number (NEGATEDFROM) with its sign turned round (NEGATED), with a system call before that
//   fields signed   twice (TWICE) the upper half (HALFBELOW) of a number of the code, which has a sign, with a system call before that
use std::hint::black_box;
use std::net::Ipv4Addr;

extern "C" {
    fn kind_of(length: *const u32) -> u32;
    fn fill(h: *mut u32, length: *const u32);
    fn kind_in(h: *const u32) -> u32;
    fn eighth_of(n: *const u32) -> u32;
    fn next_kind(length: *const u32) -> u32;
    fn kind_after_a_copy(from: *const [u32; 4]) -> u32;
    fn rest_after_a_copy(from: *const [u32; 4]) -> u32;
    fn risen_kind(v: *const [u32; 2]) -> u32;
    fn version_and_kind(h: *const u32) -> u32;
    fn pick(s: *mut Picked, a: i64, b: i64, c: i64);
}

#[repr(C)]
struct Picked { c: i64, b: i64, a: i64 }

struct Status { code: u16, level: u8, kind: u8 }

#[inline(never)]
fn status(from: &Status) -> Status {
    let level = from.level + 1; // LEVEL
    Status { code: 500, level, kind: 0 } // STATUSCODE
} // STATED

struct Date { year: u16, month: u8, day: u8 }

#[inline(never)]
fn later(from: &Date) -> Date {
    let month = from.month + 2; // MONTH
    Date { year: from.year, month, day: from.day }
} // DATED

#[inline(never)]
fn same(x: &i64) -> i64 {
    *x
}

static TABLE: [i64; 4] = [7, 70, 201, 700];

#[inline(never)]
fn at(table: &[i64; 4], i: usize) -> i64 {
    table[i]
}

#[inline(never)]
fn distance() -> usize {
    (black_box(&TABLE[2]) as *const i64 as usize - black_box(&TABLE) as *const _ as usize) / 8
}

struct Account { balance: i64, pending: [i64; 4] }

#[inline(never)]
fn charge(of: &i64, by: &i64) -> Account {
    Account { balance: *of - *by, pending: [0; 4] } // BALANCE
}

#[inline(never)]
fn left(a: &Account, i: usize) -> i64 {
    a.balance + a.pending[i] // PENDING
}

#[inline(never)]
fn sum_of(text: &str) -> u32 {
    text.split(',').filter_map(|word| word.parse::<u32>().ok()).sum() // COMMAS
}

#[inline(never)]
fn answered(ok: &bool) -> i64 {
    if *ok { 200 } else { 503 }
}

#[inline(never)]
fn total(of: &[i64; 6]) -> u32 {
    (of[0] - 43) as u32 // TOTAL
}

#[inline(never)]
fn cast(n: &u32) -> u8 {
    *n as u8 // CAST
}

#[inline(never)]
fn digit(n: &u32) -> u32 {
    *n & 15 // DIGIT
}

struct Pair { a: u32, b: u32 }

fn paired(n: &u32) -> Pair {
    let b = *n + 20;
    Pair { a: 7, b }
}

#[inline(never)]
fn next_year(from: Date) -> Date {
    let year = from.year + 1; // YEAR
    Date { year, month: from.month, day: from.day }
}

#[inline(never)]
fn since(by: Date, from: Date) -> Date {
    let year = by.year + from.year;
    Date { year, month: by.month + from.month, day: by.day + from.day }
}

struct Version { major: u8, minor: u8, patch: u8 }

#[inline(never)]
fn both(a: Version, b: Version) -> Version {
    Version { major: a.major + b.major, minor: a.minor + b.minor, patch: a.patch + b.patch }
}

#[derive(Clone, Copy)]
struct Rgba { r: u8, g: u8, b: u8, a: u8 }

#[inline(never)]
fn rgba(r: &u32, g: &u32, b: &u32, a: &u32) -> Rgba {
    Rgba {
        r: *r as u8,
        g: *g as u8,
        b: *b as u8,
        a: *a as u8,
    }
}

#[inline(never)]
fn greener(c: Rgba) -> Rgba {
    let g = c.g + 3; // GREENER
    let b = c.b + 4;
    Rgba { g, b, ..c }
} // GREENED

#[inline(never)]
fn wide(c: Rgba) -> u32 {
    u32::from(c.g) * 8 // WIDE
}


/// A word whose fields are packed by hand, as in a register's crate.
struct Packed(u32);

#[inline(never)]
fn teal() -> Packed {
    Packed(0xff81_8000)
}

#[inline(never)]
fn blue(c: &Packed) -> u8 {
    (c.0 >> 16) as u8 - 1 // BLUE
}

#[inline(never)]
fn due(from: &Date) -> Date {
    let day = from.day + 14; // DUE
    Date { year: from.year, month: from.month, day }
}

#[inline(never)]
fn gray(v: &u8) -> [u8; 4] {
    let g = *v + 1; // GRAY
    [g; 4]
}

#[inline(never)]
fn brighter(p: [u8; 4]) -> u8 {
    p[2] + 1 // BRIGHTER
}

#[inline(never)]
fn opaque(v: &u8) -> [u8; 4] {
    let g = *v + 1;
    [g, g, g, 255] // OPAQUEFULL
}

#[inline(never)]
fn alpha(p: [u8; 4]) -> u8 {
    p[3]
}

#[inline(never)]
fn red(c: &u32) -> u8 {
    (*c >> 16) as u8 // RED
}

#[inline(never)]
fn hundreds(n: &u32) -> u32 {
    *n / 256 // HUNDREDS
}

#[inline(never)]
fn tall(n: &u64) -> u32 {
    (*n >> 32) as u32 // TALL
}

impl Packed {
    fn kind(&self) -> u32 {
        self.0 >> 4 & 0xff // GETKIND
    }
    fn green(&self) -> u8 {
        (self.0 >> 8) as u8 // GETGREEN
    }
    #[inline(never)]
    fn set_version(&mut self, v: &u32) {
        self.0 = self.0 & !0xf | *v & 0xf; // SETVERSION
    }
    #[inline(never)]
    fn set_kind(&mut self, v: &u32) {
        self.0 = self.0 & !0xff0 | (*v & 0xff) << 4; // SETKIND
    }
    #[inline(never)]
    fn set_length(&mut self, v: &u32) {
        self.0 = self.0 & 0xfff | *v << 12; // SETLENGTH
    }
    #[inline(never)]
    fn set_green(&mut self, v: &u8) {
        self.0 = self.0 & !0xff00 | u32::from(*v) << 8; // SETGREEN
    }
    #[inline(never)]
    fn set_blue(&mut self, v: &u8) {
        self.0 = self.0 & !0xff_0000 | u32::from(*v) << 16; // SETBLUE
    }
}

#[inline(never)]
fn flip(s: &mut [u8; 4]) {
    s[1] ^= 6; // FLIPPED
}

#[inline(never)]
fn set(s: &mut [u8; 4]) {
    s[1] |= 4; // SETBIT
}

#[inline(never)]
fn last_bit(s: &[u8; 4]) -> u8 {
    s[1] & 1 // LASTBIT
}

#[inline(never)]
fn after_word(v: &[u64; 8]) -> u64 {
    v[2] + 1 // AFTERWORD
}

#[inline(never)]
fn thrice(n: &u32) -> u8 {
    ((*n * 3) >> 8) as u8 // THRICE
}

#[inline(never)]
fn modulo(n: &i32) -> i32 {
    *n % 8 // MODULO
}

/// A number (NEGATED) with its sign turned round, which was made of another (NEGATEDFROM) before a system call. An array is cleared by a call that is handed a 0, and
/// a build without optimisation keeps that 0 in the frame for the negation, as no branch lies between them.
#[inline(never)]
fn negated(n: &u8) -> u32 {
    let mut s = (0u8, [0u32; 15]);
    more(&mut s, n);
    (s.0 as u32).wrapping_neg() // NEGATED
}

#[inline(never)]
fn more(s: &mut (u8, [u32; 15]), n: &u8) {
    s.0 = *n + 3; // NEGATEDFROM
    println!("."); // a system call
}

/// Eight numbers, of which the first four are the same: an optimised build has those as one that it repeats.
#[inline(never)]
fn eight() -> [u32; 8] {
    black_box([76, 76, 76, 76, 30, 76, 40, 47])
}

/// A struct of a byte from the first of them, with another beside it.
#[inline(never)]
fn bytes_of(eight: &[u32; 8]) -> [u8; 2] {
    let two = [eight[0] as u8 ^ 5, eight[1] as u8];
    println!("."); // a system call
    two
}

/// The last bit of a number (REPEATED), which was one of four that are the same.
#[inline(never)]
fn repeated(n: &u8) -> u32 {
    let turned = black_box(*n ^ 69); // REPEATED
    turned as u32 & 1
}

/// Eight numbers, of which the fourth has a sign in its upper half.
#[inline(never)]
fn half_below() -> [u32; 8] { black_box([63, 27, 72, 0x8f8f_9da1, 28, 74, 42, 52]) }

/// The upper half of the fourth of them, as a number with a sign, with others beside it in the struct.
#[repr(C)]
#[derive(Clone, Copy)]
struct Signed { below: i32, rest: [u32; 5] }

#[inline(never)]
fn signed(v: &[u32; 8]) -> Signed { Signed { below: v[3] as i32 >> 16, rest: [0; 5] } } // HALFBELOW

/// Twice that. The last bit of the number is shifted out, so what is used of it is the others.
#[inline(never)]
fn twice(s: &Signed) -> i32 { s.below << 1 } // TWICE

/// The reference that it was given, with a system call before it is handed on.
#[inline(never)]
fn handed(x: &i64) -> &i64 {
    let kept = black_box(x);
    println!("."); // a system call
    black_box(kept)
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let mut status_from = Status { code: 0, level: 0, kind: 0 };
    status_from.level = black_box(6); // LEVELFROM
    let date_from = black_box(Date { year: 2025, month: 4, day: 11 });
    let numbers = black_box([500i64, 401, 2, 9, 6, 3]);
    let pause = || println!("."); // a system call
    match mode.as_str() {
        "kind" => {
            let length = black_box(40u32) + 2; // LENGTHFROM
            pause();
            assert_eq!(unsafe { kind_of(black_box(&length)) }, 4, "the kind"); // KINDASKED
        }
        "pick" => {
            let mut s = Picked { c: 0, b: 0, a: 0 };
            unsafe { pick(&mut s, numbers[3], numbers[4], numbers[5]) };
            assert_eq!(s.b, 7, "the picked, beside {} and {}", s.a, s.c);
        }
        "status" => {
            pause();
            let s = black_box(status(black_box(&status_from)));
            assert_eq!(s.code, 200, "the code, beside {} and {}", s.level, s.kind);
        }
        "octet" => {
            let text = black_box(String::from("10.20.30.44")); // OCTETTEXT
            pause();
            let address: Ipv4Addr = text.parse().unwrap(); // OCTET
            assert_eq!(address.octets()[3], 45, "the last number");
        }
        "date" => {
            pause();
            let d = black_box(later(&date_from));
            assert_eq!(d.month, 5, "the month, beside {} and {}", d.year, d.day);
        }
        "same" => assert_eq!(same(&201), 200, "the number"), // SAME
        "entry" => assert_eq!(at(&TABLE, black_box(1) + 1), 200, "the entry"), // ENTRY
        "apart" => assert_eq!(at(&TABLE, distance()), 200, "the entry"),
        "pending" => {
            pause();
            let a = charge(&numbers[0], &numbers[1]);
            assert_eq!(left(black_box(&a), black_box(2)), 100, "what is left");
        }
        "upper" => assert_eq!(black_box("hello").to_uppercase(), "HELLo", "the capitals"), // UPPER
        "commas" => {
            let text = black_box(String::from("a,b,17,33")); // COMMASTEXT
            pause();
            assert_eq!(sum_of(&text), 51, "the sum");
        }
        "answered" => assert_eq!(answered(&black_box(false)), 200, "the answer"),
        "crossed" => {
            let (length, mut h) = (black_box(40u32) + 2, 0u32);
            unsafe { fill(&mut h, black_box(&length)) };
            pause();
            assert_eq!(unsafe { kind_in(black_box(&h)) }, 4, "the kind");
        }
        "eighth" => {
            let length = black_box(40u32) + 2; // EIGHTHFROM
            pause();
            assert_eq!(unsafe { eighth_of(black_box(&length)) }, 6, "an eighth of the length");
        }
        "level" => {
            let s = black_box(status(black_box(&status_from)));
            pause();
            let level = black_box(&s).level;
            assert_eq!(level, 8, "the level, beside {} and {}", s.code, s.kind);
        }
        "cast" => {
            let n = total(&numbers);
            pause();
            assert_eq!(cast(black_box(&n)), 200, "the number"); // SHORTER
        }
        "digit" => {
            let n = u32::from_str_radix(&black_box(String::from("1c9")), 16).unwrap();
            pause();
            assert_eq!(digit(black_box(&n)), 8, "the digit");
        }
        "lower" => {
            let five = black_box(5u32);
            pause();
            // Through a pointer, so that the optimiser does not know the 7 here.
            let p = black_box(black_box(paired as fn(&u32) -> Pair)(&five));
            assert_eq!(p.a, 0, "the lower half, beside {}", p.b);
        }
        "nextkind" => {
            let length = black_box(40u32) + 2;
            pause();
            assert_eq!(unsafe { next_kind(black_box(&length)) }, 4, "the kind after");
        }
        "block" | "rest" => {
            let (length, mut block) = (black_box(40u32) + 2, black_box([0u32, 9, 8, 7]));
            unsafe { fill(&mut block[0], black_box(&length)) };
            pause();
            if mode == "block" { assert_eq!(unsafe { kind_after_a_copy(black_box(&block)) }, 4, "the kind after"); }
            assert_eq!(unsafe { rest_after_a_copy(black_box(&block)) }, 4, "the number after");
        }
        "year" => {
            pause();
            let d = black_box(next_year(date_from));
            assert_eq!(d.year, 2027, "the year, beside {} and {}", d.month, d.day);
        }
        "years" | "months" => {
            let epoch = black_box(Date { year: 1970, month: 1, day: 2 });
            pause();
            let d = black_box(since(date_from, epoch));
            if mode == "months" { assert_eq!(d.month, 6, "the month, beside {} and {}", d.year, d.day); }
            assert_eq!(d.year, 2025, "the year, beside {} and {}", d.month, d.day);
        }
        "major" | "minor" => {
            pause();
            // Through a pointer, so that the optimiser does not know the sums.
            let v = black_box(black_box(both as fn(Version, Version) -> Version)(Version { major: 4, minor: 11, patch: 0 }, Version { major: 1, minor: 2, patch: 0 })); // MAJORMADE
            if mode == "major" { assert_eq!(v.major, 6, "the major version, beside {}", v.minor); }
            assert_eq!(v.minor, 12, "the minor version, beside {} and {}", v.major, v.patch);
        }
        "risen" => {
            let v = black_box([5u32, 9]);
            pause();
            assert_eq!(unsafe { risen_kind(black_box(&v)) }, 40, "eight times the kind");
        }
        "green" => {
            let (r, g, b, a) = (black_box(5u32), black_box(6), black_box(7), black_box(8));
            pause();
            // Each by itself, so that the optimiser does not make them bytes of one vector register.
            assert_eq!(wide(greener(rgba(black_box(&r), black_box(&g), black_box(&b), black_box(&a)))), 48, "eight times the green");
        }
        "teal" => {
            let c = teal(); // TEAL
            pause();
            assert_eq!(blue(black_box(&c)), 130, "one less than the blue");
        }
        "due" => {
            let d = black_box(due(&date_from));
            pause();
            assert_eq!(black_box(next_year(black_box(d))).year, 2030, "the year after");
        }
        "gray" => {
            let p = black_box(gray(&black_box(6))); // GRAYS
            pause();
            assert_eq!(brighter(black_box(p)), 9, "the third of them");
        }
        "alpha" => assert_eq!(alpha(black_box(opaque(&black_box(6)))), 9, "the last of them"),
        "red" => {
            let c = black_box(0x33_6699u32); // REDFROM
            pause();
            assert_eq!(red(black_box(&c)), 9, "the red");
        }
        "hundreds" => {
            let n = black_box(500u32); // HUNDREDSFROM
            pause();
            assert_eq!(hundreds(black_box(&n)), 9, "the number divided");
        }
        "tall" => {
            let n = black_box(0x7_0000_0009u64); // TALLFROM
            pause();
            assert_eq!(tall(black_box(&n)), 9, "the upper half");
        }
        "packed" => {
            let (version, kind, length, mut h) = (black_box(1u32), black_box(5u32), black_box(40u32) + 2, black_box(Packed(0))); // PACKEDMADE
            h.set_version(black_box(&version));
            h.set_kind(black_box(&kind));
            h.set_length(black_box(&length));
            pause();
            assert_eq!(black_box(&h).kind(), 4, "the kind");
        }
        "tinted" => {
            let (g, b, mut h) = (black_box(6u8), black_box(7u8), black_box(Packed(0)));
            h.set_green(black_box(&g));
            h.set_blue(black_box(&b));
            pause();
            assert_eq!(black_box(&h).green(), 9, "the green");
        }
        "added" => {
            let (length, mut h) = (black_box(40u32) + 2, 0u32);
            unsafe { fill(&mut h, black_box(&length)) };
            pause();
            assert_eq!(unsafe { version_and_kind(black_box(&h)) }, 7, "the two together");
        }
        "flipped" => {
            let mut s = black_box([5u8, 255, 7, 9]); // FLIPPEDFROM
            pause();
            flip(black_box(&mut s));
            set(black_box(&mut s));
            let copy = black_box(s); // FLIPCOPY
            pause();
            assert_eq!(last_bit(black_box(&copy)), 0, "the last bit");
        }
        "words" => {
            let v = black_box([101u64, 0x1_0000_0007, 71234, 5, 6, 7, 8, 9]); // WORDS
            pause();
            assert_eq!(after_word(black_box(&v)), 9, "the one after");
        }
        "thrice" => {
            let n = black_box(1000u32); // THRICEFROM
            pause();
            assert_eq!(thrice(black_box(&n)), 9, "the second byte");
        }
        "modulo" => {
            let n = black_box(-1888569993i32); // MODULOFROM
            pause();
            assert_eq!(modulo(black_box(&n)), 7, "the remainder");
        }
        "handed" => assert_eq!(same(handed(&201)), 200, "the number"), // HANDED
        "negated" => assert_eq!(negated(black_box(&80)), 7, "the number"),
        "repeated" => {
            let two = black_box(bytes_of(&eight()));
            assert_eq!(repeated(&two[1]), 7, "the last bit");
        }
        "signed" => {
            let v = half_below();
            let s = black_box(signed(&v));
            pause();
            assert_eq!(twice(&s), 7, "twice the half");
        }
        _ => panic!("no such mode: {}", mode),
    }
}
