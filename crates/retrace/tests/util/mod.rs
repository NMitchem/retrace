// Shared test helper module: each test binary `mod util;`s it but uses only the subset of helpers
// it needs, so some are legitimately unused per-binary.
#![allow(dead_code)]
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// M41: the debugger's hit oracle and the checks built on it (see `hits.rs`).
pub mod hits;
/// M43: a minimal gdb-remote client for `retrace gdbserver` (see `rsp.rs`).
pub mod rsp;
/// M58: `cargo test` of a fixture crate through the runner hook (see `cargo.rs`).
pub mod cargo;
/// M66: the connections to another program a recording holds, read from its landmarks (see `conns.rs`).
pub mod conns;

// `.cargo/config.toml`'s `runner` ad-hoc codesigns the binary cargo invokes
// directly (the test harness) with the hypervisor entitlement, but CARGO_BIN_EXE_retrace
// is a separate binary that this test spawns itself — it never passes through
// that runner. Every executable that calls hv_* needs the entitlement (see
// tools/codesign-run.sh), so sign it here the same way before exec'ing it.
//
// A19b: this used to `codesign -f` CARGO_BIN_EXE_retrace **in place**. `-f` replaces the
// file, so while one test process was re-signing it, a concurrent test process (cargo runs
// test *binaries* as separate processes — `--test-threads=1` only serialises threads within
// one) could observe it briefly missing and fail with "No such file or directory". Instead,
// copy it to a pid-unique path beside the original and sign the copy: two test processes can
// never write the same path, so the race is eliminated by construction rather than narrowed.
// The copy lives under `target/`, so no caller's path assumptions change. It is 14 MB and a gate
// makes one per test process, so before a process makes its own it removes those of processes
// that are gone (`remove_dead_copies`). Signed once per process via OnceLock, since every caller
// in a process wants the same signed copy.
/// Removes the signed copies of `binary` that test processes now gone left beside it: files named
/// `<binary>-signed-<pid>` where no process has that number.
pub fn remove_dead_copies(binary: &std::path::Path) {
    let (Some(dir), Some(name)) = (binary.parent(), binary.file_name().and_then(|n| n.to_str())) else { return };
    let prefix = format!("{name}-signed-");
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name();
        let Some(digits) = n.to_str().and_then(|n| n.strip_prefix(&prefix)) else { continue };
        if !digits.bytes().all(|b| b.is_ascii_digit()) { continue; }
        let Ok(pid) = digits.parse::<libc::pid_t>() else { continue };
        // SAFETY: signal 0 sends nothing; it only asks whether there is such a process.
        let gone = unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        // Another test process may remove the same file first.
        if gone { let _ = std::fs::remove_file(e.path()); }
    }
}

pub fn bin() -> &'static str {
    static SIGNED: OnceLock<String> = OnceLock::new();
    SIGNED.get_or_init(|| {
        let p = env!("CARGO_BIN_EXE_retrace");
        let ent = concat!(env!("CARGO_MANIFEST_DIR"), "/../../retrace.entitlements");
        remove_dead_copies(std::path::Path::new(p));
        let copy = format!("{p}-signed-{}", std::process::id());
        std::fs::copy(p, &copy).unwrap_or_else(|e| panic!("copy {p} -> {copy}: {e}"));
        let out = Command::new("codesign")
            .args(["-s", "-", "-f", "--entitlements", ent, &copy])
            .output()
            .expect("codesign");
        assert!(out.status.success(), "codesign -f --entitlements failed for {copy}: {}", String::from_utf8_lossy(&out.stderr));
        // std::fs::copy preserves the source's permission bits on Unix, but verify rather than
        // assume: an unsigned-and-inexecutable copy would fail far more confusingly downstream,
        // as a spawn error deep inside whichever test happened to call bin() first.
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&copy).expect("stat signed copy").permissions().mode();
        assert!(mode & 0o111 != 0, "signed copy {copy} is not executable (mode {mode:o})");
        copy
    }).as_str()
}

pub struct RunOut { pub code: i32, pub stdout: Vec<u8>, pub stderr: String }

/// One line on the test process's own stderr, past libtest's output capture. libtest captures
/// `eprintln!` in a test that passes, and a skip passes, so an `eprintln!` skip line reaches a gate
/// log only when its test fails (measured at M43's close). Moved here from `lldb_e2e` at M44 (A5).
pub fn announce(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "{line}");
}

fn run(args: &[&str]) -> RunOut {
    let out = Command::new(bin()).args(args).env_clear().output().unwrap();
    RunOut {
        code: out.status.code().unwrap_or(-1),
        stdout: out.stdout,
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

fn run_env(args: &[&str], env: &[(&str, &str)]) -> RunOut {
    let mut c = Command::new(bin());
    c.args(args);
    // M51 §3f (C6): the child starts with an empty environment plus `env`, so an exported
    // RETRACE_TRACE (which fired [M28 BANDSHRINK] on its own and greened sysbin_e2e's suppression
    // assertion), or anything else in the gate runner's environment, reaches neither retrace nor,
    // since M51, the program it records.
    c.env_clear();
    for (k, v) in env { c.env(k, v); }
    let out = c.output().unwrap();
    RunOut {
        code: out.status.code().unwrap_or(-1),
        stdout: out.stdout,
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

// Record `guest` into a fresh trace file in the system tempdir; a monotonic counter (plus
// this process's pid) keeps concurrent/repeated calls within one test binary from colliding.
pub fn record(guest: &str) -> (RunOut, std::path::PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let trace = std::env::temp_dir().join(format!("retrace-util-{}-{n}.bin", std::process::id()));
    let out = run(&["record", "-o", trace.to_str().unwrap(), guest]);
    (out, trace)
}

pub fn replay(trace: &std::path::Path) -> RunOut {
    run(&["replay", trace.to_str().unwrap()])
}

/// M48: `replay` with extra environment set on the REPLAYER (see `run_env`). The SIMD bug made a
/// replay's outcome depend on the host environment (walls.md §4 item 1), so `simd_e2e` replays one
/// trace under several environments and asserts they agree.
pub fn replay_env(trace: &std::path::Path, env: &[(&str, &str)]) -> RunOut {
    run_env(&["replay", trace.to_str().unwrap()], env)
}

/// M42: `retrace debug <trace> --script <script>`, killed after `secs` seconds. `None` for the
/// exit code means the bound fired. t0 measured hangs on exactly these scripts, and a hang must
/// fail its test rather than stall the gate.
///
/// It polls with `thread::sleep` and counts iterations, because clippy bans reading a clock. The
/// child writes to two temp files, never to pipes: a pipe nobody reads until exit blocks a child
/// whose transcript outgrows the pipe buffer, which would turn a long passing chain into a kill.
/// What was written before a kill is still returned.
pub fn debug_bounded(trace: &str, script: &str, secs: u64) -> (Option<i32>, String, String) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("retrace-dbg-{}-{n}", std::process::id()));
    let (out_p, err_p) = (base.with_extension("out"), base.with_extension("err"));
    let mut child = Command::new(bin())
        .args(["debug", trace, "--script", script])
        .stdout(std::fs::File::create(&out_p).expect("create debug stdout file"))
        .stderr(std::fs::File::create(&err_p).expect("create debug stderr file"))
        .spawn().expect("spawn debug");
    let mut code = None;
    for _ in 0..secs * 20 {
        if let Some(st) = child.try_wait().expect("try_wait debug") {
            code = Some(st.code().unwrap_or(-1));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if code.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let read = |p: &std::path::Path| {
        let s = String::from_utf8_lossy(&std::fs::read(p).unwrap_or_default()).into_owned();
        let _ = std::fs::remove_file(p);
        s
    };
    (code, read(&out_p), read(&err_p))
}

/// What a bounded run left (M49): `code` is the exit status, `128 + signo` for a death by signal
/// (the shell's convention, and the CLI's for a recorded crash), or `None` when the bound fired.
pub struct Bounded { pub code: Option<i32>, pub stdout: Vec<u8>, pub stderr: String }

/// M49: run `prog` with `args` and with `env` as its whole environment, stdin
/// `/dev/null`, killed after `secs` seconds. `debug_bounded`'s polling and temp files, for any
/// program: `bin()` for the CLI, or a guest run natively. The environment is cleared first, as
/// `run_env` clears it, so `env` is all the child gets (M51 C6).
pub fn run_bounded(prog: &str, args: &[&str], env: &[(&str, &str)], secs: u64) -> Bounded {
    run_bounded_at(None, prog, args, env, secs)
}

/// M56: `run_bounded` of the signed CLI with `dir` as its working directory, for a relative program
/// path and the default trace name.
pub fn run_in(dir: &std::path::Path, args: &[&str], env: &[(&str, &str)], secs: u64) -> Bounded {
    run_bounded_at(Some(dir), bin(), args, env, secs)
}

/// `run_bounded` of any program with `dir` as its working directory.
#[allow(dead_code)] // one test uses it
pub fn run_bounded_in(dir: &std::path::Path, prog: &str, args: &[&str], env: &[(&str, &str)], secs: u64) -> Bounded {
    run_bounded_at(Some(dir), prog, args, env, secs)
}

/// M66: `run_bounded` with the program's standard input a pipe that nothing ever writes to, and that stays open until the program has
/// ended: a program that polls its stdin finds it quiet, as it is from a terminal or a parent that has not spoken.
pub fn run_bounded_quiet_stdin(prog: &str, args: &[&str], env: &[(&str, &str)], secs: u64) -> Bounded {
    run_bounded_full(None, prog, args, env, secs, true)
}

fn run_bounded_at(dir: Option<&std::path::Path>, prog: &str, args: &[&str], env: &[(&str, &str)], secs: u64) -> Bounded {
    run_bounded_full(dir, prog, args, env, secs, false)
}

/// What `explain` says on stderr of a sentence that it took back (`check::stands` in the CLI).
pub const NOT_BORNE_OUT: &str = "a sentence that its step does not bear out";
/// What it says of one that named a word of which more came along than went on, where nothing says that the word was one number (`Exec::ask_what_was_named`).
pub const NAMES_MORE: &str = "a sentence that names more than went on";
/// What it says of a line that it names for a value of which its step left more (`Exec::ask_what_it_left`).
pub const LEFT_MORE: &str = "a sentence that its step left more than";
/// Whether a test looks at those of `LEFT_MORE` itself.
static LOOKED_AT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// What `run` gives, where the net may say `LEFT_MORE` of a right answer: it wants the cut on the line of the sum, and a sum of two `u8` is cut by the caller.
#[allow(dead_code)]
pub fn where_more_is_left<T>(run: impl FnOnce() -> T) -> T {
    LOOKED_AT.store(true, Ordering::Relaxed);
    let out = run();
    LOOKED_AT.store(false, Ordering::Relaxed);
    out
}
/// The variable that has a debug build of the CLI say them.
pub const SENTENCES: &str = "RETRACE_DEBUG_SENTENCES";

fn run_bounded_full(dir: Option<&std::path::Path>, prog: &str, args: &[&str], env: &[(&str, &str)], secs: u64, quiet_stdin: bool) -> Bounded {
    use std::os::unix::process::ExitStatusExt;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let base = std::env::temp_dir().join(format!("retrace-bounded-{}-{n}", std::process::id()));
    let (out_p, err_p) = (base.with_extension("out"), base.with_extension("err"));
    let mut c = Command::new(prog);
    c.args(args).env_clear().stdin(if quiet_stdin { std::process::Stdio::piped() } else { std::process::Stdio::null() })
        .stdout(std::fs::File::create(&out_p).expect("create stdout file"))
        .stderr(std::fs::File::create(&err_p).expect("create stderr file"));
    for (k, v) in env { c.env(k, v); }
    // A debugger here says which of `explain`'s sentences the step that it named does not bear out, and none may be so in any suite but where the test asks for them.
    let debugs = prog == bin() && args.first() == Some(&"debug") && !env.iter().any(|(k, _)| *k == SENTENCES);
    if debugs { c.env(SENTENCES, "1"); }
    if let Some(d) = dir { c.current_dir(d); }
    let mut child = c.spawn().unwrap_or_else(|e| panic!("spawn {prog}: {e}"));
    let mut code = None;
    for _ in 0..secs * 20 {
        if let Some(st) = child.try_wait().expect("try_wait") {
            code = Some(st.code().unwrap_or_else(|| 128 + st.signal().unwrap_or(0)));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if code.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let read = |p: &std::path::Path| {
        let b = std::fs::read(p).unwrap_or_default();
        let _ = std::fs::remove_file(p);
        b
    };
    let stdout = read(&out_p);
    let stderr = String::from_utf8_lossy(&read(&err_p)).into_owned();
    let mut faults = [NOT_BORNE_OUT, NAMES_MORE].into_iter().chain((!LOOKED_AT.load(Ordering::Relaxed)).then_some(LEFT_MORE));
    if debugs { assert!(faults.all(|fault| !stderr.contains(fault)), "{args:?}\n{stderr}\n{}", String::from_utf8_lossy(&stdout)); }
    Bounded { code, stdout, stderr }
}

// Record a dynamically-linked guest through real dyld via the CLI's `record` path.
pub fn record_dynamic(guest: &str) -> (RunOut, std::path::PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(1_000_000);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let trace = std::env::temp_dir().join(format!("retrace-dyn-{}-{n}.bin", std::process::id()));
    let out = run(&["record", "-o", trace.to_str().unwrap(), guest]);
    (out, trace)
}

// Record a dynamically-linked guest with extra environment set on the RECORDER, not the guest.
// Set on the child rather than via std::env::set_var, which is process-global and `unsafe` under
// the pinned 2024-edition toolchain — a test binary runs many tests in one process.
pub fn record_dynamic_env(guest: &str, env: &[(&str, &str)]) -> (RunOut, std::path::PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(2_000_000);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let trace = std::env::temp_dir().join(format!("retrace-dynenv-{}-{n}.bin", std::process::id()));
    let out = run_env(&["record", "-o", trace.to_str().unwrap(), guest], env);
    (out, trace)
}

// Record a dynamically-linked guest through real dyld, passing `args` as the guest's argv[1..].
// argv[0] is supplied by the CLI (the guest path), so `args` is exactly what the guest sees past it.
pub fn record_dynamic_args(guest: &str, args: &[&str]) -> (RunOut, std::path::PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(2_000_000);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let trace = std::env::temp_dir().join(format!("retrace-argv-{}-{n}.bin", std::process::id()));
    let mut argv = vec!["record", "-o", trace.to_str().unwrap(), guest];
    argv.extend_from_slice(args);
    (run(&argv), trace)
}

// M48: `record_dynamic_args` with extra environment set on the RECORDER (see `run_env`), for a
// channel the recorder prints only when asked: node_e2e's `RETRACE_SPRR`.
pub fn record_dynamic_args_env(guest: &str, args: &[&str], env: &[(&str, &str)]) -> (RunOut, std::path::PathBuf) {
    static NEXT: AtomicU64 = AtomicU64::new(3_000_000);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let trace = std::env::temp_dir().join(format!("retrace-argvenv-{}-{n}.bin", std::process::id()));
    let mut argv = vec!["record", "-o", trace.to_str().unwrap(), guest];
    argv.extend_from_slice(args);
    (run_env(&argv, env), trace)
}

/// (&g.st, &g.ptr) of the crashy.c fixture, discovered from the recorded marker convention —
/// see c/crashy.c's header comment. Shared by crashy_e2e / watch_dyn / crashy_cli.
pub fn discover_crashy_addrs(trace: &std::path::Path) -> (u64, u64) {
    let events = retrace_trace::Reader::open(trace).unwrap();
    let mut it = events.iter().filter_map(|e| match e {
        retrace_trace::Event::Syscall { num: 4, args, .. } if args[0] == 1 => Some(*args),
        _ => None,
    });
    while let Some(a) = it.next() {
        if a[2] == 7 { // the "CRASHY:" marker write
            let st = it.next().expect("&g.st reveal write")[1];
            let ptr = it.next().expect("&g.ptr reveal write")[1];
            return (st, ptr);
        }
    }
    panic!("CRASHY: marker write not found in trace");
}

/// M43: a copy of `trace` whose last `write` claims one byte more than was written, so replay's
/// divergence oracle fails at that landmark. Every record is re-framed with a fresh CRC by
/// `Writer`, so the trace is well-formed and only its content lies.
pub fn tamper_last_write(trace: &std::path::Path) -> std::path::PathBuf {
    let mut ev = retrace_trace::Reader::open(trace).unwrap();
    let i = ev.iter().rposition(|e| matches!(e, retrace_trace::Event::Syscall { num: 4, .. }))
        .expect("the trace has a write");
    if let retrace_trace::Event::Syscall { args, .. } = &mut ev[i] { args[2] += 1; }
    let out = trace.with_extension("tampered.bin");
    let mut w = retrace_trace::Writer::create(&out).unwrap();
    for e in &ev { w.append(e).unwrap(); }
    out
}

/// What a breadth-ladder rung guest yielded once it PROVED IT RAN.
pub struct RungOut { pub trace: std::path::PathBuf, pub stdout: Vec<u8> }

/// The breadth-ladder rung assertion: record `guest` through real dyld with `argv` as its
/// arguments (`&[]` for none), then replay it twice.
///
/// Demands a **clean exit 0 with exactly `expect_stdout`** — not merely that record and replay
/// agree. M6's convention makes a recorded crash a successful recording and a verified crash replay
/// a successful replay (both exit 139), so an agreement-only check is satisfied by a guest that died
/// inside dyld having executed none of its own code. `code == 0` is the discriminator: under M6 a
/// crash outcome always exits 139, so only a guest that reached its own `exit(0)` can pass, and the
/// stdout equality proves it got far enough to produce output.
///
/// Panics with a diagnostic on any failure — it is an assertion helper, and `tests/rung.rs` pins
/// both polarities.
pub fn assert_rung_records_and_replays(guest: &str, argv: &[&str], expect_stdout: &[u8]) -> RungOut {
    let (rec, trace) = record_dynamic_args(guest, argv);
    assert_rung(rec, trace, expect_stdout).0
}

/// M48: `assert_rung_records_and_replays` with extra environment on the RECORDER (see `run_env`),
/// returning the recorder's stderr beside the rung output, for a channel the recorder prints only
/// when asked (node_e2e's `RETRACE_SPRR`). The assertions are the same function's.
pub fn assert_rung_records_and_replays_env(guest: &str, argv: &[&str], expect_stdout: &[u8],
                                           env: &[(&str, &str)]) -> (RungOut, String) {
    let (rec, trace) = record_dynamic_args_env(guest, argv, env);
    assert_rung(rec, trace, expect_stdout)
}

/// The rung assertions both entry points above share, moved unchanged from
/// `assert_rung_records_and_replays` at M48. Returns the recorder's stderr too.
fn assert_rung(rec: RunOut, trace: std::path::PathBuf, expect_stdout: &[u8]) -> (RungOut, String) {
    assert_eq!(rec.code, 0,
        "rung guest must reach a clean exit(0); 139 means it CRASHED (M6 records that as a \
         successful recording, which is exactly what this assertion exists to reject). stderr:\n{}",
        rec.stderr);
    assert_eq!(rec.stdout, expect_stdout,
        "rung guest stdout mismatch — did it reach main? got {:?}, want {:?}",
        String::from_utf8_lossy(&rec.stdout), String::from_utf8_lossy(expect_stdout));
    for i in 0..2 {
        let rep = replay(&trace);
        assert_eq!(rep.code, 0, "replay {i} must exit 0. stderr:\n{}", rep.stderr);
        assert_eq!(rep.stdout, rec.stdout, "replay {i} stdout diverged from the recording");
    }
    (RungOut { trace, stdout: rec.stdout }, rec.stderr)
}

/// M48: every `MAP_JIT` mapping a recording made, as `[start, end)`: the `mmap` (197) landmarks
/// whose flags carry `MAP_JIT` (Task 6's `retrace_arch::MAP_JIT`) and that succeeded, at the
/// address they returned. It takes decoded events, so a test over a node trace (526 MB to 1.2 GB,
/// walls.md §2) decodes it once.
pub fn map_jit_ranges(events: &[retrace_trace::Event]) -> Vec<(u64, u64)> {
    events.iter().filter_map(|e| match e {
        retrace_trace::Event::Syscall { num, args, ret, err: false, .. }
            if *num == retrace_arch::SYS_MMAP && args[3] & retrace_arch::MAP_JIT != 0 => Some((*ret, *ret + args[1])),
        _ => None,
    }).collect()
}

/// Record `guest` TWICE and assert the two traces are byte-identical.
///
/// The second oracle. The replay divergence oracle compares a replay against ONE recording, so it is
/// structurally blind to a nondeterministic value entering the trace: the recording captures it once
/// and replay faithfully reproduces it forever. This one compares two RECORDINGS.
///
/// **Only valid for freestanding (`-nostdlib -static`) guests** — no clock, no entropy, no libmalloc,
/// no mach ports. Recordings of dyld/libSystem guests are NOT reproducible run-to-run, because
/// `gettimeofday` and `getentropy` are forwarded to the host and a libSystem polling loop takes a
/// different number of iterations per run (measured: `hello_dyn` traces differ structurally, by a
/// varying number of events, every time). That is accepted per-trace nondeterminism (M2-cpuid) and
/// does not threaten replay determinism, which the divergence oracle enforces per trace — but it does
/// put dyld guests out of this oracle's reach until both syscalls are synthesized.
pub fn assert_trace_reproducible(guest: &str) {
    let (r1, t1) = record(guest);
    assert_eq!(r1.code, 0, "first recording of {guest} failed: {}", r1.stderr);
    let (r2, t2) = record(guest);
    assert_eq!(r2.code, 0, "second recording of {guest} failed: {}", r2.stderr);
    assert_eq!(r1.stdout, r2.stdout, "stdout differed between two recordings of {guest}");
    // M62: compare with every `clock` zeroed: the recorded clock is host time and differs run to run.
    let (e1, e2) = (retrace_trace::without_clock(retrace_trace::Reader::open(&t1).expect("read trace 1")),
                    retrace_trace::without_clock(retrace_trace::Reader::open(&t2).expect("read trace 2")));
    let (b1, b2) = (bincode::serialize(&e1).expect("encode 1"), bincode::serialize(&e2).expect("encode 2"));
    if b1 != b2 {
        let at = b1.iter().zip(b2.iter()).position(|(x, y)| x != y);
        panic!("two recordings of {guest} produced different traces (lengths {} vs {}, first byte \
                difference at {:?}) — a nondeterministic value is entering the trace",
               b1.len(), b2.len(), at);
    }
}

/// Strip M19's symbol annotation (`"  in _child+0x30"`) from the end of a debugger line.
///
/// M19 appends that annotation to every pc-bearing line, which breaks assertions that used
/// `ends_with` to pin what comes *last*. Loosening those to `contains` is **not** an adequate
/// substitute and would silently weaken them: `thread_watch_e2e` depends on `thread=1` not also
/// matching a hypothetical `thread=10`, and only "nothing follows it" expresses that. Stripping the
/// annotation and keeping `ends_with` preserves the original property exactly.
///
/// The separator is two spaces before `in`, which is what `Exec::annot` emits and which no other
/// debugger line contains — symbol names never contain spaces.
pub fn strip_annot(line: &str) -> &str {
    line.split("  in ").next().unwrap_or(line)
}

/// M67: `explain` of `trace` under a budget of `steps` instructions, which a debug build takes from the environment: its lines. It must not fail,
/// whatever is refused.
pub fn explain_under(trace: &str, steps: u64) -> Vec<String> {
    let r = run_bounded(bin(), &["debug", trace, "--script", "explain"], &[("RETRACE_EXPLAIN_STEPS", &steps.to_string())], 300);
    assert_eq!(r.code, Some(0), "explain under {steps} instructions: {}\n{}", r.stderr, String::from_utf8_lossy(&r.stdout));
    String::from_utf8_lossy(&r.stdout).lines().map(str::to_string).collect()
}

/// M67: where `explain` of `trace` starts to say a line holding `said`: a budget, of up to 100,000 instructions, under which it does not, and one
/// no more than 128 above it under which it does. A search costs far more than that, so under either of them a search made next has nothing left.
pub fn budgets_around(trace: &str, said: &str) -> (u64, u64) {
    let says = |steps| explain_under(trace, steps).iter().any(|l| l.contains(said));
    let (mut without, mut with) = (0, 100_000);
    assert!(says(with), "explain never says `{said}`");
    while with - without > 128 {
        let middle = (without + with) / 2;
        if says(middle) { with = middle; } else { without = middle; }
    }
    (without, with)
}

/// M67: the line that says why a chase stopped for its budget.
pub const TOO_FAR_LINE: &str = "retrace:   could not follow it further: too far into the run (";

/// What `explain` says once of the lines that are `near` and not `at`: those of instructions in optimised code.
pub const NEAR: &str = "retrace:   near: this code is optimised, so the line can be a neighbouring statement's, or the call of a function that was inlined";

/// A line of an `explain` with what optimised code loaded said as a number, as of a debug build, so that one row can read both: `the 4 bytes at 0x16fdfd0c (300 as one number)` is `300 (4 bytes at
/// 0x16fdfd0c)` in a list and `300` after `computed from`, and a byte that can be a character `the byte 51 at 0x16fdfd0c`. The words themselves are held to by `what_optimised_code_loaded_is_what_the_memory_held`.
pub fn memory_as_a_number(l: &str) -> String {
    // The next sentence of the small gate's: `what the 4 bytes held (300 as one number) was computed from`.
    if let Some((held, after)) = l.strip_prefix("retrace:   what the ").and_then(|l| l.split_once(" held (")?.1.split_once(" as one number)")) { return format!("retrace:   {}{after}", held.split(" or ").next().unwrap()); }
    let list = l.starts_with("retrace:     the ");
    let from = if list { Some("retrace:     ".len()) } else { l.find(" from the ").map(|i| i + " from ".len()) };
    let Some(from) = from else { return l.to_string() };
    let read = || {
        let (place, rest) = l[from..].strip_prefix("the ")?.split_once(" (")?;
        let (held, after) = rest.split_once(" as one number)")?;
        let (bytes, at) = place.split_once(" at ")?;
        let size: u32 = if bytes == "byte" { 1 } else { bytes.strip_suffix(" bytes")?.parse().ok()? };
        let value = held.split_once(" or ").map_or(held.to_string(), |(first, other)| format!("{first} ({other} as {}{})", if other.starts_with('-') { 'i' } else { 'u' }, 8 * size));
        let said = if size == 1 && value.parse().is_ok_and(|b: u8| b.is_ascii_alphanumeric()) { format!("the byte {value} at {at}") } else if list { format!("{value} ({size} byte{} at {at})", if size == 1 { "" } else { "s" }) } else { value };
        Some(format!("{}{said}{after}", &l[..from]))
    };
    read().unwrap_or_else(|| l.to_string())
}

/// The JSON of an `explain` without the word that says the same of an input.
pub fn without_as_one_number(v: &mut serde_json::Value) {
    if let Some(o) = v.as_object_mut() { o.remove("as_one_number"); o.values_mut().for_each(without_as_one_number); }
    if let Some(all) = v.as_array_mut() { all.iter_mut().for_each(without_as_one_number); }
}

/// The lines `text` of an `explain` as the rows that both builds share read them: `near FILE:LINE` is `at FILE:LINE`, and the line that says what `near` means is left out. That
/// has to be there once where one of them is `near`, after the first, and else not. What the memory held is a number (`memory_as_a_number`).
pub fn read_as_at(text: Vec<String>) -> Vec<String> { near_as_at(text).iter().map(|l| memory_as_a_number(l)).collect() }

/// The same with what the memory held in its own words.
pub fn near_as_at(text: Vec<String>) -> Vec<String> {
    let place = |after: &str| after.split([' ', ',']).next().is_some_and(|word| word.trim_end_matches([':', ')']).rsplit_once(':').is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())));
    let is_near = |l: &str| l.match_indices(" near ").any(|(i, near)| place(&l[i + near.len()..]));
    let notes: Vec<usize> = (0..text.len()).filter(|&i| text[i] == NEAR).collect();
    match text.iter().position(|l| is_near(l)) {
        Some(first) => assert!(matches!(notes[..], [note] if note > first), "one line says what `near` is, after the first:\n{}", text.join("\n")),
        None => assert!(notes.is_empty(), "nothing is `near`:\n{}", text.join("\n")),
    }
    let at = |l: String| {
        let mut said = l.clone();
        for (i, near) in l.match_indices(" near ").collect::<Vec<_>>().into_iter().rev() { if place(&l[i + near.len()..]) { said.replace_range(i..i + near.len(), " at "); } }
        said
    };
    text.into_iter().filter(|l| l != NEAR).map(at).collect()
}

/// The lines of an `explain` of an optimised program that may say `at FILE:LINE`, by how they start, and what each line is of. None is of a calculation or of a cut, whose lines
/// are `near` (Amendment 1, Amendment 2 point 1). A new one has to be named here. Beside these, a line that has ` last written by ` is let be: it says who stored the other bytes of
/// a number, and how it starts varies (`the high byte was`, `the low 4 bytes were`).
pub const MAY_SAY_AT: [(&str, &str); 5] = [
    ("retrace:   last write: ", "a store of one field"),
    ("retrace:     called from ", "a call"),
    ("retrace:   in ", "the frame of a panic, and a call, the send (`in that recording: sent by`)"),
    ("retrace:   copied by ", "a copy of a whole struct"),
    ("retrace:   left is a value that the assert line itself stored", "the store of the assert's own line"),
];

/// That in the `explain` of `program` no line of a calculation or of a cut is said `at`, nor lacks `near` in the JSON, where the program is an optimised one (its name ends in `_o`).
/// `text` is the lines as they were said, `json` the answer. And the line that says what `near` means stands where a line is `near`, and nowhere else.
/// Two parts in C are built with `-O0`, and their lines are `at` in every program: `fields_kind.c`, and the copy of `cuts_c.c` whose functions' names end in 0 (the other copy is
/// built with `-O2`). The text's lines of `cuts_c.c` don't name the function, so of them only the JSON is held to it.
pub fn optimised_lines_are_near(program: &str, text: &[String], json: &serde_json::Value) {
    if !program.ends_with("_o") { return; }
    let name = |file: &str| file.trim_end_matches(|c: char| c == ':' || c.is_ascii_digit()).rsplit('/').next().unwrap_or("").to_string();
    let notes = text.iter().filter(|l| *l == NEAR).count();
    let place = |after: &str| after.split([' ', ',']).next().map(|word| word.trim_end_matches([':', ')'])).filter(|word| word.rsplit_once(':').is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))).is_some_and(|word| !["fields_kind.c", "cuts_c.c"].contains(&name(word).as_str()));
    let near = |l: &String| *l != NEAR && l.match_indices(" near ").any(|(i, near)| l[i + near.len()..].split([' ', ',']).next().is_some_and(|word| word.trim_end_matches([':', ')']).rsplit_once(':').is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))));
    assert_eq!(notes, usize::from(text.iter().any(near)), "{program}: the line that says what `near` is stands with a `near` line and only there:\n{}", text.join("\n"));
    for l in text.iter().skip_while(|l| !l.starts_with("retrace:   left ")).filter(|l| l.starts_with("retrace:   ")) {
        if l.contains(" last written by ") || MAY_SAY_AT.iter().any(|(start, _)| l.starts_with(start)) { continue; }
        assert!(!l.match_indices(" at ").any(|(i, at)| place(&l[i + at.len()..])), "{program}: a line of optimised code is said `at`: {l}\n{}", text.join("\n"));
    }
    fn walk(v: &serde_json::Value, of_a_step: bool, found: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(o) => {
                let file = o.get("file").and_then(serde_json::Value::as_str);
                let function = o.get("function").and_then(serde_json::Value::as_str).unwrap_or("");
                let plain = file.is_some_and(|file| file.ends_with("/fields_kind.c") || file.ends_with("/cuts_c.c") && function.ends_with('0'));
                if of_a_step && file.is_some() && !plain && o.get("near").and_then(serde_json::Value::as_bool) != Some(true) { found.push(v.to_string()); }
                for (k, v) in o { walk(v, ["lines", "stopped_at", "computed", "read_at", "load", "cut_before_or_when"].contains(&k.as_str()), found); }
            }
            serde_json::Value::Array(a) => a.iter().for_each(|v| walk(v, of_a_step, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(json, false, &mut found);
    assert!(found.is_empty(), "{program}: lines of optimised code without `near` in the JSON: {found:?}");
}

/// Records `cf_walls mode` into `t`, which waits on a program that says nothing, and ends the recorder with `signal` once it waits. Returns what the program
/// had printed.
pub fn stopped_while_it_waits(t: &std::path::Path, mode: &str, signal: i32) -> String {
    use std::io::{BufRead, Read};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut c = Command::new(bin());
    c.args(["record", "-o", t.to_str().unwrap(), retrace_guest::CF_WALLS, mode]).env_clear().stdout(Stdio::piped()).stderr(Stdio::null());
    // A suite started with SIGINT ignored passes that on to its children.
    // SAFETY: `signal` is async-signal-safe, and this runs in the child between fork and exec.
    unsafe { c.pre_exec(|| { libc::signal(libc::SIGINT, libc::SIG_DFL); Ok(()) }) };
    let mut child = c.spawn().expect("record");
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut printed = String::new();
    while !printed.lines().any(|l| l.starts_with("port ")) {
        assert_ne!(lines.read_line(&mut printed).expect("the program's output"), 0, "{mode}: it ended before it listened: {printed}");
    }
    let port: u16 = printed.lines().find_map(|l| l.strip_prefix("port ")).unwrap().parse().expect("a port");
    // `wait_recv` needs somebody to connect and then say nothing.
    let _silent = (mode == "wait_recv").then(|| std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect"));
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(child.try_wait().expect("wait").is_none(), "{mode}: the recorder did not wait");
    // SAFETY: a signal to the child this test started.
    unsafe { libc::kill(child.id() as i32, signal) };
    child.wait().expect("wait");
    lines.read_to_string(&mut printed).expect("the rest");
    printed
}
