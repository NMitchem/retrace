//! M43: real lldb against `retrace gdbserver` (spec
//! `docs/superpowers/specs/2026-09-25-retrace-m43-lldb-design.md` §4). The original design's exit
//! criterion, "reverse-step through a real crash in LLDB", on the repo-owned `crashy` fixture, and
//! on CPython when Homebrew's is installed.
//!
//! lldb is not a repo artifact, so each test skips with a loud `SKIPPED` line (`util::announce`) when
//! `/usr/bin/lldb --version` does not run. A silent skip reads as a green it did not earn. The lldb
//! invocation is `lldb -x -b -s <file> </dev/null`, never `-o`, which silently stops after a crash
//! or boundary stop and exits 0 (t0 L10). The script's last command prints `END`, and every test
//! asserts it.
mod util;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const GARBAGE_VA: u64 = 0x4000_DEAD_0000; // mirrors c/crashy.c
/// Seconds one lldb session may run before it is killed, so that a loop fails rather than stalls
/// (Ruling T5-d). The slowest session measured about 2 s (CPython's).
const BOUND: u64 = 120;
/// Spec §4's lldb, the one the server's behaviour was measured against (t0 L1–L10). Never the one
/// on `PATH`: a Homebrew LLVM `lldb` earlier there would put this gate on a different lldb.
const LLDB: &str = "/usr/bin/lldb";

/// Whether `LLDB --version` runs. Its first line is announced once, so a gate log shows which lldb ran.
fn lldb_runs() -> bool {
    static V: OnceLock<Option<String>> = OnceLock::new();
    V.get_or_init(|| {
        let v = Command::new(LLDB).arg("--version").output().ok().filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).lines().next().unwrap_or("").trim().to_string());
        match &v {
            Some(line) => util::announce(&format!("lldb_e2e runs {LLDB}: {line}")),
            None => util::announce(&format!("lldb_e2e: `{LLDB} --version` did not run")),
        }
        v
    }).is_some()
}

fn retrace_py() -> String { concat!(env!("CARGO_MANIFEST_DIR"), "/lldb/retrace.py").to_string() }

/// Start `retrace gdbserver <trace>`, run lldb with `cmds` (a `gdb-remote` line is prepended and an
/// `END` sentinel appended), return (lldb's exit code or None if killed at the bound, stdout, stderr).
/// The server and lldb are each held by a `KillOnDrop`, so every path, a panic included, kills and
/// reaps both.
fn session(trace: &Path, cmds: &[String]) -> (Option<i32>, String, String) { session_with(trace, &[], cmds) }

/// `session`, with `server_args` passed to `retrace gdbserver` after the trace (M44 B5: `--exe`).
fn session_with(trace: &Path, server_args: &[&str], cmds: &[String]) -> (Option<i32>, String, String) {
    let (srv, port, srv_err) = util::rsp::spawn_server(trace, server_args, None);
    let srv = util::rsp::KillOnDrop(srv);
    let base = std::env::temp_dir().join(format!("retrace-lldb-{}-{port}", std::process::id()));
    let (cmd_p, out_p, err_p) = (base.with_extension("cmds"), base.with_extension("out"), base.with_extension("err"));
    let mut script = vec![format!("gdb-remote 127.0.0.1:{port}"), format!("command script import {}", retrace_py())];
    script.extend(cmds.iter().cloned());
    script.push(r#"script print("END")"#.into());
    std::fs::write(&cmd_p, script.join("\n") + "\n").unwrap();
    let mut lldb = util::rsp::KillOnDrop(Command::new(LLDB).args(["-x", "-b", "-s", cmd_p.to_str().unwrap()])
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&out_p).unwrap()).stderr(std::fs::File::create(&err_p).unwrap())
        .spawn().expect("spawn lldb"));
    let mut code = None;
    for _ in 0..BOUND * 20 {
        if let Some(st) = lldb.0.try_wait().unwrap() { code = Some(st.code().unwrap_or(-1)); break; }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    drop(lldb); // killed here if the bound fired
    drop(srv);
    let read = |p: &PathBuf| { let s = std::fs::read_to_string(p).unwrap_or_default(); let _ = std::fs::remove_file(p); s };
    let _ = std::fs::remove_file(&cmd_p);
    let srv_log = read(&srv_err);
    (code, read(&out_p), read(&err_p) + "\n--- gdbserver stderr\n" + &srv_log)
}

/// The corrupting store, by an oracle the server cannot influence: step window T (the crash's)
/// with a fresh session until g.ptr changes. Returns the pc before the store, the store's, and the
/// one after it. The first and last are read, not computed: the loop may branch.
fn crashy_store(trace: &Path, ptr: u64) -> (u64, u64, u64) {
    let events = retrace_trace::Reader::open(trace).unwrap();
    let t = events.iter().position(|e| matches!(e, retrace_trace::Event::Crash { .. })).expect("a crash");
    let mut s = retrace_core::seek(trace, t, 0).unwrap();
    let before = s.read_mem(ptr, 8).unwrap();
    let mut prev = None;
    loop {
        let pc = s.pc();
        s.step_insns(1).expect("the store comes before the fault");
        if s.read_mem(ptr, 8).unwrap() != before {
            return (prev.expect("the store is not window T's first instruction"), pc, s.pc());
        }
        prev = Some(pc);
    }
}

/// Every value lldb printed after `key` (`old value:` / `new value:`), in order. lldb prints an
/// integer in decimal, or in hex with `0x`. Both are accepted, so the assertions do not depend on
/// the format.
fn values(out: &str, key: &str) -> Vec<u64> {
    out.match_indices(key).filter_map(|(i, _)| {
        let t = out[i + key.len()..].split_whitespace().next()?;
        match t.strip_prefix("0x") { Some(h) => u64::from_str_radix(h, 16).ok(), None => t.parse().ok() }
    }).collect()
}

fn crashy_trace() -> PathBuf {
    let (rec, t) = util::record_dynamic(retrace_guest::CRASHY);
    assert_eq!(rec.code, 139, "record crashy: {}", rec.stderr);
    t
}

/// The first `bl` in `crashy`'s `_main` (its `fstat` call), from the fixture's symbols and the
/// recording's own bytes: `EXE_BASE` is `crashy`'s `__TEXT` vmaddr, so `nm`'s address is the guest
/// pc. Never hard-coded. The target is not decoded: every row below expects `bl + 4` (M44 Task 9b —
/// with `__PAGEZERO` no longer in lldb's loader, lldb unwinds normally and every stepping command
/// stops at the return address, never at the call's target).
fn crashy_first_bl(trace: &Path) -> u64 {
    let out = Command::new("nm").arg(retrace_guest::CRASHY).output().expect("nm");
    let main = String::from_utf8(out.stdout).unwrap().lines().find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() == 3 && f[2] == "_main").then(|| u64::from_str_radix(f[0], 16).unwrap())
    }).expect("_main in crashy");
    let s = retrace_core::seek(trace, 1, 0).unwrap();
    let code = s.read_mem(main, 256).expect("main's text is in the recording");
    let i = code.chunks(4).position(|w| u32::from_le_bytes(w.try_into().unwrap()) & 0xfc00_0000 == 0x9400_0000)
        .expect("a bl in main's first 64 instructions");
    main + 4 * i as u64
}

fn crashy_script(ptr: u64) -> Vec<String> {
    vec!["process continue".into(), "bt 1".into(),
         format!("watchpoint set expression -w write -s 8 -- {ptr:#x}"),
         "process continue -R".into(), "register read pc".into(),
         "rsi".into(), "register read pc".into(),
         "process continue -F".into(), "register read pc".into()]
}

#[test]
fn lldb_reverse_debugs_crashy_from_the_crash_to_its_corrupting_store() {
    if !lldb_runs() {
        util::announce("SKIPPED lldb_reverse_debugs_crashy…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let trace = crashy_trace();
    let (_st, ptr) = util::discover_crashy_addrs(&trace);
    let (prev, store, next) = crashy_store(&trace, ptr);
    let (code, out, err) = session(&trace, &crashy_script(ptr));
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end: {t}");
    assert_eq!(code, Some(0), "{t}");
    assert!(out.contains("stop reason = start of recording"), "connect: {t}");
    assert!(out.contains(&format!("stop reason = EXC_BAD_ACCESS (code=1, address={GARBAGE_VA:#x})")), "{t}");
    assert!(out.contains("crashy`main"), "frame #0 is symbolicated from the recording's exe: {t}");
    assert!(out.contains("stop reason = watchpoint 1"), "{t}");
    let pcs: Vec<u64> = out.lines().filter_map(|l| l.trim().strip_prefix("pc = "))
        .map(|v| u64::from_str_radix(v.split_whitespace().next().unwrap().trim_start_matches("0x"), 16).unwrap())
        .collect();
    assert_eq!(pcs, vec![store, prev, next],
        "c -R stops before the store, rsi one instruction earlier, c -F after the store: {t}");
    // Backward, lldb's old value is the one it last saw (the garbage, at the crash), and the new one
    // is memory before the store (&g.buf[0]). Forward again, the store writes the garbage back.
    // `watchpoint set` prints the value it read as a lone `new value:`, which is no stop's report,
    // so the stops' values are read from `c -R` on.
    let stops = &out[out.find("(lldb) process continue -R").unwrap_or_else(|| panic!("c -R ran: {t}"))..];
    assert_eq!(values(stops, "old value:"), vec![GARBAGE_VA, ptr - 32], "{t}");
    assert_eq!(values(stops, "new value:"), vec![ptr - 32, GARBAGE_VA], "{t}");
    assert!(out.contains("stop reason = trace"), "rsi: {t}");
}

#[test]
fn an_lldb_session_is_deterministic() {
    if !lldb_runs() {
        util::announce("SKIPPED an_lldb_session_is_deterministic: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let trace = crashy_trace();
    let (_st, ptr) = util::discover_crashy_addrs(&trace);
    // The port is in the `gdb-remote` line and in the script's path, which lldb echoes
    // (`command source -s 0 '…/retrace-lldb-<pid>-<port>.cmds'`). Both are normalised (t0 L10).
    let norm = |s: &str| s.lines().map(|l| if l.contains("gdb-remote 127.0.0.1:") { "gdb-remote <port>" }
            else if l.contains("retrace-lldb-") { "<script path>" } else { l })
        .collect::<Vec<_>>().join("\n");
    // Each session must itself have run to its end: two that fail the same way (a refused
    // connection, the same stall killed at the bound) would compare equal.
    let run = || {
        let (code, out, err) = session(&trace, &crashy_script(ptr));
        let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
        assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end: {t}");
        assert_eq!(code, Some(0), "{t}");
        out
    };
    let (a, b) = (run(), run());
    assert!(a.contains("stop reason = watchpoint 1"), "the transcript reached the watch: {a}");
    assert_eq!(norm(&a), norm(&b), "two sessions, one transcript (t0 L10)");
}

#[test]
fn lldb_reverse_debugs_cpython_from_the_crash_to_the_store_of_the_pointer() {
    const REAL: &str = "/opt/homebrew/Frameworks/Python.framework/Versions/3.14/Resources/Python.app/Contents/MacOS/Python";
    const TARGET: u64 = 0x4000_DEAD_0000;
    if !lldb_runs() || !Path::new(REAL).exists() {
        util::announce(&format!("SKIPPED lldb_reverse_debugs_cpython…: needs {LLDB} and {REAL}. This gate did NOT run."));
        return;
    }
    let (rec, trace) = util::record_dynamic_args(REAL, &[retrace_guest::CRASH_PY]);
    let stdout = String::from_utf8_lossy(&rec.stdout).into_owned();
    let start = stdout.find("CRASHPY cell=0x").expect("the marker line") + "CRASHPY cell=0x".len();
    let cell = u64::from_str_radix(&stdout[start..].chars().take_while(|c| c.is_ascii_hexdigit()).collect::<String>(), 16).unwrap();
    // Forward again with `-F`, not `thread step-inst`: after `-R` lldb's direction is reverse, and
    // what a step does then is not something t0 measured. `-F` re-reports the same store, retired
    // (§3c: the reverse stop is an arrival before it).
    let cmds = vec!["process continue".into(),
        format!("watchpoint set expression -w write -s 8 -- {cell:#x}"),
        "process continue -R".into(),
        format!("memory read -s8 -fx -c1 {cell:#x}"),
        "process continue -F".into(),
        format!("memory read -s8 -fx -c1 {cell:#x}")];
    let (code, out, err) = session(&trace, &cmds);
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "{t}");
    assert_eq!(code, Some(0), "{t}");
    assert!(out.contains(&format!("address={TARGET:#x})")), "the crash is the deref: {t}");
    assert_eq!(out.matches("stop reason = watchpoint 1").count(), 2, "backward, then forward: {t}");
    // By effect (cpython_crash_e2e's proof): before the store the cell is not TARGET; after the
    // forward watch stop it is. `memory read -fx` prints "0x<addr>: 0x<value>".
    let reads: Vec<&str> = out.lines().filter(|l| l.starts_with(&format!("{cell:#x}:"))).collect();
    assert_eq!(reads.len(), 2, "{t}");
    assert!(!reads[0].contains(&format!("{TARGET:#018x}")) && reads[1].contains(&format!("{TARGET:#018x}")), "{t}");
}

/// `thread list`'s rows, as (selected, tid, pc, stop reason). lldb prints
/// `* thread #1: tid = 0x0001, 0x00000001804afaf8, stop reason = instruction step into`.
fn thread_rows(out: &str) -> Vec<(bool, u64, u64, &str)> {
    let hex = |s: &str| u64::from_str_radix(s.trim().trim_start_matches("0x"), 16).ok();
    out.lines().filter_map(|l| {
        let (head, rest) = l.split_once(": tid = ")?;
        let mut f = rest.split(", ");
        let (tid, pc) = (hex(f.next()?)?, hex(f.next()?)?);
        Some((head.trim_start().starts_with('*'), tid, pc, rest.split_once("stop reason = ")?.1))
    }).collect()
}

/// Every `process plugin packet monitor where` reply, past its `at (`: `n, k) phase=… pc=… thread=…`.
/// lldb prints each on a line of its own.
fn wheres(out: &str) -> Vec<&str> { out.lines().filter_map(|l| l.strip_prefix("at (")).collect() }

/// lldb's commands from the connect to the stop at landmark `n`'s svc, with the `m` earlier stops
/// there ignored (`continue_to_window` counts them), and that breakpoint then deleted.
fn to_svc(svc: u64, m: usize) -> Vec<String> {
    vec![format!("breakpoint set -a {svc:#x} -i {m}"), "process continue".into(), "breakpoint delete 1".into()]
}

/// `session`, with lldb's gdb-remote packet log enabled after the connect. Also returns every
/// packet lldb sent, as the log prints it past `send packet: $` (checksum included).
fn packet_logged_session(trace: &Path, cmds: &[String]) -> (Option<i32>, String, String, Vec<String>) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pkt = std::env::temp_dir().join(format!("retrace-lldb-{}-{n}.packets", std::process::id()));
    let mut all = vec![format!("log enable -f {} gdb-remote packets", pkt.display())];
    all.extend(cmds.iter().cloned());
    let (code, out, err) = session(trace, &all);
    let log = std::fs::read_to_string(&pkt).unwrap_or_default();
    let _ = std::fs::remove_file(&pkt);
    let sends = log.lines().filter_map(|l| l.split_once("send packet: $").map(|(_, p)| p.to_string())).collect();
    (code, out, err, sends)
}

/// A `vCont`'s actions, without the checksum. None for any other packet.
fn vcont_actions(p: &str) -> Option<Vec<&str>> {
    p.strip_prefix("vCont;").map(|b| b.split('#').next().unwrap_or("").split(';').collect())
}
/// A step, as the server reads one: a `vCont` with a step action ANYWHERE (`vCont;c:1;s:2` is a
/// step, gdbserver.rs `handle`'s `vCont` arm).
fn is_step(p: &str) -> bool { vcont_actions(p).is_some_and(|a| a.iter().any(|x| x.starts_with(['s', 'S']))) }
/// A resume: `c`, or a `vCont` of continue actions alone.
fn is_resume(p: &str) -> bool {
    p.starts_with("c#") || vcont_actions(p).is_some_and(|a| a.iter().all(|x| x.starts_with(['c', 'C'])))
}

#[test]
fn lldb_steps_a_blocked_thread_into_another_threads_breakpoint_and_one_that_is_not_running() {
    // M44 B6(a)'s and B6(b)'s loop checks in lldb itself (spec §3c). M43 armed nothing during a
    // blocked step (R7's fallback, Ruling T4-a), because lldb-2100 re-stepped forever when another
    // thread's hit was reported on that thread (Task 4: 307,016 × `vCont;s:1` in 60 s). B6(a)
    // reports the hit in t0 L7's measured-safe form instead: `reason:exception` on the STEPPED
    // thread, naming the hit. lldb sends the step once and shows that stop on the stepped thread.
    // With B6(a) undone, session A ends `instruction step into` at svc + 4, at a later landmark,
    // which the row and the second `where` catch. Each session is bounded (BOUND), so a loop fails
    // as a killed session with no END. Session B stepped a thread that is not running: M43 refused
    // it on that thread (§3d rule 1, Ruling T4-b; named on the running thread instead, lldb looped:
    // 80,103 × `vCont;s:2` in 60 s). B6(b) runs until the thread is scheduled and steps it, and
    // lldb sends the step once. With B6(b) undone, the step is refused in place, and the thread's
    // pc is its saved one, one instruction short of the row's.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_steps_a_blocked_thread…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (tr, n, t) = util::rsp::threadrust_block();
    let svc = util::rsp::trap_pc(tr, n);
    let b = retrace_core::seek(tr, n + 1, 0).unwrap().pc(); // where the other thread runs first
    // lldb's ignore count: the stops at svc before window n, counted over the wire. `n` varies
    // between recordings, so it is never a constant.
    let m = {
        let mut c = util::rsp::Rsp::spawn(tr, &[]);
        assert_eq!(c.send(&format!("Z0,{svc:x},4")), "OK");
        util::rsp::continue_to_window(&mut c, n).0
    };
    let (me, other) = (u64::from(t) + 1, if t == 0 { 2 } else { 1 }); // RSP tids
    let where_ = || "process plugin packet monitor where".to_string();

    // Session A (M44 B6(a)): the step blocks, and the other thread's breakpoint at `b` ends it:
    // stopped on the stepped thread, reason exception, naming the hit — and lldb does not re-step.
    let mut a = to_svc(svc, m);
    a.extend([where_(), format!("breakpoint set -a {b:#x}"), "thread step-inst".into(), "thread list".into(),
              where_()]);
    let (code, out, err) = session(tr, &a);
    let ta = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end — no re-step loop: {ta}");
    assert_eq!(code, Some(0), "{ta}");
    let rows = thread_rows(&out);
    let stepped = rows.iter().find(|r| r.1 == me).unwrap_or_else(|| panic!("the stepped thread's row: {ta}"));
    assert!(stepped.3.contains(&format!("hit breakpoint at {b:#x}")), "{rows:?}: {ta}");
    // Still the selected thread, at its blocked resume pc: one past the `svc`.
    assert!(stepped.0, "the stepped thread is selected: {rows:?}: {ta}");
    assert_eq!(stepped.2, svc + 4, "{rows:?}: {ta}");
    let w = wheres(&out);
    assert_eq!(w.len(), 2, "{ta}");
    assert!(w[0].starts_with(&format!("{n}, ")), "lldb stopped in window n = {n}: {ta}");
    assert!(w[1].starts_with(&format!("{}, 0", n + 1)), "parked at the other thread's hit: {ta}");

    // Session B (M44 B6(b)): a step of the thread that is not running runs until it is, then steps
    // it: lldb shows that thread stopped by the step, one instruction past where it resumed.
    // lldb numbers threads in the order it first sees them, and thread 1 is alone at the start of
    // recording, so the other thread's lldb index is its RSP tid; the `*` row's tid confirms it.
    // The oracle is bounded by the recording's length (Ruling P4): a seek that fails yields None.
    let len = retrace_trace::Reader::open(tr).unwrap().len();
    let want_b = (n + 1..len).find_map(|mm| {
        let mut s = retrace_core::seek(tr, mm, 0).ok()?;
        (u64::from(s.current_thread()) + 1 == other).then(|| { s.step_insns(1).unwrap(); s.pc() })
    }).expect("the other thread runs again");
    let mut bb = to_svc(svc, m);
    bb.extend([format!("thread select {other}"), "thread step-inst".into(), "thread list".into()]);
    // lldb-2100 races itself here: on a loaded machine, 1 to 3 runs in 100, it prints the stepped
    // thread's frame and its later `thread list` row at the pc it had BEFORE the step, though the
    // server's reply named the new one (measured with the server's replies logged: `vCont;s:2`
    // answered `thread-pcs:…,1804ecc18` and `20:` the same, and lldb still listed `…ecc14`; the
    // packet sequences of passing and failing runs are identical). It happens at 932ab9f, before
    // M52, so it is not a server or recording change. B6(b) undone is deterministic: the step is
    // refused in place and EVERY session lists the old pc. So one repeat tells the two apart, and
    // the row must be wrong in both sessions to fail.
    let mut last = String::new();
    for attempt in 0..2 {
        let (code, out, err) = session(tr, &bb);
        let tb = format!("attempt {attempt}: exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
        assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end — no re-step loop: {tb}");
        assert_eq!(code, Some(0), "{tb}");
        let row = thread_rows(&out).into_iter().find(|r| r.0).unwrap_or_else(|| panic!("a selected thread: {tb}"));
        if (row.1, row.2) == (other, want_b) { return; }
        last = format!("{tb}\nrow {row:?}, want ({other}, {want_b:#x})");
    }
    panic!("the stepped thread's row was wrong in two sessions: {last}");
}

#[test]
fn lldb_steps_a_thread_the_recording_ends_before_without_looping() {
    // M44 Ruling T12-a's loop check in lldb itself, the review's probe. At crashthread's crash,
    // main is live, blocked in `pthread_join`, and nothing runs it again. Before T12-a, B6(b)'s
    // step of main was answered with the child's terminal, named on the child. lldb had suspended
    // the child for the step, so it ignored that stop and re-stepped main until the bound killed
    // it (128 × `vCont;s:1` in 30 s). Now the step is main's refusal, in t0 L7's form, naming the
    // terminal. The session is bounded (BOUND), so a loop fails as a killed session with no END.
    // With T12-a undone, this row fails exactly that way.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_steps_a_thread_the_recording_ends_before…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (tr, _, t) = util::rsp::crashthread_block();
    let by = retrace_trace::Reader::open(tr).unwrap().iter().find_map(|e| match e {
        retrace_trace::Event::Crash { thread, .. } => Some(u64::from(*thread) + 1),
        _ => None,
    }).expect("crashthread crashes");
    // lldb numbers threads in the order it first sees them, and main is alone at the start of
    // recording, so main's lldb index is its RSP tid; the `*` row's tid confirms it.
    let me = u64::from(t) + 1;
    assert_ne!(by, me, "the recording ends on another thread");
    let cmds = vec!["process continue".into(), format!("thread select {me}"), "thread step-inst".into(),
                    "thread list".into()];
    let (code, out, err, sends) = packet_logged_session(tr, &cmds);
    let tt = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end — no re-step loop: {tt}");
    assert_eq!(code, Some(0), "{tt}");
    assert!(!sends.is_empty(), "lldb's packet log is empty: {tt}");
    // Measured: one `vCont;s:1`. At most two is Ruling T12-a's bar.
    let steps = sends.iter().filter(|p| is_step(p)).count();
    assert!((1..=2).contains(&steps), "the step is sent, and not re-sent without end: {steps} steps: {sends:?}: {tt}");
    // lldb shows main stopped by the refusal. Measured: `* thread #1: tid = 0x0001,
    // 0x00000001804afaf8, stop reason = the recording ended (thread 2 crashed: pc=0x10000050c
    // far=0x4000dead0000 esr=0x92000045) before thread 1 ran`.
    let sel = thread_rows(&out).into_iter().find(|r| r.0).unwrap_or_else(|| panic!("a selected thread: {tt}"));
    assert_eq!(sel.1, me, "{tt}");
    assert!(sel.3.starts_with(&format!("the recording ended (thread {by} crashed: pc=0x"))
        && sel.3.ends_with(&format!(") before thread {me} ran")), "{sel:?}: {tt}");
}

#[test]
fn lldb_steps_the_other_thread_at_the_end_of_a_stopped_recording_without_looping() {
    // At the end of a recording whose recorder was stopped while the program waited, `thread step-inst` and `thread continue` of the thread that did not make
    // the last record have nothing to run. The stop is named on the thread lldb resumed: named on the other one, which lldb has suspended, it is ignored, and
    // lldb resumes again for ever. The session is bounded (BOUND), so a loop fails as a killed session with no END.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_steps_the_other_thread_at_the_end…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let tr = std::env::temp_dir().join(format!("retrace-lldb-stopped-{}.bin", std::process::id()));
    util::stopped_while_it_waits(&tr, "wait_join", libc::SIGINT);
    let cmds = vec!["process continue".into(), "thread select 1".into(), "thread step-inst".into(), "thread list".into(),
                    "thread continue 1".into(), "thread list".into()];
    let (code, out, err, sends) = packet_logged_session(&tr, &cmds);
    let tt = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end, no loop: {tt}");
    assert_eq!(code, Some(0), "{tt}");
    let steps = sends.iter().filter(|p| is_step(p)).count();
    let resumes = sends.iter().filter(|p| is_resume(p)).count();
    assert_eq!((steps, resumes), (1, 2), "one step, and the two continues, none re-sent: {sends:?}: {tt}");
    let rows = thread_rows(&out);
    let asked: Vec<_> = rows.iter().filter(|r| r.1 == 1).collect();
    assert_eq!(asked.len(), 2, "thread 1's stop, after the step and after the continue: {rows:?}: {tt}");
    assert!(asked.iter().all(|r| r.3.starts_with("the recording ended (its last record is on thread 2) before thread 1 ran")), "{rows:?}: {tt}");
    let _ = std::fs::remove_file(&tr);
}

#[test]
fn lldb_continues_the_other_thread_at_every_end_without_looping() {
    // `thread continue` of a live thread that did not make the recording's last record, at its end: lldb sends `vCont;c:<tid>`, with no default action, and
    // has suspended the rest. A stop named on the thread of the last record was ignored and the `c` sent again for ever (more than a thousand times in 60 s on
    // 0.5.1 and 0.5.2, at each of these four ends). Each session is bounded (BOUND) and its end kills the server and lldb, so a loop fails and does not stall.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_continues_the_other_thread_at_every_end…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let stopped = std::env::temp_dir().join(format!("retrace-lldb-ends-stopped-{}.bin", std::process::id()));
    util::stopped_while_it_waits(&stopped, "wait_join", libc::SIGINT);
    let (rec, exited) = util::record_dynamic(retrace_guest::DISPATCH_DYN);
    assert_eq!(rec.code, 0, "record dispatch_dyn: {}", rec.stderr);
    let (rec, walled) = util::record_dynamic_args(retrace_guest::CF_WALLS, &["threadchroot"]);
    assert_eq!(rec.code, 4, "record threadchroot ends at its wall: {}", rec.stderr);
    let crashed = util::rsp::crashthread_block().0.to_path_buf();
    let mut wrong = Vec::new();
    for (end, tr) in [("interrupted", &stopped), ("exit", &exited), ("crash", &crashed), ("wall", &walled)] {
        // Which thread the end is on, and another live one, asked of the server.
        let (last, other) = {
            let mut g = util::rsp::Rsp::spawn(tr, &[]);
            let stop = g.send("c");
            let last = u64::from_str_radix(util::rsp::key(&stop, "thread").expect("a thread"), 16).unwrap();
            let live = util::rsp::key(&stop, "threads").expect("the threads").split(',').map(|t| u64::from_str_radix(t, 16).unwrap());
            (last, live.into_iter().find(|&t| t != last).unwrap_or_else(|| panic!("{end}: a second live thread: {stop}")))
        };
        let resume = format!("script lldb.debugger.HandleCommand('thread continue %d' % lldb.process.GetThreadByID({other}).GetIndexID())");
        let (code, out, err, sends) = packet_logged_session(tr, &["process continue".into(), resume, "thread list".into()]);
        let tt = format!("exit {code:?}, {} packets\n--- stdout\n{out}\n--- stderr\n{err}", sends.len());
        let alone = sends.iter().filter(|p| p.starts_with(&format!("vCont;c:{other:x}#"))).count();
        let said = thread_rows(&out).into_iter().any(|r| r.1 == other && r.3.starts_with("the recording ended ("));
        if !(code == Some(0) && out.lines().any(|l| l.trim() == "END") && alone == 1 && said) {
            let short: String = tt.chars().take(3000).collect();
            wrong.push(format!("{end} (end on thread {last}, continued {other}): the resume sent {alone} times, its stop on that thread {said}: {short}"));
        }
    }
    let _ = std::fs::remove_file(&stopped);
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn lldb_continues_to_the_end_of_a_walled_recording_and_back_without_looping() {
    // M66 (D9): a recording a wall ended is opened by `gdbserver` up to its last record. The end is an exception stop on the thread that
    // made that record, with the wall's text, and the session is alive, so lldb goes on to it and back from it. The row guards what a
    // stop that lldb does not understand would do: re-send `c` for ever, or drop the connection. The session is bounded (BOUND), so
    // a loop fails as a killed session with no END, and the packet log counts the resumes it sent.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_continues_to_the_end_of_a_walled_recording…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (rec, tr) = util::record_dynamic_args(retrace_guest::CF_WALLS, &["pause"]);
    assert_eq!(rec.code, 4, "record pause ends at its wall: {}", rec.stderr);
    let cmds = vec!["process continue".into(), "thread list".into(), "process continue -R".into(), "thread list".into()];
    let (code, out, err, sends) = packet_logged_session(&tr, &cmds);
    let tt = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end, no loop: {tt}");
    assert_eq!(code, Some(0), "{tt}");
    assert!(!sends.is_empty(), "lldb's packet log is empty: {tt}");
    // Measured: one forward `c` and one reverse `bc`. A loop is hundreds of either.
    let (fwd, back) = (sends.iter().filter(|p| p.starts_with("c#")).count(), sends.iter().filter(|p| p.starts_with("bc#")).count());
    assert_eq!((fwd, back), (1, 1), "the two continues are sent once each, and not re-sent without end: {sends:?}: {tt}");
    // At the end lldb shows the stop with the wall's text, on the thread that made the last record and with its pc; going back it is
    // at the start of the recording again.
    assert!(out.contains("stop reason = the recording ends here: stopped at a wall: DEADLOCK"), "lldb shows the wall: {tt}");
    let rows = thread_rows(&out);
    assert_eq!(rows.len(), 2, "one thread list at the end and one at the start: {rows:?}: {tt}");
    assert!(rows[0].0 && rows[0].1 == 1 && rows[0].3.starts_with("the recording ends here: stopped at a wall: DEADLOCK"), "{rows:?}: {tt}");
    assert!(rows[1].0 && rows[1].3 == "start of recording" && rows[1].2 != rows[0].2, "back at the start of the recording: {rows:?}: {tt}");
    let _ = std::fs::remove_file(&tr);
}

#[test]
fn lldb_steps_a_thread_across_its_own_exit_without_looping() {
    // M44 B3's loop check in lldb itself (spec §3c): M43 measured lldb re-stepping forever when a
    // step was answered on another thread, and B3's stop is named on the running thread. The
    // session is bounded (BOUND), so a loop fails here as a killed session with no END.
    //
    // lldb-2100 does not loop, and it does not display B3's own stop either. The server answers the
    // step with the exception stop on the running thread, tid 1 (`gdbserver_e2e`'s
    // `a_step_across_the_stepped_threads_own_exit_stops_there` pins that). lldb suspended tid 1 for
    // the `vCont;s:2`, so it ignores the stop. Its step log (`log enable lldb step thread`,
    // `docs/sweep-evidence/2026-09-27-m44-t0/t8/t8-lldb-steplog.log`, line 46) reads
    // `Thread::ShouldStop for tid = 0x0001 0x0001, should_stop = 0 (ignore since thread was
    // suspended)`. The stepped thread is gone, so nothing re-steps: lldb sends one `c`. With no
    // breakpoint ahead, that runs to the end of the recording. This is lldb's behaviour, not the
    // server's, pinned so that a change in it is seen; the display is routed (M44 Ruling T8-a). The
    // `c` is a real continue from the exit's boundary, so lldb no longer skips the breakpoints
    // after the exit (the next row).
    if !lldb_runs() {
        util::announce("SKIPPED lldb_steps_a_thread_across_its_own_exit…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (tr, x, child) = util::rsp::threadrust_child_exit();
    let ev = retrace_trace::Reader::open(tr).unwrap();
    let (exit_code, exit_thread) = ev.iter().find_map(|e| match e {
        retrace_trace::Event::Exit { code, thread } => Some((*code, *thread)),
        _ => None,
    }).expect("threadrust exits");
    let svc = util::rsp::trap_pc(tr, x);
    let m = {
        let mut c = util::rsp::Rsp::spawn(tr, &[]);
        assert_eq!(c.send(&format!("Z0,{svc:x},4")), "OK");
        util::rsp::continue_to_window(&mut c, x).0
    };
    let mut cmds = to_svc(svc, m);
    cmds.extend([format!("thread select {}", child + 1), "thread step-inst".into(), "thread list".into()]);
    let (code, out, err, sends) = packet_logged_session(tr, &cmds);
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end — no re-step loop: {t}");
    assert_eq!(code, Some(0), "{t}");
    // The step is sent once and never re-sent, and lldb's one resume after it is a continue.
    assert!(!sends.is_empty(), "lldb's packet log is empty: {t}");
    let steps: Vec<usize> = (0..sends.len()).filter(|&i| is_step(&sends[i])).collect();
    assert_eq!(steps.len(), 1, "one step, never re-sent: {sends:?}: {t}");
    let resumes = sends[steps[0] + 1..].iter().filter(|p| is_resume(p)).count();
    assert_eq!(resumes, 1, "lldb resumed once after the ignored stop: {sends:?}: {t}");
    // lldb's stop is the end of the recording, on the thread that exits the process. Measured:
    // `* thread #1: tid = 0x0001, 0x00000001804b5580, stop reason = exited (code 0)`.
    let sel = thread_rows(&out).into_iter().find(|r| r.0).unwrap_or_else(|| panic!("a selected thread: {t}"));
    assert_eq!((sel.1, sel.3), (u64::from(exit_thread) + 1, format!("exited (code {exit_code})").as_str()), "{t}");
}

#[test]
fn lldb_stops_at_a_breakpoint_past_a_step_across_the_threads_own_exit() {
    // M44 B3's effect in lldb (Ruling T8-b). lldb ignores B3's own stop and resumes, as the row
    // above pins. That resume is now a real continue from the exit's boundary, with lldb's
    // breakpoints armed. Before M44, the step's run until the stepped thread was current again
    // armed nothing and consumed the rest of the recording. A breakpoint that main reaches after
    // the child's exit was skipped, and lldb stopped at the end.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_stops_at_a_breakpoint_past_a_step_across…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (tr, x, child) = util::rsp::threadrust_child_exit();
    let ev = retrace_trace::Reader::open(tr).unwrap();
    let main = match ev[x + 1] {
        retrace_trace::Event::Syscall { thread, .. } => thread,
        _ => panic!("landmark {} is not a syscall", x + 1),
    };
    assert_ne!(main, child, "window {} runs after the child's exit, on another thread", x + 1);
    // The svc that ends window x + 1. Main runs it after the child has exited, and no earlier
    // instruction of that window is a svc, so it is the breakpoint's first hit after the exit.
    let b = util::rsp::trap_pc(tr, x + 1);
    let svc = util::rsp::trap_pc(tr, x);
    let m = {
        let mut c = util::rsp::Rsp::spawn(tr, &[]);
        assert_eq!(c.send(&format!("Z0,{svc:x},4")), "OK");
        util::rsp::continue_to_window(&mut c, x).0
    };
    let mut cmds = to_svc(svc, m);
    cmds.extend([format!("breakpoint set -a {b:#x}"), format!("thread select {}", child + 1),
                 "thread step-inst".into(), "thread list".into(), "process plugin packet monitor where".into()]);
    let (code, out, err) = session(tr, &cmds);
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end: {t}");
    assert_eq!(code, Some(0), "{t}");
    let sel = thread_rows(&out).into_iter().find(|r| r.0).unwrap_or_else(|| panic!("a selected thread: {t}"));
    assert_eq!(sel, (true, u64::from(main) + 1, b, "breakpoint 2.1"), "main, at the breakpoint past the exit: {t}");
    let w = wheres(&out);
    assert_eq!(w.len(), 1, "{t}");
    assert!(w[0].starts_with(&format!("{}, ", x + 1)), "in window {}, not at the end of the recording: {t}", x + 1);
}

#[test]
fn lldb_reverse_steps_back_onto_another_threads_trap() {
    // Spec §3e (Ruling T5-b): a reverse step can cross a landmark backward onto another thread's
    // trap, and the reply names the thread current there. lldb has no step plan for a `bc`, so it
    // displays that stop instead of re-stepping. After the blocked step, window L begins on the
    // stepped thread, and window L - 1 ended at the other thread's svc.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_reverse_steps_back…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (tr, n, t) = util::rsp::threadrust_block();
    let svc = util::rsp::trap_pc(tr, n);
    // The oracle, over the wire before lldb runs: the same blocked step, and the landmark L it ends at.
    let (m, l) = {
        let mut c = util::rsp::Rsp::spawn(tr, &[]);
        assert_eq!(c.send(&format!("Z0,{svc:x},4")), "OK");
        let (m, _) = util::rsp::continue_to_window(&mut c, n);
        assert_eq!(c.send(&format!("z0,{svc:x},4")), "OK");
        let s = c.send(&format!("vCont;s:{:x}", t + 1));
        assert!(s.contains("reason:trace;"), "{s}");
        let w = c.where_();
        (m, w["at (".len()..].split(',').next().unwrap().parse::<usize>().unwrap())
    };
    let ev = retrace_trace::Reader::open(tr).unwrap();
    let back = match &ev[l - 1] {
        retrace_trace::Event::Syscall { thread, .. } => *thread,
        _ => panic!("landmark {} is not a syscall", l - 1),
    };
    assert_ne!(back, t, "window {} ends on another thread, so the step back crosses threads", l - 1);
    let (tid, pc) = (u64::from(back) + 1, util::rsp::trap_pc(tr, l - 1));
    let len = retrace_core::seek(tr, l - 1, 0).unwrap().window_len_here().unwrap();
    let mut cmds = to_svc(svc, m);
    cmds.extend(["thread step-inst".into(), "rsi".into(), "thread list".into(),
                 "process plugin packet monitor where".into()]);
    let (code, out, err) = session(tr, &cmds);
    let tt = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "the batch ran to its end: {tt}");
    assert_eq!(code, Some(0), "{tt}");
    // By tid, never lldb's index: lldb renumbers a thread it saw exit (Task 5's probe listed tid 2
    // as `#3` here).
    let row = thread_rows(&out).into_iter().find(|r| r.1 == tid)
        .unwrap_or_else(|| panic!("tid {tid} is listed with a stop reason: {tt}"));
    assert_eq!(row, (true, tid, pc, "trace"), "{tt}");
    let w = wheres(&out);
    assert_eq!(w.len(), 1, "{tt}");
    assert!(w[0].starts_with(&format!("{}, {len}) ", l - 1)), "at window L - 1's trap: {tt}");
}

#[test]
fn lldb_steps_over_a_call_with_next() {
    // M44 B4, corrected by Task 9b: `next` at a call stops at the return address, `bl` + 4, exactly
    // like native lldb. t0 M5(iv)'s original "stops at the bl's TARGET" was measured under the
    // `__PAGEZERO` bug (Task 9b): lldb could not unwind out of the dyld stub the call lands in, so
    // it never inserted the transient Z0 the step-over needs and just reported the bare step's
    // landing. With `__PAGEZERO` no longer in lldb's loader (`rsp::image_json`), it unwinds
    // normally and behaves like the `ni` row below. See
    // `docs/superpowers/specs/2026-09-27-retrace-m44-owed-measurements.md`'s M5(iv) correction.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_steps_over_a_call_with_next: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let tr = crashy_trace();
    let bl = crashy_first_bl(&tr);
    let cmds = vec![format!("breakpoint set -a {bl:#x}"), "process continue".into(), "next".into(), "register read pc".into()];
    let (code, out, err) = session(&tr, &cmds);
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "{t}");
    assert_eq!(code, Some(0), "{t}");
    assert_eq!(values(&out, "pc = ").last().copied(), Some(bl + 4), "{t}");
}

#[test]
fn lldb_steps_over_a_call_with_ni() {
    // M44 B4 (M43 F-3): lldb's step-over inserts one transient Z0 at the return address (t0 L5) and
    // continues there. Task 9 measured this broken over retrace's gdbserver for a call into a dyld
    // stub; Task 9b root-caused and fixed it (`rsp::image_json` no longer lists `__PAGEZERO`, so
    // lldb's loader stops treating [0, 4 GiB) — where a retrace guest's stack lives — as invalid
    // memory, and lldb's unwinder can read the saved return address off the stack again).
    if !lldb_runs() {
        util::announce("SKIPPED lldb_steps_over_a_call_with_ni: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let tr = crashy_trace();
    let bl = crashy_first_bl(&tr);
    let cmds = vec![format!("breakpoint set -a {bl:#x}"), "process continue".into(), "thread step-inst-over".into(), "register read pc".into()];
    let (code, out, err) = session(&tr, &cmds);
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "{t}");
    assert_eq!(code, Some(0), "{t}");
    assert_eq!(values(&out, "pc = ").last().copied(), Some(bl + 4), "{t}");
}

#[test]
fn lldb_steps_out_of_a_call_with_step_out_and_finish() {
    // M44 B4: one `thread step-inst` into the `bl`'s stub, then out again: lldb unwinds to the
    // caller and stops at the return address, the `bl`'s pc + 4. Task 9 measured both `thread
    // step-out` and `finish` failing here (`Could not create return address breakpoint`); Task 9b's
    // `__PAGEZERO` fix (see `lldb_steps_over_a_call_with_ni`'s comment) is what makes both pass.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_steps_out_of_a_call…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let tr = crashy_trace();
    let bl = crashy_first_bl(&tr);
    for out_cmd in ["thread step-out", "finish"] {
        let cmds = vec![format!("breakpoint set -a {bl:#x}"), "process continue".into(),
                        "thread step-inst".into(), out_cmd.into(), "register read pc".into()];
        let (code, out, err) = session(&tr, &cmds);
        let t = format!("{out_cmd}: exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
        assert!(out.lines().any(|l| l.trim() == "END"), "{t}");
        assert_eq!(code, Some(0), "{t}");
        assert_eq!(values(&out, "pc = ").last().copied(), Some(bl + 4), "{t}");
    }
}

#[test]
fn lldb_backtraces_an_arm64e_guest_through_signed_return_addresses() {
    // M44 B5 (M43 F-3): only frame #0 was ever measured (crashy, arm64). Here every saved LR is
    // PAC-signed; an unwinder that does not strip stops at frame #0 or #1.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_backtraces_an_arm64e_guest…: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (rec, tr) = util::record(retrace_guest::BTCHAIN);
    assert_eq!(rec.code, 139, "record btchain: {}", rec.stderr);
    let cmds = vec!["process continue".into(), "bt".into()];
    let (code, out, err) = session_with(&tr, &["--exe", retrace_guest::BTCHAIN], &cmds);
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "{t}");
    assert_eq!(code, Some(0), "{t}");
    // `bt`'s own lines only: lldb also prints a `frame #0` line at the connect and at every stop.
    let bt = out.split_once("(lldb) bt\n").map_or("", |(_, r)| r);
    let frames: Vec<&str> = bt.lines().take_while(|l| !l.starts_with("(lldb)")).filter(|l| l.contains("frame #")).collect();
    assert!(frames.len() >= 3, "bt shows f3, f2 and f1 at least: {t}");
    for (i, f) in ["f3", "f2", "f1"].iter().enumerate() {
        assert!(frames[i].contains(&format!("`{f}")), "frame #{i} is {f} — a signed LR stripped: {t}");
    }
}

// ---- M54 task 6: exec epochs under lldb -----------------------------------------------------------

/// `execself_dyn copy <target>`, recorded: the trace, and the copy of `exec_target_dyn` it execs, at a
/// path whose file name (`exec_tgt`) lldb names its module by.
fn exec_trace() -> (PathBuf, PathBuf) {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!("retrace-lldbexec-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    let target = dir.join("exec_tgt");
    std::fs::copy(retrace_guest::EXEC_TARGET_DYN, &target).unwrap();
    let trace = dir.join("t.bin");
    let r = util::run_bounded(util::bin(), &["record", "-o", trace.to_str().unwrap(), retrace_guest::EXECSELF_DYN,
                                             "copy", target.to_str().unwrap()], &[], 300);
    assert_eq!(r.code, Some(0), "record the exec: {}", r.stderr);
    (trace, target)
}

#[test]
fn lldb_follows_an_exec_forward() {
    if !lldb_runs() {
        util::announce("SKIPPED lldb_follows_an_exec_forward: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (trace, target) = exec_trace();
    // `break main` is set AFTER the exec stop, so it must resolve in the new image (t0 M6 left that open).
    let cmds: Vec<String> = ["process continue", "image list", "breakpoint set -n main", "process continue", "bt", "register read pc"]
        .iter().map(|s| s.to_string()).collect();
    let (code, out, err) = session(&trace, &cmds);
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "{t}");
    assert_eq!(code, Some(0), "{t}");
    assert!(out.contains("stop reason = exec"), "lldb accepts the exec stop: {t}");
    let tail = &out[out.find("stop reason = exec").unwrap()..];
    assert!(tail.contains("exec_tgt"), "the new image is in lldb's module list: {t}");
    assert!(tail.contains("stop reason = breakpoint"), "the breakpoint set after the exec is hit: {t}");
    assert!(tail.contains("exec_tgt`main"), "`bt` names the new image's main: {t}");
    let _ = std::fs::remove_dir_all(target.parent().unwrap());
}

#[test]
fn lldb_stops_at_an_exec_in_reverse_and_does_not_cross_it() {
    // Ruling T6-e, measured (`.superpowers/sdd/2026-10-29-retrace-m54-exec/t6/lldb-reverse.txt`): lldb
    // re-reads its module list at a `reason:exec` stop and at no other, so it cannot follow a reverse
    // run into the old epoch (it kept the NEW image's modules at the start-of-recording stop). The
    // reverse stop AT the exec is reported, and a further reverse resume is refused by value with the
    // position unchanged. lldb's direction is sticky, so the forward continue is `-F`.
    if !lldb_runs() {
        util::announce("SKIPPED lldb_stops_at_an_exec_in_reverse_and_does_not_cross_it: `/usr/bin/lldb --version` did not run. This gate did NOT run.");
        return;
    }
    let (trace, target) = exec_trace();
    let cmds: Vec<String> = ["process continue", "process continue", "process continue -R", "process plugin packet monitor where",
                             "process continue -R", "process plugin packet monitor where", "rsi",
                             "process plugin packet monitor where", "process continue -F"]
        .iter().map(|s| s.to_string()).collect();
    let (code, out, err) = session(&trace, &cmds);
    let t = format!("exit {code:?}\n--- stdout\n{out}\n--- stderr\n{err}");
    assert!(out.lines().any(|l| l.trim() == "END"), "{t}");
    assert_eq!(code, Some(0), "{t}");
    assert_eq!(out.matches("stop reason = exec").count(), 2, "forward to the exec, and backward from the end to it: {t}");
    assert_eq!(out.matches("stop reason = reverse execution across an exec is not supported").count(), 2,
               "`process continue -R` and `rsi` from the exec stop are both refused by value: {t}");
    // Final review part 2, M5: the position is read as `(n, k)` through the server's `where`. The registers cannot
    // carry this claim: the exec stop and the start of the recording are both dyld's entry, so their pcs are equal.
    let n = retrace_trace::Reader::open(&trace).unwrap().into_iter().position(|e| matches!(e, retrace_trace::Event::Exec { .. }))
        .expect("an Exec landmark") + 1;
    let w = wheres(&out);
    assert_eq!(w.len(), 3, "{t}");
    assert!(w.iter().all(|l| l.starts_with(&format!("{n}, 0) phase=Bp"))),
            "the refusals leave the position at the exec stop ({n}, 0), not the start of the recording (1, 0): {t}");
    assert!(out.rfind("exited (code 0)") > out.rfind("not supported"), "and a forward continue still runs on to the end: {t}");
    let _ = std::fs::remove_dir_all(target.parent().unwrap());
}
