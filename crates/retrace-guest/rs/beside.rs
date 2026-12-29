//! M67: numbers that lie with others in one register or one word, by mode: `beside <mode> <numbers>...`. What lies beside a number can be 0, and then the
//! register holds the same as one with the number alone: only the code tells how wide the number is.
//!
//! - `quad`, `pair`: four `u16`, or two `u32`, that come in one register, and the first, or the second, is written as text.
//! - `pairread`: the same `pair`, that is stored and read again before the second is taken out of it.
//! - `quadkept`, `pairkept`: the same, where a system call came between the store and the read.
//! - `quadmoved`: the same `quad` in a struct of 104 bytes, that is moved whole before and after a system call.
//! - `quadcut`: the same, and between the two moves the upper byte of the first is cleared, with a system call after that.
//! - `inc`, `thrice`, `by`, `passed`, `inckept`: the first of the `quad` is gone on with by itself. `octet`, `octetkept`: the same with four `u8`.
//! - `equal`: the `quad` is first compared with another, which an optimised build does with one comparison of all four.
//! - `key`, `keyby`, `keykept`: a `u64` with a number in each half is added to, and its lower half is written as text.
//! - `even`, `odd`, `flipped`, `fours`: a step changes only the lowest bits of a number.
//! - `joined`: a `u64` that is put together of its two halves. `turned`: a `u32` of its four bytes.
//! - `halves`, `halvestyped`, `halvescopied`: a number of 64 bits that is written as two `u32`, the lower first. `halvesuntyped`: the same for an assert of which
//!   the debug info of the build without optimisation has no type.
//! - `askboth`, `askoctet`, `askkey`: a digit is written by hand after a question about the number and the one above it, which an optimised build asks with one
//!   comparison: of two `u32`, two `u8`, and a key of 64 bits with a limit.
//! - `keptboth`, `keptset`: the same `askboth` of a pair that is kept in memory over a system call; in `keptset` its second number is stored once more there.
//! - `framed`: a number that is read one byte too early out of a block of 24, so that its lowest byte is the end of what lies before it.
//! - `widened`: the upper half of an `i64` that an `i32` was widened to, which is its sign.
//! - `copied`: two `u32`, each stored by itself and copied together, the first of which is written as text.
//! - `aligned`, `scaled`, `apart`, `plus`: a number is made of the two halves of a word that one addition made. `apart` has the upper from somewhere else.
//! - `cutlow`, `cuthigh`, `cutthree`: a product of 64 bits is cut and put in a struct with others, the lower of two, the upper, and the first of three.
//! - `replaced`: the second of the `pair` is replaced by a 9.
//! - `setmid`, `ninemid`, `zeromid`: the second of three numbers in one register is replaced, by another, by a 9 and by a 0, and the first is gone on with.
//! - `high`, `top`, `eight`: the upper 24 bits, or 16, of a product that is kept in memory, or an eighth of it. `highof`: the same as `high`, of two numbers in the
//!   code.
//! - `page`, `fraction`: what lies above zeros in a product, that a mask left there or a shift put there, and that is kept in memory.
//! - `pushed`, `length`: a number that is read from bytes that were stored one by one, the lowest first, or the highest.
//! - `packet`: the length of a packet, three bytes that another line's number follows, is read with that one as four and masked. `pixel`: the same of the colour of
//!   a pixel, that is stored as four bytes before the fourth is stored again. `shifted`: the same, that two shifts take out of the word.
//! - `masked`: a word that one line stored is sent through a socket, and its lower three bytes are written as text.
//! - `astride`: a `u32` in a buffer of bytes, so many bytes in, that one line writes the upper half of and then another the lower. `packetat`: the `packet`, so many
//!   bytes into its buffer, is copied before it is read.
//! - `tagged`: a `u32` is sent with a tag of one byte before it, that another line stored after it, and lies one byte into the buffer it is received in.
//! - `packetsent`, `packetpiped`, `packetrelayed`: the `packet` goes through a socket, a pipe, or two sockets with a buffer between them, after which it is copied
//!   before it is read. `packetfrom`: another program sends it, which is this one with `packetto`. `halvessent`: the `halves` go through a socket.
//! - `twosends`: the lower two bytes of a number and its third are sent through a socket one after the other, from places that two lines stored, and come with one read.
//! - `gathered`: the three bytes of a number are sent by one `writev` from three places. The first and the third lie two apart, and the second, the same byte, somewhere else.
//! - `parent`: the id of the parent process, which nothing in the program made. `early`, `made`: the same, and a product, each kept in a variable
//!   before the assert.
//! - `got`: the second of the `pair`, that a function takes out of the register and returns; `gotzero`: the same after another function has set it to 0.
//! - `below`: a difference below zero, of 64 bits, is cut to 32 and widened again.
//! - `rounded`: one number of 64 bits, of which the low half is used.
//! - `mapped`: a `u32` in a file that is mapped, where another program, which is this one with `mapput`, stores the second number over the first. `mappedcopied`: the same, copied before the
//!   assert. `mappedhalf`: the same, and then the program itself stores a 1 in the upper half.
use std::hint::black_box;

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq)]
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

#[inline(never)]
fn cut(n: &mut u16) {
    // SAFETY: the second byte of a number of two, which any byte makes.
    unsafe { *(n as *mut u16).cast::<u8>().add(1) = black_box(0) } // CUT
}

#[allow(improper_ctypes_definitions)]
#[inline(never)]
extern "C" fn pair_text(p: Pair) -> String { p.m.to_string() }

/// Every other number of it is 5 as well, which is what the first of `q` is when `v` starts with 4.
#[allow(dead_code)]
struct Wide { before: [u64; 8], q: Quad, after: [u32; 8] }

#[inline(never)]
fn handed(w: Wide) -> Wide { black_box(w) }

#[inline(never)]
fn inc(q: Quad) -> String {
    let r = q.n.wrapping_add(1); // INC
    r.to_string()
}

#[inline(never)]
fn thrice(q: Quad) -> String {
    let r = q.n.wrapping_mul(3); // THRICE
    r.to_string()
}

#[inline(never)]
fn by(q: Quad, by: u16) -> String {
    let r = q.n.wrapping_add(by); // BY
    r.to_string()
}

#[inline(never)]
fn text16(n: u16) -> String { n.to_string() }

#[inline(never)]
fn passed(q: Quad) -> String {
    text16(q.n.wrapping_add(1)) // PASSED
}

#[inline(never)]
fn unequal(q: Quad) -> String {
    if q == (Quad { n: 9, m: 0, o: 0, q: 0 }) { return String::new(); }
    q.n.to_string()
}

#[allow(dead_code)]
#[derive(Clone, Copy)]
struct Octets { n: u8, m: u8, o: u8, q: u8 }

#[inline(never)]
fn octets(v: &[u32]) -> Octets {
    let n = first(v);
    let m = second(v);
    Octets { n: n as u8, m: m as u8, o: 0, q: 0 }
}

#[inline(never)]
fn octet(q: Octets) -> String {
    let r = q.n.wrapping_add(1); // OCTET
    r.to_string()
}

#[inline(never)]
fn key(v: &[u32]) -> u64 {
    let n = first(v);
    let m = second(v);
    u64::from(m) << 32 | u64::from(n)
}

#[inline(never)]
fn bumped(key: u64) -> u64 {
    key + 1 // BUMPED
}

#[inline(never)]
fn raised(key: u64, by: u64) -> u64 {
    key + by // RAISED
}

#[inline(never)]
fn low_text(key: u64) -> String { (key as u32).to_string() }

#[inline(never)]
fn even(v: &[u32]) -> String {
    let n = u64::from(v[0]) + u64::from(v[1]); // SUM_E
    let r = (n & !1) as u32; // EVEN
    r.to_string()
}

#[inline(never)]
fn odd(v: &[u32]) -> String {
    let n = u64::from(v[0]) + u64::from(v[1]); // SUM_O
    let r = (n | 1) as u32; // ODD
    r.to_string()
}

#[inline(never)]
fn flipped(v: &[u32]) -> String {
    let n = v[0] + v[1]; // SUM_F
    let r = n ^ 1; // FLIPPED
    r.to_string()
}

#[inline(never)]
fn fours(v: &[u32]) -> String {
    let n = u64::from(v[0]) + u64::from(v[1]); // SUM_4
    let r = (n - n % 4) as u32; // FOURS
    r.to_string()
}

#[inline(never)]
fn joined(v: &[u32]) -> String {
    let n = u64::from(v[0]) << 32 | u64::from(v[1]); // JOINED
    n.to_string()
}

#[inline(never)]
fn turned(b: &[u8]) -> String {
    let n = u32::from(b[0]) << 24 | u32::from(b[1]) << 16 | u32::from(b[2]) << 8 | u32::from(b[3]); // TURNED
    n.to_string()
}

#[repr(C, align(8))]
struct Halves([u32; 2]);

impl Halves {
    fn bytes(&mut self) -> &mut [u8; 8] { unsafe { &mut *(self as *mut Halves as *mut [u8; 8]) } }
}

#[inline(never)]
fn set_low(p: &mut Halves, v: &[u32]) {
    p.0[0] = first(v); // SET_LOW
}

#[inline(never)]
fn set_high(p: &mut Halves, v: &[u32]) {
    p.0[1] = second(v); // SET_HIGH
}

#[inline(never)]
fn whole(p: &Halves) -> i64 { unsafe { *(p as *const Halves as *const i64) } }

#[derive(Clone, Copy)]
#[repr(C)]
struct TwoOctets { n: u8, m: u8 }

#[inline(never)]
extern "C" fn two_octets(v: &Vec<u32>) -> TwoOctets {
    let (n, m) = (first(v) as u8, second(v) as u8);
    TwoOctets { n, m }
}

#[inline(never)]
extern "C" fn ask_both(p: Pair, to: &mut [u8; 8]) -> usize {
    if p.m == 0 && p.n < 10 { to[0] = b'0' + p.n as u8; 1 } else { 0 }
}

#[inline(never)]
fn set_upper(p: &mut Pair, v: &[u32]) {
    p.m = second(v); // SET_UPPER
}

#[inline(never)]
extern "C" fn ask_octet(p: TwoOctets, to: &mut [u8; 8]) -> usize {
    if p.m < 3 { to[0] = b'0' + p.n; 1 } else { 0 }
}

#[inline(never)]
extern "C" fn ask_key(key: u64, to: &mut [u8; 8]) -> usize {
    if key < 0x3_0000_0007 { to[0] = b'0' + key as u8; 1 } else { 0 }
}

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

#[no_mangle]
#[inline(never)]
extern "C" fn beside_made(a: u64, b: u64) -> u64 {
    a.wrapping_mul(b) // MADE
}

// `bfi` in the optimised build, and `orr` with a shift in the next.
#[no_mangle]
#[inline(never)]
extern "C" fn beside_low(n: u64, m: u32) -> Pair {
    Pair { n: n as u32, m } // CUTLOW
}

#[no_mangle]
#[inline(never)]
extern "C" fn beside_high(n: u32, m: u64) -> Pair {
    Pair { n, m: m as u32 } // CUTHIGH
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Three { n: u16, m: u16, o: u32 }

#[no_mangle]
#[inline(never)]
extern "C" fn beside_three(n: u64, m: u16, o: u32) -> Three {
    Three { n: n as u16, m, o } // CUTTHREE
}

#[no_mangle]
#[inline(never)]
extern "C" fn beside_replaced(mut p: Pair) -> Pair {
    p.m = 9; // REPLACED
    p
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Mid { n: u32, m: u16, o: u16 }

#[inline(never)]
extern "C" fn mid(v: &Vec<u32>) -> Mid {
    let n = first(v);
    Mid { n, m: v[1] as u16, o: v[2] as u16 }
}

#[no_mangle]
#[inline(never)]
extern "C" fn beside_set(mut t: Mid, m: u16) -> Mid {
    t.m = m; // SETMID
    t
}

#[no_mangle]
#[inline(never)]
extern "C" fn beside_nine(mut t: Mid) -> Mid {
    t.m = 9; // NINEMID
    t
}

#[no_mangle]
#[inline(never)]
extern "C" fn beside_zero(mut t: Mid) -> Mid {
    t.m = 0; // ZEROMID
    t
}

#[inline(never)]
fn product(a: u32, b: u32) -> u32 {
    a.wrapping_mul(b) // PRODUCT
}

#[inline(never)]
fn put(to: &mut u32, n: u32) { *to = n; }

#[inline(never)]
fn high(n: &u32) -> u32 {
    *n >> 8 // HIGH
}

#[inline(never)]
fn top(n: &u32) -> u16 {
    (*n >> 16) as u16 // TOP
}

// Bytes that are written one by one, and read as a number.
#[inline(never)]
fn push_each(to: &mut Vec<u8>, n: u32) {
    to.push(n as u8); // PUSH_LOW
    to.push((n >> 8) as u8); // PUSH_HIGH
    to.extend([0; 6]);
}

#[inline(never)]
fn put_length(to: &mut [u8], n: u32) {
    to[0] = (n >> 8) as u8; // LENGTH_HIGH
    to[1] = n as u8; // LENGTH_LOW
}

#[inline(never)]
fn put_len(to: &mut Vec<u8>, n: u32) {
    to.extend_from_slice(&[n as u8, (n >> 8) as u8, (n >> 16) as u8]); // PUT_LEN
}

#[inline(never)]
fn put_seq(to: &mut Vec<u8>, n: u8) {
    to.push(n); // PUT_SEQ
}

#[inline(never)]
fn put_three(to: &mut Vec<u8>, n: u32) {
    to.extend_from_slice(&n.to_le_bytes()[..3]); // PUT_THREE
}

#[inline(never)]
fn blank(to: &mut [u8]) {
    for b in to { *b = 3; } // BLANK
}

#[inline(never)]
fn put_upper(to: &mut [u8], n: u32) {
    to[2..4].copy_from_slice(&((n >> 16) as u16).to_le_bytes()); // PUT_UPPER
}

#[inline(never)]
fn put_lower(to: &mut [u8], n: u32) {
    to[..2].copy_from_slice(&(n as u16).to_le_bytes()); // PUT_LOWER
}

// Read as they lie: without optimisation `try_into` makes a copy of its own, in two parts.
#[inline(never)]
fn four(b: &[u8]) -> u32 {
    assert!(b.len() >= 4);
    unsafe { std::ptr::read_unaligned(b.as_ptr() as *const u32) }
}

// Each of these asserts is in a function of its own: the compiler makes one of two that are alike in one function, and that has the line of neither.
#[inline(never)]
fn four_is_wrong(b: &[u8]) { assert_eq!(four(b), 99) }

#[inline(never)]
fn eight_is_wrong(p: &Halves) { assert_eq!(whole(p), 99) }

#[inline(never)]
fn first_is_wrong(p: &Halves) { assert_eq!(p.0[0], 99) }

#[inline(never)]
fn length_is_wrong(b: &[u8]) { assert_eq!((four(b) & 0xff_ffff).to_string(), "99") }

#[inline(never)]
fn put_number(to: &mut [u8; 8], n: u32) {
    to[4..].copy_from_slice(&n.to_le_bytes()); // PUT_NUMBER
}

#[inline(never)]
fn put_tag(to: &mut [u8; 8], tag: u8) {
    to[3] = tag; // PUT_TAG
}

#[inline(never)]
fn send_packet(mut to: impl std::io::Write, n: u32, seq: u32) {
    let mut b = Vec::with_capacity(16);
    put_three(&mut b, n);
    put_seq(&mut b, seq as u8);
    b.extend_from_slice(b"data");
    to.write_all(&b).unwrap()
}

#[inline(never)]
fn receive_packet(mut from: impl std::io::Read, copy: bool, then: impl FnOnce()) {
    let (mut p, mut q) = black_box((Colour([0; 4]), Colour([0; 4])));
    from.read_exact(&mut p.0).unwrap();
    then();
    println!("read");
    if copy { *black_box(&mut q.0) = *black_box(&p.0); println!("copied"); }
    assert_eq!(colour(if copy { q.word() } else { p.word() }).to_string(), "99")
}

#[repr(C, align(8))]
struct Header([u8; 16]);

#[inline(never)]
fn put_field(to: &mut [u8], n: u32) {
    to[..4].copy_from_slice(&(n << 4 | 5).to_le_bytes()); // PUT_FIELD
}

#[inline(never)]
fn put_field_by_bytes(to: &mut [u8], n: u32) {
    to[0] = (n << 4 | 5) as u8;
    black_box(&mut *to)[1] = (n >> 4) as u8; // FIELD_HIGH
}

#[inline(never)]
fn copy_word(to: &mut u32, b: &[u8]) {
    *to = four(b); // COPY_WORD
}

#[inline(never)]
fn word_is_wrong(n: &u32) { assert_eq!(*n >> 4 & 0xfff, 99) }

#[inline(never)]
fn field_is_wrong(b: &[u8]) { assert_eq!(four(b) >> 4 & 0xfff, 99) }

#[inline(never)]
fn send_field(mut to: impl std::io::Write, n: u32) {
    let mut h = black_box(Header([0; 16]));
    blank(&mut h.0[..8]);
    put_field(&mut h.0[8..], n);
    blank(&mut h.0[12..]);
    to.write_all(&h.0).unwrap()
}

#[inline(never)]
fn receive_field(mut from: impl std::io::Read, then: impl FnOnce()) {
    let mut h = black_box(Header([0; 16]));
    from.read_exact(&mut h.0).unwrap();
    then();
    println!("read");
    field_is_wrong(&black_box(&h).0[8..])
}

#[inline(never)]
fn length(b: &[u8]) -> u32 {
    use std::convert::TryInto;
    u32::from_le_bytes(b[..4].try_into().unwrap()) & 0xff_ffff
}

#[inline(never)]
fn set_colour(to: &mut [u8; 4], n: u32) {
    *to = n.to_le_bytes(); // COLOUR
}

#[inline(never)]
fn set_alpha(to: &mut [u8; 4], n: u8) {
    to[3] = n; // ALPHA
}

#[inline(never)]
fn set_third(to: &mut [u8; 16], n: u8) {
    to[12] = n; // THIRD
}

#[inline(never)]
fn three_from_6(b: &[u8; 16]) -> u32 { b[6] as u32 | (b[7] as u32) << 8 | (b[8] as u32) << 16 }

#[repr(C, align(4))]
struct Colour([u8; 4]);

impl Colour {
    fn word(&self) -> &u32 { unsafe { &*(self as *const Colour as *const u32) } }
}

#[inline(never)]
fn colour(p: &u32) -> u32 { *p & 0xff_ffff }

#[inline(never)]
fn shifted(p: &u32) -> u32 { *p << 8 >> 8 }

extern "C" {
    fn getppid() -> i32;
    fn mmap(at: *mut u8, len: usize, may: i32, how: i32, file: i32, from: i64) -> *mut u32;
}

/// The file that the program `owner` made for another to write in.
fn page_of(owner: u32) -> std::path::PathBuf { std::env::temp_dir().join(format!("beside-page-{}", owner)) }

/// Its page, mapped so that both see what either stores: `PROT_READ | PROT_WRITE`, `MAP_SHARED`.
fn shared_page(owner: u32) -> *mut u32 {
    use std::os::unix::io::AsRawFd;
    let file = std::fs::OpenOptions::new().read(true).write(true).open(page_of(owner)).unwrap();
    let page = unsafe { mmap(std::ptr::null_mut(), 1 << 14, 3, 1, file.as_raw_fd(), 0) };
    assert!(page as isize != -1, "the page was mapped");
    page
}

#[inline(never)]
fn put_upper_half(page: *mut u32) { unsafe { *(page as *mut u16).offset(1) = black_box(1) } } // OWN_HALF

#[inline(never)]
fn parent() -> i32 { unsafe { getppid() } }

#[inline(never)]
fn early(mode: &str, v: &[u32]) {
    let n = if mode == "early" { parent() } else { product(v[0], v[1]) as i32 }; // EARLY
    println!("early");
    assert_eq!(n, 0)
}

#[inline(never)]
fn of_eight(n: &u32) -> u32 {
    *n / 8 // OF_EIGHT
}

// Zeros below a number: a mask left them there, or a shift put them there.
#[inline(never)]
fn masked(n: u64) -> u64 { n & !0xffff }

#[inline(never)]
fn page(n: &u64) -> u64 {
    *n >> 16 // PAGE
}

#[inline(never)]
fn fixed(n: u64) -> u64 { n << 16 }

#[inline(never)]
fn fraction(n: &u64) -> u64 {
    *n >> 8 // FRACTION
}

#[no_mangle]
#[inline(never)]
extern "C" fn beside_second(p: Pair) -> u64 {
    u64::from(p.m) // GOT
}

/// Sets the second number to 0, in the optimised build with the instruction that widens the first.
#[no_mangle]
#[inline(never)]
extern "C" fn beside_empty(mut p: Pair) -> Pair {
    p.m = 0; // EMPTY
    p
}

#[inline(never)]
fn taken(a: u64, b: u64) -> u64 {
    a.wrapping_sub(b) // TAKEN
}

#[inline(never)]
fn narrowed(n: u64) -> u32 { n as u32 }

#[inline(never)]
fn widened(n: u32) -> u64 { n as u64 }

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
        "quadcut" => {
            let mut w = handed(Wide { before: black_box([5; 8]), q: quad(&v), after: black_box([5; 8]) });
            println!("kept");
            cut(&mut w.q.n);
            println!("cut");
            let w = black_box(handed(w));
            assert_eq!(quad_text(*black_box(&w.q)), "9")
        }
        "pair" => assert_eq!(pair_text(pair(&v)), "9"),
        "pairread" => { let p = pair(&v); let p = *black_box(&p); assert_eq!(p.m.to_string(), "9") }
        "pairkept" => { let p = pair(&v); println!("kept"); assert_eq!(pair_text(*black_box(&p)), "9") }
        "cutlow" => { let p = black_box(beside_low(beside_made(black_box(0x1_0001_2345), 3), v[0])); println!("kept"); assert_eq!(p.n, 5, "{}", p.m) }
        "cuthigh" => { let p = black_box(beside_high(v[0], beside_made(black_box(0x1_0001_2345), 3))); println!("kept"); assert_eq!(p.m, 5, "{}", p.n) }
        "cutthree" => {
            let p = black_box(beside_three(beside_made(black_box(70_001), 3), v[0] as u16, v[0]));
            println!("kept");
            assert_eq!(p.n, 5, "{} {}", p.m, p.o)
        }
        "replaced" => { let p = black_box(beside_replaced(pair(&v))); println!("kept"); assert_eq!(p.n, 99, "{}", p.m) }
        "setmid" | "ninemid" | "zeromid" => {
            let t = mid(&v);
            let t = black_box(match mode.as_str() { "setmid" => beside_set(t, black_box(9)), "ninemid" => beside_nine(t), _ => beside_zero(t) });
            println!("kept");
            assert_eq!(t.n, 99, "{} {}", t.m, t.o)
        }
        "high" | "highof" | "top" | "eight" => {
            let mut n = 0;
            put(black_box(&mut n), if mode == "highof" { product(700, 3) } else { product(v[0], v[1]) });
            println!("kept");
            let part = black_box(match mode.as_str() { "top" => top(black_box(&n)).into(), "eight" => of_eight(black_box(&n)), _ => high(black_box(&n)) });
            println!("taken");
            assert_eq!(part, 99)
        }
        "page" | "fraction" => {
            let (n, mut made) = (beside_made(v[0].into(), v[1].into()), 0);
            *black_box(&mut made) = if mode == "page" { masked(n) } else { fixed(n) };
            println!("kept");
            let part = black_box(if mode == "page" { page(black_box(&made)) } else { fraction(black_box(&made)) });
            println!("taken");
            assert_eq!(part, 99)
        }
        "got" => { let n = black_box(beside_second(pair(&v))); println!("kept"); assert_eq!(n, 99) }
        "gotzero" => { let n = black_box(beside_second(black_box(beside_empty(pair(&v))))); println!("kept"); assert_eq!(n, 99) }
        "below" => { let n = black_box(widened(narrowed(taken(black_box(3), black_box(10))))); println!("kept"); assert_eq!(n, 5) }
        "inc" => assert_eq!(inc(quad(&v)), "99"),
        "inckept" => { let q = quad(&v); println!("kept"); assert_eq!(inc(*black_box(&q)), "99") }
        "thrice" => assert_eq!(thrice(quad(&v)), "99"),
        "by" => assert_eq!(by(quad(&v), v[3] as u16), "99"),
        "passed" => assert_eq!(passed(quad(&v)), "99"),
        "equal" => assert_eq!(unequal(quad(&v)), "99"),
        "octet" => assert_eq!(octet(octets(&v)), "99"),
        "octetkept" => { let q = octets(&v); println!("kept"); assert_eq!(octet(*black_box(&q)), "99") }
        "key" => assert_eq!(low_text(bumped(key(&v))), "99"),
        "keyby" => assert_eq!(low_text(raised(key(&v), u64::from(v[3]))), "99"),
        "keykept" => { let k = key(&v); println!("kept"); assert_eq!(low_text(bumped(*black_box(&k))), "99") }
        "even" => assert_eq!(even(&v), "99"),
        "odd" => assert_eq!(odd(&v), "99"),
        "flipped" => assert_eq!(flipped(&v), "99"),
        "fours" => assert_eq!(fours(&v), "99"),
        "joined" => assert_eq!(joined(&v), "99"),
        "turned" => { let b: Vec<u8> = black_box(v.iter().map(|&b| b as u8).collect()); println!("bytes"); assert_eq!(turned(&b), "99") }
        "askboth" => { let mut b = [0; 8]; let n = ask_both(pair(&v), &mut b); assert_eq!(String::from_utf8_lossy(&b[..n]).into_owned(), "9") }
        "keptboth" | "keptset" => {
            let (mut b, mut p) = ([0; 8], black_box(pair(&v)));
            println!("kept");
            if mode == "keptset" { set_upper(&mut p, &v); println!("set"); }
            let n = ask_both(*black_box(&p), &mut b);
            assert_eq!(String::from_utf8_lossy(&b[..n]).into_owned(), "9")
        }
        "pushed" => { use std::convert::TryInto; let mut b = Vec::with_capacity(8); push_each(&mut b, v[0]); println!("kept"); assert_eq!(u64::from_le_bytes(b[..8].try_into().unwrap()), 99) }
        "length" => { let mut b = vec![0; 8]; put_length(&mut b, v[0]); println!("kept"); assert_eq!(u16::from_be_bytes([b[0], b[1]]) as usize, 99) }
        "packet" => { let mut b = Vec::with_capacity(8); put_len(&mut b, v[0]); put_seq(&mut b, v[1] as u8); println!("kept"); assert_eq!(length(black_box(&b)).to_string(), "99") }
        "pixel" | "shifted" => {
            let mut p = black_box(Colour([0; 4]));
            set_colour(&mut p.0, v[0]);
            set_alpha(&mut p.0, v[1] as u8);
            println!("kept");
            if mode == "shifted" { assert_eq!(shifted(p.word()).to_string(), "99") }
            assert_eq!(colour(p.word()).to_string(), "99")
        }
        "masked" => {
            use std::io::{Read, Write};
            let (mut from, mut to) = std::os::unix::net::UnixStream::pair().unwrap();
            let mut b = black_box([0; 4]);
            set_colour(&mut b, v[0]);
            from.write_all(&b).unwrap();
            let mut p = black_box(Colour([0; 4]));
            to.read_exact(&mut p.0).unwrap();
            println!("read");
            assert_eq!(colour(p.word()).to_string(), "99")
        }
        "astride" => {
            let (at, mut b) = (v[0] as usize, vec![0; 32]);
            blank(&mut b);
            println!("blank");
            put_upper(&mut b[at..], v[1]);
            put_lower(&mut b[at..], v[1]);
            println!("put");
            four_is_wrong(&black_box(b)[at..])
        }
        "packetat" => {
            let (at, mut b) = (v[0] as usize, Vec::with_capacity(32));
            b.resize(at, 3);
            put_three(&mut b, v[1]);
            put_seq(&mut b, v[2] as u8);
            b.extend([0; 12]);
            println!("put");
            let b = black_box(&b[at..]).to_vec();
            println!("copied");
            length_is_wrong(&black_box(b))
        }
        "tagged" => {
            use std::io::{Read, Write};
            #[repr(C, align(8))]
            struct Record([u8; 8]);
            let (mut to, mut from) = std::os::unix::net::UnixStream::pair().unwrap();
            let (mut a, mut b) = black_box((Record([0; 8]), Record([0; 8])));
            put_number(&mut a.0, v[0]);
            put_tag(&mut a.0, v[1] as u8);
            to.write_all(&a.0[3..]).unwrap();
            from.read_exact(&mut b.0[..5]).unwrap();
            println!("read");
            four_is_wrong(&black_box(&b.0)[1..])
        }
        "filed" => {
            use std::io::{Read, Write};
            let path = std::env::temp_dir().join(format!("beside-{}", std::process::id()));
            let mut a = black_box(Header([0; 16]));
            put_field(&mut a.0, v[0]);
            std::fs::write(&path, &a.0[..4]).unwrap();
            let (mut to, mut from) = std::os::unix::net::UnixStream::pair().unwrap();
            let (mut b, mut p) = black_box((Header([0; 16]), Halves([0; 2])));
            std::fs::File::open(&path).unwrap().read_exact(&mut b.0[5..9]).unwrap();
            std::fs::remove_file(&path).unwrap();
            to.write_all(&b.0[5..9]).unwrap();
            from.read_exact(&mut p.bytes()[..4]).unwrap();
            println!("read");
            first_is_wrong(black_box(&p))
        }
        "packetsent" => { let (to, from) = std::os::unix::net::UnixStream::pair().unwrap(); send_packet(to, v[0], v[1]); receive_packet(from, false, || ()) }
        "packetpiped" => { let (from, to) = std::io::pipe().unwrap(); send_packet(to, v[0], v[1]); receive_packet(from, false, || ()) }
        "packetrelayed" => {
            use std::io::{Read, Write};
            let ((to, mut by), (mut on, from)) = (std::os::unix::net::UnixStream::pair().unwrap(), std::os::unix::net::UnixStream::pair().unwrap());
            send_packet(to, v[0], v[1]);
            let mut b = black_box([0; 8]);
            by.read_exact(&mut b).unwrap();
            on.write_all(&b).unwrap();
            receive_packet(from, true, || ())
        }
        "packetfrom" => {
            let here = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let args: Vec<String> = std::iter::once(u32::from(here.local_addr().unwrap().port())).chain(v.iter().cloned()).map(|n| n.to_string()).collect();
            let mut other = std::process::Command::new(std::env::current_exe().unwrap()).arg("packetto").args(&args).spawn().unwrap();
            receive_packet(here.accept().unwrap().0, false, || assert!(other.wait().unwrap().success()))
        }
        "packetto" => send_packet(std::net::TcpStream::connect(("127.0.0.1", v[0] as u16)).unwrap(), v[1], v[2]),
        "mapped" | "mappedcopied" | "mappedhalf" => {
            let owner = std::process::id();
            let mut file = vec![0; 1 << 14];
            file[..4].copy_from_slice(&v[0].to_le_bytes());
            std::fs::write(page_of(owner), &file).unwrap();
            let page = shared_page(owner);
            let put = std::process::Command::new(std::env::current_exe().unwrap()).arg("mapput").args([owner, v[1]].iter().map(|n| n.to_string()))
                .env("TMPDIR", std::env::temp_dir()).status().unwrap(); // without one, a recorded program and a native one have two folders
            std::fs::remove_file(page_of(owner)).unwrap();
            assert!(put.success());
            if mode == "mappedhalf" { put_upper_half(page); }
            if mode == "mappedcopied" {
                let n = black_box(unsafe { page.read_volatile() });
                println!("copied");
                assert_eq!(n, 1)
            } else {
                let n: &u32 = unsafe { &*page };
                assert_eq!(*n, 1)
            }
        }
        "mapput" => unsafe { shared_page(v[0]).write_volatile(v[1]) },
        "fieldsent" => { let (to, from) = std::os::unix::net::UnixStream::pair().unwrap(); send_field(to, v[0]); receive_field(from, || ()) }
        "fieldbytes" => {
            use std::io::Write;
            let (mut to, from) = std::os::unix::net::UnixStream::pair().unwrap();
            let mut h = black_box(Header([0; 16]));
            put_field_by_bytes(&mut h.0[8..], v[0]);
            to.write_all(&h.0).unwrap();
            receive_field(from, || ())
        }
        "fieldread" => {
            use std::io::{Read, Write};
            let path = std::env::temp_dir().join(format!("beside-{}", std::process::id()));
            std::fs::write(&path, (v[0] << 4 | 5).to_le_bytes()).unwrap();
            let mut file = std::fs::File::open(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            let (mut to, from) = std::os::unix::net::UnixStream::pair().unwrap();
            // Not on the stack: a call is recorded as writing whole words, counted from what any argument register points at, a leftover one too.
            let mut h = black_box(Box::new(Header([0; 16])));
            for i in 8..10 { file.read_exact(&mut h.0[i..i + 1]).unwrap(); }
            to.write_all(&h.0).unwrap();
            receive_field(from, || ())
        }
        "fieldcopied" => {
            let (mut h, mut word) = black_box((Header([0; 16]), 0));
            put_field_by_bytes(&mut h.0[8..], v[0]);
            copy_word(&mut word, &h.0[8..]);
            println!("copied");
            word_is_wrong(&word)
        }
        "fieldfrom" => {
            let here = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let args = [here.local_addr().unwrap().port().to_string(), v[0].to_string()];
            let mut other = std::process::Command::new(std::env::current_exe().unwrap()).arg("fieldto").args(&args).spawn().unwrap();
            receive_field(here.accept().unwrap().0, || assert!(other.wait().unwrap().success()))
        }
        "fieldto" => send_field(std::net::TcpStream::connect(("127.0.0.1", v[0] as u16)).unwrap(), v[1]),
        "halvessent" => {
            use std::io::{Read, Write};
            let (mut to, mut from) = std::os::unix::net::UnixStream::pair().unwrap();
            let mut p = black_box(Halves([7; 2]));
            set_low(&mut p, &v);
            set_high(&mut p, &v);
            to.write_all(p.bytes()).unwrap();
            let mut q = black_box(Halves([0; 2]));
            from.read_exact(q.bytes()).unwrap();
            println!("read");
            eight_is_wrong(black_box(&q))
        }

        "gathered" => {
            use std::io::{IoSlice, Read, Write};
            #[repr(align(8))] struct Message([u8; 16]);
            let (mut from, mut to) = std::os::unix::net::UnixStream::pair().unwrap();
            let (mut m, mut p) = (black_box(Message([0; 16])), black_box(Message([0; 16])));
            set_colour(std::convert::TryInto::try_into(&mut m.0[4..8]).unwrap(), v[0]);
            set_third(&mut m.0, (v[0] >> 8) as u8);
            assert_eq!(from.write_vectored(&[IoSlice::new(&m.0[4..5]), IoSlice::new(&m.0[12..13]), IoSlice::new(&m.0[6..7])]).unwrap(), 3);
            to.read_exact(&mut p.0[6..9]).unwrap();
            println!("read");
            assert_eq!(three_from_6(&p.0).to_string(), "99")
        }
        "twosends" => {
            use std::io::{Read, Write};
            #[repr(align(8))] struct Message([u8; 16]);
            let (mut from, mut to) = std::os::unix::net::UnixStream::pair().unwrap();
            let (mut m, mut p) = (black_box(Message([0; 16])), black_box(Message([0; 16])));
            set_colour(std::convert::TryInto::try_into(&mut m.0[4..8]).unwrap(), v[0]);
            set_third(&mut m.0, (v[0] >> 16) as u8);
            from.write_all(&m.0[4..6]).unwrap();
            from.write_all(&m.0[12..13]).unwrap();
            to.read_exact(&mut p.0[6..9]).unwrap();
            println!("read");
            assert_eq!(three_from_6(&p.0).to_string(), "99")
        }
        "parent" => assert_eq!(unsafe { getppid() }, 0), // PARENT
        "early" | "made" => early(&mode, &v),
        "askoctet" => { let mut b = [0; 8]; let n = ask_octet(two_octets(&v), &mut b); assert_eq!(String::from_utf8_lossy(&b[..n]).into_owned(), "9") }
        "askkey" => { let (mut b, p) = ([0; 8], pair(&v)); let n = ask_key(u64::from(p.m) << 32 | u64::from(p.n), &mut b); assert_eq!(String::from_utf8_lossy(&b[..n]).into_owned(), "9") }
        "halves" | "halvestyped" | "halvesuntyped" | "halvescopied" => {
            let mut p = black_box(Halves([7; 2]));
            set_low(&mut p, &v);
            set_high(&mut p, &v);
            println!("set");
            let n = whole(black_box(&p));
            match mode.as_str() {
                "halves" => assert_eq!(n.to_string(), "99"),
                "halvestyped" => assert_eq!(n, 99),
                "halvesuntyped" => assert_eq!(n as u64, 99),
                _ => { let k = black_box(n); println!("copied"); assert_eq!(black_box(k).to_string(), "99") }
            }
        }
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
