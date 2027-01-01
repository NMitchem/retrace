// The addresses of an assert's operands. An optimised build drops the arguments of an `assert_failed` instantiation that it knows, the kind and a
// constant side, so they are read where `assert_failed` hands them on. Each mode's operand type is its own, so that its instantiation has one call.
//
//   operand direct    a sum in memory (DIRECT, stored at STORE) compared with a constant: left is the only address passed, in the first register
//   operand swapped   `assert_eq!(<constant>, <memory>)`, a constant left: the instantiation is passed the right side's address alone
//   operand f32, f64, bool, char   the same with those types
//   operand ne        the same with `assert_ne!`, so both sides are equal and no comparison of values can tell one from the other
//   operand hook      as swapped, under a panic hook whose output holds no message to compare with
//   operand several   two asserts that fail and are caught, each with a left of its own (7 and 8), and a third that ends the program (9)
//   operand forged    a hook that prints a message whose left side is not the value the assert compared (FORGED)
use std::hint::black_box;
struct Sum { a: u16, b: u16, out: u16 }
#[inline(never)]
fn sum(s: &Sum) -> u16 { s.a.wrapping_add(s.b) } // DIRECT
#[inline(never)]
fn direct() {
    let mut s = Sum { a: 0, b: 0, out: 0 };
    s.a = black_box(150);
    s.b = black_box(51);
    s.out = sum(black_box(&s)); // STORE
    assert_eq!(black_box(&s).out, 200);
}
#[inline(never)]
fn swapped() {
    let got: i16 = black_box(201);
    assert_eq!(200, got);
}
#[inline(never)]
fn f32_() {
    let got: f32 = black_box(201.5);
    assert_eq!(2.5, got);
}
#[inline(never)]
fn f64_() {
    let got: f64 = black_box(301.5);
    assert_eq!(2.5, got);
}
#[inline(never)]
fn bool_() {
    let got: bool = black_box(false);
    assert_eq!(true, got);
}
#[inline(never)]
fn char_() {
    let got: char = black_box('z');
    assert_eq!('a', got);
}
#[inline(never)]
fn ne() {
    let got: u32 = black_box(200);
    assert_ne!(200, got);
}
#[inline(never)]
fn hook() {
    std::panic::set_hook(Box::new(|i| eprintln!("failed at line {}", i.location().map_or(0, |l| l.line()))));
    let got: isize = black_box(201);
    assert_eq!(200, got);
}
#[inline(never)]
fn forged() {
    std::panic::set_hook(Box::new(|i| {
        let l = i.location().unwrap();
        eprintln!("thread 'main' panicked at {}:{}:{}:\nassertion `left == right` failed\n  left: \"zzz\"\n right: \"abd\"", l.file(), l.line(), l.column()); // FORGED
    }));
    let got: &str = black_box("abc");
    assert_eq!(got, black_box("abd"));
}
#[inline(never)]
fn several(lines: u32) {
    for i in 7..10u8 {
        let got: u8 = black_box(i);
        for n in 0..lines { println!("line {n} before {i}"); eprintln!("line {n} before {i}"); }
        let check = || assert_eq!(got, 100);
        if i < 9 { let _ = std::panic::catch_unwind(check); } else { check() }
    }
}
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("swapped") => swapped(),
        Some("f32") => f32_(),
        Some("f64") => f64_(),
        Some("bool") => bool_(),
        Some("char") => char_(),
        Some("ne") => ne(),
        Some("hook") => hook(),
        Some("forged") => forged(),
        Some("several") => several(0),
        Some("noisy") => several(30),
        _ => direct(),
    }
}
