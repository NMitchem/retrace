// M63b Task 2 gate: `retrace record --children` records the program's own child binaries as traces of their own.
// The fixture is the dependency-free crate `crates/retrace-guest/agent/clitool/`, built once per run from a copy with
// `cargo build --offline --tests`; its `cli` test binary (one test per `clitool` mode) is recorded under
// `--children`, and `clitool` itself sits under the same cargo target directory, so each run of it is recorded as
// `<trace>.child-<pid>.retrace`. For every mode the test binary runs natively and recorded, and the libtest
// result, the exit code and the replay of the parent equal native's; each child trace replays twice to the same
// output and the same ending (a crash replays to its crash); a recorded child leaves no crash report, no status
// file and no partial. The C rows (`spawn_dyn`, outside cargo) cover the rule's other side: a program outside the
// root, and a sibling given descriptor 3, run natively with their reasons. Every CLI run is bounded; each test
// removes its own trace directory. Skips loudly without cargo.
mod util;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use util::cargo::{cargo_path, copy_fixture};

const BOUND: u64 = 400;
const CLITOOL_MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../retrace-guest/agent/clitool/Cargo.toml");

struct Fixture { cli: String }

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
        let cli = String::from_utf8_lossy(&o.stdout).lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter_map(|v| v["executable"].as_str().map(String::from))
            .find(|p| Path::new(p).file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("cli-")))
            .expect("cargo built the cli test binary");
        Some(Fixture { cli })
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
    let nat = util::run_bounded(&f.cli, &["--exact", mode, "--test-threads=1"], &[], BOUND);
    // macOS writes the report a moment after the crash.
    if matches!(mode, "segv" | "abort") { std::thread::sleep(std::time::Duration::from_secs(4)); }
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
    if matches!(mode, "segv" | "abort") { std::thread::sleep(std::time::Duration::from_secs(4)); }
    assert_eq!(reports(), before, "{mode}: no new crash report");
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
