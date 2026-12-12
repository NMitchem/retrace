// M66 task 3 gate: a thread that would wait on another program parks, and record writes down when the other program answered.
// Each mode of `crates/retrace-guest/c/outside_dyn.c` is run natively, recorded and replayed twice against a peer program
// (`tcp_peer_dyn`, started by the program, its action timed from a go byte the program sends just before the call under test).
// The guest's own lines are the assertion: record's stdout and exit equal native's, both replays equal the recording, and the
// recording holds the difference this milestone makes (an `OutsideWake`, an `OutsideParked`, a clock that moved by the peer's
// wait and not by a timer's 60 s). Every run is bounded so that a regression fails rather than stalls.
mod util;

use retrace_trace::{Event, NetNote, OutsideWake, WakeAt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const BOUND: u64 = 30;
const PEER: &str = retrace_guest::TCP_PEER_DYN;
const WALLS: &str = "https://github.com/NMitchem/retrace/blob/main/docs/walls.md";
const TICKS_PER_SEC: u64 = retrace_box::stall::TICKS_PER_SEC;

fn native(mode: &str) -> util::Bounded { util::run_bounded(retrace_guest::OUTSIDE_DYN, &[mode, PEER], &[], BOUND) }

fn trace_path() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!("retrace-outside-{}-{}.bin", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

fn record(mode: &str) -> (util::Bounded, PathBuf) {
    let trace = trace_path();
    let argv = ["record", "-o", trace.to_str().unwrap(), retrace_guest::OUTSIDE_DYN, mode, PEER];
    (util::run_bounded(util::bin(), &argv, &[], BOUND), trace)
}

/// Native, then a recording and two replays: stdout, stderr and the exit code agree in all four and nothing stops at a wall.
/// Returns the output and the recording's path, which the caller deletes.
fn matches_native_keep(mode: &str) -> (String, PathBuf) {
    let n = native(mode);
    assert!(n.code.is_some(), "{mode}: native hung");
    let (rec, trace) = record(mode);
    assert!(rec.code.is_some(), "{mode}: the recording did not end within {BOUND} s. stderr:\n{}", rec.stderr);
    assert!(!rec.stderr.contains("retrace: unsupported:"), "{mode}: no wall. stderr:\n{}", rec.stderr);
    assert!(!rec.stderr.contains("internal error"), "{mode}: no bug banner. stderr:\n{}", rec.stderr);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!((rec.code, out.as_str(), rec.stderr.as_str()),
               (n.code, String::from_utf8_lossy(&n.stdout).as_ref(), n.stderr.as_str()), "{mode}: record against native");
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice(), rp.stderr.as_str()), (rec.code, rec.stdout.as_slice(), ""), "{mode}: replay {k}");
    }
    (out, trace)
}

/// Every outside wake in the recording, in order. A raw read: a wake is not a landmark, so a debugger position never counts one.
fn wakes(trace: &Path) -> Vec<OutsideWake> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e { Event::OutsideWake(w) => Some(w), _ => None }).collect()
}

/// Every park landmark in the recording as `(thread, syscall, note)`: the in-program kind and the outside kind.
fn parks(trace: &Path) -> Vec<(u32, u64, NetNote)> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num, thread, net: Some(n @ (NetNote::Parked | NetNote::OutsideParked { .. })), .. } => Some((thread, num, n)),
        _ => None,
    }).collect()
}

fn outside_parks(trace: &Path) -> Vec<(u32, u64, u64)> {
    parks(trace).into_iter().filter_map(|(t, n, note)| match note { NetNote::OutsideParked { sent } => Some((t, n, sent)), _ => None }).collect()
}

/// charpente's `ctl` shape: thread B waits 60 s in `pthread_cond_timedwait` while main blocks in `accept` for a peer that connects 250 ms
/// after its go, then (after a second go) blocks reading the peer's line, which comes 250 ms after that. Natively B waits and each
/// of main's calls returns after the peer's step. Under M65 this was a wall (a connection from outside the program while the clock
/// runs). The recording holds exactly two wakes, both taken at the idle point, one per wait on the peer: the count is fixed by
/// construction, since each peer step follows its own go and nothing else the peer does can make a thread ready. The clocks are the
/// real waits for the peer, not the 60 s of B's deadline.
#[test]
fn ctl_shape_records() {
    let (out, trace) = matches_native_keep("ctlshape");
    assert_eq!(out, "accepted\nread: ping\nreply rc=9\nb woke: signalled\npeer ended exit=0 said: ack ping\n");
    let w = wakes(&trace);
    assert_eq!(w.len(), 2, "one wake for the accept and one for the read: {w:?}");
    assert!(w.iter().all(|w| matches!(w.at, WakeAt::Idle { .. })), "both taken at the idle point: {w:?}");
    let total: u64 = w.iter().map(|w| w.clock).sum();
    assert!(w.iter().all(|w| w.clock > 0) && total < 5 * TICKS_PER_SEC,
        "the clock moved by the peer's waits ({total} ticks), not by B's 60 s ({}): {w:?}", 60 * TICKS_PER_SEC);
    let p = outside_parks(&trace);
    assert!(p.iter().any(|&(_, num, sent)| matches!(num, 30 | 404) && sent == 0), "the accept parked: {:?}", parks(&trace));
    assert!(p.iter().any(|&(_, num, sent)| matches!(num, 3 | 396) && sent == 0), "the read parked: {:?}", parks(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// realtime_resume's proxy pump: thread A blocks reading an outside connection while thread B, runnable, prints and then sends
/// the go that makes the peer write. Natively B runs during A's wait. Under M65 this was a wall naming the thread that could run.
#[test]
fn pump_read_records() {
    let (out, trace) = matches_native_keep("pumpread");
    assert_eq!(out, "connected\nB ran\nA read 6 bytes: hello\nbye rc=4\npeer ended exit=0 said: \n");
    let w = wakes(&trace);
    assert_eq!(w.len(), 1, "one outside wake: {w:?}");
    let reads = outside_parks(&trace);
    assert!(reads.iter().any(|&(t, num, _)| t != 0 && matches!(num, 3 | 396)), "thread A's read parked: {:?}", parks(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// A blocking write of 4 MiB to a peer that drains: the host takes what fits without waiting and the call parks with those bytes
/// done, then goes on from them at each wake, as an in-program write does in pieces.
#[test]
fn full_write_records() {
    let (out, trace) = matches_native_keep("fullwrite");
    assert!(out.starts_with("write rc=4194304\npeer ended exit=0 said: drained 4194304 bytes sum "), "{out}");
    let p = outside_parks(&trace);
    assert!(p.iter().any(|&(_, num, sent)| matches!(num, 4 | 397) && sent > 0), "a write parked after a piece went in: {:?}", parks(&trace));
    assert!(!wakes(&trace).is_empty(), "the peer's draining woke the writer");
    let _ = std::fs::remove_file(&trace);
}

/// Two threads blocked in `accept` on one listener, two peers: natively each takes one connection. Under M65 this was a wall.
#[test]
fn two_accepts_record() {
    let (out, trace) = matches_native_keep("twoaccept");
    assert_eq!(out, "accepted: one\naccepted: two\npeer one ended exit=0 said: ok one\npeer two ended exit=0 said: ok two\n");
    assert!(!wakes(&trace).is_empty(), "a connection woke an accept: {:?}", parks(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// A 200 ms `SO_RCVTIMEO` read on an outside connection whose peer never sends: EAGAIN at the deadline, as natively, and the
/// deadline is the guest clock's, the same on both sides (no host wait decides it).
#[test]
fn a_read_timeout_on_an_outside_end_records() {
    let (out, trace) = matches_native_keep("rcvtimeo");
    assert_eq!(out, "accepted\nsetsockopt SO_RCVTIMEO rc=0\nread rc=-1 errno=EAGAIN\nwaited at least 150 ms: yes\n\
                     peer ended exit=0 said: drained 0 bytes sum 0\n");
    assert!(outside_parks(&trace).iter().any(|&(_, num, _)| matches!(num, 3 | 396)), "the read parked: {:?}", parks(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// Review Focus 4: `SO_RCVTIMEO` set before `connect` applies to the outside end the connect makes, so a silent peer ends the
/// read with `EAGAIN` at the timeout. The program then clears the timeout and a second read waits for the peer's "hello".
#[test]
fn a_timeout_set_before_connect_applies_to_the_outside_end() {
    let (out, trace) = matches_native_keep("timeobefore");
    assert_eq!(out, "setsockopt SO_RCVTIMEO rc=0\nconnect rc=0\nread rc=-1 errno=EAGAIN\nwaited at least 150 ms: yes\n\
                     setsockopt SO_RCVTIMEO rc=0\nthen read 6 bytes: hello\nbye rc=4\npeer ended exit=0 said: \n");
    let _ = std::fs::remove_file(&trace);
}

/// Review Focus 1: the other program closes while a thread is parked reading from it. The wake reports the end of the
/// connection and the re-issued read returns 0; the thread does not park again for ever.
#[test]
fn a_peers_close_wakes_a_parked_read_with_end_of_file() {
    let (out, trace) = matches_native_keep("peerclose");
    assert_eq!(out, "accepted\nread rc=0\npeer ended exit=0 said: \n");
    // Two wakes, fixed by construction (the peer connects at the first go and closes at the second): the connect ends the accept, and
    // the close ends the read, with the end of the connection (`POLLHUP`).
    let w = wakes(&trace);
    assert_eq!(w.len(), 2, "{w:?}");
    assert!(w.iter().all(|w| matches!(w.at, WakeAt::Idle { .. })), "both taken at the idle point: {w:?}");
    let hup = |w: &OutsideWake| w.ready.iter().any(|r| matches!(r, retrace_trace::WakeReady::Fd { revents, .. } if revents & 0x10 != 0));
    assert!(!hup(&w[0]) && hup(&w[1]), "the read's wake reports the close: {w:?}");
    assert!(outside_parks(&trace).iter().any(|&(_, num, _)| matches!(num, 3 | 396)), "the read parked: {:?}", parks(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// Review Focus 2: the program exits with a thread still parked on an outside end. It exits as natively, with its output whole,
/// and record does not wait on the watched set after the exit landmark.
#[test]
fn exiting_with_a_parked_thread_records() {
    let (out, trace) = matches_native_keep("exitparked");
    assert_eq!(out, "accepted\nmain exits\n");
    assert!(outside_parks(&trace).iter().any(|&(t, num, _)| t != 0 && matches!(num, 3 | 396)), "thread A's read parked: {:?}", parks(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// A thread's `recv(MSG_WAITALL)` leaves no state behind that a later `accept` by the same thread could trip over: the second
/// accept parks and is woken by its own connection. (A leftover `MSG_WAITALL` length made the idle look drop the listener's `POLLIN`
/// as a read that had only part of its bytes, so the accept was never woken and the recorder waited for ever.)
#[test]
fn a_waitall_recv_does_not_hold_back_the_same_threads_later_accept() {
    let (out, trace) = matches_native_keep("waitallaccept");
    assert_eq!(out, "accepted 1\nrecv 6 bytes: abcde\nreply rc=3\npeer one ended exit=0 said: ok\naccepted 2\nread: xyz\nreply rc=3\n\
                     peer two ended exit=0 said: ok\n");
    let accepts = outside_parks(&trace).into_iter().filter(|&(_, num, _)| matches!(num, 30 | 404)).count();
    assert_eq!(accepts, 2, "both accepts parked: {:?}", parks(&trace));
    assert!(wakes(&trace).len() >= 2, "each connection woke its accept: {:?}", wakes(&trace));
    let _ = std::fs::remove_file(&trace);
}

fn retrace_lines(stderr: &str) -> Vec<&str> { stderr.lines().filter(|l| l.starts_with("retrace:")).collect() }

/// cleanfail_e2e's guest-wall checks: the output before the wall, one `retrace: unsupported:` line ending in the anchor, exit 4,
/// and a replay ending at the incomplete-recording line.
fn assert_wall(mode: &str, stdout: &str, starts: &str, contains: &str, anchor: &str) -> String {
    let (rec, trace) = record(mode);
    assert!(rec.code.is_some(), "{mode}: the recording did not end within {BOUND} s. stderr:\n{}", rec.stderr);
    assert_eq!(String::from_utf8_lossy(&rec.stdout), stdout, "{mode}: the output before the wall is printed first");
    let lines = retrace_lines(&rec.stderr);
    assert_eq!(lines.len(), 1, "{mode}: exactly one retrace: line. stderr:\n{}", rec.stderr);
    let line = lines[0];
    assert!(line.starts_with(&format!("retrace: unsupported: {starts}")), "{line}");
    assert!(line.contains(contains), "{line}");
    assert!(line.ends_with(&format!(" - see {WALLS}#{anchor}")), "{line}");
    assert!(line.is_ascii(), "the line is ASCII: {line}");
    assert_eq!(rec.code, Some(4), "{mode}: a wall exits 4. stderr:\n{}", rec.stderr);
    let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
    assert_eq!(rp.stdout, rec.stdout, "{mode}: replay prints what the recording printed");
    let rl = retrace_lines(&rp.stderr);
    assert_eq!(rl.len(), 1, "{mode}: replay's one retrace: line. stderr:\n{}", rp.stderr);
    assert!(rl[0].starts_with("retrace: incomplete recording: it ends at ")
            && rl[0].ends_with(&format!(" - see {WALLS}#incomplete-recordings")), "{}", rl[0]);
    assert!(!rp.stderr.contains("DIVERGENCE"), "the end of a walled recording is not a divergence");
    assert_eq!(rp.code, Some(4), "{mode}: replay of a walled recording exits 4. stderr:\n{}", rp.stderr);
    let _ = std::fs::remove_file(&trace);
    line.to_string()
}

/// A handled signal to a thread parked on an outside read is refused at the raise, with M65's wording for a parked socket call.
#[test]
fn a_handled_signal_to_a_thread_parked_on_an_outside_end_is_a_wall() {
    let line = assert_wall("sigparked", "accepted\nbefore the signal\n", "a handled signal (SIGUSR1) to thread ",
        " on a socket: whether the call is interrupted or restarted is not modelled", "signals");
    assert!(line.contains(", blocked in read on a socket") || line.contains(", blocked in read_nocancel on a socket"), "{line}");
}

/// A blocking `sendmsg` the host takes only part of would have to go in pieces, and its message's buffers are not translated.
#[test]
fn a_sendmsg_that_would_go_in_pieces_is_a_wall() {
    let line = assert_wall("sendmsgfull", "accepted\n", "sendmsg on fd ",
        ", connected to a program outside this one, would have to go in pieces: its message's buffers are not translated", "syscalls");
    let fd = line.strip_prefix("retrace: unsupported: sendmsg on fd ").unwrap().split(',').next().unwrap();
    assert!(!fd.is_empty() && fd.bytes().all(|b| b.is_ascii_digit()), "the fd is a number: {line}");
}
