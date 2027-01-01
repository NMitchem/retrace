// M66 task 3 gate: a thread that would wait on another program parks, and record writes down when the other program answered.
// Each mode of `crates/retrace-guest/c/outside_dyn.c` is run natively, recorded and replayed twice against a peer program
// (`tcp_peer_dyn`, started by the program, its action timed from a go byte the program sends just before the call under test).
// The guest's own lines are the assertion: record's stdout and exit equal native's, both replays equal the recording, and the
// recording holds the difference this milestone makes (an `OutsideWake`, an `OutsideParked`, a clock that moved by the peer's
// wait and not by a timer's 60 s). Every run is bounded so that a regression fails rather than stalls.
//
// M66 task 5 adds kqueue over outside ends: a guest kqueue's knotes on another program's connections and listeners are mirrored in a host
// kqueue on record, and what that kqueue reported goes into the trace (a `Kevents` note on the call, or a `Kqueue` part of a wake) for replay.
//
// M66 task 4 adds the wake in the oracle and the debugger: a recording whose wake was removed, moved or retargeted replays to a
// divergence and never to exit 0, and a debugger crosses a wake (a seek from a checkpoint, a reverse-continue, a gdbserver step)
// exactly as a cold replay does.
mod util;

use retrace_trace::{Event, HostKevent, NetNote, OutsideWake, WakeAt, WakeReady};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const BOUND: u64 = 30;
const PEER: &str = retrace_guest::TCP_PEER_DYN;
const WALLS: &str = "https://github.com/NMitchem/retrace/blob/main/docs/walls.md";
const TICKS_PER_SEC: u64 = retrace_box::stall::TICKS_PER_SEC;
const ECONNRESET: u64 = 54;

/// Which standard input a run gives the program: `/dev/null`, or a pipe nothing writes to.
#[derive(Clone, Copy, PartialEq)]
enum Stdin { Null, Quiet }

fn run_with(stdin: Stdin, prog: &str, args: &[&str]) -> util::Bounded {
    match stdin {
        Stdin::Null => util::run_bounded(prog, args, &[], BOUND),
        Stdin::Quiet => util::run_bounded_quiet_stdin(prog, args, &[], BOUND),
    }
}

fn trace_path() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!("retrace-outside-{}-{}.bin", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

fn record(mode: &str) -> (util::Bounded, PathBuf) { record_with(Stdin::Null, mode) }

fn record_with(stdin: Stdin, mode: &str) -> (util::Bounded, PathBuf) {
    let trace = trace_path();
    let argv = ["record", "-o", trace.to_str().unwrap(), retrace_guest::OUTSIDE_DYN, mode, PEER];
    (run_with(stdin, util::bin(), &argv), trace)
}

/// Native, then a recording and two replays: stdout, stderr and the exit code agree in all four and nothing stops at a wall.
/// Returns the output and the recording's path, which the caller deletes.
fn matches_native_keep(mode: &str) -> (String, PathBuf) { matches_native_keep_with(Stdin::Null, mode) }

/// `matches_native_keep` with the program's standard input as given, to native and to the recording alike (a replay needs none).
fn matches_native_keep_with(stdin: Stdin, mode: &str) -> (String, PathBuf) {
    let n = run_with(stdin, retrace_guest::OUTSIDE_DYN, &[mode, PEER]);
    assert!(n.code.is_some(), "{mode}: native hung");
    let (rec, trace) = record_with(stdin, mode);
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

/// A blocking `writev` with an unreachable second entry, on a connection with room: natively EFAULT at once with the first entry's bytes
/// queued, and the same recorded and replayed. The control of the row below.
#[test]
fn a_blocking_writev_with_a_bad_second_entry_answers_efault_with_the_first_entrys_bytes() {
    let (out, trace) = matches_native_keep("writevbadroom");
    assert_eq!(out, "writev rc=-1 errno=E14\nwritev waited at least 200 ms: no\npeer ended exit=0 and drained 65536 bytes past the fill\n");
    let _ = std::fs::remove_file(&trace);
}

/// The same call on a full socket: natively the kernel queues the first entry's bytes past the send buffer and answers EFAULT at once,
/// which the host cannot be asked to do for the reachable entries alone (it answers `EAGAIN` to a descriptor made non-blocking, and a
/// blocking one would wait for a peer that starts draining only after this recorder's own thread sends its go). Parking would wait where
/// the program does not. Neither is reproduced, and the program must not see an `EAGAIN` it never had: the recording ends at a wall.
#[test]
fn a_blocking_writev_with_a_bad_second_entry_on_a_full_socket_is_a_wall() {
    let line = assert_wall("writevbad", "the socket is full: yes\n", "writev (syscall 121) on fd ",
        ", connected to a program outside this one, found the other end's socket full in a call retrace cannot send in pieces (an entry after the first is unreachable): \
         natively the kernel queues the first entry's bytes and answers EFAULT at once", "syscalls");
    assert!(!line.contains("EAGAIN"), "{line}");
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

/// `SO_RCVTIMEO` set before `connect` applies to the outside end the connect makes, so a silent peer ends the
/// read with `EAGAIN` at the timeout. The program then clears the timeout and a second read waits for the peer's "hello".
#[test]
fn a_timeout_set_before_connect_applies_to_the_outside_end() {
    let (out, trace) = matches_native_keep("timeobefore");
    assert_eq!(out, "setsockopt SO_RCVTIMEO rc=0\nconnect rc=0\nread rc=-1 errno=EAGAIN\nwaited at least 150 ms: yes\n\
                     setsockopt SO_RCVTIMEO rc=0\nthen read 6 bytes: hello\nbye rc=4\npeer ended exit=0 said: \n");
    let _ = std::fs::remove_file(&trace);
}

/// The other program closes while a thread is parked reading from it. The wake reports the end of the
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

/// The program exits with a thread still parked on an outside end. It exits as natively, with its output whole,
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

/// Every landmark of a `recvfrom` (`recv`) in the recording as `(ret, err, net)`, in order: the pieces a parked `MSG_WAITALL` read took
/// (a park landmark carries its bytes' count in `sent`), and the call's own landmark.
fn recvs(trace: &Path) -> Vec<(u64, bool, Option<NetNote>)> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: 29 | 403, ret, err, net, .. } => Some((ret, err, net)),
        _ => None,
    }).collect()
}

/// The bytes a `MSG_WAITALL` read took in pieces while it was parked, and how many pieces: the sum of `sent` over its park landmarks.
fn pieces(trace: &Path) -> (u64, usize) {
    let p: Vec<u64> = recvs(trace).into_iter().filter_map(|(_, _, n)| match n { Some(NetNote::OutsideParked { sent }) if sent > 0 => Some(sent), _ => None }).collect();
    (p.iter().sum(), p.len())
}

/// A `recv(MSG_WAITALL)` of 4 MiB on an outside connection, more than the host's receive buffer holds: natively it copies as the peer's
/// bytes arrive and returns the whole length. The call is read in pieces (each park carries the bytes it took) and returns the total.
/// Before the pieces, record waited for the host to hold all 4 MiB at once, which a full buffer never lets it, and hung.
#[test]
fn a_waitall_read_of_4_mib_goes_in_pieces() {
    let (out, trace) = matches_native_keep("waitall4m");
    assert_eq!(out, "accepted\nrecv rc=4194304\nthe 4194304 bytes follow the peer's pattern: yes\nthen recv rc=0\n\
                     peer ended exit=0 said: sent 4194304 bytes\n");
    let (sum, n) = pieces(&trace);
    assert!(n >= 2 && sum > 0 && sum < 4 << 20, "the read parked after taking pieces ({n} of them, {sum} bytes): {:?}", recvs(&trace));
    let own: Vec<(u64, bool)> = recvs(&trace).into_iter().filter(|(_, _, n)| n.is_none()).map(|(r, e, _)| (r, e)).collect();
    assert_eq!(own, vec![(4 << 20, false), (0, false)], "the call's own landmark answers the whole length, and the read after it end-of-file");
    assert!(!wakes(&trace).is_empty(), "the peer's bytes woke the reader");
    let _ = std::fs::remove_file(&trace);
}

/// The same with 8 MiB.
#[test]
fn a_waitall_read_of_8_mib_goes_in_pieces() {
    let (out, trace) = matches_native_keep("waitall8m");
    assert_eq!(out, "accepted\nrecv rc=8388608\nthe 8388608 bytes follow the peer's pattern: yes\nthen recv rc=0\n\
                     peer ended exit=0 said: sent 8388608 bytes\n");
    assert!(pieces(&trace).1 >= 2, "{:?}", recvs(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// The peer closes after part of the length: natively the call returns the bytes it had, with no error, and the next read is 0. The
/// pieces taken before the close are the program's, and the call ends with them at the close.
#[test]
fn a_waitall_read_ends_with_the_bytes_it_had_when_the_peer_closes() {
    let (out, trace) = matches_native_keep("waitallshort");
    assert_eq!(out, "accepted\nrecv rc=1048576\nthe 1048576 bytes follow the peer's pattern: yes\nthen recv rc=0\n\
                     peer ended exit=0 said: sent 1048576 bytes\n");
    let own: Vec<(u64, bool)> = recvs(&trace).into_iter().filter(|(_, _, n)| n.is_none()).map(|(r, e, _)| (r, e)).collect();
    assert_eq!(own, vec![(1 << 20, false), (0, false)], "the call answers the bytes it had, and the read after it end-of-file");
    assert!(pieces(&trace).1 >= 1, "{:?}", recvs(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// A second thread keeps running while the reader is parked between pieces: it ticks every 20 ms throughout the peer's 4 MiB, which
/// it could not do if a piece, or the wait for the next, held the recorder in the host (as the blocking forward M65 made did).
#[test]
fn another_thread_runs_while_a_waitall_read_is_parked() {
    let (out, trace) = matches_native_keep("waitallthread");
    assert_eq!(out, "accepted\nrecv rc=4194304\nthe other thread ticked at least 3 times while the read waited: yes\n\
                     the 4194304 bytes follow the peer's pattern: yes\nthen recv rc=0\npeer ended exit=0 said: sent 4194304 bytes\n");
    assert!(pieces(&trace).1 >= 2, "{:?}", recvs(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// charpente's `switchover` wait (acceptance a3): a program that polls a connection to another program with a non-blocking read and a
/// sleep, until a budget on its own clock runs out. Its peer is no child (a `detach`ed grandchild, the way charpente's node is no child of its
/// CLI), so nothing is parked, nothing is watched and no child is alive at any of the idle jumps. Natively each sleep takes its real time and the
/// peer's answer, 250 ms after the go, comes within the 3 s budget after about three sleeps. A recorder that let the clock jump to each sleep's
/// deadline without waiting ran the 30 sleeps of the budget out in a few milliseconds, before the peer had answered, and the program printed
/// "timeout". The line is the assertion; the sleeps counted in the recording show how many the program took.
#[test]
fn a_poll_loop_with_sleeps_waits_for_a_peer_that_is_no_child_in_real_time() {
    let (out, trace) = matches_native_keep("pollsleep");
    assert_eq!(out, "accepted\nreply: 100 bytes\npeer said: sent 100 bytes\n");
    let sleeps = retrace_trace::Reader::open(&trace).unwrap().into_iter()
        .filter(|e| matches!(e, Event::Syscall { num: 334 | 423, .. })).count();
    assert!((2..=8).contains(&sleeps), "the program slept a few times for a peer 250 ms away, not the budget's 30: {sleeps}");
    let _ = std::fs::remove_file(&trace);
}

/// The listener's side of the same wait: a program that polls a non-blocking listener's `accept` with a sleep, for a client that is no child
/// and connects 250 ms after the go. Until it connects, the program holds a listener and no other descriptor another program could answer
/// through, so the listener is what makes an idle jump take its real time. The line is the assertion.
#[test]
fn an_accept_loop_with_sleeps_waits_for_a_client_that_is_no_child_in_real_time() {
    let (out, trace) = matches_native_keep("pollaccept");
    assert_eq!(out, "connected\nread: hello\nreply rc=4\npeer said: ack\n");
    let sleeps = retrace_trace::Reader::open(&trace).unwrap().into_iter()
        .filter(|e| matches!(e, Event::Syscall { num: 334 | 423, .. })).count();
    assert!((2..=8).contains(&sleeps), "the program slept a few times for a client 250 ms away, not the budget's 30: {sleeps}");
    let _ = std::fs::remove_file(&trace);
}

/// The same 4 MiB `MSG_WAITALL` read through `recvfrom` with an address and its length. The kernel writes the length (0 on a stream
/// socket) in a window of its own, so the first piece's park landmark holds that write beside the bytes of the piece, and replay applies it
/// without calling it part of the piece. Recorded and replayed twice, as native runs it.
#[test]
fn a_waitall_recvfrom_with_an_address_goes_in_pieces_and_replays() {
    let (out, trace) = matches_native_keep("waitallfrom");
    assert_eq!(out, "accepted\nrecvfrom rc=4194304\nsalen=0\nthe 4194304 bytes follow the peer's pattern: yes\nthen recv rc=0\n\
                     peer ended exit=0 said: sent 4194304 bytes\n");
    let (sum, n) = pieces(&trace);
    assert!(n >= 2 && sum > 0 && sum < 4 << 20, "the read parked after taking pieces ({n} of them, {sum} bytes): {:?}", recvs(&trace));
    // The address length rides in the landmark beside the piece, and is not part of what the piece is checked by: the recording holds a region
    // that is not the buffer's.
    let ev = retrace_trace::Reader::open(&trace).unwrap();
    let beside = ev.iter().filter_map(|e| match e {
        Event::Syscall { net: Some(NetNote::OutsideParked { sent }), writes, .. } if *sent > 0 =>
            Some(writes.iter().filter(|r| r.bytes.len() < 64).count()),
        _ => None,
    }).collect::<Vec<_>>();
    // (Only the first piece changes it: the kernel writes 0 to a length that is 0 already.)
    assert_eq!(beside.first(), Some(&1), "the first piece's landmark holds the address length's region: {beside:?}");
    // The buffer's own check is not loosened: a region of the buffer that runs past the piece's word is still a divergence.
    let t = rewrite(&trace, "longer", |ev| {
        let w = ev.iter_mut().find_map(|e| match e {
            Event::Syscall { net: Some(NetNote::OutsideParked { sent }), writes, .. } if *sent > 0 => Some((*sent, writes)),
            _ => None,
        }).expect("a park landmark with a piece");
        let (sent, writes) = w;
        let r = writes.iter_mut().find(|r| r.bytes.len() as u64 >= sent).expect("the buffer's region");
        r.bytes.extend_from_slice(&[0u8; 16]);
    });
    let err = assert_diverges(&t, "do not fit the");
    assert!(err.contains("syscall 29"), "{err}");
    let _ = std::fs::remove_file(&t);
    let _ = std::fs::remove_file(&trace);
}

/// `SO_RCVTIMEO` runs out after part of a length the buffer cannot hold: natively the bytes copied so far are the answer, with no
/// error, and the next read waits out the timeout again (the peer holds the connection).
#[test]
fn a_timeout_after_part_of_a_waitall_read_returns_the_bytes_it_had() {
    let (out, trace) = matches_native_keep("waitalltimeo");
    assert_eq!(out, "accepted\nsetsockopt SO_RCVTIMEO rc=0\nrecv rc=1048576\nthe 1048576 bytes follow the peer's pattern: yes\n\
                     then recv rc=-1 errno=EAGAIN\npeer ended exit=0 said: sent 1048576 bytes\n");
    assert!(pieces(&trace).1 >= 1, "{:?}", recvs(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// The peer resets the connection after part of the length: natively the call returns the bytes it had, with no error, and the reset is the
/// next read's `ECONNRESET`. The call ends with its pieces and leaves the reset for that read to meet.
#[test]
fn a_reset_after_part_of_a_waitall_read_returns_the_bytes_it_had() {
    let (out, trace) = matches_native_keep("waitallreset");
    assert_eq!(out, "accepted\nrecv rc=1048576\nthe 1048576 bytes follow the peer's pattern: yes\nthen recv rc=-1 errno=ECONNRESET\n\
                     peer ended exit=0 said: sent 1048576 bytes\n");
    let own: Vec<(u64, bool)> = recvs(&trace).into_iter().filter(|(_, _, n)| n.is_none()).map(|(r, e, _)| (r, e)).collect();
    assert_eq!(own, vec![(1 << 20, false), (ECONNRESET, true)], "the call answers the bytes it had, and the read after it the reset");
    let _ = std::fs::remove_file(&trace);
}

/// A `MSG_WAITALL` for a length the receive buffer can hold takes nothing until the whole length is there. A timeout with 100 of 4096
/// bytes held is EAGAIN, and the 100 bytes are still in the socket for the next read (measured natively: it answered 16 of them).
#[test]
fn a_timeout_on_a_waitall_read_the_buffer_can_hold_leaves_the_bytes() {
    let (out, trace) = matches_native_keep("waitallsmall");
    assert_eq!(out, "accepted\nsetsockopt SO_RCVTIMEO rc=0\nrecv rc=-1 errno=EAGAIN\nthen recv rc=16\n\
                     the 16 bytes follow the peer's pattern: yes\npeer ended exit=0 said: sent 100 bytes\n");
    assert_eq!(pieces(&trace), (0, 0), "nothing was taken in a piece: {:?}", recvs(&trace));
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

// ---- M66 task 4: the wake in the oracle ----

/// A copy of `trace` whose events `edit` rewrote, by `tcp_e2e`'s `tamper` pattern: `Writer` re-frames every record, so only the content
/// lies. The raw read keeps every `Event::OutsideWake` where the file has it, so an edit sees the file's own order.
fn rewrite(trace: &Path, tag: &str, edit: impl FnOnce(&mut Vec<Event>)) -> PathBuf {
    let mut ev = retrace_trace::Reader::open(trace).unwrap();
    edit(&mut ev);
    let out = trace.with_extension(format!("{tag}.tampered.bin"));
    let mut w = retrace_trace::Writer::create(&out).unwrap();
    for e in &ev { w.append(e).unwrap(); }
    out
}

/// The raw position of the first wake in `ev`.
fn first_wake(ev: &[Event]) -> usize {
    ev.iter().position(|e| matches!(e, Event::OutsideWake(_))).expect("the recording holds an outside wake")
}

/// The connection `entrywake` accepts; the listener before it is 3.
const ENTRYWAKE_CONNECTION: u64 = 4;

/// Whether `w` is the wake that ends `entrywake`'s read. Its accept may have a wake too, taken at either point: the peer connects while
/// main is still on its way to the accept, so the accept finds the connection made (no wake), or parks and finds it made at the entry of
/// its own scheduling decision (an `Entry` wake), or waits for it at the idle point. Only the read's wake is fixed by the program.
fn ends_the_read(w: &OutsideWake) -> bool {
    w.ready.iter().any(|r| matches!(r, WakeReady::Fd { fd: ENTRYWAKE_CONNECTION, .. }))
}

/// The raw position of the wake that ends `entrywake`'s read.
fn read_wake(ev: &[Event]) -> usize {
    ev.iter().position(|e| matches!(e, Event::OutsideWake(w) if ends_the_read(w))).expect("the recording holds the read's wake")
}

/// Replay `tampered` and assert it ends as a divergence (exit 3) naming `detail`, never as the clean run (exit 0) the recording made.
/// Returns replay's stderr, for a row that asserts more of what it says.
fn assert_diverges(tampered: &Path, detail: &str) -> String {
    let rp = util::run_bounded(util::bin(), &["replay", tampered.to_str().unwrap()], &[], BOUND);
    assert_ne!(rp.code, Some(0), "a tampered wake must never replay clean. stderr:\n{}", rp.stderr);
    assert_eq!(rp.code, Some(3), "a tampered wake is a divergence, exit 3. stderr:\n{}", rp.stderr);
    assert!(rp.stderr.contains("DIVERGENCE"), "{}", rp.stderr);
    assert!(rp.stderr.contains(detail), "the divergence names `{detail}`:\n{}", rp.stderr);
    assert!(!rp.stderr.contains("retrace: unsupported:") && !rp.stderr.contains("refused on replay"),
        "a recording that does not match is a divergence, not a wall (replay's own wall wording is `refused on replay`):\n{}", rp.stderr);
    rp.stderr
}

/// A `ctlshape` recording, the shape the wake tamper rows start from: two wakes, each taken at an idle pass after a park landmark.
fn ctlshape() -> PathBuf {
    let (rec, trace) = record("ctlshape");
    assert_eq!(rec.code, Some(0), "ctlshape records: {}", rec.stderr);
    trace
}

/// A recording whose first wake is gone: the accept that wake ended is never woken, so replay's next landmark is another call (an `fstat`,
/// syscall 339) where the recording has the accept (30). The divergence names both calls.
#[test]
fn a_removed_wake_diverges() {
    let trace = ctlshape();
    let t = rewrite(&trace, "rm", |ev| { let i = first_wake(ev); ev.remove(i); });
    let err = assert_diverges(&t, "syscall mismatch: live (num=339");
    // The recording's next landmark is the accept (30) on the listener the wake would have ended.
    assert!(err.contains("!= recorded (num=30, args=[3, "), "{err}");
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

/// The shape the Entry-wake tamper rows use: thread A parked reading a connection, main computing without blocking while the
/// peer answers, then blocking in a join with a third thread runnable. The wake is taken at the entry of that scheduling decision.
fn entrywake() -> PathBuf {
    let (rec, trace) = record("entrywake");
    assert_eq!(rec.code, Some(0), "entrywake records: {}", rec.stderr);
    trace
}

/// The control of an Entry tamper row: the recording as it was made replays clean, with the output the program printed.
fn assert_replays_clean(trace: &Path) {
    let ok = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
    assert_eq!(ok.code, Some(0), "the unaltered recording replays: {}", ok.stderr);
    assert!(ok.stdout.ends_with(b"peer ended exit=0 said: sent 6 bytes\n"), "{}", String::from_utf8_lossy(&ok.stdout));
}

/// The wake a multi-threaded runtime takes most: a worker parked on an outside read while another thread computes without blocking, the
/// peer answering during the compute. The thread that computes then blocks, and the wake is taken at the entry of that scheduling
/// decision, before any idle wait, so it moves the clock by nothing. Natively the worker reads the moment the peer writes. A third thread
/// that has never run is runnable at that point; where the wake is taken decides who runs next.
#[test]
fn a_wake_taken_while_another_thread_computes_is_an_entry_wake() {
    let (out, trace) = matches_native_keep("entrywake");
    assert_eq!(out, "accepted\nA read 6 bytes\nA waited less than 2 s: yes\npeer ended exit=0 said: sent 6 bytes\n");
    let w = wakes(&trace);
    let (read, accept): (Vec<_>, Vec<_>) = w.iter().partition(|w| ends_the_read(w));
    assert!(accept.len() <= 1 && read.len() == 1, "the read's wake, and at most one for the accept: {w:?}");
    assert!(matches!(read[0].at, WakeAt::Entry), "the read was taken at the entry of main's block, not at an idle pass: {w:?}");
    assert_eq!(read[0].clock, 0, "a look that waits for nothing moves the clock by nothing: {w:?}");
    assert!(read[0].ready.iter().any(|r| matches!(r, WakeReady::Fd { revents, .. } if revents & POLLIN != 0)), "the connection is readable: {w:?}");
    assert!(outside_parks(&trace).iter().any(|&(t, num, _)| t != 0 && matches!(num, 3 | 396)), "thread A's read parked: {:?}", parks(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// The wake retagged from the entry of main's block to an idle pass: the recording says the wake comes with nothing else able to run, but
/// the third thread is runnable at that block, so this replay makes no idle decision there and the wake is left over. (With an unaltered
/// recording the same replay is clean: the control.)
#[test]
fn an_entry_wake_retagged_as_an_idle_wake_diverges() {
    let trace = entrywake();
    assert_replays_clean(&trace);
    let t = rewrite(&trace, "entry-idle", |ev| {
        let i = read_wake(ev);
        let Event::OutsideWake(w) = &mut ev[i] else { unreachable!() };
        assert!(matches!(w.at, WakeAt::Entry), "the wake under test is an Entry wake: {w:?}");
        w.at = WakeAt::Idle { pass: 0 };
    });
    let err = assert_diverges(&t, "the recording has an outside wake after event ");
    assert!(err.contains("where this replay made no matching scheduling decision"), "{err}");
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

/// The wake's clock changed: the wake moves the program's clock by what it says, and the worker measures how long its read took, so a
/// clock of 5 s in a wake that took none makes the program print another line than the one it printed. (With an unaltered recording the
/// same replay is clean: the control.)
#[test]
fn an_entry_wake_with_another_clock_diverges() {
    let trace = entrywake();
    assert_replays_clean(&trace);
    let t = rewrite(&trace, "entry-clock", |ev| {
        let i = read_wake(ev);
        let Event::OutsideWake(w) = &mut ev[i] else { unreachable!() };
        assert!(matches!(w.at, WakeAt::Entry) && w.clock == 0, "the wake under test is an Entry wake, which took no time: {w:?}");
        w.clock = 5 * TICKS_PER_SEC;
    });
    assert_diverges(&t, "syscall mismatch: live (num=397");
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

/// A wake naming a descriptor no replayed thread waits on is a divergence naming the descriptor, and not a wall.
#[test]
fn a_wake_naming_another_descriptor_diverges() {
    let trace = ctlshape();
    let mut named = 0;
    let t = rewrite(&trace, "fd", |ev| {
        let i = first_wake(ev);
        let Event::OutsideWake(w) = &mut ev[i] else { unreachable!() };
        let retrace_trace::WakeReady::Fd { fd, .. } = &mut w.ready[0] else { panic!("the first wake names a descriptor: {w:?}") };
        named = *fd + 1; // the connection the accept will make: no thread waits on it yet
        *fd = named;
    });
    assert_diverges(&t, &format!("outside wake names fd {named}, which no thread waits on in this replay"));
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

/// A wake that comes one event later than it did: where the recording took it, replay's thread is not woken.
#[test]
fn a_wake_moved_one_event_later_diverges() {
    let trace = ctlshape();
    let t = rewrite(&trace, "later", |ev| { let i = first_wake(ev); let w = ev.remove(i); ev.insert(i + 1, w); });
    let err = assert_diverges(&t, "syscall mismatch: live (num=339");
    // The accept the wake ends is not re-issued where the recording has it (30, on the listener).
    assert!(err.contains("!= recorded (num=30, args=[3, "), "{err}");
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

/// A wake that comes one event earlier than it did: replay is at a landmark that blocks nothing, so it makes no scheduling decision
/// there, and the wake is left over. Named as such, where and by how many events it sits.
#[test]
fn a_wake_moved_one_event_earlier_is_left_over() {
    let trace = ctlshape();
    let t = rewrite(&trace, "earlier", |ev| { let i = first_wake(ev); let w = ev.remove(i); ev.insert(i - 1, w); });
    assert_diverges(&t, "the recording has an outside wake after event ");
    let rp = util::run_bounded(util::bin(), &["replay", t.to_str().unwrap()], &[], BOUND);
    assert!(rp.stderr.contains("where this replay made no matching scheduling decision"), "{}", rp.stderr);
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

/// A wake after the recording's last event: the run is whole and every wake it needs is where it was, so replay reaches its end clean,
/// except that the recording holds one more answer from another program than this run ever waited for. That is not a run to call
/// replayed.
#[test]
fn a_wake_after_the_last_event_diverges() {
    let trace = ctlshape();
    let t = rewrite(&trace, "tail", |ev| {
        let w = ev.iter().rev().find(|e| matches!(e, Event::OutsideWake(_))).cloned().expect("a wake");
        // The recording ends in the final snapshot (which a replay compares memory against), after the Exit: the wake goes after both.
        assert!(matches!(ev.last(), Some(Event::FinalMemory { .. })), "the recording ends in its final snapshot");
        ev.push(w);
    });
    assert_diverges(&t, "the recording has an outside wake after event ");
    let rp = util::run_bounded(util::bin(), &["replay", t.to_str().unwrap()], &[], BOUND);
    assert!(rp.stderr.contains("where this replay reached no scheduling point"), "{}", rp.stderr);
    // The control: the same recording unaltered replays clean, with the output the program made.
    let ok = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
    assert_eq!(ok.code, Some(0), "{}", ok.stderr);
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

// ---- M66 task 4: seeking and stepping across a wake ----

/// The recording of `pumpread` and the one wake's key: the landmark index `n` at which replay has applied it, so that `(n, 0)` is the
/// first position after the wake and `(n - 1, k)` is in the window that ends at the landmark before it.
fn pumpread() -> (PathBuf, usize) {
    let (rec, trace) = record("pumpread");
    assert_eq!(rec.code, Some(0), "pumpread records: {}", rec.stderr);
    let decoded = retrace_core::DecodedTrace::load(&trace).unwrap();
    assert_eq!(decoded.wakes().len(), 1, "pumpread holds one wake: {:?}", decoded.wakes());
    let n = *decoded.wakes().keys().next().unwrap();
    // The landmark before the wake is thread B's exit, and the one after is thread A's re-issued read.
    let landmarks = decoded.events();
    assert!(matches!(landmarks[n - 1], Event::Syscall { num: 361, thread, .. } if thread != 0), "B's bsdthread_terminate precedes the wake: {:?}", landmarks[n - 1]);
    assert!(matches!(landmarks[n], Event::Syscall { num: 3 | 396, net: None, .. }), "A's read follows it: {:?}", landmarks[n]);
    (trace, n)
}

/// What a position shows: registers, the running thread, the call the next landmark will be, and every byte of memory.
#[derive(PartialEq)]
struct View { regs: String, thread: u32, call: Option<(u64, [u64; 8])>, mem: (retrace_trace::Regs, Vec<retrace_trace::Region>) }

fn view(s: &mut retrace_core::ReplaySession) -> View {
    View { regs: s.dbg_regs(), thread: s.current_thread(), call: s.peek_syscall(), mem: s.snapshot() }
}

fn holds(mem: &[retrace_trace::Region], needle: &[u8]) -> bool {
    mem.iter().any(|r| r.bytes.windows(needle.len()).any(|w| w == needle))
}

/// `goto` across a wake from a checkpoint equals a cold `goto`: registers, thread, the call pending and all of memory, at the wake's
/// own position, one landmark past it (where thread A's read has put the peer's bytes in its buffer) and inside both windows. A
/// second leg restores a checkpoint taken BEFORE the wake and runs it across, so the session that crosses is `from_checkpoint`'s.
#[test]
fn a_checkpointed_seek_across_a_wake_equals_a_cold_one() {
    let (trace, n) = pumpread();
    // A cache that keeps every position, so the later seeks really restore one taken before the wake.
    let mut cache = retrace_core::CheckpointCache::new(256 * 1024 * 1024, 0);
    let mut seen = Vec::new();
    for (pn, pk) in [(n - 1, 3u64), (n, 0), (n + 1, 0), (n + 1, 5), (n + 1, 9)] {
        // One VM per process: each session is read and dropped before the next opens.
        let warm = { let mut s = retrace_core::checkpointed_seek(&trace, &mut cache, pn, pk).unwrap(); view(&mut s) };
        let cold = { let mut s = retrace_core::seek(&trace, pn, pk).unwrap(); view(&mut s) };
        assert_eq!(warm.regs, cold.regs, "registers at ({pn}, {pk})");
        assert_eq!((warm.thread, warm.call), (cold.thread, cold.call), "thread and pending call at ({pn}, {pk})");
        assert!(warm.mem == cold.mem, "memory and registers at ({pn}, {pk}) match a cold seek");
        seen.push((pn, pk, warm.thread, warm.call.map(|(num, _)| num), holds(&warm.mem.1, b"hello\n")));
    }
    assert!(!cache.is_empty(), "the cache held positions to restore from");
    // The difference the wake makes: at (n, 0) thread A is running and its read is the next call (its window is the call alone), with
    // nothing read yet, and one landmark later the peer's bytes are in A's buffer.
    let (b_thread, a_thread) = (seen[0].2, seen[1].2);
    assert_ne!(b_thread, a_thread, "the thread that blocked is not the one running after the wake: {seen:?}");
    assert!(matches!(seen[1].3, Some(3 | 396)), "the woken thread's read is the next call: {seen:?}");
    assert!(!seen[0].4 && !seen[1].4, "nothing is in A's buffer until its read lands: {seen:?}");
    assert!(seen[2..].iter().all(|p| p.4), "A's read took the peer's bytes: {seen:?}");

    // A checkpoint from before the wake, run across it.
    let before = { let s = retrace_core::seek(&trace, n - 1, 3).unwrap(); assert_eq!(s.landmark(), n - 1); s.checkpoint() };
    for (pn, pk) in [(n, 0u64), (n + 1, 5)] {
        let warm = {
            let mut s = retrace_core::ReplaySession::from_checkpoint(&trace, &before).unwrap();
            assert_eq!(s.landmark(), n - 1, "restored before the wake");
            s.advance_to_landmark(pn).unwrap();
            s.step_insns(pk).unwrap();
            view(&mut s)
        };
        let cold = { let mut s = retrace_core::seek(&trace, pn, pk).unwrap(); view(&mut s) };
        assert_eq!(warm.regs, cold.regs, "registers at ({pn}, {pk}) from a pre-wake checkpoint");
        assert_eq!((warm.thread, warm.call), (cold.thread, cold.call), "thread and pending call at ({pn}, {pk}) from a pre-wake checkpoint");
        assert!(warm.mem == cold.mem, "memory at ({pn}, {pk}) from a pre-wake checkpoint matches a cold seek");
    }
    let _ = std::fs::remove_file(&trace);
}

/// The address of `sym` in a Mach-O (`execdebug_e2e`'s `nm_addr`). The fixture is not slid: its link-time addresses are its run-time ones.
fn nm_addr(bin: &str, sym: &str) -> u64 {
    let b = std::fs::read(bin).unwrap_or_else(|e| panic!("read {bin}: {e}"));
    let le32 = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
    let mut off = 32usize;
    for _ in 0..le32(16) {
        let (cmd, size) = (le32(off), le32(off + 4));
        if cmd == 0x2 { // LC_SYMTAB: symoff, nsyms, stroff, strsize
            let (symoff, nsyms, stroff) = (le32(off + 8), le32(off + 12), le32(off + 16));
            for i in 0..nsyms {
                let e = symoff + i * 16; // nlist_64: n_strx(4) n_type(1) n_sect(1) n_desc(2) n_value(8)
                let name = &b[stroff + le32(e)..];
                let name = &name[..name.iter().position(|&c| c == 0).unwrap()];
                if name == sym.as_bytes() && b[e + 5] != 0 { return u64::from_le_bytes(b[e + 8..e + 16].try_into().unwrap()); }
            }
        }
        off += size;
    }
    panic!("no defined {sym} in {bin}");
}

/// A watch on the cell thread B stores before it sends the go (the go that makes the peer write, which is what A's read waits for): run to
/// the end of the recording, which is past the wake, and `reverse-continue` crosses it back to B's store, on B. The store is where
/// `last-write` says it is.
#[test]
fn reverse_continue_across_a_wake_reaches_the_store_before_it() {
    let (trace, n) = pumpread();
    let cell = nm_addr(retrace_guest::OUTSIDE_DYN, "_g_pump_cell");
    let t = trace.to_str().unwrap();
    let (code, out, err) = util::debug_bounded(t, &format!("continue; watch {cell:#x}; reverse-continue; where"), 120);
    assert_eq!(code, Some(0), "debug ends cleanly. stdout:\n{out}\nstderr:\n{err}");
    let hit = out.lines().find(|l| l.starts_with("hit watch ")).unwrap_or_else(|| panic!("reverse-continue hit the watch:\n{out}"));
    assert!(hit.contains(&format!("{cell:#x}")), "{hit}");
    let at = out.lines().rev().find(|l| l.starts_with("at (")).expect("where");
    let landmark: usize = at.trim_start_matches("at (").split(',').next().unwrap().parse().unwrap();
    assert!(landmark < n, "the store is before the wake ({n}): {at}");
    assert!(at.contains("thread=2") && at.contains("_pump_runner"), "thread B stores, in its function: {at}");
    // `last-write` is the other route to the same store, and the two agree on where it is.
    let pos = at.strip_prefix("at ").and_then(|r| r.split(" pc=").next()).unwrap_or_else(|| panic!("{at}"));
    let (code, lw, err) = util::debug_bounded(t, "continue; last-write g_pump_cell", 120);
    assert_eq!(code, Some(0), "stdout:\n{lw}\nstderr:\n{err}");
    assert!(lw.contains(&format!("on thread 2, {pos}")), "last-write names {pos} on thread 2:\n{lw}");
    let _ = std::fs::remove_file(&trace);
}

/// The `(n, k)` and the thread of a gdbserver `where` line (`at (n, k) phase=… pc=0x… thread=t`, `t` being the gdb thread id: retrace's plus one).
fn where_at(w: &str) -> (usize, u64, u32) {
    let pos = w.strip_prefix("at (").and_then(|r| r.split_once(')')).unwrap_or_else(|| panic!("a where line: {w}")).0;
    let (n, k) = pos.split_once(", ").unwrap_or_else(|| panic!("{w}"));
    let t = w.split("thread=").nth(1).and_then(|r| r.split_whitespace().next()).unwrap_or_else(|| panic!("{w}"));
    (n.parse().unwrap(), k.parse().unwrap(), t.parse().unwrap())
}

/// The gdbserver steps across a wake one instruction at a time, from the trap that ends the window before it to well inside the window
/// after it, and every reply is a stop. The first step past the trap lands at the wake's own position, on the thread the wake made
/// runnable, which is not the thread that was stepped.
#[test]
fn a_gdbserver_step_across_a_wake() {
    use util::rsp::{self as r, Rsp};
    let (trace, n) = pumpread();
    let svc = r::trap_pc(&trace, n - 1);
    let mut c = Rsp::spawn(&trace, &[]);
    assert_eq!(c.send(&format!("Z0,{svc:x},4")), "OK");
    r::continue_to_window(&mut c, n - 1);
    assert_eq!(c.send(&format!("z0,{svc:x},4")), "OK");
    let mut at = where_at(&c.where_());
    assert_eq!(at.0, n - 1, "parked in the window before the wake: {at:?}");
    let mut seen = vec![at];
    for _ in 0..12 {
        let s = c.send(&format!("vCont;s:{:x}", at.2));
        assert!(s.starts_with('T') || s.starts_with('S'), "a step across a wake replies with a stop, never an error: {s}");
        at = where_at(&c.where_());
        seen.push(at);
    }
    let after = seen.iter().position(|p| p.0 == n && p.1 == 0).unwrap_or_else(|| panic!("a step landed at the wake's position ({n}, 0): {seen:?}"));
    assert_ne!(seen[after].2, seen[0].2, "the wake made another thread run, A: {seen:?}");
    assert!(seen[after..].iter().all(|p| p.0 == n || p.0 == n + 1), "the steps go on in the windows after the wake: {seen:?}");
    assert!(seen.last().unwrap().1 > 0 || seen.last().unwrap().0 > n, "the last step is past the wake's position: {seen:?}");
    let _ = std::fs::remove_file(&trace);
}

// ---- M66 task 5: kqueue over outside ends ----

/// What each `kevent` (363) landmark noted, in order: `None` for a kqueue with no mirrored knote, and the host's events it delivered
/// otherwise (an empty list when it delivered none).
fn kevent_calls(trace: &Path) -> Vec<Option<Vec<HostKevent>>> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: 363, net, .. } => Some(match net {
            Some(NetNote::Kevents { events }) => Some(events),
            None => None,
            other => panic!("a kevent landmark carries a Kevents note or none: {other:?}"),
        }),
        _ => None,
    }).collect()
}

/// The `Kqueue` parts of the recording's wakes, with the wake they are in.
fn kqueue_wakes(trace: &Path) -> Vec<(OutsideWake, u64, Vec<HostKevent>)> {
    wakes(trace).into_iter().flat_map(|w| {
        let parts: Vec<_> = w.ready.iter().filter_map(|r| match r { WakeReady::Kqueue { kq, events } => Some((*kq, events.clone())), _ => None }).collect();
        parts.into_iter().map(move |(kq, ev)| (w.clone(), kq, ev))
    }).collect()
}

/// mio's shape: EV_CLEAR|EV_RECEIPT on an outside listener and on each connection it accepts, and a blocking `kevent` for each step while
/// another thread waits 60 s in a timed wait. Under M65 the first `kevent` was a wall (the readiness of a connection to another program is
/// the host's). Now each wait is the wake the other program made: taken at the idle point, with the real time waited and not the 60 s.
#[test]
fn a_mio_shaped_kevent_over_outside_ends_records() {
    let (out, trace) = matches_native_keep("kqmio");
    assert_eq!(out, "register listener: 1 receipt(s), all clean: yes\nstep 1: listener READ eof=0 data=1\n\
                     register c1: 2 receipt(s), all clean: yes\nstep 2: c1 READ eof=0 data=4\nstep 2: c1 WRITE eof=0 data>0\n\
                     step 3: listener READ eof=0 data=1\nregister c2: 1 receipt(s), all clean: yes\nstep 4: c2 READ eof=0 data=4\n\
                     c1 said: one\nc2 said: two\nreply 1 rc=7\nreply 2 rc=7\nstep 5: c1 READ eof=1 data=0\nstep 5: c2 READ eof=1 data=0\n\
                     b woke: signalled\npeer one ended exit=0 said: ok one\npeer two ended exit=0 said: ok two\n");
    let kq = kqueue_wakes(&trace);
    // Steps 1 and 3 wait for a peer whose connect comes 250 ms after its go: a wake each, by construction. The others may find their
    // event already there when the call looks.
    assert!(kq.len() >= 2, "the two connects are wakes: {kq:?}");
    // A wake taken by the entry look records clock 0, and the peer's event may land between the call's own look and that one, so the
    // rows pin what the change makes: some wake is the idle point's after a real wait, and each is one of the two looks and carries events.
    assert!(kq.iter().all(|(w, _, ev)| matches!(w.at, WakeAt::Entry | WakeAt::Idle { .. }) && !ev.is_empty()),
        "each is taken at the entry look or the idle point, and carries events: {kq:?}");
    assert!(kq.iter().any(|(w, _, _)| matches!(w.at, WakeAt::Idle { .. }) && w.clock > 0),
        "at least one is taken at the idle point, after a real wait: {kq:?}");
    let total: u64 = wakes(&trace).iter().map(|w| w.clock).sum();
    assert!(total < 5 * TICKS_PER_SEC, "the clock moved by the peers' waits ({total} ticks), not by B's 60 s ({}): {:?}", 60 * TICKS_PER_SEC, wakes(&trace));
    let listener_reads = kq.iter().filter(|(_, _, ev)| ev.iter().any(|e| e.filter == -1 && e.data == 1 && e.flags & 0x8000 == 0)).count();
    assert!(listener_reads >= 2, "the listener's READ event, one pending connection, woke the waiter twice: {kq:?}");
    // Every guest `kevent` on this kqueue carried a note, since its listener's knote is mirrored from the first registration.
    let calls = kevent_calls(&trace);
    assert!(!calls.is_empty() && calls.iter().all(|c| c.is_some()), "every call on the kqueue notes the host's events: {calls:?}");
    let _ = std::fs::remove_file(&trace);
}

/// A watched outside end is closed while it is registered in a kqueue. With room for one event and two connections writable,
/// record drains both from the host and delivers the first; the second's event waits in the held queue. Closing that connection drops its
/// knote, the guest's and the host's (no EV_DELETE: the host drops it with the descriptor), and the held event goes with it, so a later
/// timed `kevent` returns 0 events at its timeout, as natively.
#[test]
fn closing_a_watched_outside_end_drops_its_knote() {
    let (out, trace) = matches_native_keep("kqclose");
    assert_eq!(out, "accepted both\nregister c1 rc=0\nregister c2 rc=0\nfirst: 1 event(s): c1 WRITE eof=0 data>0\n\
                     after closing c2: 0 event(s)\nafter closing c1: 0 event(s)\npeer one ended exit=5 said: \npeer two ended exit=5 said: \n");
    let calls = kevent_calls(&trace);
    assert_eq!(calls.len(), 5, "five kevent calls: {calls:?}");
    // The two registrations and the call that delivered c1's event, then the two timed calls: c1 is still mirrored at the first, and the
    // second has no mirrored knote left, so it carries no note at all.
    assert_eq!((calls[0].as_ref().map(Vec::len), calls[1].as_ref().map(Vec::len)), (Some(0), Some(0)), "{calls:?}");
    let first = calls[2].as_ref().expect("the call that delivered an event is noted");
    assert!(first.len() == 1 && first[0].filter == -2 && first[0].data > 0 && first[0].flags & 0x8000 == 0, "c1's WRITE event only: {first:?}");
    assert_eq!(calls[3], Some(vec![]), "closing c2 left c1's knote mirrored, and nothing to deliver: {calls:?}");
    assert_eq!(calls[4], None, "closing c1 left no mirrored knote: {calls:?}");
    let _ = std::fs::remove_file(&trace);
}

/// A `kevent` call's note that names a descriptor the call's kqueue holds no knote for is the recording that does not fit: a divergence in
/// the words the poll and select rows have (the note does not fit this call), not a call replay refused that the recording accepted.
#[test]
fn a_kevent_note_naming_a_descriptor_with_no_knote_diverges_as_a_note_that_does_not_fit() {
    let (rec, trace) = record("kqclose");
    assert_eq!(rec.code, Some(0), "kqclose records: {}", rec.stderr);
    let mut named = 0;
    let t = rewrite(&trace, "kevnote", |ev| {
        for e in ev.iter_mut() {
            if let Event::Syscall { num: 363, net: Some(NetNote::Kevents { events }), .. } = e {
                if let Some(h) = events.first_mut() { named = h.fd + 500; h.fd = named; break; }
            }
        }
    });
    assert_ne!(named, 0, "a kevent call delivered a host event");
    let err = assert_diverges(&t, "kevent: the recording's note does not fit this call, so replay cannot take the host's events from it");
    assert!(err.contains(&named.to_string()), "the note's fd is named:\n{err}");
    let ok = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
    assert_eq!(ok.code, Some(0), "the unaltered recording replays clean: {}", ok.stderr);
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

/// Closing a watched end whose event is held, then reusing its number (T0-close's reuse variant). Two connections are registered for READ with room for one event, so record
/// drains both and delivers the first; the second's event waits undelivered. Closing that connection and accepting a new one, which takes
/// its number and registers the same filter, must not hand the new connection the old one's event: the guest's next timed `kevent` ends
/// with none (the new connection has no bytes yet), and the event it gets after its peer sends is the new connection's own, six bytes.
/// Closing is what drops the held event (`reap_held`): the call that looks next finds a knote for that number again.
#[test]
fn a_closed_ends_held_event_is_not_handed_to_the_end_that_reuses_its_number() {
    let (out, trace) = matches_native_keep("kqreuse");
    assert_eq!(out, "accepted both\nregister c1 rc=0\nregister c2 rc=0\nfirst: 1 event(s): c1 READ eof=0 data=4\n\
                     closed c2 and accepted a new connection: it took the number: yes\nregister c3 rc=0\nafter the reuse: 0 event(s)\n\
                     c3's bytes: c3 READ eof=0 data=6\nc3 said: three\nreply rc=9\npeer one ended exit=0 said: \n\
                     peer two ended exit=0 said: \npeer three ended exit=0 said: ok three\n");
    // The host's events the recording carries, in call notes and in wakes: c1's four bytes once and the new connection's six once. The old
    // connection's second event is drained and then dropped, so it is in neither.
    let calls = kevent_calls(&trace);
    let from_calls: Vec<HostKevent> = calls.iter().flatten().flatten().cloned().collect();
    let from_wakes: Vec<HostKevent> = kqueue_wakes(&trace).into_iter().flat_map(|(_, _, ev)| ev).collect();
    let seen: Vec<&HostKevent> = from_calls.iter().chain(&from_wakes).collect();
    assert!(seen.iter().all(|e| e.filter == -1 && e.flags & 0x8000 == 0), "READ events, none at end of file: {seen:?}");
    let mut data: Vec<i64> = seen.iter().map(|e| e.data).collect();
    data.sort_unstable();
    assert_eq!(data, vec![4, 6], "c1's bytes, then the new connection's, and no event for the closed one: {seen:?}");
    let _ = std::fs::remove_file(&trace);
}

/// `EV_ONESHOT` on a listener is not modelled (the model drops a one-shot knote at delivery, before the
/// host's part of the listener's count is read, and the host's knote would stay registered), as before the host mirrored kqueues, whether
/// or not a program outside the process ever connects. A listener whose only client is in the program ends at one clean wall line.
#[test]
fn a_one_shot_on_a_listener_stops_at_one_clean_line() {
    let line = assert_wall("kqoneshot", "the listener has an in-program client\n", "kevent change 0: (ident ",
        ": EV_ONESHOT on a listening socket's filter is not modelled", "threads");
    assert!(line.contains(", filter -1, flags 0x11,"), "the change is the one-shot READ add: {line}");
}

/// A listener with one client in the program and one outside it, both pending: the event's `data` is 2 (the model's count of the one and
/// the host's of the other), and the connections accept in the order they arrived. `outside_first` is the arrival order: the outside client
/// first leaves record holding it (the host's queue was drained to find the program's own connection, so no host event names it), the
/// in-program client first leaves it in the host's queue.
fn mixed(mode: &str, expect: &str, held_first: bool) {
    let (out, trace) = matches_native_keep(mode);
    assert_eq!(out, expect);
    let calls = kevent_calls(&trace);
    let delivered: Vec<&HostKevent> = calls.iter().flatten().flatten().collect();
    assert_eq!(delivered.len(), 1, "one host event, the listener's: {calls:?}");
    // The note carries the host's part of the count only (1, the outside client); the in-program client is the model's, added on both sides.
    assert!(delivered[0].filter == -1 && delivered[0].data == 1 && delivered[0].flags & 0x8000 == 0,
        "{} arrangement: the host part is one connection, the model's one is not recorded: {delivered:?}", if held_first { "held" } else { "host" });
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn a_listener_with_clients_of_both_kinds_counts_both() {
    mixed("kqmixed", "register listener rc=0\npeer says: connected\nwrite rc=7\nevent: listener READ eof=0 data=2\naccepted: outside\n\
                      accepted: inproc\npeer ended exit=0 said: \n", true);
    mixed("kqmixed2", "register listener rc=0\nwrite rc=7\npeer says: connected\nevent: listener READ eof=0 data=2\naccepted: inproc\n\
                       accepted: outside\npeer ended exit=0 said: \n", false);
}

/// R-PAR5: a recorded kqueue wake whose kqueue no thread of this replay is blocked in `kevent` on is a divergence (exit 3, `DIVERGENCE`),
/// never a wall and never a guess, and it names the kqueue. The unaltered recording replays clean.
#[test]
fn a_kqueue_wake_for_a_kqueue_nobody_waits_on_diverges() {
    let (rec, trace) = record("kqmio");
    assert_eq!(rec.code, Some(0), "kqmio records: {}", rec.stderr);
    let mut named = 0;
    let t = rewrite(&trace, "kq", |ev| {
        let i = ev.iter().position(|e| matches!(e, Event::OutsideWake(w) if w.ready.iter().any(|r| matches!(r, WakeReady::Kqueue { .. })))).expect("a kqueue wake");
        let Event::OutsideWake(w) = &mut ev[i] else { unreachable!() };
        let kq = w.ready.iter_mut().find_map(|r| match r { WakeReady::Kqueue { kq, .. } => Some(kq), _ => None }).unwrap();
        named = *kq + 1; // a descriptor the program has open and that no thread waits in kevent on
        *kq = named;
    });
    assert_diverges(&t, &format!("outside wake names kqueue {named}, which no thread waits on in kevent in this replay"));
    let ok = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
    assert_eq!(ok.code, Some(0), "the unaltered recording replays clean: {}", ok.stderr);
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

// ---- M66 task 6: poll and select over outside ends ----

const POLLIN: i16 = 0x1;
const POLLOUT: i16 = 0x4;

/// One poll-family landmark (`poll` 230 and 417, `select` 93 and 407): the call, what it returned, and the host's `revents` its note carries
/// by guest descriptor (`None`: no note).
struct PollCall { num: u64, ret: u64, note: Option<Vec<(u64, i16)>> }

fn poll_calls(trace: &Path) -> Vec<PollCall> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: num @ (230 | 417 | 93 | 407), ret, net, .. } => Some(PollCall { num, ret, note: match net {
            Some(NetNote::Polled { revents }) => Some(revents),
            None => None,
            other => panic!("a poll landmark carries a Polled note or none: {other:?}"),
        } }),
        _ => None,
    }).collect()
}

/// One `Poll` part of a wake: the wake, the thread whose call the part answers, and the host's `revents` for it.
type PollPart = (OutsideWake, u32, Vec<(u64, i16)>);

/// The `Poll` parts of the recording's wakes.
fn poll_wakes(trace: &Path) -> Vec<PollPart> {
    wakes(trace).into_iter().flat_map(|w| {
        let parts: Vec<_> = w.ready.iter().filter_map(|r| match r { WakeReady::Poll { thread, revents } => Some((*thread, revents.clone())), _ => None }).collect();
        parts.into_iter().map(move |(t, r)| (w.clone(), t, r))
    }).collect()
}

/// A poll over a connection to another program and an in-program pipe, a `select` likewise. The program's output is native's, and the
/// recording shows what moved: only the member the host answers is in a call's note (the pipe is the model's, so it is in none), and the
/// peer's write is one wake, taken at the idle point after a real wait. The pipe's wait, ended by a thread's write, is the model's and
/// records no wake.
#[test]
fn a_poll_over_an_outside_end_and_a_pipe_records() {
    let (out, trace) = matches_native_keep("pollmixed");
    assert_eq!(out, "connected\npoll: n=1 conn=0x1 pipe=0\nread: hello\npoll with no wait: n=0\npoll: n=1 conn=0 pipe=0x1\n\
                     poll on the connection alone: n=0, waited at least 150 ms: yes\nbye rc=4\npeer ended exit=0 said: \n");
    let calls = poll_calls(&trace);
    assert_eq!(calls.len(), 4, "four polls: {:?}", calls.iter().map(|c| (c.num, c.ret)).collect::<Vec<_>>());
    let conn: Vec<u64> = calls[0].note.as_ref().expect("a poll over an outside end notes the host's answer").iter().map(|r| r.0).collect();
    assert_eq!(conn.len(), 1, "one descriptor the host answers, the connection, and not the pipe beside it: {conn:?}");
    assert!(calls.iter().all(|c| c.note.as_ref().is_some_and(|n| n.iter().map(|r| r.0).collect::<Vec<_>>() == conn)),
        "every poll's note names the connection and nothing else: {:?}", calls.iter().map(|c| &c.note).collect::<Vec<_>>());
    // The first call found nothing and blocked (the peer answers 250 ms after its go): its note says so, and the wake that ended it is
    // the recording's only one. A blocked call's landmark returns 0, and its real reply is written at the wake.
    assert_eq!((calls[0].ret, calls[0].note.as_deref()), (0, Some(&[(conn[0], 0)][..])), "the first poll blocks with the host not ready");
    let pw = poll_wakes(&trace);
    assert_eq!(pw.len(), 1, "the peer's write is one poll wake: {pw:?}");
    let (w, thread, revents) = &pw[0];
    assert_eq!((*thread, revents.as_slice()), (0, &[(conn[0], POLLIN)][..]), "main's poll, the connection readable: {w:?}");
    assert!(matches!(w.at, WakeAt::Idle { .. }) && w.clock > 0 && w.clock < 5 * TICKS_PER_SEC, "after a real wait for the peer, not the 5 s timeout: {w:?}");
    assert_eq!(wakes(&trace).len(), 1, "the pipe's wait and the timeout record no wake: {:?}", wakes(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// R-FR-I1: a program's standard input and a connection to another program in one `poll`, the shape of every interactive client. With
/// stdin from `/dev/null` the call returns at once, and natively that is `POLLNVAL` (0x20) for stdin (measured: macOS's `poll` answers
/// `/dev/null` so) with the connection quiet. Before M66 this was a wall (`poll (syscall 230) on fd 0, not a guest pipe end`) where the
/// released version recorded it. The host answers both members, and the call's note names stdin beside the connection.
#[test]
fn a_poll_over_stdin_from_dev_null_and_an_outside_end_records() {
    let (out, trace) = matches_native_keep("pollstdin");
    assert_eq!(out, "connected\npoll: n=1 stdin=0x20 conn=0\nread: hello\nbye rc=4\npeer ended exit=0 said: \n");
    let calls = poll_calls(&trace);
    assert_eq!(calls.len(), 1, "one poll: {:?}", calls.iter().map(|c| (c.num, c.ret)).collect::<Vec<_>>());
    let note = calls[0].note.as_ref().expect("the call's note carries the host's answer");
    assert_eq!(note.len(), 2, "stdin and the connection, each once: {note:?}");
    assert_eq!(note.iter().find(|r| r.0 == 0).map(|r| r.1), Some(0x20), "stdin is a member the host answers: {note:?}");
    assert_eq!(calls[0].ret, 1, "the call returned at once with stdin");
    assert!(poll_wakes(&trace).is_empty(), "the poll never waited (only the read after it waits for the peer): {:?}", wakes(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// R-FR-I1: the same set with standard input a pipe nothing writes to, as from a terminal that has not been typed on. Stdin stays quiet and
/// the call waits for the connection: it blocks with both members in the watched set, the peer's line (250 ms after the go) is the one wake,
/// and the wake's part for the call names stdin (not ready) beside the connection (readable).
#[test]
fn a_poll_over_a_quiet_stdin_waits_for_the_outside_end() {
    let (out, trace) = matches_native_keep_with(Stdin::Quiet, "pollstdin");
    assert_eq!(out, "connected\npoll: n=1 stdin=0 conn=0x1\nread: hello\nbye rc=4\npeer ended exit=0 said: \n");
    let calls = poll_calls(&trace);
    assert_eq!(calls.len(), 1, "{:?}", calls.iter().map(|c| (c.num, c.ret)).collect::<Vec<_>>());
    let note = calls[0].note.as_ref().expect("a note").clone();
    assert_eq!(calls[0].ret, 0, "the call blocked: the host had nothing for stdin or the connection");
    assert!(note.len() == 2 && note.iter().all(|r| r.1 == 0), "both members not ready at the call: {note:?}");
    let pw = poll_wakes(&trace);
    assert_eq!(pw.len(), 1, "the peer's line is one wake: {pw:?}");
    let (w, thread, revents) = &pw[0];
    assert_eq!(*thread, 0, "main's poll: {w:?}");
    assert_eq!(revents.iter().find(|r| r.0 == 0).map(|r| r.1), Some(0), "stdin is named, and quiet: {revents:?}");
    assert!(revents.iter().any(|r| r.0 != 0 && r.1 == POLLIN), "the connection is readable: {revents:?}");
    assert!(matches!(w.at, WakeAt::Idle { .. }) && w.clock > 0 && w.clock < 5 * TICKS_PER_SEC, "after a real wait for the peer, not the 5 s timeout: {w:?}");
    let _ = std::fs::remove_file(&trace);
}

/// R-FR-I1: a `select` over a regular file (in the read and the write sets) and a connection. A regular file is ready for both at once,
/// natively and from the host, and the connection is quiet, so the call counts two and the connection's bit stays clear.
#[test]
fn a_select_over_a_regular_file_and_an_outside_end_records() {
    let (out, trace) = matches_native_keep("selectfile");
    assert_eq!(out, "connected\nselect: n=2 file read=1 write=1 conn=0\nread: hello\nbye rc=4\npeer ended exit=0 said: \n");
    let calls = poll_calls(&trace);
    assert_eq!(calls.len(), 1);
    assert!(matches!(calls[0].num, 93 | 407), "a select: {}", calls[0].num);
    let note = calls[0].note.as_ref().expect("a note");
    assert_eq!(note.len(), 2, "the file and the connection: {note:?}");
    assert!(note.iter().any(|r| r.1 & (POLLIN | 4) == (POLLIN | 4)), "the file is ready for both: {note:?}");
    let _ = std::fs::remove_file(&trace);
}

/// A set of a child's pipe and an outside end, with another thread runnable: natively the worker prints while main waits, and its go is
/// what makes the peer write. Before M66 this set was one forwarded host wait that froze the other thread, so the go was never sent.
/// Now both are members the host answers (a pipe a child holds counts when the set holds a socket), and the one wake the peer's line made
/// names both, with only the connection ready.
#[test]
fn a_poll_over_a_childs_pipe_and_an_outside_end_lets_another_thread_run() {
    let (out, trace) = matches_native_keep("pollchild");
    assert_eq!(out, "connected\nworker\npoll: n=1 the child's pipe: not ready, the connection: ready\nread: hello\nbye rc=4\npeer ended exit=0 said: \n");
    let calls = poll_calls(&trace);
    assert_eq!(calls.len(), 1, "one poll: {:?}", calls.iter().map(|c| (c.num, c.ret)).collect::<Vec<_>>());
    let note = calls[0].note.as_ref().expect("the host answers this set");
    assert_eq!((calls[0].ret, note.len(), note.iter().all(|r| r.1 == 0)), (0, 2, true),
        "main blocks, and the host had neither the child's pipe nor the connection ready: {note:?}");
    let pw = poll_wakes(&trace);
    assert_eq!(pw.len(), 1, "one wake: {pw:?}");
    let (w, thread, revents) = &pw[0];
    assert_eq!(*thread, 0, "main's poll is woken: {w:?}");
    assert!(w.thread != 0, "taken when the worker ended, since main was blocked: {w:?}");
    assert_eq!(revents.iter().map(|r| r.0).collect::<Vec<_>>(), note.iter().map(|r| r.0).collect::<Vec<_>>(), "the call's two members, in its order: {revents:?}");
    assert_eq!((revents[0].1, revents[1].1 & POLLIN != 0), (0, true), "the connection is readable and the child's pipe is not: {revents:?}");
    let _ = std::fs::remove_file(&trace);
}

/// `select` over the same two kinds: the answers are native's, the host's `revents` are what a call's note holds for the connection (a
/// write set's `POLLOUT` included), and the wake for the peer's write is the only one.
#[test]
fn a_select_over_an_outside_end_and_a_pipe_records() {
    let (out, trace) = matches_native_keep("selectmixed");
    assert_eq!(out, "connected\nselect: n=1 conn=1 pipe=0\nread: hello\nselect with no wait: n=0\nselect: n=1 conn=0 pipe=1\n\
                     select for writing: n=1 conn=1\nselect on the connection alone: n=0, waited at least 150 ms: yes\nbye rc=4\npeer ended exit=0 said: \n");
    let calls = poll_calls(&trace);
    assert_eq!(calls.len(), 5, "five selects: {:?}", calls.iter().map(|c| (c.num, c.ret)).collect::<Vec<_>>());
    assert!(calls.iter().all(|c| matches!(c.num, 93 | 407)), "{:?}", calls.iter().map(|c| c.num).collect::<Vec<_>>());
    let conn = calls[0].note.as_ref().expect("a select over an outside end notes the host's answer")[0].0;
    assert!(calls.iter().all(|c| c.note.as_ref().is_some_and(|n| n.len() == 1 && n[0].0 == conn)), "the connection is the one member the host answers: {:?}",
            calls.iter().map(|c| &c.note).collect::<Vec<_>>());
    // The write-set call is answered at once from the host's `POLLOUT`, which the note carries.
    assert_eq!((calls[3].ret, calls[3].note.as_deref()), (1, Some(&[(conn, POLLOUT)][..])), "select for writing: {:?}", calls[3].note);
    let pw = poll_wakes(&trace);
    assert_eq!(pw.len(), 1, "the peer's write is one poll wake: {pw:?}");
    assert_eq!((pw[0].1, pw[0].2.as_slice()), (0, &[(conn, POLLIN)][..]), "{pw:?}");
    let _ = std::fs::remove_file(&trace);
}

/// A `select` that fails (`EBADF` for a descriptor that is not open) after record has looked at the host for a
/// listener beside it. The landmark must still carry the host's note, because replay recomputes that the set holds a descriptor the host
/// answers and demands one. Without it a valid recording replayed to a divergence ("gives no answer for fd N").
#[test]
fn a_select_that_fails_on_a_closed_descriptor_beside_a_listener_replays() {
    let (out, trace) = matches_native_keep("selectbad");
    assert_eq!(out, "select: n=-1 errno=9\n");
    let calls = poll_calls(&trace);
    assert_eq!(calls.len(), 1, "one select: {:?}", calls.iter().map(|c| (c.num, c.ret)).collect::<Vec<_>>());
    assert_eq!(calls[0].ret, 9, "it failed with EBADF");
    let note = calls[0].note.as_ref().expect("the failed call still notes what the host answered for the listener");
    assert!(note.len() == 1 && note[0].1 == 0, "the listener's host revents, none: {note:?}");
    let _ = std::fs::remove_file(&trace);
}

/// R-T6: a recorded poll wake for a thread that is not blocked in `poll` or `select` is a divergence (exit 3, `DIVERGENCE`), never a wall and
/// never a guess, and it names the thread. The unaltered recording replays clean.
#[test]
fn a_poll_wake_for_a_thread_not_in_poll_diverges() {
    let (rec, trace) = record("pollchild");
    assert_eq!(rec.code, Some(0), "pollchild records: {}", rec.stderr);
    let mut named = 0;
    let t = rewrite(&trace, "poll", |ev| {
        let i = ev.iter().position(|e| matches!(e, Event::OutsideWake(w) if w.ready.iter().any(|r| matches!(r, WakeReady::Poll { .. })))).expect("a poll wake");
        let Event::OutsideWake(w) = &mut ev[i] else { unreachable!() };
        let thread = w.ready.iter_mut().find_map(|r| match r { WakeReady::Poll { thread, .. } => Some(thread), _ => None }).unwrap();
        named = *thread + 1; // the worker: it exists, and it is not blocked in poll
        *thread = named;
    });
    assert_diverges(&t, &format!("outside wake names the poll or select of thread {named}, which that thread is not blocked in in this replay"));
    let ok = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
    assert_eq!(ok.code, Some(0), "the unaltered recording replays clean: {}", ok.stderr);
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&trace));
}

/// A recorded poll wake whose `revents` name a descriptor that is not one of the call's host members is a divergence with its own
/// detail, and so is a call's note that names one: each is checked against the model before anything changes.
#[test]
fn a_poll_wake_or_note_naming_a_descriptor_the_call_does_not_hold_diverges() {
    let (rec, trace) = record("pollchild");
    assert_eq!(rec.code, Some(0), "pollchild records: {}", rec.stderr);
    let mut named = 0;
    let t = rewrite(&trace, "pollfd", |ev| {
        let i = ev.iter().position(|e| matches!(e, Event::OutsideWake(w) if w.ready.iter().any(|r| matches!(r, WakeReady::Poll { .. })))).expect("a poll wake");
        let Event::OutsideWake(w) = &mut ev[i] else { unreachable!() };
        let revents = w.ready.iter_mut().find_map(|r| match r { WakeReady::Poll { revents, .. } => Some(revents), _ => None }).unwrap();
        named = revents.iter().map(|r| r.0).max().unwrap() + 1; // an open-or-not descriptor that is not in the set
        revents[1].0 = named;
    });
    assert_diverges(&t, &format!("outside wake for the poll or select of thread 0 names fd {named}, which is not one of its descriptors the host answers"));
    // The call's note: the same descriptor in the landmark's own `Polled`.
    let n = rewrite(&trace, "pollnote", |ev| {
        for e in ev.iter_mut() {
            if let Event::Syscall { num: 230 | 417, net: Some(NetNote::Polled { revents }), .. } = e { revents[1].0 = named; }
        }
    });
    // Its own wording: the recording's note is what does not fit, and the call is not "refused" (`assert_diverges` forbids that wording).
    let err = assert_diverges(&n, "the recording's note does not fit this call, so replay cannot take the host's answer from it");
    assert!(err.contains(&format!("names fd {named}, which is not one of its descriptors the host answers")), "the note's fd is named:\n{err}");
    let ok = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
    assert_eq!(ok.code, Some(0), "the unaltered recording replays clean: {}", ok.stderr);
    let _ = (std::fs::remove_file(&t), std::fs::remove_file(&n), std::fs::remove_file(&trace));
}
