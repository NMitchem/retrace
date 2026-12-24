// A client and a server that are two programs, for `explain` to follow a wrong value from the client's failed assert into the server's
// recording. The client starts the server as a program of its own (the same binary, so a recording made with `--children` holds both), reads
// the port the server prints on its stdout, talks to it over 127.0.0.1 and asserts on what came back. Nothing computes on the bytes between the
// server's send and the client's assert, so the chase goes from one to the other by copies. Each marker is a comment on the line a row looks for.
// Each server is a function that is never inlined: in an optimised build the compiler would put a function called once into its caller, and
// a line in it would be named by the line of the call, which is a limit of `explain` the rows on this program do not set out to measure.
//
//   crosschase copystr   the server builds its reply from a wrong string literal (WRONGSTR)
//   crosschase echo      the client sends a wrong name (SENTNAME) and the server sends it back in its reply: the value goes from the client to
//                        the server and back to the client
//   crosschase sibling   the client talks to a front server, which asks a back server for the reply and sends the bytes it got on as they are;
//                        the back server's reply is built from a wrong literal (BACKSTR)
//   crosschase second    the server answers two requests on one connection, the first right and the second from a wrong literal (SECOND)
//   crosschase pieces    the server sends 4 MiB, one byte of it (at 3 MiB) wrong (LATEBYTE); the client asserts on that byte
//   crosschase killed    as copystr, and the client kills the server with SIGKILL before it asserts
//   crosschase bounce <rounds>   the client sends a wrong name (BOUNCENAME) and the server sends back what it got, in the buffer it got it in;
//                        the client sends on a copy of what it got back (BOUNCECOPY), and so on for <rounds> round trips, so the value goes
//                        out and back twice as many times as there are rounds and ends up in the client's assert
//
// In the modes below the server computes a number and writes it as text (at STATUSTEXT, CODETEXT, IDTEXT, NEGATIVETEXT, TOTALTEXT and FOLDEDTEXT). The numbers it computes
// with are written before it reads the request and go through `black_box`, so a handler reads each from memory, as a server reads what it was asked
// for or what it has stored. Each handler is one function with its marker on the line that computes.
//
//   crosschase status    the server adds one to a stored 200 (STATUS) and sends it as `HTTP/1.1 201`; the client parses it as a number
//   crosschase codestatus   as status, but the status line is written as the `http` and `hyper` crates write one: its three digits are copied (CODETEXT) from
//                        a table of those of each number from 100 to 999
//   crosschase movedstatus   as codestatus, but the status is moved about with the reply it belongs to, 112 bytes, before it is written (ROUTED, DATED,
//                        QUEUED), and the server asks the time in between, as one built with `hyper` and without optimisation does
//   crosschase onelayer      as movedstatus, and the reply goes through all of that twice more, as each layer of an `axum` server moves it again
//   crosschase twolayers     and with two layers
//   crosschase conststatus   the handler returns 201 (CONSTSTATUS)
//   crosschase id        the server adds 6 to a stored 1 (ID) and sends it in a JSON body, on which the client asserts as a string
//   crosschase negative  as id, but it takes 6 from it (NEGATIVE), and the number it sends is negative
//   crosschase total     the server computes `price * count - discount` (TOTAL) of three stored numbers
//   crosschase pick      the server takes one of two stored numbers by a flag (PICK), the wrong one (PICKED, and not OTHER)
//   crosschase lookup    the server reads its status from a table in the code by a stored route number (LOOKUP)
//   crosschase price     the server multiplies two stored floats (PRICE) and writes the product with two decimals (PRICETEXT)
//   crosschase folded    the server makes a digit of `'0' + (x - 1 + f)` (FOLDED): an optimised build never has the number in a register
//   crosschase copied    the server copies the start of a string of the code's, whose characters are two bytes each, by a counter (COUNTER) into
//                        its reply (COPIED): the character it copies wrong is a '1', at index 1
//   crosschase chosen    the server adds one to a stored number where two comparisons hold, and takes another number where not (CHOSEN)
//   crosschase compared  the server sends whether two comparisons hold, as a number (COMPARED)
//   crosschase wrapped   the server adds two stored numbers with a function of the standard library's (WRAPPED)
//   crosschase inexact   as price, with factors whose product, 7.13, is not a number that a float holds exactly
//   crosschase large     as id, but the number is sent as four bytes after a `#`, so its address in the server is odd (LARGE, LARGETEXT)
//   crosschase network   the server computes a length (PAYLOAD) and sends it in network order, written with `to_be_bytes` (NETWORKPUT, NETWORKSEND)
//   crosschase networkapart  the same, with each byte stored by itself (NETWORKAPART)
//
// In the modes below there is no server: the program computes a number and asserts on it. What it computes with was written before a system call, so the
// computation reads it from memory.
//
//   crosschase drifted   12, which was right, is changed on two lines (DRIFTED, DRIFTEDON)
//   crosschase counted <rounds>   a number is one more than the one before, <rounds> times (COUNTED), with a system call after each
//   crosschase masked <rounds>    a wrong number (MASKEDWRONG) is masked <rounds> times (MASKED), which changes nothing, with a system call after each
//   crosschase summed    ten numbers are added on ten lines (SUMMED1 to SUMMED10)
//   crosschase far <rounds>       a number is computed (FAR) and used after a loop of <rounds> rounds with no system call
//   crosschase halves <upper>     a 64-bit number is written as two of 32 bits, 201 (LOWER) and then <upper> (UPPER), and one is added
//   crosschase halfread  the lower half of a 64-bit number is written, 201 (LOWER), and then an upper one that is not 0; 0 is read over that from a pipe,
//                        and one is added
//   crosschase quietly   12, which was right, has one added (COUNTED), and is masked, which changes nothing
//   crosschase straight  as drifted, with no system call before it: the 12 is a constant of the code
//   crosschase beside    a number computed from the program's data (BESIDE) is added (ADDED) to 0, which was right
//   crosschase scaled    a number of the program's data is multiplied by one of the code's (SCALED)
//   crosschase tallied   a number is written to an entry of a table of the program's (TALLIED), and one is added
//   crosschase adding    a number is added to one in memory by one atomic instruction (ADDING), and one is added
//   crosschase pointed   one is added to a number of the program's data, whose address was in memory
//   crosschase indexed   an index is computed (INDEXED), and one is added to the entry of the program's data it finds (ENTRYADDED)
//   crosschase farindex <rounds>  as indexed, with a loop of <rounds> rounds between the two
//   crosschase split     a 64-bit number across the boundary of two words: the lower half is the program's data, the upper one was written (SPLIT)
//   crosschase paired    a sum (PAIRED) is returned as the upper half of a register
//   crosschase sent      201 (SENT) goes through a pipe in the program, and one is added
//   crosschase fresh     a function of the system's that did not run before runs between the 12 and the one that is added to it
//
//   crosschase halved    the server sends a 64-bit number in two halves (FIRSTHALF, REFILLED), each from the same buffer, and has ended when the client
//                        reads it
//   crosschase option    the server sends a header whose value is a wrong literal (HEADER); the client takes it as an `Option<&str>` and compares it
//                        with `Some("true")`
//
// One mode starts no server, for a constant, which has no line:
//   crosschase fixed     the number a function returns as a constant, stored and compared (FIXED)
//
// With `CROSSCHASE_SERVER` set, the server is the program at that path, as when a test starts the project's server, which is built by itself.
//
//   crosschase serve <role> [<port>]   a server: roles are the modes above, and `back` and `front <back's port>` for sibling. It listens on
//                        127.0.0.1:0, prints the port and a newline, and serves one connection.
use std::hint::black_box;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::num::NonZeroU16;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering::Relaxed};

/// A server of this binary, started as `serve <role> <extra>...`, and the port it printed.
fn start(role: &str, extra: &[String]) -> (Child, u16) {
    let exe = std::env::var_os("CROSSCHASE_SERVER").map_or_else(|| std::env::current_exe().unwrap(), Into::into);
    let mut child = Command::new(exe).arg("serve").arg(role).args(extra).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let port = line.trim().parse().unwrap_or_else(|_| panic!("the server printed {line:?}, not a port"));
    (child, port)
}

fn connect(port: u16) -> TcpStream { TcpStream::connect(("127.0.0.1", port)).unwrap() }

fn listen() -> TcpListener {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    println!("{}", l.local_addr().unwrap().port());
    l
}

#[inline(never)]
fn serve_copystr(l: TcpListener, killed: bool) {
    let (mut s, _) = l.accept().unwrap();
    let mut req = [0u8; 8];
    let _ = s.read(&mut req).unwrap();
    let mut body = String::from("user=");
    body.push_str(std::hint::black_box("bob")); // WRONGSTR
    s.write_all(body.as_bytes()).unwrap(); // COPYSEND
    // A server the client kills waits for another request, so that it is killed in the middle of its run, with no ending.
    if killed { let _ = s.read(&mut req); }
}

#[inline(never)]
fn serve_echo(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let mut req = [0u8; 64];
    let n = s.read(&mut req).unwrap();
    let text = std::str::from_utf8(&req[..n]).unwrap();
    let name = text.strip_prefix("NAME ").unwrap().trim_end();
    let reply = format!("hello {}", name); // ECHO
    s.write_all(reply.as_bytes()).unwrap(); // ECHOSEND
}

// The back server of a sibling pair: the reply of `copystr`, to the front server.
#[inline(never)]
fn serve_back(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let mut req = [0u8; 8];
    let _ = s.read(&mut req).unwrap();
    let mut body = String::from("user=");
    body.push_str(std::hint::black_box("bob")); // BACKSTR
    s.write_all(body.as_bytes()).unwrap(); // BACKSEND
}

// The front server: it takes the client's request to the back server and sends the reply it gets on from the buffer it read it into, with no
// copy, so the bytes the client reads were last written by the front server's own read from the back server.
#[inline(never)]
fn serve_front(l: TcpListener, back: u16) {
    let (mut client, _) = l.accept().unwrap();
    let mut req = [0u8; 8];
    let n = client.read(&mut req).unwrap();
    let mut up = connect(back);
    up.write_all(&req[..n]).unwrap();
    let mut reply = [0u8; 8];
    up.read_exact(&mut reply).unwrap(); // FRONTRECV
    client.write_all(&reply).unwrap(); // FRONTSEND
}

#[inline(never)]
fn serve_second(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let mut n = 0;
    loop {
        let mut req = [0u8; 8];
        match s.read(&mut req) { Ok(0) | Err(_) => break, Ok(_) => {} }
        n += 1;
        let mut word = String::new();
        word.push_str(if n == 1 { "red" } else { std::hint::black_box("rex") }); // SECOND
        s.write_all(word.as_bytes()).unwrap(); // SECONDSEND
    }
}

// The server of `bounce`: what it reads it writes back from the same buffer, until the client closes the connection.
#[inline(never)]
fn serve_bounce(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    loop {
        let mut buf = [0u8; 11];
        if s.read_exact(&mut buf).is_err() { break; } // BOUNCERECV
        s.write_all(&buf).unwrap(); // BOUNCEBACK
    }
}

#[inline(never)]
fn serve_pieces(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let mut req = [0u8; 8];
    let _ = s.read(&mut req).unwrap();
    let mut body = vec![b'a'; 4 << 20];
    body[3 << 20] = b'z'; // LATEBYTE
    s.write_all(&body).unwrap(); // PIECESEND
}

#[inline(never)]
fn serve_halved(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let mut req = [0u8; 8];
    let _ = s.read(&mut req).unwrap();
    let n = black_box(12_884_901_897u64).to_le_bytes();
    let mut half = [0; 4];
    half.copy_from_slice(&n[..4]); // FIRSTHALF
    s.write_all(black_box(&half)).unwrap(); // FIRSTSEND
    half.copy_from_slice(&n[4..]); // REFILLED
    s.write_all(black_box(&half)).unwrap();
}

/// What the handlers compute with.
struct Stored { status: u16, id: i64, price: i64, count: i64, discount: i64, flag: bool, picked: u16, other: u16, route: usize, amount: f64, rate: f64, x: u8, f: u8 }

#[inline(never)]
fn stored() -> Box<Stored> {
    let mut s = Box::new(Stored { status: 0, id: 0, price: 0, count: 0, discount: 0, flag: false, picked: 0, other: 0, route: 0, amount: 0.0, rate: 0.0, x: 0, f: 0 });
    s.status = black_box(200);
    s.id = black_box(1);
    s.price = black_box(12);
    s.count = black_box(11);
    s.discount = black_box(5);
    s.flag = black_box(true); // FLAG
    s.picked = black_box(201); // PICKED
    s.other = black_box(200); // OTHER
    s.route = black_box(2);
    s.amount = black_box(5.0);
    s.rate = black_box(1.5);
    s.x = black_box(3);
    s.f = black_box(5);
    s
}

#[inline(never)]
fn next_status(s: &Stored) -> u16 {
    s.status + 1 // STATUS
}

#[inline(never)]
fn const_status() -> u16 {
    black_box(201) // CONSTSTATUS
}

#[inline(never)]
fn next_id(s: &Stored) -> i64 {
    s.id + 6 // ID
}

#[inline(never)]
fn negative_id(s: &Stored) -> i64 {
    s.id - 6 // NEGATIVE
}

#[inline(never)]
fn large(s: &Stored) -> u32 {
    s.route as u32 + 258 // LARGE
}

#[inline(never)]
fn payload(s: &Stored) -> u32 {
    s.route as u32 + 70_000 // PAYLOAD
}
#[inline(never)]
fn serve_network(l: TcpListener, apart: bool) {
    let (mut s, _) = l.accept().unwrap();
    let mut req = [0u8; 8];
    let _ = s.read(&mut req).unwrap();
    let n = payload(&stored());
    let mut head = black_box([1u8; 8]);
    if apart {
        for i in 0..4 { head[i] = black_box((n >> (24 - 8 * i)) as u8); } // NETWORKAPART
    } else {
        head[..4].copy_from_slice(&n.to_be_bytes()); // NETWORKPUT
    }
    s.write_all(&black_box(&head)[..4]).unwrap(); // NETWORKSEND
}

#[inline(never)]
fn total(s: &Stored) -> i64 {
    s.price * s.count - s.discount // TOTAL
}

#[inline(never)]
fn pick(flag: bool, a: u16, b: u16) -> u16 {
    if flag { a } else { b } // PICK
}

const STATUSES: &[u16; 4] = &[200, 404, 201, 500];

#[inline(never)]
fn status_of_route(s: &Stored) -> u16 {
    STATUSES[s.route] // LOOKUP
}

#[inline(never)]
fn price(s: &Stored) -> f64 {
    s.amount * s.rate // PRICE
}

#[inline(never)]
fn digit(s: &Stored) -> u8 {
    b'0' + (s.x - 1 + s.f) // FOLDED
}

/// "v1-b" in characters of two bytes, as wide as the pairs of a table of digits.
const TAG: &[u16; 4] = &[b'v' as u16, b'1' as u16, b'-' as u16, b'b' as u16];

#[inline(never)]
fn tagged(tag: &[u16], len: usize) -> String {
    let mut text = String::from("tag=");
    for i in 0..len { // COUNTER
        text.push(tag[i] as u8 as char); // COPIED
    }
    text
}

#[inline(never)]
fn chosen(s: &Stored) -> i64 {
    let kept = s.discount ^ 1;
    if s.id < s.price && s.count > 4 { s.count + 1 } else { kept } // CHOSEN
}

#[inline(never)]
fn compared(s: &Stored) -> i64 {
    i64::from(s.id < s.price && s.count > 4) // COMPARED
}

#[inline(never)]
fn wrapped(s: &Stored) -> i64 {
    s.id.wrapping_add(s.count) // WRAPPED
}

/// A reply with a status line, which the client reads the number of.
#[inline(never)]
fn status_line(status: u16) -> String {
    format!("HTTP/1.1 {}\r\n\r\n", status) // STATUSTEXT
}

/// The digits of each number from 100 to 999, as the `http` crate has them in `status.rs`.
const CODE_DIGITS: &str = {
    const BYTES: [u8; 2700] = {
        let (mut bytes, mut i) = ([0; 2700], 0);
        while i < 900 {
            let n = i + 100;
            (bytes[3 * i], bytes[3 * i + 1], bytes[3 * i + 2]) = (b'0' + (n / 100) as u8, b'0' + (n / 10 % 10) as u8, b'0' + (n % 10) as u8);
            i += 1;
        }
        bytes
    };
    match std::str::from_utf8(&BYTES) { Ok(digits) => digits, Err(_) => panic!() }
};

struct StatusCode(NonZeroU16);

impl StatusCode {
    /// The `http` crate's `StatusCode::as_str`.
    #[inline]
    fn as_str(&self) -> &str {
        let offset = (self.0.get() - 100) as usize;
        let offset = offset * 3;
        #[cfg(debug_assertions)]
        { &CODE_DIGITS[offset..offset + 3] }
        #[cfg(not(debug_assertions))]
        unsafe { CODE_DIGITS.get_unchecked(offset..offset + 3) }
    }
}

/// As `status_line`, by the way `hyper` puts a status line together.
#[inline(never)]
fn code_line(status: u16) -> String {
    let code = StatusCode(NonZeroU16::new(status).unwrap());
    let mut line = Vec::with_capacity(64);
    line.extend_from_slice(b"HTTP/1.1 ");
    line.extend_from_slice(code.as_str().as_bytes()); // CODETEXT
    line.extend_from_slice(b"\r\n\r\n");
    String::from_utf8(line).unwrap()
}

/// A reply as a server hands it about, with its status among the rest.
struct Reply { headers: [u64; 8], length: u64, version: u16, status: StatusCode, flags: u32, body: [u64; 4] }

#[inline(never)]
fn reply(status: u16) -> Reply {
    Reply { headers: black_box([7; 8]), length: 5, version: 11, status: StatusCode(NonZeroU16::new(status).unwrap()), flags: 3, body: black_box([9; 4]) }
}
#[inline(never)]
fn routed(r: Reply) -> Reply { black_box(r) } // ROUTED
/// As `hyper` asks it for the `date` header: from here on no instruction has the status alone in a register.
#[inline(never)]
fn dated(r: Reply) -> Reply {
    black_box(std::time::SystemTime::now());
    black_box(r) // DATED
}
#[inline(never)]
fn queued(r: Reply) -> Box<Reply> { Box::new(black_box(r)) } // QUEUED

#[inline(never)]
fn moved(status: u16, layers: usize) -> u16 {
    let mut r = queued(dated(routed(reply(status))));
    for _ in 0..black_box(layers) { r = queued(dated(*queued(dated(routed(*r))))); }
    let r = black_box(r);
    assert_eq!(r.headers[7] + r.length + u64::from(r.version) + u64::from(r.flags) + r.body[3], 35, "the rest of the reply");
    r.status.0.get()
}

#[inline(never)]
fn serve_computed(l: TcpListener, mode: &str) {
    let (mut s, _) = l.accept().unwrap();
    let mut n = black_box(stored());
    if mode == "inexact" { (n.amount, n.rate) = (black_box(2.3), black_box(3.1)); }
    let mut req = [0u8; 8];
    let _ = s.read(&mut req).unwrap();
    let reply = match mode {
        "status" => status_line(next_status(&n)),
        "codestatus" => code_line(next_status(&n)),
        "movedstatus" => code_line(moved(next_status(&n), 0)),
        "onelayer" => code_line(moved(next_status(&n), 1)),
        "twolayers" => code_line(moved(next_status(&n), 2)),
        "conststatus" => status_line(const_status()),
        "lookup" => status_line(status_of_route(&n)),
        "pick" => status_line(pick(n.flag, n.picked, n.other)),
        "id" => format!("{{\"id\":\"{}\"}}", next_id(&n)), // IDTEXT
        "negative" => format!("{{\"id\":\"{}\"}}", negative_id(&n)), // NEGATIVETEXT
        "total" => format!("{{\"total\":{}}}", total(&n)), // TOTALTEXT
        "price" | "inexact" => format!("{{\"price\":{:.2}}}", price(&n)), // PRICETEXT
        "folded" => format!("n={}", digit(&n) as char), // FOLDEDTEXT
        "chosen" => format!("n={}", chosen(&n)), // CHOSENTEXT
        "compared" => format!("n={}", compared(&n)), // COMPAREDTEXT
        "wrapped" => format!("n={}", wrapped(&n)), // WRAPPEDTEXT
        "large" => String::from_utf8([&b"#"[..], &large(&n).to_le_bytes()].concat()).unwrap(), // LARGETEXT
        _ => tagged(black_box(TAG), black_box(2)),
    };
    s.write_all(reply.as_bytes()).unwrap(); // COMPUTEDSEND
}

#[inline(never)]
fn serve_option(l: TcpListener) {
    let (mut s, _) = l.accept().unwrap();
    let mut req = [0u8; 8];
    let _ = s.read(&mut req).unwrap();
    let mut reply = String::from("h: ");
    reply.push_str(black_box("tru3")); // HEADER
    s.write_all(reply.as_bytes()).unwrap(); // HEADERSEND
}

#[inline(never)]
fn fixed_number() -> u64 { 201 } // FIXED
#[inline(never)]
fn fixed() {
    let mut v = [0u64; 2];
    v[black_box(0)] = fixed_number();
    assert_eq!(black_box(&v)[0], 200);
}

#[inline(never)]
fn drifted(n: &i64) -> i64 {
    let mut n = *n;
    n += 3; // DRIFTED
    n -= 1; // DRIFTEDON
    n
}

#[inline(never)]
fn counted(n: &i64) -> i64 {
    *n + 1 // COUNTED
}

#[inline(never)]
fn masked(n: &i64) -> i64 {
    *n & 0xfff // MASKED
}

#[inline(never)]
fn summed(of: &[i64; 10]) -> i64 {
    let mut n = of[0]; // SUMMED1
    n += of[1]; // SUMMED2
    n += of[2]; // SUMMED3
    n += of[3]; // SUMMED4
    n += of[4]; // SUMMED5
    n += of[5]; // SUMMED6
    n += of[6]; // SUMMED7
    n += of[7]; // SUMMED8
    n += of[8]; // SUMMED9
    n += of[9]; // SUMMED10
    n
}

#[inline(never)]
fn far(n: &i64, rounds: u64) -> i64 {
    let n = *n + 6; // FAR
    for i in 0..rounds { black_box(i); }
    n
}

#[inline(never)]
fn halves(of: &mut [u32; 2], upper: u32) {
    of[0] = 201; // LOWER
    of[1] = upper; // UPPER
}

static STEP: i64 = 5;
static CODES: [i64; 4] = [7, 70, 201, 700];
static TALLIES: [AtomicI64; 4] = [const { AtomicI64::new(0) }; 4];
#[repr(align(8))]
struct Parts([AtomicU32; 4]);
static PARTS: Parts = Parts([AtomicU32::new(0), AtomicU32::new(201), AtomicU32::new(0), AtomicU32::new(0)]);

#[inline(never)]
fn beside(n: &i64) -> i64 {
    let by = STEP * 3; // BESIDE
    *n + by // ADDED
}

#[inline(never)]
fn scaled() -> i64 {
    STEP * 3 // SCALED
}

#[inline(never)]
fn tally(at: usize, n: i64) {
    TALLIES[at].store(n, Relaxed); // TALLIED
}

#[inline(never)]
fn adding(n: i64) {
    TALLIES[1].fetch_add(n, Relaxed); // ADDING
}

#[inline(never)]
fn indexed(i: &i64, rounds: u64) -> i64 {
    let at = *i + 1; // INDEXED
    for i in 0..rounds { black_box(i); }
    CODES[at as usize] + 1 // ENTRYADDED
}

#[inline(never)]
fn split() -> i64 {
    unsafe { (&PARTS.0[1] as *const AtomicU32 as *const i64).read_unaligned() + 1 }
}

struct Pair { a: u32, b: u32 }

#[inline(never)]
fn paired(n: &i64, of: &[i64; 10]) -> Pair {
    let b = *n as u32 + of[1] as u32; // PAIRED
    Pair { a: 7, b }
}

extern "C" { fn cbrt(x: f64) -> f64; }

/// A mode with no server: the number it computed, and what it should have been.
#[inline(never)]
fn alone(mode: &str, rounds: u64) -> Option<(i64, i64)> {
    let pause = || println!("."); // a system call
    // Each has a `black_box` of its own: with one around the match, an optimised build may take the number by a select, and then a comparison made it.
    let mut n = match mode { "drifted" | "quietly" => black_box(12), "far" | "indexed" | "farindex" => black_box(1), "masked" => black_box(201), "paired" => black_box(5), _ => black_box(0) }; // MASKEDWRONG
    let of = black_box([1, 20, 300, 4000, 50000, 6, 70, 800, 9000, 10000]);
    let limit = black_box(&CODES[2]);
    if mode == "fresh" {
        let n = black_box(12);
        black_box(unsafe { cbrt(black_box(2.0)) });
        return Some((counted(&n), 12));
    }
    if mode == "straight" { return Some((drifted(&black_box(12)), 12)); }
    pause();
    match mode {
        "drifted" => Some((drifted(&n), 12)),
        "counted" => { for _ in 0..rounds { n = black_box(counted(&n)); pause(); } Some((n, 4)) }
        "masked" => { for _ in 0..rounds { n = black_box(masked(&n)); pause(); } Some((n, 200)) }
        "summed" => Some((summed(&of), 0)),
        "far" => Some((far(&n, rounds), 1)),
        "quietly" => {
            n = black_box(counted(&n));
            pause();
            Some((masked(&n), 12))
        }
        "beside" => Some((beside(&n), 0)),
        "scaled" => Some((scaled(), 0)),
        "tallied" | "adding" => {
            if mode == "adding" { adding(200); } else { tally(black_box(1), 200); }
            pause();
            Some((TALLIES[black_box(1)].load(Relaxed) + 1, 1)) // TALLIEDADDED
        }
        "pointed" => Some((counted(limit), 200)),
        "indexed" | "farindex" => Some((indexed(&n, rounds), 200)),
        "paired" => {
            let p = black_box(paired(&n, &of));
            pause();
            black_box(p.a);
            Some((p.b as i64, 0))
        }
        "sent" => {
            let (mut from, mut to) = std::io::pipe().unwrap();
            let out = black_box(201i64);
            to.write_all(&out.to_le_bytes()).unwrap(); // SENT
            let mut got = 0i64;
            from.read_exact(unsafe { &mut *(&mut got as *mut i64 as *mut [u8; 8]) }).unwrap();
            Some((counted(&got), 0))
        }
        "split" => {
            PARTS.0[2].store(1, Relaxed); // SPLIT
            pause();
            Some((split(), 0))
        }
        "halves" | "halfread" => {
            #[repr(align(8))]
            struct Halves([u32; 2]);
            let mut two = Halves([0; 2]);
            halves(black_box(&mut two.0), if mode == "halfread" { 1 } else { rounds as u32 });
            if mode == "halfread" {
                let (mut from, mut to) = std::io::pipe().unwrap();
                to.write_all(&[0; 4]).unwrap();
                let upper = black_box(&mut two.0[1]) as *mut u32 as *mut [u8; 4];
                from.read_exact(unsafe { &mut *upper }).unwrap();
            }
            pause();
            Some((counted(unsafe { &*black_box(&two as *const Halves as *const i64) }), 200))
        }
        _ => None,
    }
}

fn serve(role: &str, extra: &[String]) {
    let l = listen();
    match role {
        "copystr" => serve_copystr(l, false),
        "killed" => serve_copystr(l, true),
        "echo" => serve_echo(l),
        "back" => serve_back(l),
        "front" => serve_front(l, extra[0].parse().unwrap()),
        "second" => serve_second(l),
        "pieces" => serve_pieces(l),
        "halved" => serve_halved(l),
        "network" | "networkapart" => serve_network(l, role == "networkapart"),
        "bounce" => serve_bounce(l),
        "option" => serve_option(l),
        "status" | "codestatus" | "movedstatus" | "onelayer" | "twolayers" | "conststatus" | "id" | "negative" | "total" | "pick" | "lookup" | "price" | "folded" | "copied" | "chosen" | "compared" | "wrapped" | "inexact" | "large" => serve_computed(l, role),
        other => panic!("no such server role: {other}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("serve") { return serve(&args[2], &args[3..]); }
    let mode = args.get(1).map(String::as_str).unwrap_or("copystr");
    #[cfg(changed)]
    eprintln!("changed");
    match mode {
        "fixed" => return fixed(),
        _ => {}
    }
    let alone = ["drifted", "counted", "masked", "summed", "far", "halves", "halfread", "quietly", "straight", "beside", "scaled", "tallied", "adding", "pointed", "indexed",
                 "farindex", "split", "paired", "sent", "fresh"];
    if alone.contains(&mode) {
        let (n, want) = self::alone(mode, args.get(2).map_or(0, |r| r.parse().unwrap())).unwrap();
        assert_eq!(n, want, "the number");
        return;
    }
    // The back server of a sibling pair is started first: the front server is told its port.
    let back = if mode == "sibling" { Some(start("back", &[])) } else { None };
    let (mut server, port) = match (&back, mode) {
        (Some((_, back_port)), _) => start("front", &[back_port.to_string()]),
        (None, m) => start(m, &[]),
    };
    let mut c = connect(port);
    match mode {
        "echo" => {
            let req = format!("NAME {}\n", std::hint::black_box("carol")); // SENTNAME
            c.write_all(req.as_bytes()).unwrap(); // NAMESEND
            let mut reply = [0u8; 11];
            c.read_exact(&mut reply).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            let got = std::str::from_utf8(&reply).unwrap();
            assert_eq!(got, "hello alice", "the server's reply");
        }
        "second" => {
            c.write_all(b"one\n").unwrap();
            let mut first = [0u8; 3];
            c.read_exact(&mut first).unwrap();
            c.write_all(b"two\n").unwrap();
            let mut second = [0u8; 3];
            c.read_exact(&mut second).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            // Two `assert_eq!`s of the same shape in one arm are one block in an optimised build, whose call to `assert_failed` then has no line
            // and cannot be paired with its message; the first reply is checked with a different macro so that the second assert has its own.
            assert!(&first == b"red", "the first reply");
            assert_eq!(std::str::from_utf8(&second).unwrap(), "red", "the second reply");
        }
        "bounce" => {
            let rounds: usize = args.get(2).map_or(3, |r| r.parse().unwrap());
            let mut msg = format!("NAME {}\n", std::hint::black_box("carol")).into_bytes(); // BOUNCENAME
            for _ in 0..rounds {
                c.write_all(&msg).unwrap(); // BOUNCESEND
                let mut buf = [0u8; 11];
                c.read_exact(&mut buf).unwrap(); // RECV
                msg = buf.to_vec(); // BOUNCECOPY
            }
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            assert_eq!(std::str::from_utf8(&msg).unwrap(), "NAME alice\n", "the bounced name");
        }
        "pieces" => {
            c.write_all(b"GET\n").unwrap();
            let mut body = vec![0u8; 4 << 20];
            c.read_exact(&mut body).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            let got = body[3 << 20];
            assert_eq!(got, b'a', "the byte at 3 MiB");
        }
        "halved" => {
            c.write_all(b"GET\n").unwrap();
            // One read takes both halves.
            assert!(server.wait().unwrap().success(), "the server");
            let mut reply = [0u8; 8];
            c.read_exact(&mut reply).unwrap(); // RECV
            assert_eq!(u64::from_le_bytes(reply), 10, "the number");
        }
        "killed" => {
            c.write_all(b"GET\n").unwrap();
            let mut reply = [0u8; 8];
            c.read_exact(&mut reply).unwrap(); // RECV
            server.kill().unwrap();
            let _ = server.wait();
            let got = std::str::from_utf8(&reply).unwrap();
            assert_eq!(got, "user=eve", "the server's reply");
        }
        "status" | "codestatus" | "movedstatus" | "onelayer" | "twolayers" | "conststatus" | "pick" | "lookup" => {
            c.write_all(b"GET\n").unwrap();
            let mut reply = String::new();
            c.read_to_string(&mut reply).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            let status: u16 = reply.lines().next().unwrap().strip_prefix("HTTP/1.1 ").unwrap().parse().unwrap(); // PARSE
            assert_eq!(status, 200, "the server's status");
        }
        "id" | "negative" | "total" | "price" | "folded" | "copied" | "chosen" | "compared" | "wrapped" | "inexact" => {
            c.write_all(b"GET\n").unwrap();
            let mut reply = String::new();
            c.read_to_string(&mut reply).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            let want = match mode {
                "id" | "negative" => "{\"id\":\"1\"}",
                "total" => "{\"total\":130}",
                "price" | "inexact" => "{\"price\":7.25}",
                "folded" => "n=6",
                "chosen" => "n=4",
                "compared" => "n=0",
                "wrapped" => "n=13",
                _ => "tag=v2",
            };
            assert_eq!(reply.as_str(), want, "the server's body");
        }
        "option" => {
            c.write_all(b"GET\n").unwrap();
            let mut reply = String::new();
            c.read_to_string(&mut reply).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            let header: Option<&str> = reply.strip_prefix("h: ");
            assert_eq!(header, Some("true"), "the header");
        }
        "large" => {
            c.write_all(b"GET\n").unwrap();
            #[repr(align(8))]
            struct Four([u8; 4]);
            let (mut tag, mut four) = ([0u8; 1], Four([0; 4]));
            c.read_exact(&mut tag).unwrap();
            c.read_exact(&mut four.0).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            assert_eq!(u32::from_le_bytes(four.0), 257, "the server's number");
        }
        "network" | "networkapart" => {
            c.write_all(b"GET\n").unwrap();
            #[repr(align(8))]
            struct Four([u8; 4]);
            let mut four = Four([0; 4]);
            c.read_exact(&mut four.0).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            assert_eq!(u32::from_be_bytes(four.0), 70300, "the length");
        }
        // copystr and sibling: the client reads the whole reply, which is the server's close.
        _ => {
            c.write_all(b"GET\n").unwrap();
            let mut reply = String::new();
            c.read_to_string(&mut reply).unwrap(); // RECV
            drop(c);
            assert!(server.wait().unwrap().success(), "the server");
            if let Some((mut back, _)) = back { assert!(back.wait().unwrap().success(), "the back server"); }
            assert_eq!(reply.as_str(), "user=eve", "the server's reply");
        }
    }
}
