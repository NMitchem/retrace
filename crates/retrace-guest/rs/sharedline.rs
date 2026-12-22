//! M67: two statements that an optimised build writes with one `stp`, which the debug info gives the line of one of them. The test of the line
//! `last-write` and `explain` add for that finds the statements by the marker comments. Built twice, `-g` and `-g -O`.

#[derive(Clone, Copy)]
#[repr(C, align(8))]
pub struct S { w0: u32, w1: u32, w2: u32, w3: u32 }

#[inline(never)]
fn fill(s: &mut S, a: u32, b: u32, c: u32) {
    s.w2 = c; // FIRST
    s.w3 = a + b; // SECOND
}

/// Sixteen bytes copied at once: a store wider than the field asked about, which `explain` names as a copy and not as the last write.
#[inline(never)]
fn keep(to: &mut S, from: &S) {
    *to = *from; // COPY
}

#[inline(never)]
fn get(v: u32) -> u32 { std::hint::black_box(v) }

/// Both sides of the assert are temporaries of its own, which the optimised build stores side by side with one `stp`.
#[inline(never)]
fn sums() {
    let a = get(2);
    let b = get(3);
    assert_eq!(a + 1, b * 7);
}

fn main() {
    let mut s = S { w0: 0, w1: 0, w2: 0, w3: 0 };
    fill(std::hint::black_box(&mut s), std::hint::black_box(2), std::hint::black_box(3), std::hint::black_box(7));
    println!("w2 at {:p}", &s.w2);
    let s = std::hint::black_box(&s);
    match std::env::args().nth(1).as_deref() {
        Some("temporary") => sums(),
        Some("copied") => {
            let mut t = S { w0: 0, w1: 0, w2: 0, w3: 0 };
            keep(std::hint::black_box(&mut t), s);
            assert_eq!(std::hint::black_box(&t).w3, 6);
        }
        _ => assert_eq!(s.w3, 6),
    }
    println!("{} {}", s.w0, s.w1);
}
