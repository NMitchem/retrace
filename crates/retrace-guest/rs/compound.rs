// M69: a failing `assert_eq!` on a value with parts. Each mode's two sides differ in one place, which a function of its own made wrong on the line with
// the mode's marker, except where the list says otherwise.
//
//   compound tuple     a tuple: the second of three
//   compound vec       a `Vec` of structs: a field of a field of the second
//   compound slice     the same as `&[Row]`
//   compound array     a `Vec` beside an array of numbers
//   compound bytes     a `Vec<u8>`
//   compound veclen    a `Vec` with two elements where three are expected
//   compound text      a `String` in a struct: one byte
//   compound prefix    a `String` in a struct that is the start of the other
//   compound none      `None` where `Some` is expected
//   compound some      `Some` where `None` is expected, of a type whose tag lies in its own bytes
//   compound variant   an enum of several variants, two of them with fields
//   compound payload   the same variant, with another number in it
//   compound err       two `Err` with different texts
//   compound plain     an enum without fields
//   compound boxed     a list of boxes: the value of the second
//   compound shared    an `Rc` of a struct
//   compound float     0.0 beside -0.0, which are equal, and then a float that differs
//   compound beside    a struct whose map is equal, and the number after it is not
//   compound map       a map: nothing in it can be compared
//   compound ne        `assert_ne!` of two equal structs: nothing differs
//   compound wide      a `u128` in a struct
//   compound late      a number that is written twice, with some millions of instructions and no system call after each: the second write is the wrong one
//   compound counted   an `Arc<str>` and an `Rc<[u16]>`, both empty and equal, and the number after them is not
//   compound arctext   an `Arc<str>` that differs in a byte
//   compound rclist    an `Rc<[u16]>`: its second element
//   compound cow       a `Cow` that owns its text beside one that borrows the same, and the number after it is not equal
//   compound cowtext   a `Vec` of `Cow`s, of which the first are equal and the second differ in a byte
//   compound versions  two types of one name whose fields lie in another order: nothing is compared
//   compound hidden    a struct with a number that neither its `==` nor its `Debug` has, and after it one that differs
//   compound negative  an enum with numbers below 0 for its variants, which have fields
//   compound pieces    two numbers that were put into bytes, copied with them and read back
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::hint::black_box;
use std::rc::Rc;
use std::sync::Arc;
#[derive(Clone, Debug, PartialEq)]
enum State { Ready, Waiting(u32), Held { by: String, times: u16 } }
#[derive(Clone, Copy, Debug, PartialEq)]
enum Plain { Low, Middle, High }
#[derive(Clone, Debug, PartialEq)]
struct Clock { zone: i8, nanos: u64 }
#[derive(Clone, Debug, PartialEq)]
struct Row { id: u32, state: State, at: Clock, name: String, tag: Option<u8> }
#[derive(Clone, Debug, PartialEq)]
struct Node { value: u16, next: Option<Box<Node>> }
#[derive(Clone, Debug, PartialEq)]
struct Stock { shelves: BTreeMap<u32, u32>, count: i32 }
#[derive(Clone, Debug, PartialEq)]
struct Reading { zero: f64, level: f32 }
#[derive(Clone, Debug, PartialEq)]
struct Wide { small: u8, big: u128 }
#[derive(Clone, Debug, PartialEq)]
struct Seats { who: Arc<str>, rows: Rc<[u16]>, free: u32 }
#[derive(Clone, Debug, PartialEq)]
struct Token { text: Cow<'static, str>, n: u32 }
mod v1 {
    #[derive(Debug)]
    pub struct Config { pub port: u16, pub retries: u16 }
    impl PartialEq<super::v2::Config> for Config { fn eq(&self, other: &super::v2::Config) -> bool { (self.port, self.retries) == (other.port, other.retries) } }
}
mod v2 {
    #[derive(Debug)]
    #[repr(C)]
    pub struct Config { pub retries: u16, pub port: u16 }
}
struct Keyed { hash: u64, n: u32 }
impl PartialEq for Keyed { fn eq(&self, other: &Keyed) -> bool { self.n == other.n } }
impl std::fmt::Debug for Keyed { fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.debug_struct("Keyed").field("n", &self.n).finish() } }
#[derive(Clone, Debug, PartialEq)]
#[repr(i32)]
enum Code { Failed(u8) = -1, Fine(u32) = 0 }

fn seats(who: &str, rows: &[u16], free: u32) -> Seats { Seats { who: who.into(), rows: rows.into(), free } }
#[inline(never)]
fn leave(s: &mut Seats, n: u32) {
    s.free += n; // COUNTED
}
#[inline(never)]
fn turn(t: &mut Token, n: u32) {
    t.n += n; // COW
}
fn token(text: &str, n: u32) -> Token { Token { text: if text.contains(' ') { Cow::Owned(text.replace(' ', "_")) } else { Cow::Borrowed("ab_cd") }, n } }
#[inline(never)]
fn rekey(k: &mut Keyed, n: u32) {
    k.n -= n; // HIDDEN
}
#[inline(never)]
fn put(out: &mut Vec<u8>, a: u32, b: u64) {
    let (a, b) = (a + 4, b * 3); // PIECES
    out.push(1);
    out.extend_from_slice(&a.to_le_bytes());
    out.push(2);
    out.extend_from_slice(&b.to_le_bytes());
    out.extend_from_slice(&[9; 20]);
}
#[inline(never)]
fn read(b: &[u8]) -> (u32, u64) {
    use std::convert::TryInto;
    (u32::from_le_bytes(b[1..5].try_into().expect("four bytes")), u64::from_le_bytes(b[6..14].try_into().expect("eight bytes")))
}

fn row(id: u32) -> Row {
    Row { id, state: State::Held { by: "ann".to_string(), times: 2 }, at: Clock { zone: -1, nanos: 70 + u64::from(id) }, name: format!("row number {id}"), tag: Some(3) }
}
fn rows() -> Vec<Row> { vec![row(black_box(1)), row(black_box(2)), row(black_box(3))] }

#[inline(never)]
fn count(t: &mut (Plain, u32, Option<String>), by: u32) {
    t.1 += by; // TUPLE
}
#[inline(never)]
fn drift(rows: &mut [Row], by: u64) {
    rows[1].at.nanos -= by; // VEC
}
#[inline(never)]
fn scale(v: &mut [u32], by: u32) {
    v[2] *= by; // ARRAY
}
#[inline(never)]
fn mark(v: &mut [u8], by: u8) {
    v[3] ^= by; // BYTES
}
#[inline(never)]
fn add(v: &mut Vec<u32>, n: u32) {
    v.push(n); // VECLEN
}
#[inline(never)]
fn rename(row: &mut Row, to: u8) {
    let mut name = std::mem::take(&mut row.name).into_bytes();
    name[4] = to; // TEXT
    row.name = String::from_utf8(name).unwrap();
}
#[inline(never)]
fn cut(row: &mut Row, at: usize) {
    row.name.truncate(at); // PREFIX
}
#[inline(never)]
fn find(rows: &[Row], id: u32) -> Option<String> {
    for row in rows { if row.id == id { return Some(row.name.clone()); } }
    None // NONE
}
#[inline(never)]
fn first(rows: &[Row]) -> Option<String> {
    Some(rows[0].name.clone()) // SOME
}
#[inline(never)]
fn wait(row: &mut Row, n: u32) {
    row.state = State::Waiting(n); // VARIANT
}
#[inline(never)]
fn hold(row: &mut Row, n: u16) {
    if let State::Held { times, .. } = &mut row.state { *times += n; } // PAYLOAD
}
#[inline(never)]
fn refuse(why: &str) -> Result<u32, String> { Err(why.to_string()) }
#[inline(never)]
fn raise(level: &mut Plain, to: Plain) {
    *level = to; // PLAIN
}
#[inline(never)]
fn grow(list: &mut Node, by: u16) {
    list.next.as_mut().unwrap().value += by; // BOXED
}
#[inline(never)]
fn number(row: &mut Row, by: u32) {
    row.id += by; // SHARED
}
#[inline(never)]
fn warm(reading: &mut Reading, by: f32) {
    reading.level *= by; // FLOAT
}
#[inline(never)]
fn take(stock: &mut Stock, n: i32) {
    stock.count -= n; // BESIDE
}
#[inline(never)]
fn widen(w: &mut Wide, by: u128) {
    w.big += by; // WIDE
}
#[inline(never)]
fn early(t: &mut (u32, u32), n: u32) {
    t.1 = n; // EARLY
}
#[inline(never)]
fn late(t: &mut (u32, u32), by: u32) {
    t.1 += by; // LATE
}
#[inline(never)]
fn spin(rounds: u32) -> u32 { (0..rounds).fold(7u32, |h, i| black_box(h.rotate_left(5) ^ i)) }

fn main() {
    let good = rows();
    let mut bad = good.clone();
    let list = Node { value: 1, next: Some(Box::new(Node { value: 2, next: None })) };
    let stock = Stock { shelves: BTreeMap::from([(1, 10), (2, 20)]), count: black_box(30) };
    match std::env::args().nth(1).as_deref().unwrap() {
        "tuple" => {
            let mut t = (Plain::Low, black_box(4), Some("same".to_string()));
            count(&mut t, black_box(3));
            assert_eq!(t, (Plain::Low, 4, Some("same".to_string())));
        }
        "vec" => { drift(&mut bad, black_box(5)); assert_eq!(bad, good); }
        "slice" => { drift(&mut bad, black_box(5)); assert_eq!(&bad[..], &good[..]); }
        "array" => { let mut v = vec![1u32, 2, black_box(3)]; scale(&mut v, black_box(4)); assert_eq!(v, [1, 2, 3]); }
        "bytes" => { let mut v = vec![9u8, 8, 7, black_box(6), 5]; mark(&mut v, black_box(1)); assert_eq!(v, vec![9u8, 8, 7, 6, 5]); }
        "veclen" => { let mut v = Vec::new(); add(&mut v, black_box(1)); add(&mut v, black_box(2)); assert_eq!(v, vec![1, 2, 3]); }
        "text" => { rename(&mut bad[0], black_box(b'Z')); assert_eq!(bad[0], good[0]); }
        "prefix" => { cut(&mut bad[0], black_box(5)); assert_eq!(bad[0], good[0]); }
        "none" => assert_eq!(find(&good, black_box(9)), Some("row number 9".to_string())),
        "some" => assert_eq!(first(&good), None),
        "variant" => { wait(&mut bad[2], black_box(6)); assert_eq!(bad, good); }
        "payload" => { hold(&mut bad[2], black_box(6)); assert_eq!(bad, good); }
        "err" => assert_eq!(refuse(black_box("too late")), refuse(black_box("too early"))),
        "plain" => { let mut level = black_box(Plain::Low); raise(&mut level, black_box(Plain::High)); assert_eq!(level, Plain::Middle); }
        "boxed" => { let mut other = list.clone(); grow(&mut other, black_box(40)); assert_eq!(other, list); }
        "shared" => { number(&mut bad[0], black_box(50)); assert_eq!(Rc::new(bad.swap_remove(0)), Rc::new(good[0].clone())); }
        "float" => {
            let mut reading = Reading { zero: black_box(-0.0), level: black_box(1.5) };
            warm(&mut reading, black_box(2.0));
            assert_eq!(reading, Reading { zero: 0.0, level: 1.5 });
        }
        "beside" => { let mut other = stock.clone(); take(&mut other, black_box(7)); assert_eq!(other, stock); }
        "map" => assert_eq!(stock.shelves, BTreeMap::from([(1, 10), (2, 21)])),
        "ne" => assert_ne!(bad, good),
        "wide" => { let mut w = Wide { small: 1, big: black_box(1 << 70) }; widen(&mut w, black_box(5)); assert_eq!(w, Wide { small: 1, big: 1 << 70 }); }
        "late" => {
            let mut t = (1, 0);
            early(&mut t, black_box(30));
            t.0 = spin(60_000) | 1;
            late(&mut t, black_box(4));
            let again = spin(60_000);
            black_box(again);
            assert_eq!(t, (t.0, 30));
        }
        "counted" => {
            let mut s = seats("", &[], black_box(5));
            leave(&mut s, black_box(2));
            assert_eq!(s, seats("", &[], 5));
        }
        "arctext" => assert_eq!(seats(black_box("login"), &[5, 2], 1), seats("logout", &[5, 2], 1)),
        "rclist" => assert_eq!(seats("ann", &[5, black_box(2)], 1), seats("ann", &[5, 3], 1)),
        "cow" => {
            let mut t = token(black_box("ab cd"), 5);
            turn(&mut t, black_box(2));
            assert_eq!(t, token("ab_cd", 8));
        }
        "cowtext" => assert_eq!(vec![Cow::from(black_box("x y").replace(' ', "_")), Cow::from("ab_cd")], vec![Cow::from("x_y"), Cow::from("ab_cD")]),
        "versions" => assert_eq!(v1::Config { port: black_box(80), retries: black_box(4) }, v2::Config { port: 80, retries: 3 }),
        "hidden" => {
            let mut k = Keyed { hash: black_box(0x1234_5678_9abc), n: black_box(50) };
            rekey(&mut k, black_box(9));
            assert_eq!(k, Keyed { hash: 0x9876_5432_1000, n: 50 });
            black_box(k.hash);
        }
        "negative" => assert_eq!(vec![Code::Fine(1), Code::Failed(black_box(3))], vec![Code::Fine(1), Code::Fine(3)]),
        "pieces" => {
            let mut out = Vec::new();
            put(&mut out, black_box(30), black_box(7));
            let sent = black_box(out.to_vec());
            assert_eq!(read(&sent), (34, 24));
        }
        other => panic!("no mode {other}"),
    }
}
