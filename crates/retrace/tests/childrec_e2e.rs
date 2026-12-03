//! M63b Task 1: `retrace record --child`, the recorder a recorded program's child runs under. It must look,
//! to its parent, exactly like the child run natively: the same exit code, or the same terminating signal
//! (a parent's `waitpid` reads WIFSIGNALED, not 128+sig), no crash report for a fault, the same output, and
//! on any failure before the program's first instruction the program itself, exec'd in the recorder's place.
//! Each row runs the recorder from std's `Command`, which reports `ExitStatus::signal()`, and compares it
//! with the program run natively (the crash rows pin the signal by value as well, so a native run that did
//! not crash would fail them).
mod util;

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

struct Ran { status: ExitStatus, stdout: String, stderr: String }

/// A scratch directory, removed when the test ends (passing or not).
struct Scratch(PathBuf);
impl std::ops::Deref for Scratch { type Target = Path; fn deref(&self) -> &Path { &self.0 } }
impl Drop for Scratch { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }

fn dir(name: &str) -> Scratch {
    let d = std::env::temp_dir().join(format!("retrace-childrec-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Scratch(d)
}

/// Wait for `c`, killing it after `secs`. A bound counts short sleeps: clippy bans reading a clock.
fn bounded(c: Command, secs: u64, d: &Path) -> Ran { bounded_with(c, secs, d, &[]) }

fn bounded_with(mut c: Command, secs: u64, d: &Path, env: &[(&str, &str)]) -> Ran {
    let (o, e) = (d.join("stdout"), d.join("stderr"));
    c.env_clear().envs(env.iter().copied()).stdin(Stdio::null())
        .stdout(std::fs::File::create(&o).unwrap()).stderr(std::fs::File::create(&e).unwrap());
    let mut child = c.spawn().expect("spawn");
    let mut status = None;
    for _ in 0..secs * 20 {
        if let Some(st) = child.try_wait().unwrap() { status = Some(st); break; }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let status = status.unwrap_or_else(|| { let _ = child.kill(); let _ = child.wait(); panic!("not done in {secs} s") });
    let read = |p: &Path| String::from_utf8_lossy(&std::fs::read(p).unwrap_or_default()).into_owned();
    Ran { status, stdout: read(&o), stderr: read(&e) }
}

fn native(program: &str, args: &[&str], d: &Path) -> Ran {
    let mut c = Command::new(program);
    c.args(args);
    bounded(c, 60, d)
}

/// `retrace record --child --status <d>/s -o <d>/t [extra...] -- <program> <args...>`.
fn child(program: &str, args: &[&str], extra: &[&str], d: &Path) -> Ran {
    let mut c = Command::new(util::bin());
    c.args(["record", "--child", "--status"]).arg(d.join("s")).arg("-o").arg(d.join("t"))
        .args(extra).arg("--").arg(program).args(args);
    bounded(c, 120, d)
}

fn status_of(d: &Path) -> String { std::fs::read_to_string(d.join("s")).expect("the status file") }

fn reports() -> Option<Vec<String>> {
    let home = std::env::var_os("HOME")?;
    let dir = Path::new(&home).join("Library/Logs/DiagnosticReports");
    let mut names: Vec<String> = std::fs::read_dir(dir).ok()?
        .filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    Some(names)
}

#[test]
fn an_exit_is_the_childs_exit_code() {
    let (d, nd) = (dir("exit"), dir("exit-native"));
    let want = native(retrace_guest::CHILD_DYN, &["exit3"], &nd);
    let got = child(retrace_guest::CHILD_DYN, &["exit3"], &[], &d);
    assert_eq!(want.status.code(), Some(3));
    assert_eq!(got.status.code(), Some(3), "{}", got.stderr);
    assert_eq!(got.status.signal(), None);
    assert_eq!(got.stdout, want.stdout);
    assert_eq!(got.stderr, "", "--child is quiet");
    let s = status_of(&d);
    assert!(s.contains(r#""kind":"exit""#) && s.contains(r#""code":3"#), "{s}");
    assert!(d.join("t").exists(), "the trace is kept");
}

#[test]
fn a_fault_ends_the_recorder_by_the_childs_signal() {
    let (d, nd) = (dir("segv"), dir("segv-native"));
    let want = native(retrace_guest::CRASHY, &[], &nd);
    let got = child(retrace_guest::CRASHY, &[], &[], &d);
    assert_eq!(want.status.signal(), Some(11), "crashy dies of SIGSEGV natively");
    assert_eq!(got.status.signal(), Some(11), "WIFSIGNALED, not exit 139: {:?} {}", got.status, got.stderr);
    assert_eq!(got.status.code(), None);
    assert!(want.stdout.starts_with("CRASHY:") && got.stdout.starts_with("CRASHY:"), "{}", got.stdout);
    assert!(status_of(&d).contains(r#""kind":"crash""#), "{}", status_of(&d));
}

#[test]
fn an_abort_ends_the_recorder_by_sigabrt() {
    let d = dir("abort");
    let got = child(retrace_guest::CHILD_DYN, &["abort"], &[], &d);
    assert_eq!(got.status.signal(), Some(6), "{:?} {}", got.status, got.stderr);
    assert_eq!(got.status.code(), None);
    assert!(got.stdout.contains("child abort"));
    assert!(status_of(&d).contains(r#""kind":"signal""#), "{}", status_of(&d));
}

#[test]
fn a_recorded_crash_leaves_no_crash_report() {
    let Some(before) = reports() else {
        util::announce("SKIPPED a_recorded_crash_leaves_no_crash_report: ~/Library/Logs/DiagnosticReports is unreadable");
        return;
    };
    for (name, program, args) in [("r1", retrace_guest::CRASHY, vec![]), ("r2", retrace_guest::CHILD_DYN, vec!["abort"]),
                                  ("r3", retrace_guest::CHILD_DYN, vec!["segv"])] {
        let d = dir(name);
        let got = child(program, &args, &[], &d);
        assert!(got.status.signal().is_some(), "{name}: {:?}", got.status);
    }
    // ReportCrash writes a minute-old crash late; give it the time it takes.
    std::thread::sleep(std::time::Duration::from_secs(6));
    let after = reports().unwrap();
    let new: Vec<&String> = after.iter().filter(|n| !before.contains(n)).collect();
    let ours: Vec<&&String> = new.iter()
        .filter(|n| n.contains("crashy") || n.contains("child_dyn") || n.contains("retrace")).collect();
    assert!(ours.is_empty(), "a recorded crash wrote a crash report: {ours:?}");
}

#[test]
fn the_pid_is_substituted_into_the_trace_and_status_paths() {
    let d = dir("pid");
    let mut c = Command::new(util::bin());
    c.args(["record", "--child", "--status"]).arg(d.join("s-{pid}")).arg("-o").arg(d.join("t-{pid}"))
        .args(["--", retrace_guest::CHILD_DYN]);
    c.env_clear().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut ch = c.spawn().unwrap();
    let pid = ch.id();
    for _ in 0..2400 {
        if ch.try_wait().unwrap().is_some() { break; }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = ch.kill();
    let _ = ch.wait();
    assert!(d.join(format!("t-{pid}")).exists(), "trace at t-{pid}");
    assert!(d.join(format!("s-{pid}")).exists(), "status at s-{pid}");
    assert!(!d.join("t-{pid}").exists() && !d.join("s-{pid}").exists(), "the literal braces were not used");
}

#[test]
fn argv0_changes_the_programs_name_and_not_dyld_executable_path() {
    let d = dir("argv0");
    let got = child(retrace_guest::APPLE_DYN, &[], &["--argv0", "foo"], &d);
    assert_eq!(got.status.code(), Some(0), "{}", got.stderr);
    let lines: Vec<&str> = got.stdout.lines().collect();
    assert_eq!(lines[0], "argv0=foo", "{}", got.stdout);
    assert_eq!(lines[1], format!("executable_path={}", retrace_guest::APPLE_DYN), "{}", got.stdout);
}

#[test]
fn a_static_image_is_not_recorded_and_is_exec_d_in_the_recorders_place() {
    // retrace's static fixtures are freestanding (no dyld). Natively, `execve` of one succeeds and the kernel
    // then kills the process with SIGKILL, which `exec` from a shell shows (`posix_spawn` refuses it outright,
    // so std's `Command` cannot be the native run). The recorder must end the same way, and say why it did not
    // record.
    let (d, nd) = (dir("static"), dir("static-native"));
    let mut sh = Command::new("/bin/sh");
    sh.args(["-c", "exec \"$0\"", retrace_guest::HELLO]);
    let want = bounded(sh, 60, &nd);
    assert_eq!(want.status.signal(), Some(9), "{:?}", want.status);
    let got = child(retrace_guest::HELLO, &[], &[], &d);
    assert_eq!(got.status.signal(), Some(9), "{:?} {}", got.status, got.stderr);
    assert_eq!(got.stdout, want.stdout);
    assert_eq!(got.stderr, want.stderr, "--child is quiet");
    let s = status_of(&d);
    assert!(s.contains(r#""kind":"native""#) && s.contains(r#""reason":"static"#), "{s}");
    assert!(!d.join("t").exists(), "a fallback leaves no trace");
}

#[test]
fn a_pre_start_failure_runs_the_program_natively_and_leaves_no_trace() {
    // The unsigned CLI cannot create a VM: the failure a child recorder meets when its binary lost
    // the entitlement. The program must still run, as the parent asked.
    let (d, nd) = (dir("unsigned"), dir("unsigned-native"));
    let want = native(retrace_guest::CHILD_DYN, &["exit3"], &nd);
    let mut c = Command::new(env!("CARGO_BIN_EXE_retrace"));
    c.args(["record", "--child", "--status"]).arg(d.join("s")).arg("-o").arg(d.join("t"))
        .args(["--", retrace_guest::CHILD_DYN, "exit3"]);
    let got = bounded(c, 60, &d);
    assert_eq!(got.status.code(), Some(3), "{}", got.stderr);
    assert_eq!(got.stdout, want.stdout);
    assert_eq!(got.stderr, "");
    let s = status_of(&d);
    assert!(s.contains(r#""kind":"native""#) && s.contains(r#""reason":"#), "{s}");
    assert!(!d.join("t").exists(), "a fallback leaves no trace");
}

/// A failure before the program starts, as the debug control makes it (`how`: `panic`, `wall` or `err`): the
/// program must run natively, with native's exit and output, no line of retrace's own, no trace, `kind: native`.
fn pre_start_failure(how: &str, reason: &str) {
    let (d, nd) = (dir(&format!("pre-{how}")), dir(&format!("pre-{how}-native")));
    let want = native(retrace_guest::CHILD_DYN, &["exit3"], &nd);
    let mut c = Command::new(util::bin());
    c.args(["record", "--child", "--status"]).arg(d.join("s")).arg("-o").arg(d.join("t"))
        .args(["--", retrace_guest::CHILD_DYN, "exit3"]);
    let got = bounded_with(c, 120, &d, &[("RETRACE_DEBUG_PANIC_BEFORE_START", how)]);
    assert_eq!(got.status.code(), want.status.code(), "{}", got.stderr);
    assert_eq!(got.stdout, want.stdout);
    assert_eq!(got.stderr, "", "no banner and no wall line: the child's stderr is its parent's");
    let s = status_of(&d);
    assert!(s.contains(r#""kind":"native""#) && s.contains(reason), "{s}");
    assert!(!d.join("t").exists(), "a fallback leaves no trace");
}

#[test]
fn a_panic_before_the_program_starts_runs_it_natively_without_a_banner() {
    pre_start_failure("panic", "retrace failed before the program started");
}

#[test]
fn a_wall_before_the_program_starts_runs_it_natively_without_its_line() {
    pre_start_failure("wall", "a deliberate wall before the program starts");
}

#[test]
fn an_error_before_the_program_starts_runs_it_natively_not_exit_2() {
    pre_start_failure("err", "retrace failed before the program started: create trace");
}

#[test]
fn a_fallback_child_that_crashes_is_reported_as_natively() {
    // Task exception ports survive execve: clearing them before a fallback would make a native crash
    // unreported. (The ports are not readable as a difference through task_get_exception_ports, so the row
    // looks for the report itself.) It removes the child_dyn crash report it caused.
    let Some(before) = reports() else {
        util::announce("SKIPPED a_fallback_child_that_crashes_is_reported_as_natively: DiagnosticReports is unreadable");
        return;
    };
    for how in ["panic", "err", "wall"] {
        let d = dir(&format!("fallback-crash-{how}"));
        let mut c = Command::new(util::bin());
        c.args(["record", "--child", "--status"]).arg(d.join("s")).arg("-o").arg(d.join("t"))
            .args(["--", retrace_guest::CHILD_DYN, "segv"]);
        let got = bounded_with(c, 120, &d, &[("RETRACE_DEBUG_PANIC_BEFORE_START", how)]);
        assert_eq!(got.status.signal(), Some(11), "{how}: {:?}", got.status);
        assert!(status_of(&d).contains(r#""kind":"native""#));
        fallback_report_appears(&before, how);
    }
}

/// Wait for the crash report of the native `child_dyn` crash, then remove exactly the reports it caused.
fn fallback_report_appears(before: &[String], how: &str) {
    let mut ours: Vec<String> = Vec::new();
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_secs(1));
        ours = reports().unwrap().into_iter().filter(|n| !before.contains(n) && n.contains("child_dyn")).collect();
        if !ours.is_empty() { break; }
    }
    // Leave the report directory as it was found: remove exactly the reports this row caused.
    let home = std::env::var_os("HOME").unwrap();
    for n in &ours { let _ = std::fs::remove_file(Path::new(&home).join("Library/Logs/DiagnosticReports").join(n)); }
    let found = !ours.is_empty();
    assert!(found, "{how}: a native crash after a fallback wrote no crash report: the crash ports were cleared too early");
}

#[test]
fn the_recorded_trace_replays_to_the_same_output() {
    let d = dir("replay");
    let got = child(retrace_guest::CHILD_DYN, &["exit3"], &[], &d);
    assert_eq!(got.status.code(), Some(3));
    let r = util::replay(&d.join("t"));
    assert_eq!(r.code, 3);
    assert_eq!(String::from_utf8_lossy(&r.stdout), got.stdout);
}
