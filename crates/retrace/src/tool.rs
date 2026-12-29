//! M58 final review: an external tool (`dsymutil`, `atos`, `c++filt`) run with a deadline. The spec's rule for these
//! tools is that they degrade and never fail a command, and a tool that hangs would fail it by never returning, so
//! each run is bounded: on the deadline the child is killed and the caller degrades with `<tool> timed out after N s`.
//!
//! The deadline is a time on the monotonic clock (`Since`), looked at between `try_wait` polls with a short sleep
//! between them. It was once a count of those sleeps, and macOS stretches a short sleep, a little on a busy Mac and about
//! 20 times for a process at background priority (10 ms took 205 ms): 60 s came to 20 minutes. stdout and stderr are
//! drained by their own threads, so a child that writes more than a pipe holds is never blocked by its own output.
//! (`std::thread::Thread` is denied for the recorder; this is presentation code, and the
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

/// What a tool that ran into its limit is said to have done, in place of whatever its failure would otherwise read as.
pub fn no_answer(tool: &str, secs: u64) -> String { format!("{tool} did not answer within {secs} s") }

/// Whether `why` is one of `no_answer`'s.
pub fn is_no_answer(why: &str) -> bool { why.contains(" did not answer within ") }

/// How long since this process first asked: `retrace debug` asks as it starts, so that what it starts later knows how
/// much of its caller's limit is left.
pub fn since_start() -> Duration {
    static START: std::sync::OnceLock<Since> = std::sync::OnceLock::new();
    START.get_or_init(Since::now).passed()
}

/// A moment on the monotonic clock, to measure from. clippy bans `Instant::now` in this workspace because what the
/// program sees and what a replay does must not depend on the host's time. The limits here are on the user's own time,
/// and only code outside record and replay may use this.
///
/// `Instant` on macOS leaves out the time the Mac sleeps, which is wanted: nothing that is being waited for works then,
/// so a lid closed for five minutes must not end a recording. Do not put `CLOCK_MONOTONIC_RAW` in its place. It does
/// count the time a job is stopped (Ctrl-Z), so a run continued past its limit ends at once.
pub struct Since(std::time::Instant);

impl Since {
    #[allow(clippy::disallowed_methods)] // a limit on the user's time, see above
    pub fn now() -> Since { Since(std::time::Instant::now()) }

    pub fn passed(&self) -> Duration { self.0.elapsed() }
}

/// Look, then sleep `TICK`, until `look` gives a value or `limit` has passed by `passed`. The sleeps only space the
/// looks: how long one takes says nothing about the time.
pub fn wait_until<T>(limit: Duration, mut passed: impl FnMut() -> Duration, mut sleep: impl FnMut(Duration),
    mut look: impl FnMut() -> Option<T>) -> Option<T> {
    loop {
        if let Some(v) = look() { return Some(v); }
        if passed() >= limit { return None; }
        sleep(TICK);
    }
}

/// `wait_until` from now, on the clock.
pub fn poll_for<T>(limit: Duration, look: impl FnMut() -> Option<T>) -> Option<T> {
    let start = Since::now();
    wait_until(limit, || start.passed(), std::thread::sleep, look)
}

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
    ended(run_for(cmd, input, Duration::from_secs(secs), false, None, &mut |_| {}))
}

/// `run` with nothing on stdin, the tool in a process group of its own, and what stdout held given back at the deadline.
/// `spawned` is given the group's id. `tell` is called, once, if the tool is still running after `after` and the
/// deadline is later than that.
pub fn run_keeping(cmd: &mut Command, secs: u64, after: Duration, tell: impl FnOnce(), spawned: impl FnOnce(i32))
    -> Result<Ran, ToolError>
{
    let mut tell = Some(tell);
    let mut spawned = Some(spawned);
    run_for(cmd, None, Duration::from_secs(secs), true, Some((after, &mut || if let Some(t) = tell.take() { t() })),
        &mut |g| if let Some(s) = spawned.take() { s(g) })
}

/// `run` with the tool in a process group of its own, which the deadline kills whole: a process the tool started
/// (`dsymutil` under `retrace debug`) dies with it.
pub fn run_in_group(cmd: &mut Command, input: Option<String>, secs: u64) -> Result<Output, ToolError> {
    ended(run_for(cmd, input, Duration::from_secs(secs), true, None, &mut |_| {}))
}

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

/// What a run says of itself when it has taken this long.
type Telling<'a> = Option<(Duration, &'a mut dyn FnMut())>;

/// `run` with the deadline given as a `Duration`.
fn run_for(cmd: &mut Command, input: Option<String>, limit: Duration, group: bool, mut telling: Telling,
    spawned: &mut dyn FnMut(i32)) -> Result<Ran, ToolError>
{
    if group { std::os::unix::process::CommandExt::process_group(cmd, 0); }
    cmd.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| ToolError::Spawn(e.to_string()))?;
    spawned(child.id() as i32);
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
    let start = Since::now();
    let ended = wait_until(limit, || start.passed(), std::thread::sleep, || {
        let looked = child.try_wait().transpose();
        if looked.is_none() && telling.as_ref().is_some_and(|(after, _)| *after < limit && start.passed() >= *after) {
            if let Some((_, tell)) = telling.take() { tell(); }
        }
        looked
    });
    match ended {
        Some(Ok(status)) => return Ok(Ran::Ended(Output { status, stdout: out(), stderr: err.join().unwrap_or_default() })),
        Some(Err(e)) => { let _ = child.kill(); let _ = child.wait(); return Err(ToolError::Spawn(e.to_string())); }
        None => {}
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
        // 50 ms against a 30 s sleep: the run must come back long before the sleep would end.
        assert!(matches!(run_for(Command::new("/bin/sleep").arg("30"), None, Duration::from_millis(50), false, None, &mut |_| {}), Ok(Ran::TimedOut { .. })));
    }

    /// The `sleep` the shell starts holds the pipe open long after the shell is killed. A run that waited for the pipe's end would
    /// come back when the background subshell has echoed `two`, so `two` in the output is that failure: no clock is read.
    #[test]
    fn a_deadline_keeps_what_was_printed() {
        let pid = std::env::temp_dir().join(format!("retrace-tool-{}.pgid", std::process::id()));
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "echo $$ > \"$0\"; (sleep 20; echo two) & echo one; sleep 30"]).arg(&pid);
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let got = run_keeping(&mut cmd, 3, Duration::from_secs(5), || panic!("a deadline of 3 s is over before 5 s"), |_| {});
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

    /// macOS stretches a short sleep, about 20 times for a process at background priority. The limit is a time on
    /// the clock, so a wait whose sleeps run over still ends at it. The clock and the sleep here are the test's own.
    #[test]
    fn a_wait_ends_at_its_limit_however_long_its_sleeps_take() {
        let now = std::cell::Cell::new(Duration::ZERO);
        let limit = Duration::from_secs(60);
        let got: Option<()> = wait_until(limit, || now.get(), |d| now.set(now.get() + 20 * d), || None);
        assert_eq!(got, None);
        assert!(now.get() >= limit && now.get() <= limit + 20 * TICK, "{:?}", now.get());
    }

    /// Told once when the run is still going after the given time, and not at all when it has ended by then.
    #[test]
    fn a_long_run_is_told_of_once_and_a_quick_one_not() {
        let mut told = 0;
        let ran = run_keeping(Command::new("/bin/sleep").arg("1"), 30, Duration::from_millis(100), || told += 1, |_| {});
        assert!(matches!(ran, Ok(Ran::Ended(_))), "{ran:?}");
        assert_eq!(told, 1);
        let ran = run_keeping(&mut Command::new("/usr/bin/true"), 30, Duration::from_secs(5), || told += 1, |_| {});
        assert!(matches!(ran, Ok(Ran::Ended(_))), "{ran:?}");
        assert_eq!(told, 1);
    }

    #[test]
    fn a_missing_tool_is_a_spawn_error() {
        assert!(matches!(run(&mut Command::new("/nonexistent/tool"), None, 5), Err(ToolError::Spawn(_))));
    }
}
