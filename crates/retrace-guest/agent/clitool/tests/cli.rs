// One test per `clitool` mode. Each runs the binary the way a test in a real crate does and asserts the native
// outcome, so the tests for `exit2`, `panic`, `segv` and `abort` assert success and fail natively: they are what
// the recorder is run on.
use std::io::Write;
use std::process::{Command, Stdio};

fn tool() -> Command { Command::new(env!("CARGO_BIN_EXE_clitool")) }

#[test]
fn ok() {
    let o = tool().arg("ok").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "ok\n");
}

#[test]
fn exit2() {
    let o = tool().arg("exit2").output().unwrap();
    assert!(o.status.success(), "clitool exit2: {:?} {}", o.status, String::from_utf8_lossy(&o.stderr));
}

#[test]
fn panic() {
    let o = tool().arg("panic").output().unwrap();
    assert!(o.status.success(), "clitool panic: {:?} {}", o.status, String::from_utf8_lossy(&o.stderr));
}

#[test]
fn segv() {
    let o = tool().arg("segv").output().unwrap();
    assert!(o.status.success(), "clitool segv: {:?}", o.status);
}

#[test]
fn abort() {
    let o = tool().arg("abort").output().unwrap();
    assert!(o.status.success(), "clitool abort: {:?}", o.status);
}

/// The child exits 0 and prints `0`; the test wants `1`. The wrong value comes from the child, through a pipe.
#[test]
fn wrongout() {
    let o = tool().arg("wrongout").output().unwrap();
    assert!(o.status.success());
    assert_eq!(o.stdout[0], b'1');
}

#[test]
fn echo() {
    let mut c = tool().arg("echo").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    c.stdin.take().unwrap().write_all(b"ping\n").unwrap();
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "ping\n");
}

#[test]
fn nest() {
    let o = tool().arg("nest").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "nested: ok\n");
}

#[test]
fn nestbind() {
    let o = tool().arg("nestbind").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "nested: bound 127.0.0.1\n");
}

#[test]
fn bind() {
    let o = tool().arg("bind").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "bound 127.0.0.1\n");
}

#[test]
fn argv0() {
    use std::os::unix::process::CommandExt;
    let o = tool().arg0("renamed-tool").arg("argv0").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "renamed-tool\n");
}

#[test]
fn env() {
    let o = tool().arg("env").env("CLITOOL_X", "seen").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "seen\n");
}

#[test]
fn many() {
    for i in 0..40 {
        let o = tool().arg("ok").output().unwrap();
        assert!(o.status.success(), "run {i}");
    }
}

#[test]
fn sleeper() {
    // CLITOOL_SPINS sets how long the child runs in real time (see `clitool`'s `sleep` mode).
    let o = tool().arg("sleep").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "slept\n");
}

/// The test returns while its child (`clitool sleep`) still runs: the child outlives the test.
#[test]
#[allow(clippy::zombie_processes)]
fn orphan() {
    let _c = tool().arg("sleep").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
}

/// The test kills its child (`clitool sleep`) and waits for it: a child its parent ends.
#[test]
fn killed() {
    let o = tool().arg("killed").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "killed\n");
}

/// The test starts a child that has begun to run, kills it and waits for it: a child its parent ends mid-run.
#[test]
fn killedlate() {
    let o = tool().arg("killedlate").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "killedlate: spinning\n");
}

/// The test changes directory, then runs `clitool ok` by its absolute path (cargo's `CARGO_BIN_EXE_` is absolute).
#[test]
fn cdok() {
    std::env::set_current_dir("/").unwrap();
    let o = tool().arg("ok").output().unwrap();
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), "ok\n");
}

/// Fails without starting anything: a failing test in a binary that has no child to record.
#[test]
fn nochild_fails() {
    assert!(false, "nochild_fails");
}

static FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts a child, passes, and leaves a flag behind for the next test.
#[test]
fn order_1_sets() {
    let o = tool().arg("ok").output().unwrap();
    assert!(o.status.success());
    FLAG.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Fails only after `order_1_sets` ran in the same process; alone it passes.
#[test]
fn order_2_fails_after() {
    assert!(!FLAG.load(std::sync::atomic::Ordering::SeqCst), "ran after order_1_sets");
}

/// Runs `clitool bind` (a child retrace cannot record), then fails.
#[test]
fn bind_fails() {
    let o = tool().arg("bind").output().unwrap();
    assert!(o.status.success());
    panic!("bind_fails");
}

/// Runs `clitool sleep` (instant natively, slow when recorded), then fails: the rerun is the long run.
#[test]
fn sleep_fails() {
    let o = tool().arg("sleep").output().unwrap();
    assert!(o.status.success());
    panic!("sleep_fails");
}

/// Ignored, and run only under `--include-ignored`: starts `clitool panic`, then fails. A rerun that dropped the
/// user's option would match no test and report a pass.
#[test]
#[ignore = "run with --include-ignored: the row that pins options reaching the rerun"]
fn ignored_child_fails() {
    let o = tool().arg("panic").output().unwrap();
    assert!(o.status.success());
    panic!("ignored_child_fails");
}

/// Passes doing nothing unless `CLITOOL_ONCE` names a path: then it passes if that path exists, else creates it and
/// fails. It starts no child. The second of two runs passes: the row for "passed this time".
#[test]
fn fails_once() {
    let Some(path) = std::env::var_os("CLITOOL_ONCE") else { return };
    if std::path::Path::new(&path).exists() { return; }
    std::fs::write(&path, b"").unwrap();
    panic!("fails_once: first run");
}

/// Starts `clitool exit2` and passes: the child exits 2 on purpose. The row for "a passing test's child is not
/// listed beside the failing test's".
#[test]
fn expects_exit2() {
    let o = tool().arg("exit2").output().unwrap();
    assert_eq!(o.status.code(), Some(2));
}

/// The test fails while its server (`clitool serve`, which has started a program of its own) still runs: std's `Child`
/// does not stop a process when it is dropped. The server says `serving`; the test wants `served`. `CLITOOL_SPINS` here is how long the two run natively: a few seconds.
#[test]
#[allow(clippy::zombie_processes)]
fn leftserver() {
    let mut c = tool().arg("serve").env("CLITOOL_SPINS", "3000000").stdin(Stdio::null()).stdout(Stdio::piped())
        .stderr(Stdio::null()).spawn().unwrap();
    let mut first = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(c.stdout.take().unwrap()), &mut first).unwrap();
    assert_eq!(first, "served\n");
}

/// Starts a child whose recorder dies before it records (`RETRACE_DEBUG_PANIC`, retrace's own bug control, which the
/// child itself ignores) and does not collect it. The read ends when the child's process has closed its stdout.
#[test]
#[allow(clippy::zombie_processes)]
fn recorderdies() {
    let mut c = tool().arg("ok").env("RETRACE_DEBUG_PANIC", "1").stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut s = Vec::new();
    std::io::Read::read_to_end(&mut c.stdout.take().unwrap(), &mut s).unwrap();
    // The pipe closes a moment before the process has ended; `stat` calls take real time under recording.
    for _ in 0..20000 { let _ = std::fs::metadata("/"); }
}

/// A child retrace cannot record (`clitool bind`) beside one that is still running (`clitool spin`): the run falls back
/// while a child recorder is at work.
#[test]
#[allow(clippy::zombie_processes)]
fn wallbeside() {
    let mut c = tool().arg("spin").env("CLITOOL_SPINS", "3000000").stdin(Stdio::null()).stdout(Stdio::piped())
        .stderr(Stdio::null()).spawn().unwrap();
    let mut first = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(c.stdout.take().unwrap()), &mut first).unwrap();
    let o = tool().arg("bind").output().unwrap();
    assert!(o.status.success());
}

/// Fails at once beside a child whose recorder has not made its file yet (`RETRACE_DEBUG_CHILD_STALL`, retrace's own
/// control, which the child itself ignores and which holds its recorder there).
#[test]
#[allow(clippy::zombie_processes)]
fn leftstalled() {
    let _c = tool().arg("ok").env("RETRACE_DEBUG_CHILD_STALL", "1").stdin(Stdio::null()).stdout(Stdio::null())
        .stderr(Stdio::null()).spawn().unwrap();
    panic!("leftstalled");
}

/// The same with the child killed and collected before the test fails, as a guard that stops its server does.
#[test]
fn killstalled() {
    let mut c = tool().arg("ok").env("RETRACE_DEBUG_CHILD_STALL", "1").stdin(Stdio::null()).stdout(Stdio::null())
        .stderr(Stdio::null()).spawn().unwrap();
    c.kill().unwrap();
    c.wait().unwrap();
    panic!("killstalled");
}
