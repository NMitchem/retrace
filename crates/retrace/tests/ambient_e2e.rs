//! M62 T4: `retrace test`, the ambient runner (spec 6a and 12). It is what an agent's session sets as cargo's
//! runner, so its promise is the assertion here: never worse than native. A passing binary leaves nothing and says
//! nothing; a failing one keeps its recording, prints `explain`'s lines and exits as the program does; anything
//! retrace cannot record runs natively after one `not recorded` line. The ledger's unit-test binary is the failing
//! cargo test binary (skips loudly without cargo); the C fixtures stand for the programs that fall back. Every run
//! is bounded, so a hang fails.
mod util;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use util::cargo::{cargo_path, copy_fixture, GETTER_MANIFEST, LEDGER_BAD_STORE, LEDGER_MANIFEST};
use util::Bounded;

const BOUND: u64 = 300;

/// An environment a runner can work in: PATH and HOME for the debugger's tools, TMPDIR, plus the test's own pairs.
fn env_with(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for k in ["PATH", "HOME", "TMPDIR"] {
        if let Ok(x) = std::env::var(k) { v.push((k.into(), x)); }
    }
    v.extend(extra.iter().map(|(k, x)| (k.to_string(), x.to_string())));
    v
}

fn retrace_test(program: &str, args: &[&str], extra: &[(&str, &str)]) -> Bounded {
    let env = env_with(extra);
    let envr: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut a = vec!["test", program];
    a.extend_from_slice(args);
    util::run_bounded(util::bin(), &a, &envr, BOUND)
}

fn native(program: &str, args: &[&str]) -> Bounded { util::run_bounded(program, args, &[], BOUND) }

fn lines_of(s: &str, needle: &str) -> usize { s.lines().filter(|l| l.contains(needle)).count() }

fn recordings(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

fn scratch(tag: &str) -> PathBuf {
    let d = util::cargo::fresh_dir(tag);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// The ledger's unit-test binary, built once in a private copy; `None` (announced) without cargo.
fn ledger_binary() -> Option<&'static (PathBuf, PathBuf)> {
    static B: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    B.get_or_init(|| {
        let Some(cargo) = cargo_path() else {
            util::announce("SKIPPED: ambient_e2e ledger rows need cargo, which is not runnable here");
            return None;
        };
        let dir = copy_fixture(LEDGER_MANIFEST, "ambient-ledger");
        let mut env: Vec<(String, String)> = env_with(&[]);
        for k in ["CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"] {
            if let Ok(v) = std::env::var(k) { env.push((k.into(), v)); }
        }
        let manifest = dir.join("Cargo.toml");
        let envr: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let r = util::run_bounded(&cargo, &["test", "--offline", "--no-run", "--message-format=json", "--manifest-path",
            manifest.to_str().unwrap(), "--target-dir", dir.join("target").to_str().unwrap()], &envr, 600);
        assert_eq!(r.code, Some(0), "building the ledger: {}", r.stderr);
        let exe = String::from_utf8_lossy(&r.stdout).lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["reason"] == "compiler-artifact" && v["profile"]["test"] == true)
            .filter(|v| v["target"]["kind"].as_array().is_some_and(|k| k.iter().any(|x| x == "lib")))
            .find_map(|v| v["executable"].as_str().map(PathBuf::from))
            .expect("the ledger's unit-test executable in cargo's JSON");
        let rec = exe.parent().and_then(Path::parent).and_then(Path::parent).expect("deps layout").join("retrace");
        Some((exe, rec))
    }).as_ref()
}

#[test]
fn a_passing_binary_leaves_nothing() {
    let Some((exe, _)) = ledger_binary() else { return };
    let dir = scratch("ambient-pass");
    let dir = &dir;
    let r = retrace_test(exe.to_str().unwrap(), &["deposits_add_up"], &[("RETRACE_DIR", dir.to_str().unwrap())]);
    assert_eq!(r.code, Some(0), "stderr: {}", r.stderr);
    assert_eq!(lines_of(&r.stderr, "retrace:"), 0, "a passing run is not news: {}", r.stderr);
    assert!(recordings(dir).is_empty(), "nothing is kept: {:?}", recordings(dir));
}

#[test]
fn a_failing_binary_explains_itself() {
    let Some((exe, dir)) = ledger_binary() else { return };
    for f in recordings(dir) { let _ = std::fs::remove_file(f); }
    let r = retrace_test(exe.to_str().unwrap(), &[], &[]);
    println!("{}", r.stderr);
    assert_eq!(r.code, Some(101), "stderr: {}", r.stderr);
    assert!(r.stderr.contains("fees.rs:14"), "explain names the bad store: {}", r.stderr);
    assert!(r.stderr.contains("a native run fails too (exit 101)"), "{}", r.stderr);
    let kept = recordings(dir);
    assert_eq!(kept.len(), 1, "one recording kept: {kept:?}");
    assert!(kept[0].extension().is_some_and(|e| e == "retrace"), "{kept:?}");
    // The line is where the source says the bad store is, not a number written here.
    let src = std::fs::read_to_string(Path::new(LEDGER_MANIFEST).parent().unwrap().join("src/fees.rs")).unwrap();
    let line = src.lines().position(|l| l.contains(LEDGER_BAD_STORE)).unwrap() + 1;
    assert_eq!(line, 14);
}

/// The ledger's unit-test binary built with rustup's `stable` toolchain, whose cargo (1.100 and later) lays test
/// executables out as `<target>/<profile>/build/<pkg>/<H>/out/<name>-<H>`. `None` (announced) when `cargo +stable`
/// does not run or still uses `deps/`.
fn stable_ledger_binary() -> Option<(PathBuf, PathBuf)> {
    let env = env_with(&[]);
    let envr: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let v = util::run_bounded("cargo", &["+stable", "--version"], &envr, 60);
    if v.code != Some(0) {
        util::announce("SKIPPED: ambient_e2e stable-layout row needs rustup's stable toolchain (`cargo +stable --version` fails here)");
        return None;
    }
    let dir = copy_fixture(LEDGER_MANIFEST, "ambient-ledger-stable");
    let manifest = dir.join("Cargo.toml");
    let target = dir.join("target");
    let r = util::run_bounded("cargo", &["+stable", "test", "--offline", "--no-run", "--message-format=json", "--manifest-path",
        manifest.to_str().unwrap(), "--target-dir", target.to_str().unwrap()], &envr, 600);
    assert_eq!(r.code, Some(0), "building the ledger with +stable: {}", r.stderr);
    let exe = String::from_utf8_lossy(&r.stdout).lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["reason"] == "compiler-artifact" && v["profile"]["test"] == true)
        .filter(|v| v["target"]["kind"].as_array().is_some_and(|k| k.iter().any(|x| x == "lib")))
        .find_map(|v| v["executable"].as_str().map(PathBuf::from))
        .expect("the ledger's unit-test executable in cargo's JSON");
    if !exe.to_string_lossy().contains("/build/") {
        util::announce(&format!("SKIPPED: ambient_e2e stable-layout row: the stable cargo puts the test at {}, not under build/", exe.display()));
        return None;
    }
    // `<target>/<profile>/build/<pkg>/<H>/out/<exe>`: the recordings go in the directory above the profile's, which
    // is `target/<triple>` when the build names a target.
    let rec = exe.ancestors().nth(6).expect("build layout").join("retrace");
    Some((exe, rec))
}

#[test]
fn a_failing_binary_in_cargos_build_layout_explains_itself() {
    let Some((exe, dir)) = stable_ledger_binary() else { return };
    let r = retrace_test(exe.to_str().unwrap(), &[], &[]);
    println!("{}", r.stderr);
    assert_eq!(r.code, Some(101), "stderr: {}", r.stderr);
    assert!(r.stderr.contains("fees.rs:14"), "explain names the bad store: {}", r.stderr);
    let kept = recordings(&dir);
    assert_eq!(kept.len(), 1, "one recording kept in <target>/retrace: {kept:?}");
}

#[test]
fn a_benchmark_runs_natively() {
    // cargo runs a bench binary as `<bin> --bench`; its calibration loop never converges on the synthetic clock.
    let dir = scratch("ambient-bench");
    let deps = dir.join("deps");
    std::fs::create_dir_all(&deps).unwrap();
    let prog = deps.join("hello-0123456789abcdef");
    std::fs::copy(retrace_guest::HELLO_DYN, &prog).unwrap();
    let nat = native(prog.to_str().unwrap(), &["--bench"]);
    let r = retrace_test(prog.to_str().unwrap(), &["--bench"], &[]);
    assert_eq!(r.code, nat.code);
    assert_eq!(r.stdout, nat.stdout);
    assert_eq!(lines_of(&r.stderr, "retrace:"), 0, "{}", r.stderr);
    assert!(!dir.join("retrace").exists(), "nothing was recorded");
}

#[test]
fn explain_past_its_bound_keeps_the_exit_status() {
    let Some((exe, dir)) = ledger_binary() else { return };
    for f in recordings(dir) { let _ = std::fs::remove_file(f); }
    let r = retrace_test(exe.to_str().unwrap(), &[], &[("RETRACE_EXPLAIN_SECS", "0")]);
    assert_eq!(r.code, Some(101), "stderr: {}", r.stderr);
    assert!(r.stderr.contains("no explanation within 0 s"), "{}", r.stderr);
    assert_eq!(recordings(dir).len(), 1);
}

/// A failing run whose `explain` never finishes, with its limit at `secs`: what it printed, and how long it went on by
/// the clock after its recording was kept, which is where `explain` starts. The recording itself is left out of the
/// time: at background priority the debug build takes half a minute to write it. `front` comes before `retrace` on the
/// command line.
#[allow(clippy::disallowed_methods)] // the row is about the user's time, so it reads the clock
fn hung_explain(front: &[&str], secs: &str) -> Option<(Bounded, std::time::Duration)> {
    let (exe, _) = ledger_binary()?;
    let dir = scratch(&format!("ambient-hang-{secs}"));
    let env = env_with(&[("RETRACE_DIR", dir.to_str().unwrap()), ("RETRACE_EXPLAIN_SECS", secs), ("RETRACE_DEBUG_EXPLAIN_HANG", "1")]);
    let envr: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut a: Vec<&str> = front.to_vec();
    a.extend([util::bin(), "test", exe.to_str().unwrap()]);
    let over = std::sync::atomic::AtomicBool::new(false);
    let (r, took) = std::thread::scope(|s| {
        let kept = s.spawn(|| {
            while !over.load(std::sync::atomic::Ordering::SeqCst) {
                let named = |p: &PathBuf| p.file_name().is_some_and(|n| !n.to_string_lossy().starts_with('.'))
                    && p.extension().is_some_and(|e| e == "retrace");
                if recordings(&dir).iter().any(named) { return Some(std::time::Instant::now()); }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            None
        });
        let r = util::run_bounded(a[0], &a[1..], &envr, BOUND);
        let end = std::time::Instant::now();
        over.store(true, std::sync::atomic::Ordering::SeqCst);
        let kept = kept.join().unwrap().unwrap_or_else(|| panic!("no recording was kept: {}", r.stderr));
        (r, end.saturating_duration_since(kept))
    });
    let _ = std::fs::remove_dir_all(&dir);
    println!("{took:?}\n{}", r.stderr);
    Some((r, took))
}

/// A process at background priority has its short sleeps stretched about 20 times over, so a limit counted in
/// sleeps does not hold there: 5 s of them came to minutes.
#[test]
fn explain_at_background_priority_still_ends_at_its_limit() {
    let Some((r, took)) = hung_explain(&["/usr/sbin/taskpolicy", "-b"], "5") else { return };
    assert_eq!(r.code, Some(101), "stderr: {}", r.stderr);
    assert!(r.stderr.contains(&long_run_line(5, "tests::settling_four_hundred_leaves_the_rest")), "{}", r.stderr);
    assert!(took < std::time::Duration::from_secs(20), "{took:?}: {}", r.stderr);
    // The limit is at 5 s, when the line about looking would come: it is not said of a wait that is over.
    assert_eq!(lines_of(&r.stderr, "retrace: looking for "), 0, "{}", r.stderr);
}

/// The line at the limit for a run of several tests, up to the recording's path.
fn long_run_line(secs: u64, test: &str) -> String {
    format!("retrace: no explanation within {secs} s: this run is long, so run one failing test by itself (cargo test {test}), or ask retrace debug ")
}

/// Whether a process whose command line has `needle` is running.
fn running_with(needle: &str) -> bool {
    let o = std::process::Command::new("pgrep").args(["-f", needle]).output().expect("run pgrep");
    !o.stdout.is_empty()
}

/// An `explain` ended at its limit leaves none of the `dsymutil` output it was making.
#[test]
fn explain_at_its_limit_leaves_no_file() {
    let Some((exe, _)) = ledger_binary() else { return };
    let (dir, tmp) = (scratch("ambient-nofile"), scratch("ambient-nofile-tmp"));
    let r = retrace_test(exe.to_str().unwrap(), &[], &[("RETRACE_DIR", dir.to_str().unwrap()), ("TMPDIR", tmp.to_str().unwrap()),
        ("RETRACE_EXPLAIN_SECS", "3"), ("RETRACE_DEBUG_EXPLAIN_HANG", "1")]);
    assert!(r.stderr.contains("no explanation within 3 s"), "{}", r.stderr);
    let left: Vec<PathBuf> = recordings(&tmp);
    assert!(left.is_empty(), "{left:?}");
    let _ = (std::fs::remove_dir_all(&dir), std::fs::remove_dir_all(&tmp));
}

/// ^C while `explain` works: it is in a process group of its own, so the runner passes the signal on, and ends by it
/// once nothing of the explanation is left.
#[test]
#[allow(clippy::disallowed_methods)] // the wait is bounded by the clock
fn an_interrupt_while_explain_works_leaves_nothing_running() {
    use std::os::unix::process::ExitStatusExt;
    let Some((exe, _)) = ledger_binary() else { return };
    let (dir, tmp) = (scratch("ambient-sigint"), scratch("ambient-sigint-tmp"));
    let env = env_with(&[("RETRACE_DIR", dir.to_str().unwrap()), ("TMPDIR", tmp.to_str().unwrap()), ("RETRACE_DEBUG_EXPLAIN_HANG", "1")]);
    let mut run = std::process::Command::new(util::bin()).arg("test").arg(exe).env_clear().envs(env)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    // The explaining process is the one that debugs a recording of this directory.
    let explaining = format!("debug {}", dir.display());
    let start = std::time::Instant::now();
    while !running_with(&explaining) {
        assert!(start.elapsed().as_secs() < BOUND && run.try_wait().unwrap().is_none(), "explain never started");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // SAFETY: kill(2) of the runner this row started, not of its group.
    unsafe { libc::kill(run.id() as i32, libc::SIGINT); }
    let status = run.wait().unwrap();
    let left = running_with(dir.to_str().unwrap());
    // Whatever the row's run left goes, so that a failure leaves nothing running.
    let _ = std::process::Command::new("pkill").args(["-9", "-f", dir.to_str().unwrap()]).status();
    assert_eq!(status.signal(), Some(libc::SIGINT), "{status:?}");
    assert!(!left, "explain is still running");
    assert_eq!(recordings(&tmp), Vec::<PathBuf>::new());
    let _ = (std::fs::remove_dir_all(&dir), std::fs::remove_dir_all(&tmp));
}

/// An `explain` that has run for 5 s says what it is doing, once, and how long it may take.
#[test]
fn a_long_explain_says_that_it_is_working() {
    let Some((r, _)) = hung_explain(&[], "9") else { return };
    let at = |needle: &str| r.stderr.lines().position(|l| l.starts_with(needle)).unwrap_or_else(|| panic!("no `{needle}`:\n{}", r.stderr));
    let said = at("retrace: looking for the line that wrote the value (at most 9 s); RETRACE_EXPLAIN_SECS changes that");
    assert!(said < at("retrace: no explanation within 9 s: "), "{}", r.stderr);
    assert_eq!(lines_of(&r.stderr, "retrace: looking for "), 1, "{}", r.stderr);
}

/// The getter fixture's test `getter_fails` made to write one value 1,638,400 times and then fail on it: `explain` prints the
/// panic and the operand at once, and its search for the last write, which steps through all of those writes, takes much
/// longer. A write to stdout after the loop, a system call that libtest's capture does not catch, keeps the panic's own window
/// short, so that its lines come early. The test binary, or `None` (announced) without cargo or lldb.
fn long_chase_binary() -> Option<PathBuf> {
    let Some(cargo) = cargo_path().filter(|_| Path::new("/usr/bin/lldb").exists()) else {
        util::announce("SKIPPED: ambient_e2e out_of_time_prints_what_was_found needs cargo and lldb. This gate did NOT run.");
        return None;
    };
    let dir = copy_fixture(GETTER_MANIFEST, "ambient-long-chase");
    let lib = dir.join("src/lib.rs");
    let src = std::fs::read_to_string(&lib).unwrap();
    let edited = src.replace("        assert_eq!(acct.balance(), 100);", "        let mut total = 0u64;\n        \
        unsafe { std::arch::asm!(\"2:\", \"str {i}, [{p}]\", \"add {i}, {i}, #1\", \"cmp {i}, #400, lsl #12\", \"b.lo 2b\", i = inout(reg) 0u64 => _, p = in(reg) &mut total) };\n        \
        let _ = std::io::Write::write_all(&mut std::io::stdout(), b\"written\\n\");\n        assert_eq!(total, 100);");
    assert_ne!(src, edited, "the fixture's text moved");
    std::fs::write(&lib, edited).unwrap();
    let mut env: Vec<(String, String)> = env_with(&[]);
    for k in ["CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"] {
        if let Ok(v) = std::env::var(k) { env.push((k.into(), v)); }
    }
    let envr: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let r = util::run_bounded(&cargo, &["test", "--offline", "--lib", "--no-run", "--message-format=json", "--manifest-path",
        dir.join("Cargo.toml").to_str().unwrap(), "--target-dir", dir.join("target").to_str().unwrap()], &envr, 600);
    assert_eq!(r.code, Some(0), "building the getter fixture: {}", r.stderr);
    Some(String::from_utf8_lossy(&r.stdout).lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find_map(|v| v["executable"].as_str().map(PathBuf::from))
        .expect("the getter's unit-test executable in cargo's JSON"))
}

/// The deadline is set between `explain`'s first lines and its end, measured on a busy machine (load 7) with the debug build
/// at 6 s and 74 s.
#[test]
fn out_of_time_prints_what_was_found() {
    let Some(exe) = long_chase_binary() else { return };
    let dir = scratch("ambient-out-of-time");
    let r = retrace_test(exe.to_str().unwrap(), &["getter_fails"], &[("RETRACE_DIR", dir.to_str().unwrap()), ("RETRACE_EXPLAIN_SECS", "25")]);
    println!("{}", r.stderr);
    assert_eq!(r.code, Some(101), "stderr: {}", r.stderr);
    let at = |needle: &str| r.stderr.lines().position(|l| l.starts_with(needle)).unwrap_or_else(|| panic!("no `{needle}` line:\n{}", r.stderr));
    let out_of_time = at("retrace: no explanation within 25 s: ask retrace debug ");
    for l in ["retrace: ended: exited with 101", "retrace: panic on thread ", "retrace:   left: 1638399", "retrace:   in getter::tests::getter_fails at ", "retrace:   left is an integer at "] {
        assert!(at(l) < out_of_time, "`{l}` comes first:\n{}", r.stderr);
    }
    assert!(!r.stderr.contains("retrace:   last write: "), "the deadline fell before the end, or this case is no longer long:\n{}", r.stderr);
    assert!(!r.stderr.contains("retrace:   ask: "), "{}", r.stderr);
}

#[test]
fn an_unmodelled_call_falls_back() {
    // M63: a child spawn records now, so `chroot` stands for the program a wall still ends.
    let nat = native(retrace_guest::CF_WALLS, &["chroot"]);
    let dir = scratch("ambient-wall");
    let r = retrace_test(retrace_guest::CF_WALLS, &["chroot"], &[("RETRACE_TEST_ALL", "1"), ("RETRACE_DIR", dir.to_str().unwrap())]);
    println!("{}", r.stderr);
    assert!(r.stderr.contains("not recorded (unsupported: chroot"), "{}", r.stderr);
    assert!(r.stderr.contains("running cf_walls natively"), "{}", r.stderr);
    assert_eq!(r.stderr.lines().filter(|l| l.starts_with("retrace:")).count(), 1, "one line per fallback: {}", r.stderr);
    assert!(r.stdout.ends_with(&nat.stdout), "the native run's stdout follows: {:?}", String::from_utf8_lossy(&r.stdout));
    assert_eq!(r.code, nat.code);
    assert!(recordings(&dir).is_empty(), "{:?}", recordings(&dir));
}

/// M63 F1: under `retrace test` a fork ends the recording at a wall (plain `record` answers EAGAIN, M47), so the
/// runner runs the binary natively after its one line, and the result is native's.
#[test]
fn a_fork_falls_back() {
    let dir = scratch("ambient-fork");
    let nat = native(retrace_guest::SPAWN_DYN, &["fork"]);
    assert_eq!(String::from_utf8_lossy(&nat.stdout), "parent: forking\nfork=1\n");
    let r = retrace_test(retrace_guest::SPAWN_DYN, &["fork"], &[("RETRACE_TEST_ALL", "1"), ("RETRACE_DIR", dir.to_str().unwrap())]);
    println!("{}", r.stderr);
    assert_eq!(r.stderr.lines().filter(|l| l.starts_with("retrace: not recorded (unsupported: fork")).count(), 1, "{}", r.stderr);
    assert_eq!(r.stderr.lines().filter(|l| l.starts_with("retrace:")).count(), 1, "one line per fallback: {}", r.stderr);
    assert!(String::from_utf8_lossy(&r.stdout).ends_with("fork=1\n"), "{:?}", String::from_utf8_lossy(&r.stdout));
    assert_eq!(r.code, nat.code);
    assert!(recordings(&dir).is_empty(), "{:?}", recordings(&dir));
}

#[test]
fn a_stall_falls_back() {
    let dir = scratch("ambient-stall");
    let r = retrace_test(retrace_guest::STALL_DYN, &[], &[("RETRACE_TEST_ALL", "1"), ("RETRACE_STALL_SECS", "2"), ("RETRACE_DIR", dir.to_str().unwrap())]);
    println!("{}", r.stderr);
    assert!(r.stderr.contains("not recorded ("), "{}", r.stderr);
    // Under `retrace test` a stall falls back only on a proof (M64), so the line is the proof's, not "has run for".
    assert!(r.stderr.contains("is in a loop it cannot leave"), "{}", r.stderr);
    assert!(!r.stderr.contains("has run for"), "{}", r.stderr);
    assert_eq!(r.code, Some(0));
    assert!(String::from_utf8_lossy(&r.stdout).ends_with("stall_dyn done\n"), "{:?}", String::from_utf8_lossy(&r.stdout));
    assert!(recordings(&dir).is_empty());
}

#[test]
fn the_budget_falls_back() {
    // The stall never ends this recording (RETRACE_STALL_ENDS is the runner's, and its threshold is out of reach).
    let dir = scratch("ambient-budget");
    let r = retrace_test(retrace_guest::STALL_DYN, &[], &[("RETRACE_TEST_ALL", "1"), ("RETRACE_TEST_BUDGET", "1"),
        ("RETRACE_STALL_SECS", "100000"), ("RETRACE_DIR", dir.to_str().unwrap())]);
    println!("{}", r.stderr);
    assert!(r.stderr.contains("the recording ran past 1 s"), "{}", r.stderr);
    assert_eq!(r.code, Some(0));
    assert!(String::from_utf8_lossy(&r.stdout).ends_with("stall_dyn done\n"));
    assert!(recordings(&dir).is_empty(), "{:?}", recordings(&dir));
}

#[test]
fn a_non_test_program_runs_natively() {
    let dir = scratch("ambient-nontest");
    let prog = dir.join("hello_dyn");
    std::fs::copy(retrace_guest::HELLO_DYN, &prog).unwrap();
    let nat = native(prog.to_str().unwrap(), &[]);
    let r = retrace_test(prog.to_str().unwrap(), &[], &[("TMPDIR", dir.to_str().unwrap())]);
    assert_eq!(r.code, nat.code);
    assert_eq!(r.stdout, nat.stdout);
    assert_eq!(lines_of(&r.stderr, "retrace:"), 0, "{}", r.stderr);
    assert!(!dir.join("retrace").exists(), "no recording directory was made");
}

#[test]
fn an_unwritable_dir_falls_back() {
    let r = retrace_test(retrace_guest::HELLO_DYN, &[], &[("RETRACE_TEST_ALL", "1"), ("RETRACE_DIR", "/")]);
    println!("{}", r.stderr);
    assert_eq!(lines_of(&r.stderr, "not recorded ("), 1, "{}", r.stderr);
    assert_eq!(r.code, Some(0));
    assert!(!r.stdout.is_empty());
}

#[test]
fn a_crash_is_explained_and_exits_as_native() {
    let dir = scratch("ambient-crash");
    let r = retrace_test(retrace_guest::CRASHY, &[], &[("RETRACE_TEST_ALL", "1"), ("RETRACE_DIR", dir.to_str().unwrap())]);
    println!("{}", r.stderr);
    assert_eq!(r.code, Some(139), "{}", r.stderr);
    assert!(r.stderr.contains("SIGSEGV"), "{}", r.stderr);
    assert!(r.stderr.contains("a native run fails too (exit 139)"), "{}", r.stderr);
    assert_eq!(recordings(&dir).len(), 1);
}

#[test]
fn a_project_runner_is_honoured() {
    let dir = scratch("ambient-projrunner");
    std::fs::create_dir_all(dir.join(".cargo")).unwrap();
    std::fs::write(dir.join(".cargo/config.toml"), "[target.aarch64-apple-darwin]\nrunner = \"/usr/bin/true\"\n").unwrap();
    let rec = dir.join("rec");
    let env = [("CARGO_MANIFEST_DIR", dir.to_str().unwrap()), ("RETRACE_DIR", rec.to_str().unwrap())];
    // A program that is not a cargo test binary gets the project's runner and no line.
    let r = retrace_test(retrace_guest::HELLO_DYN, &[], &env);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(lines_of(&r.stderr, "own cargo runner"), 0, "{}", r.stderr);
    // A test binary gets one line.
    let deps = dir.join("deps");
    std::fs::create_dir_all(&deps).unwrap();
    let prog = deps.join("hello-0123456789abcdef");
    std::fs::copy(retrace_guest::HELLO_DYN, &prog).unwrap();
    let r = retrace_test(prog.to_str().unwrap(), &[], &env);
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert_eq!(lines_of(&r.stderr, "own cargo runner"), 1, "{}", r.stderr);
    assert!(!dir.join("rec").exists(), "no recording was made");
}

#[test]
fn check_exits_zero() {
    let r = util::run_bounded(util::bin(), &["test", "--check"], &[], 60);
    assert_eq!(r.code, Some(0));
    assert!(r.stdout.is_empty() && r.stderr.is_empty());
}
