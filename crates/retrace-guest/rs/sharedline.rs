//! M67: two statements that an optimised build writes with one `stp`, which the debug info gives the line of one of them. The test of the line
//! `last-write` and `explain` add for that finds the statements by the marker comments. Built twice, `-g` and `-g -O`.

#[repr(C, align(8))]
pub struct S { w0: u32, w1: u32, w2: u32, w3: u32 }

#[inline(never)]
fn fill(s: &mut S, a: u32, b: u32, c: u32) {
    s.w2 = c; // FIRST
    s.w3 = a + b; // SECOND
}

fn main() {
    let mut s = S { w0: 0, w1: 0, w2: 0, w3: 0 };
    fill(std::hint::black_box(&mut s), std::hint::black_box(2), std::hint::black_box(3), std::hint::black_box(7));
    println!("w2 at {:p}", &s.w2);
    let s = std::hint::black_box(&s);
    assert_eq!(s.w3, 6);
    println!("{} {}", s.w0, s.w1);
}
