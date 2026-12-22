//! An order server: `POST /orders` with a comma-separated list of items.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};

struct Reply {
    status: u16,
    items: usize,
}

fn handle(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let (mut line, mut length) = (String::new(), 0);
    while reader.read_line(&mut line)? > 2 {
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.trim().parse().unwrap_or(0);
        }
        line.clear();
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;

    let mut reply = Reply { status: 200, items: 0 };
    for _item in String::from_utf8_lossy(&body).split(',') {
        reply.status += 1; // one more item
    }

    let text = format!("ordered {}", reply.items);
    let head = format!("HTTP/1.1 {} OK\r\nContent-Length: {}", reply.status, text.len());
    stream.write_all(format!("{head}\r\nConnection: close\r\n\r\n{text}").as_bytes())
}

fn main() -> std::io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    println!("{}", listener.local_addr()?);
    for stream in listener.incoming() {
        handle(stream?)?;
    }
    Ok(())
}
