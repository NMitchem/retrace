// A command-line tool with one behaviour per mode (argv[1]), the binary a test starts as a child process:
// `Command::new(env!("CARGO_BIN_EXE_clitool"))`. `tests/cli.rs` runs each mode and asserts its native outcome.
use std::io::{Read, Write};
use std::process::Command;

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    match mode.as_str() {
        "ok" => println!("ok"),
        "exit2" => { eprintln!("bad input"); std::process::exit(2); }
        "panic" => {
            panic!("clitool broke");
        }
        "segv" => {
            // SAFETY: a deliberate write through a null pointer, the fault this mode exists to cause.
            unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u8>(), 1); }
        }
        "abort" => std::process::abort(),
        "echo" => {
            let mut s = Vec::new();
            std::io::stdin().read_to_end(&mut s).expect("read stdin");
            std::io::stdout().write_all(&s).expect("write stdout");
        }
        "nest" => {
            let me = std::env::current_exe().expect("current_exe");
            let o = Command::new(me).arg("ok").output().expect("run clitool ok");
            print!("nested: {}", String::from_utf8_lossy(&o.stdout));
        }
        // The grandchild that walls: a child whose own child (`clitool bind`) cannot be recorded.
        "nestbind" => {
            let me = std::env::current_exe().expect("current_exe");
            let o = Command::new(me).arg("bind").output().expect("run clitool bind");
            print!("nested: {}", String::from_utf8_lossy(&o.stdout));
        }
        "bind" => {
            let l = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            println!("bound {}", l.local_addr().map(|a| a.ip().to_string()).unwrap_or_default());
        }
        "argv0" => println!("{}", std::env::args().next().unwrap_or_default()),
        "env" => println!("{}", std::env::var("CLITOOL_X").unwrap_or_default()),
        other => { eprintln!("unknown mode {other:?}"); std::process::exit(64); }
    }
}
