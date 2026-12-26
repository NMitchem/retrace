//! M67: numbers that a program reads from text and computes with, and the tables of constants that such a number chooses from. `parsed MODE TEXT`.
use std::hint::black_box;

const PRICES: [u32; 4] = [120, 350, 80, 999];
static RATES: [u32; 4] = [15, 25, 35, 45];

extern "C" {
    fn hist(text: *const std::ffi::c_char) -> i32;
    fn below_c(text: *const std::ffi::c_char) -> i32;
    fn segs(of: *mut u32);
    fn segkey(s: *const u32, x: u32) -> u32;
    fn segtop(s: *const u32, x: u32) -> u32;
    fn segshort(s: *const u32, x: u32) -> u32;
    fn segsum(s: *const u32, x: u32) -> u32;
    fn segnext(s: *mut u32, x: u32) -> u32;
    fn seglonger(s: *mut u32, x: u32) -> u32;
    fn segplace(s: *mut u32, x: u32) -> u32;
    fn pagesum(s: *const u32, t: *const u32) -> u32;
    fn nextin12(n: *const u32) -> u32;
    fn segadd(s: *mut u32, t: *const u32);
    fn segshift(s: *mut u32, x: u32) -> u32;
    fn segput(s: *mut u32, id: u32, len: u32);
    fn lastclear(s: *mut u32);
    fn idclear(s: *mut u32);
    fn lenup(s: *const u32, x: u32) -> u32;
    fn pxput(p: *mut u16, r: u32, g: u32, b: u32);
    fn pxof(r: u32, g: u32, b: u32) -> u16;
    fn pxkeep(p: u16, to: *mut u16);
    fn red(p: *const u16) -> u32;
    fn segturn(word: *mut u32);
    fn segsigned(s: *const u32) -> i32;
    fn ahead(n: *const u32, x: u32) -> u32;
    fn segat(at: u32, x: u32) -> u32;
    fn u8dbl(n: u32) -> u32;
    fn u16dblinc(n: u32) -> u32;
    fn nibbles(a: u32, b: u32) -> u32;
    fn packed(n: *const u32, x: u32) -> u32;
    fn ring(n: u32) -> u32;
}

/// The sums of c/sums_c.c, each with the words that it is of.
macro_rules! sums {
    ($($words:expr => $($name:ident)*;)*) => {
        extern "C" { $($(fn $name(n: *const u32, x: u32) -> u32;)*)* }
        type Sum = unsafe extern "C" fn(*const u32, u32) -> u32;
        fn sum(mode: &str) -> Option<(Sum, Vec<u32>)> {
            match mode { $($(stringify!($name) => Some(($name, $words)),)*)* _ => None }
        }
    };
}
sums! {
    vec![45, 7, 8, 1000, 70_021, 0] => sum_up7 sum_up8 sum_up16 sum_by15 sum_by8 sum_dn1 sum_dn7 sum_dn8 sum_dbl sum_upm7 sum_upm8 sum_shm7 sum_shm8 sum_mmn sum_selfs sum_mul3 sum_mul24 sum_neg sum_neg3 sum_xor sum_pgup sum_pgnx sum_pgmk sum_two sum_sub sum_add0 sum_carry sum_avg sum_shl sum_hi;
    vec![SEGMENT] => sum_len1 sum_lenm sum_lend sum_len3 sum_lenid sum_lens sum_lenand sum_len8 sum_half sum_halfu sum_lenby sum_lenpp;
    vec![SEGMENT, SECOND] => sum_idsum;
    vec![9 | 43 << 5 | 21 << 11] => sum_px27;
    vec![5 | 1_000_003 << 3] => sum_len3up;
}
/// 300 and 1000003 as members of one word, and 9 and 77.
const SEGMENT: u32 = 300 | 1_000_003 << 12;
const SECOND: u32 = 9 | 77 << 12;

/// `f` of the text as C has it.
fn in_c(text: &str, f: unsafe extern "C" fn(*const std::ffi::c_char) -> i32) -> i32 {
    let text = std::ffi::CString::new(text).unwrap();
    pause();
    unsafe { f(text.as_ptr()) }
}

/// The text as it is in memory that the program wrote, and a system call after that.
fn read(text: &str) -> String {
    let text = black_box(text.to_string());
    pause();
    text
}

fn pause() { println!("-"); }

#[inline(never)]
fn number(word: &str) -> u32 {
    word.parse().unwrap() // NUMBER
}

#[inline(never)]
fn two(text: &str, by: char) -> (u32, u32) {
    let (a, b) = text.split_once(by).unwrap();
    (number(a), number(b))
}

#[inline(never)]
fn order(text: &str) -> u32 {
    let (kind, count) = two(text, ' ');
    PRICES[kind as usize] * count // ORDER
}

#[inline(never)]
fn rate(text: &str) -> u32 {
    let (kind, count) = two(text, ' ');
    RATES[kind as usize] * count // RATE
}

#[inline(never)]
fn minutes(text: &str) -> u32 {
    let (hours, minutes) = two(text, ':');
    hours * 60 + minutes // MINUTES
}

#[inline(never)]
fn eightfold(text: &str) -> u32 {
    let n = number(text);
    n * 8 // EIGHTFOLD
}

#[inline(never)]
fn after(text: &str) -> u32 {
    let kind = number(text);
    PRICES[kind as usize] + 1 // AFTER
}

#[inline(never)]
fn next(text: &str) -> u32 {
    let n = number(text);
    n + 1 // NEXT
}

#[inline(never)]
fn below(text: &str) -> i32 {
    let n: i32 = text.parse().unwrap();
    n * 2 // BELOW
}

#[inline(never)]
fn month(text: &str) -> u32 {
    let (month, day) = two(text, ' ');
    let date = month << 5 | day; // DATE
    (date >> 5) & 7 // MONTH
}

#[inline(never)]
fn cast(text: &str) -> u8 {
    let n = number(text);
    n as u8 // CAST
}

#[inline(never)]
fn both(text: &str) -> u32 {
    let n = number(text);
    n * 2 + u32::from(text.as_bytes()[0]) // BOTH
}

#[inline(never)]
fn digit(text: &str) -> u32 {
    let n = u32::from(text.as_bytes()[1] - b'0'); // DIGIT
    n * 80 // DIGITS
}

#[inline(never)]
fn added(n: &u8) -> u32 {
    u32::from(*n) + 200 // ADDED
}

#[inline(never)]
fn folded(text: &str) -> u32 {
    RATES[usize::from(text.as_bytes()[0] - b'1')] * 3 // FOLDED
}

/// The digits of a text, read one by one, whatever lies between them.
#[inline(never)]
fn digits(text: &str) -> u32 {
    let mut n = 0;
    for b in text.bytes() {
        if b.is_ascii_digit() { n = n * 10 + u32::from(b - b'0'); } // EACH
    }
    n
}

#[inline(never)]
fn clock(text: &str) -> u32 {
    let (mut all, mut n) = (0, 0);
    for b in text.bytes() {
        if b == b':' { (all, n) = (n * 60, 0); } else { n = n * 10 + u32::from(b - b'0'); } // CLOCK
    }
    all + n // SUM
}

#[inline(never)]
fn masked(at: &usize) -> u32 {
    static RING: [u32; 8] = [11, 12, 13, 14, 15, 16, 17, 18];
    RING[*black_box(at) & 7] * 3 // MASKED
}

#[inline(never)]
fn among(text: &str, own: &u32) -> u32 {
    let (kind, count) = two(text, ' ');
    let of = [7, *own, 9]; // AMONG
    of[kind as usize] * count // CHOSEN
}

/// The entry was right where it came from, or it was not: that is where the chase goes on.
#[inline(never)]
fn picked(text: &str, own: &u32) -> u32 {
    let kind = number(text);
    let of = [7, *own, 9]; // FILLED
    of[kind as usize] + 1 // PICKED
}

#[inline(never)]
fn version(text: &str) -> u32 {
    let (major, minor) = two(text, '.');
    let packed = major << 16 | minor; // PACKED
    packed >> 8 // MAJOR
}

/// Read twice, and each time all of it.
#[inline(never)]
fn twice(text: &str) -> u32 {
    let (a, b) = (number(text), number(text));
    a + b // TWICE
}

/// An entry before the one of its number.
#[inline(never)]
fn before(text: &str) -> u32 {
    let kind = number(text);
    RATES[kind as usize - 1] * 3 // BEFORE
}

/// Each letter and digit is worth its place in the alphabet of hex numbers.
#[inline(never)]
fn hex(text: &str) -> u32 {
    let mut n = 0;
    for b in text.bytes() {
        n = n * 16 + match b { b'0'..=b'9' => u32::from(b - b'0'), _ => u32::from(b - b'a') + 10 }; // HEX
    }
    n
}

#[inline(never)]
fn nibble(b: &u8) -> u32 {
    static WORTH: [u32; 16] = [20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35];
    WORTH[usize::from(*black_box(b) >> 4)] * 3 // NIBBLE
}

/// A mask clears the lowest bits of an entry, or of the number itself, and all of it was calculated with.
#[inline(never)]
fn rounded(text: &str) -> u32 {
    RATES[number(text) as usize] & !7 // ROUNDED
}

#[inline(never)]
fn lowered(text: &str) -> u32 {
    number(text) & !7 // LOWERED
}

#[inline(never)]
fn raised(text: &str) -> u32 {
    (number(text) + 8) & !7 // RAISED
}

#[inline(never)]
fn kept(text: &str, own: &u32) -> u32 {
    let kind = number(text);
    let of = [7, *own, 9]; // KEPT
    of[kind as usize] & !7 // CLEARED
}

/// Two numbers of a text, and the program makes one of them.
#[inline(never)]
fn cell(text: &str) -> u32 {
    let (row, column) = two(text, ',');
    row * 10 + column // CELL
}

static GRID: [u32; 100] = { let (mut grid, mut i) = ([0; 100], 0); while i < 100 { grid[i] = 1000 + i as u32; i += 1; } grid };

#[inline(never)]
fn grid(text: &str) -> u32 {
    let (row, column) = two(text, ',');
    GRID[(row * 10 + column) as usize] * 3 // GRID
}

#[inline(never)]
fn millis(text: &str) -> u32 {
    let (seconds, millis) = two(text, ',');
    seconds * 1000 + millis // MILLIS
}

/// A number that has more digits than fit is what is left of it.
#[inline(never)]
fn wrapped(text: &str) -> u32 {
    let mut n = 0u32;
    for b in text.bytes() {
        n = n.wrapping_mul(10).wrapping_add(u32::from(b - b'0')); // WRAPPED
    }
    n
}

#[inline(never)]
fn wrapped_twice(text: &str) -> u32 {
    wrapped(text).wrapping_mul(2) // WRAPPED_TWICE
}

/// Two parts of a number, with bits between them that did not go in.
#[inline(never)]
fn apart(text: &str) -> u32 {
    let n = number(text);
    (n & 3) + (n >> 4 & 3) // APART
}

/// The comparison is not of the index.
#[inline(never)]
fn flagged(at: &usize, own: &u32, flag: &u32) -> u32 {
    let of = black_box([7, *own, 9]);
    let at = if *flag == 1 { 0 } else { *black_box(at) };
    unsafe { *of.get_unchecked(at) * 3 } // FLAGGED
}

/// One of the entries is what the caller has.
#[inline(never)]
fn given(text: &str, own: u32) -> u32 {
    let kind = number(text);
    let of = [7, own, 9]; // GIVEN
    of[kind as usize] + 1 // TAKEN
}

/// A function that needs no frame, and the array is in its caller's.
#[inline(never)]
unsafe fn leaf(of: *const u32, at: usize) -> u32 {
    *of.add(at) + 1 // LEAF
}

#[inline(never)]
fn caller(at: &usize, own: &u32) -> u32 {
    let of = black_box([7, *own, 9]); // CALLER
    let n = unsafe { leaf(of.as_ptr(), *black_box(at)) };
    black_box(&of);
    n
}

/// An array that another function fills, and the same of a method of what holds it and of a closure.
#[inline(never)]
fn fill(of: &mut [u32; 4], own: &u32) {
    for (i, n) in of.iter_mut().enumerate() { *n = *black_box(own) * (i as u32 + 1); } // FILL
}

#[inline(never)]
fn filled(text: &str, own: &u32) -> u32 {
    let mut of = [0; 4];
    fill(&mut of, own);
    of[number(text) as usize] + 1 // FILLED_BY
}

struct Table { of: [u32; 4] }

impl Table {
    #[inline(never)]
    fn set(&mut self, i: usize, n: u32) { self.of[i] = n; } // SET
}

#[inline(never)]
fn table(text: &str, own: &u32) -> u32 {
    let mut all = Table { of: [5; 4] };
    all.set(2, *own);
    all.of[number(text) as usize] * 3 // GOT
}

#[inline(never)]
fn scaled(text: &str, own: &u32) -> u32 {
    let mut of = [1, 2, 3, 4];
    of.iter_mut().for_each(|n| *n *= *black_box(own)); // SCALED
    black_box(&mut of);
    of[number(text) as usize] + 1 // SCALE
}

/// An array that was filled before the last system call.
#[inline(never)]
fn paused(text: &str, own: &u32) -> u32 {
    let of = black_box([7, *own, 9]);
    pause();
    of[number(text) as usize] + 1 // PAUSED
}

/// How often each byte is in the text: a count can be the digit whose count it is.
#[inline(never)]
fn counts(text: &str) -> [u32; 128] {
    let mut of = [0; 128];
    for b in text.bytes() { of[b as usize] += 1; } // COUNTS
    of
}

/// A table that has something else than the digit of each character.
#[inline(never)]
fn weighed(text: &str) -> u32 {
    static WEIGHTS: [u32; 128] = { let mut of = [0; 128]; of[50] = 7; of };
    WEIGHTS[usize::from(text.as_bytes()[0])] + 1 // WEIGHED
}

/// A parser that looks each digit up.
#[inline(never)]
fn looked_up(text: &str) -> u32 {
    static WORTH: [u8; 128] = { let (mut of, mut i) = ([255; 128], 0); while i < 10 { of[48 + i] = i as u8; i += 1; } of };
    let mut n = 0;
    for b in text.bytes() { n = n * 10 + u32::from(WORTH[usize::from(b)]); } // LOOKED_UP
    n
}

/// A product that is too large loses its first bits, whether it is written as one or is a shift.
#[inline(never)]
fn doubled(text: &str) -> u32 {
    let n = number(text);
    n.wrapping_mul(2) // DOUBLED
}

/// The same in one byte, which the parser has as well.
#[inline(never)]
fn narrow(text: &str) -> u32 {
    let mut n = 0u8;
    for b in text.bytes() { n = n.wrapping_mul(10).wrapping_add(b - b'0'); } // NARROW
    u32::from(n) + 1 // NARROWED
}

/// A number below 0 that is cut to 32 bits, and is below 0 then too.
#[inline(never)]
fn halved(text: &str) -> i32 {
    let n: i64 = text.parse().unwrap();
    (n as i32).wrapping_sub(1) // HALVED
}

/// The second number is all in the bits that are shifted out.
#[inline(never)]
fn major(text: &str) -> u32 {
    let (major, minor) = two(text, '.');
    let (major, minor) = (major as u16, minor as u16);
    (u32::from(major) << 16 | u32::from(minor)) >> 8 // SHIFTED_OUT
}

/// Three numbers in one word, and a part of it that has some bits of two of them. Nothing is lost where they are put in their places.
#[inline(never)]
fn green(text: &str) -> u32 {
    let (red, rest) = text.split_once(' ').unwrap();
    let (red, (green, blue)) = (number(red), two(rest, ' '));
    (red << 16 | green << 8 | blue) >> 4 & 0xff // GREEN
}

/// The step of a hash, whose shift loses the first bits.
#[inline(never)]
fn hash(text: &str) -> u32 {
    let (h, c) = two(text, ' ');
    (h << 5) ^ c // HASH
}

/// A mask takes a part of the number, and a product in one byte is of all of it.
#[inline(never)]
fn low7(text: &str) -> u32 {
    (number(text) & 0x7f) + 1 // LOW7
}

#[inline(never)]
fn double8(text: &str) -> u8 {
    (number(text) as u8).wrapping_mul(2) // DOUBLE8
}

/// Both at once: the product is of what the mask left.
#[inline(never)]
fn mask_double(text: &str) -> u8 {
    ((number(text) & 0x7f) as u8).wrapping_mul(4) // MASK_DOUBLE
}

/// The same of a number in memory, and of an entry.
#[inline(never)]
fn double_there(n: &u32) -> u32 {
    n.wrapping_mul(2) // DOUBLE_THERE
}

#[inline(never)]
fn mask_there(n: &u32) -> u8 {
    ((*n & 0x7f) as u8).wrapping_mul(4) // MASK_THERE
}

#[inline(never)]
fn cut_there(n: &u64) -> u32 {
    (*n as u32).wrapping_mul(2) // CUT_THERE
}

#[inline(never)]
fn double_entry(text: &str) -> u32 {
    static LARGE: [u32; 3] = [1, 3_000_000_000, 2];
    LARGE[number(text) as usize].wrapping_mul(2) // DOUBLE_ENTRY
}

/// An entry of an array in the frame that was added to before a mask cleared its lowest bits.
#[inline(never)]
fn lifted(text: &str, own: &u32) -> u32 {
    let kind = number(text);
    let of = [7, *own, 9]; // LIFTED_OF
    (of[kind as usize] + 8) & !7 // LIFTED
}

#[inline(never)]
fn shifted(text: &str, n: &u32) -> u32 {
    *n << number(text) // SHIFTED
}

/// A field of a word that lies beside another one, whose bits a mask cleared.
static mut HEAD: u32 = 0;

#[inline(never)]
fn put_head(text: &str) {
    let n = number(text);
    unsafe { HEAD = n & 0xfff0 | 7; } // PUT_HEAD
}

#[inline(never)]
fn head(text: &str) -> u32 {
    put_head(text);
    pause();
    unsafe { (HEAD >> 4) + 1 } // HEAD
}

/// A number above 0 that is below 0 in one byte.
#[inline(never)]
fn cut_below(text: &str) -> i32 {
    i32::from(number(text) as i8) + 1 // CUT_BELOW
}

#[inline(never)]
fn cut_above(text: &str) -> u32 {
    u32::from(number(text) as u8) + 1 // CUT_ABOVE
}

/// Two bytes of an address, 192.168 of 192.168.1.1, and then the 168. That address has its highest bit set.
#[inline(never)]
fn host_part(text: &str) -> u32 {
    let upper = text.parse::<u32>().unwrap() >> 16; // HOST_UPPER
    upper & 0xff // HOST_PART
}

/// A sum that has no more bits than the number was cut to.
#[inline(never)]
fn halves(text: &str) -> u8 {
    let (a, b) = two(text, ' ');
    (a as u8).wrapping_mul(b as u8 | 1).wrapping_div(2) // HALVES
}

/// A number that the program wrote as text itself, with the digits of a table of the library.
#[inline(never)]
fn written(n: &u32) -> u32 {
    number(&n.to_string()) * 2 // WRITTEN
}

#[inline(never)]
fn seventh(text: &str) -> u32 {
    number(text) / 7 // SEVENTH
}

/// Text at the start of a block of the heap: the byte before it is the allocator's own, an `M`.
#[inline(never)]
fn threefold(text: &str) -> i32 {
    let n: i32 = text.parse().unwrap();
    n * 3 // THREE_OF
}

/// The `-` is no sign here, though the program has the number after it below 0.
#[inline(never)]
fn taken_away(text: &str) -> i32 {
    let (_, n) = text.split_once('-').unwrap();
    let n = n.parse::<i32>().unwrap();
    black_box(-n) * 5 // TAKEN_AWAY
}

/// A letter that the caller has, and no text.
#[inline(never)]
fn letter(c: u8, by: u8) -> u8 {
    (c - b'a' + by) % 25 + b'a' // LETTER
}

/// Two numbers that are digits as characters.
#[inline(never)]
fn less(a: u32, b: u32) -> u32 {
    a - b // LESS
}

/// Eight characters are copied as one word, which is no number of the program's, and some bits of one of them are used.
#[inline(never)]
fn carried(text: &str) -> u32 {
    let word = unsafe { std::ptr::read_unaligned(text.as_ptr() as *const u64) };
    let own = black_box(word.to_ne_bytes());
    u32::from(own[4] & 15) * 3 // CARRIED
}

#[inline(never)]
fn total(text: &str) -> u32 {
    let all: Vec<u32> = text.split(' ').map(number).collect();
    let mut sum = 0;
    for n in &all {
        sum += n; // TOTAL
    }
    sum
}

const PLANS: [(u32, u32); 3] = [(100, 5), (250, 12), (600, 30)];

/// Two numbers of one entry, and one of the caller's.
#[inline(never)]
fn plan(kind: &str, seats: u32) -> u32 {
    let (base, each) = PLANS[number(kind) as usize];
    base + each * seats // PLAN
}

/// The index is some bits of a number of the text.
#[inline(never)]
fn ringed(text: &str) -> u32 {
    let of = number(text);
    RATES[of as usize & 3] * 3 // RINGED
}

/// No part of a number is the index here, and no multiple of it.
#[inline(never)]
fn scattered(at: &usize) -> u32 {
    static WORTH: [u32; 8] = [20, 21, 22, 23, 24, 25, 26, 27];
    let at = *black_box(at);
    WORTH[(at.wrapping_mul(at) >> 3) & 7] * 3 // SCATTERED
}

/// An array whose entries the code stores one by one.
#[inline(never)]
fn own(text: &str) -> u32 {
    let kind = number(text);
    let of = [7u32, 11, 13];
    of[kind as usize] * 3 // OWN
}

struct Size { wide: u32, high: u32, deep: u32, far: u32, all: u32 }
const SIZE: Size = Size { wide: 30, high: 41, deep: 52, far: 63, all: 74 };

/// A number of a struct in the code, which no number chose.
#[inline(never)]
fn sized(text: &str) -> u32 {
    let n = number(text);
    let size = black_box(SIZE);
    size.high * n + (size.wide + size.deep + size.far + size.all) / 1000 // SIZED
}

/// The digits of a number that are added up are no number that the text spells.
#[inline(never)]
fn crossfoot(text: &str) -> u32 {
    let sum: u32 = text.bytes().map(|b| u32::from(b - b'0')).sum(); // CROSSFOOT
    sum * 3 // THREEFOLD
}

/// The digits of a number, each added to ten times what was read before it.
#[inline(never)]
fn by_hand(text: &str) -> u32 {
    let mut n = 0;
    for b in text.bytes() { n = n * 10 + u32::from(b - b'0'); }
    n
}

/// Three numbers that `read` reads, and then so many `rounds` that do nothing: the steps that are looked at can begin in the middle of a number.
#[inline(never)]
fn edge(text: &str, rounds: &str, read: fn(&str) -> u32) -> u32 {
    let mut words = text.split_whitespace().map(read);
    let (each, count, ship) = (words.next().unwrap(), words.next().unwrap(), words.next().unwrap());
    let rounds: u32 = rounds.parse().unwrap();
    let mut i = 0;
    while i < rounds { i = black_box(i + 1); }
    each * count + ship // EDGE
}

/// The code sets the bit that the product leaves.
#[inline(never)]
fn set_lowest(n: &u8) -> u32 {
    u32::from(n.wrapping_mul(2) | 1) // SETLOWEST
}

/// Three words of two members each, as the code wrote them, or as the program read them back from a `file`.
fn members(from: &str) -> Vec<u32> {
    let mut of = vec![0u32; 3];
    unsafe { segs(of.as_mut_ptr()) }
    held(of, from)
}

fn held(mut of: Vec<u32>, from: &str) -> Vec<u32> {
    if from == "file" {
        let path = std::env::temp_dir().join(format!("parsed-{}", std::process::id()));
        std::fs::write(&path, of.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        of = vec![0; of.len()];
        std::io::Read::read_exact(&mut file, unsafe { std::slice::from_raw_parts_mut(of.as_mut_ptr().cast::<u8>(), 4 * of.len()) }).unwrap();
    }
    pause();
    of
}

/// `n` is wrong. The system call before keeps what comes out of the function apart from the assert.
#[inline(never)]
fn check<T: PartialEq + std::fmt::Debug>(n: T, right: T) {
    let n = black_box(n); // HANDED
    pause();
    assert_eq!(n, right, "the number");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text = read(args.get(2).map_or("", String::as_str));
    let (byte, at, forty) = (black_box(51u8), black_box(13usize), black_box(40u32));
    let (one, last, odd, flag) = (black_box(1usize), black_box(2usize), black_box(45u32), black_box(0u32));
    let below_zero = black_box(-77);
    pause();
    if let Some((of, words)) = sum(&args[1]) { return check(unsafe { of(held(black_box(words), &text).as_ptr(), 7) }, 99); }
    match args[1].as_str() {
        "order" => check(order(&text), 5),
        "rate" => check(rate(&text), 5),
        "minutes" => check(minutes(&text), 5),
        "eightfold" => check(eightfold(&text), 5),
        "after" => check(after(&text), 5),
        "next" => check(next(&text), 3),
        "below" => check(below(&text), 5),
        "month" => check(month(&text), 11),
        "cast" => check(cast(&text), 5),
        "both" => check(both(&text), 5),
        "digit" => check(digit(&text), 5),
        "added" => check(added(black_box(&byte)), 5), // read here, and not before the last system call
        "folded" => check(folded(&text), 5),
        "digits" => check(digits(&text), 5),
        "clock" => check(clock(&text), 5),
        "masked" => check(masked(&at), 5),
        "nibble" => check(nibble(&byte), 5),
        "carried" => check(carried(&text), 5),
        "total" => check(total(&text), 5),
        "rounded" => check(rounded(&text), 5),
        "lowered" => check(lowered(&text), 5),
        "raised" => check(raised(&text), 5),
        "kept" => check(kept(&text, &odd), 5),
        "cell" => check(cell(&text), 5),
        "grid" => check(grid(&text), 5),
        "millis" => check(millis(&text), 5),
        "wrapped" => check(wrapped(&text), 5),
        "wrappedtwice" => check(wrapped_twice(&text), 5),
        "apart" => check(apart(&text), 7),
        "given" => check(given(&text, black_box(40)), 5),
        "filled" => check(filled(&text, &odd), 5),
        "table" => check(table(&text, &odd), 5),
        "scaled" => check(scaled(&text, &odd), 5),
        "paused" => check(paused(&text, &odd), 5),
        "counts" => {
            let all = counts(&text);
            pause();
            assert_eq!(all[usize::from(b'1')], 5, "the count");
        }
        "hist" => check(in_c(&text, hist), 5),
        "weighed" => check(weighed(&text), 5),
        "lookedup" => check(looked_up(&text), 5),
        "doubled" => check(doubled(&text), 5),
        "narrow" => check(narrow(&text), 5),
        "halved" => check(halved(&text), 5),
        "belowc" => check(in_c(&text, below_c), 5),
        "threefold" => {
            let made = format!("{below_zero}");
            pause();
            check(threefold(&made), 5);
        }
        "green" => check(green(&text), 5),
        "hash" => check(hash(&text), 5),
        "low7" => check(low7(&text), 5),
        "double8" => check(double8(&text), 5),
        "maskdouble" => check(mask_double(&text), 5),
        "doublethere" | "maskthere" => {
            let n = black_box(number(&text));
            pause();
            if args[1] == "maskthere" { check(mask_there(&n), 5) } else { check(double_there(&n), 5) }
        }
        "cutthere" => {
            let n = black_box(text.parse::<u64>().unwrap());
            pause();
            check(cut_there(&n), 5);
        }
        "doubleentry" => check(double_entry(&text), 5),
        "lifted" => check(lifted(&text, &odd), 5),
        "head" => check(head(&text), 5),
        "segkey" => check(unsafe { segkey(&members(&text)[1], 7) }, 5),
        "segtop" => check(unsafe { segtop(&members(&text)[1], 7) }, 5),
        "segshort" => check(unsafe { segshort(&members(&text)[1], 7) }, 5),
        "segsum" => check(unsafe { segsum(&members(&text)[1], 7) }, 5),
        "segnext" => check(unsafe { segnext(&mut members(&text)[1], 7) }, 5),
        "seglonger" => check(unsafe { seglonger(&mut members(&text)[1], 7) }, 5),
        "segplace" => check(unsafe { segplace(&mut members(&text)[1], 7) }, 5),
        "segadd" => {
            let mut of = held(black_box(vec![SEGMENT, SECOND]), &text);
            let t = of[1];
            unsafe { segadd(&mut of[0], black_box(&t)) }
            pause();
            check(unsafe { segkey(&of[0], 7) }, 5);
        }
        // Copied together by one load of 8 bytes, one after the other, and each by itself.
        "pagesum" | "secondsum" => {
            let of = held(black_box(vec![SEGMENT, SECOND]), &text);
            let of = black_box(of.clone());
            let (s, t) = if args[1] == "pagesum" { (0, 1) } else { (1, 0) };
            check(unsafe { pagesum(&of[s], &of[t]) }, 5);
        }
        "pagesumk" => {
            let (s, t) = (Box::new(black_box(SEGMENT)), Box::new(black_box(SECOND)));
            pause();
            check(unsafe { pagesum(&*s, &*t) }, 5);
        }
        "segshift" => {
            let (id, len) = two(&text, ' ');
            let mut word = 0;
            unsafe { segput(&mut word, id, len) }
            pause();
            check(unsafe { segshift(black_box(&mut word), 7) }, 5);
        }
        "red" => {
            let (r, g) = two(&text, ' ');
            let mut word = 0;
            unsafe { pxput(&mut word, r, g, 21) }
            pause();
            check(unsafe { red(black_box(&word)) }, 5);
        }
        "lastclear" | "idclear" => {
            let mut words = held(black_box(vec![300 | 45_000 << 12 | 2 << 30, 0, 0]), &text);
            unsafe { if args[1] == "idclear" { idclear(&mut words[0]) } else { lastclear(&mut words[0]) } }
            pause();
            check(unsafe { if args[1] == "idclear" { lenup(&words[0], 7) } else { segkey(&words[0], 7) } }, 5);
        }
        "pxkeep" => {
            let (r, g) = two(&text, ' ');
            let mut word = 0;
            unsafe { pxkeep(pxof(r, g, 21), &mut word) }
            check(unsafe { red(black_box(&word)) }, 5);
        }
        "segturn" => {
            let mut words = held(black_box(vec![4_096_012_588u32.swap_bytes(), 0, 0]), &text);
            unsafe { segturn(&mut words[0]) }
            pause();
            check(unsafe { segkey(&words[0], 7) }, 5);
        }
        "segsigned" => check(unsafe { segsigned(&held(black_box(vec![-212i32 as u32, 0, 0]), &text)[0]) }, 5),
        "twicethere" => {
            let n: i32 = black_box(text.trim()).parse().unwrap();
            let n = black_box(vec![n as u32]);
            pause();
            check(double_there(&n[0]) as i32, 5);
        }
        // 201 where the assert expected the 200 that it was made of, in 12 bits, which a mask left as it is.
        "nextin12" => check(unsafe { nextin12(held(black_box(vec![200, 0, 0]), &text).as_ptr()) }, 200),
        // One number of the text, or the product of two.
        "downthere" => {
            let n = if text.contains(' ') { let (a, b) = two(&text, ' '); a * b } else { number(&text) };
            let n = black_box(vec![n]);
            pause();
            check(unsafe { sum_dn7(n.as_ptr(), 7) }, 99);
        }
        "ahead" => {
            let n = if text == "file" { 300 } else { number(&text) };
            check(unsafe { ahead(held(black_box(vec![n, 0, 0]), &text).as_ptr(), 7) }, 5);
        }
        "segat" => check(unsafe { segat(number(&text), 7) }, 5),
        "u8dbl" => check(unsafe { u8dbl(number(&text)) }, 5),
        "u16dblinc" => check(unsafe { u16dblinc(number(&text)) }, 5),
        "nibbles" => {
            let (a, b) = two(&text, ' ');
            check(unsafe { nibbles(a, b) }, 5);
        }
        "packed" => check(unsafe { packed(held(black_box(vec![44, 3, 0]), &text).as_ptr(), 7) }, 5),
        "ring" => check(unsafe { ring(number(&text)) }, 5),
        "setlowest" => {
            let n = black_box(number(&text) as u8);
            pause();
            check(set_lowest(&n), 5);
        }
        "cutbelow" => check(cut_below(&text), 5),
        "cutabove" => check(cut_above(&text), 5),
        "hostpart" => check(host_part(&text), 5),
        "halves" => check(halves(&text), 5),
        "written" => check(written(&forty), 5),
        "takenaway" => check(taken_away(&text), 5),
        "major" => check(major(&text), 3),
        "flagged" => check(flagged(&last, &odd, &flag), 5),
        "caller" => check(caller(&one, &odd), 5),
        "ringed" => check(ringed(&text), 5),
        "scattered" => check(scattered(&at), 5),
        "among" => check(among(&text, &forty), 5),
        "picked" => check(picked(&text, &forty), 5),
        "own" => check(own(&text), 5),
        "sized" => check(sized(&text), 5),
        "twice" => check(twice(&text), 5),
        "before" => check(before(&text), 5),
        "hex" => check(hex(&text), 5),
        "crossfoot" => check(crossfoot(&text), 5),
        "itself" => check(number(&text), 5),
        "edge" => check(edge(&text, &args[3], by_hand), 5),
        "edgeparse" => check(edge(&text, &args[3], number), 5),
        // The same of text that the code has.
        "version" => check(version(black_box("3.7")), 3),
        "comma" => check(digits(black_box("1,234")), 5),
        "hours" => check(clock(black_box("12:34")), 5),
        "color" => check(hex(black_box("1f")), 5),
        "sum" => check(crossfoot(black_box("05")), 5),
        "letter" => check(letter(b'y', 3).into(), 98),
        "less" => check(less(black_box(50), black_box(48)), 5), // LESSFROM
        "plan" => check(plan(black_box("1"), 4), 5), // PLANFOUR
        "dozen" => check(eightfold(black_box("12")), 5),
        "shifted" => check(shifted(black_box("3"), &black_box(1)), 5), // ONEFROM
        "seventh" => check(seventh(black_box("84")), 5),
        mode => panic!("no such mode: {mode}"),
    }
}
