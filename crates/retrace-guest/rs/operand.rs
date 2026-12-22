// The address of an assert's operand in an optimised build. `assert_failed` is instantiated for the program's own types, and the compiler drops the
// arguments it knows: the kind, and a side that is a constant. Each mode's operand type is its own, so that its instantiation has one call.
//
//   operand direct    a sum in memory (DIRECT, stored at STORE) compared with a constant: left is the only address passed, in the first register
//   operand swapped   `assert_eq!(<constant>, <memory>)`: the only address passed is the right side's, so left's is not there to be found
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
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("swapped") => swapped(),
        _ => direct(),
    }
}
