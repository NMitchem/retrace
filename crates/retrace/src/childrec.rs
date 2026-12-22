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

fn say(msg: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "retrace: {msg}");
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

/// What the recorder knows of its own end.
pub struct End {
    /// The pid of the `retrace test` that started this recorder (`RETRACE_RUNNER`).
    pub runner: Option<i32>,
    /// The recorded program has its ending: it exited, crashed or was killed by a signal.
    pub program_ended: bool,
}

/// What a child's trace holds, from its records' headers.
#[derive(Debug, PartialEq, Eq)]
pub enum Shape {
    /// No whole record.
    Empty,
    /// Records, and no ending.
    Open,
    /// An ending without the final snapshot after it.
    Cut,
    /// An ending and its snapshot.
    Whole,
}

pub fn shape(trace: &Path) -> Shape { records(trace).map_or(Shape::Empty, |r| r.0) }

/// Cut a trace with an `Exit` and no final snapshot back to just before the `Exit`: what is left is a sound recording
/// without an ending. A crash or a fatal signal is never cut out: it is what the user needs to hear of.
fn cut_back(trace: &Path) {
    let Ok((Shape::Cut, Some((at, EXIT)))) = records(trace) else { return };
    if let Err(e) = std::fs::OpenOptions::new().write(true).open(trace).and_then(|f| f.set_len(at)) {
        note(&format!("cannot cut {}: {e}", trace.display()));
    }
}

/// The variant tags an event's bytes begin with (bincode, `retrace_trace::Event`'s order), pinned against the writer's
/// own by `a_traces_shape_is_read_from_its_records`.
const SNAPSHOT: u32 = 0;
const EXIT: u32 = 2;
const CRASH: u32 = 3;
const SIGNAL: u32 = 4;
const ENDINGS: [u32; 3] = [EXIT, CRASH, SIGNAL];

/// `shape`, reading each record's header and tag and passing over its body: a final snapshot is all of the program's
/// memory. A record the file does not hold whole is not one, as `Reader` drops it. With it, where the first ending's
/// record begins, and that record's tag.
fn records(trace: &Path) -> std::io::Result<(Shape, Option<(u64, u32)>)> {
    use std::io::Read;
    let mut f = std::io::BufReader::new(std::fs::File::open(trace)?);
    let len = f.get_ref().metadata()?.len();
    // The magic, then the host record: a `u32` length, a CRC and the body.
    let mut head = [0u8; 12];
    f.read_exact(&mut head)?;
    if head[..4] != retrace_trace::TRACE_MAGIC { return Ok((Shape::Empty, None)); }
    let mut at = 12 + u64::from(u32::from_le_bytes([head[4], head[5], head[6], head[7]]));
    // Where the reader is, so that moving on stays within its buffer.
    let mut pos = 12;
    let (mut last, mut ending) = (None, None);
    loop {
        // An event: a `u64` length, a CRC and the body.
        let mut record = [0u8; 16];
        if at + 16 > len { break; }
        f.seek_relative(at as i64 - pos as i64)?;
        f.read_exact(&mut record)?;
        pos = at + 16;
        let body = u64::from_le_bytes(record[..8].try_into().expect("8 bytes"));
        if body < 4 || body > len - at - retrace_trace::FRAME_HEADER_LEN as u64 { break; }
        let tag = u32::from_le_bytes(record[12..].try_into().expect("4 bytes"));
        if ending.is_none() && ENDINGS.contains(&tag) { ending = Some((at, tag)); }
        last = Some(tag);
        at += retrace_trace::FRAME_HEADER_LEN as u64 + body;
    }
    let shape = match last {
        None => Shape::Empty,
        Some(_) if ending.is_none() => Shape::Open,
        Some(SNAPSHOT) => Shape::Whole,
        Some(_) => Shape::Cut,
    };
    Ok((shape, ending))
}

/// Why a child its program killed, whose recording has a crash or a fatal signal and no final snapshot, is not kept.
fn cut_reason(trace: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok((_, Some((at, tag)))) = records(trace) else { return None };
    // The signal's number in the event's bytes: after the tag, and in a crash after `pc`, `esr` and `far` too.
    let (what, before) = match tag { CRASH => ("crash", 4 + 3 * 8), SIGNAL => ("fatal signal", 4), _ => return None };
    let mut f = std::fs::File::open(trace).ok()?;
    f.seek(SeekFrom::Start(at + retrace_trace::FRAME_HEADER_LEN as u64 + before)).ok()?;
    let mut sig = [0; 8];
    f.read_exact(&mut sig).ok()?;
    Some(format!("it was killed while its {what} ({}) was being recorded", retrace_arch::signal_name(u64::from_le_bytes(sig))))
}

/// The status of a child recorder that could not write its recording: it says so, so that a recording cut short by a
/// failed write is not taken for one its program's `kill` cut short.
pub fn failed_status(why: &str) -> String {
    J::Obj(vec![("kind", J::Str("incomplete".into())), ("line", J::Str(format!("cannot write the trace: {why}")))]).render()
}

/// Whether a child's trace is one to keep: it has a record to open, and no ending without the snapshot that follows it.
pub fn keepable(trace: &Path) -> bool { matches!(shape(trace), Shape::Open | Shape::Whole) }

/// The reason of a child that a plain recording leaves running.
const STILL_RUNNING: &str = "it was still running when the program that started it ended";
/// The same where that program has no ending (it stopped at a wall).
const STILL_RUNNING_AT_STOP: &str = "it was still running when the recording of the program that started it ended";
/// The reason of a child whose only fault is below it: a program it started, or one below that, was still running.
const STILL_BELOW: &str = "a child process of it was still running";
const NOT_BELOW: &str = "a child process of it was not fully recorded";
const CUT_OFF: &str = "its recording was cut off before its final snapshot";
/// How many `TICK`s a killed recorder that is still writing its end is given to be gone: 30 s.
const DYING_TICKS: u32 = 3000;

/// Whether a reason in a child's status says only that something was still running.
pub fn only_still_running(reason: &str) -> bool {
    [STILL_RUNNING, STILL_RUNNING_AT_STOP, STILL_BELOW].contains(&reason)
}
const TICK: std::time::Duration = std::time::Duration::from_millis(10);

/// The directory and the name its children's files extend, for a recording at `out`.
fn family_stem(out: &Path) -> (PathBuf, String) {
    let stem = children_stem(out);
    (stem.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf(),
        stem.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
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

/// Whether the `retrace test` that started this recorder is still its parent: it is then what will kill the group.
fn parent_is(runner: Option<i32>) -> bool {
    // SAFETY: getppid(2) only reads.
    runner.is_some_and(|r| r == unsafe { libc::getppid() })
}

/// At the end of a run of `retrace test`, stop the recorder `pid` where it is, so that the runner's kill cannot tear its
/// recording in the middle of its end. One whose trace already has its ending is writing the last of it: it is let go on,
/// and waited for until its status is there or it is gone. The runner's budget bounds that. Nothing is stopped unless
/// the runner is this recorder's parent.
///
/// A recorder left stopped does not outlive the run. The runner kills the group. When this recorder has exited before
/// that, the group is orphaned, and macOS sends its stopped members SIGHUP and SIGCONT: a child recorder leaves SIGHUP
/// at its default and dies of it (one that ignored it would run on until the runner's SIGKILL).
///
/// A recorder that died below a server left running, leaving no ending and no status, is not looked for: the server's
/// recording is good and the words on the other one are true, so it does not cost the run.
fn hold(pid: i32, trace: &Path, status: &Path, runner: Option<i32>, mut gone: impl FnMut() -> bool) {
    if !in_our_group(pid) || !parent_is(runner) { return; }
    // SAFETY: kill(2) of a process of this run's own group.
    unsafe { libc::kill(pid, libc::SIGSTOP); }
    if status.exists() || !matches!(shape(trace), Shape::Cut | Shape::Whole) { return; }
    // SAFETY: as above.
    unsafe { libc::kill(pid, libc::SIGCONT); }
    while !status.exists() && !gone() && parent_is(runner) { std::thread::sleep(TICK); }
}

/// The recordings that the programs a child started have under way (`.<name>.child-<pid>.child-….retrace.partial`),
/// each with its recorder's pid and status file, in the order of their names (which is not the order of their depth;
/// nothing depends on it).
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

/// What is said of the recording of `under`, a program that the server `server` started, when its crash or fatal
/// signal was torn.
fn torn_below_line(trace: &Path, under: i32, server: i32, program: &str) -> Option<String> {
    let why = cut_reason(trace).filter(|_| shape(trace) == Shape::Cut)?;
    let name = Path::new(program).file_name().map_or_else(|| program.into(), |n| n.to_string_lossy());
    Some(format!("child {under} of child {server} ({name}) was {}; its recording is not kept", why.strip_prefix("it was ").unwrap_or(&why)))
}

/// Why a status says its recording is not the whole run.
fn not_whole(s: &crate::runner::Status) -> Option<String> {
    match s.kind.as_str() {
        "wall" | "stall" | "incomplete" => Some(if s.line.is_empty() { s.kind.clone() } else { s.line.clone() }),
        _ if s.children_incomplete && s.only_still_running => Some(STILL_BELOW.to_string()),
        _ if s.children_incomplete => Some(NOT_BELOW.to_string()),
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
/// recorded, or whose trace has an ending without its final snapshot, is a `Gap`. A child the program killed (M66, D9)
/// whose recorder left no status is no gap: its recording ends where the signal tore it, and is kept like any other (one
/// torn in the snapshot after its exit, cut back to before the exit). So,
/// at the end of a run of `retrace test`, is a child that is still running: the runner ends it, and its recording ends
/// there. Elsewhere that child is a gap (the run's recorder under the runner counts for nothing what a child recorder
/// below it said was only still running). Then, unless this recording's own trace is a `.partial` (the runner's, or a
/// child recorder's, which leave their children's partials for whoever keeps them), each child's partial trace, and its
/// own children's, is renamed to its final name `X.child-<pid>….retrace` (one that cannot be opened whole and will not be
/// written again is removed), and the status files of its children's children are removed.
pub fn finish_children(out: &Path, children: &[retrace_core::RecordedChild], end: End) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let (dir, name) = family_stem(out);
    let keep = !out.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".partial"));
    let last = parent_is(end.runner);
    let mut there = Vec::new();
    for c in children {
        // Asked before the status is read: a recorder that has ended has written whatever it was going to.
        let mut running = still_running(c.pid);
        if running && last {
            hold(c.pid, &c.trace, &c.status, end.runner, || !still_running(c.pid));
            running = still_running(c.pid);
        }
        // A `kill` that the program did not wait for may not have landed yet.
        if running && c.killed && shape(&c.trace) == Shape::Cut {
            for _ in 0..DYING_TICKS {
                if c.status.exists() || !still_running(c.pid) { break; }
                std::thread::sleep(TICK);
            }
            running = still_running(c.pid);
        }
        let ends_with_the_run = running && last && in_our_group(c.pid);
        // What it had started may be under way too, whether or not it has ended; nothing has read how those end.
        let mut under = false;
        if last {
            for (pid, trace, status) in below(&dir, &name, c.pid) {
                hold(pid, &trace, &status, end.runner, || !in_our_group(pid));
                under |= status_at(&status).1.as_ref().and_then(not_whole).is_some_and(|r| !only_still_running(&r));
                if !in_our_group(pid) && shape(&trace) == Shape::Cut {
                    // Below a server left running, one it killed (or that died) in its final snapshot costs the run
                    // nothing: an exit is cut back, and a crash's file is not one the runner keeps.
                    if !ends_with_the_run {
                        under = true;
                    } else if !status.exists() {
                        cut_back(&trace);
                        // What is still cut is a crash, which is not kept. It costs the run nothing, so this says it.
                        if let Some(l) = torn_below_line(&trace, pid, c.pid, &c.program) { say(&l); }
                    }
                }
            }
        }
        let under = || under.then(|| NOT_BELOW.to_string());
        let (written, status) = status_at(&c.status);
        // The runner tells a child whose file does not open from a test that started none, so a child ended before its
        // recorder had made a file is given an empty one.
        if last && !written && !c.trace.exists() {
            if let Err(e) = std::fs::File::create(&c.trace) { note(&format!("cannot create {}: {e}", c.trace.display())); }
        }
        let why = match (written, &status) {
            (false, _) if ends_with_the_run => under(),
            (false, _) if running => Some(if end.program_ended { STILL_RUNNING } else { STILL_RUNNING_AT_STOP }.to_string()),
            (false, _) => Some("no status was written: the child recorder did not finish".to_string()),
            (true, None) => Some("its status file could not be read".to_string()),
            (true, Some(s)) => not_whole(s).filter(|r| !(last && only_still_running(r))).or_else(under),
        };
        // A child the program killed, whose recording the signal tore, is not a gap (final review I3), and since
        // M66 (D9) its recording is kept: it is a whole run that natively ended by the signal, and `debug` opens it.
        let torn_by_parent = c.killed && status.is_none();
        // A program that had ended by itself may be writing its final snapshot when its parent's `kill` lands, which is
        // a far longer write than the parent takes to go on: what was written up to the ending is kept, and reads as
        // killed. Only an exit: a crash stays in the file and makes it a gap that names the crash. A recorder that failed
        // says so in its status, and one nothing killed stays a gap.
        if torn_by_parent && !written && !running { cut_back(&c.trace); }
        // However it came about, a recording with an ending and no final snapshot replays to a divergence. A recorder
        // writes its status last, so once that is there the file is final, though the recorder may not have exited.
        let cut = || ((written || !running) && shape(&c.trace) == Shape::Cut)
            .then(|| cut_reason(&c.trace).filter(|_| torn_by_parent).unwrap_or_else(|| CUT_OFF.to_string()));
        if let Some(reason) = why.filter(|_| !torn_by_parent).or_else(cut) {
            gaps.push(Gap { pid: c.pid, program: c.program.clone(), reason });
        }
        there.push(running);
    }
    // The names first and the statuses after: a recorder still going writes its status and then looks for its trace
    // (`orphaned`), so whichever of the two comes last removes the status.
    for (c, running) in children.iter().zip(there) {
        if keep {
            let prefix = format!(".{name}.child-{}.", c.pid);
            let entries: Vec<_> = std::fs::read_dir(&dir).into_iter().flatten().flatten().collect();
            for e in &entries {
                let n = e.file_name().to_string_lossy().into_owned();
                let Some(kept) = n.strip_prefix('.').filter(|_| n.starts_with(&prefix)).and_then(|k| k.strip_suffix(".partial")) else { continue };
                let Some(base) = kept.strip_suffix(".retrace") else { continue };
                let pid: i32 = base.rsplit_once(".child-").and_then(|(_, p)| p.parse().ok()).unwrap_or(0);
                if !at_work(pid) && !keepable(&e.path()) { remove(&e.path()); continue; }
                if let Err(err) = std::fs::rename(e.path(), dir.join(kept)) { note(&format!("cannot keep {}: {err}", e.path().display())); }
            }
            for e in &entries {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with(&prefix) && (n.ends_with(".status") || n.ends_with(".status.tmp")) { remove(&e.path()); }
            }
        }
        // The files of a child that is still there are its own, or whoever keeps this recording's.
        if keep || !running {
            remove(&c.status);
            remove(&PathBuf::from(format!("{}.tmp", c.status.display())));
        }
    }
    gaps
}

/// Whether a recorder is still there to write its trace: one that has ended is in no process group.
fn at_work(pid: i32) -> bool {
    // SAFETY: getpgid(2) only reads.
    pid > 0 && unsafe { libc::getpgid(pid) } >= 0
}

/// Whether nothing will read this child recorder's status: the recording that would have has renamed this recorder's
/// trace, or one above it, to the name it keeps; or this is a child of the recording's own recorder (`parent` is 1: it
/// is gone). Deeper, the run's recorder may still read it after the recorder in between has ended.
fn orphaned(trace: &Path, parent: i32) -> bool {
    if !trace.exists() { return true; }
    let (dir, name) = family_stem(trace);
    let above: Vec<usize> = name.match_indices(".child-").skip(1).map(|(at, _)| at).collect();
    (parent == 1 && above.is_empty()) || above.into_iter().any(|at| !dir.join(format!(".{}.retrace.partial", &name[..at])).exists())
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

    fn snapshot() -> retrace_trace::Event {
        retrace_trace::Event::Snapshot { regs: retrace_trace::Regs { x: [0; 31], pc: 0, sp_el0: 0, cpsr: 0 }, mem: vec![] }
    }
    /// A trace a child recorder made: its opening snapshot and then `events`.
    fn write_trace(path: &Path, events: &[retrace_trace::Event]) {
        let mut w = retrace_trace::Writer::create(path).unwrap();
        w.append(&snapshot()).unwrap();
        for e in events { w.append(e).unwrap(); }
    }

    /// A plain `record`, and the run's own recorder under `retrace test`, whose parent the runner is.
    fn plain() -> End { End { runner: None, program_ended: true } }
    fn run_end() -> End { End { runner: Some(unsafe { libc::getppid() }), program_ended: true } }

    fn child(d: &Path, pid: i32, status: Option<&str>) -> retrace_core::RecordedChild {
        let c = retrace_core::RecordedChild { pid, program: format!("/p/{pid}"),
            trace: d.join(format!(".t.child-{pid}.retrace.partial")), status: d.join(format!(".t.child-{pid}.status")), killed: false };
        write_trace(&c.trace, &[]);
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
        let gaps = finish_children(&d.join("t.retrace"), &kids, plain());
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
        write_trace(&d.join(".t.child-1.child-2.retrace.partial"), &[]);
        let _ = finish_children(&d.join(".t.retrace.partial"), &kids, plain());
        assert!(d.join(".t.child-1.retrace.partial").exists() && d.join(".t.child-1.child-2.retrace.partial").exists());
        assert!(!d.join(".t.child-1.status").exists(), "its status is read and removed all the same");
        let _ = finish_children(&d.join("t.retrace"), &kids, plain());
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
        write_trace(&d.join(".t.child-1.child-5.retrace.partial"), &[]);
        let gaps = finish_children(&d.join("t.retrace"), &kids, plain());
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
    const GONE: &str = "no status was written: the child recorder did not finish";
    const BELOW: &str = "a child process of it was not fully recorded";
    const CUT: &str = "its recording was cut off before its final snapshot";
    const EXITED: &str = r#"{"kind":"exit","code":0,"line":""}"#;

    fn exit() -> retrace_trace::Event { retrace_trace::Event::Exit { code: 0, thread: 0 } }
    fn reasons(gaps: &[Gap]) -> Vec<&str> { gaps.iter().map(|g| g.reason.as_str()).collect() }
    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
    /// The state letter `ps` gives a process: `T` is stopped.
    fn stopped(pid: i32) -> bool {
        let o = std::process::Command::new("ps").args(["-o", "state=", "-p", &pid.to_string()]).output().unwrap();
        String::from_utf8_lossy(&o.stdout).trim().starts_with('T')
    }
    /// The run's own recording under `retrace test`.
    fn run_partial(d: &Path) -> PathBuf { d.join(".t.retrace.partial") }
    /// The shell words that write `text` as the status.
    fn says(text: &str, status: &Path) -> String { format!("printf '{text}' > '{0}.tmp'; mv '{0}.tmp' '{0}'", status.display()) }

    /// A script that, a second on, appends the final snapshot to `trace` and writes `status`, and stays.
    /// `trace` is a shell word: a script may name it by its own pid.
    /// Every script here puts its status in place by a rename, as a recorder does, so that none is read half written.
    fn ends_well(d: &Path, trace: &str, status: &Path) -> String {
        let whole = d.join("whole");
        write_trace(&whole, &[exit(), snapshot()]);
        format!("sleep 1; cp '{}' {trace}; {}; exec sleep 60", whole.display(), says(EXITED, status))
    }

    #[test]
    fn a_running_child_is_a_gap_of_a_plain_record_and_none_under_the_runner() {
        let d = tmpdir("running");
        let server = Running::sh("exec sleep 60");
        let kids = [child(&d, server.pid(), None)];
        assert_eq!(reasons(&finish_children(&d.join("t.retrace"), &kids, plain())), vec![STILL]);
        // A program that stopped at a wall did not end: its recording did.
        let kids = [child(&d, server.pid(), None)];
        assert_eq!(reasons(&finish_children(&d.join("t.retrace"), &kids, End { runner: None, program_ended: false })),
            vec!["it was still running when the recording of the program that started it ended"]);
        let kids = [child(&d, server.pid(), None)];
        assert_eq!(finish_children(&run_partial(&d), &kids, run_end()), vec![]);
        // A wall it has already written is a wall, running or not.
        let kids = [child(&d, server.pid(), Some(r#"{"kind":"wall","line":"w"}"#))];
        assert_eq!(reasons(&finish_children(&run_partial(&d), &kids, run_end())), vec!["w"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Nothing is stopped unless the runner that will kill it is this recorder's parent, whatever the files are called.
    #[test]
    fn only_a_recorder_whose_parent_is_the_runner_stops_anything() {
        let d = tmpdir("hold");
        std::fs::write(run_partial(&d), b"x").unwrap();
        let daemon = Running::sh("exec sleep 60");
        for end in [plain(), End { runner: Some(1), program_ended: true }] {
            for out in [run_partial(&d), d.join(".t.child-1.retrace.partial")] {
                let kids = [child(&d, daemon.pid(), None)];
                assert_eq!(reasons(&finish_children(&out, &kids, End { ..end })), vec![STILL]);
                assert!(!stopped(daemon.pid()), "stopped under {}", out.display());
            }
        }
        assert_eq!(finish_children(&run_partial(&d), &[child(&d, daemon.pid(), None)], run_end()), vec![]);
        assert!(stopped(daemon.pid()), "the run's own recorder holds it");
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
        assert_eq!(reasons(&finish_children(&run_partial(&d), &kids, run_end())), vec![GONE]);
        let _ = dead.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_traces_shape_is_read_from_its_records() {
        use retrace_trace::Event;
        let d = tmpdir("shape");
        let p = d.join("t");
        assert_eq!(shape(&p), Shape::Empty, "no file");
        std::fs::write(&p, b"").unwrap();
        assert_eq!(shape(&p), Shape::Empty);
        write_trace(&p, &[]);
        let opening = std::fs::metadata(&p).unwrap().len();
        assert_eq!(shape(&p), Shape::Open);
        // Cut inside the opening snapshot: no whole record.
        std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(opening - 1).unwrap();
        assert_eq!(shape(&p), Shape::Empty);
        for ending in [exit(), Event::Crash { pc: 0, esr: 0, far: 0, sig: 11, thread: 0 }, Event::Signal { sig: 6, pc: 0, thread: 0 }] {
            write_trace(&p, std::slice::from_ref(&ending));
            assert_eq!(shape(&p), Shape::Cut, "{ending:?}");
            let cut = std::fs::metadata(&p).unwrap().len();
            write_trace(&p, &[ending.clone(), snapshot()]);
            assert_eq!(shape(&p), Shape::Whole, "{ending:?}");
            // The final snapshot torn, in its header or in its body.
            let whole = std::fs::metadata(&p).unwrap().len();
            for len in [whole - 1, cut + 5] {
                std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(len).unwrap();
                assert_eq!(shape(&p), Shape::Cut, "{ending:?} at {len}");
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The ways out of the wait for a child that is just ending: its status arrives and its recording is whole; its status
    /// arrives and says a wall; it is gone without a status; it is gone with a status and no final snapshot.
    #[test]
    fn a_child_that_is_just_ending_is_waited_for_under_the_runner() {
        let d = tmpdir("ending");
        let status = d.join("late");
        let kid = |script: &str| {
            let _ = std::fs::remove_file(&status);
            let late = Running::sh(script);
            let mut c = child(&d, late.pid(), None);
            c.status = status.clone();
            write_trace(&c.trace, &[exit()]);
            (late, c)
        };
        let out = run_partial(&d);
        let trace = |pid: i32| d.join(format!(".t.child-{pid}.retrace.partial"));
        let script = ends_well(&d, &format!("\"{}/.t.child-$$.retrace.partial\"", d.display()), &status);
        let (late, c) = kid(&script);
        assert_eq!(finish_children(&out, &[c], run_end()), vec![]);
        assert_eq!(shape(&trace(late.pid())), Shape::Whole, "it was let finish");
        let (_late, c) = kid(&format!("sleep 1; {}; exec sleep 60", says(r#"{"kind":"wall","line":"late"}"#, &status)));
        assert_eq!(reasons(&finish_children(&out, &[c], run_end())), vec!["late"]);
        let (_late, c) = kid("sleep 1; exit 2");
        assert_eq!(reasons(&finish_children(&out, &[c], run_end())), vec![GONE]);
        let (_late, c) = kid(&format!("sleep 1; {}", says(EXITED, &status)));
        assert_eq!(reasons(&finish_children(&out, &[c], run_end())), vec![CUT]);
        // One that has written its status and has not exited: the file is final already.
        let (_late, c) = kid(&format!("sleep 1; {}; exec sleep 60", says(EXITED, &status)));
        assert_eq!(reasons(&finish_children(&out, &[c], run_end())), vec![CUT]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The same below a child that has ended, and a status that is there already: nothing to wait for, so it stays held.
    #[test]
    fn what_a_child_started_is_waited_for_too() {
        let d = tmpdir("ending-below");
        let out = run_partial(&d);
        let parent = || [child(&d, 999_001, Some(EXITED))];
        let files = |pid: i32| (d.join(format!(".t.child-999001.child-{pid}.retrace.partial")), d.join(format!(".t.child-999001.child-{pid}.status")));
        let under = |script: &dyn Fn(&Path, &Path) -> String| {
            // Named by the pid, so the files are made once it is known; the script sleeps first.
            let gate = d.join("go");
            let _ = std::fs::remove_file(&gate);
            let pid_of_next = Running::sh(&format!("while [ ! -s '{0}' ]; do sleep 0.1; done; exec /bin/sh '{0}'", gate.display()));
            let (trace, status) = files(pid_of_next.pid());
            write_trace(&trace, &[exit()]);
            std::fs::write(d.join("go.tmp"), script(&trace, &status)).unwrap();
            std::fs::rename(d.join("go.tmp"), &gate).unwrap();
            (pid_of_next, trace, status)
        };
        let clear = |t: &Path, s: &Path| { let _ = std::fs::remove_file(t); let _ = std::fs::remove_file(s); };
        let (_g, trace, status) = under(&|t, s| ends_well(&d, &format!("'{}'", t.display()), s));
        assert_eq!(finish_children(&out, &parent(), run_end()), vec![]);
        assert_eq!(shape(&trace), Shape::Whole);
        clear(&trace, &status);
        let (_g, trace, status) = under(&|_, _| "sleep 1; exit 2".into());
        assert_eq!(reasons(&finish_children(&out, &parent(), run_end())), vec![BELOW]);
        clear(&trace, &status);
        let (g, trace, status) = under(&|_, _| "exec sleep 60".into());
        std::fs::write(&status, EXITED).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let _ = finish_children(&out, &parent(), run_end());
        assert!(stopped(g.pid()));
        clear(&trace, &status);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A server left running never reads what the programs it started wrote: a wall of one of them is a gap all the same,
    /// and so is one below a child that had ended. A recorder gone without an ending costs nothing.
    #[test]
    fn a_wall_below_a_child_is_a_gap_under_the_runner() {
        let d = tmpdir("under");
        let server = Running::sh("exec sleep 60");
        for (pid, status) in [(server.pid(), None), (999_001, Some(EXITED))] {
            let kids = [child(&d, pid, status)];
            let under = d.join(format!(".t.child-{pid}.child-999999.status"));
            write_trace(&d.join(format!(".t.child-{pid}.child-999999.retrace.partial")), &[]);
            assert_eq!(finish_children(&run_partial(&d), &kids, run_end()), vec![], "gone, no status, no ending");
            let kids = [child(&d, pid, status)];
            std::fs::write(&under, r#"{"kind":"wall","line":"w"}"#).unwrap();
            assert_eq!(reasons(&finish_children(&run_partial(&d), &kids, run_end())), vec![BELOW]);
            let _ = std::fs::remove_file(&under);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A child recorder has no runner, so what it leaves running it calls still running; the run's own recorder, which
    /// does, counts that for nothing. A plain record says it.
    #[test]
    fn what_was_only_still_running_below_a_child_is_no_gap_under_the_runner() {
        let d = tmpdir("still-below");
        let status = |lines: &[&str]| crate::status_json(&retrace_core::Outcome::Exit { code: 0 },
            &lines.iter().map(|l| Gap { pid: 9, program: "p".into(), reason: l.to_string() }).collect::<Vec<_>>(), 0, &[]);
        let only = status(&[STILL, "a child process of it was still running"]);
        assert_eq!(finish_children(&run_partial(&d), &[child(&d, 999_001, Some(&only))], run_end()), vec![]);
        assert_eq!(reasons(&finish_children(&d.join("t.retrace"), &[child(&d, 999_001, Some(&only))], plain())),
            vec!["a child process of it was still running"]);
        let mixed = status(&[STILL, "retrace: unsupported: x"]);
        assert_eq!(reasons(&finish_children(&run_partial(&d), &[child(&d, 999_001, Some(&mixed))], run_end())), vec![BELOW]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An ending without its final snapshot is never kept, nor is a trace with no readable record.
    #[test]
    fn a_trace_that_cannot_be_opened_whole_is_not_kept() {
        let d = tmpdir("unkept");
        let kids = [child(&d, 999_001, None), child(&d, 999_002, None), child(&d, 999_003, None)];
        write_trace(&kids[0].trace, &[exit()]);
        std::fs::write(&kids[1].trace, b"RT").unwrap();
        let gaps = finish_children(&d.join("t.retrace"), &kids, plain());
        assert_eq!(reasons(&gaps), vec![GONE, GONE, GONE]);
        assert_eq!(names(&d), vec!["t.child-999003.retrace"]);
        assert!(keepable(&d.join("t.child-999003.retrace")));
        write_trace(&d.join("x"), &[exit()]);
        assert!(!keepable(&d.join("x")) && !keepable(&d.join("none")));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A server that has ended by itself is writing its final snapshot when the test's guard kills it: what is left of
    /// the file up to its ending is a sound recording, and is kept. A recorder that says it could not write stays a gap.
    #[test]
    fn a_child_killed_in_its_final_snapshot_is_kept_without_its_ending() {
        let d = tmpdir("killed-ending");
        let cut = |pid: i32, status: Option<&str>, killed: bool| {
            let mut c = child(&d, pid, status);
            c.killed = killed;
            write_trace(&c.trace, &[]);
            let before = std::fs::metadata(&c.trace).unwrap().len();
            write_trace(&c.trace, &[exit(), snapshot()]);
            let whole = std::fs::metadata(&c.trace).unwrap().len();
            std::fs::OpenOptions::new().write(true).open(&c.trace).unwrap().set_len(whole - 1).unwrap();
            (c, before)
        };
        let (c, before) = cut(999_001, None, true);
        assert_eq!(finish_children(&d.join("t.retrace"), &[c], plain()), vec![]);
        let kept = d.join("t.child-999001.retrace");
        assert_eq!((std::fs::metadata(&kept).unwrap().len(), shape(&kept)), (before, Shape::Open));
        // Its recorder could not write, and the program killed what was left of it.
        let (c, _) = cut(999_002, Some(&failed_status("No space left on device")), true);
        assert_eq!(reasons(&finish_children(&d.join("t.retrace"), &[c], plain())),
            vec!["cannot write the trace: No space left on device"]);
        // Not killed: its recorder died in the middle of its end.
        let (c, _) = cut(999_003, None, false);
        assert_eq!(reasons(&finish_children(&d.join("t.retrace"), &[c], plain())), vec![GONE]);
        assert!(!d.join("t.child-999002.retrace").exists() && !d.join("t.child-999003.retrace").exists(), "{:?}", names(&d));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Only an exit is cut out: a crash or a fatal signal is what the user needs to hear of.
    #[test]
    fn a_child_killed_while_its_crash_was_being_recorded_is_a_gap_that_names_it() {
        use retrace_trace::Event;
        let d = tmpdir("killed-crash");
        for (pid, ending, reason) in [
            (999_001, Event::Crash { pc: 0, esr: 0, far: 0, sig: 11, thread: 0 }, "it was killed while its crash (SIGSEGV) was being recorded"),
            (999_002, Event::Signal { sig: 6, pc: 0, thread: 0 }, "it was killed while its fatal signal (SIGABRT) was being recorded"),
        ] {
            let mut kids = [child(&d, pid, None)];
            kids[0].killed = true;
            write_trace(&kids[0].trace, &[ending]);
            assert_eq!(reasons(&finish_children(&d.join("t.retrace"), &kids, plain())), vec![reason]);
            assert!(!d.join(format!("t.child-{pid}.retrace")).exists(), "{:?}", names(&d));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The program killed it and went on without waiting: the kill has not landed when the recording ends.
    #[test]
    fn a_kill_the_program_did_not_wait_for_is_waited_for() {
        let d = tmpdir("unwaited");
        for (out, end) in [(d.join("t.retrace"), plain()), (run_partial(&d), run_end())] {
            let dying = Running::sh("sleep 1; exit 137");
            let mut kids = [child(&d, dying.pid(), None)];
            kids[0].killed = true;
            write_trace(&kids[0].trace, &[exit()]);
            std::fs::write(run_partial(&d), b"x").unwrap();
            assert_eq!(finish_children(&out, &kids, end), vec![]);
            let trace = if kids[0].trace.exists() { kids[0].trace.clone() } else { d.join(format!("t.child-{}.retrace", dying.pid())) };
            assert_eq!(shape(&trace), Shape::Open, "{:?}", names(&d));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A program that a server left running had killed, or that died below it, in its final snapshot: it costs the run
    /// nothing. An exit is cut back; a crash is left as it is, which `keepable` refuses.
    #[test]
    fn a_torn_ending_below_a_server_left_running_does_not_cost_the_run() {
        use retrace_trace::Event;
        let d = tmpdir("torn-below");
        let server = Running::sh("exec sleep 60");
        for (under, ending, shape_after) in [(999_002, exit(), Shape::Open),
            (999_003, Event::Crash { pc: 0, esr: 0, far: 0, sig: 11, thread: 0 }, Shape::Cut)]
        {
            let trace = d.join(format!(".t.child-{}.child-{under}.retrace.partial", server.pid()));
            write_trace(&trace, &[ending]);
            assert_eq!(finish_children(&run_partial(&d), &[child(&d, server.pid(), None)], run_end()), vec![]);
            assert_eq!(shape(&trace), shape_after);
            let _ = std::fs::remove_file(&trace);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The runner tells a child file that does not open from no child at all, so a child ended before its recorder had
    /// made its file is given an empty one.
    #[test]
    fn a_child_ended_before_it_had_a_file_leaves_one_that_is_not_kept() {
        let d = tmpdir("nofile");
        let server = Running::sh("exec sleep 60");
        let kids = [child(&d, server.pid(), None)];
        std::fs::remove_file(&kids[0].trace).unwrap();
        assert_eq!(finish_children(&run_partial(&d), &kids, run_end()), vec![]);
        assert!(kids[0].trace.exists() && !keepable(&kids[0].trace));
        // And one that the program killed and collected.
        let mut kids = [child(&d, 999_001, None)];
        kids[0].killed = true;
        std::fs::remove_file(&kids[0].trace).unwrap();
        assert_eq!(finish_children(&run_partial(&d), &kids, run_end()), vec![]);
        assert!(kids[0].trace.exists() && !keepable(&kids[0].trace), "{:?}", names(&d));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A crash torn below a server left running is not kept and is no gap, so a line is all that says so. An exit,
    /// which is cut back and kept, gets none.
    #[test]
    fn a_crash_torn_below_a_server_is_said() {
        use retrace_trace::Event;
        let d = tmpdir("torn-said");
        let trace = d.join(".t.child-7.child-8.retrace.partial");
        write_trace(&trace, &[Event::Crash { pc: 0, esr: 0, far: 0, sig: 11, thread: 0 }]);
        assert_eq!(torn_below_line(&trace, 8, 7, "/x/kid").as_deref(),
            Some("child 8 of child 7 (kid) was killed while its crash (SIGSEGV) was being recorded; its recording is not kept"));
        write_trace(&trace, &[exit()]);
        cut_back(&trace);
        assert_eq!(torn_below_line(&trace, 8, 7, "/x/kid"), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The cut file replays to the incomplete line, not to a divergence.
    #[test]
    fn a_recording_cut_back_to_its_last_call_replays_as_incomplete() {
        let d = tmpdir("replay-cut");
        let mut kids = [child(&d, 999_001, None)];
        kids[0].killed = true;
        let loaded = retrace_guest::parse_macho(&std::fs::read(retrace_guest::HELLO).unwrap());
        retrace_core::record(&loaded, &kids[0].trace).unwrap();
        let whole = std::fs::metadata(&kids[0].trace).unwrap().len();
        std::fs::OpenOptions::new().write(true).open(&kids[0].trace).unwrap().set_len(whole - 1).unwrap();
        assert!(retrace_core::replay(&d.join(".t.child-999001.retrace.partial")).is_err(), "cut in its snapshot it diverges");
        assert_eq!(finish_children(&d.join("t.retrace"), &kids, plain()), vec![]);
        let report = retrace_core::replay(&d.join("t.child-999001.retrace")).expect("no divergence");
        assert!(matches!(report.outcome, retrace_core::Outcome::Incomplete(_)), "{:?}", report.outcome);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_childs_files_are_left_alone_while_it_is_there() {
        let d = tmpdir("alone");
        let daemon = Running::sh("exec sleep 60");
        let kids = [child(&d, daemon.pid(), None)];
        let tmp = PathBuf::from(format!("{}.tmp", kids[0].status.display()));
        std::fs::write(&tmp, b"x").unwrap();
        let _ = finish_children(&d.join(".t.child-1.retrace.partial"), &kids, plain());
        assert!(tmp.exists(), "{:?}", names(&d));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_plain_record_leaves_no_status_of_a_childs_children() {
        let d = tmpdir("nested-status");
        let kids = [child(&d, 999_001, Some(EXITED))];
        std::fs::write(d.join(".t.child-999001.child-999002.status"), EXITED).unwrap();
        std::fs::write(d.join(".t.child-999001.child-999002.status.tmp"), b"x").unwrap();
        assert_eq!(finish_children(&d.join("t.retrace"), &kids, plain()), vec![]);
        assert_eq!(names(&d), vec!["t.child-999001.retrace"]);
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
        assert!(orphaned(&child, 1), "the recording's own recorder is gone");
        // Deeper, the run's recorder reads it after a recorder in between has ended.
        assert!(!orphaned(&under, 1));
        // The recording above it has been given its kept name.
        std::fs::remove_file(&child).unwrap();
        assert!(orphaned(&child, 4321) && orphaned(&under, 4321));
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
