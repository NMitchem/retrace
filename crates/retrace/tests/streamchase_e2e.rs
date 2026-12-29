//! M65 D9: `last-write` and `explain` follow a byte across a connection. A byte a `recv`, `read` or socket-pair read
//! wrote used to end at the read ("the system call wrote it"); when the stream is inside the program it now names the
//! send that wrote it, with the sender's file and line, and goes on to the store that filled the send buffer. A byte
//! from a peer outside the program says so and stops. `explain` crosses the connection as a hop, and stops where the
//! sent bytes were computed. The fixtures are `stream_dyn` (C) and `tcpchase` (Rust); each row finds the lines it
//! asserts on by their marker text in the fixture's source. Every run, recordings included, is bounded, so a regression fails, not hangs.
//! M66: a byte that came from another program says over which connection, at which offset of what that program sent, and in which recording
//! (`outside_dyn`, whose peers are `tcp_peer_dyn`, run under `--children` so the peer is recorded as a program of its own): the root's or a
//! child's, a sibling's, none when the peer was not recorded, and both when a connection's recording is held twice. The oracle is the recording's
//! own landmarks (`util::conns`): the addresses the recorder noted and the sum of the reads' returns, never the debugger's answer.
mod util;
use std::path::{Path, PathBuf};
use util::conns::{connections, show, Conn, ConnRead};

/// `record -o <fresh trace> <guest> <args>`, killed after 300 s, so a parking regression fails instead of hanging the gate.
fn record_b(guest: &str, args: &[&str]) -> (util::Bounded, std::path::PathBuf) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let trace = std::env::temp_dir().join(format!("retrace-chase-{}-{}.bin", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let mut argv = vec!["record", "-o", trace.to_str().unwrap(), guest];
    argv.extend_from_slice(args);
    (util::run_bounded(util::bin(), &argv, &[], 300), trace)
}

fn json_lines(s: &str) -> Vec<serde_json::Value> {
    s.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l}"))).collect()
}

fn debug(trace: &str, args: &[&str]) -> (i32, String, String) {
    let mut a = vec!["debug", trace];
    a.extend_from_slice(args);
    let r = util::run_bounded(util::bin(), &a, &[], 300);
    println!("--- retrace {a:?}\n{}", String::from_utf8_lossy(&r.stdout));
    (r.code.unwrap_or(-1), String::from_utf8_lossy(&r.stdout).into_owned(), r.stderr)
}

fn script(trace: &Path, script: &str, json: bool) -> (String, serde_json::Value) {
    let mut args = vec![];
    if json { args.push("--json"); }
    args.extend(["--script", script]);
    let (code, out, err) = debug(trace.to_str().unwrap(), &args);
    assert_eq!(code, 0, "{err}\n{out}");
    let last = if json { json_lines(&out).pop().unwrap() } else { serde_json::Value::Null };
    (out, last)
}

fn source_line(file: &str, marker: &str) -> u64 {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest").join(file);
    let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    1 + src.lines().position(|l| l.contains(marker)).unwrap_or_else(|| panic!("{marker} not in {file}")) as u64
}

/// Record `stream_dyn <args>` and return its trace and the buffer address its reader printed.
fn stream(args: &[&str]) -> (std::path::PathBuf, u64) {
    let (rec, trace) = record_b(retrace_guest::STREAM_DYN, args);
    assert_eq!(rec.code, Some(0), "record {args:?}: {}\n{}", rec.stderr, String::from_utf8_lossy(&rec.stdout));
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    let hex = out.lines().find_map(|l| l.strip_prefix("buf=0x")).unwrap_or_else(|| panic!("no buf= line:\n{out}"));
    (trace, u64::from_str_radix(hex.trim(), 16).unwrap())
}

const SRC: &str = "c/stream_dyn.c";

/// The byte at buf+4: asked of `last-write`, in JSON and in text.
fn crosses(args: &[&str], send_marker: &str, send_name: &str) {
    let (trace, buf) = stream(args);
    let ask = format!("last-write {:#x} 1", buf + 4);
    let (_, o) = script(&trace, &ask, true);
    assert_eq!(o["found"], true, "{o}");
    assert_eq!(o["kind"], "received", "{o}");
    assert_eq!(o["sent"]["syscall"]["name"], send_name, "{o}");
    assert_eq!(o["sent"]["thread"], 1, "the writer thread: {o}");
    assert!(o["sent"]["file"].as_str().unwrap().ends_with("stream_dyn.c"), "{o}");
    assert_eq!(o["sent"]["line"].as_u64(), Some(source_line(SRC, send_marker)), "the send's line: {o}");
    assert_eq!(o["sender_last_write"]["found"], true, "{o}");
    assert_eq!(o["sender_last_write"]["kind"], "store", "{o}");
    assert_eq!(o["sender_last_write"]["line"].as_u64(), Some(source_line(SRC, "/* STORE */")), "the store's line: {o}");
    assert_eq!(o["sender_last_write"]["thread"], 1, "{o}");
    // The top level is still the read: its thread and its position.
    assert_eq!(o["thread"], 0, "{o}");
    assert_eq!(o["syscall"]["number"], 3, "the read: {o}");
    // The text form says it too, in the order read, send, store.
    let (text, _) = script(&trace, &ask, false);
    let at = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("{needle:?} not in:\n{text}"));
    let read = at("last write to ");
    let sent = at(&format!("received from {send_name} ("));
    let store = text[sent..].find("store at ").map(|i| i + sent).unwrap_or_else(|| panic!("no store line:\n{text}"));
    assert!(read < sent && sent < store, "{text}");
    assert!(text.contains(&format!("stream_dyn.c:{}", source_line(SRC, send_marker))), "{text}");
    assert!(text.contains(&format!("stream_dyn.c:{}", source_line(SRC, "/* STORE */"))), "{text}");
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn a_byte_from_a_tcp_peer_names_the_send_and_the_store() { crosses(&["tcp"], "/* SEND */", "sendto"); }

/// The guide says the cursor moves to the write, so a second `last-write` finds the one before. For a received byte
/// the write is the read's: `where` shows the JSON's `position` and the reading thread, not wherever the search
/// for the sender's store left the cursor.
#[test]
fn a_received_last_write_leaves_the_cursor_at_the_read() {
    let (trace, buf) = stream(&["tcp"]);
    let (text, w) = script(&trace, &format!("last-write {:#x} 1; where", buf + 4), true);
    let rows = json_lines(&text);
    let lw = &rows[rows.len() - 2];
    assert_eq!(lw["kind"], "received", "{text}");
    assert_eq!(w["position"], lw["position"], "where after last-write:\n{text}");
    assert_eq!(w["thread"], lw["thread"], "where after last-write:\n{text}");
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn a_socket_pair_does_the_same() { crosses(&["pair"], "/* SEND */", "sendto"); }

#[test]
fn a_pipe_does_the_same() { crosses(&["pipe"], "/* SENDP */", "write"); }

/// A byte read from a connection the program accepted from another process stops at the read, and says where it came from: `kind` stays
/// `syscall`, and the other program, which this run did not record, is named as not recorded. The connection and the offset are the
/// recording's own (`util::conns`), so the row asserts what they are, not that they are there.
#[test]
fn a_byte_from_outside_says_so() {
    let (trace, buf) = stream(&["outside", retrace_guest::TCP_PEER_DYN]);
    let c = &connections(&trace)[0];
    let ask = format!("last-write {:#x} 1", buf + 4);
    let (_, o) = script(&trace, &ask, true);
    assert_eq!(o["found"], true, "{o}");
    assert_eq!(o["kind"], "syscall", "{o}");
    let r = &o["received"];
    assert_eq!(r["outside"], true, "{o}");
    assert_eq!(r["fd"], c.fd, "{o}");
    assert_eq!(r["conn"]["local"], show(&c.conn.local), "{o}");
    assert_eq!(r["conn"]["peer"], show(&c.conn.peer), "{o}");
    assert_eq!(r["offset"], 4, "the byte at buf+4 is the fifth the peer sent: {o}");
    assert!(r["recording"].is_null() && r.get("candidates").is_none(), "{o}");
    assert!(o.get("sent").is_none() && o.get("sender_last_write").is_none(), "{o}");
    let (text, _) = script(&trace, &ask, false);
    assert!(text.lines().any(|l| l == format!("it came from another program over {} <-> {}, byte 4 of what it sent; that program was not recorded",
        show(&c.conn.local), show(&c.conn.peer))), "{text}");
    let _ = std::fs::remove_file(&trace);
}

/// A send larger than the connection holds parks and moves in pieces: a byte in the last call's remainder, and one
/// in the piece written before the park, both name the send and their own store.
#[test]
fn a_byte_written_in_pieces_names_its_send() {
    let (trace, buf) = stream(&["bigtcp"]);
    for (off, marker) in [(280000u64, "/* STOREB */"), (100000, "/* STOREB2 */")] {
        let (_, o) = script(&trace, &format!("last-write {:#x} 1", buf + off), true);
        assert_eq!(o["kind"], "received", "byte {off}: {o}");
        assert_eq!(o["sent"]["line"].as_u64(), Some(source_line(SRC, "/* SENDB */")), "byte {off}: {o}");
        assert_eq!(o["sender_last_write"]["kind"], "store", "byte {off}: {o}");
        assert_eq!(o["sender_last_write"]["line"].as_u64(), Some(source_line(SRC, marker)), "byte {off}: {o}");
    }
    let _ = std::fs::remove_file(&trace);
}

/// Bytes relayed by a thread that received them and sent the same buffer on: the report names the relay's send and,
/// one level down, the first send. The nested report is the relay read's own (its thread and position), and has no
/// `sender_last_write` of its own: following further is `explain`'s.
#[test]
fn a_relayed_byte_names_both_sends() {
    let (trace, buf) = stream(&["relay"]);
    let (_, o) = script(&trace, &format!("last-write {:#x} 1", buf + 4), true);
    assert_eq!(o["kind"], "received", "{o}");
    assert_eq!(o["sent"]["line"].as_u64(), Some(source_line(SRC, "/* SENDR */")), "B's send: {o}");
    let nested = &o["sender_last_write"];
    assert_eq!(nested["kind"], "received", "{o}");
    assert_eq!(nested["sent"]["line"].as_u64(), Some(source_line(SRC, "/* SEND */")), "A's send: {o}");
    assert!(nested.get("sender_last_write").is_none(), "one level only: {o}");
    // The nested report is the relay read's: B's thread, a position at that read, before B's send.
    assert_eq!(nested["thread"], o["sent"]["thread"], "{o}");
    assert_ne!(nested["thread"], nested["sent"]["thread"], "not A's: {o}");
    assert!(nested["position"][0].as_u64().unwrap() < o["sent"]["position"][0].as_u64().unwrap(), "{o}");
    assert_eq!(nested["position"][1], 0, "{o}");
    assert_eq!(nested["syscall"]["number"], 3, "the relay's read: {o}");
    let _ = std::fs::remove_file(&trace);
}

/// A byte in a piece written before the sender waited reports the position of that wait: there the sender is
/// blocked in its send, another thread is current, and the sender's backtrace still names the send's line.
#[test]
fn a_piece_s_position_is_the_wait() {
    let (trace, buf) = stream(&["bigtcp"]);
    let (_, o) = script(&trace, &format!("last-write {:#x} 1", buf + 100000), true);
    let n = o["sent"]["position"][0].as_u64().unwrap();
    let (text, _) = script(&trace, &format!("goto {n} 0; threads"), false);
    assert!(text.contains("thread 1: Blocked(SockSend"), "{text}");
    assert!(text.lines().any(|l| l.starts_with("* thread 0")), "{text}");
    let (out, _) = script(&trace, &format!("goto {n} 0; bt 1"), true);
    let frames = &json_lines(&out)[1]["frames"];
    assert_eq!(frames[1]["line"].as_u64(), Some(source_line(SRC, "/* SENDB */")), "{frames}");
    let _ = std::fs::remove_file(&trace);
}

/// What `goto` shows at a reported `sent.position`: the sender's thread, just after its send returned. Its frame 0
/// is the send's stub and its caller's frame is the line `sent.line` names.
#[test]
fn the_sent_position_is_the_send() {
    let (trace, buf) = stream(&["tcp"]);
    let (_, o) = script(&trace, &format!("last-write {:#x} 1", buf + 4), true);
    let (n, k) = (o["sent"]["position"][0].as_u64().unwrap(), o["sent"]["position"][1].as_u64().unwrap());
    assert_eq!(k, 0, "{o}");
    let (out, _) = script(&trace, &format!("goto {n} {k}; bt"), true);
    let lines = json_lines(&out);
    assert_eq!(lines[0]["thread"], o["sent"]["thread"], "the sender's thread is current: {}", lines[0]);
    assert!(lines[0]["function"].as_str().unwrap().contains("sendto"), "just after the send call: {}", lines[0]);
    assert_eq!(lines[1]["frames"][1]["line"].as_u64(), o["sent"]["line"].as_u64(), "its caller is the sent line: {}", lines[1]);
    let _ = std::fs::remove_file(&trace);
}

/// A read on a file or the console is not a stream: `last-write` is unchanged, `kind` stays `syscall`, and no index
/// is built (its fields are absent).
#[test]
fn last_write_on_a_file_read_is_unchanged() {
    let out = Path::new(retrace_guest::BIGREAD);
    let (rec, trace) = record_b(out.to_str().unwrap(), &[]);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    let nm = std::process::Command::new("/usr/bin/nm").arg(retrace_guest::BIGREAD).output().expect("nm");
    let s = String::from_utf8_lossy(&nm.stdout).into_owned();
    let a = s.lines().find_map(|l| { let mut w = l.split_whitespace(); let a = w.next()?; (w.last() == Some("buf")).then(|| a.to_string()) })
        .unwrap_or_else(|| panic!("no buf in nm:\n{s}"));
    let (_, o) = script(&trace, &format!("continue; last-write 0x{}", a.trim_start_matches("0x")), true);
    assert_eq!(o["found"], true, "{o}");
    assert_eq!(o["kind"], "syscall", "{o}");
    for key in ["received", "sent", "sender_last_write"] { assert!(o.get(key).is_none(), "{key}: {o}"); }
    let _ = std::fs::remove_file(&trace);
}

// ---- explain ----

fn lldb_runs() -> bool {
    std::process::Command::new("/usr/bin/lldb").arg("--version").stdin(std::process::Stdio::null()).output().ok()
        .is_some_and(|o| o.status.success() && o.stdout.starts_with(b"lldb-"))
}

fn chase(mode: &str) -> Option<(std::path::PathBuf, serde_json::Value, String)> {
    if !lldb_runs() {
        util::announce(&format!("SKIPPED tcpchase {mode}: lldb did not run. This gate did NOT run."));
        return None;
    }
    let (rec, trace) = record_b(retrace_guest::TCPCHASE, &[mode]);
    assert_eq!(rec.code, Some(101), "record: {}\n{}", rec.stderr, String::from_utf8_lossy(&rec.stdout));
    let (_, o) = script(&trace, "explain", true);
    let (text, _) = script(&trace, "explain", false);
    Some((trace, o, text))
}

#[test]
fn explain_crosses_the_connection_to_a_copy() {
    let Some((trace, o, text)) = chase("copy") else { return };
    let op = &o["panics"][0]["operand"];
    let via = op["origin"]["via"].as_array().unwrap_or_else(|| panic!("no received hop: {o}"));
    assert_eq!(via.len(), 1, "{o}");
    assert_eq!(via[0]["last_write"]["kind"], "received", "{o}");
    assert_eq!(via[0]["last_write"]["sent"]["thread"], 1, "{o}");
    assert!(via[0]["last_write"]["sent"]["file"].as_str().unwrap().ends_with("tcpchase.rs"), "the send is the program's own line: {o}");
    // The server copied the field into its reply (the copy's own line), and the chase follows that copy back to the constant that set the field.
    let lw = &op["origin"]["last_write"];
    assert_eq!(lw["kind"], "store", "{o}");
    assert_eq!(lw["thread"], 1, "{o}");
    assert_eq!((lw["file"].as_str().unwrap().ends_with("tcpchase.rs"), lw["line"].as_u64()), (true, Some(source_line("rs/tcpchase.rs", "reply.field.to_le_bytes()"))), "{o}");
    is_the_fields_constant(&o, &text);
    assert!(text.lines().any(|l| l.starts_with("retrace:   received from sendto (133) on thread 1, (")), "{text}");
    // The client's own read is named first, then the crossing, then the server's lines.
    let at = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("{needle:?} not in:\n{text}"));
    assert!(at("left came from") < at("received from sendto") && at("received from sendto") < at("last write: "), "{text}");
    let _ = std::fs::remove_file(&trace);
}

/// The server's field was set from a constant in `serve_copy`, and the answer says so with the line that wrote it, FIELD: without optimisation the instruction that
/// makes the constant has that line. `computed` in the JSON has it too, and the text has a `computed at` line under the last write, which is the copy into `bytes` on the next line.
fn is_the_fields_constant(o: &serde_json::Value, text: &str) {
    let origin = &o["panics"][0]["operand"]["origin"];
    let computed = &origin["last_write"]["computed"];
    assert_eq!(computed["line"].as_u64(), Some(source_line("rs/tcpchase.rs", "// FIELD")), "{o}");
    assert!(computed["file"].as_str().is_some_and(|f| f.ends_with("tcpchase.rs")), "{o}");
    let made = format!("tcpchase.rs:{}", source_line("rs/tcpchase.rs", "// FIELD"));
    assert_eq!(text.lines().filter(|l| l.starts_with("retrace:     computed at ") && l.ends_with(&made)).count(), 1, "{made}:\n{text}");
    assert_eq!(text.lines().filter(|l| l.starts_with("retrace:     computed ")).count(), 1, "one computed line:\n{text}");
    let [step] = origin["steps"].as_array().unwrap().as_slice() else { panic!("one step: {o}") };
    let value = 0x1122_3344_5566_7788u64.to_string();
    assert_eq!((step["kind"].as_str(), step["value"].as_str(), step["function"].as_str()), (Some("constant"), Some(value.as_str()), Some("tcpchase::serve_copy")), "{o}");
    let field = source_line("rs/tcpchase.rs", "// FIELD");
    let lines: Vec<Option<u64>> = step["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64()).collect();
    assert_eq!(lines, [Some(field)], "{o}");
    let said = format!("retrace:   {value} is a constant in the code of tcpchase::serve_copy at ");
    assert_eq!(text.lines().filter(|l| l.starts_with(&said) && l.ends_with(&format!("tcpchase.rs:{field}"))).count(), 1, "{said}{field}:\n{text}");
}

/// The digit `value` that the library made of a float of the program's `function`: it was computed at the program's own line `at`, and nothing is listed for it. It isn't said to be of constants, as
/// something else can have decided it in the library.
fn is_computed_at(o: &serde_json::Value, text: &str, value: &str, (function, at): (&str, u64)) {
    let steps = o["panics"][0]["operand"]["origin"]["steps"].as_array().unwrap_or_else(|| panic!("no steps: {o}"));
    let step = steps.last().unwrap();
    assert_eq!((step["kind"].as_str(), step["value"].as_str(), &step["inputs"], &step["unlisted"]), (Some("computed"), Some(value), &serde_json::json!([]), &serde_json::json!(true)), "{o}");
    let [line] = step["lines"].as_array().unwrap().as_slice() else { panic!("one line: {step}") };
    assert_eq!((line["function"].as_str(), line["line"].as_u64()), (Some(function), Some(at)), "{step}");
    assert!(step.get("unlisted_constants").is_none(), "{step}");
    let (from, at) = (format!("retrace:   {value} was computed at "), format!("tcpchase.rs:{at}"));
    assert_eq!(text.lines().filter(|l| l.starts_with(&from) && l.ends_with(&at)).count(), 1, "{from}{at}:\n{text}");
}

/// Where the sent bytes were computed, `explain` stops at the instruction that computed them and says so. The server
/// formats 7.0: the digit is made by `b'0' + d` in `core::num::flt2dec`, called from `core::fmt::float`. (An integer's
/// digits come from a table in the standard library, so the chase would end at that read instead.) After that answer it names the
/// program's line that formatted the 7.0.
#[test]
fn explain_stops_at_computed_bytes_and_says_so() {
    let Some((trace, o, text)) = chase("computed") else { return };
    let op = &o["panics"][0]["operand"];
    assert!(op["origin"]["via"].as_array().is_some_and(|v| !v.is_empty()), "no received hop: {o}");
    let lw = &op["origin"]["last_write"];
    assert_eq!(lw["kind"], "store", "{o}");
    assert_eq!(lw["thread"], 1, "{o}");
    let f = lw["function"].as_str().unwrap_or("");
    assert!(f.starts_with("core::num::flt2dec"), "the store is the formatting's digit: {o}");
    let frames: Vec<&str> = lw["frames"].as_array().unwrap().iter().filter_map(|fr| fr["function"].as_str()).collect();
    assert!(frames.iter().any(|f| f.starts_with("core::fmt::")), "called from core::fmt: {frames:?}");
    assert!(text.lines().any(|l| l.starts_with("retrace:   received from sendto (133) on thread 1, (")), "{text}");
    assert!(text.contains("last write: core::num::flt2dec"), "{text}");
    // Arithmetic made the character, not a table: it is the byte 55, and not a digit of a number that a formatter held.
    let step = &op["origin"]["steps"][0];
    assert_eq!((step["kind"].as_str(), step["value"].as_str()), (Some("computed"), Some("55")), "{text}");
    is_computed_at(&o, &text, "55", ("tcpchase::serve_computed", source_line("rs/tcpchase.rs", "format!(\"{}\", digit); // FORMAT")));
    let _ = std::fs::remove_file(&trace);
}

/// The assert reads the receive buffer directly, with no copy first: `explain` still crosses the connection and
/// follows the sender's copy of the field back to the constant that set it.
#[test]
fn explain_follows_the_senders_copies_when_the_assert_reads_the_receive_buffer() {
    let Some((trace, o, text)) = chase("direct") else { return };
    let op = &o["panics"][0]["operand"];
    let via = op["origin"]["via"].as_array().unwrap_or_else(|| panic!("no received hop: {o}"));
    assert_eq!(via[0]["last_write"]["kind"], "received", "{o}");
    assert_eq!(via[0]["last_write"]["sent"]["thread"], 1, "{o}");
    let lw = &op["origin"]["last_write"];
    assert_eq!(lw["kind"], "store", "{o}");
    assert_eq!(lw["thread"], 1, "{o}");
    assert_eq!(lw["line"].as_u64(), Some(source_line("rs/tcpchase.rs", "reply.field.to_le_bytes()")), "the copy: {o}");
    is_the_fields_constant(&o, &text);
    assert!(text.lines().any(|l| l.starts_with("retrace:   received from sendto (133) on thread 1, (")), "{text}");
    let _ = std::fs::remove_file(&trace);
}

/// The answer goes on from a table of digits to the number they spell: a `ty`, it was written as text at the line `at` of tcpchase.rs, and is a constant in
/// the code of the program's `function`.
fn names_the_number(o: &serde_json::Value, text: &str, (value, ty): (&str, &str), function: &str, at: u64, made_at: Option<&str>) {
    let origin = &o["panics"][0]["operand"]["origin"];
    let steps = origin["steps"].as_array().unwrap_or_else(|| panic!("no steps: {o}"));
    assert_eq!(steps.iter().map(|s| (s["kind"].as_str().unwrap(), s["value"].as_str().unwrap())).collect::<Vec<_>>(), [("formatted", value), ("constant", value)], "{o}");
    // The line that wrote the constant, where its instruction holds it.
    let made_at = made_at.map(|marker| source_line("rs/tcpchase.rs", marker));
    let lines: Vec<u64> = steps[1]["lines"].as_array().unwrap().iter().map(|l| l["line"].as_u64().unwrap()).collect();
    assert_eq!((steps[1]["function"].as_str(), lines), (Some(function), made_at.into_iter().collect()), "{o}");
    let file = steps[0]["lines"][0]["file"].as_str().unwrap();
    let line = |p: &str| text.lines().position(|l| l == p).unwrap_or_else(|| panic!("no {p:?}:\n{text}"));
    let table = line("retrace:   no earlier write to it: it holds what it held when the program started");
    let written = line(&format!("retrace:   {value} was written as text in <{ty} as core::fmt::Display>::fmt, called from {function} at {file}:{at}"));
    let said = format!("retrace:   {value} is a constant in the code of {function}");
    let constant = match made_at {
        None => line(&said),
        Some(n) => text.lines().position(|l| l.starts_with(&format!("{said} at ")) && l.ends_with(&format!("tcpchase.rs:{n}"))).unwrap_or_else(|| panic!("no {said:?} at {n}:\n{text}")),
    };
    assert!(table < written && written < constant, "{text}");
    let at = steps[1]["position"].as_array().unwrap();
    assert!(text.lines().last().unwrap().ends_with(&format!("--script 'goto {} {}; bt'", at[0], at[1])), "ask: opens it there:\n{text}");
}

/// An integer's digits are looked up in a table in the standard library: the chase crosses the connection and comes to
/// that read, which nothing wrote. The bytes there are the ten digits or their pairs, so it goes on with the number, to the function that has it.
#[test]
fn explain_stops_at_a_formatting_table_and_says_so() {
    let Some((trace, o, text)) = chase("table") else { return };
    let op = &o["panics"][0]["operand"];
    assert!(op["origin"]["via"].as_array().is_some_and(|v| !v.is_empty()), "no received hop: {o}");
    let load = op["origin"]["load"]["function"].as_str().unwrap_or("");
    assert!(load.contains("core::fmt"), "the final read is in the formatting: {o}");
    assert_eq!(op["origin"]["last_write"]["found"], false, "{o}");
    assert!(text.contains("no earlier write to it: it holds what it held when the program started"), "{text}");
    assert!(text.lines().any(|l| l.starts_with("retrace:   received from sendto (133) on thread 1, (")), "{text}");
    names_the_number(&o, &text, ("7", "u32"), "tcpchase::serve_table", source_line("rs/tcpchase.rs", "format!(\"{}\", n); // FORMAT"), Some("// TABLESEVEN"));
    let _ = std::fs::remove_file(&trace);
}

/// The same as that table row, for a string operand whose assert carries the whole response in its message: the message
/// holds the blank line between the headers and the body, ahead of its `left:` and `right:` lines. Both sides must still be
/// read from it, or the chase never starts ("does not show both sides as strings").
#[test]
fn explain_follows_a_string_through_a_message_with_a_blank_line() {
    let Some((trace, o, text)) = chase("strtable") else { return };
    let p = &o["panics"][0];
    let op = &p["operand"];
    assert!(!text.contains("does not show both sides as strings"), "{text}");
    assert_eq!(op["string"]["byte_index"], 0, "{o}");
    assert!(op["origin"]["via"].as_array().is_some_and(|v| !v.is_empty()), "no received hop: {o}");
    let load = op["origin"]["load"]["function"].as_str().unwrap_or("");
    assert!(load.contains("core::fmt"), "the final read is in the formatting: {o}");
    assert_eq!(op["origin"]["last_write"]["found"], false, "{o}");
    assert!(text.contains("no earlier write to it: it holds what it held when the program started"), "{text}");
    let message = p["message"].as_str().unwrap_or_else(|| panic!("no message: {o}"));
    assert!(message.contains("\n\n") && message.contains("left: \"3\"") && message.contains("right: \"2\""), "the whole message, blank line kept: {message:?}");
    // The blank line prints as a bare `retrace:` line, and no line of the text ends in spaces.
    assert!(text.lines().any(|l| l == "retrace:"), "{text}");
    assert!(text.lines().all(|l| l == l.trim_end()), "{text}");
    names_the_number(&o, &text, ("3", "u64"), "tcpchase::serve_strcopy", source_line("rs/tcpchase.rs", "black_box(3u64)"), None);
    let _ = std::fs::remove_file(&trace);
}

/// Two connections: the client's bytes were received by a relay thread and sent on from the same buffer. `explain` crosses
/// both (two `received` hops) and ends at the constant that set the field on the first server, as in `copy`.
#[test]
fn explain_crosses_a_relay_to_the_store() {
    let Some((trace, o, text)) = chase("relay") else { return };
    let op = &o["panics"][0]["operand"];
    let via = op["origin"]["via"].as_array().unwrap_or_else(|| panic!("no received hops: {o}"));
    assert_eq!(via.len(), 2, "{o}");
    assert!(via.iter().all(|v| v["last_write"]["kind"] == "received"), "{o}");
    assert_ne!(via[0]["last_write"]["sent"]["thread"], via[1]["last_write"]["sent"]["thread"], "{o}");
    let lw = &op["origin"]["last_write"];
    assert_eq!((lw["kind"].as_str(), lw["line"].as_u64()), (Some("store"), Some(source_line("rs/tcpchase.rs", "reply.field.to_le_bytes()"))), "{o}");
    is_the_fields_constant(&o, &text);
    assert_eq!(text.matches("retrace:   received from sendto (133)").count(), 2, "{text}");
    let _ = std::fs::remove_file(&trace);
}

/// A string operand (an HTTP body asserted as a `&str`): `explain` follows its first differing byte across the
/// connection, and names the server's line that copied the wrong separator.
#[test]
fn explain_follows_a_string_to_the_line_that_copied_it() {
    let Some((trace, o, text)) = chase("strcopy") else { return };
    let op = &o["panics"][0]["operand"];
    assert_eq!(op["size"], 1, "{o}");
    assert_eq!(op["string"]["byte_index"], 2, "{o}");
    assert!(op["string"]["len"].as_u64().is_some() && op["string"]["address"].is_string() && op["string"]["byte_address"].is_string(), "{o}");
    assert!(op["origin"]["via"].as_array().is_some_and(|v| !v.is_empty()), "no received hop: {o}");
    let join = source_line("rs/tcpchase.rs", "// JOIN");
    let copies = op["origin"]["copies"].as_array().unwrap_or_else(|| panic!("no copies: {o}"));
    assert!(copies.iter().any(|c| c["line"].as_u64() == Some(join) && c["file"].as_str().is_some_and(|f| f.ends_with("tcpchase.rs"))), "the JOIN line {join}: {o}");
    assert_eq!(op["origin"]["last_write"]["found"], false, "the literal: {o}");
    let at = |p: &str| text.lines().position(|l| l.contains(p)).unwrap_or_else(|| panic!("no {p:?}:\n{text}"));
    let (s, r) = (at("left is a string"), at("received from"));
    let join_at = text.lines().position(|l| l.contains("retrace:   copied by") && l.contains(&format!("tcpchase.rs:{join}"))).unwrap_or_else(|| panic!("no copied by JOIN:\n{text}"));
    assert!(s < r && r < join_at, "order {s} {r} {join_at}:\n{text}");
    let _ = std::fs::remove_file(&trace);
}

/// The same for a body the standard library computed: the chase crosses the connection and comes to the digit store, and names the
/// program's line that formatted the float after it.
#[test]
fn explain_follows_a_string_to_where_it_was_computed() {
    let Some((trace, o, text)) = chase("strcomputed") else { return };
    let op = &o["panics"][0]["operand"];
    assert_eq!(op["string"]["byte_index"], 0, "{o}");
    assert!(op["origin"]["via"].as_array().is_some_and(|v| !v.is_empty()), "no received hop: {o}");
    let lw = &op["origin"]["last_write"];
    assert!(lw["function"].as_str().is_some_and(|f| f.starts_with("core::num::flt2dec")), "{o}");
    assert!(lw["frames"].as_array().is_some_and(|fs| fs.iter().any(|f| f["function"].as_str().is_some_and(|n| n.contains("core::fmt")))), "{o}");
    assert!(text.lines().any(|l| l.starts_with("retrace:   received from sendto (133) on thread 1, (")), "{text}");
    is_computed_at(&o, &text, "7", ("tcpchase::serve_strcopy", source_line("rs/tcpchase.rs", "black_box(7.0f64))")));
    let _ = std::fs::remove_file(&trace);
}

// ---- M66: a byte that came from another program ----

fn fresh_dir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("retrace-chase-{}-{}-{tag}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// `record --children -o <fresh dir>/t.bin outside_dyn <mode> tcp_peer_dyn`: the program is the root recording, and each peer it starts (a
/// program of its own in the same directory) is `t.bin.child-<pid>.retrace` beside it. Returns the directory, the root and the children.
fn record_with_peers(mode: &str, tag: &str) -> (PathBuf, PathBuf, Vec<PathBuf>) {
    let dir = fresh_dir(tag);
    let trace = dir.join("t.bin");
    let r = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), retrace_guest::OUTSIDE_DYN, mode, retrace_guest::TCP_PEER_DYN], &[], 300);
    assert_eq!(r.code, Some(0), "record {mode}: {}\n{}", r.stderr, String::from_utf8_lossy(&r.stdout));
    (dir.clone(), trace, children_of(&dir))
}

/// The children's recordings in `dir`, sorted by name.
fn children_of(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.contains(".child-") && n.ends_with(".retrace"))).collect();
    v.sort();
    v
}

/// The one outside connection of `trace`.
fn only_connection(trace: &Path) -> Conn {
    let mut cs = connections(trace);
    assert_eq!(cs.len(), 1, "{trace:?} holds {} connections to another program", cs.len());
    cs.remove(0)
}

/// The sentence a read of `c` at byte `offset` is told in, without its ending.
fn came_from(c: &Conn, offset: u64) -> String {
    format!("it came from another program over {} <-> {}, byte {offset} of what it sent", show(&c.conn.local), show(&c.conn.peer))
}

/// `last-write` on the byte `r` read, in JSON and in text. Returns the whole answer and the text.
fn ask_read_whole(trace: &Path, r: &ConnRead) -> (serde_json::Value, String) {
    let go = format!("goto {} 0; last-write {:#x} 1", r.landmark, r.buf);
    let (_, o) = script(trace, &go, true);
    assert_eq!(o["found"], true, "{o}");
    assert_eq!(o["kind"], "syscall", "a byte another program sent is where the read ends the chase: {o}");
    let (text, _) = script(trace, &go, false);
    (o, text)
}

/// `ask_read_whole`'s `received` and the text.
fn ask_read(trace: &Path, r: &ConnRead) -> (serde_json::Value, String) {
    let (o, text) = ask_read_whole(trace, r);
    (o["received"].clone(), text)
}

/// What every row asserts of a read from another program: the descriptor, the connection as the recorder noted it, the offset the sum of
/// the earlier reads gives, and (for `recording`) the file the answer names; then the same sentence in text.
///
/// M67: when the answer names a recording it goes into it: `sent` and `sender_last_write` are that recording's, each saying so, and the send's
/// position is inside it. When it names none there is no `sent`.
fn assert_names(trace: &Path, c: &Conn, r: &ConnRead, tail: &str, recording: Option<&Path>) {
    let (o, text) = ask_read_whole(trace, r);
    let rv = &o["received"];
    assert_eq!(rv["outside"], true, "{rv}");
    assert_eq!(rv["fd"], c.fd, "{rv}");
    assert_eq!(rv["conn"]["local"], show(&c.conn.local), "{rv}");
    assert_eq!(rv["conn"]["peer"], show(&c.conn.peer), "{rv}");
    assert_eq!(rv["offset"], r.offset, "{rv}");
    match recording {
        Some(p) => {
            assert_eq!(rv["recording"], p.to_str().unwrap(), "{rv}");
            assert!(p.is_file(), "the recording it names exists: {p:?}");
            assert_eq!(o["sent"]["recording"], p.to_str().unwrap(), "the send is in the recording the answer names: {o}");
            assert_eq!(o["sender_last_write"]["recording"], p.to_str().unwrap(), "{o}");
            let (events, _) = retrace_trace::Reader::open_checked(p).unwrap();
            let at = &o["sent"]["position"];
            let n = at[0].as_u64().unwrap_or_else(|| panic!("no position of the send: {o}"));
            assert!(n >= 2 && n as usize <= events.len() && at[1] == 0, "({n}, 0) is a position of {p:?}, which holds {} events: {o}", events.len());
            assert!(text.lines().any(|l| l.starts_with("received from ") && l.ends_with(&format!(", in {}", p.display()))), "the text names the send and its recording:\n{text}");
        }
        None => {
            assert!(rv["recording"].is_null(), "{rv}");
            assert!(o.get("sent").is_none() && o.get("sender_last_write").is_none(), "no recording to cross into, so no send: {o}");
        }
    }
    let want = format!("{}{tail}", came_from(c, r.offset));
    assert!(text.lines().any(|l| l == want), "want {want:?} in:\n{text}");
}

/// The parent reads the line its child sent: the answer names the child's recording, the connection (the parent's own addresses, so the
/// local one is the listener's) and the byte's offset in what the child sent, in text and in JSON. The child's recording is a file that
/// exists, beside the parent's, and holds the other end of the same connection.
#[test]
fn a_byte_from_a_recorded_child_names_its_recording() {
    let (dir, root, kids) = record_with_peers("exchange", "child");
    assert_eq!(kids.len(), 1, "{kids:?}");
    let (parent, child) = (only_connection(&root), only_connection(&kids[0]));
    assert_eq!((&parent.conn.local, &parent.conn.peer), (&child.conn.peer, &child.conn.local), "the two ends of one connection");
    // "ping\n" went one byte at a time: the third read is offset 2.
    let r = &parent.reads[2];
    assert_eq!(r.offset, 2);
    assert_names(&root, &parent, r, &format!("; its recording is {}", kids[0].display()), Some(&kids[0]));
    // The first byte, and the last: the offset is the byte's own.
    assert_eq!(parent.reads[0].offset, 0);
    assert_names(&root, &parent, &parent.reads[0], &format!("; its recording is {}", kids[0].display()), Some(&kids[0]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The child reads the parent's reply: the answer names the parent's recording, which is the run's root.
#[test]
fn a_byte_from_the_parent_names_the_parents_recording() {
    let (dir, root, kids) = record_with_peers("exchange", "parent");
    let (parent, child) = (only_connection(&root), only_connection(&kids[0]));
    assert_eq!(child.reads.iter().map(|r| r.ret).sum::<u64>(), 9, "\"ack ping\\n\"");
    let r = child.reads.last().unwrap();
    assert_eq!(r.offset, 8);
    assert_names(&kids[0], &child, r, &format!("; its recording is {}", root.display()), Some(&root));
    let _ = parent;
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two children that talk to each other, and a parent that only starts them: each one's chase names its sibling's recording, and not the
/// parent's, which holds no connection.
#[test]
fn a_sibling_is_found() {
    let (dir, root, kids) = record_with_peers("siblings", "siblings");
    assert_eq!(kids.len(), 2, "{kids:?}");
    assert!(connections(&root).is_empty(), "the parent holds no connection to another program");
    let held: Vec<(PathBuf, Conn)> = kids.iter().map(|k| (k.clone(), only_connection(k))).collect();
    // The client connected (its local address is not the listener's): the server is the one that accepted.
    let ((s_path, server), (c_path, client)) = {
        let accepted = |p: &PathBuf| {
            let (events, _) = retrace_trace::Reader::open_checked(p).unwrap();
            events.iter().any(|e| matches!(e, retrace_trace::Event::Syscall { net: Some(retrace_trace::NetNote::Accepted(_)), .. }))
        };
        let (a, b) = (held[0].clone(), held[1].clone());
        if accepted(&a.0) { (a, b) } else { (b, a) }
    };
    assert_eq!((&server.conn.local, &server.conn.peer), (&client.conn.peer, &client.conn.local));
    // The client read "hello\n" the server sent; the server read "ping\n" the client sent.
    let hello = client.reads.last().unwrap();
    assert_eq!((client.reads.iter().map(|r| r.ret).sum::<u64>(), hello.offset), (6, 5));
    assert_names(&c_path, &client, hello, &format!("; its recording is {}", s_path.display()), Some(&s_path));
    let ping = server.reads.last().unwrap();
    assert_eq!((server.reads.iter().map(|r| r.ret).sum::<u64>(), ping.offset), (5, 4));
    assert_names(&s_path, &server, ping, &format!("; its recording is {}", c_path.display()), Some(&c_path));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same run without `--children`: the peer is a program that ran natively, so nothing holds its end, and the answer says that rather
/// than naming a file.
#[test]
fn an_unrecorded_peer_is_named_as_not_recorded() {
    let dir = fresh_dir("unrecorded");
    let trace = dir.join("t.bin");
    let r = util::run_bounded(util::bin(), &["record", "-o", trace.to_str().unwrap(), retrace_guest::OUTSIDE_DYN, "exchange", retrace_guest::TCP_PEER_DYN], &[], 300);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stderr, String::from_utf8_lossy(&r.stdout));
    assert!(children_of(&dir).is_empty());
    let c = only_connection(&trace);
    assert_names(&trace, &c, &c.reads[3], "; that program was not recorded", None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A connection's recording that exists twice (a port reused within one run leaves two recordings with the same pair of addresses): the
/// answer does not pick one. Both are named, in order, in text and in `candidates`, and `recording` is null.
#[test]
fn a_reused_connection_names_both_candidates() {
    let (dir, root, kids) = record_with_peers("exchange", "reused");
    let c = only_connection(&root);
    let twin = dir.join("t.bin.child-99999.retrace");
    std::fs::copy(&kids[0], &twin).unwrap();
    let mut both = [kids[0].clone(), twin.clone()];
    both.sort();
    let r = &c.reads[1];
    let (rv, text) = ask_read(&root, r);
    assert_eq!(rv["outside"], true, "{rv}");
    assert!(rv["recording"].is_null(), "{rv}");
    let listed: Vec<&str> = rv["candidates"].as_array().unwrap_or_else(|| panic!("no candidates: {rv}")).iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(listed, both.iter().map(|p| p.to_str().unwrap()).collect::<Vec<_>>(), "{rv}");
    let want = format!("{}; more than one recording holds that connection: {}, {}", came_from(&c, 1), both[0].display(), both[1].display());
    assert!(text.lines().any(|l| l == want), "want {want:?} in:\n{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A recording of the run that holds the connection but does not replay (a copy of the child's whose last call was edited) cannot say what
/// it carried. The chase names it in one line on stderr and goes on with the others: the child's own recording is still the answer.
#[test]
fn a_candidate_that_does_not_replay_is_named_and_left_out() {
    let (dir, root, kids) = record_with_peers("exchange", "badcand");
    let c = only_connection(&root);
    let bad = dir.join("t.bin.child-99999.retrace");
    let mut ev = retrace_trace::Reader::open(&kids[0]).unwrap();
    let i = ev.iter().rposition(|e| matches!(e, retrace_trace::Event::Syscall { .. })).expect("the child made a call");
    if let retrace_trace::Event::Syscall { args, .. } = &mut ev[i] { args[1] ^= 0x100; }
    let mut w = retrace_trace::Writer::create(&bad).unwrap();
    for e in &ev { w.append(e).unwrap(); }
    drop(w);
    let r = &c.reads[1];
    let go = format!("goto {} 0; last-write {:#x} 1", r.landmark, r.buf);
    let (code, out, err) = debug(root.to_str().unwrap(), &["--json", "--script", &go]);
    assert_eq!(code, 0, "{err}\n{out}");
    let last = json_lines(&out).pop().unwrap();
    assert_eq!(last["received"]["recording"], kids[0].to_str().unwrap(), "the genuine recording is the answer: {last}");
    assert!(last["received"].get("candidates").is_none(), "{last}");
    let named: Vec<&str> = err.lines().filter(|l| l.contains(bad.to_str().unwrap())).collect();
    assert_eq!(named.len(), 1, "the one that does not replay is named once: {err}");
    assert!(named[0].starts_with("retrace: left out of the search for the other program's recording, because it does not replay: ")
            && named[0].contains("diverged at landmark"), "{}", named[0]);
    assert!(!err.contains(kids[0].to_str().unwrap()), "the genuine one is not named: {err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// M67: a command that asks about several bytes another program sent answers each as a script of its own would: the recordings it looks at
/// (this one's index, and the child's, which the lookup replays to see what it sent) are each read and replayed once for the command, and
/// the answers do not depend on which question came first. One script asks three reads of the one connection of `exchange`'s root, in
/// JSON and in text, and every answer is the one three separate scripts give. This row passes without the refactor; it pins it.
#[test]
fn every_outside_read_of_a_run_is_answered_from_one_index() {
    let (dir, root, kids) = record_with_peers("exchange", "oneindex");
    let parent = only_connection(&root);
    let reads = [&parent.reads[0], &parent.reads[2], parent.reads.last().unwrap()];
    assert!(reads.windows(2).all(|w| w[0].offset < w[1].offset), "three different bytes: {reads:?}");
    let ask = |r: &ConnRead| format!("goto {} 0; last-write {:#x} 1", r.landmark, r.buf);
    let together = reads.iter().map(|r| ask(r)).collect::<Vec<_>>().join("; ");

    // JSON: the script's lines are goto, last-write, goto, last-write, goto, last-write.
    let (code, out, err) = debug(root.to_str().unwrap(), &["--json", "--script", &together]);
    assert_eq!(code, 0, "{err}\n{out}");
    let all = json_lines(&out);
    assert_eq!(all.len(), 6, "{out}");
    for (i, r) in reads.iter().enumerate() {
        let (_, alone) = script(&root, &ask(r), true);
        let answer = &all[2 * i + 1];
        assert_eq!(answer["received"]["recording"], kids[0].to_str().unwrap(), "{answer}");
        assert_eq!(answer["received"]["offset"], r.offset, "{answer}");
        assert_eq!(*answer, alone, "read {i} of the one script is read {i} of a script of its own");
    }

    // Text: what each `last-write` printed, from its echoed command to the next one's.
    let blocks = |text: &str| -> Vec<Vec<String>> {
        let mut v: Vec<Vec<String>> = Vec::new();
        for l in text.lines() {
            if l.starts_with("> ") { v.push(Vec::new()); }
            v.last_mut().expect("the output begins with an echoed command").push(l.to_string());
        }
        v
    };
    let (text, _) = script(&root, &together, false);
    let all = blocks(&text);
    assert_eq!(all.len(), 6, "{text}");
    for (i, r) in reads.iter().enumerate() {
        let (alone, _) = script(&root, &ask(r), false);
        let alone = blocks(&alone);
        assert_eq!(all[2 * i + 1], alone[1], "read {i}");
        assert!(all[2 * i + 1].iter().any(|l| l.contains(&format!("byte {} of what it sent; its recording is {}", r.offset, kids[0].display()))), "{:?}", all[2 * i + 1]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the replay of `trace` logged as stream ops, each with the landmark it ended at and, for a write, the bytes it sent as the guest held
/// them right after the call.
fn stream_ops(trace: &Path) -> Vec<(u64, retrace_core::StreamOp, Vec<u8>)> {
    let t = retrace_core::DecodedTrace::load(trace).unwrap_or_else(|e| panic!("{trace:?}: {e}"));
    let mut s = retrace_core::ReplaySession::open_decoded(&t).unwrap();
    s.enable_stream_log();
    let mut out = Vec::new();
    loop {
        let adv = s.advance_or_end().unwrap_or_else(|d| panic!("{trace:?} diverged at landmark {}: {}", d.landmark, d.detail));
        let at = s.landmark() as u64;
        for op in s.take_stream_ops() {
            let sent = if op.write { op.spans.iter().flat_map(|&(va, n)| s.read_mem(va, n as usize).unwrap_or_default()).collect() } else { vec![] };
            out.push((at, op, sent));
        }
        match adv {
            retrace_core::Advance::Event => {}
            retrace_core::Advance::Exited(_) => return out,
            _ => panic!("the replay of {trace:?} stopped at a breakpoint it never armed"),
        }
    }
}

/// A run of `killchild`: the program kills its child as soon as it has read what the child sent. The kill can reach the child's recorder after the kernel took
/// the bytes and before the send is in the recording, which then ends inside that write (once in 64 runs, four at a time). Nothing was recorded there that a
/// chase could name, so such a run is made again, and says so.
fn record_a_killed_child(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
    for run in 1..=3 {
        let (dir, root, mut kids) = record_with_peers("killchild", tag);
        assert_eq!(kids.len(), 1, "the killed child's recording is kept: {kids:?}");
        if !only_connection(&kids[0]).writes.is_empty() { return (dir, root, kids.remove(0)); }
        let _ = std::fs::remove_dir_all(&dir);
        util::announce(&format!("killchild ({tag}), run {run} of 3: the child was killed before its send was in its recording"));
    }
    panic!("in three runs, no recording of the killed child holds its send")
}

/// A child its program killed right after it sent: its recording is kept, its stream index holds the send at offset 0 with the bytes the
/// parent read, on the connection the parent holds the other end of, and the parent's chase at the first byte it read names that recording.
#[test]
fn a_killed_childs_send_is_found_in_its_recording() {
    let (dir, root, kid) = record_a_killed_child("killed");
    let (parent, child) = (only_connection(&root), only_connection(&kid));
    let heard = parent.reads.iter().map(|r| r.ret).sum::<u64>();
    assert_eq!(heard, 6, "\"alive\\n\"");
    // The child's stream index: one send, at offset 0, of the bytes the parent read, on the connection the parent holds the other end of.
    let sends: Vec<_> = stream_ops(&kid).into_iter().filter(|(_, op, _)| op.write && matches!(op.key, Some(retrace_core::StreamKey::Outside { write: true, .. }))).collect();
    assert_eq!(sends.len(), 1, "{sends:?}");
    let (_, op, bytes) = &sends[0];
    assert_eq!(op.offset, 0);
    assert_eq!(bytes, b"alive\n");
    assert_eq!(op.spans.iter().map(|s| s.1).sum::<u64>(), heard);
    assert_eq!(op.conn.as_ref(), Some(&child.conn));
    assert_eq!((&child.conn.local, &child.conn.peer), (&parent.conn.peer, &parent.conn.local));
    // The parent's chase at the first byte it read.
    let first = &parent.reads[0];
    assert_eq!(first.offset, 0);
    assert_names(&root, &parent, first, &format!("; its recording is {}", kid.display()), Some(&kid));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A copy of the recording at `src` as `dst`, every connection to another program it noted rewritten to `conn`: the recording a program that
/// ran on those two addresses would have made. Nothing else changes, so it replays as it did.
fn with_connection(src: &Path, dst: &Path, conn: &retrace_trace::ConnAddrs) {
    use retrace_trace::{AcceptFrom, ConnectVerdict, Event, NetNote, Reader, Writer};
    let host = Reader::host(src).unwrap().expect("a host record");
    let (events, torn) = Reader::open_checked(src).unwrap();
    assert!(!torn, "{src:?} is whole");
    let mut w = Writer::create_with_host(dst, &host).unwrap();
    for mut e in events {
        if let Event::Syscall { net: Some(NetNote::Accepted(AcceptFrom::Outside { conn: c }) | NetNote::Connect(ConnectVerdict::Outside { conn: c })), .. } = &mut e {
            *c = conn.clone();
        }
        w.append(&e).unwrap();
    }
}

/// A run whose parent read 6 bytes from its child (`killchild`), with a second recording beside the child's that holds the other end of the
/// same connection by its addresses and sent only 5 bytes on it: the `exchange` child's recording, made in another run and rewritten to the
/// first run's addresses. Returns the directory, the parent's recording, the real child's, the short one's and the parent's connection.
fn run_with_a_short_peer(tag: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf, Conn) {
    let (dir, root, kid) = record_a_killed_child(tag);
    let (other, _, other_kids) = record_with_peers("exchange", &format!("{tag}-short"));
    let (parent, child, short) = (only_connection(&root), only_connection(&kid), only_connection(&other_kids[0]));
    let (heard, sent) = (parent.reads.iter().map(|r| r.ret).sum::<u64>(), short.writes.iter().map(|w| w.2).sum::<u64>());
    assert_eq!((heard, sent), (6, 5), "\"alive\\n\" heard, \"ping\\n\" sent");
    let short_path = dir.join("t.bin.child-77777.retrace");
    with_connection(&other_kids[0], &short_path, &child.conn);
    let _ = std::fs::remove_dir_all(&other);
    (dir, root, kid, short_path, parent)
}

/// A recording that holds the other end of the connection, by its addresses, but never sent the byte is not where the byte came from: the
/// only one there is says so by its address and is still not named. Byte 5 of what the child sent was never in a recording of this run that
/// holds the connection; byte 0 is, in the one that sent it.
#[test]
fn a_lone_recording_that_holds_the_connection_but_not_the_byte_is_not_the_peer() {
    let (dir, root, kid, short, parent) = run_with_a_short_peer("lone");
    // The child that did send the byte is not in this directory: the short one is the only recording that holds the connection.
    let away = dir.join("away");
    std::fs::create_dir(&away).unwrap();
    std::fs::rename(&kid, away.join(kid.file_name().unwrap())).unwrap();
    let last = parent.reads.last().unwrap();
    assert_eq!(last.offset, 5);
    assert_names(&root, &parent, last, "; that program was not recorded", None);
    // The same recording holds byte 0, which it sent.
    assert_names(&root, &parent, &parent.reads[0], &format!("; its recording is {}", short.display()), Some(&short));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two recordings hold the connection and one sent the byte: it alone is named, as the answer and not as one of several. For a byte both
/// sent, both are named.
#[test]
fn of_two_recordings_that_hold_the_connection_the_one_that_sent_the_byte_is_named() {
    let (dir, root, kid, short, parent) = run_with_a_short_peer("carrier");
    let last = parent.reads.last().unwrap();
    assert_names(&root, &parent, last, &format!("; its recording is {}", kid.display()), Some(&kid));
    let (rv, _) = ask_read(&root, last);
    assert!(rv.get("candidates").is_none(), "one recording is the answer, not a list: {rv}");
    let mut both = [kid.clone(), short.clone()];
    both.sort();
    let (rv, text) = ask_read(&root, &parent.reads[0]);
    assert!(rv["recording"].is_null(), "{rv}");
    let listed: Vec<&str> = rv["candidates"].as_array().unwrap_or_else(|| panic!("no candidates: {rv}")).iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(listed, both.iter().map(|p| p.to_str().unwrap()).collect::<Vec<_>>(), "{rv}");
    let want = format!("{}; more than one recording holds that connection: {}, {}", came_from(&parent, 0), both[0].display(), both[1].display());
    assert!(text.lines().any(|l| l == want), "want {want:?} in:\n{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A blocking write of 4 MiB that the host takes in pieces: each piece is counted on the connection when it goes in, so the pieces and the
/// rest of the call are one run of bytes from 0 to 4 MiB, and a byte the peer read from the end of the stream is one the root's recording
/// sent. Without that count every piece after the first starts again at the offset the call began at, the sends stop short of the end and
/// the byte is nobody's. The program stamps the first byte of each 64 KiB block with the block's number, so that the last read to change a
/// byte is the read of that block and not an earlier one that left the same value there.
#[test]
fn a_byte_past_the_first_piece_of_a_parked_write_is_found_in_the_senders_recording() {
    let (dir, root, kids) = record_with_peers("drainwrite", "pieces");
    assert_eq!(kids.len(), 1, "the godrain peer is recorded: {kids:?}");
    let sends: Vec<_> = stream_ops(&root).into_iter().map(|(_, op, _)| op)
        .filter(|op| op.write && matches!(op.key, Some(retrace_core::StreamKey::Outside { write: true, .. }))).collect();
    assert!(sends.len() >= 2, "the write went in pieces: {sends:?}");
    let mut next = 0;
    for op in &sends {
        assert_eq!(op.offset, next, "each piece starts where the one before it ended: {sends:?}");
        next += op.spans.iter().map(|s| s.1).sum::<u64>();
    }
    assert_eq!(next, 4 << 20, "the sends add up to the whole write");
    // The last stamped byte (block 63) is in one of the peer's reads, wherever the reads' edges fell.
    let (peer, stamp) = (only_connection(&kids[0]), (4u64 << 20) - 65536);
    let r = peer.reads.iter().find(|r| (r.offset..r.offset + r.ret).contains(&stamp)).unwrap_or_else(|| panic!("no read holds byte {stamp}: {:?}", peer.reads));
    let first_piece = sends[0].spans.iter().map(|s| s.1).sum::<u64>();
    assert!(stamp >= first_piece, "past the first piece ({first_piece} bytes)");
    let at = ConnRead { landmark: r.landmark, buf: r.buf + (stamp - r.offset), ret: r.ret, offset: stamp };
    assert_names(&kids[0], &peer, &at, &format!("; its recording is {}", root.display()), Some(&root));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `explain` says where the byte came from at the read that took it, with the connection and the other program's recording, and does not
/// list the run's children as it does for a byte read from a file or a pipe: the connection already names the one that sent it.
#[test]
fn explain_names_the_connection_and_the_childs_recording() {
    if !lldb_runs() {
        util::announce("SKIPPED explain_names_the_connection_and_the_childs_recording: lldb did not run. This gate did NOT run.");
        return;
    }
    let dir = fresh_dir("explain");
    let trace = dir.join("t.bin");
    let r = util::run_bounded(util::bin(), &["record", "--children", "-o", trace.to_str().unwrap(), retrace_guest::OUTCHASE, retrace_guest::TCP_PEER_DYN], &[], 300);
    assert_eq!(r.code, Some(101), "record: {}\n{}", r.stderr, String::from_utf8_lossy(&r.stdout));
    let kids = children_of(&dir);
    assert_eq!(kids.len(), 1, "{kids:?}");
    let c = only_connection(&trace);
    let (text, _) = script(&trace, "explain", false);
    let want = format!("retrace:   {}; its recording is {}", came_from(&c, 0), kids[0].display());
    let at = text.lines().position(|l| l == want).unwrap_or_else(|| panic!("want {want:?} in:\n{text}"));
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[at - 1].starts_with("retrace:   last write: syscall read on thread "), "it is the line under the read that took the byte: {text}");
    assert!(!text.contains("file or pipe"), "the byte is not from a file or a pipe: {text}");
    assert!(!text.contains("recorded children"), "{text}");
    // The chase goes on in the child's recording: under that line is the child's send, at the line of the program that made it.
    let send = format!("tcp_peer_dyn.c:{}", source_line("c/tcp_peer_dyn.c", "/* GOEXCHANGE SEND */"));
    assert!(lines[at + 1].starts_with("retrace:   in that recording: sent by write (4) on thread 0, (") && lines[at + 1].ends_with(&send), "the child's send: {}", lines[at + 1]);
    let (_, o) = script(&trace, "explain", true);
    let origin = &o["panics"][0]["operand"]["origin"];
    // What the crossing says is in `steps`; the answer's last write is the child's, since the chase went on there.
    let step = &origin["steps"][0];
    assert_eq!(origin["steps"].as_array().map(Vec::len), Some(1), "{o}");
    assert_eq!(step["recording"], kids[0].to_str().unwrap(), "{o}");
    assert_eq!(step["offset"], 0, "{o}");
    // The step names the read it was made at, the parent's own read, in the opened recording, which is where `explain` leaves the cursor.
    assert_eq!(step["read"]["position"], o["position"], "{o}");
    assert!(step["read"].get("recording").is_none(), "{o}");
    assert_eq!(step["connection"]["local"], show(&c.conn.local), "{o}");
    assert_eq!(step["connection"]["peer"], show(&c.conn.peer), "{o}");
    assert_eq!(origin["last_write"]["recording"], kids[0].to_str().unwrap(), "{o}");
    assert!(origin["copies"].as_array().is_some_and(|cs| cs.iter().any(|c| c["recording"] == kids[0].to_str().unwrap() && c["file"].as_str().is_some_and(|f| f.ends_with("tcp_peer_dyn.c")))),
            "the child's own copy is named: {o}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- M67: the answer goes on into the other program's recording ----

/// The parent's read of a byte its child sent: `last-write` goes into the child's recording, to the call that sent the byte (the child's
/// `write`, at the line that made it) and to the child's own last write of the bytes it sent. The oracle is the child's own landmarks
/// (`util::conns`): the write whose bytes cover the offset, never the debugger's answer. The same two commands typed by hand on the child's
/// recording give the same writer.
#[test]
fn last_write_names_the_childs_send_and_store() {
    let (dir, root, kids) = record_with_peers("exchange", "crossing");
    let (parent, child) = (only_connection(&root), only_connection(&kids[0]));
    // "ping\n" went one byte at a time: the third read is the byte at offset 2.
    let r = &parent.reads[2];
    assert_eq!(r.offset, 2);
    let w = child.writes.iter().find(|w| (w.1..w.1 + w.2).contains(&r.offset)).unwrap_or_else(|| panic!("the child sent byte 2: {:?}", child.writes));
    let (o, text) = ask_read_whole(&root, r);
    let kid = kids[0].to_str().unwrap();
    let sent = &o["sent"];
    assert_eq!(sent["recording"], kid, "{o}");
    assert_eq!(sent["position"], serde_json::json!([w.0, 0]), "the position after the child's write: {o}");
    assert!(matches!(sent["syscall"]["number"].as_u64(), Some(4 | 398)), "the child's write: {o}");
    assert_eq!(sent["thread"], 0, "{o}");
    assert!(sent["file"].as_str().is_some_and(|f| f.ends_with("tcp_peer_dyn.c")), "{o}");
    assert_eq!(sent["line"].as_u64(), Some(source_line("c/tcp_peer_dyn.c", "/* GOEXCHANGE SEND */")), "the child's send line: {o}");
    let source = sent["source_address"].as_str().unwrap_or_else(|| panic!("no source address: {o}"));
    let sl = &o["sender_last_write"];
    assert_eq!(sl["found"], true, "{o}");
    assert_eq!(sl["recording"], kid, "{o}");
    // Independent of the by-hand run below: the store the child's answer names left the byte the parent then read.
    assert!(o["value_after"].as_str().is_some_and(|v| !v.is_empty()), "the parent's read has a byte: {o}");
    assert_eq!(sl["value_after"], o["value_after"], "the child's store left the byte the parent read: {o}");
    // Still the parent's read, in the recording that was opened.
    assert_eq!(o["syscall"]["number"], 3, "{o}");
    assert_eq!(o["position"], serde_json::json!([r.landmark, 0]), "{o}");
    // The same two commands on the child's recording by hand.
    let (_, by_hand) = script(&kids[0], &format!("goto {} 0; last-write {source} 1", w.0), true);
    assert_eq!(by_hand["found"], true, "{by_hand}");
    for key in ["kind", "pc", "function", "file", "line", "position", "thread", "value_after"] {
        assert_eq!(sl[key], by_hand[key], "the writer's {key}: {sl} against {by_hand}");
    }
    // The text says it in this order: the read, the connection, the send, the store.
    let lines: Vec<&str> = text.lines().collect();
    let at = |pred: &dyn Fn(&str) -> bool, from: usize| from + lines[from..].iter().position(|l| pred(l)).unwrap_or_else(|| panic!("no such line after {from} in:\n{text}"));
    let came = at(&|l| l == format!("{}; its recording is {}", came_from(&parent, r.offset), kids[0].display()), 0);
    let received = at(&|l| l.starts_with(&format!("received from write ({}) on thread 0, ({}, 0): sent from {source} at ", sent["syscall"]["number"], w.0))
        && l.contains("tcp_peer_dyn.c:") && l.ends_with(&format!(", in {}", kids[0].display())), came + 1);
    let store = at(&|l| l.starts_with("last write to ") && l.contains(": store at "), received + 1);
    assert!(came < received && received < store, "{text}");
    assert!(lines[received].contains(&format!("tcp_peer_dyn.c:{}", source_line("c/tcp_peer_dyn.c", "/* GOEXCHANGE SEND */"))), "{}", lines[received]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A byte another program sent leaves the cursor where the read ended it, in the recording that was opened, as it did before `last-write` went
/// into the other one: `where` before and after are the same, and a second `last-write` finds the read before this one, which is the answer a
/// recording with nothing to go into (the root alone, copied to a directory of its own) gives to the same script. The child's recording was
/// opened and let go in between, which the cursor must not show.
#[test]
fn last_write_at_an_outside_byte_leaves_the_cursor_at_the_read() {
    let (dir, root, _kids) = record_with_peers("exchange", "cursor");
    let parent = only_connection(&root);
    let r = &parent.reads[2];
    let ask = format!("last-write {:#x} 1", r.buf);
    let go = format!("goto {} 0; where; {ask}; where; {ask}; where", r.landmark);
    let (text, _) = script(&root, &go, true);
    let rows = json_lines(&text);
    assert_eq!(rows.len(), 6, "goto, where, last-write, where, last-write, where:\n{text}");
    let (before, first, mid, second, last) = (&rows[1], &rows[2], &rows[3], &rows[4], &rows[5]);
    assert!(first.get("sent").is_some() && second.get("sent").is_some(), "both answers went into the other recording, or this row proves nothing: {first}\n{second}");
    assert_eq!(before["position"], serde_json::json!([r.landmark, 0]), "{before}");
    assert_eq!(first["position"], before["position"], "the first last-write is at the read: {first}");
    // The second finds the read before this one, one byte earlier, and the cursor is there.
    let earlier = &parent.reads[1];
    assert_eq!(second["position"], serde_json::json!([earlier.landmark, 0]), "{second}");
    assert_eq!(second["received"]["offset"], earlier.offset, "{second}");
    for key in ["position", "thread", "pc"] { assert_eq!(mid[key], before[key], "`where` after the first last-write: {key}\n{text}"); }
    for key in ["position", "thread", "pc"] { assert_eq!(last[key], second[key], "`where` after the second: {key}\n{text}"); }

    // The control: the same recording with no other recording beside it. The cursor is wherever `last-write` leaves it there, and it is the same.
    let alone_dir = fresh_dir("cursor-alone");
    let alone = alone_dir.join("t.bin");
    std::fs::copy(&root, &alone).unwrap();
    let (ctl, _) = script(&alone, &go, true);
    let ctl = json_lines(&ctl);
    assert_eq!(ctl.len(), 6, "{ctl:?}");
    assert!(ctl[2].get("sent").is_none(), "nothing to go into: {}", ctl[2]);
    for (i, key) in [(1, "position"), (1, "thread"), (1, "pc"), (3, "position"), (3, "thread"), (3, "pc"), (5, "position"), (5, "thread"), (5, "pc"),
                     (2, "position"), (2, "thread"), (2, "value_after"), (4, "position"), (4, "thread"), (4, "value_after")] {
        assert_eq!(rows[i][key], ctl[i][key], "row {i}'s {key}");
    }
    assert_eq!(rows[4]["received"]["offset"], ctl[4]["received"]["offset"]);
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&alone_dir);
}

/// A peer that was not recorded has no recording to go into: no `sent` and no `sender_last_write`, and the text ends at the sentence it
/// ended at before.
#[test]
fn an_unrecorded_peer_has_no_sent() {
    let dir = fresh_dir("nosent");
    let trace = dir.join("t.bin");
    let r = util::run_bounded(util::bin(), &["record", "-o", trace.to_str().unwrap(), retrace_guest::OUTSIDE_DYN, "exchange", retrace_guest::TCP_PEER_DYN], &[], 300);
    assert_eq!(r.code, Some(0), "{}\n{}", r.stderr, String::from_utf8_lossy(&r.stdout));
    let c = only_connection(&trace);
    let read = &c.reads[3];
    let (o, text) = ask_read_whole(&trace, read);
    assert!(o.get("sent").is_none() && o.get("sender_last_write").is_none(), "{o}");
    assert!(o["received"]["recording"].is_null(), "{o}");
    let want = format!("{}; that program was not recorded", came_from(&c, read.offset));
    assert_eq!(text.lines().last(), Some(want.as_str()), "the sentence is still the last line:\n{text}");
    assert!(!text.contains("received from") && !text.contains("sent from"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A byte copied out of a text alone: it is the 7 of 107, which the text it was copied from says and nothing beside the byte does. The table that it was read
/// from has the pair `07`, so a 7 taken for the whole number would be found there too, and would be wrong.
#[test]
fn explain_takes_a_digit_for_part_of_the_text_it_was_copied_from() {
    let Some((trace, o, text)) = chase("digit") else { return };
    names_the_number(&o, &text, ("107", "u32"), "tcpchase::main", source_line("rs/tcpchase.rs", "// DIGITTEXT"), Some("// DIGITFROM"));
    assert_eq!(o["panics"][0]["operand"]["origin"]["last_write"]["found"], false, "{o}");
    let _ = std::fs::remove_file(&trace);
}
