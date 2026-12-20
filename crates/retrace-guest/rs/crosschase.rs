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
//   crosschase serve <role> [<port>]   a server: roles are the modes above, and `back` and `front <back's port>` for sibling. It listens on
//                        127.0.0.1:0, prints the port and a newline, and serves one connection.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

/// A server of this binary, started as `serve <role> <extra>...`, and the port it printed.
fn start(role: &str, extra: &[String]) -> (Child, u16) {
    let exe = std::env::current_exe().unwrap();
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
        "bounce" => serve_bounce(l),
        other => panic!("no such server role: {other}"),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("serve") { return serve(&args[2], &args[3..]); }
    let mode = args.get(1).map(String::as_str).unwrap_or("copystr");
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
        "killed" => {
            c.write_all(b"GET\n").unwrap();
            let mut reply = [0u8; 8];
            c.read_exact(&mut reply).unwrap(); // RECV
            server.kill().unwrap();
            let _ = server.wait();
            let got = std::str::from_utf8(&reply).unwrap();
            assert_eq!(got, "user=eve", "the server's reply");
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
