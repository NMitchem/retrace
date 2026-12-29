// kept4: M67 — a sum of two `u64` of which only 4 bytes are kept. Optimised code calculates them in 4 bytes at once.
use std::hint::black_box as bb;
fn pause() { println!("."); }
struct Rec { n: u32 }
#[inline(never)] fn ms32(r: &mut Rec, secs: u64, ms: u64) {
    let t = secs * 1000 + ms; // MADE32
    r.n = t as u32;
}
#[inline(never)] fn eq(n: u32) { let n = bb(n); pause(); assert_eq!(n, 9999, "the number"); }
#[inline(never)] fn num(s: &str) -> u64 { bb(s).parse().unwrap() }
fn main() {
    let later = std::env::args().nth(1).is_some_and(|a| a == "later");
    let v = bb([num("1700000000"), num("123")]); let mut r = bb(Rec { n: 3 }); pause();
    ms32(&mut r, v[0], v[1]);
    if later { pause() }
    eq(bb(&r).n)
}
