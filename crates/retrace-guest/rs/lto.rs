// Asserts in a program built with fat LTO, which optimises std's code with the program's. Where every assert is of one kind, `assert_failed_inner`
// loses its kind, and left's address moves to the first register. Built twice: with `assert_eq!` alone, and with `--cfg ne`, `assert_ne!` alone.
//
//   lto           a field set to 201 (STORE) compared with a constant through `black_box`
//   lto str       two strings, the left one "abd"
//   lto f32       `assert_eq!(<constant>, <memory>)`, a constant left
//   lto nan       two NaNs, which are not equal and show alike
//   lto_ne        `assert_ne!` of a value in memory (LEFT) and the same number. std's own `assert_eq!`s keep the kind here
use std::hint::black_box;

#[cfg(not(ne))]
struct S { out: u16 }
#[cfg(not(ne))]
#[inline(never)]
fn set(s: &mut S) { s.out = black_box(201); } // STORE
#[cfg(not(ne))]
#[inline(never)]
fn field() {
    let mut s = S { out: 0 };
    set(black_box(&mut s));
    assert_eq!(black_box(&s).out, black_box(200u16));
}
#[cfg(not(ne))]
#[inline(never)]
fn text() {
    let got: &str = black_box("abd");
    assert_eq!(got, black_box("abc"));
}
#[cfg(not(ne))]
#[inline(never)]
fn constant() {
    let got: f32 = black_box(201.5);
    assert_eq!(2.5, got);
}
#[cfg(not(ne))]
#[inline(never)]
fn nan() {
    let got: f32 = black_box(f32::NAN);
    assert_eq!(got, black_box(f32::NAN));
}
#[cfg(not(ne))]
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("str") => text(),
        Some("f32") => constant(),
        Some("nan") => nan(),
        _ => field(),
    }
}

#[cfg(ne)]
fn main() {
    let got: u16 = black_box(200); // LEFT
    assert_ne!(got, black_box(200));
}
