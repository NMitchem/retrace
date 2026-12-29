// cutline: M67 — -300 that a callee subtracted and another one masked: 212.
use std::hint::black_box as bb;
fn pause() { println!("."); }
#[inline(never)] fn minus16(v: &[i16; 2]) -> i32 { i32::from(v[0]) - i32::from(v[1]) }
#[inline(never)] fn low(w: i32) -> i32 { w & 0xff } // LOWCUT
// The same mask of a `u8` that a function was given: it widens that, and its line is not the cut's.
#[inline(never)] fn wide(b: u8) -> i32 { i32::from(b) } // WIDEN
#[inline(never)] fn eq(n: i32) { let n = bb(n); pause(); assert_eq!(n, 9999, "the number"); }
#[inline(never)] fn num(s: &str) -> i16 { bb(s).parse().unwrap() }
fn main() {
    let mode = std::env::args().nth(1).unwrap();
    let s = bb([num("100"), num("400")]); pause();
    eq(match &mode[..] {
        "minus16" => low(bb(minus16(&s))),
        _ => wide(bb(minus16(&s)) as u8),
    })
}
