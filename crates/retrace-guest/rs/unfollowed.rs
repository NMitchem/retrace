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
//
// And numbers that were only moved, where `explain` once stopped or said that the move made them:
//
//   unfollowed widened   one is added to a sum in one function (SUMMED), and another widens the sum to 64 bits (WIDENED) for its struct (ROW)
//   unfollowed signed    the same of a number below zero (TAKEN, SIGNED, SIGNEDROW)
//   unfollowed field     one is added to a `u32` field (FIELD), which is widened for another struct (WIDER)
//   unfollowed cut       a `u64` that is stored (WIDE) is cut to 32 bits and widened again (CUT), and lost nothing by it
//   unfollowed packed    a number that is one too high (ONEHIGH) is returned in one register with another beside it (PACKED)
//
// And a product (PRODUCED) that another line makes another number, whose lowest byte is still the product's in all but the first:
//
//   unfollowed cast      210003 is cast to `u16` (CAST)
//   unfollowed masked    the lowest byte of 2100 is kept (MASKED)
//   unfollowed flipped   a bit of 4148 is flipped (FLIPPED)
//   unfollowed unset     the same bit is cleared (UNSET)
//   unfollowed less      4096 is taken from it (LESS)
//   unfollowed mapped    the lowest byte of each number of a list is kept by a closure (MAPPED)
//
// And values that were moved by the system, or before it was asked for something:
//
//   unfollowed page      a byte is read (LOADED) from a page of a system library that nothing read before
//   unfollowed sentpage  the same bytes are sent through a socket (SENTPAGE) and then read
//   unfollowed twosends  a number goes through a socket in two sends from one buffer (FIRSTHALF), which is filled again between them (REFILLED)
//   unfollowed relayed   the same, and is sent on whole through a second socket
//   unfollowed inplace   the same as the first, read into the number that the assert compares
//   unfollowed digit     a number's sign is written in the text (SIGN), and its digit comes from before a system call in a register
//   unfollowed cleared   one function makes a 0, and two more add one to it and shift that away
use std::hint::black_box;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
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

struct Items { id: u32, items: u64 }
struct Change { id: u32, by: i64 }
struct Count { id: u32, count: u32 }
struct Wide { id: u32, wide: u64 }

#[inline(never)]
fn total(v: &[u32]) -> u32 {
    let mut t = 0; // ZEROSUM
    for x in v { t += x; }
    t + 1 // SUMMED
}

#[inline(never)]
fn widened(v: &[u32]) -> Items {
    let t = total(v);
    let items = t as u64; // WIDENED
    Items { id: 7, items } // ROW
}

#[inline(never)]
fn change(v: &[i32]) -> i32 {
    let mut t = 0; // ZERODIFF
    for x in v { t += x; }
    t - 1 // TAKEN
}

#[inline(never)]
fn signed(v: &[i32]) -> Change {
    let t = change(v);
    let by = t as i64; // SIGNED
    Change { id: 7, by } // SIGNEDROW
}

#[inline(never)]
fn count_up(c: &mut Count) { c.count += 1; } // FIELD

#[inline(never)]
fn wider(c: &Count) -> Items { Items { id: c.id, items: c.count as u64 } } // WIDER

fn field(n: u32) -> Items {
    let mut c = Count { id: 1, count: n };
    count_up(black_box(&mut c));
    wider(black_box(&c))
}

#[inline(never)]
fn wide(w: &mut Wide, n: u64) { w.wide = n; } // WIDE

#[inline(never)]
fn narrowed(w: &Wide) -> Items { Items { id: w.id, items: w.wide as u32 as u64 } } // CUT

fn cut(n: u64) -> Items {
    let mut w = Wide { id: 1, wide: 0 };
    wide(black_box(&mut w), n);
    narrowed(black_box(&w))
}

#[inline(never)]
fn produce(w: &mut Wide, a: u64, b: u64) { w.wide = a.wrapping_mul(b); } // PRODUCED

fn product(a: u64, b: u64) -> Wide {
    let mut w = Wide { id: 1, wide: 0 };
    produce(black_box(&mut w), black_box(a), black_box(b));
    w
}

#[inline(never)]
fn cast(w: &Wide) -> Items { Items { id: w.id, items: w.wide as u16 as u64 } } // CAST

#[inline(never)]
fn masked(w: &Wide) -> Items { Items { id: w.id, items: w.wide & 0xff } } // MASKED

#[inline(never)]
fn flipped(w: &Wide) -> Items { Items { id: w.id, items: w.wide ^ 0x1000 } } // FLIPPED

#[inline(never)]
fn unset(w: &Wide) -> Items { Items { id: w.id, items: w.wide & !0x1000 } } // UNSET

#[inline(never)]
fn less(w: &Wide) -> Items { Items { id: w.id, items: w.wide.wrapping_sub(0x1000) } } // LESS

#[inline(never)]
fn mapped(w: &Wide) -> Vec<u64> {
    [w.wide, w.wide + 1].iter().map(|n| n & 0xff).collect() // MAPPED
}

#[inline(never)]
fn packed(n: u32, m: u32) -> Pair {
    let status = n + 1; // ONEHIGH
    Pair { status, errors: m } // PACKED
}

extern "C" { static in6addr_loopback: [u8; 16]; }

#[inline(never)]
fn page() -> Change { Change { id: 1, by: unsafe { in6addr_loopback[15] }.into() } } // LOADED

#[inline(never)]
fn sentpage() -> [u8; 16] {
    let (mut a, mut b) = UnixStream::pair().unwrap();
    a.write_all(unsafe { &in6addr_loopback }).unwrap(); // SENTPAGE
    let mut got = [0; 16];
    b.read_exact(&mut got).unwrap();
    got
}

/// `n`, sent in two halves from one buffer.
#[inline(never)]
fn halves(to: &mut UnixStream, n: u64) {
    let mut half = [0; 4];
    half.copy_from_slice(&n.to_le_bytes()[..4]); // FIRSTHALF
    to.write_all(black_box(&half)).unwrap();
    half.copy_from_slice(&n.to_le_bytes()[4..]); // REFILLED
    to.write_all(black_box(&half)).unwrap();
}

#[inline(never)]
fn twosends(n: u64, to: &mut Items) {
    let (mut a, mut b) = UnixStream::pair().unwrap();
    halves(&mut a, n);
    let mut got = [0; 8];
    b.read_exact(&mut got).unwrap();
    to.items = u64::from_le_bytes(got);
}

#[inline(never)]
fn inplace(n: u64, to: &mut Items) {
    let (mut a, mut b) = UnixStream::pair().unwrap();
    halves(&mut a, n);
    // SAFETY: the eight bytes of the number, which any bytes make.
    b.read_exact(unsafe { std::slice::from_raw_parts_mut((&raw mut to.items).cast(), 8) }).unwrap();
}

#[inline(never)]
fn relayed(n: u64, to: &mut Items) {
    let ((mut a, mut b), (mut c, mut d)) = (UnixStream::pair().unwrap(), UnixStream::pair().unwrap());
    halves(&mut a, n);
    let mut got = [0; 8];
    b.read_exact(&mut got).unwrap();
    c.write_all(&got).unwrap();
    let mut last = [0; 8];
    d.read_exact(&mut last).unwrap();
    to.items = u64::from_le_bytes(last);
}

// Without lines: a byte copied through a register that holds it over a system call (getpid); and a 0, one more, and the upper half of that, which is 0.
std::arch::global_asm!(
    ".p2align 2", "_carry:", "ldrb w9, [x0]", "mov x16, #20", "svc #0x80", "strb w9, [x1]", "ret",
    "_zero:", "movi v0.2d, #0", "fmov w0, s0", "ret", "_more:", "add x0, x0, #1", "ret", "_upper:", "lsr x0, x0, #32", "ret",
);
extern "C" {
    fn carry(from: *const u8, to: *mut u8);
    fn zero() -> u64;
    fn more(n: u64) -> u64;
    fn upper(n: u64) -> u64;
}

#[inline(never)]
fn digit(n: &[u8]) -> String {
    let mut s = vec![b'n', b'=', 0, 0];
    s[2] = black_box(b'-'); // SIGN
    unsafe { carry(n.as_ptr(), s.as_mut_ptr().add(3)) }
    String::from_utf8(s).unwrap()
}

#[inline(never)]
fn cleared() -> u64 { unsafe { upper(more(zero())) } }

fn main() {
    let texts = vec!["0123456789"];
    println!("start");
    let mode = std::env::args().nth(1).expect("a mode");
    match mode.as_str() {
        "ones" => assert_eq!(ones(black_box(0xffff_ffff_ffff)), "s=47"),
        "drifted" => assert_eq!(drifted(black_box(0x7fff_ffff_ffff)), 47),
        "beside" => assert_eq!(beside(black_box(4)), 48),
        "lane" => assert_eq!(lane(black_box(49)), "s=48"), // LANEFROM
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
        "widened" => assert_eq!(black_box(widened(black_box(&[1, 2, 3]))).items, 6),
        "signed" => assert_eq!(black_box(signed(black_box(&[-1, -2, -3]))).by, -6),
        "field" => assert_eq!(black_box(field(black_box(12))).items, 12),
        "cut" => assert_eq!(black_box(cut(black_box(77))).items, 76),
        "cast" => assert_eq!(black_box(cast(black_box(&product(70001, 3)))).items, 5),
        "masked" => assert_eq!(black_box(masked(black_box(&product(700, 3)))).items, 5),
        "flipped" => assert_eq!(black_box(flipped(black_box(&product(1037, 4)))).items, 5),
        "unset" => assert_eq!(black_box(unset(black_box(&product(1037, 4)))).items, 5),
        "less" => assert_eq!(black_box(less(black_box(&product(1037, 4)))).items, 5),
        "mapped" => assert_eq!(black_box(mapped(black_box(&product(700, 3))))[0], 5),
        "packed" => assert_eq!(black_box(packed(black_box(5), black_box(9))).status, 5),
        "page" => assert_eq!(black_box(page()).by, 5),
        "sentpage" => assert_eq!(black_box(sentpage())[15], 5),
        "twosends" => {
            let mut r = Items { id: 1, items: 0 };
            twosends(black_box(3 << 32 | 9), black_box(&mut r));
            assert_eq!(black_box(&r).items, 9)
        }
        "relayed" => {
            let mut r = Items { id: 1, items: 0 };
            relayed(black_box(3 << 32 | 9), black_box(&mut r));
            assert_eq!(black_box(&r).items, 9)
        }
        "inplace" => {
            let mut r = Items { id: 1, items: 0 };
            inplace(black_box(3 << 32 | 9), black_box(&mut r));
            assert_eq!(black_box(&r).items, 9)
        }
        "digit" => assert_eq!(digit(black_box(b"5")), "n=5"),
        "cleared" => assert_eq!(black_box(cleared()), 5),
        _ => panic!("unknown mode"),
    }
}
