// A command-line tool with one behaviour per mode (argv[1]), the binary a test starts as a child process:
// `Command::new(env!("CARGO_BIN_EXE_clitool"))`. `tests/cli.rs` runs each mode and asserts its native outcome.
use std::io::{BufRead, Read, Write};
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
        // Prints a value the test that starts it gets wrong: `0` where the test asserts `1`, and exits 0.
        "wrongout" => println!("0"),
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
        // M65: a TCP bind records now, so the call that walls is a datagram bind, which stays a wall.
        "bind" => {
            let l = std::net::UdpSocket::bind("127.0.0.1:0").expect("bind");
            println!("bound {}", l.local_addr().map(|a| a.ip().to_string()).unwrap_or_default());
        }
        // A child that stays alive in real time: CLITOOL_SPINS (default 1000) `stat` calls. Under recording a
        // `thread::sleep` is a jump of the synthetic clock and takes no time, and a forwarded call takes real time,
        // so this is what the runner's budget and interrupt rows wait on. Natively it ends at once. It ends sooner once
        // the file CLITOOL_UNTIL names is there, for a row that has to say how long the child lives.
        "sleep" => {
            let n: u64 = std::env::var("CLITOOL_SPINS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000);
            let until = std::env::var_os("CLITOOL_UNTIL");
            for _ in 0..n {
                let _ = std::fs::metadata("/");
                if until.as_ref().is_some_and(|p| std::path::Path::new(p).exists()) { break; }
            }
            println!("slept");
        }
        // Starts `clitool sleep` and exits without waiting: a child that outlives its parent.
        "orphan" => {
            let me = std::env::current_exe().expect("current_exe");
            #[allow(clippy::zombie_processes)]
            let _c = Command::new(me).arg("sleep").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null()).spawn().expect("spawn clitool sleep");
            println!("orphaned");
        }
        // Starts `clitool sleep`, kills it at once and waits for it: a child its parent ends. Prints nothing of the
        // child's status, which natively depends on how far it got.
        "killed" => {
            let me = std::env::current_exe().expect("current_exe");
            let mut c = Command::new(me).arg("sleep").env("CLITOOL_SPINS", "3000000").stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null()).spawn().expect("spawn clitool sleep");
            c.kill().expect("kill the child");
            let _ = c.wait();
            println!("killed");
        }
        // M66: a child that says it has started, then stays alive in real time as `sleep` does.
        "spin" => {
            let n: u64 = std::env::var("CLITOOL_SPINS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000);
            println!("spinning");
            for _ in 0..n { let _ = std::fs::metadata("/"); }
            println!("spun");
        }
        // M66: starts `clitool spin`, waits for its first line, then kills it and waits for it: a child its parent
        // ends after the child has recorded something, so its recording is whole up to the signal.
        "killedlate" => {
            let me = std::env::current_exe().expect("current_exe");
            let mut c = Command::new(me).arg("spin").env("CLITOOL_SPINS", "3000000").stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped()).spawn().expect("spawn clitool spin");
            let mut first = String::new();
            std::io::BufReader::new(c.stdout.take().expect("the child's stdout")).read_line(&mut first).expect("read the child's line");
            c.kill().expect("kill the child");
            let _ = c.wait();
            print!("killedlate: {first}");
        }
        // A server that is left running and had started a program of its own: starts `clitool spin`, waits for its first
        // line, says it serves, then runs on. Neither is stopped or waited for.
        "serve" => {
            let me = std::env::current_exe().expect("current_exe");
            let mut c = Command::new(me).arg("spin").stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped()).spawn().expect("spawn clitool spin");
            let mut first = String::new();
            std::io::BufReader::new(c.stdout.take().expect("the child's stdout")).read_line(&mut first).expect("read the child's line");
            println!("serving");
            let n: u64 = std::env::var("CLITOOL_SPINS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000);
            for _ in 0..n { let _ = std::fs::metadata("/"); }
        }
        // `chroot` is a call retrace does not record: a recording of this mode stops there, and replay does not meet it.
        "chroot" => {
            extern "C" { fn chroot(path: *const u8) -> i32; }
            // SAFETY: a NUL-terminated path; natively the call fails for any user but root and changes nothing.
            println!("chroot: {}", unsafe { chroot(c"/".as_ptr().cast()) });
        }
        // Starts `clitool chroot`, reads it to the end and exits without collecting it.
        "leavewalled" => {
            let me = std::env::current_exe().expect("current_exe");
            let mut c = Command::new(me).arg("chroot").stdout(std::process::Stdio::piped()).spawn().expect("spawn clitool chroot");
            let mut s = Vec::new();
            c.stdout.take().expect("the child's stdout").read_to_end(&mut s).expect("read the child");
            for _ in 0..20000 { let _ = std::fs::metadata("/"); }
            println!("left");
        }
        // Starts `clitool spin`, has `/bin/kill` end it, and exits without collecting it.
        "leavekilled" => {
            let me = std::env::current_exe().expect("current_exe");
            let mut c = Command::new(me).arg("spin").env("CLITOOL_SPINS", "3000000").stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped()).spawn().expect("spawn clitool spin");
            let mut first = String::new();
            std::io::BufReader::new(c.stdout.take().expect("the child's stdout")).read_line(&mut first).expect("read the child's line");
            let kill = Command::new("/bin/kill").args(["-9", &c.id().to_string()]).status().expect("run /bin/kill");
            assert!(kill.success());
            for _ in 0..20000 { let _ = std::fs::metadata("/"); }
            println!("left");
        }
        "argv0" => println!("{}", std::env::args().next().unwrap_or_default()),
        "env" => println!("{}", std::env::var("CLITOOL_X").unwrap_or_default()),
        other => { eprintln!("unknown mode {other:?}"); std::process::exit(64); }
    }
}
