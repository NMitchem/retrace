// M63b gate: `retrace record --children` records the program's own child binaries as traces of their own.
// M63c gate: under plain `retrace test`, a failing binary whose run started one of the program's own binaries runs
// its first three failing tests again, hidden, with their children recorded, and keeps that recording (the rerun's
// lines, the options reaching it, the wall and unusable-recorder fallbacks, and nothing left on disk or running).
// The fixture is the dependency-free crate `crates/retrace-guest/agent/clitool/`, built once per run from a copy with
// `cargo build --offline --tests`; its `cli` test binary (one test per `clitool` mode) is recorded under
// `--children`, and `clitool` itself sits under the same cargo target directory, so each run of it is recorded as
// `<trace>.child-<pid>.retrace`. For every mode the test binary runs natively and recorded, and the libtest
// result, the exit code and the replay of the parent equal native's; each child trace replays twice to the same
// output and the same ending (a crash replays to its crash); a recorded child leaves no crash report, no status
// file and no partial. The C rows (`spawn_dyn`, outside cargo) cover the rule's other side: a program outside the
// root, and a sibling given descriptor 3, run natively with their reasons. Every CLI run is bounded; each test
// removes its own trace directory. Skips loudly without cargo.
// A child still running when the program that started it ends (a server std's `Child` never stopped): under `retrace
// test` it is no gap and its recording is kept, and says that its parent's program ended without killing or collecting
// it; under plain `record --children` it goes on and `record` says it was still running.
// M66 (D9): a child its program killed after it had recorded something keeps its recording under its final name, and
// `debug` opens it, saying that the program that started it killed it and where (the parent's landmark), as `replay`'s
// incomplete line does; the same recording copied away from its parent says only that it stops without an ending.
mod util;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use util::cargo::{cargo_path, copy_fixture, remove_fixture_copy};

const BOUND: u64 = 400;
const CLITOOL_MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/agent/clitool/Cargo.toml");

struct Fixture { cli: String, plain: String }

/// The built `cli` test binary, or `None` (announced by the caller) without cargo. A build that fails is a failure.
fn fixture() -> Option<&'static Fixture> {
    static F: OnceLock<Option<Fixture>> = OnceLock::new();
    F.get_or_init(|| {
        let cargo = cargo_path()?;
        let dir = copy_fixture(CLITOOL_MANIFEST, "clitool");
        let mut c = std::process::Command::new(&cargo);
        c.args(["build", "--offline", "--tests", "--message-format=json"]).current_dir(&dir).env_clear();
        for k in ["PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "TMPDIR"] {
            if let Ok(v) = std::env::var(k) { c.env(k, v); }
        }
        let o = c.output().expect("run cargo");
        assert!(o.status.success(), "building the clitool fixture:\n{}", String::from_utf8_lossy(&o.stderr));
        let built: Vec<String> = String::from_utf8_lossy(&o.stdout).lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| v["executable"].as_str().map(String::from)).collect();
        let find = |prefix: &str| built.iter()
            .find(|p| Path::new(p).file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix)))
            .cloned().unwrap_or_else(|| panic!("cargo built the {prefix} test binary"));
        Some(Fixture { cli: find("cli-"), plain: find("plain-") })
    }).as_ref()
}

fn have(name: &str) -> Option<&'static Fixture> {
    let f = fixture();
    if f.is_none() { util::announce(&format!("SKIPPED {name}: cargo did not run. This gate did NOT run.")); }
    f
}

fn fresh_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("retrace-children-{}-{}-{tag}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// libtest's `test result:` line without its timing.
fn result_line(out: &str) -> String {
    let l = out.lines().find(|l| l.starts_with("test result:")).unwrap_or_else(|| panic!("no result line in:\n{out}"));
    l.split("; finished in").next().unwrap().to_string()
}

/// The `.retrace` child traces in `dir` (names with `.child-`), sorted.
fn child_traces(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".child-") && n.ends_with(".retrace")).collect();
    v.sort();
    v
}

/// Every file in `dir` that a finished recording must not leave: a partial or a status file (hidden or not).
fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".status") || n.ends_with(".partial")).collect()
}

fn reports() -> Option<Vec<String>> {
    let home = std::env::var_os("HOME")?;
    let dir = Path::new(&home).join("Library/Logs/DiagnosticReports");
    let mut names: Vec<String> = std::fs::read_dir(dir).ok()?
        .filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    Some(names)
}

/// The reports added since `before` that name this fixture, the test binary or retrace: other processes' reports
/// coming and going in the directory are not ours.
fn new_reports(before: &Option<Vec<String>>) -> Vec<String> {
    let (Some(before), Some(after)) = (before, reports()) else { return Vec::new() };
    after.into_iter().filter(|n| !before.contains(n) && (n.contains("clitool") || n.contains("retrace") || n.starts_with("cli-"))).collect()
}

/// Waits until `n` reports that were not there `before` have appeared, 30 s at most, and returns how long it waited. macOS writes a report some time after the
/// crash: a busy Mac has taken 4.2 s, and a report that arrives late reads as one the next run made.
fn await_reports(before: &Option<Vec<String>>, n: usize) -> std::time::Duration {
    let step = std::time::Duration::from_millis(100);
    let mut waited = std::time::Duration::ZERO;
    while new_reports(before).len() < n && waited < std::time::Duration::from_secs(30) {
        std::thread::sleep(step);
        waited += step;
    }
    waited
}

/// Delete the crash reports a native run of the fixture made (by name, in the user's DiagnosticReports).
fn remove_reports(names: &[String]) {
    let Some(home) = std::env::var_os("HOME") else { return };
    for n in names { let _ = std::fs::remove_file(Path::new(&home).join("Library/Logs/DiagnosticReports").join(n)); }
}

fn replay(trace: &Path) -> util::Bounded {
    util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND)
}

/// What each mode's child ends with when replayed: its exit code, a stdout fragment, a stderr fragment.
struct Want { code: i32, out: &'static str, err: &'static str }

/// Native, then recorded under `--children`: the parent equals native's, the children are as expected (a
/// non-nested mode has exactly one, `nest` one and its grandchild), each replays twice to `want`.
fn check(mode: &str, want: Want, nested: bool) {
    let Some(f) = have(mode) else { return };
    // The native run's own crash (segv, abort) is reported by macOS, so the reports are read after it: what the
    // recorded run adds is the difference.
    let before_native = reports();
    let nat = util::run_bounded(&f.cli, &["--exact", mode, "--test-threads=1"], &[], BOUND);
    let mut took = std::time::Duration::ZERO;
    if matches!(mode, "segv" | "abort") {
        took = await_reports(&before_native, 1);
        remove_reports(&new_reports(&before_native));
    }
    let before = reports();
    let dir = fresh_dir(mode);
    let trace = dir.join("t.bin");
    let rec = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), &f.cli,
        "--exact", mode, "--test-threads=1"], &[], BOUND);
    let (nat_out, rec_out) = (String::from_utf8_lossy(&nat.stdout).into_owned(), String::from_utf8_lossy(&rec.stdout).into_owned());
    assert_eq!(rec.code, nat.code, "{mode}: record's exit; stderr {}", rec.stderr);
    assert_eq!(result_line(&rec_out), result_line(&nat_out), "{mode}: record's libtest result is native's");
    // The parent's own replay is native's result too, and starts no child.
    let rp = replay(&trace);
    assert_eq!(rp.code, nat.code, "{mode}: the parent's replay exit; stderr {}", rp.stderr);
    assert_eq!(result_line(&String::from_utf8_lossy(&rp.stdout)), result_line(&nat_out), "{mode}: the parent replays to native's result");

    let names = child_traces(&dir);
    let pat = |n: &str, depth: usize| {
        let rest = n.strip_prefix("t.bin").and_then(|r| r.strip_suffix(".retrace"));
        let Some(rest) = rest else { return false };
        let parts: Vec<&str> = rest.split(".child-").collect();
        parts.len() == depth + 1 && parts[0].is_empty() && parts[1..].iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let want_n = if nested { 2 } else { 1 };
    assert_eq!(names.len(), want_n, "{mode}: child traces {names:?} (stderr {})", rec.stderr);
    assert_eq!(names.iter().filter(|n| pat(n, 1)).count(), 1, "{mode}: one child of the parent: {names:?}");
    if nested { assert_eq!(names.iter().filter(|n| pat(n, 2)).count(), 1, "{mode}: one grandchild: {names:?}"); }
    // The child that ran the mode's own behaviour: the outermost for a flat mode, the grandchild (`clitool ok`)
    // for `nest`, whose child prints the grandchild's output after its own prefix.
    for n in &names {
        let depth = if pat(n, 2) { 2 } else { 1 };
        let (first, second) = (replay(&dir.join(n)), replay(&dir.join(n)));
        assert_eq!((first.code, &first.stdout, &first.stderr), (second.code, &second.stdout, &second.stderr),
            "{mode}: {n} replays twice to the same output");
        let (out, err) = (String::from_utf8_lossy(&first.stdout).into_owned(), first.stderr.clone());
        if nested && depth == 2 {
            assert_eq!((first.code, out.as_str()), (Some(0), "ok\n"), "{mode}: the grandchild's replay; {err}");
        } else {
            assert_eq!(first.code, Some(want.code), "{mode}: {n}'s replay exit; {err}");
            assert!(out.contains(want.out), "{mode}: {n}'s replay stdout {out:?} has {:?}", want.out);
            assert!(err.contains(want.err), "{mode}: {n}'s replay stderr {err:?} has {:?}", want.err);
        }
    }
    assert_eq!(leftovers(&dir), Vec::<String>::new(), "{mode}: no status file or partial is left");
    // A report of the recorded run would take as long as the native one's did: wait twice that, and no less than 4 s, so that a slow Mac can't hide one.
    if matches!(mode, "segv" | "abort") { std::thread::sleep((took * 2).max(std::time::Duration::from_secs(4))); }
    let added = new_reports(&before);
    remove_reports(&added);
    assert_eq!(added, Vec::<String>::new(), "{mode}: no new crash report");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test] fn ok_is_recorded() { check("ok", Want { code: 0, out: "ok\n", err: "" }, false); }
#[test] fn exit2_is_recorded() { check("exit2", Want { code: 2, out: "", err: "bad input" }, false); }
#[test] fn panic_is_recorded() { check("panic", Want { code: 101, out: "", err: "clitool broke" }, false); }
#[test] fn segv_is_recorded() { check("segv", Want { code: 139, out: "", err: "" }, false); }
#[test] fn abort_is_recorded() { check("abort", Want { code: 134, out: "", err: "" }, false); }
#[test] fn echo_is_recorded() { check("echo", Want { code: 0, out: "ping\n", err: "" }, false); }
#[test] fn argv0_is_recorded() { check("argv0", Want { code: 0, out: "renamed-tool\n", err: "" }, false); }
#[test] fn env_is_recorded() { check("env", Want { code: 0, out: "seen\n", err: "" }, false); }
#[test] fn a_recorded_child_records_its_own_child() { check("nest", Want { code: 0, out: "nested: ok\n", err: "" }, true); }

/// 40 spawns: the first 32 are recorded, the other 8 run natively with the reason `cap`, which the parent says
/// under RETRACE_VERBOSE.
#[test]
fn the_cap_is_32_children() {
    let Some(f) = have("the_cap_is_32_children") else { return };
    let dir = fresh_dir("many");
    let trace = dir.join("t.bin");
    let rec = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), &f.cli,
        "--exact", "many", "--test-threads=1"], &[("RETRACE_VERBOSE", "1")], BOUND);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!(rec.code, Some(0), "stderr {}", rec.stderr);
    assert!(result_line(&out).starts_with("test result: ok. 1 passed"), "{out}");
    assert_eq!(child_traces(&dir).len(), 32, "{:?}", child_traces(&dir));
    let capped = rec.stderr.lines().filter(|l| l.contains("runs natively: cap")).count();
    assert_eq!(capped, 8, "natively-run lines for the cap: {}", rec.stderr);
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    let rp = replay(&trace);
    assert_eq!(rp.code, Some(0), "the parent replays: {}", rp.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Final review I2: recording again to the same `-o` replaces the parent, so the children the earlier recording kept
/// are stale: only this run's child is listed and kept.
#[test]
fn a_second_recording_replaces_the_first_ones_children() {
    let Some(f) = have("a_second_recording_replaces_the_first_ones_children") else { return };
    let dir = fresh_dir("again");
    let trace = dir.join("t.bin");
    for _ in 0..2 {
        let rec = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), &f.cli,
            "--exact", "ok", "--test-threads=1"], &[], BOUND);
        assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    }
    assert_eq!(child_traces(&dir).len(), 1, "{:?}", child_traces(&dir));
    let o = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--json"], &[], BOUND);
    let v: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).expect("one JSON line");
    assert_eq!(v["children"].as_array().map(Vec::len), Some(1), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Final review I3: a child the program kills is not a gap. Under `record` no line names it; under `retrace test` the
/// binary is recorded (no fallback line) and its result is native's. (M66: its recording is no longer removed.)
#[test]
fn a_child_the_program_kills_is_not_a_gap() {
    let Some(f) = have("a_child_the_program_kills_is_not_a_gap") else { return };
    let (b, dir) = record_cli(f, "killed", true, "t.bin", "killed-rec");
    assert_eq!(b.code, Some(0), "{}", b.stderr);
    let st = std::fs::read_to_string(dir.join("status")).expect("the status file");
    assert!(!st.contains("children_incomplete"), "no gap in {st}");
    // The program's child (`clitool killed`) is kept. Its own child, the one it killed at once, is kept too (M66, D9)
    // when its recorder had made a file by then, which a kill straight after the spawn does not decide, and never as
    // a partial: the late kill's test (`a_child_its_program_killed_is_kept_and_opens`) pins that it is kept.
    let names = child_traces(&dir);
    assert!(names.iter().any(|n| n.matches(".child-").count() == 1), "{names:?}");
    assert!(names.len() <= 2, "{names:?}");
    assert_eq!(leftovers(&dir), Vec::<String>::new(), "the killed child leaves no partial or status: {:?}", names_in(&dir));
    let _ = std::fs::remove_dir_all(&dir);

    let dir = fresh_dir("rt-killed");
    let r = retrace_test(f, "killed", &dir, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(!r.stderr.contains("not recorded"), "recorded, no fallback line: {}", r.stderr);
    assert!(String::from_utf8_lossy(&r.stdout).contains("test result: ok. 1 passed"), "{}", String::from_utf8_lossy(&r.stdout));
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `debug <trace> --json`'s first line, parsed. The summary's one object.
fn summary_json(trace: &Path) -> serde_json::Value {
    let o = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--json"], &[], BOUND);
    assert_eq!(o.code, Some(0), "debug --json {}: {}", trace.display(), o.stderr);
    let first = String::from_utf8_lossy(&o.stdout).lines().next().map(String::from).unwrap_or_default();
    serde_json::from_str(&first).unwrap_or_else(|e| panic!("{e}: {first}"))
}

/// The pid in a child recording's name: the digits after its last `.child-`.
fn pid_of(name: &str) -> u64 {
    name.strip_suffix(".retrace").and_then(|n| n.rsplit_once(".child-")).and_then(|(_, p)| p.parse().ok()).unwrap_or_else(|| panic!("no pid in {name}"))
}

/// Records `clitool killedlate` (a program that kills its child once the child has started) and returns the directory,
/// the killed grandchild's file name and its parent's: the two recordings of the chain, by the number of `.child-`s.
fn record_killed_late(f: &Fixture, tag: &str) -> (PathBuf, String, String) {
    let (rec, dir) = record_cli(f, "killedlate", false, "t.bin", tag);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    assert!(String::from_utf8_lossy(&rec.stdout).contains("test result: ok. 1 passed"), "{}", String::from_utf8_lossy(&rec.stdout));
    assert!(!rec.stderr.contains("not fully recorded"), "a child its program killed is no gap: {}", rec.stderr);
    let names = child_traces(&dir);
    assert_eq!(names.len(), 2, "the child and the grandchild it killed are both kept: {names:?}");
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    let killed = names.iter().find(|n| n.matches(".child-").count() == 2).cloned().unwrap_or_else(|| panic!("no grandchild in {names:?}"));
    let parent = names.iter().find(|n| n.matches(".child-").count() == 1).cloned().unwrap_or_else(|| panic!("no child in {names:?}"));
    assert!(killed.starts_with(parent.strip_suffix(".retrace").unwrap()), "{killed} follows {parent}");
    (dir, killed, parent)
}

/// M66 (D9): the program kills a child that has run, and the child's recording, torn where the signal ended its recorder,
/// is kept under its final name. `debug` opens it and says who killed it and at which of the parent's landmarks; its
/// `continue` stops at the last record and says so; `replay` ends at the incomplete line naming the kill, with exit 4.
#[test]
fn a_child_its_program_killed_is_kept_and_opens() {
    let Some(f) = have("a_child_its_program_killed_is_kept_and_opens") else { return };
    let (dir, killed, parent) = record_killed_late(f, "kill-late");
    let trace = dir.join(&killed);

    // The landmark of the parent's kill, and the child's last landmark, read from the recordings themselves.
    let (pev, _) = retrace_trace::Reader::open_checked(dir.join(&parent)).unwrap();
    let kill = pev.iter().position(|e| matches!(e, retrace_trace::Event::Syscall { num: 37, args, err: false, .. }
        if args[0] as u32 as u64 == pid_of(&killed) && args[1] == 9)).expect("the parent's kill of the child");
    let (cev, _) = retrace_trace::Reader::open_checked(&trace).unwrap();
    assert!(!cev.iter().any(|e| matches!(e, retrace_trace::Event::Exit { .. } | retrace_trace::Event::Crash { .. } | retrace_trace::Event::Signal { .. })),
        "the killed child's recording has no ending");
    assert!(cev.len() > 100, "it recorded its start before the kill: {} records", cev.len());

    // `debug` opens it: the summary says how it ended, naming the parent recording and its landmark.
    let v = summary_json(&trace);
    assert_eq!(v["ended"]["kind"], "killed", "{v}");
    assert_eq!(v["ended"]["parent"], parent.as_str(), "{v}");
    assert_eq!(v["ended"]["at"], kill, "the parent's landmark of the kill: {v}");
    assert_eq!(v["ended"]["landmark"], cev.len(), "{v}");
    assert!(v.get("ending").is_none(), "a recording without an ending has no `ending`: {v}");
    assert_eq!(v["programs"].as_array().map(Vec::len), Some(1), "{v}");
    let how = format!("killed by the program that started it ({parent} at landmark {kill})");
    let t = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap()], &[], BOUND);
    assert_eq!(t.code, Some(0), "{}", t.stderr);
    let text = String::from_utf8_lossy(&t.stdout).into_owned();
    assert!(text.lines().any(|l| l == format!("ended: {how}")), "{text}");

    // A command that runs past the last record stops there and says so, in both modes of `debug` and for `goto`.
    let c = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--script", "continue; continue"], &[], BOUND);
    assert_eq!(c.code, Some(0), "{}", c.stderr);
    let out = String::from_utf8_lossy(&c.stdout).into_owned();
    assert_eq!(out.lines().filter(|l| *l == format!("the recording ends here: {how}")).count(), 2, "{out}");
    let g = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--script",
        &format!("goto {} 0; goto {} 99999999", cev.len() + 7, cev.len())], &[], BOUND);
    assert_eq!(g.code, Some(0), "goto past the last record stops at it: {}", g.stderr);
    let out = String::from_utf8_lossy(&g.stdout).into_owned();
    assert_eq!(out.lines().filter(|l| *l == format!("the recording ends here: {how}")).count(), 2, "{out}");
    assert_eq!(out.lines().filter(|l| l.starts_with(&format!("at ({}, ", cev.len()))).count(), 2, "{out}");

    // `replay` runs it to its last record, prints what the child had printed, and ends at the line that names the kill.
    let r = replay(&trace);
    assert_eq!(r.code, Some(4), "{}", r.stderr);
    let want = format!("retrace: incomplete recording: it ends at landmark {}, where its process was killed by the program that started it ({parent} at landmark {kill}) - see https://github.com/NMitchem/retrace/blob/main/docs/walls.md#incomplete-recordings", cev.len());
    assert_eq!(r.stderr.lines().last(), Some(want.as_str()), "{}", r.stderr);
    assert!(!r.stderr.contains("DIVERGENCE"), "{}", r.stderr);
    assert!(String::from_utf8_lossy(&r.stdout).contains("spinning"), "the child's own output up to the kill: {:?}", String::from_utf8_lossy(&r.stdout));

    // The parent's own summary lists the child and says what happened to it.
    let pv = summary_json(&dir.join(&parent));
    let kids = pv["children"].as_array().unwrap_or_else(|| panic!("the child lists its own child: {pv}"));
    assert_eq!(kids.len(), 1, "{pv}");
    assert_eq!(kids[0]["ended"], how.as_str(), "{pv}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A child's recording moved away from its parent's. `debug` on it alone says it stops without an ending,
/// names no parent and no stale path, and does not crash; `replay` ends at the generic incomplete line.
#[test]
fn a_child_recording_alone_says_it_stops_without_an_ending() {
    let Some(f) = have("a_child_recording_alone_says_it_stops_without_an_ending") else { return };
    let (dir, killed, parent) = record_killed_late(f, "kill-alone");
    let alone = fresh_dir("alone");
    let trace = alone.join(&killed);
    std::fs::copy(dir.join(&killed), &trace).unwrap();
    let (cev, _) = retrace_trace::Reader::open_checked(&trace).unwrap();

    let v = summary_json(&trace);
    assert_eq!(v["ended"]["kind"], "stopped", "{v}");
    assert_eq!(v["ended"]["landmark"], cev.len(), "{v}");
    assert!(v["ended"].get("parent").is_none() && v["ended"].get("at").is_none(), "{v}");
    let t = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--script", "summary; continue"], &[], BOUND);
    assert_eq!(t.code, Some(0), "{}", t.stderr);
    let (out, err) = (String::from_utf8_lossy(&t.stdout).into_owned(), t.stderr.clone());
    let how = "it stops without an ending: its process was killed, or its recorder stopped";
    assert!(out.lines().any(|l| l == format!("ended: {how}")), "{out}");
    assert!(out.lines().any(|l| l == format!("the recording ends here: {how}")), "{out}");
    for said in [&out, &err] {
        assert!(!said.contains(&parent) && !said.contains(dir.to_str().unwrap()), "no stale parent in: {said}");
    }
    let r = replay(&trace);
    assert_eq!(r.code, Some(4), "{}", r.stderr);
    let last = r.stderr.lines().last().unwrap_or_default().to_string();
    assert!(last.starts_with(&format!("retrace: incomplete recording: it ends at landmark {} (pc 0x", cev.len())), "{last}");
    assert!(!last.contains("killed"), "{last}");
    let _ = std::fs::remove_dir_all(&alone);
    let _ = std::fs::remove_dir_all(&dir);
}

/// At an outside read: a child's recording moved away from its parent's. `debug` on it alone, at a byte it read from the
/// parent, says that program was not recorded: its `recording` is null, nothing crashes, and no path of the directory it came from is named.
/// (The other end's recording is the parent's, one directory away; a stale path there would be a lie about where the recording is.)
#[test]
fn a_child_recording_moved_alone_says_its_peer_was_not_recorded() {
    let dir = fresh_dir("peer-from");
    let trace = dir.join("t.bin");
    let rec = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), retrace_guest::OUTSIDE_DYN, "exchange", retrace_guest::TCP_PEER_DYN], &[], BOUND);
    assert_eq!(rec.code, Some(0), "{}\n{}", rec.stderr, String::from_utf8_lossy(&rec.stdout));
    let names = child_traces(&dir);
    assert_eq!(names.len(), 1, "{names:?}");
    let alone = fresh_dir("peer-alone");
    let moved = alone.join(&names[0]);
    std::fs::copy(dir.join(&names[0]), &moved).unwrap();
    // The byte the child read last: the parent's "ack ping\n" ends at offset 8.
    let conns = util::conns::connections(&moved);
    assert_eq!(conns.len(), 1);
    let (c, r) = (&conns[0], conns[0].reads.last().unwrap());
    let go = format!("goto {} 0; last-write {:#x} 1", r.landmark, r.buf);
    let said = |json: bool| {
        let mut args = vec!["debug", moved.to_str().unwrap()];
        if json { args.push("--json"); }
        args.extend(["--script", &go]);
        let d = util::run_bounded(util::bin(), &args, &[], BOUND);
        assert_eq!(d.code, Some(0), "{}", d.stderr);
        (String::from_utf8_lossy(&d.stdout).into_owned(), d.stderr.clone())
    };
    let (out, err) = said(true);
    let last: serde_json::Value = serde_json::from_str(out.lines().last().unwrap()).unwrap();
    let rv = &last["received"];
    assert_eq!(rv["outside"], true, "{last}");
    assert_eq!(rv["offset"], 8, "{last}");
    assert!(rv["recording"].is_null() && rv.get("candidates").is_none(), "{last}");
    let (text, err2) = said(false);
    let want = format!("it came from another program over {} <-> {}, byte 8 of what it sent; that program was not recorded",
        util::conns::show(&c.conn.local), util::conns::show(&c.conn.peer));
    assert!(text.lines().any(|l| l == want), "want {want:?} in:\n{text}");
    for said in [&out, &err, &text, &err2] {
        assert!(!said.contains(dir.to_str().unwrap()), "no path of the parent's directory in: {said}");
    }
    let _ = std::fs::remove_dir_all(&alone);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Final review M1: a program that changes directory (the test binary's own `chdir /`) must not move where its children are kept: with a relative `-o`
/// the child's partial is still renamed to its final name.
#[test]
fn a_program_that_changes_directory_still_keeps_its_children() {
    let Some(f) = have("a_program_that_changes_directory_still_keeps_its_children") else { return };
    let dir = fresh_dir("cdok");
    let rec = util::run_in(&dir, &["record", "--children", "-o", "t.bin", &f.cli, "--exact", "cdok", "--test-threads=1"], &[], BOUND);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    assert!(String::from_utf8_lossy(&rec.stdout).contains("test result: ok. 1 passed"), "{}", String::from_utf8_lossy(&rec.stdout));
    // The `clitool ok` it runs after the program's `chdir /`: kept under its final name beside the relative `-o`.
    let names = child_traces(&dir);
    assert_eq!(names.len(), 1, "{:?}", names_in(&dir));
    assert!(names[0].starts_with("t.bin.child-"), "{names:?}");
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Without `--children` nothing is recorded: M63's native child, as before.
#[test]
fn without_children_no_child_is_recorded() {
    let Some(f) = have("without_children_no_child_is_recorded") else { return };
    let dir = fresh_dir("plain");
    let trace = dir.join("t.bin");
    let rec = util::run_bounded(util::bin(), &["record", "-o", trace.to_str().unwrap(), &f.cli, "--exact", "ok", "--test-threads=1"], &[], BOUND);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    assert_eq!(child_traces(&dir), Vec::<String>::new());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "only the parent's trace");
    let _ = std::fs::remove_dir_all(&dir);
}

fn spawn_dyn(mode: &str, sib: Option<&str>, tag: &str) -> (util::Bounded, PathBuf, PathBuf) {
    let dir = fresh_dir(tag);
    let trace = dir.join("t.bin");
    let mark = dir.join("mark");
    std::fs::write(&mark, b"").unwrap();
    let mut env = vec![("SPAWN_MARK", mark.to_str().unwrap()), ("RETRACE_VERBOSE", "1")];
    if let Some(s) = sib { env.push(("SPAWN_SIB", s)); }
    let rec = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), retrace_guest::SPAWN_DYN, mode], &env, BOUND);
    (rec, dir, trace)
}

/// Outside a cargo layout the root is the program's own directory: `/bin/sh` is outside it.
#[test]
fn a_program_outside_the_root_runs_natively() {
    let (rec, dir, _) = spawn_dyn("echo", None, "outside");
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    assert!(String::from_utf8_lossy(&rec.stdout).contains("exit=0"), "{:?}", String::from_utf8_lossy(&rec.stdout));
    assert_eq!(child_traces(&dir), Vec::<String>::new());
    assert!(rec.stderr.contains("/bin/sh") && rec.stderr.contains("runs natively: rule"), "{}", rec.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A sibling in the program's own directory is recorded: its trace replays to its own output and exit.
#[test]
fn a_sibling_in_the_programs_directory_is_recorded() {
    let (rec, dir, _) = spawn_dyn("sib", Some(retrace_guest::CHILD_DYN), "sib");
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    assert!(rec.stderr.contains("exit=3"), "{}", rec.stderr);
    let names = child_traces(&dir);
    assert_eq!(names.len(), 1, "{names:?} {}", rec.stderr);
    assert!(!rec.stderr.contains("runs natively"), "{}", rec.stderr);
    let r = replay(&dir.join(&names[0]));
    assert_eq!(r.code, Some(3), "{}", r.stderr);
    assert_eq!(String::from_utf8_lossy(&r.stdout), "child exit3\n");
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same sibling, given descriptor 3 by a dup2 action, runs natively: the recorder could not hand its guest a 3.
#[test]
fn a_child_given_descriptor_3_runs_natively() {
    let (rec, dir, _) = spawn_dyn("sib3", Some(retrace_guest::CHILD_DYN), "sib3");
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    assert!(rec.stderr.contains("exit=3"), "{}", rec.stderr);
    assert_eq!(child_traces(&dir), Vec::<String>::new());
    assert!(rec.stderr.contains("runs natively: fds"), "{}", rec.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The program's own result lines: stderr without retrace's.
fn program_lines(stderr: &str) -> Vec<String> {
    stderr.lines().filter(|l| !l.starts_with("retrace:") && !l.starts_with("[retrace")).map(String::from).collect()
}

/// A spawn the rule refuses runs natively with its reason, and the program's own lines and exit are native's.
fn refused(mode: &str, reason: &str) {
    let mark = fresh_dir(&format!("{mode}-native")).join("mark");
    std::fs::write(&mark, b"").unwrap();
    let nat = util::run_bounded(retrace_guest::SPAWN_DYN, &[mode], &[("SPAWN_MARK", mark.to_str().unwrap()),
        ("SPAWN_SIB", retrace_guest::CHILD_DYN)], BOUND);
    let (rec, dir, _) = spawn_dyn(mode, Some(retrace_guest::CHILD_DYN), mode);
    assert_eq!(nat.code, Some(0), "native {mode}: {}", nat.stderr);
    assert_eq!(rec.code, nat.code, "{mode}: {}", rec.stderr);
    assert_eq!(program_lines(&rec.stderr), program_lines(&nat.stderr), "{mode}: the program's own lines are native's");
    assert!(program_lines(&nat.stderr).contains(&"exit=3".to_string()), "{mode}: native's lines {}", nat.stderr);
    assert_eq!(child_traces(&dir), Vec::<String>::new(), "{mode}: no child trace");
    assert!(rec.stderr.contains(&format!("runs natively: {reason}")), "{mode}: {}", rec.stderr);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(mark.parent().unwrap());
}

/// A program that closed its own stdout, or a spawn that closes 1, would start the recorder with 1 closed, so the
/// recorder's own files would take that number: both run natively (I1).
#[test] fn a_program_with_its_stdout_closed_starts_its_child_natively() { refused("sibclose1", "fds"); }
#[test] fn a_close_action_on_a_standard_descriptor_starts_its_child_natively() { refused("sibcloseact", "fds"); }
#[test] fn an_ignored_signal_starts_the_child_natively() { refused("sibsig", "signals"); }
#[test] fn its_own_process_group_starts_the_child_natively() { refused("sibpg", "pgroup"); }

/// `clitool`'s test binary `mode`, recorded under `--children` (with `--status <dir>/status` when `status`), in a
/// fresh directory, to `<dir>/<out>`.
fn record_cli(f: &Fixture, mode: &str, status: bool, out: &str, tag: &str) -> (util::Bounded, PathBuf) {
    let dir = fresh_dir(tag);
    let (trace, st) = (dir.join(out), dir.join("status"));
    let mut args = vec!["record", "--children"];
    if status { args.extend(["--status", st.to_str().unwrap()]); }
    args.extend(["-o", trace.to_str().unwrap(), &f.cli, "--exact", mode, "--test-threads=1"]);
    (util::run_bounded(util::bin(), &args, &[], BOUND), dir)
}

/// A child that walls halfway (`clitool bind`): the parent recorder names it in one line, and in the status JSON as
/// `children_incomplete`; the child's partial is kept as its trace and its status file is gone.
#[test]
fn a_child_that_walls_is_named_in_the_line_and_the_status() {
    let Some(f) = have("a_child_that_walls_is_named_in_the_line_and_the_status") else { return };
    let (b, dir) = record_cli(f, "bind", false, "t.bin", "wall-line");
    assert!(b.stderr.contains("was not fully recorded: retrace: unsupported"), "{}", b.stderr);
    assert!(b.stderr.lines().any(|l| l.starts_with("retrace: child ") && l.contains("clitool")), "{}", b.stderr);
    assert_eq!(child_traces(&dir).len(), 1);
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);

    let (b, dir) = record_cli(f, "bind", true, "t.bin", "wall-status");
    assert!(!b.stderr.contains("was not fully recorded"), "a --status recorder is quiet: {}", b.stderr);
    let st = std::fs::read_to_string(dir.join("status")).expect("the status file");
    let v: serde_json::Value = serde_json::from_str(&st).unwrap_or_else(|e| panic!("{e}: {st}"));
    let gaps = v["children_incomplete"].as_array().unwrap_or_else(|| panic!("no children_incomplete in {st}"));
    assert_eq!(gaps.len(), 1, "{st}");
    assert!(gaps[0]["program"].as_str().unwrap().ends_with("clitool"), "{st}");
    assert!(gaps[0]["line"].as_str().unwrap().starts_with("retrace: unsupported"), "{st}");
    assert!(gaps[0]["pid"].as_i64().unwrap() > 0);
    assert_eq!(leftovers(&dir), Vec::<String>::new(), "no child status file (the recorder's own is `status`)");
    let _ = std::fs::remove_dir_all(&dir);
}

/// R3: a grandchild's wall makes its parent (the child) incomplete for the top recorder.
#[test]
fn a_grandchild_that_walls_makes_its_parent_incomplete() {
    let Some(f) = have("a_grandchild_that_walls_makes_its_parent_incomplete") else { return };
    let (b, dir) = record_cli(f, "nestbind", true, "t.bin", "grandwall");
    let st = std::fs::read_to_string(dir.join("status")).expect("the status file");
    let v: serde_json::Value = serde_json::from_str(&st).unwrap();
    let gaps = v["children_incomplete"].as_array().unwrap_or_else(|| panic!("no children_incomplete in {st}\n{}", b.stderr));
    assert_eq!(gaps.len(), 1, "only the child is listed: {st}");
    assert_eq!(gaps[0]["line"], "a child process of it was not fully recorded", "{st}");
    let names = child_traces(&dir);
    assert_eq!(names.len(), 2, "child and grandchild traces are kept: {names:?}");
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// R2: a recorder whose own trace is a `.partial` (the runner's) leaves its children's partials unrenamed, and still
/// reads and removes their status files.
#[test]
fn a_partial_recorder_leaves_its_childrens_partials() {
    let Some(f) = have("a_partial_recorder_leaves_its_childrens_partials") else { return };
    let (b, dir) = record_cli(f, "ok", true, ".t.retrace.partial", "partial");
    assert_eq!(b.code, Some(0), "{}", b.stderr);
    let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert!(names.iter().any(|n| n.starts_with(".t.child-") && n.ends_with(".retrace.partial")), "{names:?}");
    assert!(!names.iter().any(|n| n.starts_with("t.child-")), "none renamed: {names:?}");
    assert!(!names.iter().any(|n| n.contains(".child-") && n.contains(".status")), "child statuses removed: {names:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- M63b Task 3: `retrace test` keeps, drops and retains a test binary with its children ----

/// The runner's own environment: PATH and HOME for the debugger's tools, TMPDIR, `RETRACE_DIR`, and the row's pairs.
fn runner_env<'a>(dir: &'a str, extra: &[(&'a str, &'a str)]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for k in ["PATH", "HOME", "TMPDIR"] {
        if let Ok(x) = std::env::var(k) { v.push((k.into(), x)); }
    }
    v.push(("RETRACE_DIR".into(), dir.into()));
    v.extend(extra.iter().map(|(k, x)| (k.to_string(), x.to_string())));
    v
}

/// `retrace test <cli> --exact <mode>` with `dir` as the trace directory and children on (`RETRACE_CHILDREN=1`),
/// unless the row sets that variable itself.
fn retrace_test(f: &Fixture, mode: &str, dir: &Path, extra: &[(&str, &str)]) -> util::Bounded {
    let mut extra = extra.to_vec();
    if !extra.iter().any(|(k, _)| *k == "RETRACE_CHILDREN") { extra.push(("RETRACE_CHILDREN", "1")); }
    retrace_test_raw(f, mode, dir, &extra)
}

/// The same with exactly the row's variables: `RETRACE_CHILDREN` stays unset unless a pair sets it.
fn retrace_test_raw(f: &Fixture, mode: &str, dir: &Path, extra: &[(&str, &str)]) -> util::Bounded {
    retrace_test_with(&f.cli, &["--exact", mode, "--test-threads=1"], dir, extra)
}

/// `retrace test <program> <args…>` with exactly the row's variables.
fn retrace_test_with(program: &str, args: &[&str], dir: &Path, extra: &[(&str, &str)]) -> util::Bounded {
    let d = dir.to_str().unwrap();
    let env = runner_env(d, extra);
    let envr: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut a = vec!["test", program];
    a.extend_from_slice(args);
    util::run_bounded(util::bin(), &a, &envr, BOUND)
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// Processes whose arguments contain `dir`, which only this test's own recorders have.
fn running_with(dir: &Path) -> usize {
    let o = std::process::Command::new("pgrep").arg("-f").arg(dir.to_str().unwrap()).output().expect("run pgrep");
    String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.trim().is_empty()).count()
}

/// The kept parents and children in `dir`: every child's name starts with one parent's stem and `.child-`.
fn families(dir: &Path) -> (Vec<String>, Vec<String>) {
    let all = names_in(dir);
    let (kids, parents): (Vec<String>, Vec<String>) = all.into_iter().partition(|n| n.contains(".child-"));
    for k in &kids {
        assert!(parents.iter().any(|p| k.starts_with(&format!("{}.child-", p.strip_suffix(".retrace").unwrap_or(p)))),
            "child {k} follows none of {parents:?}");
        assert!(k.ends_with(".retrace"), "{k}");
    }
    (parents, kids)
}

#[test]
fn a_passing_test_leaves_no_file() {
    let Some(f) = have("a_passing_test_leaves_no_file") else { return };
    let dir = fresh_dir("rt-ok");
    let r = retrace_test(f, "ok", &dir, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(!r.stderr.contains("not recorded"), "{}", r.stderr);
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A failing test with a child keeps the parent and exactly its child, named for it; a second failure keeps a
/// second family beside the first.
#[test]
fn a_failing_test_keeps_its_children_beside_it() {
    let Some(f) = have("a_failing_test_keeps_its_children_beside_it") else { return };
    let dir = fresh_dir("rt-panic");
    let r = retrace_test(f, "panic", &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 1), "{:?}", names_in(&dir));
    assert!(kids[0].starts_with(parents[0].strip_suffix(".retrace").unwrap()), "{kids:?} {parents:?}");
    assert!(replay(&dir.join(&kids[0])).code == Some(101), "the child's trace replays to its panic");
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    let r = retrace_test(f, "panic", &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (2, 2), "{:?}", names_in(&dir));
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// `RETRACE_CHILDREN=0` keeps the parent alone: one parent, no child, no rerun line and no `child` line.
#[test]
fn children_off_keeps_the_parent_alone() {
    let Some(f) = have("children_off_keeps_the_parent_alone") else { return };
    let dir = fresh_dir("rt-nochild0");
    let r = retrace_test_raw(f, "panic", &dir, &[("RETRACE_CHILDREN", "0")]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 0), "{:?}", names_in(&dir));
    assert_eq!(leftovers(&dir), Vec::<String>::new());
    assert!(!r.stderr.lines().any(|l| l.starts_with("retrace: child ") || l.starts_with("retrace: running")), "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A child that walls (`clitool bind`) means nothing usable: one line naming it, the native run's results, no file.
#[test]
fn a_child_that_walls_runs_the_binary_natively() {
    let Some(f) = have("a_child_that_walls_runs_the_binary_natively") else { return };
    let dir = fresh_dir("rt-bind");
    let r = retrace_test(f, "bind", &dir, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let lines: Vec<&str> = r.stderr.lines().filter(|l| l.starts_with("retrace: not recorded")).collect();
    assert_eq!(lines.len(), 1, "{}", r.stderr);
    assert!(lines[0].starts_with("retrace: not recorded (a child process, clitool, stopped at: ") 
        && lines[0].contains("): the output above is from the partial recorded run; running cli-") && lines[0].ends_with(" natively"), "{}", lines[0]);
    assert!(String::from_utf8_lossy(&r.stdout).contains("test result: ok. 1 passed"), "{}", String::from_utf8_lossy(&r.stdout));
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A test that returns while its child still runs: the child is no gap (the runner ends it), the run is recorded as any
/// passing run, and nothing of it is left running or on disk.
#[test]
fn a_child_that_outlives_its_test_is_no_gap() {
    let Some(f) = have("a_child_that_outlives_its_test_is_no_gap") else { return };
    let dir = fresh_dir("rt-orphan");
    let r = retrace_test(f, "orphan", &dir, &[("CLITOOL_SPINS", "3000000")]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(!r.stderr.contains("not recorded"), "{}", r.stderr);
    assert!(String::from_utf8_lossy(&r.stdout).contains("test result: ok. 1 passed"), "{}", String::from_utf8_lossy(&r.stdout));
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A child whose recorder died is not taken for one that was left running: the run falls back.
#[test]
fn a_child_whose_recorder_dies_is_still_a_gap() {
    let Some(f) = have("a_child_whose_recorder_dies_is_still_a_gap") else { return };
    let dir = fresh_dir("rt-dies");
    let r = retrace_test(f, "recorderdies", &dir, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stderr.lines().any(|l| l.starts_with(
        "retrace: not recorded (a child process, clitool, stopped at: no status was written: the child recorder did not finish)")),
        "{}", r.stderr);
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Plain `record --children` ends nothing that natively goes on: a child still running when the program ends is not
/// fully recorded, says so, and records on to its own end, leaving no status file.
#[test]
fn a_plain_record_says_a_child_was_still_running_and_leaves_it() {
    let Some(f) = have("a_plain_record_says_a_child_was_still_running_and_leaves_it") else { return };
    let dir = fresh_dir("plain-orphan");
    let trace = dir.join("t.bin");
    let a = ["record", "--children", "-o", trace.to_str().unwrap(), &f.cli, "--exact", "orphan", "--test-threads=1"];
    let stop = dir.join("stop");
    let env = [("CLITOOL_SPINS", "100000000"), ("CLITOOL_UNTIL", stop.to_str().unwrap())];
    let b = util::run_bounded(util::bin(), &a, &env, BOUND);
    assert_eq!(b.code, Some(0), "{}", b.stderr);
    assert!(b.stderr.lines().any(|l| l.starts_with("retrace: child ") && l.ends_with(
        "clitool) was not fully recorded: it was still running when the program that started it ended")), "{}", b.stderr);
    assert!(running_with(&dir) > 0, "the child goes on: {:?}", names_in(&dir));
    std::fs::write(&stop, b"").unwrap();
    for _ in 0..3000 {
        if running_with(&dir) == 0 { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(running_with(&dir), 0, "the child ends by itself");
    assert_eq!(leftovers(&dir), Vec::<String>::new(), "no status file is left: {:?}", names_in(&dir));
    let kids = child_traces(&dir);
    assert_eq!(kids.len(), 1, "{:?}", names_in(&dir));
    let r = replay(&dir.join(&kids[0]));
    assert_eq!((r.code, String::from_utf8_lossy(&r.stdout).as_ref()), (Some(0), "slept\n"), "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// End the processes that a native run of a test left running: the ones whose command starts with `program`, a binary of
/// this run's own fixture copy. Returns their command lines.
fn end_native_leftovers(program: &str) -> Vec<String> {
    let ps = std::process::Command::new("ps").args(["-axo", "pid=,command="]).output().expect("run ps");
    let mut ended = Vec::new();
    for l in String::from_utf8_lossy(&ps.stdout).lines() {
        let Some((pid, command)) = l.trim().split_once(' ') else { continue };
        if command.trim().split(' ').next() != Some(program) { continue; }
        // SAFETY: kill(2) of a process running a binary only this test run has, which this test's run started.
        unsafe { libc::kill(pid.parse().expect("a pid"), libc::SIGKILL); }
        ended.push(command.trim().to_string());
    }
    ended
}

/// What a child that its parent's program ended without killing or collecting says, from the three commands that say how
/// a recording ended.
fn assert_uncollected(parent: &Path, child: &Path) {
    let parent_name = parent.file_name().unwrap().to_str().unwrap();
    let said = format!("the program that started it ({parent_name}) ended without killing it or collecting its exit");
    let v = summary_json(child);
    assert_eq!(v["ended"]["kind"], "stopped", "{v}");
    assert_eq!(v["ended"]["parent"], parent_name, "{v}");
    let landmark = v["ended"]["landmark"].as_u64().unwrap_or_else(|| panic!("no landmark in {v}"));
    let r = replay(child);
    assert_eq!(r.code, Some(4), "{}", r.stderr);
    let replayed = format!("it ends at landmark {landmark}, where its process stops: the program that started it ({parent_name}) \
        ended without killing it or collecting its exit");
    assert!(r.stderr.contains(&replayed), "{}", r.stderr);
    let p = summary_json(parent);
    assert_eq!(p["children"][0]["ended"], format!("stops without an ending: {said}").as_str(), "{p}");
}

/// A child that had stopped before its parent ended looks, in the parent's recording, like one that was still running:
/// nothing that opens it says it was. One stopped at a wall replay does not meet, one ended by another program.
#[test]
fn a_child_that_had_already_stopped_is_not_said_to_be_running() {
    let Some(f) = have("a_child_that_had_already_stopped_is_not_said_to_be_running") else { return };
    let tool = Path::new(&f.cli).parent().unwrap().parent().unwrap().join("clitool");
    for (mode, why) in [("leavewalled", "retrace: unsupported: chroot"), ("leavekilled", "no status was written")] {
        let dir = fresh_dir(mode);
        let trace = dir.join("t.bin");
        let b = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), tool.to_str().unwrap(), mode], &[], BOUND);
        assert_eq!(b.code, Some(0), "{mode}: {}", b.stderr);
        assert!(b.stderr.lines().any(|l| l.starts_with("retrace: child ") && l.contains("was not fully recorded") && l.contains(why)),
            "{mode}: {}", b.stderr);
        let kids = child_traces(&dir);
        assert_eq!(kids.len(), 1, "{mode}: {:?}", names_in(&dir));
        assert_uncollected(&trace, &dir.join(&kids[0]));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// A run that falls back while another child recorder is still at work leaves nothing running and nothing on disk.
#[test]
fn a_run_that_falls_back_beside_a_running_child_leaves_nothing() {
    let Some(f) = have("a_run_that_falls_back_beside_a_running_child_leaves_nothing") else { return };
    let dir = fresh_dir("rt-wallbeside");
    let r = retrace_test(f, "wallbeside", &dir, &[]);
    let tool = Path::new(&f.cli).parent().unwrap().parent().unwrap().join("clitool");
    end_native_leftovers(tool.to_str().unwrap());
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(r.stderr.lines().any(|l| l.starts_with("retrace: not recorded (a child process, clitool, stopped at: unsupported: bind")),
        "{}", r.stderr);
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A name `retrace test` uses for its own recordings, given by hand: there is no runner, so nothing is stopped.
#[test]
fn a_plain_record_to_a_hidden_partial_name_stops_nothing() {
    let Some(f) = have("a_plain_record_to_a_hidden_partial_name_stops_nothing") else { return };
    let dir = fresh_dir("plain-hidden");
    let trace = dir.join(".x.retrace.partial");
    let a = ["record", "--children", "-o", trace.to_str().unwrap(), &f.cli, "--exact", "orphan", "--test-threads=1"];
    let stop = dir.join("stop");
    let env = [("CLITOOL_SPINS", "100000000"), ("CLITOOL_UNTIL", stop.to_str().unwrap())];
    let b = util::run_bounded(util::bin(), &a, &env, BOUND);
    assert_eq!(b.code, Some(0), "{}", b.stderr);
    assert!(b.stderr.lines().any(|l| l.ends_with("it was still running when the program that started it ended")), "{}", b.stderr);
    let ps = std::process::Command::new("ps").args(["-axo", "state=,command="]).output().expect("run ps");
    let states: Vec<String> = String::from_utf8_lossy(&ps.stdout).lines().filter(|l| l.contains(dir.to_str().unwrap()))
        .map(str::to_string).collect();
    assert!(!states.is_empty() && states.iter().all(|l| !l.trim_start().starts_with('T')), "the child goes on: {states:?}");
    std::fs::write(&stop, b"").unwrap();
    for _ in 0..3000 {
        if running_with(&dir) == 0 { break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(running_with(&dir), 0, "the child ends by itself");
    assert!(!names_in(&dir).iter().any(|n| n.ends_with(".status")), "{:?}", names_in(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A server that is left running and had started a program of its own: both recordings are kept.
#[test]
fn a_server_left_running_keeps_its_recording_and_its_childs() {
    let Some(f) = have("a_server_left_running_keeps_its_recording_and_its_childs") else { return };
    let dir = fresh_dir("rt-left");
    let r = retrace_test_raw(f, "leftserver", &dir, &[]);
    // The confirming native run leaves its own two processes, as `cargo test` would.
    let tool = Path::new(&f.cli).parent().unwrap().parent().unwrap().join("clitool");
    end_native_leftovers(tool.to_str().unwrap());
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![format!("{BEFORE}leftserver"), after_kept(": leftserver")], "{}", r.stderr);
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    nothing_left(&dir);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 2), "{:?}", names_in(&dir));
    let server = kids.iter().find(|n| n.matches(".child-").count() == 1).unwrap_or_else(|| panic!("{kids:?}"));
    let under = kids.iter().find(|n| n.matches(".child-").count() == 2).unwrap_or_else(|| panic!("{kids:?}"));
    assert_uncollected(&dir.join(&parents[0]), &dir.join(server));
    // Its own child's parent has no ending, so nothing shows what became of it: today's words.
    let v = summary_json(&dir.join(under));
    assert_eq!(v["ended"]["kind"], "stopped", "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `examples/orders` with its guard taken out of the test: the server is still waiting in `accept` when the test fails.
/// The kept recording has it, and `explain` names the server's line.
#[test]
fn explain_names_the_line_of_a_server_that_was_left_running() {
    let name = "explain_names_the_line_of_a_server_that_was_left_running";
    let Some(cargo) = cargo_path() else { util::announce(&format!("SKIPPED {name}: cargo did not run. This gate did NOT run.")); return };
    let src = copy_fixture(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/orders/Cargo.toml"), "orders-nodrop");
    let test = src.join("tests/orders.rs");
    let text = std::fs::read_to_string(&test).unwrap();
    let (from, to) = (text.find("impl Drop for Server").expect("the guard"), text.find("#[test]").expect("the test"));
    std::fs::write(&test, format!("{}{}", &text[..from], &text[to..])).unwrap();
    let o = std::process::Command::new(&cargo).args(["build", "--offline", "--tests", "--message-format=json"]).current_dir(&src)
        .output().expect("run cargo");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let binary = String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["target"]["kind"][0] == "test").and_then(|v| v["executable"].as_str().map(String::from)).expect("the test binary");
    let server_binary = Path::new(&binary).parent().unwrap().parent().unwrap().join("orders");
    let line = 1 + std::fs::read_to_string(src.join("src/main.rs")).unwrap().lines().position(|l| l.contains("// one more item")).unwrap();

    let dir = fresh_dir("rt-orders");
    let r = retrace_test_with(&binary, &["--exact", "an_order_is_accepted", "--test-threads=1"], &dir, &[]);
    // The confirming native run leaves its own server, as `cargo test` would.
    let native = end_native_leftovers(server_binary.to_str().unwrap());
    assert!(native.len() <= 1, "{native:?}");
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert!(r.stderr.contains("; the recording kept has its child processes"), "{}", r.stderr);
    assert!(!r.stderr.contains("not recorded"), "{}", r.stderr);
    assert!(r.stderr.lines().any(|l| l.starts_with("retrace:   201 was computed from 200, the value the assert expected, at ")
        && l.ends_with(&format!("/src/main.rs:{line}"))), "{}", r.stderr);
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    nothing_left(&dir);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 1), "{:?}", names_in(&dir));
    assert_uncollected(&dir.join(&parents[0]), &dir.join(&kids[0]));
    let _ = std::fs::remove_dir_all(&dir);
    remove_fixture_copy(&src);
}

/// `examples/orders` made a server that handles one request and then does `ending`; its
/// test, which keeps the guard that kills the server, fails once the server's recording holds the record of tag
/// `tag_of_ending` (`Event::Exit` is 2, `Event::Crash` 3), so the kill lands before the final memory is written: the server's recorder waits 3 s there, as its
/// environment is the one the test gives the server. The copy,
/// and its test binary.
fn oneshot_orders(cargo: &str, tag: &str, ending: &str, tag_of_ending: u32) -> (PathBuf, String) {
    let src = copy_fixture(concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/orders/Cargo.toml"), tag);
    let edit = |file: &str, from: &str, to: &str| {
        let p = src.join(file);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains(from), "{file} has no `{from}`");
        std::fs::write(&p, text.replacen(from, to, 1)).unwrap();
    };
    edit("src/main.rs", "        handle(stream?)?;\n", "        handle(stream?)?;\n        break;\n");
    edit("src/main.rs", "    }\n    Ok(())\n}",
        &format!("    }}\n{ending}    Ok(())\n}}"));
    edit("tests/orders.rs", "command.stdout(Stdio::piped())", "command.env(\"RETRACE_DEBUG_HOLD_ENDING\", \"3000\").stdout(Stdio::piped())");
    edit("tests/orders.rs", "    let status: u16", r#"    if let Some(dir) = std::env::var_os("ORDERS_WAIT_DIR") {
        let name = format!(".child-{}.retrace.partial", server.0.id());
        let mut at = 0;
        // Natively there is no recording, and the server has soon ended.
        while server.0.try_wait().unwrap().is_none() {
            let trace = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).find(|p| p.to_str().unwrap().ends_with(&name));
            if trace.is_some_and(|p| has_ending(&p, &mut at)) { break; }
        }
    }
    let status: u16"#);
    let test = src.join("tests/orders.rs");
    let mut text = std::fs::read_to_string(&test).unwrap();
    // Whether a recording has its ending record, walking the records from where the last look stopped.
    text.push_str(&format!("\nconst ENDING: u32 = {tag_of_ending};\n"));
    text.push_str(r#"
fn has_ending(path: &std::path::Path, at: &mut u64) -> bool {
    use std::io::{Seek, SeekFrom};
    let mut f = std::fs::File::open(path).unwrap();
    let len = f.metadata().unwrap().len();
    let mut head = [0; 16];
    if *at == 0 {
        if f.read_exact(&mut head[..12]).is_err() { return false; }
        *at = 12 + u64::from(u32::from_le_bytes(head[4..8].try_into().unwrap()));
    }
    while *at + 16 <= len {
        f.seek(SeekFrom::Start(*at)).unwrap();
        f.read_exact(&mut head).unwrap();
        if u32::from_le_bytes(head[12..].try_into().unwrap()) == ENDING { return true; }
        // The top bit marks a packed record (`retrace-trace`).
        let body = u64::from_le_bytes(head[..8].try_into().unwrap()) & !(1 << 63);
        if body > len - *at - 12 { break; }
        *at += 12 + body;
    }
    false
}
"#);
    std::fs::write(&test, text).unwrap();
    let o = std::process::Command::new(cargo).args(["build", "--offline", "--tests", "--message-format=json"]).current_dir(&src)
        .output().expect("run cargo");
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let binary = String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|v| v["target"]["kind"][0] == "test").and_then(|v| v["executable"].as_str().map(String::from)).expect("the test binary");
    (src, binary)
}

/// A server that exits by itself after one request, and a test whose guard kills it a moment later: the kill lands
/// before the server's recorder has written its final memory. What it had written up to its ending is kept, reads as
/// killed by the test, and `explain` names the server's line. The window is held open (`oneshot_orders`), and the test fails once that
/// recording has its `Exit` record.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "RETRACE_DEBUG_HOLD_ENDING is a debug-build seam, so without it the kill comes too late")]
fn a_server_killed_while_it_writes_its_end_keeps_its_recording() {
    let name = "a_server_killed_while_it_writes_its_end_keeps_its_recording";
    let Some(cargo) = cargo_path() else { util::announce(&format!("SKIPPED {name}: cargo did not run. This gate did NOT run.")); return };
    let (src, binary) = oneshot_orders(&cargo, "orders-oneshot", "", 2);
    let line = 1 + std::fs::read_to_string(src.join("src/main.rs")).unwrap().lines().position(|l| l.contains("// one more item")).unwrap();

    let dir = fresh_dir("rt-oneshot");
    let r = retrace_test_with(&binary, &["--exact", "an_order_is_accepted", "--test-threads=1"], &dir,
        &[("RETRACE_CHILDREN", "1"), ("ORDERS_WAIT_DIR", dir.to_str().unwrap())]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert!(!r.stderr.contains("not recorded"), "{}", r.stderr);
    assert!(r.stderr.lines().any(|l| l.starts_with("retrace:   201 was computed from 200, the value the assert expected, at ")
        && l.ends_with(&format!("/src/main.rs:{line}"))), "{}", r.stderr);
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    nothing_left(&dir);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 1), "{:?}", names_in(&dir));
    let (parent, child) = (dir.join(&parents[0]), dir.join(&kids[0]));
    let (events, _) = retrace_trace::Reader::open_checked(&child).unwrap();
    assert!(!events.iter().any(|e| matches!(e, retrace_trace::Event::Exit { .. })), "its ending is cut off");
    let v = summary_json(&child);
    assert_eq!(v["ended"]["kind"], "killed", "the kill landed before the final memory: {v}");
    let listed = summary_json(&parent);
    assert!(listed["children"][0]["ended"].as_str().unwrap().starts_with("killed by the program that started it"), "{listed}");
    let replayed = replay(&child);
    assert_eq!(replayed.code, Some(4), "{}", replayed.stderr);
    assert!(replayed.stderr.contains(&format!("where its process was killed by the program that started it ({}", parents[0])),
        "{}", replayed.stderr);
    let _ = std::fs::remove_dir_all(&dir);
    remove_fixture_copy(&src);
}

/// A server that replies and then writes through a null pointer, and a guard that kills it while its recorder is writing
/// that crash down: the crash is not cut out of the recording to make a kill of it. The run is not kept, and the line says
/// what the server did.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "RETRACE_DEBUG_HOLD_ENDING is a debug-build seam, so without it the kill comes too late")]
fn a_server_killed_while_its_crash_is_recorded_is_not_called_killed_by_the_test() {
    let name = "a_server_killed_while_its_crash_is_recorded_is_not_called_killed_by_the_test";
    let Some(cargo) = cargo_path() else { util::announce(&format!("SKIPPED {name}: cargo did not run. This gate did NOT run.")); return };
    let (src, binary) = oneshot_orders(&cargo, "orders-crash",
        "    // SAFETY: none: the fault this server exists to make.\n    unsafe { std::ptr::write_volatile(std::ptr::null_mut::<u8>(), 1); }\n", 3);
    let server = Path::new(&binary).parent().unwrap().parent().unwrap().join("orders");
    let dir = fresh_dir("rt-crash");
    let before = reports();
    let r = retrace_test_with(&binary, &["--exact", "an_order_is_accepted", "--test-threads=1"], &dir,
        &[("RETRACE_CHILDREN", "1"), ("ORDERS_WAIT_DIR", dir.to_str().unwrap())]);
    end_native_leftovers(server.to_str().unwrap());
    // The native run's server crashed too; its report is written a moment later.
    for _ in 0..100 {
        let mine: Vec<String> = reports().into_iter().flatten()
            .filter(|n| n.starts_with("orders") && before.as_ref().is_some_and(|b| !b.contains(n))).collect();
        if !mine.is_empty() { remove_reports(&mine); break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(r.stderr.lines().any(|l| l.starts_with("retrace: not recorded (a child process, orders, stopped at: \
        it was killed while its crash (SIGSEGV) was being recorded)")), "{}", r.stderr);
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
    remove_fixture_copy(&src);
}

/// A child ended before its recorder had written anything was still a child the test started: the rerun's line says that
/// none of them could be kept, not that there was none.
#[test]
fn a_rerun_whose_child_left_nothing_to_open_does_not_say_it_started_none() {
    let Some(f) = have("a_rerun_whose_child_left_nothing_to_open_does_not_say_it_started_none") else { return };
    let dir = fresh_dir("rr-stalled");
    let r = retrace_test_raw(f, "leftstalled", &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![format!("{BEFORE}leftstalled"),
        "retrace: failed again: leftstalled, but no recording of its child processes could be kept; the recording kept is the first run's".to_string()],
        "{}", r.stderr);
    assert_eq!(running_with(&dir), 0);
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same when the test killed and collected the child before its recorder had made a file.
#[test]
fn a_rerun_whose_child_was_killed_before_it_had_a_file_does_not_say_it_started_none() {
    let Some(f) = have("a_rerun_whose_child_was_killed_before_it_had_a_file_does_not_say_it_started_none") else { return };
    let dir = fresh_dir("rr-killstalled");
    let r = retrace_test_raw(f, "killstalled", &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![format!("{BEFORE}killstalled"),
        "retrace: failed again: killstalled, but no recording of its child processes could be kept; the recording kept is the first run's".to_string()],
        "{}", r.stderr);
    assert_eq!(running_with(&dir), 0);
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A child summary still at work when `explain`'s time runs low is given only what is left, says so, and is gone when
/// `retrace test` returns. `explain` is held for 18 s of its 30 before the summaries start, where half of 30 s would
/// have outlived it. The times leave the chase of the unoptimised build some 8 s.
#[test]
fn a_child_summary_gets_what_is_left_of_explains_time() {
    let Some(f) = have("a_child_summary_gets_what_is_left_of_explains_time") else { return };
    let dir = fresh_dir("sum-left");
    let r = retrace_test(f, "panic", &dir, &[("RETRACE_EXPLAIN_SECS", "30"), ("RETRACE_DEBUG_GATHER_WAIT", "18"),
        ("RETRACE_DEBUG_CHILD_SUMMARY_HANG", "120")]);
    let left = running_with(&dir);
    let _ = std::process::Command::new("pkill").args(["-9", "-f", dir.to_str().unwrap()]).status();
    assert!(r.stderr.contains("could not be read (no summary within "), "{}", r.stderr);
    assert!(!r.stderr.contains("retrace: no explanation within "), "the explanation itself is whole: {}", r.stderr);
    assert_eq!(left, 0, "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A child summary under way when the limit ends `explain` ends with it.
#[test]
fn a_child_summary_under_way_at_the_limit_is_ended_with_explain() {
    let Some(f) = have("a_child_summary_under_way_at_the_limit_is_ended_with_explain") else { return };
    let dir = fresh_dir("sum-killed");
    // The summary is let run on past any share, so the limit of 20 s comes while it is at work.
    let r = retrace_test(f, "panic", &dir, &[("RETRACE_EXPLAIN_SECS", "20"), ("RETRACE_DEBUG_GATHER_WAIT", "2"),
        ("RETRACE_DEBUG_CHILD_SUMMARY_HANG", "120"), ("RETRACE_DEBUG_SUMMARY_UNBOUNDED", "1")]);
    let left = running_with(&dir);
    let _ = std::process::Command::new("pkill").args(["-9", "-f", dir.to_str().unwrap()]).status();
    assert!(r.stderr.contains("retrace: no explanation within 20 s"), "{}", r.stderr);
    assert_eq!(left, 0, "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Where the limit ends the explanation of a run of several tests, the line names one failing test to run by itself.
#[test]
fn the_line_at_the_limit_names_a_failing_test() {
    let Some(f) = have("the_line_at_the_limit_names_a_failing_test") else { return };
    let dir = fresh_dir("rt-long");
    let before = reports();
    let r = retrace_test_with(&f.cli, &["--exact", "exit2", "panic", "--test-threads=1"], &dir,
        &[("RETRACE_CHILDREN", "0"), ("RETRACE_EXPLAIN_SECS", "3"), ("RETRACE_DEBUG_EXPLAIN_HANG", "1")]);
    assert_eq!(new_reports(&before), Vec::<String>::new());
    assert!(r.stderr.contains("retrace: no explanation within 3 s: this run is long, so run one failing test by itself \
        (exit2), or ask retrace debug "), "{}", r.stderr);
    // No command: `cargo test <name>` runs nothing, and says ok, for some tests.
    assert!(!r.stderr.contains("cargo test"), "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `retrace test` of `tests`, the explanation held past its limit of 3 s, with the second run that records children.
fn hung_after_rerun(name: &str, tests: &[&str], extra: &[(&str, &str)]) -> Option<(util::Bounded, PathBuf)> {
    let f = have(name)?;
    let dir = fresh_dir("rt-kept");
    let mut args = vec!["--exact"];
    args.extend_from_slice(tests);
    args.push("--test-threads=1");
    let mut env = vec![("RETRACE_EXPLAIN_SECS", "3"), ("RETRACE_DEBUG_EXPLAIN_HANG", "1")];
    env.extend_from_slice(extra);
    Some((retrace_test_with(&f.cli, &args, &dir, &env), dir))
}

/// The recording kept is the second run's, which holds the failing test alone: there is nothing to run by itself.
#[test]
fn the_line_at_the_limit_speaks_of_the_run_whose_recording_is_kept() {
    let name = "the_line_at_the_limit_speaks_of_the_run_whose_recording_is_kept";
    let Some((r, dir)) = hung_after_rerun(name, &["ok", "exit2"], &[]) else { return };
    assert!(r.stderr.contains("retrace: failed again: exit2; the recording kept has its child processes"), "{}", r.stderr);
    assert!(r.stderr.contains("retrace: no explanation within 3 s: ask retrace debug "), "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A test that failed the first time and passed in the run whose recording is kept is not the one to run.
#[test]
fn the_line_at_the_limit_never_names_a_test_that_passed_in_the_kept_run() {
    let name = "the_line_at_the_limit_never_names_a_test_that_passed_in_the_kept_run";
    let once = fresh_dir("rt-once").join("once");
    let Some((r, dir)) = hung_after_rerun(name, &["fails_once", "panic"], &[("CLITOOL_ONCE", once.to_str().unwrap())]) else { return };
    assert!(r.stderr.contains("(fails_once passed this time); the recording kept has its child processes"), "{}", r.stderr);
    assert!(r.stderr.contains("so run one failing test by itself (panic), or ask retrace debug "), "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A tool that kills the runner's whole group at its own time limit leaves `explain`, in a group of its own, with
/// nothing to end it: it ends itself a little after the limit its runner would have kept.
#[test]
#[allow(clippy::disallowed_methods)] // the wait is bounded by the clock
fn an_explain_whose_runner_was_killed_ends_by_itself() {
    use std::os::unix::process::CommandExt;
    let Some(f) = have("an_explain_whose_runner_was_killed_ends_by_itself") else { return };
    let (dir, tmp) = (fresh_dir("rt-groupkill"), fresh_dir("rt-groupkill-tmp"));
    let env = runner_env(dir.to_str().unwrap(), &[("TMPDIR", tmp.to_str().unwrap()), ("RETRACE_CHILDREN", "0"),
        ("RETRACE_EXPLAIN_SECS", "3"), ("RETRACE_DEBUG_EXPLAIN_HANG", "1")]);
    let mut run = std::process::Command::new(util::bin()).args(["test", &f.cli, "--exact", "exit2", "--test-threads=1"])
        .env_clear().envs(env).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null()).process_group(0).spawn().expect("spawn the runner");
    let explaining = || {
        let o = std::process::Command::new("pgrep").args(["-f", &format!("debug {}", dir.display())]).output().expect("run pgrep");
        !o.stdout.is_empty()
    };
    let start = std::time::Instant::now();
    while !explaining() {
        assert!(start.elapsed().as_secs() < BOUND && run.try_wait().unwrap().is_none(), "explain never started");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // SAFETY: kill(2) of the group this row made for the runner it started.
    unsafe { libc::kill(-(run.id() as i32), libc::SIGKILL); }
    let _ = run.wait();
    let killed = std::time::Instant::now();
    while explaining() && killed.elapsed().as_secs() < 20 { std::thread::sleep(std::time::Duration::from_millis(100)); }
    let left = explaining();
    let _ = std::process::Command::new("pkill").args(["-9", "-f", dir.to_str().unwrap()]).status();
    assert!(!left, "explain runs on 20 s after its runner was killed");
    let _ = (std::fs::remove_dir_all(&dir), std::fs::remove_dir_all(&tmp));
}

/// The budget kills the whole group: the test's child recorder dies with the recorder, and no file is left.
#[test]
fn the_budget_kill_leaves_no_recorder_and_no_file() {
    use std::io::BufRead;
    let Some(f) = have("the_budget_kill_leaves_no_recorder_and_no_file") else { return };
    let (dir, aside) = (fresh_dir("rt-budget"), fresh_dir("rt-budget-stop"));
    // The child runs until this row says so, which is once the runner has said its bound has passed: the recorded run
    // cannot end first however fast the recorder is, and the native run that follows ends at once.
    let stop = aside.join("stop");
    let env = runner_env(dir.to_str().unwrap(), &[("RETRACE_TEST_BUDGET", "8"), ("RETRACE_CHILDREN", "1"),
        ("CLITOOL_SPINS", "100000000"), ("CLITOOL_UNTIL", stop.to_str().unwrap())]);
    let mut run = std::process::Command::new(util::bin()).args(["test", &f.cli, "--exact", "sleeper", "--test-threads=1"])
        .env_clear().envs(env).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped()).spawn().expect("spawn the runner");
    let mut said = String::new();
    for line in std::io::BufReader::new(run.stderr.take().unwrap()).lines() {
        let line = line.expect("read the runner's stderr");
        if line.contains("the recording ran past 8 s") { std::fs::write(&stop, b"").unwrap(); }
        said.push_str(&line);
        said.push('\n');
    }
    let status = run.wait().expect("wait for the runner");
    assert_eq!(status.code(), Some(0), "the native run passes: {said}");
    assert!(said.contains("the recording ran past 8 s"), "{said}");
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&aside);
}

/// Ctrl-C to the runner while the test's child sleeps: no recorder and no file are left and the runner ends by SIGINT.
#[test]
fn sigint_to_the_runner_leaves_no_recorder_and_no_file() {
    use std::os::unix::process::ExitStatusExt;
    let Some(f) = have("sigint_to_the_runner_leaves_no_recorder_and_no_file") else { return };
    let dir = fresh_dir("rt-sigint");
    let d = dir.to_str().unwrap();
    let env = runner_env(d, &[("CLITOOL_SPINS", "200000"), ("RETRACE_CHILDREN", "1")]);
    let mut c = std::process::Command::new(util::bin());
    c.args(["test", &f.cli, "--exact", "sleeper", "--test-threads=1"]).env_clear().envs(env)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    // A shell that starts a background job (a gate, CI) leaves SIGINT ignored, and cargo and this test inherit it. The
    // runner keeps a SIGINT its caller ignores, so the row would then test nothing: the runner starts with the default.
    // SAFETY: pre_exec runs in the forked child before exec; signal(2) is async-signal-safe.
    unsafe {
        use std::os::unix::process::CommandExt;
        c.pre_exec(|| { libc::signal(libc::SIGINT, libc::SIG_DFL); Ok(()) });
    }
    let mut child = c.spawn().expect("spawn the runner");
    // Wait until the parent recorder and its child recorder both run.
    let mut up = false;
    for _ in 0..1200 {
        if running_with(&dir) >= 2 { up = true; break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !up { let _ = child.kill(); let _ = child.wait(); }
    assert!(up, "the child recorder never started");
    // SAFETY: kill(2) on the runner this test started.
    unsafe { libc::kill(child.id() as i32, libc::SIGINT); }
    let mut st = None;
    for _ in 0..600 {
        if let Some(s) = child.try_wait().unwrap() { st = Some(s); break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let Some(st) = st else { let _ = child.kill(); let _ = child.wait(); panic!("the runner outlived the interrupt") };
    assert_eq!(st.signal(), Some(2), "the runner ends by SIGINT: {st:?}");
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Retention counts families: with eight old kept families and a ninth, the oldest goes with its child and the
/// newest eight stay whole.
#[test]
fn retention_deletes_and_keeps_whole_families() {
    use std::time::{Duration, SystemTime};
    let Some(f) = have("retention_deletes_and_keeps_whole_families") else { return };
    let dir = fresh_dir("rt-retention");
    let at = |p: &Path, secs: u64| std::fs::File::options().write(true).open(p).unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
    for i in 0..8u64 {
        let (parent, child) = (dir.join(format!("old.{}.retrace", 100 + i)), dir.join(format!("old.{}.child-{}.retrace", 100 + i, 900 + i)));
        std::fs::write(&parent, b"p").unwrap();
        std::fs::write(&child, b"c").unwrap();
        at(&parent, 1000 + i);
        at(&child, 1000 + i);
    }
    let r = retrace_test(f, "panic", &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (8, 8), "{:?}", names_in(&dir));
    assert!(!parents.contains(&"old.100.retrace".to_string()) && !kids.contains(&"old.100.child-900.retrace".to_string()),
        "the oldest family is gone, child too: {:?}", names_in(&dir));
    assert!(parents.iter().any(|p| p.starts_with("cli-")) && kids.iter().any(|k| k.starts_with("cli-")), "the new family stays");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- M63b Task 4: `summary` and `explain` name a test's recorded children ----

/// The line of `needle` in the fixture's `src/main.rs`.
fn main_rs_line(needle: &str) -> usize {
    let src = std::fs::read_to_string(Path::new(CLITOOL_MANIFEST).with_file_name("src").join("main.rs")).unwrap();
    1 + src.lines().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} is not in main.rs"))
}

/// `retrace test <cli> --exact <mode>` failing under `dir`: its result, the kept parent trace, and its child traces.
fn failing(f: &Fixture, mode: &str, dir: &Path) -> (util::Bounded, PathBuf, Vec<PathBuf>) {
    let r = retrace_test(f, mode, dir, &[]);
    assert_ne!(r.code, Some(0), "{}", r.stderr);
    let (parents, kids) = families(dir);
    assert_eq!(parents.len(), 1, "{:?}", names_in(dir));
    (r, dir.join(&parents[0]), kids.iter().map(|k| dir.join(k)).collect())
}

/// The `retrace: child` lines of a run's stderr, with the indented lines that follow each.
fn child_lines(stderr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut on = false;
    for l in stderr.lines() {
        if l.starts_with("retrace: child ") { on = true; }
        else if !l.starts_with("retrace:   ") { on = false; }
        if on { out.push(l.to_string()); }
    }
    out
}

#[test]
fn explain_names_a_childs_panic_at_its_line() {
    let Some(f) = have("explain_names_a_childs_panic_at_its_line") else { return };
    let dir = fresh_dir("ex-panic");
    let (r, _parent, kids) = failing(f, "panic", &dir);
    assert_eq!(kids.len(), 1);
    let line = main_rs_line("panic!(\"clitool broke\")");
    let lines = child_lines(&r.stderr);
    assert!(lines[0].starts_with("retrace: child ") && lines[0].contains(" (clitool) panicked at ")
        && lines[0].ends_with(&format!("main.rs:{line}: clitool broke")), "{lines:?}\n{}", r.stderr);
    assert!(lines.contains(&format!("retrace:   ask: retrace debug {}", kids[0].display())), "{lines:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explain_names_a_childs_exit_and_its_stderr() {
    let Some(f) = have("explain_names_a_childs_exit_and_its_stderr") else { return };
    let dir = fresh_dir("ex-exit2");
    let (r, _parent, kids) = failing(f, "exit2", &dir);
    let lines = child_lines(&r.stderr);
    assert!(lines[0].starts_with("retrace: child ") && lines[0].ends_with(" (clitool) exited 2"), "{lines:?}");
    assert!(lines.contains(&"retrace:   stderr: bad input".to_string()), "{lines:?}");
    assert!(lines.contains(&format!("retrace:   ask: retrace debug {}", kids[0].display())), "{lines:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explain_names_a_childs_signal() {
    let Some(f) = have("explain_names_a_childs_signal") else { return };
    let dir = fresh_dir("ex-segv");
    // Its child crashes natively twice: in the first run, which counts it without recording it,
    // and in the native run that confirms the failure.
    let before = reports();
    let (r, _parent, _kids) = failing(f, "segv", &dir);
    await_reports(&before, 2);
    remove_reports(&new_reports(&before));
    let lines = child_lines(&r.stderr);
    assert!(lines[0].starts_with("retrace: child ") && lines[0].ends_with(" (clitool) was killed by SIGSEGV"), "{lines:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The wrong value came from a child through a pipe, and the child itself exited 0: `explain` says the value was
/// read, then lists every recorded child whatever its ending.
#[test]
fn explain_lists_the_children_when_the_value_was_read() {
    let Some(f) = have("explain_lists_the_children_when_the_value_was_read") else { return };
    let dir = fresh_dir("ex-wrongout");
    let (r, _parent, kids) = failing(f, "wrongout", &dir);
    assert_eq!(kids.len(), 1);
    let want = "retrace:   it was read from a file or pipe; this run's recorded children:";
    let at = r.stderr.lines().position(|l| l == want).unwrap_or_else(|| panic!("no read line in:\n{}", r.stderr));
    let rest: Vec<&str> = r.stderr.lines().skip(at + 1).collect();
    assert!(rest[0].starts_with("retrace: child ") && rest[0].ends_with(" (clitool) exited 0"), "{rest:?}");
    assert_eq!(rest[1], format!("retrace:   ask: retrace debug {}", kids[0].display()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_passing_test_with_children_prints_no_child_line() {
    let Some(f) = have("a_passing_test_with_children_prints_no_child_line") else { return };
    let dir = fresh_dir("ex-pass");
    let r = retrace_test(f, "ok", &dir, &[]);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(!r.stderr.contains("retrace: child "), "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn summary_lists_the_recorded_child_as_json_and_text() {
    let Some(f) = have("summary_lists_the_recorded_child_as_json_and_text") else { return };
    let dir = fresh_dir("sum-panic");
    let (_r, parent, kids) = failing(f, "panic", &dir);
    let line = main_rs_line("panic!(\"clitool broke\")");
    let o = util::run_bounded(util::bin(), &["debug", parent.to_str().unwrap(), "--json"], &[], BOUND);
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    let v: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).expect("one JSON line");
    let ch = v["children"].as_array().unwrap_or_else(|| panic!("no children in {v}"));
    assert_eq!(ch.len(), 1, "{v}");
    let c = &ch[0];
    assert_eq!(c["recorded"], true);
    assert_eq!(c["trace"], kids[0].to_str().unwrap());
    assert!(c["program"].as_str().unwrap().ends_with("clitool"), "{c}");
    assert!(c["pid"].as_u64().unwrap() > 0);
    assert_eq!(c["ended"], "exited 101");
    assert_eq!(c["code"], 101);
    let p = &c["panics"][0];
    assert_eq!(p["message"], "clitool broke");
    assert!(p["file"].as_str().unwrap().ends_with("main.rs"), "{p}");
    assert_eq!(p["line"], line);
    assert!(c["stderr_tail"].as_str().unwrap().contains("clitool broke"), "{c}");
    // The text form lists it too.
    let t = util::run_bounded(util::bin(), &["debug", parent.to_str().unwrap()], &[], BOUND);
    assert_eq!(t.code, Some(0), "{}", t.stderr);
    let tout = String::from_utf8_lossy(&t.stdout).into_owned();
    let at = tout.lines().position(|l| l == "children:").unwrap_or_else(|| panic!("no children in:\n{tout}"));
    let rest: Vec<&str> = tout.lines().skip(at + 1).collect();
    assert!(rest[0].starts_with("  child ") && rest[0].ends_with(" (clitool) exited 101"), "{rest:?}");
    assert!(rest[1].starts_with("    panic at ") && rest[1].ends_with(&format!("main.rs:{line}: clitool broke")), "{rest:?}");
    assert_eq!(rest[2], format!("    trace: {}", kids[0].display()));
    // The child's own summary is the same code: it names its panic too and has no children of its own.
    let own = util::run_bounded(util::bin(), &["debug", kids[0].to_str().unwrap(), "--json"], &[], BOUND);
    let ov: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&own.stdout).lines().next().unwrap()).unwrap();
    assert!(ov.get("children").is_none(), "{ov}");
    assert_eq!(ov["panics"].as_array().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A child summary that never finishes is cut off at its share of `RETRACE_EXPLAIN_SECS` (half), the child is listed
/// as unread under its trace's name, the parent's summary still ends, and no summary process is left running.
#[test]
fn a_child_summary_that_hangs_is_cut_off_and_leaves_no_process() {
    let Some(f) = have("a_child_summary_that_hangs_is_cut_off_and_leaves_no_process") else { return };
    let dir = fresh_dir("sum-hang");
    let (_r, parent, kids) = failing(f, "panic", &dir);
    // The summary runs under a TMPDIR of its own; the hung one leaves a `retrace-dsym-` directory in it (as a hung
    // `dsymutil` would), which must not reach this one.
    let tmp = fresh_dir("sum-hang-tmp");
    let o = util::run_bounded(util::bin(), &["debug", parent.to_str().unwrap(), "--json"],
        &[("RETRACE_EXPLAIN_SECS", "6"), ("RETRACE_DEBUG_CHILD_SUMMARY_HANG", "120"), ("TMPDIR", tmp.to_str().unwrap())], BOUND);
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    assert_eq!(names_in(&tmp), Vec::<String>::new(), "no summary scratch or retrace-dsym- directory is left");
    let _ = std::fs::remove_dir_all(&tmp);
    let v: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).unwrap();
    let c = &v["children"][0];
    assert_eq!(c["ended"], "could not be read (no summary within 3 s)", "{c}");
    assert_eq!(c["trace"], kids[0].to_str().unwrap());
    assert_eq!(running_with(&dir), 0, "no summary process of the child is left");
    let t = util::run_bounded(util::bin(), &["debug", parent.to_str().unwrap()],
        &[("RETRACE_EXPLAIN_SECS", "6"), ("RETRACE_DEBUG_CHILD_SUMMARY_HANG", "120")], BOUND);
    let name = kids[0].file_name().unwrap().to_str().unwrap();
    assert!(String::from_utf8_lossy(&t.stdout).contains(&format!("({name}) could not be read")), "{}", String::from_utf8_lossy(&t.stdout));
    let _ = std::fs::remove_dir_all(&dir);
}

/// M63c: `clitool`'s test binary `mode` under `record --count-children --status`, in a fresh directory.
fn count_record(f: &Fixture, mode: &str, tag: &str, count: bool) -> (util::Bounded, PathBuf, serde_json::Value) {
    let dir = fresh_dir(tag);
    let (trace, st) = (dir.join("t.retrace"), dir.join("status"));
    let mut args = vec!["record"];
    if count { args.push("--count-children"); }
    args.extend(["--status", st.to_str().unwrap(), "-o", trace.to_str().unwrap(), &f.cli, "--exact", mode, "--test-threads=1"]);
    let b = util::run_bounded(util::bin(), &args, &[], BOUND);
    let text = std::fs::read_to_string(&st).expect("the status file");
    let v = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"));
    (b, dir, v)
}

/// `--count-children` runs the child natively, counts it and names the failing test; no child recorder starts and
/// no child trace is written; the parent's recording replays to the same exit.
#[test]
fn count_children_counts_and_records_none() {
    let Some(f) = have("count_children_counts_and_records_none") else { return };
    let (b, dir, v) = count_record(f, "panic", "count-panic", true);
    assert_eq!(v["children_skipped"], 1, "{v}");
    assert_eq!(v["failed_tests"], serde_json::json!(["panic"]), "{v}");
    assert_eq!(b.code, Some(101), "{}", b.stderr);
    assert!(names_in(&dir).iter().all(|n| !n.contains(".child-")), "{:?}", names_in(&dir));
    assert_eq!(running_with(&dir), 0);
    let r = replay(&dir.join("t.retrace"));
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn count_children_on_a_pass_lists_no_failures() {
    let Some(f) = have("count_children_on_a_pass_lists_no_failures") else { return };
    let (_, dir, v) = count_record(f, "ok", "count-ok", true);
    assert_eq!(v["children_skipped"], 1, "{v}");
    assert!(v.get("failed_tests").is_none(), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_count_children_the_status_has_no_count() {
    let Some(f) = have("without_count_children_the_status_has_no_count") else { return };
    let (_, dir, v) = count_record(f, "panic", "count-off", false);
    // `failed_tests` is read from the stdout of any failed run (spec §5b); only the count needs the option.
    assert!(v.get("children_skipped").is_none(), "{v}");
    assert_eq!(v["failed_tests"], serde_json::json!(["panic"]), "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- M63c Task 2: the runner records the failing tests again with their children ----

const BEFORE: &str = "retrace: running the failing tests again with their child processes recorded: ";
/// The after-lines, with `names` as `again_names` makes them (`: panic`, or empty).
fn after_kept(names: &str) -> String { format!("retrace: failed again{names}; the recording kept has its child processes") }
fn after_none(names: &str) -> String { format!("retrace: failed again{names}, but started none of the program's own binaries; the recording kept is the first run's") }
const AFTER_PASSED: &str = "retrace: passed when run again (a test that fails only after other tests, or a flaky one); the recording kept is the first run's, without child processes";
const AFTER_NOT: &str = "retrace: the run with child processes was not recorded (";

/// The runner's own rerun lines (before and after), in order.
fn rerun_lines(stderr: &str) -> Vec<String> {
    stderr.lines().filter(|l| l.starts_with("retrace: running ") || l.starts_with("retrace: failed again")
        || l.starts_with("retrace: passed when run again") || l.starts_with(AFTER_NOT)).map(String::from).collect()
}

/// No `.rerun` file anywhere in `dir`, and no partial or status file.
fn nothing_left(dir: &Path) {
    assert_eq!(leftovers(dir), Vec::<String>::new());
    assert!(names_in(dir).iter().all(|n| !n.contains(".rerun")), "{:?}", names_in(dir));
}

#[test]
fn a_failing_test_is_recorded_again_with_its_child() {
    let Some(f) = have("a_failing_test_is_recorded_again_with_its_child") else { return };
    let dir = fresh_dir("rr-panic");
    let r = retrace_test_raw(f, "panic", &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![format!("{BEFORE}panic"), after_kept(": panic")], "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 1), "{:?}", names_in(&dir));
    assert!(r.stderr.lines().any(|l| l.starts_with("retrace: child ") && l.contains("(clitool) panicked")), "{}", r.stderr);
    nothing_left(&dir);
    assert_eq!(running_with(&dir), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A passing suite pays nothing: no line, no kept file, and no child recorder ever starts while it runs.
#[test]
fn a_passing_test_starts_no_child_recorder() {
    let Some(f) = have("a_passing_test_starts_no_child_recorder") else { return };
    let dir = fresh_dir("rr-ok");
    let d = dir.to_str().unwrap();
    let env = runner_env(d, &[]);
    let mut c = std::process::Command::new(util::bin());
    c.args(["test", &f.cli, "--exact", "ok", "--test-threads=1"]).env_clear().envs(env)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = c.spawn().expect("spawn the runner");
    let pattern = format!("record --child.*{d}");
    let mut seen = 0;
    let mut st = None;
    for _ in 0..4000 {
        let o = std::process::Command::new("pgrep").args(["-f", &pattern]).output().expect("run pgrep");
        seen += String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.trim().is_empty()).count();
        if let Some(s) = child.try_wait().unwrap() { st = Some(s); break; }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let Some(st) = st else { let _ = child.kill(); let _ = child.wait(); panic!("the runner did not finish") };
    let out = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(st.success(), "{stderr}");
    assert_eq!(seen, 0, "a child recorder ran");
    assert!(!stderr.contains("retrace: running"), "{stderr}");
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failing_test_in_a_binary_without_children_runs_once() {
    let Some(f) = have("a_failing_test_in_a_binary_without_children_runs_once") else { return };
    let dir = fresh_dir("rr-plain");
    let r = retrace_test_with(&f.plain, &["--exact", "plain_fails", "--test-threads=1"], &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), Vec::<String>::new(), "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 0), "{:?}", names_in(&dir));
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failing_test_that_started_nothing_keeps_the_first() {
    let Some(f) = have("a_failing_test_that_started_nothing_keeps_the_first") else { return };
    let dir = fresh_dir("rr-nochild");
    let r = retrace_test_with(&f.cli, &["--exact", "ok", "nochild_fails", "--test-threads=1"], &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![format!("{BEFORE}nochild_fails"), after_none(": nochild_fails")], "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 0), "{:?}", names_in(&dir));
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two tests fail; run again, one fails again and one passes: the after-line says which.
#[test]
fn the_after_line_names_the_tests_that_failed_again() {
    let Some(f) = have("the_after_line_names_the_tests_that_failed_again") else { return };
    let dir = fresh_dir("rr-names");
    let mark = std::env::temp_dir().join(format!("m63d-fails-once-{}", std::process::id()));
    let _ = std::fs::remove_file(&mark);
    let r = retrace_test_with(&f.cli, &["--exact", "fails_once", "panic", "--test-threads=1"], &dir,
        &[("CLITOOL_ONCE", mark.to_str().unwrap())]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![format!("{BEFORE}fails_once, panic"),
        after_kept(": panic (fails_once passed this time)")], "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 1), "{:?}", names_in(&dir));
    nothing_left(&dir);
    let _ = std::fs::remove_file(&mark);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_order_dependent_failure_keeps_the_first() {
    let Some(f) = have("an_order_dependent_failure_keeps_the_first") else { return };
    let dir = fresh_dir("rr-order");
    let r = retrace_test_with(&f.cli, &["--exact", "order_1_sets", "order_2_fails_after", "--test-threads=1"], &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![format!("{BEFORE}order_2_fails_after"), AFTER_PASSED.to_string()], "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 0), "{:?}", names_in(&dir));
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Four tests fail, three run again (the first three in libtest's order); the children of the kept family are those
/// tests' own. The native crashes (segv, abort) leave reports, which this row removes.
#[test]
fn at_most_three_failing_tests_run_again() {
    let Some(f) = have("at_most_three_failing_tests_run_again") else { return };
    let before = reports();
    let dir = fresh_dir("rr-three");
    let r = retrace_test_with(&f.cli, &["--exact", "abort", "exit2", "panic", "segv", "--test-threads=1"], &dir, &[]);
    // The abort and segv children run natively in the first run and again in the native run that confirms.
    await_reports(&before, 4);
    remove_reports(&new_reports(&before));
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![
        format!("{BEFORE}abort, exit2, panic (1 more failed, not run again)"), after_kept(": abort, exit2, panic")], "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!(parents.len(), 1, "{:?}", names_in(&dir));
    // The kept family's children are the three tests' own: abort, exit2 and panic, never the left-out segv (139).
    assert_eq!(kids.len(), 3, "{kids:?}");
    let mut codes: Vec<Option<i32>> = kids.iter().map(|k| replay(&dir.join(k)).code).collect();
    codes.sort();
    assert_eq!(codes, vec![Some(2), Some(101), Some(134)], "{kids:?}");
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rerun_whose_child_walls_keeps_the_first() {
    let Some(f) = have("a_rerun_whose_child_walls_keeps_the_first") else { return };
    let dir = fresh_dir("rr-wall");
    let r = retrace_test_raw(f, "bind_fails", &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    let lines = rerun_lines(&r.stderr);
    assert_eq!(lines.len(), 2, "{}", r.stderr);
    assert_eq!(lines[0], format!("{BEFORE}bind_fails"));
    assert!(lines[1].starts_with("retrace: the run with child processes was not recorded (a child process, clitool, stopped at: ")
        && lines[1].ends_with("); the recording kept is the first run's, without child processes"), "{}", lines[1]);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 0), "{:?}", names_in(&dir));
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Review Focus 4: a rerun whose recorder cannot be spawned keeps the first recording and leaves nothing else.
#[cfg(debug_assertions)]
#[test]
fn a_rerun_that_cannot_start_keeps_the_first() {
    let Some(f) = have("a_rerun_that_cannot_start_keeps_the_first") else { return };
    let dir = fresh_dir("rr-spawnfail");
    let r = retrace_test_raw(f, "panic", &dir, &[("RETRACE_DEBUG_RERUN_SPAWN_FAIL", "1")]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    let lines = rerun_lines(&r.stderr);
    assert_eq!(lines.len(), 2, "{}", r.stderr);
    assert_eq!(lines[0], format!("{BEFORE}panic"));
    assert!(lines[1].starts_with("retrace: the run with child processes was not recorded (retrace failed: ")
        && lines[1].ends_with("); the recording kept is the first run's, without child processes"), "{}", lines[1]);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 0), "{:?}", names_in(&dir));
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn always_records_children_in_the_first_run() {
    let Some(f) = have("always_records_children_in_the_first_run") else { return };
    let dir = fresh_dir("rr-always");
    let r = retrace_test_raw(f, "panic", &dir, &[("RETRACE_CHILDREN", "1")]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), Vec::<String>::new(), "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 1), "{:?}", names_in(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The user's options reach the rerun, and their filter does not: `--include-ignored` keeps the ignored test in the
/// rerun, which would otherwise match nothing and report a pass.
#[test]
fn the_users_options_reach_the_rerun() {
    let Some(f) = have("the_users_options_reach_the_rerun") else { return };
    let dir = fresh_dir("rr-options");
    let r = retrace_test_with(&f.cli, &["--include-ignored", "ignored_child", "--test-threads=1"], &dir, &[]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    assert_eq!(rerun_lines(&r.stderr), vec![format!("{BEFORE}ignored_child_fails"), after_kept(": ignored_child_fails")], "{}", r.stderr);
    let (parents, kids) = families(&dir);
    assert_eq!((parents.len(), kids.len()), (1, 1), "{:?}", names_in(&dir));
    nothing_left(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sigint_during_the_rerun_leaves_nothing() {
    use std::os::unix::process::ExitStatusExt;
    let Some(f) = have("sigint_during_the_rerun_leaves_nothing") else { return };
    let dir = fresh_dir("rr-sigint");
    let d = dir.to_str().unwrap();
    // `sleep_fails`'s child is instant natively (the first run) and slow recorded (the rerun).
    let env = runner_env(d, &[("CLITOOL_SPINS", "200000")]);
    let mut c = std::process::Command::new(util::bin());
    c.args(["test", &f.cli, "--exact", "sleep_fails", "--test-threads=1"]).env_clear().envs(env)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    // The runner starts with SIGINT at its default, whatever launched this test (see the row above).
    // SAFETY: pre_exec runs in the forked child before exec; signal(2) is async-signal-safe.
    unsafe {
        use std::os::unix::process::CommandExt;
        c.pre_exec(|| { libc::signal(libc::SIGINT, libc::SIG_DFL); Ok(()) });
    }
    let mut child = c.spawn().expect("spawn the runner");
    // Wait until the rerun's recorder runs: only it has `.rerun.` in its arguments.
    let pattern = format!("{d}/\\.[^ ]*\\.rerun\\.");
    let mut up = false;
    for _ in 0..1200 {
        let o = std::process::Command::new("pgrep").args(["-f", &pattern]).output().expect("run pgrep");
        if !String::from_utf8_lossy(&o.stdout).trim().is_empty() { up = true; break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    if !up { let _ = child.kill(); let _ = child.wait(); }
    assert!(up, "the rerun never started");
    // SAFETY: kill(2) on the runner this test started.
    unsafe { libc::kill(child.id() as i32, libc::SIGINT); }
    let mut st = None;
    for _ in 0..600 {
        if let Some(s) = child.try_wait().unwrap() { st = Some(s); break; }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let Some(st) = st else { let _ = child.kill(); let _ = child.wait(); panic!("the runner outlived the interrupt") };
    assert_eq!(st.signal(), Some(2), "the runner ends by SIGINT: {st:?}");
    assert_eq!(running_with(&dir), 0, "no recorder is left");
    assert_eq!(names_in(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}

/// With children on in every run, a passing test whose child exits 2 on purpose is counted, not listed beside the
/// failing test's child; each child's JSON names the thread that started it.
#[test]
fn explain_lists_the_panicking_threads_children() {
    let Some(f) = have("explain_lists_the_panicking_threads_children") else { return };
    let dir = fresh_dir("ex-thread");
    let r = retrace_test_with(&f.cli, &["--exact", "panic", "expects_exit2"], &dir, &[("RETRACE_CHILDREN", "1")]);
    assert_eq!(r.code, Some(101), "{}", r.stderr);
    let kids: Vec<&str> = r.stderr.lines().filter(|l| l.starts_with("retrace: child ")).collect();
    assert_eq!(kids.len(), 1, "{}", r.stderr);
    assert!(kids[0].contains("(clitool) panicked at"), "{}", r.stderr);
    assert!(r.stderr.lines().any(|l| l.starts_with("retrace:   and 1 more child of another thread: retrace debug ")), "{}", r.stderr);
    let (parents, children) = families(&dir);
    assert_eq!((parents.len(), children.len()), (1, 2), "{:?}", names_in(&dir));
    let parent = dir.join(&parents[0]);
    let o = util::run_bounded(util::bin(), &["debug", parent.to_str().unwrap(), "--script", "explain", "--json"], &[], BOUND);
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    let v: serde_json::Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().next().unwrap()).expect("one JSON line");
    let panic_thread = v["panics"][0]["thread"].as_u64().unwrap_or_else(|| panic!("no panic thread in {v}"));
    let ch = v["children"].as_array().unwrap_or_else(|| panic!("no children in {v}"));
    assert_eq!(ch.len(), 2, "{v}");
    let bad = ch.iter().find(|c| !c["panics"].as_array().unwrap().is_empty()).unwrap_or_else(|| panic!("no panicking child in {v}"));
    let other = ch.iter().find(|c| c["panics"].as_array().unwrap().is_empty()).unwrap();
    assert_eq!(bad["thread"].as_u64(), Some(panic_thread), "{v}");
    let ot = other["thread"].as_u64().unwrap_or_else(|| panic!("other child has no thread: {v}"));
    assert_ne!(ot, panic_thread, "{v}");
    let _ = std::fs::remove_dir_all(&dir);
}
