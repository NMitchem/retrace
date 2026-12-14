// A tokio server of a program outside it: the multi-thread runtime's listener serves three children of `tcp_peer_dyn goconnect` (the path in
// argv[1]), one line each, echoing it back. The peer connects 250 ms after the go byte the program writes to its stdin, so what the program prints
// follows from the handshakes (the go, the line read, the reply) and never from how the two programs interleave.
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::timeout;

const LINES: [&str; 3] = ["alpha", "beta", "gamma"];
const LIMIT: Duration = Duration::from_secs(30);

#[tokio::main]
async fn main() {
    let peer = std::env::args().nth(1).expect("the peer program's path");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let (tx, mut rx) = mpsc::channel::<String>(1);
    let server = tokio::spawn(async move {
        for _ in LINES {
            let (sock, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
            let (r, mut w) = sock.into_split();
            let mut lines = BufReader::new(r).lines();
            let l = timeout(LIMIT, lines.next_line()).await.unwrap().unwrap().unwrap();
            w.write_all(format!("echo: {l}\n").as_bytes()).await.unwrap();
            tx.send(l).await.unwrap();
        }
    });
    for line in LINES {
        let mut child = Command::new(&peer)
            .args(["goconnect", &port, line])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // The go: one byte, then the peer's stdin closes.
        child.stdin.take().unwrap().write_all(b"g").unwrap();
        let served = timeout(LIMIT, rx.recv()).await.unwrap().unwrap();
        let out = child.wait_with_output().unwrap();
        println!("served {served}: peer exited {}, said {:?}", out.status.code().unwrap(), String::from_utf8_lossy(&out.stdout).trim_end());
    }
    server.await.unwrap();
}
