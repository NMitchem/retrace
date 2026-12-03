// M63 t3 gate: Rust's `std::process::Command` records and replays. The fixture is the dependency-free crate
// `crates/retrace-guest/agent/spawner/`, built once per run from a copy with `cargo build --offline`. Each mode is
// run natively, recorded and replayed twice and compared as in `spawn_e2e.rs`: an inherited-stdio child's lines are
// in native's and the recording's output and in neither replay's, and the child appends a line to `$SPAWN_MARK` as
// it starts, so the file gains one line per native run and per recording and none per replay. Every run is bounded.
// Skips loudly without cargo.
mod util;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use util::cargo::{cargo_in, cargo_path, copy_fixture};

const BOUND: u64 = 180;
const SPAWNER_MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/agent/spawner/Cargo.toml");

struct Out { code: Option<i32>, out: String, err: String }

/// The built fixture, or `None` (announced) without cargo. A build that fails is a failure, not a skip.
fn spawner() -> Option<&'static str> {
    static P: OnceLock<Option<String>> = OnceLock::new();
    P.get_or_init(|| {
        cargo_path()?;
        let dir = copy_fixture(SPAWNER_MANIFEST, "spawner");
        let (code, out) = cargo_in(&dir, &["build", "--offline"], &[]);
        assert_eq!(code, Some(0), "building the spawner fixture:\n{out}");
        Some(dir.join("target/debug/spawner").to_str().unwrap().to_string())
    }).as_deref()
}

fn have(name: &str) -> Option<&'static str> {
    let p = spawner();
    if p.is_none() { util::announce(&format!("SKIPPED {name}: cargo did not run. This gate did NOT run.")); }
    p
}

fn fresh_mark() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let p = std::env::temp_dir().join(format!("retrace-spawnr-mark-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&p, b"").expect("create marker file");
    p
}

fn mark_lines(p: &Path) -> usize { std::fs::read_to_string(p).unwrap_or_default().lines().count() }

fn run_env(prog: &str, args: &[&str], mark: &Path) -> Out {
    let b = util::run_bounded(prog, args, &[("SPAWN_MARK", mark.to_str().unwrap())], BOUND);
    Out { code: b.code, out: String::from_utf8_lossy(&b.stdout).into_owned(), err: b.stderr }
}

fn record(prog: &str, mode: &str, mark: &Path) -> (Out, PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let trace = std::env::temp_dir().join(format!("retrace-spawnr-{}-{}.bin", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    (run_env(util::bin(), &["record", "-o", trace.to_str().unwrap(), prog, mode], mark), trace)
}

fn replay(trace: &Path, mark: &Path) -> Out { run_env(util::bin(), &["replay", trace.to_str().unwrap()], mark) }

fn without(text: &str, child: &[&str]) -> String {
    text.lines().filter(|l| !child.contains(l)).map(|l| format!("{l}\n")).collect()
}

/// Native, record and two replays of `mode`; returns the trace. `child_lines` are what the child itself prints to
/// the inherited stdout or stderr; `marks` the marker lines native + record leave.
fn as_native(prog: &str, mode: &str, child_lines: &[&str], marks: usize, want_out: &str) -> PathBuf {
    let mark = fresh_mark();
    let nat = run_env(prog, &[mode], &mark);
    assert!(nat.code.is_some(), "{mode}: the native run outlived the bound");
    assert_eq!(nat.out, want_out, "{mode}: native stdout (stderr {})", nat.err);
    let (rec, trace) = record(prog, mode, &mark);
    assert_eq!(rec.code, nat.code, "{mode}: record's exit {:?}, stderr {}", rec.code, rec.err);
    assert_eq!(rec.out, nat.out, "{mode}: record's stdout is native's");
    assert_eq!(rec.err, nat.err, "{mode}: record's stderr is native's");
    assert_eq!(mark_lines(&mark), marks, "{mode}: marker lines after native and record");
    let (want_o, want_e) = (without(&nat.out, child_lines), without(&nat.err, child_lines));
    for i in 0..2 {
        let r = replay(&trace, &mark);
        assert_eq!(r.code, nat.code, "{mode}: replay {i} exit; stderr {}", r.err);
        assert_eq!(r.out, want_o, "{mode}: replay {i} stdout is native's without the child's lines");
        assert_eq!(r.err, want_e, "{mode}: replay {i} stderr is native's without the child's lines");
    }
    assert_eq!(mark_lines(&mark), marks, "{mode}: a replay started a child");
    trace
}

macro_rules! mode_test {
    ($name:ident, $mode:expr, $child:expr, $marks:expr, $want:expr) => {
        #[test]
        fn $name() {
            let Some(p) = have(stringify!($name)) else { return };
            let t = as_native(p, $mode, $child, $marks, $want);
            let _ = std::fs::remove_file(t);
        }
    };
}

mode_test!(output_records_and_replays, "output", &[], 2, "stdout=\"hi\\n\" status=exit status: 0\n");
mode_test!(status_records_and_replays, "status", &["child says hi"], 2, "parent: running\nchild says hi\nstatus=exit status: 0\n");
mode_test!(spawn_and_wait_records_and_replays, "spawn_wait", &[], 2, "status=exit status: 0\n");
mode_test!(try_wait_records_and_replays, "try_wait", &[], 2, "status=exit status: 0\n");
mode_test!(a_nonzero_exit_records_and_replays, "exit3", &[], 2, "status=exit status: 3\n");
mode_test!(kill_records_and_replays, "kill", &[], 2, "status=signal: 9 (SIGKILL)\n");
mode_test!(piped_stdin_records_and_replays, "stdin", &[], 2, "got=\"ping\\n\" status=exit status: 0\n");
mode_test!(a_big_output_records_and_replays, "big", &[], 2, "len=300000 status=exit status: 0\n");
mode_test!(a_program_found_by_path_records_and_replays, "path", &[], 2, "stdout=\"found\\n\" status=exit status: 0\n");
mode_test!(a_missing_program_is_not_found, "missing", &[], 0, "error kind=NotFound\n");
mode_test!(a_new_process_group_records_and_replays, "pgroup", &[], 2, "status=exit status: 0\n");
mode_test!(a_child_started_from_a_thread_records_and_replays, "thread", &[], 2, "stdout=\"from thread\\n\" status=exit status: 0\n");

fn debug(trace: &Path, script: &str, json: bool) -> String {
    let mut args = vec!["debug", trace.to_str().unwrap()];
    if json { args.push("--json"); }
    args.extend(["--script", script]);
    let r = util::run_bounded(util::bin(), &args, &[], 300);
    assert_eq!(r.code, Some(0), "debug {script}: {}", r.stderr);
    String::from_utf8_lossy(&r.stdout).into_owned()
}

fn json_lines(s: &str) -> Vec<serde_json::Value> {
    s.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l}"))).collect()
}

/// A checkpointed seek into the poll-and-read loop of `big` equals a cold one: registers, SIMD registers and
/// memory. The cache is asked for one position, which it keeps, and the second seek, a few instructions on, must
/// resume from that checkpoint (its single-step cost says so) and land where a cold seek lands.
#[test]
fn a_checkpointed_seek_in_a_child_pipe_read_equals_a_cold_one() {
    let Some(p) = have("a_checkpointed_seek_in_a_child_pipe_read_equals_a_cold_one") else { return };
    let trace = as_native(p, "big", &[], 2, "len=300000 status=exit status: 0\n");
    let evs = retrace_trace::Reader::open(&trace).unwrap();
    let is_pipe_read = |e: &retrace_trace::Event| {
        matches!(e, retrace_trace::Event::Syscall { num: 3 | 396, ret, err: false, .. } if *ret > 0 && *ret < (1 << 30))
    };
    let reads: Vec<usize> = evs.iter().filter(|e| matches!(e, retrace_trace::Event::Syscall { .. })).enumerate()
        .filter(|(_, e)| is_pipe_read(e)).map(|(i, _)| i + 1).collect(); // 1-based landmarks
    assert!(reads.len() > 3, "several reads: {}", reads.len());
    let landmark = reads[reads.len() / 2];
    let mut cache = retrace_core::CheckpointCache::new(256 * 1024 * 1024, 1);
    drop(retrace_core::checkpointed_seek(&trace, &mut cache, landmark, 30).unwrap());
    assert_eq!(cache.len(), 1, "the first seek is cached");
    let before = cache.total_single_steps();
    // M63 final M8: after the seek the restored session continues to the end of the recording, past the later
    // external polls and reads and the `wait4`, so the restored `children` and each pipe's `external` flag are
    // exercised (a lost one answers a later call differently, or refuses it). `advance` checks every landmark
    // against the recording and the exit compares the whole memory, so a wrong restoration is a divergence.
    let run_out = |mut s: retrace_core::ReplaySession| {
        loop {
            let adv = s.advance().unwrap_or_else(|d| panic!("diverged at {}: {}", d.landmark, d.detail));
            if let retrace_core::Advance::Exited(r) = adv {
                break (format!("{:?} {:?} {:?}", r.stdout, r.stderr, r.outcome), s.dbg_regs(), { let (_, mem) = s.snapshot(); mem });
            }
        }
    };
    let (regs, fp, mem) = {
        let mut s = retrace_core::checkpointed_seek(&trace, &mut cache, landmark, 34).unwrap();
        (s.dbg_regs(), s.dbg_fp_regs(), { let (_, mem) = s.snapshot(); mem })
    };
    let paid = cache.total_single_steps() - before;
    assert!(paid <= 8, "the second seek resumed from the checkpoint: it stepped {paid} instructions, a cold one 34");
    let cold = retrace_core::seek(&trace, landmark, 34).unwrap();
    assert_eq!(cold.dbg_regs(), regs, "registers: checkpointed vs cold");
    assert_eq!(cold.dbg_fp_regs(), fp, "SIMD registers: checkpointed vs cold");
    assert!(cold.diff_memory(&mem).is_none(), "memory: checkpointed vs cold");
    drop(cold);
    // The final state: a session restored from the checkpoint and run on equals a cold one run on.
    let warm_end = run_out(retrace_core::checkpointed_seek(&trace, &mut cache, landmark, 34).unwrap());
    let cold_end = run_out(retrace_core::seek(&trace, landmark, 34).unwrap());
    assert_eq!(warm_end.0, cold_end.0, "the replay report at the end: checkpointed vs cold");
    assert_eq!(warm_end.1, cold_end.1, "registers at the end: checkpointed vs cold");
    assert!(warm_end.2 == cold_end.2, "memory at the end: checkpointed vs cold");
    let _ = std::fs::remove_file(trace);
}

/// `last-write` on the byte the parent read from the child's pipe names the `read`: a kernel write.
#[test]
fn last_write_names_the_read() {
    let Some(p) = have("last_write_names_the_read") else { return };
    let trace = as_native(p, "output", &[], 2, "stdout=\"hi\\n\" status=exit status: 0\n");
    let evs = retrace_trace::Reader::open(&trace).unwrap();
    // The last `read` that returned `hi\n`: its buffer address and its landmark (the 1-based count of syscalls).
    let (landmark, buf) = evs.iter().filter(|e| matches!(e, retrace_trace::Event::Syscall { .. })).enumerate()
        .filter_map(|(i, e)| match e {
            retrace_trace::Event::Syscall { num: 3 | 396, args, ret, err: false, .. } if *ret == 3 => Some((i + 1, args[1])),
            _ => None,
        }).last().expect("a read that returned `hi\\n`");
    // The parent copies the bytes out afterwards, so the search starts just after the read.
    let out = debug(&trace, &format!("goto {} 0; last-write {buf:#x} 1", landmark + 1), true);
    let o = json_lines(&out).last().unwrap().clone();
    assert_eq!(o["found"], true, "{o}");
    assert_eq!(o["kind"], "syscall", "{o}");
    let name = o["syscall"]["name"].as_str().unwrap();
    assert!(name == "read" || name == "read_nocancel", "{o}");
    assert!(o["value_after"].as_str().unwrap().starts_with("68"), "'h': {o}");
    let _ = std::fs::remove_file(trace);
}

/// M63 F1: a bare program name with a cleared environment makes std take fork+exec. Plain `record` keeps M47's
/// refusal, so the spawn fails with EAGAIN, as the recording and both replays show (native runs the child).
#[test]
fn a_fork_exec_command_fails_with_eagain_under_plain_record() {
    let Some(p) = have("a_fork_exec_command_fails_with_eagain_under_plain_record") else { return };
    let mark = fresh_mark();
    let nat = run_env(p, &["envpath"], &mark);
    assert_eq!(nat.out, "ok stdout=\"hi\\n\"\n", "native: {}", nat.err);
    let (rec, trace) = record(p, "envpath", &mark);
    assert_eq!(rec.out, "error: Resource temporarily unavailable (os error 35)\n", "record: {}", rec.err);
    for i in 0..2 {
        let r = replay(&trace, &mark);
        assert_eq!(r.out, rec.out, "replay {i}: {}", r.err);
    }
    let _ = std::fs::remove_file(trace);
}
