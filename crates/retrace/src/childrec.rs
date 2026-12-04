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
    if let Some(f) = status { crate::write_status(f, outcome, gaps, 0, &[]); }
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

/// At a recording's end (R2, R3): read each child's status and remove the status files; a child whose status is
/// a wall, a stall, an incomplete recording, missing or unreadable, or that itself reports a child not fully
/// recorded, is a `Gap`. Then, unless this recording's own trace is a `.partial` (the runner's, or a child
/// recorder's, which leave their children's partials for whoever keeps them), each child's partial trace, and its
/// own children's, is renamed to its final name `X.child-<pid>….retrace`.
pub fn finish_children(out: &Path, children: &[retrace_core::RecordedChild]) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let stem = children_stem(out);
    let (dir, name) = (stem.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf(),
        stem.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    // Children the program killed whose recording the signal tore: removed, not a gap (final review I3).
    let mut torn: Vec<i32> = Vec::new();
    for c in children {
        let text = std::fs::read_to_string(&c.status).ok();
        let why = match (&text, text.as_deref().and_then(crate::runner::parse_status)) {
            (None, _) => Some("no status was written: the child recorder did not finish".to_string()),
            (Some(_), None) => Some("its status file could not be read".to_string()),
            (_, Some(s)) if matches!(s.kind.as_str(), "wall" | "stall" | "incomplete") =>
                Some(if s.line.is_empty() { s.kind.clone() } else { s.line.clone() }),
            (_, Some(s)) if s.children_incomplete => Some("a child process of it was not fully recorded".to_string()),
            _ => None,
        };
        let usable = text.as_deref().and_then(crate::runner::parse_status).is_some();
        if c.killed && !usable {
            torn.push(c.pid);
        } else if let Some(reason) = why { gaps.push(Gap { pid: c.pid, program: c.program.clone(), reason }); }
        for f in [c.status.clone(), PathBuf::from(format!("{}.tmp", c.status.display()))] {
            if let Err(e) = std::fs::remove_file(&f) { if e.kind() != std::io::ErrorKind::NotFound { note(&format!("cannot remove {}: {e}", f.display())); } }
        }
    }
    for pid in &torn {
        let prefix = format!(".{name}.child-{pid}.");
        for e in std::fs::read_dir(&dir).into_iter().flatten().filter_map(|e| e.ok()) {
            if e.file_name().to_string_lossy().starts_with(&prefix) { let _ = std::fs::remove_file(e.path()); }
        }
    }
    if !out.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".partial")) {
        let dir = dir.as_path();
        for c in children {
            let prefix = format!(".{name}.child-{}.", c.pid);
            let Ok(rd) = std::fs::read_dir(dir) else { continue };
            for e in rd.filter_map(|e| e.ok()) {
                let n = e.file_name().to_string_lossy().into_owned();
                if let Some(kept) = n.strip_prefix('.').filter(|_| n.starts_with(&prefix)).and_then(|k| k.strip_suffix(".partial")) {
                    if kept.ends_with(".retrace") {
                        if let Err(err) = std::fs::rename(e.path(), dir.join(kept)) { note(&format!("cannot keep {}: {err}", e.path().display())); }
                    }
                }
            }
        }
    }
    gaps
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
    fn a_child_the_program_killed_is_no_gap_and_its_torn_recording_goes() {
        let d = tmpdir("killed");
        let mut kids = [child(&d, 1, None), child(&d, 2, None), child(&d, 3, Some(r#"{"kind":"wall","line":"w"}"#))];
        kids[0].killed = true;
        kids[2].killed = true;
        std::fs::write(d.join(".t.child-1.child-5.retrace.partial"), b"x").unwrap();
        let gaps = finish_children(&d.join("t.retrace"), &kids);
        let got: Vec<(i32, &str)> = gaps.iter().map(|g| (g.pid, g.reason.as_str())).collect();
        // The killed one with no status is torn and dropped; a killed one that still wrote a usable status is judged by it.
        assert_eq!(got, vec![(2, "no status was written: the child recorder did not finish"), (3, "w")]);
        let names: Vec<String> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(!names.iter().any(|n| n.contains("child-1")), "{names:?}");
        assert!(names.contains(&"t.child-2.retrace".to_string()) && names.contains(&"t.child-3.retrace".to_string()), "{names:?}");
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

    #[test]
    fn a_native_status_names_the_kind_and_the_reason() {
        assert_eq!(native_status("static image"), r#"{"kind":"native","reason":"static image","line":""}"#);
    }
}
