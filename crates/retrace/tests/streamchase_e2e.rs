//! M65 D9: `last-write` and `explain` follow a byte across a connection. A byte a `recv`, `read` or socket-pair read
//! wrote used to end at the read ("the system call wrote it"); when the stream is inside the program it now names the
//! send that wrote it, with the sender's file and line, and goes on to the store that filled the send buffer. A byte
//! from a peer outside the program says so and stops. `explain` crosses the connection as a hop, and stops where the
//! sent bytes were computed. The fixtures are `stream_dyn` (C) and `tcpchase` (Rust); each row finds the lines it
//! asserts on by their marker text in the fixture's source. Every run, recordings included, is bounded, so a regression fails, not hangs.
mod util;
use std::path::Path;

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

/// A byte read from a connection the program accepted from another process stops at the read, as before, and says
/// where it came from: `kind` stays `syscall`.
#[test]
fn a_byte_from_outside_says_so() {
    let (trace, buf) = stream(&["outside", retrace_guest::TCP_PEER_DYN]);
    let ask = format!("last-write {:#x} 1", buf + 4);
    let (_, o) = script(&trace, &ask, true);
    assert_eq!(o["found"], true, "{o}");
    assert_eq!(o["kind"], "syscall", "{o}");
    assert_eq!(o["received"]["outside"], true, "{o}");
    assert!(o["received"]["fd"].as_u64().is_some(), "{o}");
    assert!(o.get("sent").is_none() && o.get("sender_last_write").is_none(), "{o}");
    let (text, _) = script(&trace, &ask, false);
    assert!(text.contains("it came from outside the program (fd "), "{text}");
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
    // The server copied the field into its reply (the copy's own line), and the chase follows that copy back to the
    // line that set the field: the sender's last write carries it as where the value was made.
    let field = source_line("rs/tcpchase.rs", "// FIELD");
    let lw = &op["origin"]["last_write"];
    assert_eq!(lw["kind"], "store", "{o}");
    assert_eq!(lw["thread"], 1, "{o}");
    assert!(lw["file"].as_str().unwrap().ends_with("tcpchase.rs"), "{o}");
    assert_eq!(lw["computed"]["line"].as_u64(), Some(field), "the marked field line: {o}");
    assert!(text.lines().any(|l| l.starts_with("retrace:   received from sendto (133) on thread 1, (")), "{text}");
    assert!(text.contains("computed at ") && text.contains(&format!("tcpchase.rs:{field}")), "{text}");
    // The client's own read is named first, then the crossing, then the server's lines.
    let at = |needle: &str| text.find(needle).unwrap_or_else(|| panic!("{needle:?} not in:\n{text}"));
    assert!(at("left came from") < at("received from sendto") && at("received from sendto") < at("last write: "), "{text}");
    let _ = std::fs::remove_file(&trace);
}

/// Where the sent bytes were computed, `explain` stops at the instruction that computed them and says so. The server
/// formats 7.0: the digit is made by `b'0' + d` in `core::num::flt2dec`, called from `core::fmt::float`. (An integer's
/// digits come from a table in the standard library, so the chase would end at that read instead.)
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
    let _ = std::fs::remove_file(&trace);
}

/// The assert reads the receive buffer directly, with no copy first: `explain` still crosses the connection and
/// follows the sender's copy of the field back to the line that set it.
#[test]
fn explain_follows_the_senders_copies_when_the_assert_reads_the_receive_buffer() {
    let Some((trace, o, text)) = chase("direct") else { return };
    let op = &o["panics"][0]["operand"];
    let via = op["origin"]["via"].as_array().unwrap_or_else(|| panic!("no received hop: {o}"));
    assert_eq!(via[0]["last_write"]["kind"], "received", "{o}");
    assert_eq!(via[0]["last_write"]["sent"]["thread"], 1, "{o}");
    let field = source_line("rs/tcpchase.rs", "// FIELD");
    let lw = &op["origin"]["last_write"];
    assert_eq!(lw["kind"], "store", "{o}");
    assert_eq!(lw["thread"], 1, "{o}");
    assert_eq!(lw["computed"]["line"].as_u64(), Some(field), "the marked field line: {o}");
    assert!(text.lines().any(|l| l.starts_with("retrace:   received from sendto (133) on thread 1, (")), "{text}");
    assert!(text.contains(&format!("tcpchase.rs:{field}")), "{text}");
    let _ = std::fs::remove_file(&trace);
}

/// An integer's digits are looked up in a table in the standard library: the chase crosses the connection and ends at
/// that read, which nothing wrote.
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
    let _ = std::fs::remove_file(&trace);
}

/// Two connections: the client's bytes were received by a relay thread and sent on from the same buffer. `explain` crosses
/// both (two `received` hops) and ends at the line that set the field on the first server, as in `copy`.
#[test]
fn explain_crosses_a_relay_to_the_store() {
    let Some((trace, o, text)) = chase("relay") else { return };
    let op = &o["panics"][0]["operand"];
    let via = op["origin"]["via"].as_array().unwrap_or_else(|| panic!("no received hops: {o}"));
    assert_eq!(via.len(), 2, "{o}");
    assert!(via.iter().all(|v| v["last_write"]["kind"] == "received"), "{o}");
    assert_ne!(via[0]["last_write"]["sent"]["thread"], via[1]["last_write"]["sent"]["thread"], "{o}");
    let field = source_line("rs/tcpchase.rs", "// FIELD");
    let lw = &op["origin"]["last_write"];
    assert_eq!(lw["kind"], "store", "{o}");
    assert_eq!(lw["computed"]["line"].as_u64(), Some(field), "the marked field line: {o}");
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

/// The same for a body the standard library computed: the chase crosses the connection and ends at the digit store.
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
    let _ = std::fs::remove_file(&trace);
}
