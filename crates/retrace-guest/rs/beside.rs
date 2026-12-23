//! M67: numbers that lie with others in one register or one word, by mode: `beside <mode> <numbers>...`. What lies beside a number can be 0, and then the
//! register holds the same as one with the number alone: only the code tells how wide the number is.
//!
//! - `quad`, `pair`: four `u16`, or two `u32`, that come in one register, and the first, or the second, is written as text.
//! - `pairread`: the same `pair`, that is stored and read again before the second is taken out of it.
//! - `quadkept`, `pairkept`: the same, where a system call came between the store and the read.
//! - `quadmoved`: the same `quad` in a struct of 104 bytes, that is moved whole before and after a system call.
//! - `framed`: a number that is read one byte too early out of a block of 24, so that its lowest byte is the end of what lies before it.
//! - `widened`: the upper half of an `i64` that an `i32` was widened to, which is its sign.
//! - `copied`: two `u32`, each stored by itself and copied together, the first of which is written as text.
//! - `aligned`, `scaled`, `apart`, `plus`: a number is made of the two halves of a word that one addition made. `apart` has the upper from somewhere else.
//! - `rounded`: one number of 64 bits, of which the low half is used.
use std::hint::black_box;

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct Quad { n: u16, m: u16, o: u16, q: u16 }

#[derive(Clone, Copy)]
#[repr(C)]
struct Pair { n: u32, m: u32 }

#[inline(never)]
fn first(v: &[u32]) -> u32 {
    v[0].wrapping_add(1) // FIRST
}

#[inline(never)]
fn second(v: &[u32]) -> u32 {
    v[1] + v[2] // SECOND
}

#[inline(never)]
fn quad(v: &[u32]) -> Quad {
    let n = first(v);
    let m = second(v);
    Quad { n: n as u16, m: m as u16, o: v[0] as u16, q: v[1] as u16 }
}

#[inline(never)]
extern "C" fn pair(v: &Vec<u32>) -> Pair {
    let n = first(v);
    let m = second(v);
    Pair { n, m }
}

/// The register goes to the formatter as it is: the number is the lowest of what it holds.
#[inline(never)]
fn quad_text(q: Quad) -> String { q.n.to_string() }

#[allow(improper_ctypes_definitions)]
#[inline(never)]
extern "C" fn pair_text(p: Pair) -> String { p.m.to_string() }

/// Every other number of it is 5 as well, which is what the first of `q` is when `v` starts with 4.
#[allow(dead_code)]
struct Wide { before: [u64; 8], q: Quad, after: [u32; 8] }

#[inline(never)]
fn handed(w: Wide) -> Wide { black_box(w) }

#[inline(never)]
fn frame(w: &mut [u8; 24], n: &u32, f: &[u8; 16]) {
    w[..8].copy_from_slice(&u64::from(*n).to_le_bytes());
    w[8..].copy_from_slice(f);
}

#[inline(never)]
fn size_of_frame(w: &[u8; 24]) -> u32 { u32::from_le_bytes([w[7], w[8], w[9], w[10]]) }

// By a name of its own, each takes its arguments as they are written here: the optimised build loads and stores in it.
#[no_mangle]
#[inline(never)]
pub fn beside_widen(w: &mut i64, n: &i32) { *w = i64::from(*n); }

#[no_mangle]
#[inline(never)]
pub fn beside_upper(w: &i64) -> i32 {
    (*w >> 32) as i32 // UPPER
}

#[inline(never)]
fn text(n: i32) -> String { n.to_string() }

#[inline(never)]
fn fill(p: &mut Pair, v: &[u32]) {
    p.n = first(v); // FILLED
    black_box(&mut *p);
    p.m = v[1];
}

#[inline(never)]
extern "C" fn get(p: &Pair) -> Pair { *p }

#[inline(never)]
fn next(raw: &u64, by: &u64) -> u64 {
    raw + by // NEXT
}

#[inline(never)]
fn aligned(raw: &u64, by: &u64) -> u32 {
    let key = next(raw, by);
    let (index, size) = (key as u32, (key >> 32) as u32);
    index - index % size // ALIGNED
}

#[inline(never)]
fn scaled(raw: &u64, by: &u64) -> u32 {
    let key = next(raw, by);
    let (index, all) = (key as u32, (key >> 32) as u32);
    index * (all / index) // SCALED
}

#[inline(never)]
fn apart(raw: &u64, by: &u64, size: &u32) -> u32 {
    let index = next(raw, by) as u32;
    index - index % size // APART
}

#[inline(never)]
fn plus(raw: &u64, by: &u64) -> u32 {
    let key = next(raw, by);
    let (index, bonus) = (key as u32, (key >> 32) as u32);
    index + bonus % index.min(4) // PLUS
}

#[inline(never)]
fn rounded(raw: &u64, by: &u64) -> u32 {
    let n = next(raw, by);
    (n - n % 4) as u32
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().expect("a mode");
    let v: Vec<u32> = black_box(args.map(|a| a.parse().unwrap()).collect()); // PARSED
    let keys: Vec<u64> = black_box(vec![4 << 32 | 11, 13 << 32 | 11, 11, 1]);
    let sizes: Vec<u32> = black_box(vec![4]);
    println!("start");
    match mode.as_str() {
        "quad" => assert_eq!(quad_text(quad(&v)), "9"),
        "quadkept" => { let q = quad(&v); println!("kept"); assert_eq!(quad_text(*black_box(&q)), "9") }
        "quadmoved" => {
            let w = handed(Wide { before: black_box([5; 8]), q: quad(&v), after: black_box([5; 8]) });
            println!("kept");
            let w = black_box(handed(w));
            assert_eq!(quad_text(*black_box(&w.q)), "9")
        }
        "pair" => assert_eq!(pair_text(pair(&v)), "9"),
        "pairread" => { let p = pair(&v); let p = *black_box(&p); assert_eq!(p.m.to_string(), "9") }
        "pairkept" => { let p = pair(&v); println!("kept"); assert_eq!(pair_text(*black_box(&p)), "9") }
        "framed" => {
            let (mut f, mut w) = ([0u8; 16], [9u8; 24]);
            f[0] = first(&v) as u8;
            black_box(&mut f);
            println!("made");
            frame(black_box(&mut w), &v[1], black_box(&f));
            assert_eq!(text(size_of_frame(black_box(&w)) as i32), "9")
        }
        "widened" => {
            let (n, mut w) = (black_box(first(&v) as i32), 0);
            println!("made");
            beside_widen(black_box(&mut w), black_box(&n));
            assert_eq!(text(beside_upper(black_box(&w))), "9")
        }
        "copied" => {
            let mut p = Pair { n: 0, m: 1 };
            fill(black_box(&mut p), &v);
            println!("filled");
            let q = *black_box(&p);
            println!("copied");
            assert_eq!((black_box(get as extern "C" fn(&Pair) -> Pair))(black_box(&q)).n.to_string(), "9")
        }
        "aligned" => assert_eq!(aligned(&keys[0], &keys[3]), 9),
        "scaled" => assert_eq!(scaled(&keys[1], &keys[3]), 9),
        "apart" => assert_eq!(apart(&keys[0], &keys[3], &sizes[0]), 9),
        "plus" => assert_eq!(plus(&keys[0], &keys[3]), 9),
        "rounded" => assert_eq!(rounded(&keys[2], &keys[3]), 9),
        _ => panic!("unknown mode"),
    }
}
