// M66 fixture: a Rust program that asserts on a byte another program sent it over a TCP connection, for `explain` to chase. The other
// program is `tcp_peer_dyn` (its path is argv[1]), started with the go protocol of `outside_dyn`'s `exchange`: a `goexchange` peer that connects
// at the first go, sends "ping\n" at the second and reads one line. The program reads the bytes with `read(2)` on the socket (a `File` made from
// it), not `recv`, so the read that took them is the family `explain` lists a run's children for when the bytes came from a file or a pipe.
//
//   outchase <peer>   accept the peer, read "ping\n" into a buffer, reply, reap the peer, then assert that the buffer's first byte is `q`
use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::fd::OwnedFd;
use std::process::{Command, Stdio};

fn main() {
    let peer = std::env::args().nth(1).expect("outchase <peer>");
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port().to_string();
    let mut child = Command::new(&peer).args(["goexchange", &port, "ping"]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
    let mut go = child.stdin.take().unwrap();
    go.write_all(b"g").unwrap();
    let (s, _) = l.accept().unwrap();
    go.write_all(b"g").unwrap();
    let mut conn = File::from(OwnedFd::from(s));
    let mut buf = [0u8; 5];
    conn.read_exact(&mut buf).unwrap(); // RECV
    conn.write_all(b"ack ping\n").unwrap();
    drop(go);
    assert!(child.wait().unwrap().success(), "the peer");
    let got = buf[0];
    assert_eq!(got, b'q', "the peer's first byte");
}
