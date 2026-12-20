//! M67: `explain` goes on in the other program's recording. A client that fails an assert on bytes a server sent used to be told which
//! program sent them and where its recording is; now `explain` opens that recording and follows the value there, to the line of the server
//! that made it, and back into the client's if the server only sent on what the client had sent. The fixture is `crosschase`, a client that
//! starts its server as a program of its own (run under `record --children`, so each is a recording), in each mode a different way for the value
//! to be wrong: `copystr`, `echo` (out to the server and back), `sibling` (through a front server to a back one), `second` (the second
//! reply of one connection), `pieces` (one byte of 4 MiB), `killed` (the server killed before the client asserts). Each mode runs in its
//! `-g` build and in its `-g -O` build, the code a release build runs.
//!
//! One recording and one `explain` serve every row that asks about a mode and build, because a recording and an `explain` of it take most of
//! half a minute. Each row looks for what its mode puts wrong at the marker comment of the fixture's source, and compares the debugger with the
//! recordings' own landmarks (`wires`), never with the debugger's answer to another question.
mod util;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};
use retrace_trace::{AcceptFrom, ConnectVerdict, Event, NetNote};
use util::conns::show;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Build { Debug, Optimised }

impl Build {
    fn program(self) -> &'static str { match self { Build::Debug => retrace_guest::CROSSCHASE, Build::Optimised => retrace_guest::CROSSCHASE_O } }
}

fn lldb_runs() -> bool {
    std::process::Command::new("/usr/bin/lldb").arg("--version").stdin(std::process::Stdio::null()).output().ok()
        .is_some_and(|o| o.status.success() && o.stdout.starts_with(b"lldb-"))
}

fn json_lines(s: &str) -> Vec<serde_json::Value> {
    s.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l}"))).collect()
}

/// `retrace debug <trace> <args>`, bounded. Returns the exit code, stdout and stderr.
fn debug(trace: &Path, args: &[&str]) -> (i32, String, String) {
    let mut a = vec!["debug", trace.to_str().unwrap()];
    a.extend_from_slice(args);
    let r = util::run_bounded(util::bin(), &a, &[], 300);
    (r.code.unwrap_or(-1), String::from_utf8_lossy(&r.stdout).into_owned(), r.stderr)
}

/// The last JSON line and the text lines of `retrace debug <trace> --json --script <script>`.
fn debug_json(trace: &Path, script: &str) -> (serde_json::Value, Vec<String>) {
    let (code, out, err) = debug(trace, &["--json", "--script", script]);
    assert_eq!(code, 0, "{err}\n{out}");
    let last = json_lines(&out).pop().unwrap_or_else(|| panic!("no output: {err}"));
    let text = last["output"].as_array().map(|a| a.iter().map(|l| l.as_str().unwrap().to_string()).collect()).unwrap_or_default();
    (last, text)
}

/// The line number of the fixture's source whose end is the comment `// MARKER`.
fn marker_line(marker: &str) -> u64 {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest/rs/crosschase.rs");
    let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    let tail = format!("// {marker}");
    1 + src.lines().position(|l| l.trim_end().ends_with(&tail)).unwrap_or_else(|| panic!("{tail} not in crosschase.rs")) as u64
}

fn fresh_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("retrace-crosschase-{}-{}-{tag}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    remove_at_exit(&d);
    d
}

/// The recordings are shared by the rows of this file, so no row can delete them: they go when the process ends, passed or failed.
fn remove_at_exit(dir: &Path) {
    static DIRS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    static HOOK: Once = Once::new();
    extern "C" { fn atexit(f: extern "C" fn()) -> i32; }
    extern "C" fn sweep() {
        for d in DIRS.lock().unwrap_or_else(|e| e.into_inner()).iter() { let _ = std::fs::remove_dir_all(d); }
    }
    HOOK.call_once(|| { unsafe { atexit(sweep); } });
    DIRS.lock().unwrap_or_else(|e| e.into_inner()).push(dir.to_path_buf());
}

/// The children's recordings in `dir`, sorted by name.
fn children_of(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains(".child-") && n.ends_with(".retrace"))).collect();
    v.sort();
    v
}

/// `record [--children] -o <dir>/t.bin <program> <mode>`: the client panics, so the exit is 101.
fn record(mode: &str, build: Build, children: bool, tag: &str) -> (PathBuf, PathBuf, Vec<PathBuf>) {
    let dir = fresh_dir(tag);
    let root = dir.join("t.bin");
    let mut args = vec!["record"];
    if children { args.push("--children"); }
    args.extend(["-o", root.to_str().unwrap(), build.program(), mode]);
    let r = util::run_bounded(util::bin(), &args, &[], 300);
    assert_eq!(r.code, Some(101), "record {mode}: {}\n{}", r.stderr, String::from_utf8_lossy(&r.stdout));
    let kids = children_of(&dir);
    (dir, root, kids)
}

/// A recording and the `explain` of it, in JSON (whose `output` is the text).
struct Run { root: PathBuf, kids: Vec<PathBuf>, json: serde_json::Value, text: Vec<String> }

/// The run of `mode` in `build`: recorded and explained on the first ask and kept for the rows after it. `None`, announced, without lldb, which
/// gives the operand's type.
fn explained(mode: &str, build: Build) -> Option<&'static Run> {
    if !lldb_runs() {
        util::announce(&format!("SKIPPED crosschase {mode}: lldb did not run. This gate did NOT run."));
        return None;
    }
    static RUNS: OnceLock<Mutex<BTreeMap<(String, Build), &'static Run>>> = OnceLock::new();
    let mut runs = RUNS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(run) = runs.get(&(mode.to_string(), build)) { return Some(run); }
    let (_dir, root, kids) = record(mode, build, true, mode);
    let (json, text) = debug_json(&root, "explain");
    let run: &'static Run = Box::leak(Box::new(Run { root, kids, json, text }));
    runs.insert((mode.to_string(), build), run);
    Some(run)
}

/// What a recording's own landmarks say about one of its connections to another program: the two addresses the recorder noted and every
/// call that moved bytes on it, each with the offset of its first byte in the direction it went. Landmarks count the recording's events but for
/// the outside wakes, as the debugger's positions do; the position after the call is `(landmark, 0)`.
struct Wire { local: String, peer: String, ops: Vec<Op> }
struct Op { landmark: u64, write: bool, offset: u64, len: u64, buf: u64 }

fn wires(trace: &Path) -> Vec<Wire> {
    const READS: [u64; 3] = [3, 396, 29];
    const WRITES: [u64; 3] = [4, 398, 133];
    let (events, _) = retrace_trace::Reader::open_checked(trace).unwrap_or_else(|e| panic!("{trace:?}: {e}"));
    let mut found: Vec<(u64, Wire)> = Vec::new();
    let mut kept = 0u64;
    for e in &events {
        if matches!(e, Event::OutsideWake(_)) { continue; }
        kept += 1;
        let Event::Syscall { num, args, ret, err: false, net, .. } = e else { continue };
        let wire = |c: &retrace_trace::ConnAddrs| Wire { local: show(&c.local), peer: show(&c.peer), ops: vec![] };
        match net {
            Some(NetNote::Accepted(AcceptFrom::Outside { conn })) => found.push((*ret, wire(conn))),
            Some(NetNote::Connect(ConnectVerdict::Outside { conn })) => found.push((args[0], wire(conn))),
            _ => {}
        }
        let Some((_, w)) = found.iter_mut().rev().find(|(fd, _)| *fd == args[0]) else { continue };
        let is_write = WRITES.contains(num);
        if (READS.contains(num) || is_write) && *ret > 0 {
            let offset = w.ops.iter().filter(|o| o.write == is_write).map(|o| o.len).sum();
            w.ops.push(Op { landmark: kept, write: is_write, offset, len: *ret, buf: args[1] });
        }
    }
    found.into_iter().map(|(_, w)| w).collect()
}

/// The recording of `run` that holds the other end of the connection `(local, peer)`, as the reader holds it, and the landmarks of its send that
/// carried byte `offset`: the write whose bytes cover it, on the connection whose two addresses are the reader's, swapped. That call ended
/// at the second landmark, and the first is the one the connection's call before it ended at.
fn sender_of(run: &Run, local: &str, peer: &str, offset: u64) -> (PathBuf, u64, u64) {
    let all: Vec<&PathBuf> = std::iter::once(&run.root).chain(run.kids.iter()).collect();
    let hits: Vec<(PathBuf, u64, u64)> = all.into_iter().filter_map(|t| {
        let w = wires(t).into_iter().find(|w| w.local == peer && w.peer == local)?;
        let at = w.ops.iter().position(|o| o.write && (o.offset..o.offset + o.len).contains(&offset))?;
        Some((t.clone(), at.checked_sub(1).map_or(0, |i| w.ops[i].landmark), w.ops[at].landmark))
    }).collect();
    assert_eq!(hits.len(), 1, "one recording sent byte {offset} of {peer} -> {local}: {hits:?}");
    hits.into_iter().next().unwrap()
}

fn position(j: &serde_json::Value) -> (u64, u64) {
    (j["position"][0].as_u64().unwrap_or_else(|| panic!("no position: {j}")), j["position"][1].as_u64().unwrap())
}

/// One crossing of a row: the offset of the byte in what the other program sent, and the marker of the line of the send that carried it. A write
/// that waited for the reader to take it goes in pieces, and a piece's position is the wait it went in at, which falls between the call before
/// it and the end of the write (`parked`); any other send's position is the end of the write.
struct Hop { offset: u64, send: &'static str, parked: bool }

/// What `explain` does for `mode` in `build`: it crosses `hops` in order, the last answer is on the line of `end` in the last recording, the
/// text says so in order, and the `ask:` line opens that recording at that answer.
fn check(mode: &str, build: Build, hops: &[Hop], end: &str) {
    let Some(run) = explained(mode, build) else { return };
    let (o, text) = (&run.json["panics"][0]["operand"]["origin"], &run.text);
    let steps = o["steps"].as_array().unwrap_or_else(|| panic!("no steps in the answer:\n{}", text.join("\n")));
    assert_eq!(steps.len(), hops.len(), "the crossings:\n{}", text.join("\n"));
    // The recordings, in order, from the recordings' own landmarks: each crossing's reader is where the one before went.
    let mut reader = run.root.clone();
    let mut at_text = 0;
    let mut last = run.root.clone();
    for (i, (step, hop)) in steps.iter().zip(hops).enumerate() {
        assert_eq!(step["kind"], "crossing", "{step}");
        let (local, peer) = (step["connection"]["local"].as_str().unwrap(), step["connection"]["peer"].as_str().unwrap());
        assert!(wires(&reader).iter().any(|w| w.local == local && w.peer == peer), "crossing {i}: {local} <-> {peer} is a connection of {reader:?}");
        assert_eq!(step["offset"], hop.offset, "crossing {i}'s byte: {step}");
        let (sender, after, landmark) = sender_of(run, local, peer, hop.offset);
        assert_eq!(step["recording"], sender.to_str().unwrap(), "crossing {i} goes into the recording that sent the byte: {step}");
        let sent = &step["sent"];
        assert_eq!(sent["recording"], sender.to_str().unwrap(), "{step}");
        let at = position(sent);
        assert_eq!(at.1, 0, "{step}");
        if hop.parked { assert!(after < at.0 && at.0 <= landmark, "a piece of the write that ended at {landmark}, after the call that ended at {after}: {step}"); }
        else { assert_eq!(at.0, landmark, "the position after the send that covers the byte: {step}"); }
        assert_eq!(sent["line"].as_u64(), Some(marker_line(hop.send)), "the send's line: {step}");
        assert!(sent["file"].as_str().is_some_and(|f| f.ends_with("crosschase.rs")), "{step}");
        // The text: the sentence that names the connection and the recording, then the send, in that order.
        let came = format!("retrace:   it came from another program over {local} <-> {peer}, byte {} of what it sent; its recording is {}", hop.offset, sender.display());
        let c = at_text + text[at_text..].iter().position(|l| *l == came).unwrap_or_else(|| panic!("no {came:?} after line {at_text} of:\n{}", text.join("\n")));
        let call = (sent["syscall"]["name"].as_str().unwrap(), sent["syscall"]["number"].as_u64().unwrap());
        let said = format!("retrace:   in that recording: sent by {} ({}) on thread {}, ({}, 0) at {}:{}", call.0, call.1, sent["thread"], at.0, sent["file"].as_str().unwrap(), marker_line(hop.send));
        assert_eq!(text[c + 1], said, "the line under the crossing's: {}", text.join("\n"));
        at_text = c + 2;
        reader = sender.clone();
        last = sender;
    }
    // The end: the marker's line is the last write or one of the copies, in the last recording, and the text names it after the last crossing.
    let line = marker_line(end);
    let last_s = last.to_str().unwrap();
    let holders: Vec<&serde_json::Value> = std::iter::once(&o["last_write"]).chain(o["copies"].as_array().into_iter().flatten()).collect();
    let holder = holders.iter().find(|h| h["line"].as_u64() == Some(line) && h["file"].as_str().is_some_and(|f| f.ends_with("crosschase.rs")) && h["recording"] == last_s)
        .unwrap_or_else(|| panic!("no last write or copy at {end} (line {line}) in {last:?}:\n{}", text.join("\n")));
    assert_eq!(o["last_write"]["recording"], last_s, "the last write is in the last recording:\n{}", text.join("\n"));
    assert!(text[at_text..].iter().any(|l| l.starts_with("retrace:   ") && l.contains(&format!("crosschase.rs:{line}"))), "the text names {end}'s line {line} after the last crossing:\n{}", text.join("\n"));
    // `ask:` is the command, as printed, that opens the last recording at the answer.
    let ask = text.last().unwrap();
    assert_eq!(run.json["ask"], ask.strip_prefix("retrace:   ask: ").unwrap_or_else(|| panic!("the last line is the ask: {ask}")), "the JSON says the same");
    let words = ask.strip_prefix("retrace:   ask: retrace debug ").unwrap_or_else(|| panic!("{ask}"));
    let (path, script) = words.split_once(" --script ").unwrap_or_else(|| panic!("{ask}"));
    assert_eq!(path, last_s, "{ask}");
    let (n, k) = position(holder);
    let script = script.trim_matches('\'');
    assert_eq!(script, format!("goto {n} {k}; bt"), "the answer's own position");
    let (code, out, err) = debug(Path::new(path), &["--script", script]);
    assert_eq!(code, 0, "{err}\n{out}");
    assert!(out.contains(&format!("at ({n}, {k})")), "the printed command lands on a position of that recording:\n{out}");
}

macro_rules! rows {
    ($($name:ident: $mode:expr, $build:expr, [$($hop:expr),*], $end:expr;)*) => {
        $( #[test] fn $name() { check($mode, $build, &[$($hop),*], $end); } )*
    };
}

const fn hop(offset: u64, send: &'static str) -> Hop { Hop { offset, send, parked: false } }
const fn piece(offset: u64, send: &'static str) -> Hop { Hop { offset, send, parked: true } }

// The optimised build of `second` is not here: see `second_in_the_optimised_build_stops_where_its_assert_has_no_line`.
//
// `copystr`, `killed`: one crossing, to the server that copied a wrong literal. `echo`: the client's name went to the server and came
// back, two crossings, and the answer is in the client's own recording again. `sibling`: the front server sent on what the back server sent,
// so the first crossing's sender had only read the bytes, and the chase asks again in its recording. `second`: byte 2 of the second reply is
// byte 5 of the stream. `pieces`: one byte of 4 MiB, from the piece of the write that carried it.
rows! {
    copystr_in_the_debug_build: "copystr", Build::Debug, [hop(5, "COPYSEND")], "WRONGSTR";
    copystr_in_the_optimised_build: "copystr", Build::Optimised, [hop(5, "COPYSEND")], "WRONGSTR";
    echo_in_the_debug_build: "echo", Build::Debug, [hop(6, "ECHOSEND"), hop(5, "NAMESEND")], "SENTNAME";
    echo_in_the_optimised_build: "echo", Build::Optimised, [hop(6, "ECHOSEND"), hop(5, "NAMESEND")], "SENTNAME";
    sibling_in_the_debug_build: "sibling", Build::Debug, [hop(5, "FRONTSEND"), hop(5, "BACKSEND")], "BACKSTR";
    sibling_in_the_optimised_build: "sibling", Build::Optimised, [hop(5, "FRONTSEND"), hop(5, "BACKSEND")], "BACKSTR";
    second_in_the_debug_build: "second", Build::Debug, [hop(5, "SECONDSEND")], "SECOND";
    pieces_in_the_debug_build: "pieces", Build::Debug, [piece(3 << 20, "PIECESEND")], "LATEBYTE";
    pieces_in_the_optimised_build: "pieces", Build::Optimised, [piece(3 << 20, "PIECESEND")], "LATEBYTE";
    killed_in_the_debug_build: "killed", Build::Debug, [hop(5, "COPYSEND")], "WRONGSTR";
    killed_in_the_optimised_build: "killed", Build::Optimised, [hop(5, "COPYSEND")], "WRONGSTR";
}

/// In the optimised build the second assert of `second` is the last thing its arm does, and the compiler puts the call that panics where no
/// line of the program covers the address it returns to (the line table says line 0 there), so the panic's frame has no line and the message
/// cannot be paired with its panic. `explain` says so and goes no further, as 0.5.1 did on the same recording: this is what is true of that
/// binary, and the row does not look for a crossing it cannot make. The other optimised rows are the ones that cross.
#[test]
fn second_in_the_optimised_build_stops_where_its_assert_has_no_line() {
    let Some(run) = explained("second", Build::Optimised) else { return };
    let text = run.text.join("\n");
    assert!(run.text.contains(&"retrace:   note: the operand is a string, but the panic message does not show both sides as strings".to_string()), "{text}");
    assert!(run.text.contains(&"retrace:   in crosschase::main".to_string()), "the panic's frame has no line: {text}");
    assert!(!text.contains("in that recording"), "nothing was followed:\n{text}");
    assert!(run.json["panics"][0]["operand"].get("origin").is_none(), "{}", run.json["panics"][0]["operand"]);
}

/// `explain` leaves the opened recording where it always left it: a script of `where`, `explain`, `where` on the run's root, which crosses
/// into the other recordings and comes back, ends at the same position, thread and pc as the same script on a copy of the root alone, where
/// there is no other recording to cross into and `explain` stops at the read.
#[test]
fn the_opened_recording_is_unmoved() {
    let Some(run) = explained("copystr", Build::Debug) else { return };
    let alone = fresh_dir("alone").join("t.bin");
    std::fs::copy(&run.root, &alone).unwrap();
    let go = "where; explain; where";
    let wheres = |trace: &Path| {
        let (code, out, err) = debug(trace, &["--json", "--script", go]);
        assert_eq!(code, 0, "{err}\n{out}");
        let rows = json_lines(&out);
        assert_eq!(rows.len(), 3, "{out}");
        (rows[0].clone(), rows[1].clone(), rows[2].clone())
    };
    let (before, explained_here, after) = wheres(&run.root);
    let (control_before, control, control_after) = wheres(&alone);
    assert!(explained_here["panics"][0]["operand"]["origin"]["steps"].is_array(), "this script crossed: {explained_here}");
    assert!(control["panics"][0]["operand"]["origin"].get("steps").is_none(), "the control had nothing to cross into: {control}");
    for key in ["position", "thread", "pc"] {
        assert_eq!(before[key], control_before[key], "{key} before");
        assert_eq!(after[key], control_after[key], "{key} after explain, as it was left before the crossing existed");
    }
}

/// A server that was not recorded (`record` without `--children`) is named as it was: no crossing, no `steps`, and the answer ends at the read
/// of the bytes, with the sentence that the other program was not recorded; `ask:` opens the client's own recording.
#[test]
fn an_unrecorded_server_stops_as_today() {
    if !lldb_runs() {
        util::announce("SKIPPED an_unrecorded_server_stops_as_today: lldb did not run. This gate did NOT run.");
        return;
    }
    let (_dir, root, kids) = record("copystr", Build::Debug, false, "alone");
    assert!(kids.is_empty(), "{kids:?}");
    let (j, text) = debug_json(&root, "explain");
    let o = &j["panics"][0]["operand"]["origin"];
    assert!(o.get("steps").is_none(), "{j}");
    assert!(o["last_write"].get("sent").is_none() && o["last_write"]["received"]["recording"].is_null(), "{j}");
    assert!(!text.iter().any(|l| l.contains("in that recording")), "{text:?}");
    let came = text.iter().position(|l| l.starts_with("retrace:   it came from another program over ") && l.ends_with("; that program was not recorded"))
        .unwrap_or_else(|| panic!("no 'not recorded' sentence:\n{}", text.join("\n")));
    assert!(text[came - 1].starts_with("retrace:   last write: syscall recvfrom on thread 0, ("), "{text:?}");
    let (n, k) = position(&o["last_write"]);
    assert_eq!(text.last().unwrap(), &format!("retrace:   ask: retrace debug {} --script 'goto {n} {k}; bt'", root.display()));
}

/// Two recordings of the run that hold the connection and sent the byte (a port reused, or a copy of a recording beside it): which one the
/// byte came from cannot be told, so both are named and nothing is followed.
#[test]
fn two_recordings_that_sent_the_byte_stop_the_chase() {
    let Some(run) = explained("copystr", Build::Debug) else { return };
    let dir = fresh_dir("twins");
    let root = dir.join("t.bin");
    std::fs::copy(&run.root, &root).unwrap();
    let kid = dir.join(run.kids[0].file_name().unwrap());
    std::fs::copy(&run.kids[0], &kid).unwrap();
    let twin = dir.join("t.bin.child-99999.retrace");
    std::fs::copy(&run.kids[0], &twin).unwrap();
    let mut both = [kid, twin];
    both.sort();
    let (j, text) = debug_json(&root, "explain");
    let o = &j["panics"][0]["operand"];
    assert!(o["origin"].get("steps").is_none(), "{j}");
    let rv = &o["origin"]["last_write"]["received"];
    assert!(rv["recording"].is_null(), "{rv}");
    let listed: Vec<&str> = rv["candidates"].as_array().unwrap_or_else(|| panic!("no candidates: {rv}")).iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(listed, both.iter().map(|p| p.to_str().unwrap()).collect::<Vec<_>>(), "{rv}");
    let want = format!("; more than one recording holds that connection: {}, {}", both[0].display(), both[1].display());
    assert!(text.iter().any(|l| l.starts_with("retrace:   it came from another program over ") && l.ends_with(&want)), "{}", text.join("\n"));
    assert!(!text.iter().any(|l| l.contains("in that recording")), "{text:?}");
    assert!(o["origin"]["last_write"].get("sent").is_none(), "{o}");
}

/// `last-write` crosses one program and no more: at the client's read of what the front server sent, it names the front server's send and
/// the front server's last write, which is a read of what the back server sent. That answer names the back server's recording and goes no
/// further; `explain` is what asks again there.
#[test]
fn one_last_write_follows_one_crossing_only() {
    let Some(run) = explained("sibling", Build::Debug) else { return };
    // The client's read of byte 5 of what the front server sent, from the client's own landmarks.
    let w = wires(&run.root).into_iter().next().expect("the client's connection");
    let read = w.ops.iter().find(|o| !o.write && (o.offset..o.offset + o.len).contains(&5)).expect("a read holds byte 5");
    let at = read.buf + (5 - read.offset);
    let (o, _) = debug_json(&run.root, &format!("goto {} 0; last-write {at:#x} 1", read.landmark));
    assert_eq!(o["kind"], "syscall", "{o}");
    let front = o["received"]["recording"].as_str().unwrap_or_else(|| panic!("no recording: {o}")).to_string();
    assert_eq!(o["sent"]["recording"], front, "{o}");
    let relayed = &o["sender_last_write"];
    assert_eq!(relayed["recording"], front, "{o}");
    assert_eq!(relayed["kind"], "syscall", "the front server's last write is its read from the back server: {o}");
    let back = relayed["received"]["recording"].as_str().unwrap_or_else(|| panic!("the read names no recording: {o}"));
    assert_ne!(back, front, "{o}");
    assert!(run.kids.iter().any(|k| k.to_str() == Some(back)), "{back} is a recording of the run: {:?}", run.kids);
    assert!(relayed.get("sent").is_none() && relayed.get("sender_last_write").is_none(), "one crossing only; it went on to the back server's send: {o}");
}
