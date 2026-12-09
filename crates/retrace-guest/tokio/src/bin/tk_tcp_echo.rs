// A tokio server and client in one program, over loopback: the server task echoes three lines.
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

#[tokio::main]
async fn main() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (sock, _) = timeout(Duration::from_secs(10), listener.accept()).await.unwrap().unwrap();
        let (r, mut w) = sock.into_split();
        let mut lines = BufReader::new(r).lines();
        for _ in 0..3 {
            let l = timeout(Duration::from_secs(10), lines.next_line()).await.unwrap().unwrap().unwrap();
            w.write_all(format!("{l}\n").as_bytes()).await.unwrap();
        }
    });
    let sock = timeout(Duration::from_secs(10), TcpStream::connect(addr)).await.unwrap().unwrap();
    let (r, mut w) = sock.into_split();
    for l in ["alpha", "beta", "gamma"] {
        w.write_all(format!("{l}\n").as_bytes()).await.unwrap();
    }
    let mut lines = BufReader::new(r).lines();
    for _ in 0..3 {
        let l = timeout(Duration::from_secs(10), lines.next_line()).await.unwrap().unwrap().unwrap();
        println!("echo: {l}");
    }
    server.await.unwrap();
}
