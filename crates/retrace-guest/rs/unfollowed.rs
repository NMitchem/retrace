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
//   unfollowed part      a part of the string "0123456789", whose address is read from memory, is copied (COPIED); it reads as a table of digits does
use std::hint::black_box;

struct Reply { status: u32, items: usize }

#[repr(C)]
struct Row { lanes: [u32; 8], count: u32 }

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
    unsafe { std::arch::asm!("cas wzr, {v:w}, [{to}]", v = in(reg) 7u32, to = in(reg) &raw mut r.count) } // SWAP
    let r = black_box(&r);
    r.count + 1 // PLUS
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
        "part" => assert_eq!(part(black_box(&texts)[0]), "s=1235"),
        _ => panic!("unknown mode"),
    }
}
