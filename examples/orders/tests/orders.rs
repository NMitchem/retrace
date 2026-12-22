use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

/// The server, stopped when the test ends, whether it passes or fails.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn an_order_is_accepted() {
    let mut command = Command::new(env!("CARGO_BIN_EXE_orders"));
    let mut server = Server(command.stdout(Stdio::piped()).spawn().unwrap());
    let mut address = String::new();
    BufReader::new(server.0.stdout.take().unwrap()).read_line(&mut address).unwrap();

    let mut stream = TcpStream::connect(address.trim()).unwrap();
    stream.write_all(b"POST /orders HTTP/1.1\r\nContent-Length: 6\r\n\r\nwidget").unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status: u16 = response.split(' ').nth(1).unwrap().parse().unwrap();
    assert_eq!(status, 200);
}
