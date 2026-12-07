// M52 §3i gate: the stall line, end to end, on the repo-owned fixture `stall_dyn.c`. Main spins on a
// flag a created thread would set. Natively the program exits at once; under the cooperative
// scheduler the child never runs, so the recording only ends when the bound's alarm does. What the
// recorder says on the way is the assertion: exactly one line, naming the spinner and the ready
// thread, and nothing else of retrace's own. Never an exit code: an alarm and a hang look the same.
mod util;

use std::path::PathBuf;

/// The recording's bound, in seconds. The line is due 20 s of host time after the spin starts, which
/// is about 0.4 s into the recording. The close2 gate measured host-side startup well past that: one
/// recording printed its line at 35.3 s, and one printed nothing inside a 40 s bound. So the bound
/// leaves 60 s for startup. It is a margin only: every assertion is unchanged.
const BOUND: u64 = 80;

fn record_stalled(name: &str) -> (Option<i32>, String, PathBuf) { record_stalled_with(name, &[]) }

fn record_stalled_with(name: &str, guest_args: &[&str]) -> (Option<i32>, String, PathBuf) {
    let trace = std::env::temp_dir().join(format!("retrace-stall-{}-{name}.bin", std::process::id()));
    let mut args = vec!["record", "-o", trace.to_str().unwrap(), retrace_guest::STALL_DYN];
    if !guest_args.is_empty() { args.extend(guest_args); }
    let r = util::run_bounded(util::bin(), &args, &[], BOUND);
    (r.code, r.stderr, trace)
}

#[test]
fn a_thread_that_spins_while_another_waits_to_run_is_named_once() {
    // Natively it exits in about 10 ms. The close2 gate saw a first exec of a freshly built binary
    // outlast a 20 s bound, so this bound is a margin, not a measurement.
    let native = util::run_bounded(retrace_guest::STALL_DYN, &[], &[], 120);
    assert_eq!(native.code, Some(0), "native exit");
    assert_eq!(String::from_utf8_lossy(&native.stdout), "stall_dyn done\n");

    let (code, err, _) = record_stalled("once");
    assert_eq!(code, None, "the alarm ends the recording; stderr: {err}");
    let lines: Vec<&str> = err.lines().filter(|l| l.starts_with("retrace:")).collect();
    assert_eq!(lines.len(), 1, "exactly one line of retrace's own: {err}");
    assert!(lines[0].starts_with("retrace: thread 0 has run for 20 s"), "{}", lines[0]);
    assert!(lines[0].contains("thread(s) 1 are ready to run"), "{}", lines[0]);
    assert!(lines[0].contains("docs/walls.md#threads"), "{}", lines[0]);
}

#[test]
fn a_spinner_beside_a_sleeping_thread_names_it_as_waiting_on_a_timeout() {
    // Final-review I3: the child sleeps an hour, so it is timed-blocked and never Runnable; the spinner
    // never reaches the settle that would wake it. The line must still name it. No native run: the
    // native program takes the hour.
    let (code, err, _) = record_stalled_with("sleeper", &["sleeper"]);
    assert_eq!(code, None, "the alarm ends the recording; stderr: {err}");
    let lines: Vec<&str> = err.lines().filter(|l| l.starts_with("retrace:")).collect();
    assert_eq!(lines.len(), 1, "exactly one line of retrace's own: {err}");
    assert!(lines[0].starts_with("retrace: thread 0 has run for 20 s"), "{}", lines[0]);
    assert!(lines[0].contains("thread(s) 1 are ready to run or waiting on a timeout."), "{}", lines[0]);
    assert!(lines[0].contains("docs/walls.md#threads"), "{}", lines[0]);
}

#[test]
fn replaying_a_stalled_recording_never_prints_the_stall_line() {
    // T7-replay-spin: the recording ends mid-spin, so its replay spins as the recording did and
    // never reaches the incomplete-recording line (a known limit, documented by Task 9). The bound
    // outlasts the 20 s threshold, so a replay that watched would have printed its line by then.
    let (_, _, trace) = record_stalled("replay");
    let r = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], 25);
    assert_eq!(r.code, None, "the replay spins and the bound ends it: {}", r.stderr);
    assert!(!r.stderr.contains("has run for"), "{}", r.stderr);
}

/// M62 T2: the status file's one JSON object. Parsed by key, not by text, so a reordering is no failure.
fn status_value(path: &std::path::Path, key: &str) -> Option<String> {
    let s = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("status file {}: {e}", path.display()));
    let pat = format!("\"{key}\":");
    let rest = &s[s.find(&pat)? + pat.len()..];
    // A string value may hold commas; `line` is last, so it runs to the closing `"}`.
    let end = if key == "line" { rest.rfind("\"}").unwrap() }
        else if let Some(inner) = rest.strip_prefix('"') { 1 + inner.find('"').unwrap() } else { rest.find([',', '}']).unwrap() };
    Some(rest[..end].trim().trim_matches('"').to_string())
}

fn status_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("retrace-status-{}-{name}.json", std::process::id()))
}

const ENDS: &[(&str, &str)] = &[("RETRACE_STALL_ENDS", "1"), ("RETRACE_STALL_SECS", "2"), ("RETRACE_VERBOSE", "1")];

/// Records `mode` of the fixture with `--status` under `ENDS`; the run, the status file and the trace.
fn record_ending(name: &str, mode: &str, secs: u64) -> (util::Bounded, PathBuf, PathBuf) {
    let trace = std::env::temp_dir().join(format!("retrace-stall-{}-{name}.bin", std::process::id()));
    let status = status_path(name);
    let _ = std::fs::remove_file(&status);
    let r = util::run_bounded(util::bin(),
        &["record", "--status", status.to_str().unwrap(), "-o", trace.to_str().unwrap(), retrace_guest::STALL_DYN, mode],
        ENDS, secs);
    (r, status, trace)
}

fn assert_proven(r: &util::Bounded, status: &std::path::Path) {
    assert_eq!(r.code, Some(4), "a proven stall ends like a wall; stderr: {}", r.stderr);
    assert_eq!(status_value(status, "kind").as_deref(), Some("stall"));
    let line = status_value(status, "line").unwrap();
    assert!(line.contains("is in a loop it cannot leave"), "{line}");
    assert!(line.contains("thread(s) 1 are ready to run"), "{line}");
    assert!(!line.contains("has run for"), "{line}");
    assert!(!r.stderr.contains("has run for"), "the line is in the status file only: {}", r.stderr);
}

#[test]
fn a_stall_ends_the_recording_when_asked() {
    let (r, status, _) = record_ending("stall", "", BOUND);
    assert_proven(&r, &status);
}

#[test]
fn a_spin_that_calls_a_function_is_proven() {
    let (r, status, _) = record_ending("callspin", "callspin", BOUND);
    assert_proven(&r, &status);
}

/// Natively `mode` prints its own line and `stall_dyn done`; recording must reach the same end, and replay too.
fn assert_runs_to_its_end(name: &str, mode: &str) {
    let native = util::run_bounded(retrace_guest::STALL_DYN, &[mode], &[], 120);
    assert_eq!(native.code, Some(0), "native exit");
    let (r, status, trace) = record_ending(name, mode, 120);
    assert_eq!(r.code, Some(0), "the work runs to its end; stderr: {}", r.stderr);
    assert_eq!(status_value(&status, "kind").as_deref(), Some("exit"));
    assert_eq!(r.stdout, native.stdout, "stdout as native prints it");
    assert!(r.stderr.contains("[retrace] stall watch: thread 0 has run 2 s"), "{}", r.stderr);
    assert!(!r.stderr.contains("cannot leave"), "{}", r.stderr);
    let rp = util::replay(&trace);
    assert_eq!(rp.code, 0, "replay: {}", rp.stderr);
    assert_eq!(rp.stdout, native.stdout, "replay's stdout");
}

#[test]
fn long_work_beside_a_ready_thread_records_to_its_end() {
    assert_runs_to_its_end("compute", "compute");
}

/// Fails if memory is left out of the proof: every pass of this loop starts with the same registers.
#[test]
fn a_loop_that_counts_in_memory_is_not_mistaken_for_a_spin() {
    assert_runs_to_its_end("memcount", "memcount");
}

/// The documented cost of the proof: a counter in a register never repeats the registers, so this spin is
/// never proven and runs on until the bound ends it.
#[test]
fn a_spin_with_a_register_counter_is_not_proven_and_runs_on() {
    let (r, status, _) = record_ending("regcount", "regcount", 60);
    assert_eq!(r.code, None, "the bound ends it; stderr: {}", r.stderr);
    assert!(r.stderr.contains("checking whether it can leave its loop"), "{}", r.stderr);
    assert!(!status.exists(), "no status file was written");
    assert!(!r.stderr.contains("cannot leave"), "{}", r.stderr);
}

#[test]
fn status_file_names_each_ending() {
    let run = |name: &str, prog: &str, args: &[&str]| {
        let trace = std::env::temp_dir().join(format!("retrace-status-{}-{name}.bin", std::process::id()));
        let status = status_path(name);
        let r = util::run_bounded(util::bin(),
            &[&["record", "--status", status.to_str().unwrap(), "-o", trace.to_str().unwrap(), prog][..], args].concat(), &[], 120);
        (r, status)
    };
    let (r, s) = run("exit", retrace_guest::HELLO_DYN, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(status_value(&s, "kind").as_deref(), Some("exit"));
    assert_eq!(status_value(&s, "code").as_deref(), Some("0"));

    let (r, s) = run("crash", retrace_guest::CRASHY, &[]);
    assert_eq!(r.code, Some(139), "{}", r.stderr);
    assert_eq!(status_value(&s, "kind").as_deref(), Some("crash"));
    assert_eq!(status_value(&s, "signal").as_deref(), Some("11"));
    assert!(!r.stderr.contains("retrace: the program was killed"), "{}", r.stderr);

    // M63: a child spawn records now; `chroot` is the unmodelled call that still ends a recording at a wall.
    let (r, s) = run("wall", retrace_guest::CF_WALLS, &["chroot"]);
    assert_eq!(r.code, Some(4), "{}", r.stderr);
    assert_eq!(status_value(&s, "kind").as_deref(), Some("wall"));
    assert!(status_value(&s, "line").unwrap().contains("chroot"));
    assert!(!r.stderr.contains("chroot"), "the wall line is in the status file only: {}", r.stderr);
}
