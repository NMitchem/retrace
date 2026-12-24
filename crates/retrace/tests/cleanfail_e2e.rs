//! M50 (spec §3f): every wall a newcomer can reach ends in one clean line, and every input retrace
//! cannot use is refused in one. Each test runs the CLI and asserts the documented exit code,
//! exactly one `retrace:` line naming the thing, the output the guest printed before a wall, and no
//! `panicked at` on either stream. Guest walls also replay, and the replay must end at the same
//! place with the incomplete-recording line (C2).
//!
//! An exit code is never the only evidence (CLAUDE.md): `record` passes the guest's own code
//! through, so every assertion pins the line too. Fixtures: `cf_walls` (one mode per wall),
//! `cf_rs_chroot`, and `tests/fixtures/cf_script.sh`.
mod util;
use retrace_trace::Event;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The docs every wall line links to (spec §3b). Spelled out, not taken from retrace_arch, so a
/// wrong constant cannot agree with itself.
const WALLS: &str = "https://github.com/NMitchem/retrace/blob/main/docs/walls.md";
/// Each run's bound. A run the bound kills fails its test rather than stalling the gate.
const BOUND: u64 = 300;

/// A scratch path unique to this process and call.
fn scratch(name: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!("retrace-cf-{}-{}-{name}", std::process::id(),
                                      NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// The signed CLI, bounded.
fn cli(args: &[&str]) -> util::Bounded { util::run_bounded(util::bin(), args, &[], BOUND) }

/// The lines retrace itself printed as its verdict. Every test asserts how many there are.
fn retrace_lines(stderr: &str) -> Vec<&str> { stderr.lines().filter(|l| l.starts_with("retrace:")).collect() }

/// No panic reached the user, on either stream, in any spelling Rust prints.
fn assert_no_panic(r: &util::Bounded, what: &str) {
    let out = String::from_utf8_lossy(&r.stdout);
    assert!(!r.stderr.contains("panicked at") && !out.contains("panicked at"),
        "{what}: a panic reached the user. stderr:\n{}", r.stderr);
}

/// Bad input (spec §3b, R2): exactly one `retrace:` line, containing each of `says`, and exit 2.
fn assert_bad_input(r: &util::Bounded, what: &str, says: &[&str]) {
    assert_no_panic(r, what);
    let lines = retrace_lines(&r.stderr);
    assert_eq!(lines.len(), 1, "{what}: exactly one retrace: line. stderr:\n{}", r.stderr);
    for s in says { assert!(lines[0].contains(s), "{what}: the line must say {s:?}: {}", lines[0]); }
    assert!(!lines[0].contains("internal error"), "{what}: bad input is not a bug: {}", lines[0]);
    assert_eq!(r.code, Some(2), "{what}: bad input exits 2. stderr:\n{}", r.stderr);
}

/// A script handed to record is refused by name; before M50 it failed `parse_macho`'s assert.
#[test]
fn a_shell_script_is_refused_as_not_a_mach_o() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/cf_script.sh");
    let t = scratch("script.bin");
    let r = cli(&["record", "-o", t.to_str().unwrap(), script]);
    assert_bad_input(&r, "script", &[script, "is a script, not a Mach-O executable"]);
    assert!(!t.exists(), "nothing is recorded for bad input");
}

/// An empty file panicked slicing its magic before M50.
#[test]
fn an_empty_file_is_refused_as_not_a_mach_o() {
    let empty = scratch("empty");
    std::fs::write(&empty, b"").unwrap();
    let t = scratch("empty.bin");
    let r = cli(&["record", "-o", t.to_str().unwrap(), empty.to_str().unwrap()]);
    assert_bad_input(&r, "empty", &["is empty or too short to be a Mach-O executable"]);
    let _ = std::fs::remove_file(&empty);
}

/// A thin x86_64 binary passed the magic check before M50 and was loaded as if it were arm64.
#[test]
fn a_thin_x86_64_binary_is_refused_by_name() {
    let exe = scratch("x86_64");
    let built = std::process::Command::new("clang")
        .args(["-arch", "x86_64", "-o", exe.to_str().unwrap(), retrace_guest::CF_WALLS_SRC]).output();
    if !built.as_ref().is_ok_and(|o| o.status.success()) {
        util::announce("SKIPPED a_thin_x86_64_binary_is_refused_by_name: `clang -arch x86_64` did not \
            build cf_walls.c (no x86_64 SDK support), so this row did NOT run and is not evidence of anything.");
        return;
    }
    let t = scratch("x86_64.bin");
    let r = cli(&["record", "-o", t.to_str().unwrap(), exe.to_str().unwrap(), "chroot"]);
    assert_bad_input(&r, "x86_64", &["is an x86_64 program, and retrace runs arm64 programs only"]);
    let _ = std::fs::remove_file(&exe);
}

/// A missing operand is a usage error with exit 2 on every subcommand (R2). Before M50 `record-dyn`
/// alone indexed past its arguments and panicked with exit 101.
#[test]
fn missing_arguments_are_a_usage_error_not_a_panic() {
    let cases: [&[&str]; 5] = [&["record"], &["record", "-o"], &["record", "-o", "t.bin"],
        &["replay"], &["frobnicate"]];
    for args in cases {
        assert_bad_input(&cli(args), &format!("{args:?}"), &["usage: retrace"]);
    }
    // `retrace` alone prints the whole help (final review minor 3), which is no `retrace:` line, and exits 2.
    let bare = cli(&[]);
    assert_eq!(bare.code, Some(2), "{}", bare.stderr);
    assert!(bare.stderr.starts_with("usage: retrace <command>"), "{}", bare.stderr);
    assert!(!bare.stderr.contains("internal error"), "{}", bare.stderr);
}

/// M56 section 3b: `record-dyn` is gone, refused by name as bad input.
#[test]
fn record_dyn_is_refused_by_name() {
    let r = cli(&["record-dyn", retrace_guest::HELLO_DYN, "-o", "x.bin"]);
    assert_bad_input(&r, "record-dyn", &["record-dyn is now record: retrace record [-o <trace>] <program> [<args>...]"]);
}

/// Without the hypervisor entitlement `hv_vm_create` is denied. That is one line naming the
/// entitlement and the command that grants it, not a panic in `Vm::create().expect`.
#[test]
fn a_retrace_without_the_hypervisor_entitlement_says_how_to_sign_it() {
    // Signed ad hoc WITHOUT the entitlement: arm64 runs only signed code, so unsigned is no option,
    // and util::bin()'s copy carries the entitlement.
    let copy = scratch("retrace-unentitled");
    std::fs::copy(env!("CARGO_BIN_EXE_retrace"), &copy).unwrap();
    let signed = std::process::Command::new("codesign").args(["-s", "-", "-f", copy.to_str().unwrap()])
        .output().unwrap();
    assert!(signed.status.success(), "codesign: {}", String::from_utf8_lossy(&signed.stderr));
    let t = scratch("unentitled.bin");
    let r = util::run_bounded(copy.to_str().unwrap(),
        &["record", "-o", t.to_str().unwrap(), retrace_guest::CF_WALLS, "chroot"], &[], BOUND);
    assert_bad_input(&r, "unentitled", &["cannot create a VM", "com.apple.security.hypervisor", "codesign"]);
    assert!(!t.exists(), "the check comes before the trace is created");
    let _ = std::fs::remove_file(&copy);
}

/// The bug banner (spec §3b): a panic that is not a wall prints three lines, naming the bug, the
/// issues page and the panic's own message and location, then exits 70, never 101 (R3). The trigger
/// is `RETRACE_DEBUG_PANIC`, a seam that exists only in debug builds (§3f), so no program reaches it.
#[test]
fn a_retrace_bug_prints_the_banner_and_exits_70() {
    let t = scratch("bug.bin");
    let r = util::run_bounded(util::bin(),
        &["record", "-o", t.to_str().unwrap(), retrace_guest::CF_WALLS, "chroot"],
        &[("RETRACE_DEBUG_PANIC", "1")], BOUND);
    assert_no_panic(&r, "banner");
    let lines: Vec<&str> = r.stderr.lines().collect();
    let at = lines.iter()
        .position(|l| *l == "retrace: internal error - this is a bug in retrace, not in your program.")
        .unwrap_or_else(|| panic!("no banner. stderr:\n{}", r.stderr));
    assert_eq!(lines.get(at + 1).copied(),
        Some("  please report it at https://github.com/NMitchem/retrace/issues and include the next line:"));
    let msg = lines.get(at + 2).copied().unwrap_or("");
    assert!(msg.starts_with("  RETRACE_DEBUG_PANIC is set: a deliberate internal error")
            && msg.contains(" (at crates/retrace/src/main.rs:"), "the panic's message and location: {msg}");
    assert_eq!(retrace_lines(&r.stderr).len(), 1, "the banner's first line is the only retrace: line");
    assert_eq!(r.code, Some(70), "a retrace bug exits 70 (R3). stderr:\n{}", r.stderr);
}

/// A guest path that does not exist panicked in `fs::read(..).expect` before M50.
#[test]
fn an_unreadable_guest_path_is_one_clean_line() {
    let t = scratch("missing.bin");
    let r = cli(&["record", "-o", t.to_str().unwrap(), "/no/such/program"]);
    assert_bad_input(&r, "missing guest", &["cannot read /no/such/program"]);
}

/// A guest wall (spec §3f). The recording prints the guest's output, then exactly one wall line that
/// starts `retrace: unsupported: <what>` and links `#<anchor>`, as the last line, and exits 4. Its
/// replay prints the same output, ends with the incomplete-recording line (C2), and exits 4.
/// Returns the wall line for a test's own further checks.
fn assert_guest_wall(guest: &str, args: &[&str], stdout: &str, what: &str, anchor: &str) -> String {
    assert_guest_wall_both(guest, args, stdout, what, anchor).0
}

/// `assert_guest_wall`, returning the replay's incomplete line as well, for a row that pins its text.
fn assert_guest_wall_both(guest: &str, args: &[&str], stdout: &str, what: &str, anchor: &str) -> (String, String) {
    let t = scratch("wall.bin");
    let tp = t.to_str().unwrap();
    let mut argv = vec!["record", "-o", tp, guest];
    if !args.is_empty() { argv.extend_from_slice(args); }
    let rec = cli(&argv);
    assert_no_panic(&rec, what);
    assert_eq!(String::from_utf8_lossy(&rec.stdout), stdout, "{what}: the output before the wall is printed first");
    let lines = retrace_lines(&rec.stderr);
    assert_eq!(lines.len(), 1, "{what}: exactly one retrace: line. stderr:\n{}", rec.stderr);
    let line = lines[0].to_owned();
    assert!(line.starts_with(&format!("retrace: unsupported: {what}")), "{line}");
    assert!(line.ends_with(&format!(" - see {WALLS}#{anchor}")), "{line}");
    assert!(line.is_ascii(), "R1: the line is ASCII: {line}");
    assert_eq!(rec.stderr.lines().last(), Some(line.as_str()), "{what}: the wall line is the last line");
    assert_eq!(rec.code, Some(4), "{what}: a wall exits 4. stderr:\n{}", rec.stderr);
    let rp = cli(&["replay", tp]);
    assert_no_panic(&rp, what);
    assert_eq!(rp.stdout, rec.stdout, "{what}: replay prints what the recording printed");
    let rlines = retrace_lines(&rp.stderr);
    assert_eq!(rlines.len(), 1, "{what}: replay's one retrace: line. stderr:\n{}", rp.stderr);
    assert!(rlines[0].starts_with("retrace: incomplete recording: it ends at ")
            && rlines[0].ends_with(&format!(" - see {WALLS}#incomplete-recordings")), "{}", rlines[0]);
    assert!(!rp.stderr.contains("DIVERGENCE"), "{what}: the end of a walled recording is not a divergence");
    assert_eq!(rp.code, Some(4), "{what}: replay of a walled recording exits 4. stderr:\n{}", rp.stderr);
    let _ = std::fs::remove_file(&t);
    (line, rlines[0].to_owned())
}

/// A recording cut before its terminal event, as a killed recorder leaves it.
fn cut_before_end(full: &Path, cut: &Path) {
    let (events, torn) = retrace_trace::Reader::open_checked(full).unwrap();
    assert!(!torn, "the full recording is whole");
    let end = events.iter().position(|e| matches!(e, Event::Exit { .. })).expect("the recording exits");
    let mut w = retrace_trace::Writer::create(cut).unwrap();
    for e in &events[..end] { w.append(e).unwrap(); }
}

/// `hello_dyn` recorded whole, then cut before its exit: a recording whose recorder was killed.
fn killed_recording() -> PathBuf {
    let full = scratch("hello.bin");
    let rec = cli(&["record", "-o", full.to_str().unwrap(), retrace_guest::HELLO_DYN]);
    assert_eq!((rec.code, rec.stdout.as_slice()), (Some(0), &b"hi\n"[..]), "{}", rec.stderr);
    let cut = scratch("hello-cut.bin");
    cut_before_end(&full, &cut);
    let _ = std::fs::remove_file(&full);
    cut
}

/// Review Focus 5: a newcomer's typo in `-o` was a recorder error before M50; it is bad input.
#[test]
fn an_unwritable_trace_path_is_one_clean_line() {
    let r = cli(&["record", "-o", "/no/such/dir/t.bin", retrace_guest::CF_WALLS, "chroot"]);
    assert_bad_input(&r, "unwritable", &["cannot write the trace /no/such/dir/t.bin"]);
}

/// Review Focus 4: no terminal event and no wall. Replay says the recording is incomplete, with the
/// output it has, and exits 4; before M50 it was `DIVERGENCE … got None` and exit 3.
#[test]
fn replaying_a_recording_whose_recorder_was_killed_reports_it_incomplete() {
    let cut = killed_recording();
    let rp = cli(&["replay", cut.to_str().unwrap()]);
    assert_no_panic(&rp, "killed");
    assert_eq!(rp.stdout, b"hi\n", "replay prints what the program printed before the cut");
    let lines = retrace_lines(&rp.stderr);
    assert_eq!(lines.len(), 1, "{}", rp.stderr);
    assert!(lines[0].starts_with("retrace: incomplete recording: it ends at landmark ")
            && lines[0].ends_with(&format!(" - see {WALLS}#incomplete-recordings")), "{}", lines[0]);
    assert!(!rp.stderr.contains("DIVERGENCE"), "{}", rp.stderr);
    assert_eq!(rp.code, Some(4), "{}", rp.stderr);
    let _ = std::fs::remove_file(&cut);
}

/// The stop `gdbserver` answers at the end of a recording without an ending (M66, D9): `T05` on the thread that made the last record
/// (these recordings are one thread, so thread 1) with the live session's thread list and registers, and the description, whose hex
/// text is the line `debug` prints.
fn assert_dead_stop(stop: &str, how: &str) {
    assert!(stop.starts_with("T05thread:1;threads:1;thread-pcs:"), "{stop}");
    assert!(stop.contains(";reason:exception;description:"), "{stop}");
    assert_eq!(util::rsp::description(stop).as_deref(), Some(format!("the recording ends here: {how}").as_str()), "{stop}");
}

/// `debug <trace> --json`'s first line, parsed: exit 0 and the summary object.
fn summary_of(trace: &str) -> serde_json::Value {
    let r = util::run_bounded(util::bin(), &["debug", trace, "--json"], &[], 120);
    assert_no_panic(&r, "debug");
    assert_eq!(r.code, Some(0), "debug opens it. stderr:\n{}", r.stderr);
    let first = String::from_utf8_lossy(&r.stdout).lines().next().unwrap_or_default().to_string();
    serde_json::from_str(&first).unwrap_or_else(|e| panic!("{e}: {first}"))
}

/// Review Focus 4, R5, withdrawn by M66 (D9): `debug` and `gdbserver` open an incomplete recording whose records are
/// intact. One cut before its exit (what a killed recorder leaves) has no wall and no parent that killed it: its
/// summary says it stops without an ending, a command past its last record stops there and says so, and the gdbserver
/// answers the one `dead_stop` there, with the session alive.
#[test]
fn debug_and_gdbserver_open_a_recording_cut_before_its_end() {
    let cut = killed_recording();
    let c = cut.to_str().unwrap();
    let (events, _) = retrace_trace::Reader::open_checked(&cut).unwrap();
    let how = "it stops without an ending: its process was killed, or its recorder stopped";

    let v = summary_of(c);
    assert_eq!(v["ended"]["kind"], "stopped", "{v}");
    assert_eq!(v["ended"]["landmark"], events.len(), "its landmark count is the records it has: {v}");
    assert!(v.get("ending").is_none(), "{v}");

    for script in ["continue", "continue; continue", "goto 99999 0"] {
        let r = util::run_bounded(util::bin(), &["debug", c, "--script", script], &[], 120);
        assert_no_panic(&r, script);
        assert_eq!(r.code, Some(0), "{script}: stderr:\n{}", r.stderr);
        let out = String::from_utf8_lossy(&r.stdout).into_owned();
        let want = format!("the recording ends here: {how}");
        assert_eq!(out.lines().filter(|l| *l == want).count(), script.matches("continue").count().max(1), "{script}: {out}");
        assert!(!r.stderr.contains("is an incomplete recording"), "{}", r.stderr);
    }

    let mut g = util::rsp::Rsp::spawn(&cut, &[]);
    let stop = g.send("c");
    assert_dead_stop(&stop, how);
    assert_eq!(g.send("?"), stop, "`?` repeats the last stop");
    assert!(g.where_().starts_with(&format!("at ({}, ", events.len())), "parked at the last record: {}", g.where_());
    // The session is alive: a reverse step goes back from the last record, and the end is reported again going forward.
    assert!(g.send("bs").starts_with("T05"), "a reverse step from the end works");
    assert_dead_stop(&g.send("c"), how);
    let (_, code) = g.kill();
    assert_eq!(code, 0);
    let _ = std::fs::remove_file(&cut);
}

/// M66 (D9): a recording whose end is a wall replay meets itself (`pause` with nothing to wake it: the deadlock wall,
/// raised in code record and replay share) says `wall`, with the wall's text, in `debug`'s summary, at the end of
/// `continue` and in the gdbserver's stop; the recording still replays to the incomplete line, exit 4.
#[test]
fn debug_and_gdbserver_open_a_walled_recording_and_say_the_wall() {
    let t = scratch("pause.bin");
    let tp = t.to_str().unwrap();
    let rec = cli(&["record", "-o", tp, retrace_guest::CF_WALLS, "pause"]);
    assert_eq!(rec.code, Some(4), "{}", rec.stderr);
    let wall = retrace_lines(&rec.stderr)[0].to_string();
    let what = wall.strip_prefix("retrace: unsupported: ").and_then(|w| w.split_once(" - see ")).map(|(w, _)| w.to_string())
        .unwrap_or_else(|| panic!("{wall}"));
    assert!(what.starts_with("DEADLOCK - every thread is blocked"), "{what}");

    let v = summary_of(tp);
    assert_eq!(v["ended"]["kind"], "wall", "{v}");
    assert_eq!(v["ended"]["line"], what.as_str(), "the wall's text, as the incomplete line has it: {v}");
    assert!(v["ended"].get("parent").is_none(), "{v}");

    let how = format!("stopped at a wall: {what}");
    let r = util::run_bounded(util::bin(), &["debug", tp, "--script", "continue"], &[], 120);
    assert_no_panic(&r, "continue");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    assert!(String::from_utf8_lossy(&r.stdout).lines().any(|l| l == format!("the recording ends here: {how}")), "{}", String::from_utf8_lossy(&r.stdout));

    let mut g = util::rsp::Rsp::spawn(&t, &[]);
    assert_dead_stop(&g.send("c"), &how);
    let (_, code) = g.kill();
    assert_eq!(code, 0);

    let rp = cli(&["replay", tp]);
    assert_eq!(rp.code, Some(4), "{}", rp.stderr);
    assert!(rp.stderr.lines().any(|l| l.starts_with(&format!("retrace: incomplete recording: it ends at {}", &what[..20]))), "{}", rp.stderr);
    let _ = std::fs::remove_file(&t);
}

/// Task 8's review, I1: a process its parent killed while it sat in a call nothing would wake ends, in replay, at a wall
/// (the `pause` deadlock wall, raised in code record and replay share). What ended it was the kill, and `debug`'s summary
/// and `continue`, the gdbserver's stop and `replay`'s line must all say so, with the same parent and landmark. The wall
/// recording is placed beside a parent recording whose own landmarks hold a SIGSTOP and a SIGCONT of the child's pid
/// (neither is a kill) and then its SIGKILL.
#[test]
fn a_walled_recording_its_parent_killed_says_killed_in_debug_gdbserver_and_replay() {
    use retrace_trace::{Event, Reader, Writer};
    let dir = scratch("killed-wall");
    std::fs::create_dir_all(&dir).unwrap();
    let whole = dir.join("pause.bin");
    let rec = cli(&["record", "-o", whole.to_str().unwrap(), retrace_guest::CF_WALLS, "pause"]);
    assert_eq!(rec.code, Some(4), "{}", rec.stderr);
    let pid = 4242u64;
    let child = dir.join(format!("p.bin.child-{pid}.retrace"));
    std::fs::rename(&whole, &child).unwrap();
    let (events, _) = Reader::open_checked(&child).unwrap();
    let kill = |sig: u64| {
        let mut args = [0u64; 8];
        (args[0], args[1]) = (pid, sig);
        Event::Syscall { num: 37, args, ret: 0, ret1: 0, err: false, writes: vec![], thread: 0, clock: 0, net: None }
    };
    let mut w = Writer::create_with_host(dir.join("p.bin"), &Reader::host(&child).unwrap().unwrap_or_default()).unwrap();
    for e in [events[0].clone(), kill(17), kill(19), kill(9)] { w.append(&e).unwrap(); }
    drop(w);
    let (c, how_at) = (child.to_str().unwrap(), 3usize);
    let how = format!("killed by the program that started it (p.bin at landmark {how_at})");

    let v = summary_of(c);
    assert_eq!(v["ended"]["kind"], "killed", "{v}");
    assert_eq!((v["ended"]["parent"].as_str(), v["ended"]["at"].as_u64()), (Some("p.bin"), Some(how_at as u64)), "the SIGKILL's landmark: {v}");
    assert_eq!(v["ended"]["landmark"], events.len(), "{v}");
    assert!(v.get("ending").is_none(), "{v}");

    let r = util::run_bounded(util::bin(), &["debug", c, "--script", "continue"], &[], 120);
    assert_no_panic(&r, "continue");
    assert_eq!(r.code, Some(0), "{}", r.stderr);
    let out = String::from_utf8_lossy(&r.stdout).into_owned();
    assert!(out.lines().any(|l| l == format!("the recording ends here: {how}")), "{out}");
    assert!(!out.contains("DEADLOCK"), "the wall is not what ended it: {out}");

    let mut g = util::rsp::Rsp::spawn(&child, &[]);
    assert_dead_stop(&g.send("c"), &how);
    let (_, code) = g.kill();
    assert_eq!(code, 0);

    let rp = cli(&["replay", c]);
    assert_eq!(rp.code, Some(4), "{}", rp.stderr);
    let want = format!("retrace: incomplete recording: it ends at landmark {}, where its process was killed by the program that started it (p.bin at landmark {how_at}) - see ", events.len());
    assert!(rp.stderr.lines().any(|l| l.starts_with(&want)), "{}", rp.stderr);
    let _ = std::fs::remove_dir_all(&dir);
}

/// D4, narrowed by M51 (R6): an Apple implementation-defined instruction (AMX) native runs is still
/// a wall in `exceptions`. The line names the instruction and its pc. The `brk` this row pinned until
/// M51 is now the crash native reports (traps_e2e).
#[test]
fn an_instruction_native_runs_and_retrace_cannot_is_a_wall_in_exceptions() {
    let line = assert_guest_wall(retrace_guest::CF_WALLS, &["amx"], "cf: amx\n",
        "an implementation-defined instruction (such as Apple's AMX) at pc 0x", "exceptions");
    assert!(line.contains("(exception class 0x3f, instruction 0x00201220)"), "{line}");
}

/// `Route::Unsupported`: a Mach message retrace does not answer (`host_get_io_main`, msgh_id 205,
/// dddiagnose's wall) is a wall in `mach-messages`.
#[test]
fn a_mach_message_retrace_does_not_answer_is_a_wall_in_mach_messages() {
    let line = assert_guest_wall(retrace_guest::CF_WALLS, &["iomain"], "cf: iomain\n", "mach_msg2 at pc 0x",
        "mach-messages");
    assert!(line.contains("msgh_id 205"), "{line}");
}

/// Spec §3b's own example shape: an unrowed syscall is one line naming it by the SDK's name and
/// number. Before M50 it was the M33 panic.
#[test]
fn a_program_that_calls_chroot_stops_at_one_clean_line() {
    let (line, replay) = assert_guest_wall_both(retrace_guest::CF_WALLS, &["chroot"], "cf: chroot\n",
        "chroot (syscall 61)", "syscalls");
    assert_eq!(line, format!("retrace: unsupported: chroot (syscall 61) - see {WALLS}#syscalls"));
    // The wall is raised by a record arm, so replay has nothing to meet and names the last landmark
    // (walls.md's Incomplete recordings section quotes this form).
    assert!(replay.contains("it ends at landmark"), "{replay}");
}

/// M63: a child spawn records, so the wall a newcomer meets is the one the box cannot model: a handler for the
/// signal the child's exit would raise (M54 t2's wall for every child spawn, narrowed here).
#[test]
fn a_spawn_while_a_sigchld_handler_is_installed_ends_the_recording_at_one_clean_line() {
    let (line, _) = assert_guest_wall_both(retrace_guest::SPAWN_DYN, &["sigchld"], "parent: spawning\n",
        "posix_spawn of a child process while a SIGCHLD handler is installed (syscall 244)", "process-creation");
    assert_eq!(line, format!("retrace: unsupported: posix_spawn of a child process while a SIGCHLD handler is installed (syscall 244) - see {WALLS}#process-creation"));
}

/// Review Focus 2: the wall on a thread that is not main. The output main printed still comes first,
/// and the line is the same line: it names the call, never the thread.
#[test]
fn a_worker_threads_chroot_stops_the_recording_cleanly() {
    let line = assert_guest_wall(retrace_guest::CF_WALLS, &["threadchroot"], "cf: threadchroot\n",
        "chroot (syscall 61)", "syscalls");
    assert_eq!(line, format!("retrace: unsupported: chroot (syscall 61) - see {WALLS}#syscalls"));
}

/// Review Focus 1: a Rust program, whose runtime installs SIGSEGV and SIGBUS handlers and an
/// alternate stack before main, stops at the same one line.
#[test]
fn a_rust_program_that_calls_chroot_stops_at_one_clean_line() {
    let line = assert_guest_wall(retrace_guest::CF_RS_CHROOT, &[], "cf: rs_chroot\n", "chroot (syscall 61)", "syscalls");
    assert_eq!(line, format!("retrace: unsupported: chroot (syscall 61) - see {WALLS}#syscalls"));
}

/// `pause()` with nothing to signal it is the deadlock wall (M53 C6): D1's line, with a clause naming the
/// thread that waits in `sigsuspend`. Natively this program hangs forever.
#[test]
fn a_program_that_pauses_for_a_signal_stops_at_one_clean_line() {
    let line = assert_guest_wall(retrace_guest::CF_WALLS, &["pause"], "cf: pause\n",
        "DEADLOCK - every thread is blocked and nothing is left to wake one", "threads");
    assert!(line.contains("; thread 0 waits in sigsuspend for a signal nothing can send - see "), "{line}");
}

/// A stream `socketpair` is modelled since M55; a datagram pair is the wall (M55 §3b). The row was
/// `socketpair (syscall 135)` before M55 t1, which made the stream pair a modelled call.
#[test]
fn a_socketpair_stops_at_one_clean_line() {
    assert_guest_wall(retrace_guest::CF_WALLS, &["socketpair"], "cf: socketpair\n",
        "socketpair of SOCK_DGRAM: only a stream pair is modelled", "syscalls");
}

/// M55 t4 (spec §3g): a blocking read on an empty guest pipe that another thread would fill hung the
/// recorder before M55. It is a wall now, in `threads`, naming the call and the descriptor (the guest's
/// number for the read end: 3, native's, since M59 grants malloc's reclaim ring; before it a refused ring
/// left a syslog socket on 3, and the read end was 4). The output before it is printed, and replay ends
/// at the incomplete-recording line.
#[test]
fn a_blocking_read_between_threads_stops_at_one_clean_line() {
    let line = assert_guest_wall(retrace_guest::BLOCKIO_DYN, &["pipe"], "start\n",
        "read on guest pipe fd 3 would wait for another thread to write", "threads");
    assert!(line.contains("blocking I/O between threads is not modelled"), "{line}");
}

/// M53 t4 (C1): `poll` on a regular file is outside the pipe model and refused by value, naming the
/// call and the descriptor (the guest's number for it: 3, native's, since M59; 4 before it, see above).
#[test]
fn a_poll_on_a_file_stops_at_one_clean_line() {
    let line = assert_guest_wall(retrace_guest::CF_WALLS, &["pollfile"], "cf: pollfile\n",
        "poll (syscall 230) on fd 3, not a guest pipe end", "threads");
    assert_eq!(line, format!("retrace: unsupported: poll (syscall 230) on fd 3, not a guest pipe end - see {WALLS}#threads"));
}

/// M53 t4 (Ruling T4-closepolled): another thread closing the descriptor a blocked poller watches is
/// unmeasured, so it is refused by value, as Task 3's close of a waited kqueue is.
#[test]
fn a_close_under_a_blocked_poll_stops_at_one_clean_line() {
    assert_guest_wall(retrace_guest::POLLSEL_DYN, &["pollclose"], "pollsel: pollclose\n",
        "close of descriptor ", "threads");
}

/// D1: every thread blocked with nothing left to wake one. Natively this program hangs forever; under
/// retrace it is a wall in `threads` whose line says so, and says to report it if it does not hang.
#[test]
fn a_deadlock_is_a_wall_that_says_natively_the_program_would_hang() {
    let line = assert_guest_wall(retrace_guest::CF_WALLS, &["deadlock"], "cf: deadlock\n",
        "DEADLOCK - every thread is blocked", "threads");
    assert!(line.contains("Natively this program would hang here; if it does not, this is a bug in retrace"), "{line}");
}

/// Spec §2d corrected M49's note: `clock_sleep_trap` reaches the M33 panic before any forward, so it
/// is a refusal target, not a hang.
#[test]
fn a_clock_sleep_trap_stops_at_one_clean_line() {
    assert_guest_wall(retrace_guest::CF_WALLS, &["clocksleep"], "cf: clocksleep\n",
        "clock_sleep_trap (mach trap -62)", "syscalls");
}

/// The same for `mach_wait_until`.
#[test]
fn a_mach_wait_until_stops_at_one_clean_line() {
    assert_guest_wall(retrace_guest::CF_WALLS, &["waituntil"], "cf: waituntil\n",
        "mach_wait_until (mach trap -90)", "syscalls");
}

/// Spec §2c: block SIGUSR1, raise it, unblock it. Its default action ends the process at the unblock,
/// which retrace does not record yet; dropping the signal would turn a death into a clean exit.
#[test]
fn a_signal_raised_while_blocked_stops_at_one_clean_line_when_it_is_unblocked() {
    assert_guest_wall(retrace_guest::CF_WALLS, &["unblock"], "cf: unblock\n",
        "signal 30 became deliverable at an unmask or a wake and its default action is Terminate", "signals");
}

/// Review Focus 3: `RUST_BACKTRACE=1` is common among Rust developers. A wall reached by a `refuse!`
/// panic still prints exactly one line and no backtrace, on record and on replay: the hook is silent
/// for a wall, and Rust's default hook, which would print `panicked at` and the frames, is replaced.
/// M51: the `unblock` wall (`take_pending_delivery`'s `refuse!`), since signal 0 is answered now.
#[test]
fn a_wall_prints_no_backtrace_even_with_rust_backtrace_set() {
    let t = scratch("bt.bin");
    let tp = t.to_str().unwrap();
    let env = [("RUST_BACKTRACE", "1")];
    let rec = util::run_bounded(util::bin(), &["record", "-o", tp, retrace_guest::CF_WALLS, "unblock"], &env, BOUND);
    let rp = util::run_bounded(util::bin(), &["replay", tp], &env, BOUND);
    for (r, side) in [(&rec, "record"), (&rp, "replay")] {
        assert_no_panic(r, side);
        assert!(!r.stderr.contains("stack backtrace") && !r.stderr.lines().any(|l| l.trim_start().starts_with("0: ")),
            "{side}: no backtrace for a wall. stderr:\n{}", r.stderr);
        assert_eq!(retrace_lines(&r.stderr).len(), 1, "{side}: one retrace: line. stderr:\n{}", r.stderr);
        assert_eq!(r.code, Some(4), "{side}: exit 4. stderr:\n{}", r.stderr);
    }
    assert!(retrace_lines(&rec.stderr)[0].starts_with("retrace: unsupported: "), "{}", rec.stderr);
    let _ = std::fs::remove_file(&t);
}

/// T3-closewait: the close of the kqueue descriptor a thread waits in `kevent` on is refused, because
/// natively the waiter wakes at once with EBADF. The refusal is raised through `note_fd_effects`
/// after record appended the close's landmark, so replay must reach the incomplete line.
#[test]
fn closing_a_kqueue_descriptor_a_thread_waits_on_stops_at_one_clean_line_and_replays_to_its_end() {
    assert_guest_wall(retrace_guest::KQDUP_DYN, &["closewait"], "closewait: closing\n",
        "close of kqueue descriptor ", "threads");
}

/// Records `cf_walls mode`, which waits on a program that says nothing, and ends the recorder with `signal` once it waits. Returns the trace and what the program
/// had printed.
fn stopped_while_it_waits(mode: &str, signal: i32) -> (PathBuf, String) {
    use std::io::{BufRead, Read};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let t = scratch(mode);
    let mut c = Command::new(util::bin());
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
    (t, printed)
}

/// A recorder stopped while its program waits on another program left a recording that stops there. The replay has nobody to wait for and finds nothing to run,
/// which it must not report as the program's deadlock: it is the incomplete line of any cut recording, and `debug` says the recording stops without an ending.
#[test]
fn a_recording_stopped_while_the_program_waits_on_another_is_not_a_deadlock() {
    let rows = [("wait_accept", libc::SIGINT), ("wait_accept", libc::SIGTERM), ("wait_accept", libc::SIGKILL), ("wait_recv", libc::SIGINT),
        ("wait_kevent", libc::SIGINT), ("wait_poll", libc::SIGINT), ("wait_join", libc::SIGINT)];
    let mut wrong = Vec::new();
    for (mode, signal) in rows {
        let (t, printed) = stopped_while_it_waits(mode, signal);
        let tp = t.to_str().unwrap();
        let rp = cli(&["replay", tp]);
        assert_no_panic(&rp, mode);
        assert_eq!(String::from_utf8_lossy(&rp.stdout), printed, "{mode}: replay prints what the program had printed");
        let lines = retrace_lines(&rp.stderr);
        let want = "retrace: incomplete recording: it ends at landmark ";
        if !(rp.code == Some(4) && lines.len() == 1 && lines[0].starts_with(want) && !lines[0].contains("DEADLOCK")) {
            wrong.push(format!("{mode} (signal {signal}): exit {:?}, {lines:?}", rp.code));
        }
        let v = summary_of(tp);
        if v["ended"]["kind"] != "stopped" { wrong.push(format!("{mode} (signal {signal}): summary {}", v["ended"])); }
        // The debugger and the gdbserver go to the end and stay there.
        let how = "it stops without an ending: its process was killed, or its recorder stopped";
        let r = util::run_bounded(util::bin(), &["debug", tp, "--script", "continue; where"], &[], 120);
        assert_no_panic(&r, mode);
        let said = String::from_utf8_lossy(&r.stdout).into_owned();
        if !(r.code == Some(0) && said.lines().any(|l| l == format!("the recording ends here: {how}"))) {
            wrong.push(format!("{mode} (signal {signal}): continue: exit {:?}, {said}{}", r.code, r.stderr));
        }
        // Searches back through the recording reach that end and answer from it, from the end and from the start. A step there ends as `continue` does.
        let at = printed.lines().find_map(|l| l.strip_prefix("at=")).unwrap_or_else(|| panic!("{printed}"));
        let found = format!("last write to {at} (8 bytes): store at");
        let ended = format!("retrace: ended: {how}");
        let searches = [("reverse-continue".to_string(), None), ("continue; reverse-continue".to_string(), Some("no earlier hit")),
            (format!("last-write {at}"), Some(found.as_str())), (format!("continue; last-write {at}"), Some(found.as_str())),
            ("continue; stepi; reverse-stepi; where".to_string(), None), ("explain".to_string(), Some(ended.as_str()))];
        for (script, says) in searches {
            let r = util::run_bounded(util::bin(), &["debug", tp, "--script", &script], &[], 120);
            assert_no_panic(&r, mode);
            let said = String::from_utf8_lossy(&r.stdout).into_owned();
            let failed = [&said, &r.stderr].iter().any(|o| o.contains("DEADLOCK") || o.contains("diverged"));
            if r.code != Some(0) || failed || says.is_some_and(|w| !said.contains(w)) {
                wrong.push(format!("{mode} (signal {signal}): {script}: exit {:?}, {said}{}", r.code, r.stderr));
            }
        }
        // The same through the gdbserver: back from the start, then a step and `continue` to the end and back from there. Not `assert_dead_stop`, which is for
        // one thread: `wait_join` has two.
        let mut g = util::rsp::Rsp::spawn(&t, &[]);
        for packet in ["bc", "s", "c", "bc", "c"] {
            let stop = g.send(packet);
            let said = util::rsp::description(&stop).unwrap_or_default();
            if !stop.starts_with("T05") || said.contains("DEADLOCK") || said.contains("diverged") || (packet == "c" && said != format!("the recording ends here: {how}")) {
                wrong.push(format!("{mode} (signal {signal}): gdbserver {packet}: {said:?}: {stop}"));
            }
        }
        assert_eq!(g.kill().1, 0, "{mode}: the gdbserver's exit");
        let _ = std::fs::remove_file(&t);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The program's own deadlock stays one, though a listener is open: no thread waits on it.
#[test]
fn a_deadlock_beside_an_idle_listener_is_still_a_deadlock() {
    let t = scratch("deadlock-listening");
    let tp = t.to_str().unwrap();
    let rec = cli(&["record", "-o", tp, retrace_guest::CF_WALLS, "deadlock_listening"]);
    assert_eq!(rec.code, Some(4), "{}", rec.stderr);
    assert!(retrace_lines(&rec.stderr)[0].starts_with("retrace: unsupported: DEADLOCK - every thread is blocked"), "{}", rec.stderr);
    let rp = cli(&["replay", tp]);
    assert_eq!(rp.code, Some(4), "{}", rp.stderr);
    assert!(rp.stderr.lines().any(|l| l.starts_with("retrace: incomplete recording: it ends at DEADLOCK - every thread is blocked")), "{}", rp.stderr);
    let _ = std::fs::remove_file(&t);
}
