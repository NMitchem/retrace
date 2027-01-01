//! M67: `explain` goes on in the other program's recording. A client that fails an assert on bytes a server sent used to be told which
//! program sent them and where its recording is; now `explain` opens that recording and follows the value there, to the line of the server
//! that made it, and back into the client's if the server only sent on what the client had sent. The fixture is `crosschase`, a client that
//! starts its server as a program of its own (run under `record --children`, so each is a recording), in each mode a different way for the value
//! to be wrong: `copystr`, `echo` (out to the server and back), `sibling` (through a front server to a back one), `second` (the second
//! reply of one connection), `pieces` (one byte of 4 MiB), `killed` (the server killed before the client asserts), `bounce` (a name sent out
//! and back as many times as asked: in the `-g` build only, with a count under the limit on crossings and one over it). Each other mode runs in
//! its `-g` build and in its `-g -O` build, the code a release build runs.
//!
//! In the other modes the server computed a number and wrote it as text (`status`, `codestatus`, `movedstatus`, `id`, `negative`, `total`, `pick`, `lookup`, `price`, `folded`,
//! `copied`): `explain` goes on from the text to the number, and from the number to the server's line that computed it and what it computed it from.
//! It names no line that the number did not pass through, and the last three are there for that.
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

/// The most crossings one `explain` makes. The debugger's own limit, pinned here by value: a change to it is a change to this file.
const CROSSINGS_MAX: usize = 8;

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
    let dir = fresh_dir(&tag.replace(' ', "-"));
    let root = dir.join("t.bin");
    let mut args = vec!["record"];
    if children { args.push("--children"); }
    args.extend(["-o", root.to_str().unwrap(), build.program()]);
    args.extend(mode.split(' '));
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
    let (mut json, text) = debug_json(&root, "explain");
    util::without_as_one_number(&mut json);
    util::optimised_lines_are_near(build.program(), &text, &json["panics"]);
    let text = util::read_as_at(text);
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

/// Why a chase that crossed as it should did not go on, when it did not: every row but these two ends where the program made the value.
#[derive(Clone, Copy)]
enum Stop {
    /// `origin.stopped` is absent.
    No,
    /// The value that the store at the end wrote is a constant in the code of this function, which the chase says in a step after the crossings.
    Constant(&'static str, &'static str),
    /// The chase crossed as often as it may and refused one more: the last leg is in `end`'s recording at the read of the next crossing,
    /// and its copy at `end` is the last one in that recording.
    Crossings,
}

fn check(mode: &str, build: Build, hops: &[Hop], end: &str) { check_with(mode, build, hops, end, Stop::No); }

/// The read a crossing is made at, from the landmarks of the recording that received the byte: the call whose bytes cover `offset` on the
/// connection `(local, peer)` read from the other side, and the call that read it.
fn read_of(trace: &Path, local: &str, peer: &str, offset: u64) -> u64 {
    let w = wires(trace).into_iter().find(|w| w.local == local && w.peer == peer).unwrap_or_else(|| panic!("{trace:?} holds no connection {local} <-> {peer}"));
    w.ops.iter().find(|o| !o.write && (o.offset..o.offset + o.len).contains(&offset)).unwrap_or_else(|| panic!("no read of byte {offset} on {local} <-> {peer}")).landmark
}

/// What `explain` does for `mode` in `build`: it crosses `hops` in order, the last answer is on the line of `end` in the last recording, the
/// text says so in order, and the `ask:` line opens that recording at that answer.
fn check_with(mode: &str, build: Build, hops: &[Hop], end: &str, stop: Stop) {
    let Some(run) = explained(mode, build) else { return };
    let (o, text) = (&run.json["panics"][0]["operand"]["origin"], &run.text);
    let steps = o["steps"].as_array().unwrap_or_else(|| panic!("no steps in the answer:\n{}", text.join("\n")));
    let past = usize::from(matches!(stop, Stop::Constant(..)));
    assert_eq!(steps.len(), hops.len() + past, "the crossings:\n{}", text.join("\n"));
    if let Stop::Constant(value, function) = stop {
        let made = &steps[hops.len()];
        assert_eq!((made["kind"].as_str(), made["value"].as_str(), made["function"].as_str()), (Some("constant"), Some(value), Some(function)), "{made}");
        // Without optimisation the constant has the line that wrote it into the body.
        let (mut said, mut lines) = (format!("retrace:   {value} is a constant in the code of {function}"), Vec::new());
        if build == Build::Debug {
            lines.push(marker_line("LATEBYTE"));
            assert!(made["lines"][0]["file"].as_str().is_some_and(|f| f.ends_with("crosschase.rs")), "{made}");
            said = format!("{said} at {}:{}", made["lines"][0]["file"].as_str().unwrap_or_default(), lines[0]);
        }
        assert_eq!(lines_of(made), lines, "{made}");
        assert_eq!(text.iter().filter(|l| **l == said).count(), 1, "{said}:\n{}", text.join("\n"));
    }
    // The recordings, in order, from the recordings' own landmarks: each crossing's reader is where the one before went.
    let mut reader = run.root.clone();
    let mut at_text = 0;
    let mut last = run.root.clone();
    for (i, (step, hop)) in steps.iter().zip(hops).enumerate() {
        assert_eq!(step["kind"], "crossing", "{step}");
        let (local, peer) = (step["connection"]["local"].as_str().unwrap(), step["connection"]["peer"].as_str().unwrap());
        assert!(wires(&reader).iter().any(|w| w.local == local && w.peer == peer), "crossing {i}: {local} <-> {peer} is a connection of {reader:?}");
        assert_eq!(step["offset"], hop.offset, "crossing {i}'s byte: {step}");
        // The read it was made at: the call of the recording that received the byte, named only when that recording is not the opened one.
        let read = &step["read"];
        let landmark_read = read_of(&reader, local, peer, hop.offset);
        assert_eq!(read["position"], serde_json::json!([landmark_read, 0]), "crossing {i}'s read: {step}");
        assert!([3, 396, 29].contains(&read["syscall"]["number"].as_u64().unwrap_or(0)), "crossing {i}'s read is a read: {step}");
        assert!(read["thread"].is_u64(), "{step}");
        if reader == run.root { assert!(read.get("recording").is_none(), "the opened recording is not named: {step}"); }
        else { assert_eq!(read["recording"], reader.to_str().unwrap(), "{step}"); }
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
    let at_marker = |h: &&&serde_json::Value| h["line"].as_u64() == Some(line) && h["file"].as_str().is_some_and(|f| f.ends_with("crosschase.rs")) && h["recording"] == last_s;
    // A chase that was cut short has copied at the marker's line once for every leg that came back into the recording: the last is the answer.
    let holder = if matches!(stop, Stop::Crossings) { holders.iter().rev().find(at_marker) } else { holders.iter().find(at_marker) }
        .unwrap_or_else(|| panic!("no last write or copy at {end} (line {line}) in {last:?}:\n{}", text.join("\n")));
    assert_eq!(o["last_write"]["recording"], last_s, "the last write is in the last recording:\n{}", text.join("\n"));
    assert!(text[at_text..].iter().any(|l| l.starts_with("retrace:   ") && l.contains(&format!("crosschase.rs:{line}"))), "the text names {end}'s line {line} after the last crossing:\n{}", text.join("\n"));
    // Why it stopped, if it did: what the known limit of the row says, in the JSON and in the text, and nothing else crossed.
    match (stop, o.get("stopped")) {
        (Stop::No | Stop::Constant(..), None) => {}
        (Stop::Crossings, Some(why)) => {
            let want = format!("it crossed from one program to another more than {CROSSINGS_MAX} times");
            assert_eq!(why, &want, "{o}");
            assert_eq!(text.iter().filter(|l| **l == format!("retrace:   could not follow it further: {want}")).count(), 1, "said once:\n{}", text.join("\n"));
            assert_eq!(text.iter().filter(|l| l.starts_with("retrace:   in that recording")).count(), CROSSINGS_MAX, "no crossing past the limit:\n{}", text.join("\n"));
            assert_eq!(o["last_write"]["kind"], "syscall", "the leg ended at the read the next crossing would have been made at: {}", o["last_write"]);
            assert!(o["last_write"]["received"]["outside"] == true && o["last_write"].get("sent").is_some_and(|s| !s.is_null()), "{}", o["last_write"]);
        }
        (_, found) => panic!("origin.stopped is {found:?} where the row expects {}", match stop { Stop::No | Stop::Constant(..) => "none", Stop::Crossings => "the limit on crossings" }),
    }
    // `ask:` is the command, as printed, that opens the last recording at the answer: the copy or write where the program made the value, or, for
    // a chase that was cut short, the read where it stopped.
    let ask = text.last().unwrap();
    assert_eq!(run.json["ask"], ask.strip_prefix("retrace:   ask: ").unwrap_or_else(|| panic!("the last line is the ask: {ask}")), "the JSON says the same");
    let words = ask.strip_prefix("retrace:   ask: retrace debug ").unwrap_or_else(|| panic!("{ask}"));
    let (path, script) = words.split_once(" --script ").unwrap_or_else(|| panic!("{ask}"));
    assert_eq!(path, last_s, "{ask}");
    let (n, k) = match stop { Stop::Crossings => position(&o["last_write"]), Stop::Constant(..) => position(&steps[hops.len()]), Stop::No => position(holder) };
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
    second_in_the_optimised_build: "second", Build::Optimised, [hop(5, "SECONDSEND")], "SECOND";
    killed_in_the_debug_build: "killed", Build::Debug, [hop(5, "COPYSEND")], "WRONGSTR";
    killed_in_the_optimised_build: "killed", Build::Optimised, [hop(5, "COPYSEND")], "WRONGSTR";
}

// `pieces` follows the late byte to the store that wrote it, 328,281 instructions into the call, and says that what was stored, 'z', is a constant.
const LATE: Stop = Stop::Constant("122", "crosschase::serve_pieces");
#[test] fn pieces_in_the_debug_build() { check_with("pieces", Build::Debug, &[piece(3 << 20, "PIECESEND")], "LATEBYTE", LATE); }
#[test] fn pieces_in_the_optimised_build() { check_with("pieces", Build::Optimised, &[piece(3 << 20, "PIECESEND")], "LATEBYTE", LATE); }

/// Another program sent a number of 8 bytes in two halves. Only the first byte is followed into it, which the text says where it says who sent them.
#[test]
fn a_number_that_another_program_sent_in_two_halves_is_followed_by_its_first_byte_and_that_is_said() {
    for build in [Build::Debug, Build::Optimised] {
        let Some(run) = explained("halved", build) else { return };
        let text = run.text.join("\n");
        let at = run.text.iter().position(|l| l.starts_with("retrace:   in that recording: sent by ")).unwrap_or_else(|| panic!("no crossing:\n{text}"));
        assert!(run.text[at].ends_with(&format!("crosschase.rs:{}", marker_line("FIRSTSEND"))), "{text}");
        assert_eq!(run.text[at + 1], "retrace:     the 8 bytes came from more than one send; following the first byte", "{text}");
        assert_eq!(run.text.iter().filter(|l| l.contains("following the first byte")).count(), 1, "{text}");
        let origin = &run.json["panics"][0]["operand"]["origin"];
        assert_eq!(origin["steps"][0]["first_byte_of"].as_u64(), Some(8), "{origin}");
        let line = |marker: &str| text.split_whitespace().any(|word| word.ends_with(&format!("crosschase.rs:{}", marker_line(marker))));
        assert!(line("FIRSTHALF") && !line("REFILLED"), "{text}");
    }
}

/// The crossings of `bounce <rounds>` that `explain` makes, newest first: each round trip is the server's send of the name (the client reads
/// it) and the client's send of it before that (the server reads it), both at the same byte of their direction of the stream, `11 * round + 5`.
fn bounce_hops(rounds: u64, crossings: usize) -> Vec<Hop> {
    (0..rounds).rev().flat_map(|r| [hop(11 * r + 5, "BOUNCEBACK"), hop(11 * r + 5, "BOUNCESEND")]).take(crossings).collect()
}

/// Three round trips are six crossings, under the limit: the chase goes into the server and back into the client three times each, every
/// return to a recording earlier than where it left it, and ends at the line that made the name, the client's first.
#[test]
fn a_name_that_bounces_three_times_is_followed_back_to_the_line_that_made_it() {
    check_with("bounce 3", Build::Debug, &bounce_hops(3, 6), "BOUNCENAME", Stop::No);
}

/// Five round trips are ten crossings, past the limit: the chase makes eight, says it crossed more than eight times, and is where the ninth
/// would have been made, in the client's recording at its read of what the server sent in the first round trip, with every line before it right.
#[test]
fn a_name_that_bounces_past_the_limit_stops_and_says_so() {
    check_with("bounce 5", Build::Debug, &bounce_hops(5, CROSSINGS_MAX), "BOUNCECOPY", Stop::Crossings);
}

/// `explain` leaves the opened recording where it always left it: a script of `where`, `explain`, `where` on the run's root, which crosses
/// into the other recordings, ends at the same position, thread and pc as the same script on a copy of the root alone, where there is no other
/// recording to cross into and `explain` stops at the read. `copystr` leaves the root and never comes back into it; `echo` comes back into it
/// for the second crossing, where the chase moves the root's own debugger and must still put it back.
fn unmoved(mode: &str) {
    let Some(run) = explained(mode, Build::Debug) else { return };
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

#[test]
fn the_opened_recording_is_unmoved() { unmoved("copystr"); }

#[test]
fn the_opened_recording_is_unmoved_when_the_chase_comes_back_into_it() { unmoved("echo"); }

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

// ---- a number the server computed ----

/// The answer of a mode whose server computed a number: `origin.steps` before and after the one crossing, into the server's recording.
struct Answer { run: &'static Run, server: PathBuf, before: Vec<serde_json::Value>, after: Vec<serde_json::Value> }

fn is_fixture(j: &serde_json::Value) -> bool { j["file"].as_str().is_some_and(|f| f.ends_with("crosschase.rs")) }

/// `explain` of `mode`, with what holds for every such row: the chase crossed once; each step says where it is, and names the recording it is in when
/// that is not the opened one; each line it lists is the program's; and what `ask:` prints opens the recording of the last step, or of the place where the
/// chase stopped, at it.
fn computed(mode: &str, build: Build) -> Option<Answer> {
    let run = explained(mode, build)?;
    let text = run.text.join("\n");
    let o = &run.json["panics"][0]["operand"]["origin"];
    let steps = o["steps"].as_array().unwrap_or_else(|| panic!("no steps in the answer:\n{text}"));
    let crossings: Vec<usize> = (0..steps.len()).filter(|&i| steps[i]["kind"] == "crossing").collect();
    let &[at] = crossings.as_slice() else { panic!("one crossing, not {crossings:?}:\n{text}") };
    let server = PathBuf::from(steps[at]["recording"].as_str().unwrap());
    assert_eq!(steps[at]["sent"]["line"].as_u64(), Some(marker_line("COMPUTEDSEND")), "{}", steps[at]);
    let (before, after) = (steps[..at].to_vec(), steps[at + 1..].to_vec());
    for step in &before { assert!(step.get("recording").is_none(), "the opened recording is not named: {step}"); }
    for step in &after { assert_eq!(step["recording"], server.to_str().unwrap(), "{step}"); }
    for step in before.iter().chain(&after) {
        position(step);
        assert!(step["thread"].is_u64(), "{step}");
        let lines = step["lines"].as_array().unwrap_or_else(|| panic!("no lines: {step}"));
        assert!(lines.len() <= 4 && lines.iter().all(is_fixture), "{step}");
    }
    // Without the position, which is a memmove's in the one and its caller's in the other.
    let copy = |l: &str| l.strip_prefix("retrace:   copied by ").map(|c| c.rsplit_once(", (").unwrap().0.to_string());
    assert!(run.text.windows(2).all(|w| copy(&w[0]).is_none() || copy(&w[0]) != copy(&w[1])), "one copy said twice:\n{text}");
    let end = o.get("stopped_at").or(after.last()).unwrap_or_else(|| panic!("no step after the crossing, and no place where it stopped:\n{text}"));
    let (n, k) = position(end);
    assert_eq!(run.text.last().unwrap(), &format!("retrace:   ask: retrace debug {} --script 'goto {n} {k}; bt'", server.display()), "{text}");
    let (code, out, err) = debug(&server, &["--script", &format!("goto {n} {k}; bt")]);
    assert!(code == 0 && out.contains(&format!("at ({n}, {k})")), "{err}\n{out}");
    Some(Answer { run, server, before, after })
}

impl Answer {
    fn text(&self) -> String { self.run.text.join("\n") }
    fn origin(&self) -> &serde_json::Value { &self.run.json["panics"][0]["operand"]["origin"] }

    /// The kinds of the steps, in order: before the crossing, and after it.
    fn kinds(&self, before: &[&str], after: &[&str]) {
        let of = |v: &[serde_json::Value]| v.iter().map(|s| s["kind"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!((of(&self.before), of(&self.after)), (before.iter().map(|s| s.to_string()).collect(), after.iter().map(|s| s.to_string()).collect()), "{}", self.text());
    }

    /// `step` names the line of `marker` and no other, and the text says `said` of it once, with that line after ` at `. `f` is what the text ends the
    /// line with.
    fn at_line(&self, step: &serde_json::Value, marker: &str, said: &str, f: &str) -> usize {
        let want = marker_line(marker);
        let lines = step["lines"].as_array().unwrap();
        assert!(lines.iter().all(|l| l["line"].as_u64() == Some(want)) && lines.len() == 1, "the line of {marker}, {want}, and no other: {step}\n{}", self.text());
        let line = format!("retrace:   {said} at {}:{want}{f}", lines[0]["file"].as_str().unwrap());
        let found: Vec<usize> = (0..self.run.text.len()).filter(|&i| self.run.text[i] == line).collect();
        assert_eq!(found.len(), 1, "{line:?} is said once:\n{}", self.text());
        found[0]
    }

    /// The line under an answer: the function that holds the line, and the step's thread and position.
    fn under(&self, at: usize, step: &serde_json::Value, function: &str) {
        let (n, k) = position(step);
        assert_eq!(self.run.text[at], format!("retrace:     in crosschase::{function} on thread {}, ({n}, {k})", step["thread"]), "{}", self.text());
    }

    /// The value of `step` is in the code of the program's `function`: `what` says how. The debug info has no line of its own for such an instruction, so
    /// neither the text nor the step names one.
    fn in_the_code(&self, step: &serde_json::Value, value: &str, what: &str, function: &str) { self.in_the_code_read_in(step, value, what, function, function); }

    /// The same, where `reader` read it at an address that `function` made.
    fn in_the_code_read_in(&self, step: &serde_json::Value, value: &str, what: &str, function: &str, reader: &str) {
        let read_in = (reader != function).then(|| format!("crosschase::{reader}"));
        assert_eq!(step["read_in"].as_str(), read_in.as_deref(), "{step}");
        assert_eq!((step["value"].as_str(), step["function"].as_str()), (Some(value), Some(format!("crosschase::{function}").as_str())), "{step}");
        assert_eq!(step["lines"], serde_json::json!([]), "{step}");
        let line = format!("retrace:   {value} {what} in the code of crosschase::{function}");
        let found: Vec<usize> = (0..self.run.text.len()).filter(|&i| self.run.text[i] == line).collect();
        assert_eq!(found.len(), 1, "{line:?} is said once:\n{}", self.text());
        self.under(found[0] + 1, step, reader);
    }

    /// The number, a `ty`, was written as text at the line of `marker`, by the function of the standard library that the program called there.
    fn written(&self, step: &serde_json::Value, value: &str, ty: &str, marker: &str) {
        assert_eq!(step["value"], value, "{step}");
        let want = marker_line(marker);
        assert_eq!(step["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64()).collect::<Vec<_>>(), [Some(want)], "{step}\n{}", self.text());
        let (by, file) = (step["lines"][0]["function"].as_str().unwrap(), step["lines"][0]["file"].as_str().unwrap());
        let said = format!("retrace:   {value} was written as text in <{ty} as core::fmt::Display>::fmt, called from {by} at {file}:{want}");
        assert_eq!(self.run.text.iter().filter(|l| **l == said).count(), 1, "{said}:\n{}", self.text());
        // The text it was written into was copied into the reply, by the same line.
        let copied = format!("retrace:   copied by {by} at {file}:{want} on thread {}, (", step["thread"]);
        assert_eq!(self.run.text.iter().filter(|l| l.starts_with(&copied)).count(), 1, "{copied}:\n{}", self.text());
    }

    /// No step that says the value was computed, is a constant or was read names a line but those of `markers`, in the text or in the JSON.
    fn names_only(&self, markers: &[&str]) {
        let allowed: Vec<u64> = markers.iter().map(|m| marker_line(m)).collect();
        for step in self.before.iter().chain(&self.after) {
            for l in step["lines"].as_array().unwrap() { assert!(allowed.contains(&l["line"].as_u64().unwrap()), "{step} names a line that is none of {markers:?}:\n{}", self.text()); }
        }
        for l in self.run.text.iter().filter(|l| ["was computed from", "is a constant", "was read from a table", "was written as text", "could not follow", "parsed from"].iter().any(|w| l.contains(w))) {
            if let Some((_, n)) = l.rsplit_once("crosschase.rs:") {
                let n: u64 = n.trim_end_matches(':').parse().unwrap_or_else(|e| panic!("{l}: {e}"));
                assert!(allowed.contains(&n), "{l:?} names a line that is none of {markers:?}:\n{}", self.text());
            }
        }
    }
}

/// The client parsed the server's status: the step before the crossing says so, with the text and the address of its first digit.
fn parsed(a: &Answer) {
    let step = &a.before[0];
    assert_eq!(step["text"], "201", "{step}");
    assert!(step["address"].as_str().is_some_and(|x| x.starts_with("0x")), "{step}");
    let want = marker_line("PARSE");
    assert_eq!(step["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64()).collect::<Vec<_>>(), [Some(want)], "{step}");
    let end = format!(" at {}:{want}", step["lines"][0]["file"].as_str().unwrap());
    let said: Vec<usize> = (0..a.run.text.len()).filter(|&i| a.run.text[i].starts_with("retrace:   parsed from the text \"201\" in ") && a.run.text[i].ends_with(&end)).collect();
    let came = a.run.text.iter().position(|l| l.starts_with("retrace:   it came from another program over ")).unwrap();
    // Of 201 and the 200 that was expected, the last digit is the one that differs: byte 11 of `HTTP/1.1 201`.
    assert!(a.run.text[came].contains(", byte 11 of what it sent"), "{}", a.text());
    assert!(said.len() == 1 && said[0] < came, "the parse, then the connection its text came over:\n{}", a.text());
}

/// The number was computed from one other, which is the one the assert expected: the answer is that line, and nothing is followed past it.
fn computed_from_the_expected(a: &Answer, value: &str, from: &str, marker: &str, function: &str) { computed_from_the_expected_read(a, value, from, "", marker, function); }

/// The same where the text gives a second reading `read` of the number it was computed from.
fn computed_from_the_expected_read(a: &Answer, value: &str, from: &str, read: &str, marker: &str, function: &str) {
    let step = a.after.last().unwrap();
    assert_eq!((step["kind"].as_str(), step["value"].as_str()), (Some("computed"), Some(value)), "{step}");
    let inputs = step["inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 1, "{step}");
    assert_eq!((inputs[0]["value"].as_str(), &inputs[0]["expected"]), (Some(from), &serde_json::json!(true)), "{step}");
    assert!(inputs[0]["address"].as_str().is_some_and(|x| x.starts_with("0x")) && inputs[0]["size"].is_u64(), "{step}");
    let at = a.at_line(step, marker, &format!("{value} was computed from {from}{read}, the value the assert expected,"), "");
    a.under(at + 1, step, function);
    assert!(a.origin().get("stopped").is_none(), "the end is an answer, not a stop: {}", a.origin());
}

fn status(build: Build) {
    let Some(a) = computed("status", build) else { return };
    a.kinds(&["parsed"], &["formatted", "computed"]);
    parsed(&a);
    a.written(&a.after[0], "201", "u16", "STATUSTEXT");
    computed_from_the_expected(&a, "201", "200", "STATUS", "next_status");
    a.names_only(&["PARSE", "STATUSTEXT", "STATUS"]);
}
#[test] fn a_status_one_too_high_in_the_debug_build() { status(Build::Debug); }
#[test] fn a_status_one_too_high_in_the_optimised_build() { status(Build::Optimised); }

/// The same with a status line written as the `http` and `hyper` crates write one: three digits are copied from a table of those of each number from 100 to
/// 999, at three times what is left of the status when 100 is taken from it. It ended at `'1' was read from a table in the code of ...`.
fn codestatus(build: Build) { written_by_code("codestatus", build); }

/// The same where the status is moved about with the rest of its reply before it is written, as `hyper` does without optimisation. No load of it into a
/// general register is left but the last. It ended at the same `'1' was read from a table`.
fn movedstatus(build: Build) { written_by_code("movedstatus", build); }
#[test] fn a_status_that_was_moved_with_its_reply_in_the_debug_build() { movedstatus(Build::Debug); }
#[test] fn a_status_that_was_moved_with_its_reply_in_the_optimised_build() { movedstatus(Build::Optimised); }

/// A server's layers move the reply again each: with one or two of them the status is copied more often than the 8 times that `explain` once followed it.
#[test]
fn a_status_that_went_through_two_layers_is_followed() {
    for (mode, build) in [("onelayer", Build::Debug), ("twolayers", Build::Debug), ("twolayers", Build::Optimised)] { written_by_code(mode, build); }
}

/// `mode` writes its status by the table of three digits.
fn written_by_code(mode: &str, build: Build) {
    let Some(a) = computed(mode, build) else { return };
    a.kinds(&["parsed"], &["formatted", "computed"]);
    parsed(&a);
    let written = a.after[0].clone();
    assert_eq!((written["value"].as_str(), lines_of(&written)), (Some("201"), vec![marker_line("CODETEXT")]), "{written}\n{}", a.text());
    let said = format!(" at {}:{}", written["lines"][0]["file"].as_str().unwrap(), marker_line("CODETEXT"));
    assert_eq!(a.run.text.iter().filter(|l| l.starts_with("retrace:   201 was written as text in ") && l.ends_with(&said)).count(), 1, "{}", a.text());
    // Optimised, the 200 is also read as the byte it fits, with its sign: more than is needed, and true.
    let read = if build == Build::Optimised && mode != "codestatus" { " (-56 as i8)" } else { "" };
    computed_from_the_expected_read(&a, "201", "200", read, "STATUS", "next_status");
    a.names_only(&["PARSE", "CODETEXT", "STATUS"]);
}
#[test] fn a_status_from_a_table_of_three_digits_in_the_debug_build() { codestatus(Build::Debug); }
#[test] fn a_status_from_a_table_of_three_digits_in_the_optimised_build() { codestatus(Build::Optimised); }

fn conststatus(build: Build) {
    let Some(a) = computed("conststatus", build) else { return };
    a.kinds(&["parsed"], &["formatted", "constant"]);
    parsed(&a);
    a.in_the_code(&a.after[1], "201", "is a constant", "const_status");
    a.names_only(&["PARSE", "STATUSTEXT"]);
}
#[test] fn a_status_that_is_a_constant_in_the_debug_build() { conststatus(Build::Debug); }
#[test] fn a_status_that_is_a_constant_in_the_optimised_build() { conststatus(Build::Optimised); }

fn id(build: Build) {
    let Some(a) = computed("id", build) else { return };
    a.kinds(&[], &["formatted", "computed"]);
    a.written(&a.after[0], "7", "i64", "IDTEXT");
    computed_from_the_expected(&a, "7", "1", "ID", "next_id");
    a.names_only(&["IDTEXT", "ID"]);
}
#[test] fn an_id_six_too_high_in_the_debug_build() { id(Build::Debug); }
#[test] fn an_id_six_too_high_in_the_optimised_build() { id(Build::Optimised); }

/// The first byte that differs is the sign, which no digit of the number is made with: the chase goes on with the number the sign belongs to.
fn negative(build: Build) {
    let Some(a) = computed("negative", build) else { return };
    assert!(a.run.text.iter().any(|l| l.ends_with("following byte 7 ('-'), the first that differs from right")), "{}", a.text());
    a.kinds(&[], &["formatted", "computed"]);
    a.written(&a.after[0], "-5", "i64", "NEGATIVETEXT");
    computed_from_the_expected(&a, "-5", "1", "NEGATIVE", "negative_id");
    a.names_only(&["NEGATIVETEXT", "NEGATIVE"]);
}
#[test] fn an_id_below_zero_in_the_debug_build() { negative(Build::Debug); }
#[test] fn an_id_below_zero_in_the_optimised_build() { negative(Build::Optimised); }

/// Three numbers made the total, and which of them is wrong is not the debugger's to say: each is listed, in the order the program read them, and none
/// is followed.
fn total(build: Build) {
    let Some(a) = computed("total", build) else { return };
    a.kinds(&[], &["formatted", "computed"]);
    a.written(&a.after[0], "127", "i64", "TOTALTEXT");
    let step = &a.after[1];
    assert_eq!(step["value"], "127", "{step}");
    let at = a.at_line(step, "TOTAL", "127 was computed from 3 values", ":");
    let inputs = step["inputs"].as_array().unwrap();
    assert_eq!(inputs.iter().map(|i| i["value"].as_str().unwrap()).collect::<Vec<_>>(), ["12", "11", "5"], "{step}");
    for (i, input) in inputs.iter().enumerate() {
        assert_eq!((&input["size"], &input["expected"]), (&serde_json::json!(8), &serde_json::json!(false)), "{step}");
        assert_eq!(a.run.text[at + 1 + i], format!("retrace:     {} (8 bytes at {})", input["value"].as_str().unwrap(), input["address"].as_str().unwrap()), "{}", a.text());
    }
    a.under(at + 4, step, "total");
    // What is left is what every run with a child ends with.
    assert!(a.run.text[at + 5..].iter().all(|l| l.starts_with("retrace: child ") || l.starts_with("retrace:   ask: ")), "nothing is followed from there:\n{}", a.text());
    a.names_only(&["TOTALTEXT", "TOTAL"]);
}
#[test] fn a_total_of_three_numbers_in_the_debug_build() { total(Build::Debug); }
#[test] fn a_total_of_three_numbers_in_the_optimised_build() { total(Build::Optimised); }

/// A select hands on one of two registers: the side it took is followed to the store that made it, and nothing is said of the other. The debug build has
/// branches there. The store's line is the one that set the field. The debug info gives the constant's own instruction the line above, FLAG, which no
/// line of the answer may be.
fn pick(build: Build) {
    let Some(a) = computed("pick", build) else { return };
    a.kinds(&["parsed"], &["formatted", "constant"]);
    let lw = &a.origin()["last_write"];
    assert_eq!((lw["kind"].as_str(), lw["line"].as_u64()), (Some("store"), Some(marker_line("PICKED"))), "{lw}");
    a.in_the_code(&a.after[1], "201", "is a constant", "stored");
    a.names_only(&["PARSE", "STATUSTEXT"]);
    for (marker, what) in [("OTHER", "the side not taken"), ("FLAG", "the line above")] {
        assert!(!a.text().contains(&format!("crosschase.rs:{}", marker_line(marker))), "{what}:\n{}", a.text());
    }
}
#[test] fn the_side_a_branch_took_is_followed_to_its_store() { pick(Build::Debug); }
#[test] fn the_side_a_select_took_is_followed_to_its_store() { pick(Build::Optimised); }

/// A status looked up in a table of the code's: the table says nothing of its index, so the answer is the function that read it.
fn lookup(build: Build) {
    let Some(a) = computed("lookup", build) else { return };
    a.kinds(&["parsed"], &["formatted", "table"]);
    a.in_the_code(&a.after[1], "201", "was read from a table", "status_of_route");
    a.names_only(&["PARSE", "STATUSTEXT"]);
}
#[test] fn a_status_from_a_table_in_the_debug_build() { lookup(Build::Debug); }
#[test] fn a_status_from_a_table_in_the_optimised_build() { lookup(Build::Optimised); }

/// `explain` of `mode` ends at a stop that says `why` and then the line of `marker`, which is in the program's `function`, and names no line of the program's
/// but that one.
fn stops_at(a: &Answer, why: &str, marker: &str, function: &str) {
    let (o, line) = (a.origin(), marker_line(marker));
    let at = &o["stopped_at"];
    assert!(is_fixture(at) && at["line"].as_u64() == Some(line) && at["thread"].is_u64(), "the line of {marker}, {line}: {o}");
    assert_eq!((at["recording"].as_str(), at["function"].as_str()), (a.server.to_str(), Some(format!("crosschase::{function}").as_str())), "{o}");
    let said = format!("{why} at {}:{line}", at["file"].as_str().unwrap());
    assert_eq!(o["stopped"], if at["near"] == true { said.replace(" at ", " near ") } else { said.clone() }, "{o}");
    assert_eq!(a.run.text.iter().filter(|l| **l == format!("retrace:   could not follow it further: {said}")).count(), 1, "{}", a.text());
    a.names_only(&[marker]);
}

/// 5.0 * 1.5 is 7.5, which a float holds exactly, and the library writes such a number's digits by comparing and subtracting: nothing of the number is in a
/// digit but which branches ran.
fn price(build: Build) {
    let Some(a) = computed("price", build) else { return };
    a.kinds(&[], &[]);
    stops_at(&a, "it was decided by which branches ran,", "PRICETEXT", "serve_computed");
    assert!(!a.text().contains("computed from"), "no constant of the library's is called its source:\n{}", a.text());
    // The line is that of the call, which an optimised build can have put into another function with the one it is in.
    assert_eq!(a.origin()["stopped_at"]["near"].as_bool(), (build == Build::Optimised).then_some(true), "{}", a.origin());
}
#[test] fn a_float_with_two_decimals_in_the_debug_build() { price(Build::Debug); }
#[test] fn a_float_with_two_decimals_in_the_optimised_build() { price(Build::Optimised); }

/// `'0' + (x - 1 + f)`: an optimised build adds 47 to `x + f` and never has the digit in a register, so nothing may say that the digit was, and each value
/// that is said to have made it did. The character goes on to the line that writes it, which cuts it to a byte.
fn folded(build: Build) {
    let Some(a) = computed("folded", build) else { return };
    let step = a.after.last().unwrap();
    assert_eq!(step["kind"], "computed", "{}", a.text());
    let mut from: Vec<&str> = step["inputs"].as_array().unwrap().iter().map(|i| i["value"].as_str().unwrap()).collect();
    from.sort_unstable();
    match build {
        Build::Debug => {
            a.kinds(&[], &["formatted", "computed"]);
            assert_eq!((step["value"].as_str(), from), (Some("7"), vec!["3", "5"]), "{step}");
            assert_eq!(lines_of(&a.after[0]), [marker_line("FOLDED")], "where the character was made, not where it was stored: {}", a.after[0]);
        }
        Build::Optimised => { a.kinds(&[], &["computed"]); assert_eq!((step["value"].as_str(), from), (Some("'7'"), vec!["'\\u{3}'", "'\\u{5}'"]), "{step}"); }
    }
    a.names_only(&["FOLDED", "FOLDEDTEXT"]);
    // The optimised build writes the four bytes of the text at once, and one of them was asked about.
    assert_eq!(shared_lines(&a.run.text), if build == Build::Debug { vec![] } else { vec![4] }, "{}", a.text());
    assert_eq!(a.run.text.iter().filter(|l| l.contains("computed from") && l.ends_with(&format!("crosschase.rs:{}:", marker_line("FOLDED")))).count(), 1, "{}", a.text());
}
#[test] fn a_digit_that_no_register_held_in_the_debug_build() { folded(Build::Debug); }
#[test] fn a_digit_that_no_register_held_in_the_optimised_build() { folded(Build::Optimised); }

/// A string of two-byte characters is read as a table of pairs of digits is, and its '1' is at index 1: the counter is not the number. The answer is the
/// function that has the string, and the one that read the character is under it.
fn copied(build: Build) {
    let Some(a) = computed("copied", build) else { return };
    a.kinds(&[], &["table"]);
    a.in_the_code_read_in(&a.after[0], "'1'", "was read from a table", "serve_computed", "tagged");
    a.names_only(&[]);
    assert!(!a.run.text.iter().any(|l| !l.contains("called from") && l.contains(&format!("crosschase.rs:{}", marker_line("COUNTER")))), "the counter's line:\n{}", a.text());
}
#[test] fn a_string_copied_by_its_index_in_the_debug_build() { copied(Build::Debug); }
#[test] fn a_string_copied_by_its_index_in_the_optimised_build() { copied(Build::Optimised); }

// The operand: an `Option<&str>`, followed as the string it holds, and the address an optimised build leaves it at.

rows! {
    option_in_the_debug_build: "option", Build::Debug, [hop(6, "HEADERSEND")], "HEADER";
    option_in_the_optimised_build: "option", Build::Optimised, [hop(6, "HEADERSEND")], "HEADER";
}

const NOT_FOUND: &str = "retrace:   could not find where left is in memory";

/// The line of `operand.rs` that ends with `// MARKER`.
fn operand_line(marker: &str) -> u64 {
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest/rs/operand.rs")).unwrap();
    1 + src.lines().position(|l| l.trim_end().ends_with(&format!("// {marker}"))).unwrap_or_else(|| panic!("{marker} not in operand.rs")) as u64
}

/// An optimised build passes the address of a left side whose right side is a constant in another register, and `explain` follows it there.
fn direct(program: &str, tag: &str) {
    let Some((j, text)) = explain_program(program, "direct", tag) else { return };
    let shown = text.join("\n");
    assert!(!text.iter().any(|l| l == NOT_FOUND), "{shown}");
    let lw = &j["panics"][0]["operand"]["last_write"];
    assert_eq!(lw["line"].as_u64(), Some(operand_line("STORE")), "{lw}\n{shown}");
    assert_eq!(lw["computed"]["line"].as_u64(), Some(operand_line("DIRECT")), "{lw}\n{shown}");
    assert!(text.iter().any(|l| l == "retrace:     value after: 201 (before: 0)"), "{shown}");
}
#[test] fn the_address_of_a_left_beside_a_constant_in_the_debug_build() { direct(retrace_guest::OPERAND, "direct"); }
#[test] fn the_address_of_a_left_beside_a_constant_in_the_optimised_build() { direct(retrace_guest::OPERAND_O, "direct-o"); }

/// A constant left, which an optimised build does not pass to `assert_failed`: left is the constant, read where it lies in the program's data,
/// and nothing of right's history is said of it. The message shows `left`; `ty` is the operand's type.
fn constant_left(program: &str, mode: &str, tag: &str, ty: &str, right_address_holds: &str) {
    let Some((j, text)) = explain_program(program, mode, tag) else { return };
    let shown = text.join("\n");
    assert!(!text.iter().any(|l| l == NOT_FOUND), "{shown}");
    let op = &j["panics"][0]["operand"];
    assert!(text.iter().any(|l| l.starts_with(&format!("retrace:   left is a value of type {ty} at ")) || l.starts_with("retrace:   left is an integer at ")), "{shown}");
    assert!(text.iter().any(|l| l == "retrace:   no earlier write to it: it holds what it held when the program started"), "{shown}");
    assert!(!text.iter().any(|l| l.contains("last write") || l.contains("computed") || l.contains("is a constant in the code")), "{right_address_holds} is right's: {shown}");
    assert_eq!(op["last_write"]["found"], false, "{op}");
    // The address is left's own, not right's, which is in the stack: a constant's is in the program's data.
    let address = u64::from_str_radix(op["address"].as_str().unwrap().trim_start_matches("0x"), 16).unwrap();
    assert!((0x1_0000_0000..0x2_0000_0000).contains(&address), "{op}");
}
#[test] fn a_constant_left_in_the_optimised_build() { constant_left(retrace_guest::OPERAND_O, "swapped", "swapped", "i16", "201"); }
#[test] fn a_constant_left_in_the_debug_build() { constant_left(retrace_guest::OPERAND, "swapped", "swapped-g", "i16", "201"); }
#[test] fn a_constant_f32_left_is_not_given_right_s_history() { constant_left(retrace_guest::OPERAND_O, "f32", "f32", "f32", "201.5"); }
#[test] fn a_constant_f64_left_is_not_given_right_s_history() { constant_left(retrace_guest::OPERAND_O, "f64", "f64", "f64", "301.5"); }
#[test] fn a_constant_bool_left_is_followed_to_the_constant() { constant_left(retrace_guest::OPERAND_O, "bool", "bool", "bool", "false"); }
#[test] fn a_constant_char_left_is_followed_to_the_constant() { constant_left(retrace_guest::OPERAND_O, "char", "char", "char", "'z'"); }
#[test] fn a_constant_left_of_assert_ne_is_not_given_right_s_history() { constant_left(retrace_guest::OPERAND_O, "ne", "ne", "u32", "200"); }
#[test] fn a_constant_left_with_no_message_to_compare_is_not_given_right_s_history() { constant_left(retrace_guest::OPERAND_O, "hook", "hook", "isize", "201"); }

/// Each panic of a run is told with its own message and its own left. What the program had printed by then goes with a checkpoint: without it the
/// report at the end held only what came after the last one, and the first panic was told with the message of a later one.
#[test]
fn several_panics_are_each_told_with_their_own_message() {
    // In `noisy` each message is further from the end of the output than `summary` shows.
    for mode in ["several", "noisy"] {
        let Some((j, text)) = explain_program(retrace_guest::OPERAND, mode, mode) else { return };
        let shown = text.join("\n");
        let panics = j["panics"].as_array().unwrap();
        assert_eq!(panics.len(), 3, "{shown}");
        for (p, left) in panics.iter().zip(["7", "8", "9"]) {
            assert!(p["message"].as_str().is_some_and(|m| m.contains(&format!("left: {left}\n"))), "{left}: {p}\n{shown}");
        }
        let lefts: Vec<&str> = text.iter().filter_map(|l| l.strip_prefix("retrace:   left: ")).collect();
        assert_eq!(lefts, ["7", "8", "9"], "{shown}");
        assert!(!text.iter().any(|l| l == NOT_FOUND), "{shown}");
    }
}

/// A message that shows another value than the one at left's address: nothing is followed, the address is not given as left's, and the type stays.
#[test]
fn a_string_whose_bytes_are_not_the_message_s_is_not_followed() {
    let Some((j, text)) = explain_program(retrace_guest::OPERAND_O, "forged", "forged") else { return };
    let shown = text.join("\n");
    assert_eq!(text.iter().filter(|l| *l == NOT_FOUND).count(), 1, "{shown}");
    assert!(!text.iter().any(|l| l.contains("last write") || l.contains("left is a") || l.contains("left came from")), "{shown}");
    let op = &j["panics"][0]["operand"];
    assert_eq!(op["stopped"], "could not find where left is in memory", "{op}");
    assert!(op["address"].is_null() && op.as_object().unwrap().contains_key("address"), "{op}");
    assert_eq!(op["type"], "&str", "{op}");
    assert!(op.get("last_write").is_none(), "{op}");
}

// Fat LTO, where `assert_failed_inner` has no kind and nothing but the message says which address is left's.

#[test]
fn under_fat_lto_left_is_followed_where_the_message_confirms_it() {
    let Some((j, text)) = explain_program(retrace_guest::LTO, "", "lto") else { return };
    let shown = text.join("\n");
    assert!(!text.iter().any(|l| l == NOT_FOUND), "{shown}");
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest/rs/lto.rs")).unwrap();
    let store = 1 + src.lines().position(|l| l.ends_with("// STORE")).unwrap() as u64;
    assert!(text.iter().any(|l| l.starts_with("retrace:   left is a value of type u16 at ")), "{shown}");
    let lw = &j["panics"][0]["operand"]["last_write"];
    assert_eq!(lw["line"].as_u64(), Some(store), "{lw}\n{shown}");
    assert!(lw["file"].as_str().is_some_and(|f| f.ends_with("lto.rs")), "{lw}");
}

#[test]
fn under_fat_lto_a_string_is_followed_where_the_message_confirms_it() {
    let Some((_, text)) = explain_program(retrace_guest::LTO, "str", "lto-str") else { return };
    let shown = text.join("\n");
    assert!(text.iter().any(|l| l.starts_with("retrace:   left is a string of 3 bytes at ") && l.contains("following byte 2 ('d')")), "{shown}");
}

/// Right is 201.5, written by the program: none of that is said of the constant left.
#[test]
fn under_fat_lto_a_constant_left_is_not_given_right_s_history() {
    let Some((j, text)) = explain_program(retrace_guest::LTO, "f32", "lto-f32") else { return };
    let shown = text.join("\n");
    assert!(!text.iter().any(|l| l.contains("last write") || l.contains("computed") || l.contains("is a constant in the code")), "{shown}");
    let op = &j["panics"][0]["operand"];
    assert!(op["last_write"].is_null() || op["last_write"]["found"] == false, "{op}");
}

/// Both sides show alike, so nothing tells left's address from right's: `explain` says so.
#[test]
fn under_fat_lto_sides_that_show_alike_are_not_told_apart() {
    let Some((j, text)) = explain_program(retrace_guest::LTO, "nan", "lto-nan") else { return };
    let shown = text.join("\n");
    assert_eq!(text.iter().filter(|l| *l == NOT_FOUND).count(), 1, "{shown}");
    assert!(!text.iter().any(|l| l.contains("last write") || l.contains("left is a") || l.contains("left came from")), "{shown}");
    assert!(j["panics"][0]["operand"]["address"].is_null(), "{j}");
}

/// An `assert_ne!` alone beside std's asserts keeps its kind, and left is found where it always is: the line is left's and not right's.
#[test]
fn under_fat_lto_an_assert_ne_keeps_its_kind() {
    let Some((j, text)) = explain_program(retrace_guest::LTO_NE, "", "lto-ne") else { return };
    let src = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest/rs/lto.rs")).unwrap();
    let left = 1 + src.lines().position(|l| l.ends_with("// LEFT")).unwrap() as u64;
    let lw = &j["panics"][0]["operand"]["last_write"];
    assert_eq!(lw["line"].as_u64(), Some(left), "{lw}\n{}", text.join("\n"));
}

/// The addresses the registers hold under fat LTO are not confirmed, so `summary` prints none, in text or JSON.
#[test]
fn under_fat_lto_summary_gives_no_operands() {
    let dir = fresh_dir("lto-summary");
    let root = dir.join("t.bin");
    let r = util::run_bounded(util::bin(), &["record", "-o", root.to_str().unwrap(), retrace_guest::LTO], &[], 300);
    assert_eq!(r.code, Some(101), "record: {}", r.stderr);
    let (j, text) = debug_json(&root, "summary");
    assert!(!text.iter().any(|l| l.contains("left operand at")), "{}", text.join("\n"));
    assert!(j["panics"][0].get("assert").is_none(), "{j}");
}

// Missing lines: what `explain` says when the program the answer is in has none.

fn sentences(run_text: &[String]) -> Vec<&String> { run_text.iter().filter(|l| l.contains("has no line information here") || l.contains("was rebuilt after this recording")).collect() }

/// The `-g` sentence for `name`, printed once, after the answer.
fn assert_no_lines(text: &[String], name: &str) {
    let want = format!("retrace:   {name} has no line information here: build it with -g");
    assert_eq!(sentences(text), [&want], "{}", text.join("\n"));
}

/// `record --children` of `program`, which panics, and the text of its `explain`.
fn explain_program(program: &str, mode: &str, tag: &str) -> Option<(serde_json::Value, Vec<String>)> { explain_with(program, mode, tag, &[]) }

/// The same with `env` set for the recording.
fn explain_with(program: &str, mode: &str, tag: &str, env: &[(&str, &str)]) -> Option<(serde_json::Value, Vec<String>)> {
    if !lldb_runs() {
        util::announce(&format!("SKIPPED crosschase {tag}: lldb did not run. This gate did NOT run."));
        return None;
    }
    let dir = fresh_dir(tag);
    let root = dir.join("t.bin");
    let r = util::run_bounded(util::bin(), &["record", "--children", "-o", root.to_str().unwrap(), program, mode], env, 300);
    assert_eq!(r.code, Some(101), "record {mode}: {}", r.stderr);
    Some(debug_json(&root, "explain"))
}

/// The client has lines and the server it started has none, as when a test builds its server for release: the answer is in the server's recording,
/// and the sentence is about the server.
#[test]
fn a_program_without_line_information_is_told_to_build_with_g() {
    let server = [("CROSSCHASE_SERVER", retrace_guest::CROSSCHASE_S)];
    let Some((_, text)) = explain_with(retrace_guest::CROSSCHASE, "copystr", "nolines", &server) else { return };
    let shown = text.join("\n");
    let at = text.iter().position(|l| l.contains("has no line information here")).unwrap_or_else(|| panic!("{shown}"));
    assert!(text[..at].iter().any(|l| l.contains("in that recording")), "after the answer: {shown}");
    assert!(text[..at].iter().any(|l| l.contains("serve_copystr")), "the function is named: {shown}");
    assert_no_lines(&text, "crosschase_s");
}

/// A program with no line information has no message paired with its panic either, so nothing is followed: the sentence says what to do.
#[test]
fn a_panic_in_a_program_without_line_information_gets_the_sentence() {
    let Some((_, text)) = explain_program(retrace_guest::CROSSCHASE_S, "copystr", "nolines-client") else { return };
    assert!(text.iter().any(|l| l == "retrace:   in crosschase::main"), "{}", text.join("\n"));
    assert_no_lines(&text, "crosschase_s");
}

/// A constant has no line in any build: the sentence is for a program that has none, not for an answer without one.
#[test]
fn a_constant_in_a_program_with_lines_gets_no_sentence() {
    let Some(run) = explained("fixed", Build::Debug) else { return };
    let text = run.text.join("\n");
    assert!(run.text.iter().any(|l| l.contains("201 is a constant in the code")), "{text}");
    assert!(sentences(&run.text).is_empty(), "{text}");
}

/// A constant in a server that has no lines is named by its function, and the sentence follows.
#[test]
fn a_constant_in_a_program_without_lines_gets_the_sentence() {
    let server = [("CROSSCHASE_SERVER", retrace_guest::CROSSCHASE_S)];
    let Some((_, text)) = explain_with(retrace_guest::CROSSCHASE, "conststatus", "nolines-const", &server) else { return };
    let shown = text.join("\n");
    assert!(text.iter().any(|l| l.contains("201 is a constant in the code")), "{shown}");
    assert!(text.iter().any(|l| l.contains("const_status")), "{shown}");
    assert_no_lines(&text, "crosschase_s");
}

/// The server at the recorded path is another program by the time `explain` runs.
#[test]
fn a_rebuilt_program_is_told_to_record_again() {
    let dir = fresh_dir("rebuilt-server");
    // Both beside each other: a child is recorded when it is one of the program's own binaries.
    let (client, server) = (dir.join("client"), dir.join("crosschase"));
    for p in [&client, &server] { std::fs::copy(retrace_guest::CROSSCHASE, p).unwrap(); }
    // The client's lines are in the dSYM beside it, which goes with it.
    let cp = std::process::Command::new("cp").arg("-R").arg(format!("{}.dSYM", retrace_guest::CROSSCHASE)).arg(dir.join("client.dSYM")).status().unwrap();
    assert!(cp.success(), "the client's dSYM");
    if !lldb_runs() {
        util::announce("SKIPPED a_rebuilt_program_is_told_to_record_again: lldb did not run. This gate did NOT run.");
        return;
    }
    let root = dir.join("t.bin");
    let env = [("CROSSCHASE_SERVER", server.to_str().unwrap())];
    let r = util::run_bounded(util::bin(), &["record", "--children", "-o", root.to_str().unwrap(), client.to_str().unwrap(), "copystr"], &env, 300);
    assert_eq!(r.code, Some(101), "record: {}", r.stderr);
    std::fs::remove_file(&server).unwrap();
    std::fs::copy(retrace_guest::CROSSCHASE_R, &server).unwrap();
    let (_, text) = debug_json(&root, "explain");
    let shown = text.join("\n");
    let want = "retrace:   crosschase was rebuilt after this recording, so its lines are not known: record it again".to_string();
    assert_eq!(sentences(&text), [&want], "{shown}");
    let at = text.iter().position(|l| *l == want).unwrap();
    assert!(text[..at].iter().any(|l| l.contains("in that recording")), "after the answer: {shown}");
    assert!(text[..at].iter().any(|l| l.contains("serve_copystr")), "the function is named: {shown}");
}

/// A number that a condition chose. The debug build adds one on the line of the condition. The optimised build takes the sum with a select, whose line in the
/// debug info can be that of a neighbour, so it is said to be `near` there.
fn chosen(build: Build) {
    let Some(a) = computed("chosen", build) else { return };
    a.kinds(&[], &["formatted", "computed", "constant"]);
    a.written(&a.after[0], "12", "i64", "CHOSENTEXT");
    let step = &a.after[1];
    assert_eq!((step["value"].as_str(), step["inputs"].as_array().unwrap().len(), step["inputs"][0]["value"].as_str()), (Some("12"), 1, Some("11")), "{step}");
    let at = a.at_line(step, "CHOSEN", "12 was computed from 11", "");
    a.under(at + 1, step, "chosen");
    a.in_the_code(&a.after[2], "11", "is a constant", "stored");
    a.names_only(&["CHOSENTEXT", "CHOSEN"]);
}
#[test] fn a_number_a_condition_chose_in_the_debug_build() { chosen(Build::Debug); }
#[test] fn a_number_a_condition_chose_in_the_optimised_build() { chosen(Build::Optimised); }

/// A number that is a condition's answer: nothing in memory made it, so the chase stops, at the line of the comparison, which is said to be `near` in the optimised build.
fn compared(build: Build) {
    let Some(a) = computed("compared", build) else { return };
    a.kinds(&[], &["formatted"]);
    a.written(&a.after[0], "1", "i64", "COMPAREDTEXT");
    let (o, at) = (a.origin(), &a.origin()["stopped_at"]);
    assert_eq!(at["function"], "crosschase::compared", "{o}");
    assert_eq!((at["line"].as_u64(), at["near"].as_bool()), (Some(marker_line("COMPARED")), (build == Build::Optimised).then_some(true)), "{o}");
    let place = format!("{}:{}", at["file"].as_str().unwrap(), at["line"]);
    assert_eq!(o["stopped"], format!("it was decided by a comparison {} {place}", if build == Build::Optimised { "near" } else { "at" }), "{o}");
    assert_eq!(a.run.text.iter().filter(|l| **l == format!("retrace:   could not follow it further: it was decided by a comparison at {place}")).count(), 1, "{}", a.text());
    a.names_only(&["COMPAREDTEXT", "COMPARED"]);
}
#[test] fn a_number_that_is_a_conditions_answer_in_the_debug_build() { compared(Build::Debug); }
#[test] fn a_number_that_is_a_conditions_answer_in_the_optimised_build() { compared(Build::Optimised); }

/// Arithmetic that a function of the standard library does, which an optimised build has inlined into the program's. The line is the program's call, in the
/// function that made it and not in that function's caller.
fn wrapped(build: Build) {
    let Some(a) = computed("wrapped", build) else { return };
    a.kinds(&[], &["formatted", "computed"]);
    a.written(&a.after[0], "12", "i64", "WRAPPEDTEXT");
    let step = &a.after[1];
    let at = a.at_line(step, "WRAPPED", "12 was computed from 2 values", ":");
    let mut from: Vec<&str> = step["inputs"].as_array().unwrap().iter().map(|i| i["value"].as_str().unwrap()).collect();
    from.sort_unstable();
    assert_eq!(from, ["1", "11"], "{step}");
    a.under(at + 3, step, "wrapped");
    a.names_only(&["WRAPPEDTEXT", "WRAPPED"]);
}
#[test] fn a_librarys_arithmetic_is_the_programs_call_in_the_debug_build() { wrapped(Build::Debug); }
#[test] fn a_librarys_arithmetic_is_the_programs_call_in_the_optimised_build() { wrapped(Build::Optimised); }

/// 2.3 * 3.1 is not a number that a float holds exactly. The library makes its digits by integer arithmetic on the float's bits, and the float was made by the
/// processor's floating-point arithmetic, which is not followed: the line that multiplied.
fn inexact(build: Build) {
    let Some(a) = computed("inexact", build) else { return };
    a.kinds(&[], &[]);
    stops_at(&a, "it was computed in floating point", "PRICE", "price");
}
#[test] fn a_float_that_is_not_exact_in_the_debug_build() { inexact(Build::Debug); }
#[test] fn a_float_that_is_not_exact_in_the_optimised_build() { inexact(Build::Optimised); }

/// The number is sent as four bytes at an odd address, where only one byte at a time is followed: the first, which is said to be one of the number where it was sent, and then
/// the number, to the line that made it.
fn large(build: Build) {
    let Some(a) = computed("large", build) else { return };
    a.kinds(&[], &["part", "computed", "constant"]);
    assert_eq!((a.after[0]["value"].as_str(), lines_of(&a.after[0])), (Some("4"), vec![marker_line("LARGETEXT")]), "of 260: {}", a.text());
    let step = &a.after[1];
    assert_eq!((step["value"].as_str(), step["inputs"][0]["value"].as_str()), (Some("260"), Some("2")), "260 is 4 and 1: {step}");
    let at = a.at_line(step, "LARGE", "260 was computed in 4 bytes from 2", "");
    a.under(at + 1, step, "large");
    a.in_the_code(&a.after[2], "2", "is a constant", "stored");
    // The optimised build's text is written four bytes at once, of which one was asked about, and `stored`'s `route`, four bytes, with four beside it.
    assert_eq!(shared_lines(&a.run.text), if build == Build::Debug { vec![] } else { vec![4, 8] }, "{}", a.text());
    // The last write the chase ended at is in the server's recording, and its JSON has the fields there as the text has the line.
    let lw = &a.run.json["panics"][0]["operand"]["origin"]["last_write"];
    assert_ne!(lw["recording"], serde_json::Value::Null, "in the server's recording: {lw}");
    let want = (build == Build::Optimised).then(|| (serde_json::json!(8), serde_json::json!(true)));
    assert_eq!(lw.get("store").map(|s| (s["size"].clone(), lw["line_shared"].clone())), want, "{lw}");
}
#[test] fn a_number_at_an_odd_address_is_followed_by_its_first_byte_in_the_debug_build() { large(Build::Debug); }
#[test] fn a_number_at_an_odd_address_is_followed_by_its_first_byte_in_the_optimised_build() { large(Build::Optimised); }

/// `explain` of a mode with no server: the steps, and the whole text.
fn alone(mode: &str, build: Build) -> Option<(&'static Run, Vec<serde_json::Value>)> {
    let run = explained(mode, build)?;
    let steps = run.json["panics"][0]["operand"]["origin"]["steps"].as_array().cloned().unwrap_or_default();
    for s in &steps { assert!(s["lines"].as_array().unwrap_or_else(|| panic!("no lines: {s}")).iter().all(is_fixture), "{s}"); }
    Some((run, steps))
}

/// Where `run`'s chase stopped, and that the text says so once.
fn stopped(run: &Run) -> &str {
    let why = run.json["panics"][0]["operand"]["origin"]["stopped"].as_str().unwrap_or_else(|| panic!("it did not stop:\n{}", run.text.join("\n")));
    // The text is read with `at` where optimised code says `near`; the JSON keeps its word.
    let said = format!("retrace:   could not follow it further: {}", why.replace(" near ", " at "));
    assert_eq!(run.text.iter().filter(|l| **l == said).count(), 1, "{}", run.text.join("\n"));
    why
}

/// The stores that `text` says may have a neighbour's line, by how many bytes each wrote: each is said under the value of a last write. Only the
/// optimised build writes more than the chase asked about with one instruction.
fn shared_lines(text: &[String]) -> Vec<u64> {
    text.iter().enumerate().filter(|(_, l)| l.contains("what is beside it")).map(|(i, l)| {
        assert!(text[i - 1].starts_with("retrace:     value after: "), "not under a value:\n{}", text.join("\n"));
        let said = l.strip_prefix("retrace:     one instruction wrote this and what is beside it (").and_then(|r| r.strip_suffix("), so the line may be the neighbour's"));
        let (size, at) = said.and_then(|r| r.split_once(" bytes at 0x")).unwrap_or_else(|| panic!("{l}"));
        assert!(u64::from_str_radix(at, 16).is_ok(), "{l}");
        size.parse().unwrap_or_else(|_| panic!("{l}"))
    }).collect()
}

/// The lines of `step`'s JSON.
fn lines_of(step: &serde_json::Value) -> Vec<u64> { step["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64().unwrap()).collect() }

/// The number was right, and two lines changed it: the answer is the first of them, and not the line that made what the assert saw.
#[test]
fn the_first_line_that_changed_a_right_number_is_the_answer() {
    let Some((run, steps)) = alone("drifted", Build::Debug) else { return };
    let (text, first, second) = (run.text.join("\n"), marker_line("DRIFTED"), marker_line("DRIFTEDON"));
    let [step] = steps.as_slice() else { panic!("one step:\n{text}") };
    assert_eq!((step["value"].as_str(), step["inputs"][0]["value"].as_str(), step["inputs"][0]["expected"].as_bool()), (Some("14"), Some("12"), Some(true)), "{step}");
    let said = format!("retrace:   14 was computed from 12, the value the assert expected, at {}:{first}", step["lines"][0]["file"].as_str().unwrap());
    assert_eq!(run.text.iter().filter(|l| **l == said).count(), 1, "{said}:\n{text}");
    assert_eq!(lines_of(step), [first, second], "{step}");
}

/// The assert expected 4, the number is 6 and was a 4 two steps before: by chance, since what it came from in between was neither.
fn counted(build: Build) {
    let Some((run, steps)) = alone("counted 6", build) else { return };
    let text = run.text.join("\n");
    let made: Vec<(&str, &str)> = steps.iter().filter(|s| s["kind"] == "computed").map(|s| (s["value"].as_str().unwrap(), s["inputs"][0]["value"].as_str().unwrap())).collect();
    assert_eq!(made, [("6", "5"), ("5", "4"), ("4", "3"), ("3", "2"), ("2", "1"), ("1", "0")], "{text}");
    assert!(steps.iter().filter(|s| s["kind"] == "computed").all(|s| lines_of(s) == [marker_line("COUNTED")] && s["inputs"][0]["expected"] == false), "{steps:?}");
    assert!(!text.contains("the value the assert expected"), "{text}");
    assert_eq!((steps.last().unwrap()["kind"].as_str(), steps.last().unwrap()["value"].as_str()), (Some("constant"), Some("0")), "{text}");
}
#[test] fn a_number_that_equals_the_expected_one_further_back_is_not_called_it_in_the_debug_build() { counted(Build::Debug); }
#[test] fn a_number_that_equals_the_expected_one_further_back_is_not_called_it_in_the_optimised_build() { counted(Build::Optimised); }

/// An `explain` says at most 8 times that a number was computed.
#[test]
fn a_number_computed_more_often_than_the_limit_stops_and_says_so() {
    let Some((run, steps)) = alone("counted 10", Build::Debug) else { return };
    assert_eq!(steps.iter().map(|s| (s["kind"].as_str().unwrap(), s["value"].as_str().unwrap())).collect::<Vec<_>>(), ["10", "9", "8", "7", "6", "5", "4", "3"].map(|v| ("computed", v)), "{}", run.text.join("\n"));
    assert_eq!(stopped(run), "it was computed more than 8 times");
}

/// A mask that clears nothing is no step: the answer goes on, without a word of it, to what the number was.
fn masked(build: Build) {
    let Some((run, steps)) = alone("masked 3", build) else { return };
    let text = run.text.join("\n");
    let [step] = steps.as_slice() else { panic!("one step:\n{text}") };
    assert_eq!((step["kind"].as_str(), step["value"].as_str(), step["function"].as_str()), (Some("constant"), Some("201"), Some("crosschase::alone")), "{step}");
    // The mask reads two bytes of the number, and the store of all eight could have been one of two fields: the optimised build's says so.
    assert_eq!(shared_lines(&run.text), if build == Build::Debug { vec![] } else { vec![8] }, "{text}");
    // What `explain` says of each copy, as it always did, and of the constant; nothing of the mask.
    let of_a_copy = ["  left ", "  copied by ", "  last write: ", "    computed in ", "    called from ", "    value after: ", "  ask: "];
    let of_the_operand = run.text.iter().skip_while(|l| !l.starts_with("retrace:   left is ")).map(|l| l.strip_prefix("retrace: ").unwrap());
    let said: Vec<&str> = of_the_operand.filter(|l| !of_a_copy.iter().any(|c| l.starts_with(c)) && !l.contains("what is beside it")).collect();
    assert!(matches!(said.as_slice(), [constant, at] if *constant == "  201 is a constant in the code of crosschase::alone" && at.starts_with("    in crosschase::alone on thread 0, (")), "{said:?}\n{text}");
    assert_eq!(run.json["panics"][0]["operand"]["origin"]["last_write"]["line"].as_u64(), Some(marker_line("MASKEDWRONG")), "{text}");
}
#[test] fn a_step_that_changes_nothing_says_nothing_in_the_debug_build() { masked(Build::Debug); }
#[test] fn a_step_that_changes_nothing_says_nothing_in_the_optimised_build() { masked(Build::Optimised); }

/// The steps that say nothing are counted all the same. Each stores the word that the number is in with the number unchanged, and is not named.
#[test]
fn a_number_handed_on_more_often_than_the_limit_stops_and_says_so() {
    let Some((run, steps)) = alone("masked 66", Build::Optimised) else { return };
    assert!(steps.is_empty(), "{steps:?}");
    assert_eq!(stopped(run), "it was copied more than 64 times");
    assert_eq!(run.text.iter().filter(|l| l.starts_with("retrace:   last write: ")).count(), 1, "the last of them:\n{}", run.text.join("\n"));
    // 60 times are within it.
    let Some((_, steps)) = alone("masked 60", Build::Optimised) else { return };
    assert_eq!(steps.iter().map(|s| (s["kind"].as_str(), s["value"].as_str())).collect::<Vec<_>>(), [(Some("constant"), Some("201"))]);
}

/// 201 is written as the lower half of a 64-bit number, then the upper half, and then 1 is added to it. The last write to the eight bytes that the sum read is
/// the upper half's, which did not write the 201 when it is 0: the lower half's did.
fn halves(build: Build) {
    let Some((run, steps)) = alone("halves 0", build) else { return };
    let text = run.text.join("\n");
    let [sum, constant] = steps.as_slice() else { panic!("two steps:\n{text}") };
    assert_eq!((sum["value"].as_str(), sum["inputs"][0]["value"].as_str(), lines_of(sum)), (Some("202"), Some("201"), vec![marker_line("COUNTED")]), "{sum}");
    assert_eq!((constant["kind"].as_str(), constant["value"].as_str(), constant["function"].as_str()), (Some("constant"), Some("201"), Some("crosschase::halves")), "{text}");
    assert_eq!(run.json["panics"][0]["operand"]["origin"]["last_write"]["line"].as_u64(), Some(marker_line("LOWER")), "{text}");
    assert!(!text.contains(&format!("crosschase.rs:{} ", marker_line("UPPER"))), "{text}");
    // The optimised build writes both halves with one instruction.
    assert_eq!(shared_lines(&run.text), if build == Build::Debug { vec![] } else { vec![8] }, "{text}");
}
#[test] fn a_number_written_in_halves_is_its_lower_halfs_in_the_optimised_build() { halves(Build::Optimised); }

/// The chase of a sum's 64-bit number ends where the last write to it wrote only its upper half. That write and the last one to the lower half, which is LOWER's,
/// are named, whatever the halves hold. Returns the last write.
fn in_halves(run: &'static Run, sum: &serde_json::Value, of: &str) -> &'static serde_json::Value {
    let text = run.text.join("\n");
    assert_eq!((sum["inputs"][0]["value"].as_str(), lines_of(sum)), (Some(of), vec![marker_line("COUNTED")]), "{sum}");
    assert_eq!(stopped(run), "it was written in parts");
    let last = &run.json["panics"][0]["operand"]["origin"]["last_write"];
    assert_eq!((&last["part"], &last["rest"]["part"]), (&serde_json::json!({ "bytes": [4, 5, 6, 7], "of": 8 }), &serde_json::json!({ "bytes": [0, 1, 2, 3], "of": 8 })), "{last}");
    assert_eq!(last["rest"]["line"].as_u64(), Some(marker_line("LOWER")), "{last}");
    let at = run.text.iter().position(|l| l.starts_with("retrace:   last write: ") && l.ends_with(", to the high 4 of the 8 bytes of the number")).unwrap_or_else(|| panic!("{text}"));
    let rest = &run.text[at + 1];
    assert!(rest.starts_with("retrace:     the low 4 bytes were last written by crosschase::halves at ") && rest.contains(&format!("crosschase.rs:{} ", marker_line("LOWER"))), "{text}");
    last
}

#[test]
fn a_number_written_in_halves_names_the_store_of_each_in_the_debug_build() {
    for (mode, sum, of) in [("halves 0", "202", "201"), ("halves 1", "4294967498", "4294967497")] {
        let Some((run, steps)) = alone(mode, Build::Debug) else { return };
        let [step] = steps.as_slice() else { panic!("one step:\n{}", run.text.join("\n")) };
        assert_eq!(step["value"].as_str(), Some(sum), "{step}");
        assert_eq!(in_halves(run, step, of)["line"].as_u64(), Some(marker_line("UPPER")), "{mode}:\n{}", run.text.join("\n"));
    }
}

/// The same with the upper half read from a pipe: the last write to the number is a system call's.
fn halfread(build: Build) {
    let Some((run, steps)) = alone("halfread", build) else { return };
    let [step] = steps.as_slice() else { panic!("one step:\n{}", run.text.join("\n")) };
    let last = in_halves(run, step, "201");
    assert_eq!((last["kind"].as_str(), last["syscall"]["name"].as_str()), (Some("syscall"), Some("read")), "{last}");
    // The optimised build wrote both halves with one instruction before the read, and which of the two lines is that one's isn't known.
    let said = run.text.iter().filter(|l| l.contains("what is beside it")).count();
    assert_eq!(said, usize::from(build == Build::Optimised), "{}", run.text.join("\n"));
}
#[test] fn a_number_half_read_names_the_read_and_the_store_in_the_debug_build() { halfread(Build::Debug); }
#[test] fn a_number_half_read_names_the_read_and_the_store_in_the_optimised_build() { halfread(Build::Optimised); }

/// The one step of `mode`: its value, its one input, whether that was expected, what the text says after those, and its lines by their markers.
fn one_step(mode: &str, build: Build, want: (&str, &str, bool, &str), at: &str, markers: &[&str]) {
    let Some((run, steps)) = alone(mode, build) else { return };
    let text = run.text.join("\n");
    let step = &steps[0];
    assert_eq!((step["kind"].as_str(), step["inputs"].as_array().map(Vec::len)), (Some("computed"), Some(1)), "{text}");
    assert_eq!((step["value"].as_str(), step["inputs"][0]["value"].as_str(), &step["inputs"][0]["expected"]), (Some(want.0), Some(want.1), &serde_json::json!(want.2)), "{step}");
    let said = format!("retrace:   {} was computed from {}{}{} at {}:{}", want.0, want.1, if want.2 { ", the value the assert expected," } else { "" }, want.3, step["lines"][0]["file"].as_str().unwrap(), marker_line(at));
    assert_eq!(run.text.iter().filter(|l| **l == said).count(), 1, "{said}:\n{text}");
    assert_eq!(lines_of(step), markers.iter().map(|m| marker_line(m)).collect::<Vec<_>>(), "{step}");
    if want.2 { assert_eq!(steps.len(), 1, "nothing is followed past the number that was right:\n{text}"); }
}

/// The number was right, was made wrong, and was then masked, which changed nothing: what the assert expected is still what the masked number is compared with.
#[test]
fn a_right_number_is_known_through_a_step_that_changes_nothing() { one_step("quietly", Build::Debug, ("13", "12", true, ""), "COUNTED", &["COUNTED"]); }

/// As `drifted`, with the right number a constant of the code and nothing in memory.
#[test]
fn the_first_line_that_changed_a_right_constant_is_the_answer() { one_step("straight", Build::Debug, ("14", "12", true, ""), "DRIFTED", &["DRIFTED", "DRIFTEDON"]); }

/// The 15 that is added to the 0 is made of the program's data on another line, which holds the value the assert saw and did not change the number.
#[test]
fn a_line_that_made_what_was_added_is_not_named() { one_step("beside", Build::Debug, ("15", "0", true, " and constants in the code,"), "ADDED", &["ADDED"]); }

/// An entry of a table of the program's data, found by an index from memory: the entry is what the sum was made of, at the line of the sum, and what chose it is said with it
/// and followed. The line that calculated the index is not the value's.
fn indexed(mode: &str, build: Build) {
    let Some((run, steps)) = alone(mode, build) else { return };
    let text = run.text.join("\n");
    let [step, index] = steps.as_slice() else { panic!("two steps:\n{text}") };
    let [entry] = step["inputs"].as_array().unwrap().as_slice() else { panic!("one input: {step}") };
    let [by] = entry["chosen_by"].as_array().unwrap().as_slice() else { panic!("one index: {step}") };
    assert_eq!((step["value"].as_str(), entry["value"].as_str(), &entry["table"], by["value"].as_str()), (Some("202"), Some("201"), &serde_json::json!(true), Some("1")), "{step}");
    assert_eq!(lines_of(step), [marker_line("ENTRYADDED")], "{step}");
    let (from, at) = ("retrace:   202 was computed from 201, an entry of a table in the code of crosschase::indexed, chosen by 1 (8 bytes at 0x", format!("crosschase.rs:{}", marker_line("ENTRYADDED")));
    assert_eq!(run.text.iter().filter(|l| l.starts_with(from) && l.ends_with(&at)).count(), 1, "{text}");
    assert_eq!((index["kind"].as_str(), index["value"].as_str(), index["function"].as_str()), (Some("constant"), Some("1"), Some("crosschase::alone")), "the index is followed: {index}");
}
#[test] fn a_number_by_an_index_is_followed_to_the_index_in_the_debug_build() { indexed("indexed", Build::Debug); }
#[test] fn a_number_by_an_index_is_followed_to_the_index_in_the_optimised_build() { indexed("indexed", Build::Optimised); }
/// The index is held in a register through more instructions than a window has, which only the trace of the entry's address needs.
#[test] fn an_index_held_for_long_is_followed() { indexed("farindex 5000", Build::Optimised); }

/// Of a number of the program's data and one of the code's, both are listed, in the order they were read.
#[test]
fn a_product_of_constants_lists_them() {
    let Some((run, steps)) = alone("scaled", Build::Debug) else { return };
    let text = run.text.join("\n");
    let [step] = steps.as_slice() else { panic!("one step:\n{text}") };
    assert_eq!((step["value"].as_str(), lines_of(step)), (Some("15"), vec![marker_line("SCALED")]), "{step}");
    let inputs: Vec<_> = step["inputs"].as_array().unwrap().iter().map(|i| (i["value"].as_str().unwrap(), i["constant"] == true, i["function"].as_str().unwrap())).collect();
    assert_eq!(inputs, [("5", true, "crosschase::scaled"), ("3", true, "crosschase::scaled")], "{step}");
}

/// An entry of a table that the program wrote is no constant: the number is followed to the store.
fn tallied(build: Build) {
    let Some((run, steps)) = alone("tallied", build) else { return };
    let text = run.text.join("\n");
    let sum = &steps[0];
    assert_eq!((sum["value"].as_str(), sum["inputs"][0]["value"].as_str(), lines_of(sum)), (Some("201"), Some("200"), vec![marker_line("TALLIEDADDED")]), "{sum}");
    assert!(sum["inputs"][0]["address"].is_string(), "{sum}");
    // The store is the standard library's in the debug build, which the program's line called.
    let store = run.text.iter().filter(|l| l.contains(" crosschase::tally at ") && l.contains(&format!("crosschase.rs:{}", marker_line("TALLIED")))).count();
    assert_eq!(store, 1, "{text}");
}
#[test] fn an_entry_that_was_written_is_followed_to_its_store_in_the_debug_build() { tallied(Build::Debug); }
#[test] fn an_entry_that_was_written_is_followed_to_its_store_in_the_optimised_build() { tallied(Build::Optimised); }

/// The last write is an instruction whose store `explain` cannot read: its line is named, and the chase stops there. The JSON says why, and the text does not, as
/// everywhere that the last write's line is the answer.
#[test]
fn a_number_written_by_an_atomic_addition_names_it_and_stops() {
    let Some((run, steps)) = alone("adding", Build::Debug) else { return };
    let text = run.text.join("\n");
    assert_eq!((steps.len(), run.json["panics"][0]["operand"]["origin"]["stopped"].as_str()), (1, Some("the write is not a store retrace decodes")), "{text}");
    assert_eq!(run.text.iter().filter(|l| l.contains(" crosschase::adding at ") && l.ends_with(&format!("crosschase.rs:{}", marker_line("ADDING")))).count(), 1, "{text}");
}

/// The number's address was in memory, so it is not the code's to say what it is an address of: no constant and no table, though nothing wrote it.
#[test]
fn a_number_behind_a_pointer_is_not_called_a_constant() {
    let Some((run, steps)) = alone("pointed", Build::Debug) else { return };
    let text = run.text.join("\n");
    let [sum] = steps.as_slice() else { panic!("one step:\n{text}") };
    assert!(sum["value"] == "202" && sum["inputs"][0]["value"] == "201" && sum["inputs"][0]["address"].is_string(), "{sum}");
    assert_eq!(run.text.iter().filter(|l| *l == "retrace:   no earlier write to it: it holds what it held when the program started").count(), 1, "{text}");
}

/// The sum is the upper half of a register when it is returned and stored, in both builds, and no instruction left it alone in one for the store: the last
/// to compute puts the two halves together, and the lines of the sum are the program's.
fn paired(build: Build) {
    let Some((run, steps)) = alone("paired", build) else { return };
    let text = run.text.join("\n");
    let [sum] = steps.as_slice() else { panic!("one step:\n{text}") };
    let mut from: Vec<&str> = sum["inputs"].as_array().unwrap().iter().map(|i| i["value"].as_str().unwrap()).collect();
    from.sort_unstable();
    assert_eq!((sum["value"].as_str(), from, lines_of(sum)), (Some("25"), vec!["20", "5"], vec![marker_line("PAIRED")]), "{sum}");
    let form = if build == Build::Debug { "computed in 4 bytes from" } else { "computed from" };
    let said = format!("retrace:   25 was {form} 2 values at {}:{}:", sum["lines"][0]["file"].as_str().unwrap(), marker_line("PAIRED"));
    assert_eq!(run.text.iter().filter(|l| **l == said).count(), 1, "{said}:\n{text}");
}
#[test] fn a_sum_in_the_upper_half_of_a_register_is_followed_in_the_debug_build() { paired(Build::Debug); }
#[test] fn a_sum_in_the_upper_half_of_a_register_is_followed_in_the_optimised_build() { paired(Build::Optimised); }

/// What the sum was computed from came through a pipe that the program itself wrote: it goes on to the store of what was written.
#[test]
fn a_number_from_the_programs_own_pipe_is_followed_to_its_store() {
    let Some((run, steps)) = alone("sent", Build::Debug) else { return };
    let text = run.text.join("\n");
    let [sum, constant] = steps.as_slice() else { panic!("two steps:\n{text}") };
    assert_eq!((sum["value"].as_str(), sum["inputs"][0]["value"].as_str(), constant["kind"].as_str(), constant["value"].as_str()), (Some("202"), Some("201"), Some("constant"), Some("201")), "{text}");
    assert_eq!(run.text.iter().filter(|l| l.starts_with("retrace:   received from write (4) on thread 0, (")).count(), 1, "{text}");
    assert_eq!(run.json["panics"][0]["operand"]["origin"]["last_write"]["line"].as_u64(), Some(marker_line("SENT")), "{text}");
}

/// A function of the system's, in a page that no instruction ran in before, runs between the number and the sum: what ran there is read after it ran.
#[test]
fn a_number_is_followed_past_the_first_run_of_a_systems_function() { one_step("fresh", Build::Debug, ("13", "12", true, ""), "COUNTED", &["COUNTED"]); }

/// Half of the number is the program's data and half was written: it is no constant, and no one store wrote it.
#[test]
fn a_number_written_in_part_is_not_called_a_constant() {
    let Some((run, steps)) = alone("split", Build::Debug) else { return };
    let text = run.text.join("\n");
    let [sum] = steps.as_slice() else { panic!("one step:\n{text}") };
    assert!(sum["value"] == "4294967498" && sum["inputs"][0]["value"] == "4294967497" && sum["inputs"][0]["address"].is_string(), "{sum}");
    stopped(run);
}

/// A sum of ten numbers on ten lines: the text lists eight of them and says how many more there are, the JSON lists all; and the step has the last four lines.
#[test]
fn a_long_sum_lists_its_first_numbers_and_its_last_lines() {
    let Some((run, steps)) = alone("summed", Build::Debug) else { return };
    let text = run.text.join("\n");
    let [step] = steps.as_slice() else { panic!("one step:\n{text}") };
    let numbers = ["1", "20", "300", "4000", "50000", "6", "70", "800", "9000", "10000"];
    assert_eq!(step["inputs"].as_array().unwrap().iter().map(|i| i["value"].as_str().unwrap()).collect::<Vec<_>>(), numbers, "{step}");
    let said = format!("retrace:   74197 was computed from 10 values at {}:{}:", step["lines"][3]["file"].as_str().unwrap(), marker_line("SUMMED10"));
    let at = run.text.iter().position(|l| *l == said).unwrap_or_else(|| panic!("{said}:\n{text}"));
    for (i, n) in numbers[..8].iter().enumerate() { assert!(run.text[at + 1 + i].starts_with(&format!("retrace:     {n} (8 bytes at 0x")), "{text}"); }
    assert_eq!(run.text[at + 9], "retrace:     and 2 more", "{text}");
    assert!(run.text[at + 10].starts_with("retrace:     in crosschase::summed on thread 0, ("), "{text}");
    assert_eq!(lines_of(step), ["SUMMED7", "SUMMED8", "SUMMED9", "SUMMED10"].map(marker_line), "{step}");
}

/// The optimised build adds them in SIMD registers, which is not followed: the chase says so, at the line.
#[test]
fn a_sum_in_simd_registers_stops_and_says_so() {
    let Some((run, steps)) = alone("summed", Build::Optimised) else { return };
    assert!(steps.is_empty(), "{steps:?}");
    let at = &run.json["panics"][0]["operand"]["origin"]["stopped_at"];
    assert!(is_fixture(at) && at["function"] == "crosschase::summed", "{at}");
    assert_eq!(stopped(run), format!("it came from an instruction retrace does not follow, near {}:{}", at["file"].as_str().unwrap(), at["line"]));
    assert_eq!(at["line"].as_u64(), Some(marker_line("SUMMED10")), "{at}");
}

/// 20,000 instructions run between the line that computed the number and the store of it, all that time in a register: more than one window holds, so the
/// window is made longer until it has the line.
#[test]
fn a_number_held_in_a_register_for_long_is_followed_to_its_line() {
    let Some((run, steps)) = alone("far 5000", Build::Optimised) else { return };
    let text = run.text.join("\n");
    let [step] = steps.as_slice() else { panic!("one step:\n{text}") };
    assert_eq!((step["value"].as_str(), step["inputs"][0]["value"].as_str(), lines_of(step)), (Some("7"), Some("1"), vec![marker_line("FAR")]), "{step}");
}

/// The same with 80,000 and 140,000 of them, which the longest window, of 524,288, still holds.
#[test]
fn a_number_held_in_a_register_for_longer_is_followed_to_its_line() {
    for mode in ["far 20000", "far 35000"] {
        let Some((run, steps)) = alone(mode, Build::Optimised) else { return };
        let text = run.text.join("\n");
        let [step] = steps.as_slice() else { panic!("one step:\n{text}") };
        assert_eq!((step["value"].as_str(), step["inputs"][0]["value"].as_str(), lines_of(step)), (Some("7"), Some("1"), vec![marker_line("FAR")]), "{step}");
    }
}

/// With a million of them, more than the longest window holds: it stops, and says why.
#[test]
fn a_number_held_in_a_register_for_too_long_stops_and_says_so() {
    let Some((run, steps)) = alone("far 250000", Build::Optimised) else { return };
    assert!(steps.is_empty(), "{steps:?}");
    assert!(stopped(run).starts_with("too far into the run (") && stopped(run).ends_with(" instructions)"), "{}", stopped(run));
}

/// A budget that runs out between two searches stops the chase with a line saying so, wherever the second search is made. Each row finds the budget
/// that just gets as far as the step before, so that nothing is left for the search after it.
///
/// Here the search is the one made at a relay: the front server only sent on what the back server sent, so the chase into it has to ask again.
#[test]
fn a_budget_spent_at_a_relay_in_another_program_stops_the_chase_there() {
    if !lldb_runs() { return util::announce("SKIPPED crosschase a_budget_spent_at_a_relay: lldb did not run. This gate did NOT run."); }
    let (_dir, root, _kids) = record("sibling", Build::Debug, true, "spent-relay");
    let root = root.to_str().unwrap();
    let text = util::explain_under(root, util::budgets_around(root, "retrace:   in that recording: sent by ").1);
    let at = text.iter().position(|l| l.starts_with("retrace:   in that recording: sent by ")).unwrap();
    assert!(text[at + 1].starts_with(util::TOO_FAR_LINE), "{}", text.join("\n"));
}

/// Here it is the search for what stood where the sign of a number was read, made before the chase crosses.
#[test]
fn a_budget_spent_at_the_sign_of_a_number_stops_the_chase_there() {
    if !lldb_runs() { return util::announce("SKIPPED crosschase a_budget_spent_at_the_sign: lldb did not run. This gate did NOT run."); }
    let (_dir, root, _kids) = record("negative", Build::Optimised, true, "spent-sign");
    let root = root.to_str().unwrap();
    let text = util::explain_under(root, util::budgets_around(root, "retrace:   it came from another program over ").1);
    let at = text.iter().position(|l| l.starts_with("retrace:   it came from another program over ")).unwrap();
    assert!(text[at + 1].starts_with(util::TOO_FAR_LINE), "{}", text.join("\n"));
    assert!(!text.iter().any(|l| l.starts_with("retrace:   in that recording")), "{}", text.join("\n"));
}

/// Here it is one of the searches that settle what a computed number was made from: an entry of a table that the program wrote.
#[test]
fn a_budget_spent_settling_what_a_number_was_made_from_stops_the_chase_there() {
    if !lldb_runs() { return util::announce("SKIPPED crosschase a_budget_spent_settling: lldb did not run. This gate did NOT run."); }
    let (_dir, root, _kids) = record("tallied", Build::Debug, false, "spent-settle");
    let root = root.to_str().unwrap();
    let said = "retrace:   201 was computed from 200 at ";
    let text = util::explain_under(root, util::budgets_around(root, said).0);
    assert!(!text.iter().any(|l| l.starts_with(said)), "{}", text.join("\n"));
    let at = text.iter().position(|l| l.starts_with("retrace:   last write: ")).expect("the store of the number");
    assert_eq!(text.iter().skip(at).filter(|l| l.starts_with(util::TOO_FAR_LINE)).count(), 1, "{}", text.join("\n"));
}

/// The children are summarised, which can take half of the time, only after the lines that do not need them: a child's recording that appears once
/// the panic's lines are out is still listed.
#[test]
fn the_panics_lines_come_before_the_children_are_summarised() {
    use std::io::BufRead;
    if !lldb_runs() { return util::announce("SKIPPED crosschase the_panics_lines_come_before_the_children: lldb did not run. This gate did NOT run."); }
    let (dir, root, kids) = record("far 5000", Build::Optimised, false, "latechild");
    assert!(kids.is_empty(), "{kids:?}");
    let mut c = std::process::Command::new(util::bin());
    c.args(["debug", root.to_str().unwrap(), "--script", "explain"]).env_clear().stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::inherit());
    let mut child = c.spawn().expect("spawn");
    let mut said = Vec::new();
    for l in std::io::BufReader::new(child.stdout.take().unwrap()).lines() {
        let l = l.unwrap();
        if l.starts_with("retrace:   in ") && said.iter().all(|s: &String| !s.starts_with("retrace:   in ")) {
            std::fs::copy(&root, dir.join("t.bin.child-99999.retrace")).unwrap();
        }
        said.push(l);
    }
    assert!(child.wait().unwrap().success(), "{said:?}");
    assert!(said.iter().any(|l| l.starts_with("retrace: child 99999 ")), "{}", said.join("\n"));
}
