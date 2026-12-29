// M65 D9 fixture: a failure that shows on the client and is caused on the server, across a TCP connection inside the
// program. A server thread sends bytes, the client (main) reads them, copies them into an integer and asserts on it
// against a wrong expected value, so the program panics. Nothing computes on the received bytes before the assert.
//
//   tcpchase copy       the server copies a u64 it set at the line marked FIELD into its reply: the chase from the client's
//                       operand crosses the connection and ends at that line
//   tcpchase direct     as copy, but the client's assert reads its receive buffer itself, with no copy first
//   tcpchase relay      as copy, through a relay thread that receives the bytes and sends the same buffer on
//   tcpchase table      the server formats an integer with `format!("{}")`: the digit is looked up in a table in core::fmt
//   tcpchase computed   the server formats 7.0 with `format!`: the chase crosses the connection and ends at the digit store
//                       in core::num::flt2dec, which computed the byte (an integer's digits are looked up in a table
//                       instead, and the chase then ends at that read of the table)
//   tcpchase strcopy    a client asserts on a response body as a string; the server joins two header values into it,
//                       copying the separator at the line marked JOIN, and that line copies the wrong literal
//   tcpchase strcomputed  as strcopy, but the body is `format!("{}", 7.0)`, computed by the standard library
//   tcpchase strtable   as strcomputed, but the body is an integer, `format!("{}", 3u64)`, whose digit is looked up in a
//                       table in core::fmt; and the client's assert carries the whole response in its message, so the
//                       message holds the header/body blank line before its `left:` and `right:` lines
//   tcpchase plain      no sockets: a String built by push_str of a wrong literal, then an assert on it
//   tcpchase fields     no sockets: two fields of a struct are set from constants on two lines (FLAG, PICKED), and an assert on the second, which is wrong
//   tcpchase digit      no sockets: 107 is written as text (DIGITTEXT), and an assert on its last character alone, as a byte
//   tcpchase tail       as plain, but the literal is 212 bytes long and wrong at its end (WRONGTAIL)
//   tcpchase block      no sockets: 100,000 bytes of the program's data are copied (BLOCK), and an assert on the last, which is wrong
//   tcpchase blockvec   as block, into memory that is allocated after the data's address was taken (BLOCKVEC)
// In the modes below, too, there are no sockets, and an assert on what one function gave.
//   tcpchase digitsum   107 is computed from 51 and written as text (DIGITSUM); the last character is a byte, 55, and 51 is what it should be
//   tcpchase digitpad   107 is written as text (DIGITPAD) into a buffer that holds nothing but the digit 0
//   tcpchase digitown   107 is written as text (DIGITOWN) by the program's own code, and the last character masked, which changes nothing
//   tcpchase digitsent  the same text goes through a pipe in the program, and is read one byte at a time; the assert is on the last
//   tcpchase digitsentcopy  as digitsent, with a copy of the last
//   tcpchase digitcopied  as digitown, but the text ends a longer one, which is copied by strcpy, and the assert is on the last character of the copy
//   tcpchase copied <function>  a string of the program's data is copied by that function of the C library (COPIED), and an assert is on its last character
//   tcpchase inbox      the first byte of this program's file is read into the program's data, and found there by an index
//   tcpchase part       a byte of a wider number (PART)
//   tcpchase positive   a float (POSITIVEOF) whose sign bit is cleared, which it was already
//   tcpchase rate       a float that is a constant
//   tcpchase sign       a float is put together of one's magnitude and another's sign (SIGNED)
//   tcpchase rates      as positive, of an entry of a table of floats
//   tcpchase wide       a character that was held in four bytes (WIDE) is put in a string
use std::convert::TryInto;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

struct Reply { field: u64 }

fn serve_copy(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let mut reply = Reply { field: 0 };
    reply.field = 0x1122_3344_5566_7788; // FIELD
    let bytes = reply.field.to_le_bytes();
    s.write_all(&bytes).unwrap(); // SEND
}

fn serve_computed(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let digit = std::hint::black_box(7.0f64);
    let text = format!("{}", digit); // FORMAT
    s.write_all(text.as_bytes()).unwrap(); // SEND
}

// The middle of a relay: it takes the server's bytes from one connection and sends the same buffer on to the client.
fn serve_relay(l: TcpListener, upstream: u16) {
    let (mut down, _) = l.accept().unwrap();
    let mut up = TcpStream::connect(("127.0.0.1", upstream)).unwrap();
    let mut buf = [0u8; 8];
    up.read_exact(&mut buf).unwrap();
    down.write_all(&buf).unwrap(); // RELAYSEND
}

fn serve_table(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let n = std::hint::black_box(7u32); // TABLESEVEN
    let text = format!("{}", n); // FORMAT
    s.write_all(text.as_bytes()).unwrap(); // SEND
}

fn body_of(response: &str) -> &str {
    response.split("\r\n\r\n").nth(1).unwrap()
}

// The server of a response body: it reads the request, slices out the two values of `X` without copying and joins them.
fn serve_strcopy(l: TcpListener, mode: &str) {
    let (mut s, _) = l.accept().unwrap();
    let mut req = [0u8; 64];
    let n = s.read(&mut req).unwrap();
    let text = std::str::from_utf8(&req[..n]).unwrap();
    let mut values = text.lines().filter_map(|l| l.strip_prefix("X: "));
    let (a, b) = (values.next().unwrap(), values.next().unwrap());
    let body = if mode == "strtable" {
        format!("{}", std::hint::black_box(3u64))
    } else if mode == "strcomputed" {
        format!("{}", std::hint::black_box(7.0f64))
    } else {
        let mut joined = String::new();
        joined.push_str(a);
        joined.push_str(std::hint::black_box("; ")); // JOIN
        joined.push_str(b);
        format!("\"{}\"", joined)
    };
    let response = format!("HTTP/1.1 200 OK\r\n\r\n{}", body);
    s.write_all(response.as_bytes()).unwrap(); // SEND
}

#[repr(align(8))]
struct Aligned([u8; 8]);

struct Choice { flag: bool, picked: u16 }

#[inline(never)]
fn choose(s: &mut Choice) {
    s.flag = std::hint::black_box(true); // FLAG
    s.picked = std::hint::black_box(201); // PICKED
}

macro_rules! long {
    () => { concat!("the first of four pieces of a string, 52 bytes long. ", "the second of four pieces of a string, 52 bytes also ", "the third of four pieces of a string, 52 bytes also. ",
                    "the last of four pieces of a string, and 50 bytes ") };
}

static BLOCK: [u8; 100_000] = {
    let mut b = [1; 100_000];
    b[99_999] = 9;
    b
};

static DIGITS: [u8; 10] = *b"0123456789";

#[inline(never)]
fn write_digits(mut n: u32, to: &mut [u8; 3]) {
    for i in (0..3).rev() {
        to[i] = DIGITS[(n % 10) as usize]; // DIGITOWN
        n /= 10;
    }
}

#[inline(never)]
fn low(b: &u8) -> u8 {
    *b & 0x7f
}

extern "C" {
    fn strcpy();
    fn strncpy();
    fn strlcpy();
    fn memccpy();
}

/// `from`, which ends with a 0, copied to `to` by `function`. The third argument is not a length for all of them: strcpy has none, which is 0 here, and
/// memccpy has the byte to stop after, which is 0.
#[inline(never)]
fn copy_by(function: &str, to: &mut [u8; 40], from: &[u8]) {
    type Copier = unsafe extern "C" fn(*mut u8, *const u8, usize, usize) -> usize;
    let (f, third): (unsafe extern "C" fn(), usize) = match function {
        "strcpy" => (strcpy, 0),
        "strncpy" => (strncpy, 40),
        "strlcpy" => (strlcpy, 40),
        "memccpy" => (memccpy, 0),
        other => panic!("no such function: {}", other),
    };
    unsafe { std::mem::transmute::<unsafe extern "C" fn(), Copier>(f)(to.as_mut_ptr(), from.as_ptr(), third, 40) }; // COPIED
}

static INBOX: [AtomicU8; 8] = [const { AtomicU8::new(0) }; 8];

#[inline(never)]
fn first_in_inbox(i: usize) -> u8 {
    INBOX[i].load(Relaxed)
}

#[inline(never)]
fn part() -> u8 {
    0x107u32.to_le_bytes()[0] // PART
}

#[inline(never)]
fn positive(x: &f64) -> f64 {
    f64::from_bits(x.to_bits() & !(1 << 63))
}

#[inline(never)]
fn rate() -> f64 {
    7.25
}

#[inline(never)]
fn with_sign(x: &f64, of: &f64) -> f64 {
    let sign = 1 << 63;
    f64::from_bits(x.to_bits() & !sign | of.to_bits() & sign) // SIGNED
}

static RATES: [f64; 3] = [1.5, 7.25, 9.5];

#[inline(never)]
fn rate_of(i: usize) -> f64 {
    f64::from_bits(RATES[i].to_bits() & !(1 << 63))
}

#[inline(never)]
fn ascii(c: &char) -> u8 {
    (*c as u32 & 0x7f) as u8
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "copy".into());
    if mode == "plain" {
        let mut built = String::new();
        built.push_str("abc");
        built.push_str(std::hint::black_box("XYZ")); // WRONG
        assert_eq!(built, "abcxyz", "the built string");
        return;
    }
    if mode == "fields" {
        let mut s = Choice { flag: false, picked: 0 };
        choose(&mut s);
        assert_eq!(s.picked, 200, "the field, with the flag {}", s.flag);
        return;
    }
    if mode == "tail" {
        let mut built = String::new();
        built.push_str(std::hint::black_box(concat!(long!(), "XYZ"))); // WRONGTAIL
        assert_eq!(built, concat!(long!(), "xyz"), "the built string");
        return;
    }
    if mode == "block" {
        let mut copy = std::hint::black_box(vec![0u8; 100_000]);
        copy.copy_from_slice(std::hint::black_box(&BLOCK)); // BLOCK
        assert_eq!(copy[99_999], 1, "the last byte");
        return;
    }
    if mode == "blockvec" {
        let copy = std::hint::black_box(&BLOCK).to_vec(); // BLOCKVEC
        assert_eq!(copy[99_999], 1, "the last byte");
        return;
    }
    match mode.as_str() {
        "digitsum" => {
            let text = format!("{}", std::hint::black_box(51u32) + 56); // DIGITSUM
            assert_eq!(text.as_bytes()[2], 51, "the last character");
        }
        "digitpad" => {
            let mut text = [b'0'; 8];
            write!(&mut text[..], "{}", std::hint::black_box(107u32)).unwrap(); // DIGITPAD
            assert_eq!(text[2], b'3', "the last character");
        }
        "digitown" | "digitsent" | "digitsentcopy" => {
            let mut text = [0; 3];
            write_digits(std::hint::black_box(107), &mut text);
            println!(".");
            if mode == "digitown" {
                assert_eq!(low(&text[2]), b'3', "the last character");
            }
            let (mut from, mut to) = std::io::pipe().unwrap();
            to.write_all(&text).unwrap();
            let mut one = [0u8; 1];
            for _ in 0..3 { from.read_exact(&mut one).unwrap(); }
            if mode == "digitsent" {
                assert_eq!(one[0], b'3', "the last character");
            }
            let copy = std::hint::black_box(one[0]);
            assert_eq!(copy, b'3', "the last character");
        }
        "digitcopied" => {
            let (mut text, mut to) = (*b"the number that was written as text: 000\0", [0; 40]);
            write_digits(std::hint::black_box(107), (&mut text[29..32]).try_into().unwrap());
            println!(".");
            text[32] = 0;
            copy_by("strcpy", &mut to, &text);
            assert_eq!(to[31], b'3', "the last character");
        }
        "copied" => {
            let mut to = [0; 40];
            copy_by(&std::env::args().nth(2).unwrap(), &mut to, b"0123456789abcdefghijklmnopqrstuvwX\0");
            assert_eq!(to[33], b'x', "the last character");
        }
        "inbox" => {
            let mut file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
            file.read_exact(unsafe { std::slice::from_raw_parts_mut(INBOX.as_ptr() as *mut u8, 8) }).unwrap();
            assert_eq!(first_in_inbox(std::hint::black_box(0)), 0, "the byte");
        }
        "part" => assert_eq!(part(), 8, "the byte"),
        "positive" => {
            let x = std::hint::black_box(2.25f64); // POSITIVEOF
            println!(".");
            assert_eq!(positive(&x), 2.5, "the size");
        }
        "sign" => {
            let (x, of) = std::hint::black_box((2.25f64, -1.0f64));
            println!(".");
            assert_eq!(with_sign(&x, &of), 2.25, "the size");
        }
        "rate" => assert_eq!(rate(), 7.5, "the rate"),
        "rates" => assert_eq!(rate_of(std::hint::black_box(1)), 7.5, "the rate"),
        "wide" => {
            let c = std::hint::black_box('X'); // WIDE
            println!(".");
            let text = format!("ab{}", ascii(&c) as char);
            assert_eq!(text, "abc", "the text");
        }
        _ => {}
    }
    if mode == "digit" {
        let n = std::hint::black_box(107u32); // DIGITFROM
        let text = format!("{}", n); // DIGITTEXT
        let last = text.as_bytes()[2];
        assert_eq!(last, b'3', "the last digit");
        return;
    }
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let upstream = l.local_addr().unwrap().port();
    let mut port = upstream;
    let server = match mode.as_str() {
        "computed" => std::thread::spawn(move || serve_computed(l)),
        "table" => std::thread::spawn(move || serve_table(l)),
        "strcopy" => std::thread::spawn(move || serve_strcopy(l, "strcopy")),
        "strcomputed" => std::thread::spawn(move || serve_strcopy(l, "strcomputed")),
        "strtable" => std::thread::spawn(move || serve_strcopy(l, "strtable")),
        "relay" => {
            let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
            port = l2.local_addr().unwrap().port();
            let up = std::thread::spawn(move || serve_copy(l));
            let mid = std::thread::spawn(move || serve_relay(l2, upstream));
            std::thread::spawn(move || { up.join().unwrap(); mid.join().unwrap(); })
        }
        _ => std::thread::spawn(move || serve_copy(l)),
    };
    let mut c = TcpStream::connect(("127.0.0.1", port)).unwrap();
    if mode == "strcopy" || mode == "strcomputed" || mode == "strtable" {
        c.write_all(b"GET / HTTP/1.1\r\nX: a\r\nX: b\r\n\r\n").unwrap(); // REQUEST
        let mut resp = String::new();
        c.read_to_string(&mut resp).unwrap(); // RECV
        if mode == "strtable" {
            // The message holds the response, so it holds the blank line between the headers and the body.
            assert_eq!(body_of(&resp), "2", "the response: {resp}");
        } else {
            let want = if mode == "strcopy" { "\"a, b\"" } else { "3" };
            assert_eq!(body_of(&resp), want, "the response body");
        }
    } else if mode == "direct" {
        // The assert reads the receive buffer itself: its operand is a reference into the buffer, with no copy first.
        let mut buf = Aligned([0u8; 8]);
        c.read_exact(&mut buf.0).unwrap(); // RECV
        let got: &u64 = unsafe { &*(buf.0.as_ptr() as *const u64) };
        assert_eq!(*got, 0x1122_3344_5566_7799, "the server's field");
    } else if mode == "computed" || mode == "table" {
        let mut buf = [0u8; 1];
        c.read_exact(&mut buf).unwrap(); // RECV
        let got = buf[0];
        assert_eq!(got, b'3', "the server's digit");
    } else {
        let mut buf = [0u8; 8];
        c.read_exact(&mut buf).unwrap(); // RECV
        let got = u64::from_le_bytes(buf);
        assert_eq!(got, 0x1122_3344_5566_7799, "the server's field");
    }
    server.join().unwrap();
}
