// A tokio client of a program outside it: `tcp_peer_dyn goserve` (the path in argv[1]) listens and prints its port; the program connects,
// writes the go byte to the peer's stdin once it has, reads the peer's line and answers it, and then reads the end of the stream when the peer
// exits. Every read waits at most 30 s. The peer sends its line 250 ms after the go, never from its own start.
use std::io::{BufRead, Write};
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(30);

#[tokio::main]
async fn main() {
    let peer = std::env::args().nth(1).expect("the peer program's path");
    let mut child = Command::new(&peer).arg("goserve").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut port = String::new();
    std::io::BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut port).unwrap();
    let port: u16 = port.trim().parse().unwrap();
    let sock = timeout(LIMIT, TcpStream::connect(("127.0.0.1", port))).await.unwrap().unwrap();
    child.stdin.take().unwrap().write_all(b"g").unwrap();
    let (r, mut w) = sock.into_split();
    let mut lines = BufReader::new(r).lines();
    let hello = timeout(LIMIT, lines.next_line()).await.unwrap().unwrap().unwrap();
    println!("client read: {hello}");
    w.write_all(b"thanks\n").await.unwrap();
    // The peer reads that line and exits, so its end of the connection closes: the next read is the end of the stream.
    let end = timeout(LIMIT, lines.next_line()).await.unwrap().unwrap();
    println!("then: {end:?}");
    println!("peer exited {}", child.wait().unwrap().code().unwrap());
}
