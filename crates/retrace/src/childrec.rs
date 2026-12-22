//! M63b: `retrace record --child`, the recorder a recorded program's child process runs under. To the parent
//! that started it, it must be indistinguishable from the child run natively: the same exit code, or the same
//! terminating signal (a parent's `waitpid` sees WIFSIGNALED, not 128+sig), no crash report, no line of its
//! own on stderr, and, when it cannot record the program at all, the program itself in its place. Everything
//! `--child` adds to `record` lives here, and `record` calls it at a few branch points.
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::json::J;

/// `{pid}` in a path the parent passed, replaced by this recorder's own pid. The parent cannot know the pid of
/// the process it is starting, so it passes the literal and each child recorder substitutes before it opens
/// anything.
pub fn substitute_pid(s: &str) -> String {
    s.replace("{pid}", &std::process::id().to_string())
}

/// Stop a fault of this process from writing a crash report: a recorded child's SIGSEGV or SIGABRT is raised
/// on the recorder by `exit_like`, and macOS's crash reporter would otherwise log the recorder. Setting the
/// task's crash and corpse-notify exception ports to none was measured to leave no `.ips` and to leave the
/// parent's `waitpid` seeing the signal.
pub fn clear_crash_ports() {
    extern "C" {
        static mach_task_self_: u32;
        fn task_set_exception_ports(task: u32, mask: u32, port: u32, behavior: i32, flavor: i32) -> i32;
    }
    const EXC_MASK_CRASH: u32 = 1 << 10;
    const EXC_MASK_CORPSE_NOTIFY: u32 = 1 << 13;
    const EXCEPTION_DEFAULT: i32 = 1;
    const THREAD_STATE_NONE: i32 = 5;
    // SAFETY: a Mach call on this process's own task port; it reads `mach_task_self_`, an immutable port name.
    // A failure leaves the ports as they were, which costs a crash report and nothing else.
    unsafe {
        task_set_exception_ports(mach_task_self_, EXC_MASK_CRASH | EXC_MASK_CORPSE_NOTIFY, 0, EXCEPTION_DEFAULT, THREAD_STATE_NONE);
    }
}

/// The child's own trace file, once its path is known: removed if the program runs natively instead, so no
/// partial recording of a program that never ran under the recorder is left behind.
static TRACE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn set_trace(path: &str) { let _ = TRACE.set(path.into()); }

/// What a panic before the program started needs to run it natively instead (set by `record --child`).
struct Fallback { program: String, argv: Vec<String>, status: Option<String> }
static FALLBACK: std::sync::OnceLock<Fallback> = std::sync::OnceLock::new();

pub fn set_fallback(program: &str, argv: &[String], status: Option<&str>) {
    let _ = FALLBACK.set(Fallback { program: program.into(), argv: argv.into(), status: status.map(String::from) });
}

/// Whether a panic now is one a child recorder answers by running the program: `--child`, and the program has
/// not begun to run (`retrace_arch::guest_started`).
pub fn fallback_pending() -> bool { FALLBACK.get().is_some() && !retrace_arch::guest_started() }

/// `exec_native` for the panic path in `main`; the caller has checked `fallback_pending`.
pub fn exec_pending(reason: &str) -> ! {
    let f = FALLBACK.get().expect("fallback_pending was true");
    exec_native(&f.program, &f.argv, &crate::program_env(), f.status.as_deref(), reason)
}

/// The status file of a child that ran natively: `kind: native`, and why.
fn native_status(reason: &str) -> String {
    J::Obj(vec![("kind", J::Str("native".into())), ("reason", J::Str(reason.into())), ("line", J::Str(String::new()))]).render()
}

/// Every signal back to its default and an empty mask, as a process the parent spawned natively would start.
fn reset_signals() {
    // SAFETY: plain signal(2) and sigprocmask(2) calls with valid arguments on this process.
    unsafe {
        for sig in 1..=31 {
            if sig != libc::SIGKILL && sig != libc::SIGSTOP { libc::signal(sig, libc::SIG_DFL); }
        }
        let mut empty: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut empty);
        libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
    }
}

/// The recorder cannot record this program: write the status (`kind: native`, `reason`), reset signals and
/// `execve` the program with the argv and envp the parent gave, so it runs as it would have. Never returns.
pub fn exec_native(program: &str, argv: &[String], envp: &[Vec<u8>], status: Option<&str>, reason: &str) -> ! {
    if let Some(t) = TRACE.get() { let _ = std::fs::remove_file(t); }
    if let Some(f) = status { crate::write_status_text(f, &native_status(reason)); }
    reset_signals();
    let cs = |b: &[u8]| CString::new(b.to_vec()).unwrap_or_default();
    let path = cs(std::ffi::OsStr::new(program).as_bytes());
    let argv: Vec<CString> = argv.iter().map(|a| cs(a.as_bytes())).collect();
    let envp: Vec<CString> = envp.iter().map(|e| cs(e)).collect();
    let mut av: Vec<*const libc::c_char> = argv.iter().map(|a| a.as_ptr()).collect();
    av.push(std::ptr::null());
    let mut ev: Vec<*const libc::c_char> = envp.iter().map(|e| e.as_ptr()).collect();
    ev.push(std::ptr::null());
    // SAFETY: `path`, `av` and `ev` are NUL-terminated and outlive the call, which replaces the process or fails.
    unsafe { libc::execve(path.as_ptr(), av.as_ptr(), ev.as_ptr()); }
    // The parent started a program that will not exec; its own spawn would have said so with the shell's code.
    std::process::exit(127)
}

/// End as the program did, after writing the status: `exit(n)` for an exit; for a fault or a fatal signal that
/// signal, set to its default, unblocked and raised, so the parent's wait sees what it would natively. A wall or
/// a stall is reported in the status alone (`--child` is quiet) and exits 4, as `record` does. Never returns.
pub fn exit_like(outcome: &retrace_core::Outcome, status: Option<&str>, gaps: &[Gap]) -> ! {
    use retrace_core::Outcome;
    if let Some(f) = status {
        crate::write_status(f, outcome, gaps, 0, &[]);
        // SAFETY: getppid(2) only reads.
        if TRACE.get().is_some_and(|t| orphaned(Path::new(t), unsafe { libc::getppid() })) { remove(Path::new(f)); }
    }
    let sig = match outcome {
        Outcome::Exit { code } => std::process::exit(*code as i32),
        Outcome::Crash { sig, .. } | Outcome::Signal { sig } => *sig as i32,
        Outcome::Refused(_) | Outcome::Incomplete(_) => std::process::exit(4),
    };
    {
        use std::io::Write;
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
    }
    // SAFETY: signal, sigprocmask and raise on this process with a signal number the guest produced (1..=31).
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, sig);
        libc::sigprocmask(libc::SIG_UNBLOCK, &set, std::ptr::null_mut());
        libc::raise(sig);
    }
    // A signal whose default action is to ignore it, or to stop, returns here; the program ended by it all the same.
    std::process::exit(128 + sig)
}

/// A trace's stem (R5): its file name minus a trailing `.retrace.partial` or `.retrace`, else the whole name; a
/// partial's stem drops its leading `.`. The directory is kept: `<dir>/<stem>`, which names its children.
pub fn children_stem(trace: &Path) -> PathBuf {
    let name = trace.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = if let Some(s) = name.strip_suffix(".retrace.partial") { s.strip_prefix('.').unwrap_or(s) }
        else { name.strip_suffix(".retrace").unwrap_or(&name) };
    trace.with_file_name(stem)
}

/// A diagnostic on stderr under RETRACE_VERBOSE only.
fn note(msg: &str) {
    if retrace_arch::verbose() {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "retrace: {msg}");
    }
}

/// A child that was not fully recorded: its pid, its program and why.
#[derive(Debug, PartialEq)]
pub struct Gap { pub pid: i32, pub program: String, pub reason: String }

impl Gap {
    /// The line a recorder prints for it.
    pub fn line(&self) -> String {
        format!("retrace: child {} ({}) was not fully recorded: {}", self.pid, self.program, self.reason)
    }
}

/// The reason of a child that a plain recording leaves running.
const STILL_RUNNING: &str = "it was still running when the program that started it ended";

/// How many `TICK`s `hold` waits for the status of a child that is ending: 30 s.
const ENDING_TICKS: u32 = 3000;
const TICK: std::time::Duration = std::time::Duration::from_millis(10);

/// The directory and the name its children's files extend, for a recording at `out`.
fn family_stem(out: &Path) -> (PathBuf, String) {
    let stem = children_stem(out);
    (stem.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf(),
        stem.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
}

/// Whether `out` belongs to a run of `retrace test`, which kills what still runs when the program has ended: the run's
/// own recording, `.<name>.partial`, is there while it goes, and a child recording (`.<name>.child-N….partial`) has it
/// beside it. A plain `record` writes its own recording under the name it keeps.
fn under_the_runner(out: &Path) -> bool {
    if !out.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".partial")) { return false; }
    let (dir, name) = family_stem(out);
    let root = name.split(".child-").next().unwrap_or(&name);
    dir.join(format!(".{root}.retrace.partial")).is_file()
}

/// Whether `pid`, which this recorder started, has not ended. One that has is collected here.
fn still_running(pid: i32) -> bool {
    // SAFETY: waitpid(2) with WNOHANG and no status out, of one pid; it fails (ECHILD) for a pid that is not a child.
    pid > 0 && unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) } == 0
}

/// Whether `pid` is in this recorder's process group, which is what the runner kills.
fn in_our_group(pid: i32) -> bool {
    // SAFETY: getpgid(2) and getpgrp(2) only read; getpgid of a pid that is not there is -1.
    pid > 0 && unsafe { libc::getpgid(pid) == libc::getpgrp() }
}

/// Under the runner, stop the recorder `pid` where it is, so that the runner's kill cannot tear a recording in the
/// middle of its end. One whose trace already has its ending is writing the last of it: it is let go on, and waited for
/// until its status is there. False when `pid` is not one the runner will kill.
fn hold(pid: i32, trace: &Path, status: &Path) -> bool {
    if !in_our_group(pid) { return false; }
    // SAFETY: kill(2) of a process of this run's own group.
    unsafe { libc::kill(pid, libc::SIGSTOP); }
    if !status.exists() && retrace_core::DecodedTrace::load(trace).is_ok_and(|t| t.is_complete()) {
        // SAFETY: as above.
        unsafe { libc::kill(pid, libc::SIGCONT); }
        for _ in 0..ENDING_TICKS {
            if status.exists() || !in_our_group(pid) { break; }
            std::thread::sleep(TICK);
        }
    }
    true
}

/// The recordings that the programs a child started have under way (`.<name>.child-<pid>.child-….retrace.partial`),
/// each with its recorder's pid and status file, parents before their children.
fn below(dir: &Path, name: &str, pid: i32) -> Vec<(i32, PathBuf, PathBuf)> {
    let prefix = format!(".{name}.child-{pid}.child-");
    let mut v: Vec<(i32, PathBuf, PathBuf)> = std::fs::read_dir(dir).into_iter().flatten().flatten().filter_map(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        let base = n.strip_suffix(".retrace.partial").filter(|_| n.starts_with(&prefix))?;
        let under = base.rsplit_once(".child-")?.1.parse().ok()?;
        Some((under, e.path(), dir.join(format!("{base}.status"))))
    }).collect();
    v.sort_by(|a, b| a.1.cmp(&b.1));
    v
}

/// Why a status says its recording is not the whole run.
fn not_whole(s: &crate::runner::Status) -> Option<String> {
    match s.kind.as_str() {
        "wall" | "stall" | "incomplete" => Some(if s.line.is_empty() { s.kind.clone() } else { s.line.clone() }),
        _ if s.children_incomplete => Some("a child process of it was not fully recorded".to_string()),
        _ => None,
    }
}

fn status_at(path: &Path) -> (bool, Option<crate::runner::Status>) {
    let text = std::fs::read_to_string(path).ok();
    (text.is_some(), text.as_deref().and_then(crate::runner::parse_status))
}

fn remove(f: &Path) {
    if let Err(e) = std::fs::remove_file(f) { if e.kind() != std::io::ErrorKind::NotFound { note(&format!("cannot remove {}: {e}", f.display())); } }
}

/// At a recording's end (R2, R3): read each child's status and remove the status files; a child whose status is
/// a wall, a stall, an incomplete recording, missing or unreadable, or that itself reports a child not fully
/// recorded, is a `Gap`. A child the program killed (M66, D9) whose recorder left no status is no gap: its recording
/// ends where the signal tore it, and is kept like any other. So, under `retrace test`, is a child that is still
/// running: the runner ends it, and its recording ends there. A plain recording ends nothing, so that child is a gap.
/// Then, unless this recording's own trace is a `.partial` (the runner's, or a child recorder's, which leave their
/// children's partials for whoever keeps them), each child's partial trace, and its own children's, is renamed to its
/// final name `X.child-<pid>….retrace`, and the status files of its children's children are removed.
pub fn finish_children(out: &Path, children: &[retrace_core::RecordedChild]) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let (dir, name) = family_stem(out);
    let runner = under_the_runner(out);
    // The run's own recorder ends when the run does, and the runner then kills what still runs. A child recorder ends
    // while the run goes on, and what it leaves running is left alone.
    let last = runner && !name.contains(".child-");
    for c in children {
        // Asked before the status is read: a recorder that has ended has written whatever it was going to.
        let running = still_running(c.pid);
        let ends_with_the_run = runner && running && if last { hold(c.pid, &c.trace, &c.status) } else { in_our_group(c.pid) };
        // What it had started may be under way too, whether or not it has ended; nothing has read how those end.
        let mut under = false;
        if last {
            for (pid, trace, status) in below(&dir, &name, c.pid) {
                hold(pid, &trace, &status);
                under |= status_at(&status).1.as_ref().and_then(not_whole).is_some();
            }
        }
        let under = || under.then(|| "a child process of it was not fully recorded".to_string());
        let (written, status) = status_at(&c.status);
        let why = match (written, &status) {
            (false, _) if ends_with_the_run => under(),
            (false, _) if running => Some(STILL_RUNNING.to_string()),
            (false, _) => Some("no status was written: the child recorder did not finish".to_string()),
            (true, None) => Some("its status file could not be read".to_string()),
            (true, Some(s)) => not_whole(s).or_else(under),
        };
        // A child the program killed, whose recording the signal tore, is not a gap (final review I3), and since
        // M66 (D9) its recording is kept: it is a whole run that natively ended by the signal, and `debug` opens it.
        let torn_by_parent = c.killed && status.is_none();
        if let (false, Some(reason)) = (torn_by_parent, why) { gaps.push(Gap { pid: c.pid, program: c.program.clone(), reason }); }
    }
    // The names first and the statuses after: a recorder still going writes its status and then looks for its trace
    // (`orphaned`), so whichever of the two comes last removes the status.
    let keep = !out.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".partial"));
    for c in children {
        let prefix = format!(".{name}.child-{}.", c.pid);
        let entries: Vec<_> = std::fs::read_dir(&dir).into_iter().flatten().flatten().collect();
        if keep {
            for e in &entries {
                let n = e.file_name().to_string_lossy().into_owned();
                if let Some(kept) = n.strip_prefix('.').filter(|_| n.starts_with(&prefix)).and_then(|k| k.strip_suffix(".partial")) {
                    if kept.ends_with(".retrace") {
                        if let Err(err) = std::fs::rename(e.path(), dir.join(kept)) { note(&format!("cannot keep {}: {err}", e.path().display())); }
                    }
                }
            }
            for e in &entries {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with(&prefix) && (n.ends_with(".status") || n.ends_with(".status.tmp")) { remove(&e.path()); }
            }
        }
        remove(&c.status);
        remove(&PathBuf::from(format!("{}.tmp", c.status.display())));
    }
    gaps
}

/// Whether the recording that would read this child recorder's status has finished without it: it renamed this
/// recorder's trace, or one above it, to the name it keeps, or its recorder is gone (`parent` is 1).
fn orphaned(trace: &Path, parent: i32) -> bool {
    // Under the runner the statuses are its to remove, and the run's recorder reads them at its end.
    if under_the_runner(trace) { return false; }
    if parent == 1 || !trace.exists() { return true; }
    let (dir, name) = family_stem(trace);
    name.match_indices(".child-").skip(1).any(|(at, _)| !dir.join(format!(".{}.retrace.partial", &name[..at])).exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pid_is_this_recorders_and_every_occurrence_is_replaced() {
        let pid = std::process::id().to_string();
        assert_eq!(substitute_pid("d/.x.child-{pid}.status"), format!("d/.x.child-{pid}.status"));
        assert_eq!(substitute_pid("{pid}/{pid}"), format!("{pid}/{pid}"));
        assert_eq!(substitute_pid("plain"), "plain");
    }

    #[test]
    fn a_trace_names_its_children_by_its_stem() {
        let s = |p: &str| children_stem(Path::new(p)).to_str().unwrap().to_string();
        assert_eq!(s("d/t.retrace"), "d/t");
        assert_eq!(s("d/.t.retrace.partial"), "d/t");
        assert_eq!(s("d/t.bin"), "d/t.bin");
        assert_eq!(s("d/.t.child-5.retrace.partial"), "d/t.child-5");
        assert_eq!(s("t.bin"), "t.bin");
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("retrace-finish-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn child(d: &Path, pid: i32, status: Option<&str>) -> retrace_core::RecordedChild {
        let c = retrace_core::RecordedChild { pid, program: format!("/p/{pid}"),
            trace: d.join(format!(".t.child-{pid}.retrace.partial")), status: d.join(format!(".t.child-{pid}.status")), killed: false };
        std::fs::write(&c.trace, b"x").unwrap();
        if let Some(s) = status { std::fs::write(&c.status, s).unwrap(); }
        c
    }

    #[test]
    fn the_gaps_are_walls_stalls_missing_unreadable_and_a_childs_own() {
        let d = tmpdir("gaps");
        let kids = [
            child(&d, 1, Some(r#"{"kind":"exit","code":0,"line":""}"#)),
            child(&d, 2, Some(r#"{"kind":"wall","line":"retrace: unsupported: x"}"#)),
            child(&d, 3, None),
            child(&d, 4, Some("not json")),
            child(&d, 5, Some(r#"{"kind":"exit","code":0,"line":"","children_incomplete":[{"pid":9,"program":"g","line":"l"}]}"#)),
            child(&d, 6, Some(r#"{"kind":"stall","line":"retrace: stalled"}"#)),
            child(&d, 7, Some(r#"{"kind":"native","reason":"static image","line":""}"#)),
        ];
        let gaps = finish_children(&d.join("t.retrace"), &kids);
        let got: Vec<(i32, &str)> = gaps.iter().map(|g| (g.pid, g.reason.as_str())).collect();
        assert_eq!(got, vec![
            (2, "retrace: unsupported: x"),
            (3, "no status was written: the child recorder did not finish"),
            (4, "its status file could not be read"),
            (5, "a child process of it was not fully recorded"),
            (6, "retrace: stalled"),
        ]);
        assert_eq!(gaps[0].line(), "retrace: child 2 (/p/2) was not fully recorded: retrace: unsupported: x");
        let mut names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert!(names.iter().all(|n| !n.contains("status")), "every child status is removed: {names:?}");
        assert!(names.contains(&"t.child-1.retrace".to_string()) && !names.iter().any(|n| n.ends_with(".partial")), "{names:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_partial_recorder_leaves_its_childrens_partials_and_a_final_one_renames_nested_ones_too() {
        let d = tmpdir("partial");
        let kids = [child(&d, 1, Some(r#"{"kind":"exit","code":0,"line":""}"#))];
        std::fs::write(d.join(".t.child-1.child-2.retrace.partial"), b"x").unwrap();
        let _ = finish_children(&d.join(".t.retrace.partial"), &kids);
        assert!(d.join(".t.child-1.retrace.partial").exists() && d.join(".t.child-1.child-2.retrace.partial").exists());
        assert!(!d.join(".t.child-1.status").exists(), "its status is read and removed all the same");
        let _ = finish_children(&d.join("t.retrace"), &kids);
        assert!(d.join("t.child-1.retrace").exists() && d.join("t.child-1.child-2.retrace").exists());
        assert!(!d.join(".t.child-1.retrace.partial").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_child_the_program_killed_is_no_gap_and_its_torn_recording_is_kept() {
        let d = tmpdir("killed");
        let mut kids = [child(&d, 1, None), child(&d, 2, None), child(&d, 3, Some(r#"{"kind":"wall","line":"w"}"#))];
        kids[0].killed = true;
        kids[2].killed = true;
        std::fs::write(d.join(".t.child-1.child-5.retrace.partial"), b"x").unwrap();
        let gaps = finish_children(&d.join("t.retrace"), &kids);
        let got: Vec<(i32, &str)> = gaps.iter().map(|g| (g.pid, g.reason.as_str())).collect();
        // The killed one with no status is torn and no gap; a killed one that still wrote a usable status is judged by it.
        assert_eq!(got, vec![(2, "no status was written: the child recorder did not finish"), (3, "w")]);
        // D9: the torn recording, and the one its own child left, are kept under their final names.
        let mut names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, vec!["t.child-1.child-5.retrace", "t.child-1.retrace", "t.child-2.retrace", "t.child-3.retrace"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A real child of this process that is still running: `finish_children` asks the host whether the pid is there.
    struct Running(std::process::Child);
    impl Running {
        fn sh(script: &str) -> Running { Running(std::process::Command::new("/bin/sh").args(["-c", script]).spawn().unwrap()) }
        fn pid(&self) -> i32 { self.0.id() as i32 }
    }
    impl Drop for Running { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }

    const STILL: &str = "it was still running when the program that started it ended";

    #[test]
    fn a_running_child_is_a_gap_of_a_plain_record_and_none_under_the_runner() {
        let d = tmpdir("running");
        let server = Running::sh("exec sleep 60");
        // Plain `record`: nothing ends it, so it is not fully recorded, and the reason says what is true.
        let kids = [child(&d, server.pid(), None)];
        let gaps = finish_children(&d.join("t.retrace"), &kids);
        assert_eq!(gaps.iter().map(|g| (g.pid, g.reason.as_str())).collect::<Vec<_>>(), vec![(server.pid(), STILL)]);
        // Under `retrace test` the recording is a `.partial`, and the runner kills what still runs: no gap.
        let kids = [child(&d, server.pid(), None)];
        std::fs::write(d.join(".t.retrace.partial"), b"x").unwrap();
        assert_eq!(finish_children(&d.join(".t.retrace.partial"), &kids), vec![]);
        // A child recorder under the runner knows it by the top recording's partial.
        let kids = [child(&d, server.pid(), None)];
        assert_eq!(finish_children(&d.join(".t.child-1.retrace.partial"), &kids), vec![]);
        // A wall it has already written is a wall, running or not.
        let kids = [child(&d, server.pid(), Some(r#"{"kind":"wall","line":"w"}"#))];
        assert_eq!(finish_children(&d.join(".t.retrace.partial"), &kids)[0].reason, "w");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_child_recorder_that_is_gone_with_no_status_is_a_gap_under_the_runner_too() {
        let d = tmpdir("gone");
        // Ended and not yet collected: the process id is still this one's, and it is not running.
        let mut dead = std::process::Command::new("/bin/sh").args(["-c", "exit 70"]).stdout(std::process::Stdio::piped()).spawn().unwrap();
        std::io::Read::read_to_end(&mut dead.stdout.take().unwrap(), &mut Vec::new()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        let kids = [child(&d, dead.id() as i32, None)];
        std::fs::write(d.join(".t.retrace.partial"), b"x").unwrap();
        let gaps = finish_children(&d.join(".t.retrace.partial"), &kids);
        assert_eq!(gaps.iter().map(|g| g.reason.as_str()).collect::<Vec<_>>(), vec!["no status was written: the child recorder did not finish"]);
        let _ = dead.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A child whose program has ended, whose recorder is still writing: its trace holds the ending and no status is there
    /// yet. Under the runner, which kills what still runs, `finish_children` waits for the status; a wall in it shows that it did.
    #[test]
    fn a_child_that_is_just_ending_is_waited_for_under_the_runner() {
        use retrace_trace::{Event, Regs, Writer};
        let d = tmpdir("ending");
        let status = d.join("late");
        let late = Running::sh(&format!("sleep 1; printf '{{\"kind\":\"wall\",\"line\":\"late\"}}' > '{}'", status.display()));
        let mut kid = child(&d, late.pid(), None);
        kid.status = status.clone();
        let mut w = Writer::create(&kid.trace).unwrap();
        w.append(&Event::Snapshot { regs: Regs { x: [0; 31], pc: 0, sp_el0: 0, cpsr: 0 }, mem: vec![] }).unwrap();
        w.append(&Event::Exit { code: 0, thread: 0 }).unwrap();
        drop(w);
        std::fs::write(d.join(".t.retrace.partial"), b"x").unwrap();
        let gaps = finish_children(&d.join(".t.retrace.partial"), &[kid]);
        assert_eq!(gaps.iter().map(|g| g.reason.as_str()).collect::<Vec<_>>(), vec!["late"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A server left running never reads what the programs it started wrote: a wall of one of them is a gap all the same.
    #[test]
    fn a_wall_under_a_child_that_is_left_running_is_a_gap() {
        let d = tmpdir("under");
        let server = Running::sh("exec sleep 60");
        let kids = [child(&d, server.pid(), None)];
        std::fs::write(d.join(".t.retrace.partial"), b"x").unwrap();
        std::fs::write(d.join(format!(".t.child-{}.child-999999.status", server.pid())), r#"{"kind":"wall","line":"w"}"#).unwrap();
        std::fs::write(d.join(format!(".t.child-{}.child-999999.retrace.partial", server.pid())), b"x").unwrap();
        let gaps = finish_children(&d.join(".t.retrace.partial"), &kids);
        assert_eq!(gaps.iter().map(|g| g.reason.as_str()).collect::<Vec<_>>(), vec!["a child process of it was not fully recorded"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_plain_record_leaves_no_status_of_a_childs_children() {
        let d = tmpdir("nested-status");
        let kids = [child(&d, 999_001, Some(r#"{"kind":"exit","code":0,"line":""}"#))];
        std::fs::write(d.join(".t.child-999001.child-999002.status"), r#"{"kind":"exit","code":0,"line":""}"#).unwrap();
        std::fs::write(d.join(".t.child-999001.child-999002.status.tmp"), b"x").unwrap();
        assert_eq!(finish_children(&d.join("t.retrace"), &kids), vec![]);
        let mut names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, vec!["t.child-999001.retrace"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_status_lists_the_gaps_only_when_there_are_some() {
        let out = retrace_core::Outcome::Exit { code: 0 };
        assert_eq!(crate::status_json(&out, &[], 0, &[]), r#"{"kind":"exit","code":0,"line":""}"#);
        let g = [Gap { pid: 7, program: "/p".into(), reason: "r\"q".into() }];
        assert_eq!(crate::status_json(&out, &g, 0, &[]),
            r#"{"kind":"exit","code":0,"line":"","children_incomplete":[{"pid":7,"program":"/p","line":"r\"q"}]}"#);
        let parsed = crate::runner::parse_status(&crate::status_json(&out, &g, 0, &[])).unwrap();
        assert!(parsed.children_incomplete && parsed.code == Some(0));
    }

    /// The state letter `ps` gives a process: `T` is stopped.
    fn state_of(pid: i32) -> String {
        let o = std::process::Command::new("ps").args(["-o", "state=", "-p", &pid.to_string()]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    /// A child recorder ends while the run goes on: what it leaves running (a daemon the test is about to talk to) must go
    /// on. Only the run's own recorder, at the run's end, holds anything.
    #[test]
    fn only_the_runs_own_recorder_stops_what_still_runs() {
        let d = tmpdir("hold");
        std::fs::write(d.join(".t.retrace.partial"), b"x").unwrap();
        let daemon = Running::sh("exec sleep 60");
        assert_eq!(finish_children(&d.join(".t.child-1.retrace.partial"), &[child(&d, daemon.pid(), None)]), vec![]);
        assert!(!state_of(daemon.pid()).starts_with('T'), "a child recorder stopped it: {}", state_of(daemon.pid()));
        assert_eq!(finish_children(&d.join(".t.retrace.partial"), &[child(&d, daemon.pid(), None)]), vec![]);
        assert!(state_of(daemon.pid()).starts_with('T'), "the run's own recorder holds it: {}", state_of(daemon.pid()));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The program in the middle ended well, and what it left running walled afterwards: still a gap.
    #[test]
    fn a_wall_under_a_child_that_has_ended_is_a_gap_under_the_runner() {
        let d = tmpdir("under-ended");
        let kids = [child(&d, 999_001, Some(r#"{"kind":"exit","code":0,"line":""}"#))];
        std::fs::write(d.join(".t.retrace.partial"), b"x").unwrap();
        std::fs::write(d.join(".t.child-999001.child-999002.status"), r#"{"kind":"wall","line":"w"}"#).unwrap();
        std::fs::write(d.join(".t.child-999001.child-999002.retrace.partial"), b"x").unwrap();
        let gaps = finish_children(&d.join(".t.retrace.partial"), &kids);
        assert_eq!(gaps.iter().map(|g| g.reason.as_str()).collect::<Vec<_>>(), vec!["a child process of it was not fully recorded"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_recorder_knows_when_its_status_has_no_reader_left() {
        let d = tmpdir("orphaned");
        let partial = |n: &str| d.join(format!(".{n}.retrace.partial"));
        let (child, under) = (partial("t.child-1"), partial("t.child-1.child-2"));
        std::fs::write(&child, b"x").unwrap();
        std::fs::write(&under, b"x").unwrap();
        assert!(!orphaned(&child, 4321) && !orphaned(&under, 4321));
        assert!(orphaned(&child, 1), "its parent is gone");
        // Under `retrace test` the runner removes the statuses, and the run's recorder still reads them after a
        // recorder's parent has ended: they stay.
        std::fs::write(d.join(".t.retrace.partial"), b"x").unwrap();
        assert!(!orphaned(&under, 1) && !orphaned(&child, 1));
        std::fs::remove_file(d.join(".t.retrace.partial")).unwrap();
        // The recording above it has been given its kept name.
        std::fs::remove_file(&child).unwrap();
        assert!(orphaned(&child, 4321) && orphaned(&under, 4321));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_native_status_names_the_kind_and_the_reason() {
        assert_eq!(native_status("static image"), r#"{"kind":"native","reason":"static image","line":""}"#);
    }
}
