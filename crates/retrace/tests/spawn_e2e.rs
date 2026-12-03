// M63 t1 gate: a recorded program starts a child process with `posix_spawn`, waits for it and kills it, with the
// child's stdio inherited, on the repo-owned fixture `crates/retrace-guest/c/spawn_dyn.c`.
//
// Each mode is run natively, recorded and replayed twice. What the child writes to an inherited stdout or stderr
// goes straight to the terminal and is not in the recording, so the recording's output equals native's and each
// replay's equals native's without the child's own lines (spec §6d, §12.2). The child appends a line to
// `$SPAWN_MARK` as it starts: the file gains one line per native run and per recording and none per replay,
// which is how these tests know replay started no process (spec §13). Every run is bounded so a hang fails.
mod util;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const BOUND: u64 = 120;
const WALLS: &str = "walls.md";

struct Out { code: Option<i32>, out: String, err: String }

fn fresh_mark() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("retrace-spawn-mark-{}-{n}", std::process::id()));
    std::fs::write(&p, b"").expect("create marker file");
    p
}

fn out_file(mark: &Path) -> PathBuf { PathBuf::from(format!("{}.out", mark.to_str().unwrap())) }

fn run_env(prog: &str, args: &[&str], mark: &Path) -> util::Bounded {
    let out = out_file(mark);
    util::run_bounded(prog, args, &[("SPAWN_MARK", mark.to_str().unwrap()), ("SPAWN_OUT", out.to_str().unwrap())], BOUND)
}

fn mark_lines(p: &Path) -> usize { std::fs::read_to_string(p).unwrap_or_default().lines().count() }

fn wrap(b: util::Bounded) -> Out {
    Out { code: b.code, out: String::from_utf8_lossy(&b.stdout).into_owned(), err: b.stderr }
}

fn native(mode: &str, mark: &Path) -> Out {
    wrap(run_env(retrace_guest::SPAWN_DYN, &[mode], mark))
}

fn record(mode: &str, mark: &Path) -> (Out, PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let trace = std::env::temp_dir().join(format!("retrace-spawn-{}-{n}.bin", std::process::id()));
    let r = run_env(util::bin(), &["record", "-o", trace.to_str().unwrap(), retrace_guest::SPAWN_DYN, mode], mark);
    (wrap(r), trace)
}

fn replay(trace: &Path, mark: &Path) -> Out {
    wrap(run_env(util::bin(), &["replay", trace.to_str().unwrap()], mark))
}

/// `text` without the lines in `child`.
fn without(text: &str, child: &[&str]) -> String {
    text.lines().filter(|l| !child.contains(l)).map(|l| format!("{l}\n")).collect()
}

/// Native, record and two replays of `mode`. `child_lines` are the lines the child itself prints to the inherited
/// stdout or stderr; `marks` how many marker lines native + record leave (the child's own, one each).
fn as_native(mode: &str, child_lines: &[&str], marks: usize, want_out: Option<&str>) {
    let mark = fresh_mark();
    let nat = native(mode, &mark);
    assert!(nat.code.is_some(), "{mode}: the native run outlived the bound");
    if let Some(want) = want_out { assert_eq!(nat.out, want, "{mode}: native stdout"); }
    let (rec, trace) = record(mode, &mark);
    assert_eq!(rec.code, nat.code, "{mode}: record's exit {:?}, stderr {}", rec.code, rec.err);
    assert_eq!(rec.out, nat.out, "{mode}: record's stdout is native's");
    assert_eq!(rec.err, nat.err, "{mode}: record's stderr is native's");
    assert_eq!(mark_lines(&mark), marks, "{mode}: marker lines after native and record");
    let (want_o, want_e) = (without(&nat.out, child_lines), without(&nat.err, child_lines));
    let (r1, r2) = (replay(&trace, &mark), replay(&trace, &mark));
    for (i, r) in [&r1, &r2].into_iter().enumerate() {
        assert_eq!(r.code, nat.code, "{mode}: replay {i} exit; stderr {}", r.err);
        assert_eq!(r.out, want_o, "{mode}: replay {i} stdout is native's without the child's lines");
        assert_eq!(r.err, want_e, "{mode}: replay {i} stderr is native's without the child's lines");
    }
    assert_eq!(mark_lines(&mark), marks, "{mode}: a replay started a child");
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn echo_records_and_replays() {
    as_native("echo", &["child says hi"], 2, Some("parent: spawning\nchild says hi\nexit=0\n"));
}

#[test]
fn exit3_records_and_replays() { as_native("exit3", &[], 2, Some("exit=3\n")); }

#[test]
fn a_child_killed_by_sigterm_records_and_replays() {
    as_native("term", &[], 2, Some("kill=0\nsignaled=15\n"));
}

#[test]
fn a_missing_program_is_enoent() { as_native("enoent", &[], 0, Some("spawn errno=2\n")); }

#[test]
fn the_child_starts_with_the_default_sigpipe() { as_native("sigdefault", &[], 2, Some("signaled=13\n")); }

#[test]
fn an_ignored_signal_is_ignored_in_the_child() {
    as_native("sigign", &["survived"], 2, Some("survived\nexit=0\n"));
}

/// The child holds the standard descriptors and what `ls` opens, none of retrace's own.
#[test]
fn the_child_inherits_only_the_standard_descriptors() {
    // The listing is whatever native's is (its own descriptors depend on the harness); the recording must equal it.
    as_native("fds", &["0", "1", "2", "3", "4", "5", "6", "7"], 2, None);
}

/// The guest closed its stdout before spawning: the child gets none, as natively (`echo` fails with status 1).
#[test]
fn a_closed_stdout_is_not_inherited() {
    let mark = fresh_mark();
    let nat = native("closed1", &mark);
    assert!(nat.err.contains("closed1 status=1"), "native: {}", nat.err);
    as_native("closed1", &["echo: write error: Bad file descriptor", "echo: fflush: Bad file descriptor"], 0, Some(""));
}

#[test]
fn a_new_process_group_records_and_replays() { as_native("pgroup", &[], 2, Some("exit=0\n")); }

/// Both walls: one `retrace: unsupported:` line naming the call and its anchor, exit 4, nothing spawned.
fn wall(mode: &str, before: &str, names: &str) {
    let mark = fresh_mark();
    let (rec, trace) = record(mode, &mark);
    assert_eq!(rec.code, Some(4), "{mode}: {}", rec.err);
    let lines: Vec<&str> = rec.err.lines().filter(|l| l.starts_with("retrace: unsupported:")).collect();
    assert_eq!(lines.len(), 1, "{mode}: one wall line in {}", rec.err);
    assert!(lines[0].contains(names), "{mode}: {}", lines[0]);
    assert!(lines[0].ends_with(&format!("{WALLS}#process-creation")), "{mode}: {}", lines[0]);
    assert_eq!(rec.out, before, "{mode}: the output before the wall");
    // The wall is raised by a record arm, so replay meets no landmark for it and ends at the incomplete-recording line.
    let rp = replay(&trace, &mark);
    assert!(rp.err.lines().any(|l| l.starts_with("retrace: incomplete recording: ")), "{mode}: replay: {}", rp.err);
    assert_eq!(rp.out, rec.out, "{mode}: replay's stdout is the recording's");
    let _ = std::fs::remove_file(&trace);
    if mode.starts_with("sigchld") || matches!(mode, "sockchild" | "kqwatch") { assert_eq!(mark_lines(&mark), 0, "{mode}: nothing was spawned"); }
}

#[test]
fn a_sigchld_handler_is_a_wall_at_the_spawn() { wall("sigchld", "parent: spawning\n", "a SIGCHLD handler"); }

#[test]
fn a_kill_to_a_reaped_child_is_a_wall() {
    wall("reaped_kill", "exit=0\nkilling a reaped child\n", "kill to a reaped child");
}

#[test]
fn ignored_sigchld_is_a_wall_at_the_spawn() { wall("sigchld_ign", "parent: spawning\n", "SIGCHLD is ignored or SA_NOCLDWAIT"); }

/// A partial line the parent wrote before the spawn comes before the child's line (live output is flushed first).
/// The replays have the parent's text only: the child's line is a terminal write, not in the recording.
#[test]
fn a_partial_line_before_a_spawn_keeps_native_order() {
    let mark = fresh_mark();
    let nat = native("partial", &mark);
    assert_eq!(nat.out, "before child\nexit=0\n");
    let (rec, trace) = record("partial", &mark);
    assert_eq!(rec.out, nat.out, "record's stdout is native's byte for byte; stderr {}", rec.err);
    for i in 0..2 {
        let r = replay(&trace, &mark);
        assert_eq!(r.out, "before exit=0\n", "replay {i}");
    }
    assert_eq!(mark_lines(&mark), 0);
    let _ = std::fs::remove_file(&trace);
}

/// The program redirected fd 1 to a file: the child inherits that file, not the console. The file holds the
/// child's line after native and after the recording, and no replay writes (or truncates) it.
#[test]
fn a_redirected_stdout_is_inherited_as_the_file() {
    let mark = fresh_mark();
    let file = out_file(&mark);
    let nat = native("redirect", &mark);
    assert_eq!(nat.err, "redirect status=0\n");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "redirected\n", "native");
    let _ = std::fs::remove_file(&file);
    let (rec, trace) = record("redirect", &mark);
    assert_eq!(rec.err, nat.err, "record's stderr is native's");
    assert_eq!(rec.out, "", "nothing reached the console");
    let after = std::fs::read_to_string(&file).unwrap();
    assert_eq!(after, "redirected\n", "the recording");
    std::fs::write(&file, "sentinel\n").unwrap();
    for i in 0..2 {
        let r = replay(&trace, &mark);
        assert_eq!((r.code, r.err.as_str(), r.out.as_str()), (Some(0), "redirect status=0\n", ""), "replay {i}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "sentinel\n", "replay {i} wrote the file");
    }
    let _ = (std::fs::remove_file(&file), std::fs::remove_file(&trace));
}

// M63 t2: pipes between the parent and a child. The child's bytes reach the parent through the pipe, so they are in
// the recording: native, record and both replays print the same, and a replay reads no host pipe.

#[test]
fn a_child_pipe_read_to_eof_records_and_replays() {
    as_native("pipe", &[], 2, Some("got:child line\n[11 bytes, n=0]\nexit=0\n"));
}

#[test]
fn a_big_child_pipe_through_poll_records_and_replays() {
    as_native("big", &[], 2, Some("read=300000\nexit=0\n"));
}

#[test]
fn a_big_child_pipe_through_select_records_and_replays() {
    as_native("select", &[], 2, Some("read=300000\nexit=0\n"));
}

#[test]
fn a_child_reading_and_writing_pipes_records_and_replays() {
    as_native("stdin", &[], 2, Some("got:ping\n[5 bytes, n=0]\nexit=0\n"));
}

#[test]
fn kevent_on_a_child_pipe_walls() { wall("kevent", "parent: registering\n", "kevent on a child's pipe"); }

// M63 t2 fix round 1.

/// A socket pair end given to a child is refused before the child starts, so no marker line is written.
#[test]
fn a_socket_pair_end_given_to_a_child_is_a_wall_before_it_starts() {
    wall("sockchild", "parent: spawning\n", "an end of a socket pair");
}

/// A pipe a kqueue already watches, given to a child: refused before the host spawn.
#[test]
fn a_pipe_a_kqueue_watches_given_to_a_child_is_a_wall_before_it_starts() {
    wall("kqwatch", "kevent=0\n", "which a kqueue already watches");
}

/// One poll set with the child's pipe, the program's own pipe and a closed descriptor: every one translated.
#[test]
fn a_poll_set_mixing_a_child_pipe_an_own_pipe_and_a_closed_fd_records_and_replays() {
    as_native("mixed", &[], 2, None);
}

/// A poll timeout expiring on a pipe the child holds answers nothing ready, and replay does not wait.
#[test]
fn a_poll_timeout_on_a_child_pipe_records_and_replays() { as_native("pollto", &[], 2, None); }

/// A guest kqueue in a set with a child's pipe cannot be one host call: a wall by value.
#[test]
fn a_kqueue_in_a_poll_set_with_a_child_pipe_is_a_wall() {
    wall("kqpoll", "parent: polling\n", "guest kqueue");
}

// ---- M63 final-review fixes ----------------------------------------------------------------------------------

/// C1: a SIGCHLD handler installed after the spawn, while the child runs, is a wall at the `sigaction`: natively
/// the handler would run when the child exits, and retrace's own SIGCHLD is the default. The child ran once.
#[test]
fn a_sigchld_handler_installed_while_a_child_runs_is_a_wall() {
    let mark = fresh_mark();
    let (rec, trace) = record("chld_late", &mark);
    assert_eq!(rec.code, Some(4), "{}", rec.err);
    let lines: Vec<&str> = rec.err.lines().filter(|l| l.starts_with("retrace: unsupported:")).collect();
    assert_eq!(lines.len(), 1, "one wall line in {}", rec.err);
    assert!(lines[0].contains("sigaction(SIGCHLD)"), "{}", lines[0]);
    assert!(lines[0].ends_with(&format!("{WALLS}#process-creation")), "{}", lines[0]);
    assert_eq!(rec.out, "parent: installing the handler\n", "the output before the wall");
    assert_eq!(mark_lines(&mark), 1, "the child ran once");
    let rp = replay(&trace, &mark);
    assert!(rp.err.lines().any(|l| l.starts_with("retrace: incomplete recording: ")), "replay: {}", rp.err);
    assert_eq!(rp.out, rec.out, "replay's stdout is the recording's");
    assert_eq!(mark_lines(&mark), 1, "a replay started a child");
    let _ = std::fs::remove_file(&trace);
}

/// I1: a `WNOHANG` + `usleep(100 ms)` loop with a 5 s deadline around a child that takes 1 s finishes, as natively.
/// The poll count it took is timing and is not printed, so this asserts that it finished, not how many polls.
#[test]
fn a_try_wait_loop_with_a_deadline_sees_the_child_finish() {
    as_native("trywait", &[], 2, Some("done after polls, exit=0\n"));
}

/// M5: stdout and stderr swapped by the program give the child the swapped streams, as natively.
#[test]
fn a_swapped_stdout_and_stderr_reach_the_child_swapped() {
    let mark = fresh_mark();
    let nat = native("swap", &mark);
    assert_eq!((nat.out.as_str(), nat.err.as_str()), ("err\n", "out\n"), "native: the streams are swapped");
    as_native("swap", &["out", "err"], 0, Some("err\n"));
}

/// I2: a thread that waits 4 s for a child while another sleeps on a timeout is not a stall, though the watch
/// is at 2 s and ends the recording when it fires (`retrace test` sets both).
#[test]
fn waiting_for_a_child_is_not_a_stall() { not_a_stall("stallwait", "exit=0\n"); }

/// I2, the poll side: the same wait, in a `poll` on a pipe the child holds.
#[test]
fn polling_a_childs_pipe_is_not_a_stall() { not_a_stall("stallpoll", "n=1\nexit=0\n"); }

fn not_a_stall(mode: &str, want_stdout: &str) {
    let mark = fresh_mark();
    let trace = std::env::temp_dir().join(format!("retrace-spawn-stall-{}.bin", std::process::id()));
    let out = out_file(&mark);
    let r = util::run_bounded(util::bin(), &["record", "-o", trace.to_str().unwrap(), retrace_guest::SPAWN_DYN, mode],
        &[("SPAWN_MARK", mark.to_str().unwrap()), ("SPAWN_OUT", out.to_str().unwrap()),
          ("RETRACE_STALL_SECS", "2"), ("RETRACE_STALL_ENDS", "1")], BOUND);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(!r.stderr.contains("without blocking") && !r.stderr.contains("stall"), "no stall line: {}", r.stderr);
    assert_eq!(String::from_utf8_lossy(&r.stdout), want_stdout);
    let _ = std::fs::remove_file(&trace);
}
