// A dynamically-linked program whose failing assert is on a value that shares a register or a word with others, or that the code has at an address. It is built
// both ways, and its C parts (c/fields_kind.c, c/fields_pick.c) one way each.
//
//   fields kind     a bitfield of C's, 5 (KIND), in the same bytes as the fields beside it, which are of other numbers
//   fields pick     a value that a comparison of C's chose, in a compile unit that is optimised and does not say so
//   fields status   a struct of three fields that is returned in one register: `code` is 500 (STATUS), `level` was computed (LEVEL)
//   fields octet    the last number of an address that the standard library parsed from text
//   fields date     a struct of three fields that is returned in one register: 2 is added to a month (MONTH)
//   fields same     201, behind a reference that the caller made (SAME)
//   fields entry    an entry of a table (TABLE) behind a reference that the caller made
//   fields apart    the same, by an index that is the distance between two references that another function made
//   fields pending  a sum with an entry of an array of zeros (PENDING), which leaves the number that was computed (BALANCE)
//   fields upper    a string's letters as capitals
//   fields commas   the sum of the numbers in a text (COMMAS)
//   fields answered one of two numbers of the code, which an optimised build takes by a select
use std::hint::black_box;
use std::net::Ipv4Addr;

extern "C" {
    fn kind_of(length: *const u32) -> u32;
    fn pick(s: *mut Picked, a: i64, b: i64, c: i64);
}

#[repr(C)]
struct Picked { c: i64, b: i64, a: i64 }

struct Status { code: u16, level: u8, kind: u8 }

#[inline(never)]
fn status(from: &Status) -> Status {
    let level = from.level + 1; // LEVEL
    Status { code: 500, level, kind: 0 } // STATUS
}

struct Date { year: u16, month: u8, day: u8 }

#[inline(never)]
fn later(from: &Date) -> Date {
    let month = from.month + 2; // MONTH
    Date { year: from.year, month, day: from.day }
}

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
        _ => panic!("no such mode: {}", mode),
    }
}
