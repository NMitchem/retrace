// std sockets and a thread: the server thread accepts and echoes three lines, main reads them with a timeout.
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::time::Duration;

fn main() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (sock, _) = listener.accept().unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut w = sock.try_clone().unwrap();
        let mut r = BufReader::new(sock);
        for _ in 0..3 {
            let mut l = String::new();
            r.read_line(&mut l).unwrap();
            w.write_all(l.as_bytes()).unwrap();
        }
    });
    let sock = TcpStream::connect(addr).unwrap();
    sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut w = sock.try_clone().unwrap();
    for l in ["alpha", "beta", "gamma"] {
        writeln!(w, "{l}").unwrap();
    }
    let r = BufReader::new(sock);
    for l in r.lines().take(3) {
        println!("echo: {}", l.unwrap());
    }
    server.join().unwrap();
}
