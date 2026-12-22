//! M58 final review: an external tool (`dsymutil`, `atos`, `c++filt`) run with a deadline. The spec's rule for these
//! tools is that they degrade and never fail a command, and a tool that hangs would fail it by never returning, so
//! each run is bounded: on the deadline the child is killed and the caller degrades with `<tool> timed out after N s`.
//!
//! clippy denies `Instant::now` and `SystemTime::now` in this workspace (determinism), so the deadline is a count of
//! short sleeps between `try_wait` polls, not a clock read. It can only overshoot, by the time the polls themselves
//! take. stdout and stderr are drained by their own threads, so a child that writes more than a pipe holds is never
//! blocked by its own output. (`std::thread::Thread` is denied for the recorder; this is presentation code, and the
//! spawn builder is not the denied type, as in `demangle.rs`.)
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// How long `dsymutil` may take, in seconds.
pub const DSYMUTIL_SECS: u64 = 120;
/// How long one `atos` call may take, in seconds.
pub const ATOS_SECS: u64 = 30;
/// How long one `c++filt` batch may take, in seconds.
pub const CXXFILT_SECS: u64 = 30;

/// The poll interval.
const TICK: Duration = Duration::from_millis(10);

/// Why a bounded run gave no output.
#[derive(Debug, PartialEq, Eq)]
pub enum ToolError {
    /// The tool could not be started: missing, or not executable. The text is the OS's.
    Spawn(String),
    /// The deadline passed and the child was killed.
    TimedOut,
}

/// How a run that could start came out.
#[derive(Debug)]
pub enum Ran {
    Ended(Output),
    /// The deadline passed and the child was killed; `stdout` is what it had written by then.
    TimedOut { stdout: Vec<u8> },
}

/// Run `cmd` with `input` on its stdin (or `/dev/null`), killed after `secs` seconds.
pub fn run(cmd: &mut Command, input: Option<String>, secs: u64) -> Result<Output, ToolError> {
    ended(run_ticks(cmd, input, ticks_of(secs), false))
}

/// `run` with nothing on stdin, but the deadline gives back what stdout held.
pub fn run_keeping(cmd: &mut Command, secs: u64) -> Result<Ran, ToolError> {
    run_ticks(cmd, None, ticks_of(secs), false)
}

/// `run` with the tool in a process group of its own, which the deadline kills whole: a process the tool started
/// (`dsymutil` under `retrace debug`) dies with it.
pub fn run_in_group(cmd: &mut Command, input: Option<String>, secs: u64) -> Result<Output, ToolError> {
    ended(run_ticks(cmd, input, ticks_of(secs), true))
}

fn ticks_of(secs: u64) -> u64 { secs.saturating_mul(1000 / TICK.as_millis() as u64) }

fn ended(ran: Result<Ran, ToolError>) -> Result<Output, ToolError> {
    match ran? { Ran::Ended(o) => Ok(o), Ran::TimedOut { .. } => Err(ToolError::TimedOut) }
}

/// Read `p` to its end, or, once `stop` is set, until it holds nothing more: a process the child started may keep the pipe
/// open long after the child is dead. `stop` is read before the poll, so what was written before it was set is all read.
fn drain_until(mut p: std::process::ChildStdout, stop: &AtomicBool) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    // Reads left once `stop` is set, for a process that goes on writing: far more than a pipe holds.
    let mut left = 1024;
    while left > 0 {
        let stopped = stop.load(Ordering::SeqCst);
        let mut fd = libc::pollfd { fd: p.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: poll(2) of one descriptor that `p` holds open, into a local.
        let ready = unsafe { libc::poll(&mut fd, 1, TICK.as_millis() as libc::c_int) };
        if ready > 0 {
            match p.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
            if stopped { left -= 1; }
        } else if ready == 0 {
            if stopped { break; }
        } else if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            break;
        }
    }
    buf
}

/// `run` with the deadline given as a count of `TICK`s.
fn run_ticks(cmd: &mut Command, input: Option<String>, ticks: u64, group: bool) -> Result<Ran, ToolError> {
    if group { std::os::unix::process::CommandExt::process_group(cmd, 0); }
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| ToolError::Spawn(e.to_string()))?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        // Fed from a thread: a large batch must not deadlock against the pipe's capacity.
        std::thread::spawn(move || { let _ = stdin.write_all(text.as_bytes()); });
    }
    let stop = Arc::new(AtomicBool::new(false));
    let out = child.stdout.take().map(|p| { let stop = stop.clone(); std::thread::spawn(move || drain_until(p, &stop)) });
    let out = move || out.and_then(|t| t.join().ok()).unwrap_or_default();
    let mut stderr = child.stderr.take();
    let err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr.as_mut() { let _ = p.read_to_end(&mut buf); }
        buf
    });
    for _ in 0..=ticks {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Ok(Ran::Ended(Output { status, stdout: out(), stderr: err.join().unwrap_or_default() }));
            }
            Ok(None) => std::thread::sleep(TICK),
            Err(e) => { let _ = child.kill(); let _ = child.wait(); return Err(ToolError::Spawn(e.to_string())); }
        }
    }
    if group {
        // SAFETY: kill(2) of the process group the child leads (`process_group(0)` made it one).
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
    }
    let _ = child.kill();
    let _ = child.wait();
    // A grandchild holding a pipe open must not hang us here: stdout is read until it holds nothing more, and the stderr
    // thread is left to end with its pipe.
    stop.store(true, Ordering::SeqCst);
    Ok(Ran::TimedOut { stdout: out() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_that_finishes_gives_its_output() {
        let o = run(Command::new("/bin/echo").arg("hi"), None, 5).unwrap();
        assert!(o.status.success());
        assert_eq!(o.stdout, b"hi\n");
    }

    #[test]
    fn input_reaches_stdin() {
        let o = run(&mut Command::new("/bin/cat"), Some("a\nb\n".into()), 5).unwrap();
        assert_eq!(o.stdout, b"a\nb\n");
    }

    #[test]
    fn a_tool_past_its_deadline_is_killed() {
        // 5 ticks of 10 ms against a 30 s sleep: the run must come back long before the sleep would end.
        assert!(matches!(run_ticks(Command::new("/bin/sleep").arg("30"), None, 5, false), Ok(Ran::TimedOut { .. })));
    }

    /// The `sleep` the shell starts holds the pipe open long after the shell is killed. A run that waited for the pipe's end would
    /// come back when the background subshell has echoed `two`, so `two` in the output is that failure: no clock is read.
    #[test]
    fn a_deadline_keeps_what_was_printed() {
        let pid = std::env::temp_dir().join(format!("retrace-tool-{}.pgid", std::process::id()));
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "echo $$ > \"$0\"; (sleep 20; echo two) & echo one; sleep 30"]).arg(&pid);
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let got = run_keeping(&mut cmd, 3);
        // The shell led a group of its own: the sleeps it left behind go with it.
        if let Some(g) = std::fs::read_to_string(&pid).ok().and_then(|t| t.trim().parse::<i32>().ok()) {
            // SAFETY: kill(2) of that group.
            unsafe { libc::kill(-g, libc::SIGKILL); }
        }
        let _ = std::fs::remove_file(&pid);
        match got {
            Ok(Ran::TimedOut { stdout }) => assert_eq!(stdout, b"one\n"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_missing_tool_is_a_spawn_error() {
        assert!(matches!(run(&mut Command::new("/nonexistent/tool"), None, 5), Err(ToolError::Spawn(_))));
    }
}
