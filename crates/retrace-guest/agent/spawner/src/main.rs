// A program that starts child processes with std::process::Command. The mode is argv[1]. Each child appends a line
// to the file named by $SPAWN_MARK as it starts, so a test can count the children that really ran.
use std::io::{Read, Write};
use std::process::{Command, Stdio};

/// `sh -c '<append a marker line>; <script>'`, found by `$PATH` when `via_path` is set.
fn sh(script: &str, via_path: bool) -> Command {
    let mut c = Command::new(if via_path { "sh" } else { "/bin/sh" });
    c.arg("-c").arg(format!("echo run >> \"$SPAWN_MARK\"; {script}"));
    c
}

fn mark_size() -> u64 {
    std::env::var("SPAWN_MARK").ok().and_then(|m| std::fs::metadata(m).ok()).map_or(0, |m| m.len())
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    match mode.as_str() {
        // M63 F1: a bare program name with a cleared environment that holds PATH makes std take fork+exec (a
        // posix_spawnp would search the parent's PATH, not the child's).
        "envpath" => {
            match Command::new("echo").env_clear().env("PATH", "/bin:/usr/bin").arg("hi").output() {
                Ok(o) => println!("ok stdout={:?}", String::from_utf8_lossy(&o.stdout)),
                Err(e) => println!("error: {e}"),
            }
        }
        "output" => {
            let o = sh("echo hi", false).output().expect("output");
            println!("stdout={:?} status={}", String::from_utf8_lossy(&o.stdout), o.status);
        }
        "status" => {
            println!("parent: running");
            let s = sh("echo child says hi", false).status().expect("status");
            println!("status={s}");
        }
        "spawn_wait" => {
            let mut c = sh("exit 0", false).spawn().expect("spawn");
            println!("status={}", c.wait().expect("wait"));
        }
        "try_wait" => {
            let mut c = sh("exit 0", false).spawn().expect("spawn");
            let s = loop {
                if let Some(s) = c.try_wait().expect("try_wait") { break s; }
                std::thread::sleep(std::time::Duration::from_millis(1));
            };
            println!("status={s}");
        }
        "exit3" => println!("status={}", sh("exit 3", false).status().expect("status")),
        "kill" => {
            let before = mark_size();
            let mut c = sh("sleep 30", false).spawn().expect("spawn");
            // Let the child start (its marker line is the sign), so the marker count does not depend on a race.
            // A spin on `stat`, not a sleep: under retrace a sleep moves the synthetic clock and waits for nothing.
            for _ in 0..40_000_000 { if mark_size() >= before + 4 { break; } }
            c.kill().expect("kill");
            println!("status={}", c.wait().expect("wait"));
        }
        "stdin" => {
            let mut c = sh("cat", false).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("spawn");
            c.stdin.take().unwrap().write_all(b"ping\n").expect("write");
            let mut s = String::new();
            c.stdout.take().unwrap().read_to_string(&mut s).expect("read");
            println!("got={s:?} status={}", c.wait().expect("wait"));
        }
        "big" => {
            let o = sh("head -c 300000 /dev/zero", false).output().expect("output");
            println!("len={} status={}", o.stdout.len(), o.status);
        }
        "path" => {
            let o = sh("echo found", true).output().expect("output");
            println!("stdout={:?} status={}", String::from_utf8_lossy(&o.stdout), o.status);
        }
        "missing" => match Command::new("/nonexistent").output() {
            Ok(_) => println!("unexpectedly ran"),
            Err(e) => println!("error kind={:?}", e.kind()),
        },
        "pgroup" => {
            use std::os::unix::process::CommandExt;
            println!("status={}", sh("exit 0", false).process_group(0).status().expect("status"));
        }
        "thread" => {
            let t = std::thread::spawn(|| sh("echo from thread", false).output().expect("output"));
            let o = t.join().expect("join");
            println!("stdout={:?} status={}", String::from_utf8_lossy(&o.stdout), o.status);
        }
        other => { eprintln!("unknown mode {other}"); std::process::exit(2); }
    }
}
