// Numbers and texts whose past holds something `explain` does not follow, each in an assert that finds it wrong. `explain` ends there, and names no line
// that the value was not in. Every marker is a comment on the line a row looks for.
//
//   unfollowed ones      the bits of a word are counted (ONES), by an instruction that `explain` does not follow; one is added to a field (PLUSONE), and the
//                        field is written as text (ONESTEXT)
//   unfollowed drifted   the count was right, and one line made it wrong (DRIFT) before the next one changed it again (DRIFTED)
//   unfollowed beside    the count is multiplied (PRODUCT) by a number that a loop in another function made (PRICE)
//   unfollowed lane      a field (COUNT) is beside four bytes that an instruction writes from one lane of a vector register (LANE), which `explain` took for
//                        a longer store; then it is written as text (LANETEXT)
//   unfollowed below     the same (HELD, BELOW), and then one is added to the field (ONEMORE)
//   unfollowed swapped   the field (KEPT) is compared with 0 by an instruction that would have put a 7 there (SWAP), and does not say whether it did; then
//                        one is added (PLUS)
//   unfollowed converted one is added (MADE), and the struct is copied through a vector register; between the load and the store of it, a number is converted
//                        to an integer in the general register of the same number (CONVERTED)
//   unfollowed filled    the same (SET), and one lane of the vector register before it is loaded (FILLED)
//   unfollowed replaced  the same (WHOLE), and another lane of the same register is replaced (REPLACED)
//   unfollowed refused   a `compare_exchange` finds another number than it asks for (REFUSED) and leaves the one that is there; then one is added (ADDED)
//   unfollowed exchanged a `compare_exchange` finds the number it asks for and puts another there (EXCHANGED); then one is added (AFTER)
//   unfollowed mixed     the text of 201 is copied (MIXED) from a table of the numbers from 100 to 999, at an index made of two numbers that are both 201: one
//                        is added to the first (HALF), and the second is the upper half of a word (OTHER), which `explain` does not take apart
//   unfollowed mixedback the same with the two the other way round
//   unfollowed low       two numbers are copied in one register, and the first is taken out of it (LOW), which leaves 0 for the second, where a 5 was (FIVE)
//   unfollowed part      a part of the string "0123456789", whose address is read from memory, is copied (COPIED); it reads as a table of digits does
use std::hint::black_box;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

struct Reply { status: u32, items: usize }

#[repr(C)]
struct Row { lanes: [u32; 8], count: u32 }

/// The size of a vector register, with the number in its first lane.
#[repr(C)]
#[derive(Default)]
struct Quad { count: u32, rest: [u32; 3] }

/// Two numbers that fit one register.
#[repr(C)]
#[derive(Clone, Copy)]
struct Pair { status: u32, errors: u32 }

/// The three digits of each number from 100 to 999, as the `http` crate has them.
static CODES: [u8; 2700] = codes();

const fn codes() -> [u8; 2700] {
    let (mut t, mut i) = ([0; 2700], 0);
    while i < 900 {
        let n = i + 100;
        t[3 * i] = b'0' + (n / 100) as u8;
        t[3 * i + 1] = b'0' + (n / 10 % 10) as u8;
        t[3 * i + 2] = b'0' + (n % 10) as u8;
        i += 1;
    }
    t
}

#[repr(C)]
struct Two { first: u16, wide: [u16; 2] }

#[inline(never)]
fn ones(mask: u64) -> String {
    let mut r = Reply { status: 0, items: 0 };
    r.status = mask.count_ones(); // ONES
    r.status += 1; // PLUSONE
    black_box(&r.items);
    format!("s={}", r.status) // ONESTEXT
}

#[inline(never)]
fn drifted(mask: u64) -> u32 {
    let n = mask.count_ones(); // COUNTED
    let a = n + 3; // DRIFT
    let b = a - 1; // DRIFTED
    b
}

#[inline(never)]
fn price() -> u32 {
    let mut t = 0;
    while t < 49 {
        t += 7; // PRICE
    }
    t
}

#[inline(never)]
fn beside(mask: u64) -> u32 {
    let ones = mask.count_ones(); // ONE
    let each = price();
    ones * each // PRODUCT
}

#[inline(never)]
fn lane(n: u32) -> String {
    let mut r = Row { lanes: [0; 8], count: 0 };
    r.count = n; // COUNT
    unsafe { std::arch::asm!("dup v0.4s, {v:w}", "st1 {{v0.s}}[1], [{to}]", v = in(reg) 7u32, to = in(reg) r.lanes.as_mut_ptr(), out("v0") _) } // LANE
    let n = black_box(&r).count;
    format!("s={}", n) // LANETEXT
}

#[inline(never)]
fn below(n: u32) -> u32 {
    let mut r = Row { lanes: [0; 8], count: 0 };
    r.count = n; // HELD
    unsafe { std::arch::asm!("dup v0.4s, {v:w}", "st1 {{v0.s}}[1], [{to}]", v = in(reg) 7u32, to = in(reg) r.lanes.as_mut_ptr(), out("v0") _) } // BELOW
    let r = black_box(&r);
    r.count + 1 // ONEMORE
}

#[inline(never)]
fn swapped(n: u32) -> u32 {
    let mut r = Row { lanes: [0; 8], count: 0 };
    r.count = n; // KEPT
    unsafe { std::arch::asm!(".arch_extension lse", "cas wzr, {v:w}, [{to}]", v = in(reg) 7u32, to = in(reg) &raw mut r.count) } // SWAP
    let r = black_box(&r);
    r.count + 1 // PLUS
}

#[inline(never)]
fn converted(n: u32) -> u32 {
    let (mut from, mut to) = (Quad::default(), Quad::default());
    from.count = n + 1; // MADE
    unsafe { std::arch::asm!("ldr q1, [{f}]", "fcvtzs w1, s2", "str q1, [{t}]", f = in(reg) &raw const from, t = in(reg) &raw mut to, in("s2") 3f32, out("x1") _, out("v1") _) } // CONVERTED
    black_box(&to).count
}

#[inline(never)]
fn filled(n: u32) -> u32 {
    let (mut from, mut to) = (Quad::default(), Quad::default());
    from.count = n + 1; // SET
    unsafe { std::arch::asm!("ldr q1, [{f}]", "ld1 {{v0.s}}[0], [{o}]", "str q1, [{t}]", f = in(reg) &raw const from, o = in(reg) &7u32, t = in(reg) &raw mut to, out("v0") _, out("v1") _) } // FILLED
    black_box(&to).count
}

#[inline(never)]
fn replaced(n: u32) -> u32 {
    let (mut from, mut to) = (Quad::default(), Quad::default());
    from.count = n + 1; // WHOLE
    unsafe { std::arch::asm!("ldr q1, [{f}]", "mov v1.s[2], {v:w}", "str q1, [{t}]", f = in(reg) &raw const from, v = in(reg) 7u32, t = in(reg) &raw mut to, out("v1") _) } // REPLACED
    black_box(&to).count
}

#[inline(never)]
fn refused(n: u32) -> u32 {
    let count = AtomicU32::new(n);
    let _ = black_box(&count).compare_exchange(5, 7, Relaxed, Relaxed); // REFUSED
    count.load(Relaxed) + 1 // ADDED
}

#[inline(never)]
fn exchanged(n: u32) -> u32 {
    let count = AtomicU32::new(5);
    let _ = black_box(&count).compare_exchange(5, n, Relaxed, Relaxed); // EXCHANGED
    count.load(Relaxed) + 1 // AFTER
}

#[inline(never)]
fn mixed(n: u16, m: u16, back: bool) -> String {
    let mut t = Two { first: n, wide: [0; 2] };
    t.first += 1; // HALF
    unsafe { (&raw mut t.wide).cast::<u32>().write_unaligned(u32::from(m) << 16 | 1) } // OTHER
    let t = black_box(&t);
    let index = |n: u16| usize::from(n - 100);
    let at = if back { index(t.wide[1]) + 2 * index(t.first) } else { index(t.first) + 2 * index(t.wide[1]) };
    let mut s = Vec::from(&b"s="[..]);
    s.extend_from_slice(&CODES[at..at + 3]); // MIXED
    String::from_utf8(s).unwrap()
}

#[inline(never)]
fn low(n: u32) -> Pair {
    let mut p = Pair { status: 200, errors: 0 };
    p.errors = n; // FIVE
    let both: u64 = unsafe { std::mem::transmute(black_box(p)) };
    unsafe { std::mem::transmute(both as u32 as u64) } // LOW
}

#[inline(never)]
fn part(text: &str) -> String {
    let mut s = String::from("s=");
    s.push_str(&text[1..5]); // COPIED
    s
}

fn main() {
    let texts = vec!["0123456789"];
    println!("start");
    let mode = std::env::args().nth(1).expect("a mode");
    match mode.as_str() {
        "ones" => assert_eq!(ones(black_box(0xffff_ffff_ffff)), "s=47"),
        "drifted" => assert_eq!(drifted(black_box(0x7fff_ffff_ffff)), 47),
        "beside" => assert_eq!(beside(black_box(4)), 48),
        "lane" => assert_eq!(lane(black_box(49)), "s=48"),
        "below" => assert_eq!(below(black_box(48)), 48),
        "swapped" => assert_eq!(swapped(black_box(48)), 48),
        "converted" => assert_eq!(converted(black_box(48)), 48),
        "filled" => assert_eq!(filled(black_box(48)), 48),
        "replaced" => assert_eq!(replaced(black_box(48)), 48),
        "refused" => assert_eq!(refused(black_box(48)), 48),
        "exchanged" => assert_eq!(exchanged(black_box(48)), 48),
        "mixed" => assert_eq!(mixed(black_box(200), black_box(201), false), "s=200"),
        "mixedback" => assert_eq!(mixed(black_box(200), black_box(201), true), "s=200"),
        "low" => assert_eq!(black_box(low(black_box(5))).errors, 5),
        "part" => assert_eq!(part(black_box(&texts)[0]), "s=1235"),
        _ => panic!("unknown mode"),
    }
}
