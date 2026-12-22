// Numbers and texts whose past holds what `explain` does not follow, each in a string that an assert finds wrong. Every marker is a comment on the line a
// row looks for.
//
//   unfollowed ones      the bits of a word are counted (ONES), by an instruction that `explain` does not follow; one is added to a field (PLUSONE), and the
//                        field is written as text (ONESTEXT)
//   unfollowed bare      the count itself is written as text (BARETEXT)
//   unfollowed scaled    the program writes a number itself, each digit looked up in a table of digits by an index computed in floating point (SCALED)
//   unfollowed packed    two decimal digits packed into a byte, each looked up in the same table (PACKED): no register ever holds the number
//   unfollowed masked    the same, and each character is cut to seven bits before it is stored (MASKED)
//   unfollowed literal   a string of digits in the code, whose address is read from memory, is copied
//   unfollowed alphabet  the same of the string of the ten digits, which reads as a table of digits does
use std::hint::black_box;

static DIGITS: &[u8; 10] = b"0123456789";

struct Reply { status: u32, items: usize }

#[inline(never)]
fn ones(mask: u64) -> String {
    let mut r = Reply { status: 0, items: 0 };
    r.status = mask.count_ones(); // ONES
    r.status += 1; // PLUSONE
    black_box(&r.items);
    format!("s={}", r.status) // ONESTEXT
}

#[inline(never)]
fn bare(mask: u64) -> String {
    let n = mask.count_ones(); // BARE
    format!("s={}", n) // BARETEXT
}

#[inline(never)]
fn scaled(share: f64) -> String {
    let mut s = String::from("s=");
    for scale in [10.0, 100.0] {
        s.push(DIGITS[(share * scale) as usize % 10] as char); // SCALED
    }
    s
}

#[inline(never)]
fn packed(day: u8) -> String {
    let mut s = String::from("s=");
    s.push(DIGITS[(day >> 4) as usize] as char); // PACKED
    s.push(DIGITS[(day & 15) as usize] as char);
    s
}

#[inline(never)]
fn masked(day: u8) -> [u8; 4] {
    let mut s = *b"s=00";
    s[2] = DIGITS[(day >> 4) as usize] & 0x7f; // MASKED
    s[3] = DIGITS[(day & 15) as usize] & 0x7f;
    s
}

#[inline(never)]
fn copied(text: &str) -> String {
    let mut s = String::from("s=");
    s.push_str(text);
    s
}

fn main() {
    let texts = vec!["57", "0123456789"];
    println!("start");
    let mode = std::env::args().nth(1).expect("a mode");
    let (left, right) = match mode.as_str() {
        "ones" => (ones(black_box(0xffff_ffff_ffff)), "s=47"),
        "bare" => (bare(black_box(0xffff_ffff_ffff)), "s=47"),
        "scaled" => (scaled(black_box(0.575)), "s=47"),
        "packed" => (packed(black_box(0x57)), "s=47"),
        "masked" => (std::str::from_utf8(&masked(black_box(0x57))).unwrap().to_string(), "s=47"),
        "literal" => (copied(black_box(&texts)[0]), "s=47"),
        "alphabet" => (copied(black_box(&texts)[1]), "s=1123456789"),
        _ => panic!("unknown mode"),
    };
    assert_eq!(left, right);
}
