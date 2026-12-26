// M65 task 5a gate: a TCP server and client in one program record and replay. Each mode of
// `crates/retrace-guest/c/tcp_dyn.c` is run natively, recorded and replayed twice, and the guest's own lines
// are the assertion: record's stdout, stderr and exit equal native's, and both replays equal the recording.
// The fixture prints errno names, never ports, addresses or absolute descriptors. Before M65 the first `bind`
// was a wall. Every run is bounded so that a regression fails rather than stalls.
mod util;

use retrace_trace::Event;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const BOUND: u64 = 180;
/// The docs every wall line links to, spelled out as cleanfail_e2e spells it.
const WALLS: &str = "https://github.com/NMitchem/retrace/blob/main/docs/walls.md";

fn native(args: &[&str]) -> util::Bounded { util::run_bounded(retrace_guest::TCP_DYN, args, &[], BOUND) }

fn trace_path() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!("retrace-tcp-{}-{}.bin", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

fn record(args: &[&str]) -> (util::Bounded, PathBuf) { record_bounded(args, BOUND) }

fn record_bounded(args: &[&str], secs: u64) -> (util::Bounded, PathBuf) {
    let trace = trace_path();
    let mut argv = vec!["record", "-o", trace.to_str().unwrap(), retrace_guest::TCP_DYN];
    argv.extend_from_slice(args);
    (util::run_bounded(util::bin(), &argv, &[], secs), trace)
}

/// `matches_native_keep`, then the recording is deleted (TMPDIR fills during the gate). Returns the output.
fn matches_native(args: &[&str]) -> String {
    let (out, trace) = matches_native_keep(args);
    let _ = std::fs::remove_file(&trace);
    out
}

/// Native, then record and two replays: stdout, stderr and the exit code agree in all four, and nothing stops
/// at a wall. Returns the output and the recording's path, which the caller deletes.
fn matches_native_keep(args: &[&str]) -> (String, PathBuf) { matches_native_showing(args, "") }

/// `matches_native_keep`, against a native run whose stdout holds `shows`: native is run until one does, at most
/// 20 times, and the row fails if none does. It is for a line that macOS decides anew in each run and the model
/// does not.
fn matches_native_showing(args: &[&str], shows: &str) -> (String, PathBuf) {
    let mode = args.join(" ");
    let n = (0..20)
        .map(|_| {
            let n = native(args);
            assert!(n.code.is_some(), "{mode}: native hung");
            n
        })
        .find(|n| String::from_utf8_lossy(&n.stdout).contains(shows))
        .unwrap_or_else(|| panic!("{mode}: none of 20 native runs printed {shows:?}"));
    let (rec, trace) = records_and_replays(args);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!((rec.code, out.as_str(), rec.stderr.as_str()),
               (n.code, String::from_utf8_lossy(&n.stdout).as_ref(), n.stderr.as_str()), "{mode}: record against native");
    (out, trace)
}

/// Record and two replays, which agree with the record in stdout and the exit code, and nothing stops at a wall.
/// Returns the record's run and the recording's path, which the caller deletes.
fn records_and_replays(args: &[&str]) -> (util::Bounded, PathBuf) {
    let mode = args.join(" ");
    let (rec, trace) = record(args);
    assert!(!rec.stderr.contains("retrace: unsupported:"), "{mode}: no wall. stderr:\n{}", rec.stderr);
    assert!(!rec.stderr.contains("internal error"), "{mode}: no bug banner. stderr:\n{}", rec.stderr);
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice(), rp.stderr.as_str()), (rec.code, rec.stdout.as_slice(), ""),
                   "{mode}: replay {k}");
    }
    (rec, trace)
}

macro_rules! row {
    ($name:ident, $mode:literal) => {
        #[test]
        fn $name() { matches_native(&[$mode]); }
    };
}

row!(selfpair_matches_native, "selfpair");
row!(kq1_matches_native, "kq1");
row!(refused_matches_native, "refused");
row!(addrinuse_matches_native, "addrinuse");
row!(wildcard4_matches_native, "wildcard4");
row!(wildcard6_matches_native, "wildcard6");
row!(v6_matches_native, "v6");
row!(peek_matches_native, "peek");
// Final review: a blocking read after the peer's `shutdown(SHUT_WR)` returns 0 at once (it was a false wall), a
// reader parked before the shutdown is woken by it, an end's own `shutdown(SHUT_RD)` makes its reads 0, and a
// timeout set before `connect` applies to the connected end. Each matches native, whose lines are the assertion.
row!(shutrd_matches_native, "shutrd");
row!(shutwake_matches_native, "shutwake");
row!(ownshutrd_matches_native, "ownshutrd");
row!(pretimeo_matches_native, "pretimeo");
// Task 10c, measured on macOS 27.2: an end discards the bytes it held at its own `shutdown(SHUT_RD)`, so its close is
// a FIN and the peer is not reset; a write that reaches an end which shut its read side (still open) resets the
// writer; and the proxy's shape, a thread parked in a read whose peer shuts down and closes, wakes with 0.
row!(shutrdclose_matches_native, "shutrdclose");
row!(shutrdwrclose_matches_native, "shutrdwrclose");
row!(shutrdlate_matches_native, "shutrdlate");
row!(shutclosewake_matches_native, "shutclosewake");

/// Review Focus 3: closing an end that holds unread bytes resets the peer, so its read is the kernel's
/// ECONNRESET and not a timing-dependent 0. The literal is native's.
#[test]
fn rst_matches_native() {
    let out = matches_native(&["rst"]);
    assert!(out.contains("client poll in=1 hup=1\nread rc=-1 errno=ECONNRESET\nread again rc=0\nwrite rc=-1 errno=EPIPE\nSO_ERROR=0\n"), "{out}");
}

/// Review Focus 4: a listener closed with a connection pending resets that connection; native's client reads
/// ECONNRESET, then 0.
#[test]
fn dropped_matches_native() {
    let out = matches_native(&["dropped"]);
    assert!(out.contains("client poll in=1 hup=1\nread rc=-1 errno=ECONNRESET\nread again rc=0\nwrite rc=-1 errno=EPIPE\nSO_ERROR=0\n"), "{out}");
}

/// 0.5.1: the program's own client resets (SO_LINGER 0) before the program accepts. Record took the connection off the host's
/// queue at the connect and holds it, and by the accept the reset has taken the host's name for its peer (`getpeername` is EINVAL,
/// measured on macOS 27.2). Natively the accept still returns it with the client's address, then ECONNRESET and 0; before 0.5.1 record
/// asked the host for the peer at the accept and ended with the bug banner, exit 70. The accept stays an in-program one.
#[test]
fn the_programs_own_client_resetting_before_the_accept_matches_native() {
    let (out, trace) = matches_native_keep(&["rstown"]);
    assert_eq!(out, "connect rc=-1 errno=EINPROGRESS\nclient writable=1\nlinger rc=0\nclose client rc=0\n\
                     accept ok len=16 fam=inet ip=127.0.0.1\nread rc=-1 errno=ECONNRESET\nread again rc=0\n");
    let accepts: Vec<_> = net_notes(&trace).into_iter().filter(|(num, _)| *num == 30).map(|(_, n)| n).collect();
    assert_eq!(accepts, vec![retrace_trace::NetNote::Accepted(retrace_trace::AcceptFrom::InProgram)]);
    let _ = std::fs::remove_file(&trace);
}

/// A copy of `trace` with the first event `edit` accepts rewritten; `Writer` re-frames every record, so only the
/// content lies.
fn tamper(trace: &Path, tag: &str, mut edit: impl FnMut(&mut Event) -> bool) -> PathBuf {
    let mut ev = retrace_trace::Reader::open(trace).unwrap();
    assert!(ev.iter_mut().any(&mut edit), "no event in {} to tamper", trace.display());
    let out = trace.with_extension(format!("{tag}.tampered.bin"));
    let mut w = retrace_trace::Writer::create(&out).unwrap();
    for e in &ev { w.append(e).unwrap(); }
    out
}

/// One byte of the first `recvfrom`'s write moved. The guest keeps what it read in a static buffer, and replay
/// compares guest memory with the recording's at exit, so that final memory compare is what reports the
/// divergence; the console bytes the guest printed are not what catches it.
#[test]
fn a_tampered_recv_diverges() {
    let (_, trace) = matches_native_keep(&["peek"]);
    let t = tamper(&trace, "recv", |e| match e {
        Event::Syscall { num, err, writes, .. } if matches!(*num, 29 | 403) && !*err && !writes.is_empty() => {
            writes[0].bytes[0] ^= 1;
            true
        }
        _ => false,
    });
    let rp = util::run_bounded(util::bin(), &["replay", t.to_str().unwrap()], &[], BOUND);
    assert_eq!(rp.code, Some(3), "a tampered recvfrom write must be a divergence: {}", rp.stderr);
    assert!(rp.stderr.contains("DIVERGENCE"), "{}", rp.stderr);
    let _ = std::fs::remove_file(&t);
    let _ = std::fs::remove_file(&trace);
}

/// The socket calls and the I/O around them, as `(num, ret, err)`. Process start-up carries values that differ
/// between any two runs (pids, mach port names), which are not what this row is about.
const SOCKET_CALLS: [u64; 14] = [97, 104, 106, 98, 30, 404, 134, 3, 396, 4, 397, 230, 92, 6];

fn returns(trace: &Path) -> Vec<(u64, u64, bool)> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num, ret, err, .. } if SOCKET_CALLS.contains(&num) => Some((num, ret, err)),
        _ => None,
    }).collect()
}

/// Ports and the kernel's timing differ between two recordings; what the program was answered does not.
#[test]
fn two_recordings_have_the_same_returns() {
    let (_, a) = matches_native_keep(&["selfpair"]);
    let (_, b) = matches_native_keep(&["selfpair"]);
    let (ra, rb) = (returns(&a), returns(&b));
    assert!(ra.iter().any(|c| c.0 == 98) && ra.iter().any(|c| c.0 == 30) && ra.len() > 20, "a real recording: {ra:?}");
    assert_eq!(ra, rb);
    let _ = (std::fs::remove_file(&a), std::fs::remove_file(&b));
}

/// The record must have kept the listener's host address: the note is on the `listen` landmark. M66: the program's `poll` over its own
/// listener carries a note too, since a listener is a descriptor the host answers beside the model (a connection from outside is
/// the host's): the host's `revents` for it, here 0, because the program's own client was taken off the host's queue and is the model's.
#[test]
fn the_listen_landmark_carries_the_bound_address() {
    let (_, trace) = matches_native_keep(&["selfpair"]);
    let notes: Vec<_> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num, net: Some(n), .. } => Some((num, n)),
        _ => None,
    }).collect();
    let nums: Vec<u64> = notes.iter().map(|(n, _)| *n).collect();
    assert_eq!(nums, [106, 98, 230, 30], "listen, connect, the poll over the listener, accept carry a note: {notes:?}");
    assert!(matches!(&notes[0].1, retrace_trace::NetNote::Bound { addr } if addr.len() >= 16 && addr[1] == 2), "{:?}", notes[0]);
    assert!(matches!(&notes[1].1, retrace_trace::NetNote::Connect(retrace_trace::ConnectVerdict::InProgram { .. })), "{:?}", notes[1]);
    assert!(matches!(&notes[2].1, retrace_trace::NetNote::Polled { revents } if revents.len() == 1 && revents[0].1 == 0), "{:?}", notes[2]);
    assert!(matches!(&notes[3].1, retrace_trace::NetNote::Accepted(retrace_trace::AcceptFrom::InProgram)), "{:?}", notes[3]);
    let _ = std::fs::remove_file(&trace);
}

fn retrace_lines(stderr: &str) -> Vec<&str> { stderr.lines().filter(|l| l.starts_with("retrace:")).collect() }

/// cleanfail_e2e's guest-wall checks: the output before the wall, one `retrace: unsupported:` line ending in
/// the anchor, exit 4, and a replay ending at the incomplete-recording line.
fn assert_wall(mode: &str, stdout: &str, starts: &str, contains: &str, anchor: &str) {
    assert_wall_args(&[mode], BOUND, stdout, starts, contains, anchor);
}

/// `assert_wall` for a mode with arguments, and with its own bound on the recording (a wall that is reached by a
/// wait must be reached in far less than the program's own timer, or a regression takes that long).
fn assert_wall_args(args: &[&str], bound: u64, stdout: &str, starts: &str, contains: &str, anchor: &str) -> String {
    let mode = args[0];
    let (rec, trace) = record_bounded(args, bound);
    assert!(rec.code.is_some(), "{mode}: the recording did not end within {bound} s. stderr:\n{}", rec.stderr);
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

#[test]
fn udp_bind_is_a_wall() {
    assert_wall("udpbind", "before the bind\n", "bind of a datagram socket (fd ", "): only stream sockets are modelled", "syscalls");
}

#[test]
fn unix_bind_is_a_wall() {
    assert_wall("unixbind", "before the bind\n",
        "bind of a Unix-domain socket path: a listener is modelled for TCP over IPv4 and IPv6 only", "", "syscalls");
}

/// T0-backlog: a connect that finds the listener's accept queue full is a wall before it is forwarded, because
/// native resets the overflow at a racy moment. Both calls would have connected on a larger queue.
#[test]
fn a_full_backlog_is_a_wall() {
    assert_wall("backlog", "first connect\nconnect rc=-1 errno=EINPROGRESS\nsecond connect\n", "connect on fd ",
        ": the listener's backlog is full; waiting for a slot is not modelled", "threads");
}

row!(writev_matches_native, "writev");
row!(sigpipe_nosig_matches_native, "sigpipe_nosig");

/// M65 (T0-census): hyper writes with `writev`, one to three entries. Each call's recorded return is the whole
/// total, and the bytes come back through `readv`.
#[test]
fn writev_returns_the_totals() {
    let (_, trace) = matches_native_keep(&["writev"]);
    let rets: Vec<u64> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: 121 | 412, ret, err: false, .. } => Some(ret),
        _ => None,
    }).collect();
    assert_eq!(rets, [5, 10, 16, 16], "the writev returns");
    let _ = std::fs::remove_file(&trace);
}

/// M55's SIGPIPE precedent on a TCP end: with the default disposition the second write ends the process with 141
/// as native does, the output flushed before it, and the recording ends at a terminal SIGPIPE.
#[test]
fn the_default_sigpipe_on_a_tcp_end_ends_the_process_with_141() {
    let n = native(&["sigpipe"]);
    assert_eq!(n.code, Some(141), "native dies of SIGPIPE");
    let (rec, trace) = record(&["sigpipe"]);
    assert_eq!((rec.code, rec.stdout.as_slice()), (Some(141), n.stdout.as_slice()), "stderr:\n{}", rec.stderr);
    assert!(String::from_utf8_lossy(&n.stdout).ends_with("first write rc=1\n"), "{}", String::from_utf8_lossy(&n.stdout));
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice()), (Some(141), rec.stdout.as_slice()), "replay {k}: {}", rp.stderr);
    }
    let ev = retrace_trace::Reader::open(&trace).unwrap();
    let last = ev.iter().rev().find(|e| !matches!(e, Event::Snapshot { .. })).unwrap();
    assert!(matches!(last, Event::Signal { sig: 13, .. }), "the terminal is SIGPIPE: {last:?}");
    let writes: Vec<(u64, bool)> = ev.iter().filter_map(|e| match e {
        Event::Syscall { num: 4 | 397, ret, err, args, .. } if args[2] == 1 => Some((*ret, *err)),
        _ => None,
    }).collect();
    assert_eq!(writes[writes.len() - 2..], [(1, false), (32, true)], "the first write is accepted, the second is EPIPE: {writes:?}");
    let _ = std::fs::remove_file(&trace);
}

/// Task 4's minor: the write that resets an end gives its own EV_CLEAR knotes the edges native gives them.
#[test]
fn kqreset_matches_native() {
    let out = matches_native(&["kqreset"]);
    assert!(out.contains("after write: n=2 [C read eof=1 data=0] [C write eof=1 data=>1]\n"), "{out}");
}

/// The model's buffer holds TCP_CAPACITY bytes, and the host's is larger: a 1 MiB write on a non-blocking end is
/// short by the model's count, and the writes after it are EAGAIN without reaching the host. The guest prints only
/// what native prints too; the exact numbers are in the recording. Natively macOS takes the first write whole in
/// some runs, so the run compared with is one where it did not.
#[test]
fn a_write_past_the_model_buffer_is_short_by_the_model_and_ends_in_eagain() {
    let (out, trace) = matches_native_showing(&["fill"], "first write short: yes\n");
    assert!(out.contains("first write short: yes\nends in EAGAIN: yes\n"), "{out}");
    let writes: Vec<(u64, bool, u64)> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: 4 | 397, ret, err, args, .. } if args[2] >= 1000 => Some((ret, err, args[2])),
        _ => None,
    }).collect();
    assert_eq!(writes[0], (262144, false, 1 << 20), "the first write: the model's capacity, not the host's: {:?}", &writes[..2.min(writes.len())]);
    assert!(writes.last().is_some_and(|w| w.1 && w.0 == 35), "a recorded EAGAIN ends the run: {:?}", writes.last());
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn a_buffer_option_on_a_tcp_end_is_a_wall() {
    assert_wall("setbuf", "connect rc=-1 errno=EINPROGRESS\naccept ok\nbefore the setsockopt\n",
        "setsockopt SO_SNDBUF on a TCP connection inside the program (fd ",
        "): the model's buffer sizes would no longer match the host's", "syscalls");
}

/// The clipped writev: three spans of a pattern over the model's capacity, cut inside the last span. The guest reads
/// the bytes back and checks the pattern across the span boundaries (a wrong skip or cut writes the wrong bytes);
/// the recording must hold exactly TCP_CAPACITY, and a recorded EAGAIN must follow.
#[test]
fn a_clipped_writev_is_exact_and_reads_back_whole() {
    let (out, trace) = matches_native_keep(&["fillv"]);
    assert!(out.contains("first writev wrote: yes\npattern ok: yes\nends in EAGAIN: yes\n"), "{out}");
    let writes: Vec<(u64, bool)> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: 121 | 412, ret, err, .. } => Some((ret, err)),
        _ => None,
    }).collect();
    assert_eq!(writes[0], (262144, false), "{:?}", &writes[..2.min(writes.len())]);
    assert!(writes.last().is_some_and(|w| w.1 && w.0 == 35), "a recorded EAGAIN ends the run: {:?}", writes.last());
    let _ = std::fs::remove_file(&trace);
}

/// R-T5b-exact: replay compares the model's answer. The first write's recorded return is 262143, not the
/// model's 262144, so replay stops as a divergence. Native is not asked: the recording, complete and replayed as
/// it is, is the control.
#[test]
fn a_tampered_clipped_write_return_diverges() {
    let (rec, trace) = records_and_replays(&["fill"]);
    assert_eq!((rec.code, rec.stderr.as_str()), (Some(0), ""), "record");
    let t = tamper(&trace, "clip", |e| match e {
        Event::Syscall { num: 4 | 397, ret, err: false, args, .. } if args[2] == 1 << 20 && *ret == 262144 => {
            *ret = 262143;
            true
        }
        _ => false,
    });
    let rp = util::run_bounded(util::bin(), &["replay", t.to_str().unwrap()], &[], BOUND);
    assert_eq!(rp.code, Some(3), "a tampered clipped return must be a divergence: {}", rp.stderr);
    assert!(rp.stderr.contains("DIVERGENCE"), "{}", rp.stderr);
    let _ = std::fs::remove_file(&t);
    let _ = std::fs::remove_file(&trace);
}

// ---- M65 task 6: a blocking call that waits for another thread of the program parks its thread ----

// A server thread's blocking accept waits for the client thread's connect; hello goes over and its echo back.
row!(blocking_matches_native, "blocking");

// A blocking write of 2 * TCP_CAPACITY + 12345 bytes moves in pieces while a thread reads it in 7000-byte chunks.
row!(bigwrite_matches_native, "bigwrite");

// The same bytes through one writev of three entries (200000, 200000, 136633): the pieces of 262144 cut inside the
// second and third entries, and the reader checks the pattern across the cuts.
row!(bigwritev_matches_native, "bigwritev");

/// SO_RCVTIMEO and SO_SNDTIMEO (T0-timeo): the recv with nothing sent is EAGAIN after the timeout, and the send with
/// no reader moves bytes before it times out.
#[test]
fn timeo_matches_native() {
    let out = matches_native(&["timeo"]);
    assert!(out.contains("recv rc=-1 errno=EAGAIN\nrecv waited the timeout: yes\n"), "{out}");
}

/// The wait is on the synthetic clock: a 25 s timeout is recorded in well under 20 s of host time. Were the recorder to
/// sleep for it, the bounded run would be killed.
#[test]
fn a_timeout_is_not_waited_for_on_the_host() {
    let trace = trace_path();
    let rec = util::run_bounded(util::bin(), &["record", "-o", trace.to_str().unwrap(), retrace_guest::TCP_DYN, "timeo", "25"], &[], 20);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!(rec.code, Some(0), "the recording ended inside its bound. stdout:\n{out}\nstderr:\n{}", rec.stderr);
    assert!(out.contains("recv rc=-1 errno=EAGAIN\nrecv waited the timeout: yes\n"), "{out}");
    let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], 20);
    assert_eq!((rp.code, rp.stdout.as_slice()), (Some(0), rec.stdout.as_slice()), "replay: {}", rp.stderr);
    let _ = std::fs::remove_file(&trace);
}

/// Review Focus 1: a reader parked in a blocking read wakes when its peer closes, and reads end of file.
#[test]
fn a_parked_reader_wakes_at_its_peers_close() {
    let out = matches_native(&["closewake"]);
    assert_eq!(out, "read 0\n");
}

/// Review Focus 2: closing one dup of an end is not end of file, so the reader stays parked until the other copy writes.
#[test]
fn closing_one_dup_is_not_end_of_file() {
    let out = matches_native(&["dupclose"]);
    assert_eq!(out, "one copy closed\nread 1\n");
}

/// A handled signal to a thread parked in a socket call is a wall: whether the call is interrupted or restarted is
/// not modelled. The signal is raised after the thread parked, by main.
#[test]
fn a_handled_signal_to_a_parked_socket_call_is_a_wall() {
    assert_wall("parksig", "before the signal\n", "a handled signal (SIGUSR1) to thread ",
        ", blocked in recvfrom on a socket: whether the call is interrupted or restarted is not modelled", "signals");
}

/// Every event of `trace` with its landmark index (the replay session's `idx`). An `OutsideWake` is not a landmark, so it is
/// left out and the indexes after it are the session's.
fn indexed(trace: &Path) -> Vec<(usize, Event)> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter(|e| !matches!(e, Event::OutsideWake(_))).enumerate().collect()
}

/// A checkpoint at `(from, 0)`, continued to `to`, must equal a cold seek to `(to, 0)`: the thread, the registers, the
/// parked thread's saved context, the box state (the guest sockets and what the parked calls remember) and memory.
fn warm_matches_cold(trace: &Path, from: usize, to: usize) -> String {
    use retrace_core::ReplaySession;
    let cp = retrace_core::seek(trace, from, 0).unwrap().checkpoint();
    let warm = {
        let mut s = ReplaySession::from_checkpoint(trace, &cp).unwrap();
        s.advance_to_landmark(to).unwrap_or_else(|d| panic!("warm: diverged at {}: {}", d.landmark, d.detail));
        (s.current_thread(), s.dbg_regs(), s.dbg_regs_of(0), s.dbg_regs_of(1), s.dbg_fp_regs(), s.dbg_internal_state(), s.snapshot().1)
    };
    let cold = retrace_core::seek(trace, to, 0).unwrap();
    assert_eq!(warm.0, cold.current_thread(), "thread: checkpointed vs cold");
    assert_eq!(warm.1, cold.dbg_regs(), "registers: checkpointed vs cold");
    assert_eq!((warm.2, warm.3), (cold.dbg_regs_of(0), cold.dbg_regs_of(1)), "the saved contexts: checkpointed vs cold");
    assert_eq!(warm.4, cold.dbg_fp_regs(), "FP/SIMD: checkpointed vs cold");
    assert_eq!(warm.5, cold.dbg_internal_state(), "box state, the sockets and the parked calls included: checkpointed vs cold");
    assert!(cold.diff_memory(&warm.6).is_none(), "memory: checkpointed vs cold");
    warm.5
}

/// Restore parity: main's `read` of the echo parks (a `Parked` landmark), the server thread runs, and a checkpoint taken just
/// after the server's read holds main parked. Continued to the landmark after the server's write, which wakes main, it
/// equals a cold seek there, and main has re-issued nothing yet: the wake is box state both runs rebuild alike.
#[test]
fn a_seek_into_a_parked_read_equals_a_cold_one() {
    let (_, trace) = matches_native_keep(&["blocking"]);
    let ev = indexed(&trace);
    let server_read = ev.iter().find_map(|(i, e)| match e {
        Event::Syscall { num: 3 | 396, thread, ret: 5, err: false, .. } if *thread != 0 => Some(*i),
        _ => None,
    }).expect("the server thread's read of hello");
    let echo = ev.iter().find_map(|(i, e)| match e {
        Event::Syscall { num: 4 | 397, thread, args, err: false, .. } if *thread != 0 && *i > server_read && args[2] == 5 => Some(*i),
        _ => None,
    }).expect("the server thread's echo");
    let parked = retrace_core::seek(&trace, server_read + 1, 0).unwrap().dbg_internal_state();
    assert!(parked.contains("parked: {0: ("), "main is parked in its read at the checkpoint:\n{parked}");
    let woken = warm_matches_cold(&trace, server_read + 1, echo + 1);
    assert!(woken.contains("parked: {}"), "the echo woke main:\n{woken}");
    let _ = std::fs::remove_file(&trace);
}

/// The same for a parked write: a checkpoint taken after the server's first read holds main parked in its
/// `write` with its first piece (TCP_CAPACITY bytes) already moved. Continued to the write's own landmark, which
/// answers the whole length and counts only the rest, it equals a cold seek there; a restore that forgot the
/// piece would count it twice.
#[test]
fn a_seek_into_a_parked_write_equals_a_cold_one() {
    let (_, trace) = matches_native_keep(&["bigwrite"]);
    let ev = indexed(&trace);
    let first_read = ev.iter().find_map(|(i, e)| match e {
        Event::Syscall { num: 3 | 396, thread, ret: 7000, err: false, .. } if *thread != 0 => Some(*i),
        _ => None,
    }).expect("the server thread's first read");
    let write = ev.iter().find_map(|(i, e)| match e {
        Event::Syscall { num: 4 | 397, thread: 0, ret, args, err: false, net: None, .. } if args[2] == 2 * 262144 + 12345 => {
            assert_eq!(*ret, 2 * 262144 + 12345, "the write answers its whole length");
            Some(*i)
        }
        _ => None,
    }).expect("main's write of the whole buffer");
    let parked = retrace_core::seek(&trace, first_read + 1, 0).unwrap().dbg_internal_state();
    assert!(parked.contains("send_done: {0: 262144}"), "main is parked with its first piece moved:\n{parked}");
    let done = warm_matches_cold(&trace, first_read + 1, write + 1);
    assert!(done.contains("send_done: {}") && done.contains("parked: {}"), "the write finished:\n{done}");
    let _ = std::fs::remove_file(&trace);
}

/// Measured natively (20 of 20): `SO_RCVTIMEO` on a listener does not end an accept. The blocking accept with no client waits
/// for the program's own `alarm(3)`, which ends the process with 142. Parked and never timed, the recording ends the same way:
/// the alarm fires at the idle jump and terminates the process at the raise.
#[test]
fn accepttimeo_matches_native() {
    let n = native(&["accepttimeo"]);
    assert_eq!((n.code, String::from_utf8_lossy(&n.stdout).as_ref()), (Some(142), "setsockopt SO_RCVTIMEO rc=0\n"));
    let (rec, trace) = record(&["accepttimeo"]);
    assert_eq!((rec.code, String::from_utf8_lossy(&rec.stdout).as_ref()), (Some(142), "setsockopt SO_RCVTIMEO rc=0\n"), "{}", rec.stderr);
    assert_eq!(rec.stderr, "retrace: the program was killed by SIGALRM\n", "the one line retrace says of a signal death");
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice()), (Some(142), rec.stdout.as_slice()), "replay {k}: {}", rp.stderr);
    }
    let _ = std::fs::remove_file(&trace);
}

/// R-T6-parklandmark: a park is a landmark, so a window ends at it. The server thread's accept parks (a `Parked` or, since M66,
/// an `OutsideParked` landmark, which an accept on a listener with nothing pending always is: the host may hold a connection the
/// model does not, so what the wait ends with is recorded; the landmark carries the guest's own num and args, no return), and the client thread then runs, building its message,
/// inside the window that follows it.
fn the_server_park(trace: &Path) -> usize {
    let ev = indexed(trace);
    let (i, thread) = ev.iter().find_map(|(i, e)| match e {
        Event::Syscall { num: 30, thread, ret: 0, err: false,
                         net: Some(retrace_trace::NetNote::Parked | retrace_trace::NetNote::OutsideParked { .. }), .. } => Some((*i, *thread)),
        _ => None,
    }).expect("the server thread's accept parked");
    assert_ne!(thread, 0, "the server thread parked, not main");
    i
}

/// A position inside the window after a park: the checkpointed session stepped 10 instructions equals a cold seek
/// there, in the thread, every register and the pc. (Before a park was a landmark that window did not exist.)
#[test]
fn a_position_inside_the_window_after_a_park_is_the_same_warm_and_cold() {
    use retrace_core::ReplaySession;
    let (_, trace) = matches_native_keep(&["blocking"]);
    let p = the_server_park(&trace);
    let cp = retrace_core::seek(&trace, p + 1, 0).unwrap().checkpoint();
    let mut warm = ReplaySession::from_checkpoint(&trace, &cp).unwrap();
    warm.step_insns(10).unwrap();
    let w = (warm.current_thread(), warm.pc(), warm.dbg_regs());
    drop(warm); // one VM per process
    let cold = retrace_core::seek(&trace, p + 1, 10).unwrap();
    assert_eq!(w.0, 0, "the client thread runs after the server parked");
    assert_eq!(w, (cold.current_thread(), cold.pc(), cold.dbg_regs()));
    let (moved, at0) = (cold.pc(), { drop(cold); retrace_core::seek(&trace, p + 1, 0).unwrap().pc() });
    assert_ne!(moved, at0, "the position moved");
    let _ = std::fs::remove_file(&trace);
}

/// The chase Task 8 needs: the client thread stored its message after the server parked, so `last-write` on the
/// message's first byte names that store: its thread, function, file and line.
#[test]
fn last_write_names_the_store_made_while_the_server_was_parked() {
    let (_, trace) = matches_native_keep(&["blocking"]);
    let p = the_server_park(&trace);
    let ev = indexed(&trace);
    let addr = ev.iter().find_map(|(i, e)| match e {
        Event::Syscall { num: 4 | 397, thread: 0, args, net: None, .. } if *i > p && args[2] == 5 => Some(args[1]),
        _ => None,
    }).expect("the client's write of hello");
    let r = util::run_bounded(util::bin(), &["debug", trace.to_str().unwrap(), "--json", "--script",
        &format!("continue; last-write {addr:#x}")], &[], 300);
    let out = String::from_utf8_lossy(&r.stdout).into_owned();
    assert_eq!(r.code, Some(0), "{}\n{out}", r.stderr);
    let o: serde_json::Value = serde_json::from_str(out.lines().last().unwrap()).unwrap_or_else(|e| panic!("{e}: {out}"));
    assert_eq!((o["found"].clone(), o["kind"].clone(), o["thread"].clone()), (true.into(), "store".into(), 0.into()), "{o}");
    assert_eq!(o["function"], "_mode_blocking", "{o}");
    assert!(o["file"].as_str().unwrap().ends_with("tcp_dyn.c"), "{o}");
    let src = std::fs::read_to_string(format!("{}/../retrace-guest/c/tcp_dyn.c", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let line = 1 + src.lines().position(|l| l.contains("blocking_msg[i] = hello[i];")).unwrap() as u64;
    assert_eq!(o["line"].as_u64(), Some(line), "{o}");
    assert!(o["position"][0].as_u64().unwrap() as usize > p, "the store is after the park: {o}");
    let _ = std::fs::remove_file(&trace);
}

/// The peer closes while the writer is parked mid-write (the reader takes 7000 bytes of a 16 MiB write and closes with
/// the rest unread): natively the write answers -1 EPIPE, however many bytes it had moved, and the next write is EPIPE
/// too. The parked write wakes at the reset, goes to the host, and records that answer.
#[test]
fn a_peer_closing_during_a_parked_write_matches_native() {
    let out = matches_native(&["closemid"]);
    assert!(out.contains("write rc=-1 errno=EPIPE\nwrite moved everything: no\nwrite after rc=-1 errno=EPIPE\n"), "{out}");
}

// ---- M65 task 7: a peer outside the program ----
// The peer is `tcp_peer_dyn`, a separate process the program starts. A connection to or from it is the host's, which
// is safe while the program does not wait on it as its own clock runs.

const PEER: &str = retrace_guest::TCP_PEER_DYN;
const CHILD_LINES: &str = "accept ok\nread 6 bytes: hello\nwrite rc=3\nwaitpid ok exit=0\nclose rc=0\nclose listener rc=0\n";

/// A blocking accept with no other thread and no timer waits for the peer on the host: the accept parks with nothing sent, the
/// recorder waits at the idle point for the connection, and the recording carries the wake and then what the accept returned.
#[test]
fn child_with_no_timer_accepts_from_the_host() {
    let (out, trace) = matches_native_keep(&["child", PEER]);
    assert_eq!(out, CHILD_LINES);
    let accepted: Vec<_> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: 30, net: Some(n), .. } => Some(n), _ => None }).collect();
    assert_eq!(accepted.len(), 2, "{accepted:?}");
    assert_eq!(accepted[0], retrace_trace::NetNote::OutsideParked { sent: 0 });
    assert!(matches!(&accepted[1], retrace_trace::NetNote::Accepted(retrace_trace::AcceptFrom::Outside { .. })),
        "the accept parks, then lands as an accept from outside: {accepted:?}");
    // The peer's line follows its connect at once, so the read after the accept may find it there or wait for it: a second wake, or none.
    assert_eq!(wakes_naming(&trace, CHILD_LISTENER), 1, "one wake on the listener, which ended the accept's park");
    assert!(outside_wakes(&trace) <= 2, "at most the read's beside it: {}", outside_wakes(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// The `OutsideWake`s in the recording, in order (a raw read: a wake is not a landmark, so no debugger position counts one).
fn outside_wakes(trace: &Path) -> usize {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter(|e| matches!(e, Event::OutsideWake(_))).count()
}

/// The listener of `tcp_dyn`'s child modes, the first descriptor they open.
const CHILD_LISTENER: u64 = 3;

/// The `OutsideWake`s that name descriptor `fd` as ready.
fn wakes_naming(trace: &Path, fd: u64) -> usize {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter(|e| matches!(e, Event::OutsideWake(w)
        if w.ready.iter().any(|r| matches!(r, retrace_trace::WakeReady::Fd { fd: f, .. } if *f == fd)))).count()
}

/// The `OutsideParked` landmarks in the recording as `(syscall, sent)`.
fn outside_parks(trace: &Path) -> Vec<(u64, u64)> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num, net: Some(retrace_trace::NetNote::OutsideParked { sent }), .. } => Some((num, sent)),
        _ => None,
    }).collect()
}

/// A sockaddr's port, in host order (`sockaddr_in` and `sockaddr_in6` both carry it at bytes 2..4, big endian).
fn sockaddr_port(sa: &[u8]) -> u16 { u16::from_be_bytes([sa[2], sa[3]]) }

/// M66 (D7): an accept that reached the host carries the connection's two addresses, both as the host names them. The
/// local one is the listener's own (its `Bound` port), and the peer is the child on loopback.
#[test]
fn an_outside_accept_carries_both_addresses() {
    let (_, trace) = matches_native_keep(&["child", PEER]);
    let notes: Vec<_> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num, net: Some(n), .. } => Some((num, n)), _ => None }).collect();
    let bound = notes.iter().find_map(|(num, n)| match n {
        retrace_trace::NetNote::Bound { addr } if *num == 106 => Some(addr.clone()), _ => None }).expect("the listener's Bound note");
    let conn = notes.iter().find_map(|(num, n)| match n {
        retrace_trace::NetNote::Accepted(retrace_trace::AcceptFrom::Outside { conn }) if *num == 30 => Some(conn.clone()), _ => None })
        .expect("an Accepted(Outside) note");
    assert_eq!(sockaddr_port(&conn.local), sockaddr_port(&bound), "the accepted connection's local port is the listener's: {conn:?}");
    assert_eq!(&conn.local[4..8], &[127u8, 0, 0, 1], "the local address is the listener's 127.0.0.1: {conn:?}");
    assert_eq!((conn.peer[1], &conn.peer[4..8]), (2, &[127u8, 0, 0, 1][..]), "the peer is 127.0.0.1: {conn:?}");
    assert_ne!(sockaddr_port(&conn.peer), sockaddr_port(&conn.local), "the peer's port is its own: {conn:?}");
    let _ = std::fs::remove_file(&trace);
}

/// A test harness's driver (`ctl`'s `drive`): a non-blocking accept spin and a non-blocking read spin with no sleep,
/// every call forwarded and recorded.
#[test]
fn a_spin_like_ctls_records() {
    assert_eq!(matches_native(&["childspin", PEER]), CHILD_LINES);
}

/// The same program with another thread asleep: the accept waits while a timer runs. Before M66 this was a wall (which comes first,
/// the connection or the timer, would need an order recorded); now the recording holds the order, as the wake the connection
/// made, and replays it.
#[test]
fn an_outside_connection_while_a_timer_runs_records() {
    let (out, trace) = matches_native_keep(&["childtimer", PEER]);
    assert_eq!(out, CHILD_LINES);
    assert_eq!(wakes_naming(&trace, CHILD_LISTENER), 1, "the connection is a wake in the recording");
    assert!(outside_parks(&trace).iter().any(|&(num, sent)| num == 30 && sent == 0), "the accept parked: {:?}", outside_parks(&trace));
    let _ = std::fs::remove_file(&trace);
}

/// Two threads blocked in accept on two listeners and no peer anywhere: natively this waits for ever, and so does the recording
/// (it used to end at a wall naming both threads). Both are ended by their bound here, with nothing of retrace's on stderr.
/// `outside_e2e`'s `two_accepts_record` is the same shape with a connection for each.
#[test]
fn two_threads_accepting_with_no_peer_wait_as_native_does() {
    let n = util::run_bounded(retrace_guest::TCP_DYN, &["twoaccept"], &[], 5);
    assert_eq!(n.code, None, "native waits for ever");
    let (rec, trace) = record_bounded(&["twoaccept"], 5);
    assert_eq!(rec.code, None, "the recording waits too. stderr:\n{}", rec.stderr);
    assert_eq!(rec.stdout, b"before the accepts\n", "stderr:\n{}", rec.stderr);
    assert!(!rec.stderr.contains("retrace: unsupported:") && !rec.stderr.contains("internal error"), "no wall and no bug. stderr:\n{}", rec.stderr);
    let _ = std::fs::remove_file(&trace);
}

/// A listener handed to a child by a file action: what the child does with it would not reach the model.
#[test]
fn a_listener_handed_to_a_child_is_a_wall() {
    assert_wall_args(&["handoff"], 20, "before the spawn\n",
        "posix_spawn of a child process that receives descriptor ", ", a listening socket: ", "process-creation");
}

/// The `Kevents` notes a recording carries on its `kevent` (363) landmarks, in order: what each call delivered from the host's kqueue.
fn kevent_notes(trace: &Path) -> Vec<Vec<retrace_trace::HostKevent>> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: 363, net: Some(retrace_trace::NetNote::Kevents { events }), .. } => Some(events),
        _ => None,
    }).collect()
}

/// The `Kqueue` parts of the recording's `OutsideWake`s, as `(kqueue, events)`.
fn kqueue_wakes(trace: &Path) -> Vec<(u64, Vec<retrace_trace::HostKevent>)> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::OutsideWake(w) => Some(w.ready), _ => None,
    }).flatten().filter_map(|r| match r {
        retrace_trace::WakeReady::Kqueue { kq, events } => Some((kq, events)), _ => None,
    }).collect()
}

/// A lone blocking `kevent` (no timeout, no other thread, no timer) on a kqueue holding an accepted connection from a peer outside the
/// program returns when the peer's line arrives, as natively. Before M66 this was a wall (the readiness of such a connection comes from
/// the host); now the call blocks, the recording holds the wake the peer's line made, and the event goes back to the program under its own
/// descriptor.
#[test]
fn kevent_on_an_outside_connection_matches_native() {
    let (out, trace) = matches_native_keep(&["kqout", PEER]);
    assert_eq!(out, "accept ok\nbefore the kevent\nkevent rc=0\nkevent wait rc=1\nevent: READ eof=0 data=6\nread 6 bytes: hello\nwrite rc=3\n\
                     waitpid ok exit=0\nclose rc=0\nclose listener rc=0\n");
    // The event is the host's: one READ event for the guest's own descriptor, with the host's count, either at the call or at a wake.
    let delivered: Vec<_> = kevent_notes(&trace).into_iter().flatten().chain(kqueue_wakes(&trace).into_iter().flat_map(|(_, e)| e)).collect();
    assert!(delivered.iter().any(|e| e.filter == -1 && e.data == 6 && e.flags & 0x8000 == 0), "the READ event with its 6 bytes is in the recording: {delivered:?}");
    assert!(kevent_notes(&trace).iter().any(|n| n.is_empty()), "the registering call's note is an empty list: it has a mirrored knote and delivered no host event");
    let _ = std::fs::remove_file(&trace);
}

/// std's `connect_timeout`: a non-blocking connect to a server in another process, `poll(POLLOUT)` for 5 s, a line out
/// and the echo back.
#[test]
fn connect_timeout_to_an_outside_server_records() {
    let (out, trace) = matches_native_keep(&["ctimeout", PEER]);
    assert_eq!(out, "the peer serves\nconnect rc=-1 errno=EINPROGRESS\npoll out=1\nSO_ERROR=0\nwrite rc=5\npoll in=1\nread rc=5 data=ping\nwaitpid ok exit=0\n");
    // M66 (D7): the connect's note carries the connection's two addresses, and the peer's port is the one the child printed.
    let events = retrace_trace::Reader::open(&trace).unwrap();
    let conn = events.iter().find_map(|e| match e {
        Event::Syscall { num: 98, net: Some(retrace_trace::NetNote::Connect(retrace_trace::ConnectVerdict::Outside { conn })), .. } => Some(conn.clone()),
        _ => None,
    }).expect("the connect's Outside note");
    assert_eq!((conn.peer[1], &conn.peer[4..8]), (2, &[127u8, 0, 0, 1][..]), "the peer is 127.0.0.1: {conn:?}");
    assert_eq!((conn.local[1], &conn.local[4..8]), (2, &[127u8, 0, 0, 1][..]), "the local end is 127.0.0.1: {conn:?}");
    assert_eq!(u64::from(sockaddr_port(&conn.peer)), printed_port(&events), "the peer port is the one the child printed: {conn:?}");
    assert_ne!(sockaddr_port(&conn.local), sockaddr_port(&conn.peer), "an ephemeral local port: {conn:?}");
    let _ = std::fs::remove_file(&trace);
}

/// The decimal number the child wrote to the pipe the program read before its `connect`, from the one-byte reads' recorded
/// bytes. A read that changed nothing (the same digit twice into one buffer) leaves no write, so it repeats the last byte.
fn printed_port(events: &[Event]) -> u64 {
    let mut text = String::new();
    let mut last: Option<u8> = None;
    for e in events {
        match e {
            Event::Syscall { num: 98, .. } => break,
            Event::Syscall { num: 3 | 396, args, ret: 1, err: false, writes, .. } if args[2] == 1 => {
                let at = writes.iter().find(|w| w.ipa <= args[1] && args[1] < w.ipa + w.bytes.len() as u64)
                    .map(|w| w.bytes[(args[1] - w.ipa) as usize]);
                let Some(b) = at.or(last) else { panic!("a one-byte read with no recorded byte and none before it: {e:?}") };
                last = Some(b);
                if b == b'\n' { break; }
                text.push(b as char);
            }
            _ => {}
        }
    }
    text.parse().unwrap_or_else(|_| panic!("the child's line is not a number: {text:?}"))
}

/// Every note a recording carries, with the call it is on.
fn net_notes(trace: &Path) -> Vec<(u64, retrace_trace::NetNote)> {
    retrace_trace::Reader::open(trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num, net: Some(n), .. } => Some((num, n)), _ => None }).collect()
}

/// M66 review I2: the host stops naming a peer once it resets (`getpeername` fails with EINVAL, measured on macOS 27.2, while `getsockname`
/// still works), and a peer that reset before the program's accept is the program's own affair, not a failure of record. The peer connects
/// and closes with SO_LINGER 0, so the connection is queued and reset when the program accepts it: natively the accept still returns it
/// with the peer's address, and its read is ECONNRESET. Record carries on and the note's `peer` is empty. The peer waits 300 ms after its
/// close and then prints `done` on a pipe the program reads, so the reset has reached the listener's side before the accept.
#[test]
fn a_peer_that_resets_before_the_accept_is_recorded_with_an_empty_peer() {
    let (out, trace) = matches_native_keep(&["rstqueued", PEER]);
    assert_eq!(out, "the peer is done: yes\naccept ok len=16 fam=inet ip=127.0.0.1\nread rc=-1 errno=ECONNRESET\nwaitpid ok exit=0\n");
    let notes = net_notes(&trace);
    let bound = notes.iter().find_map(|(_, n)| match n { retrace_trace::NetNote::Bound { addr } => Some(addr.clone()), _ => None }).expect("Bound");
    let conns: Vec<_> = notes.iter().filter_map(|(num, n)| match n {
        retrace_trace::NetNote::Accepted(retrace_trace::AcceptFrom::Outside { conn }) if *num == 30 => Some(conn.clone()), _ => None }).collect();
    assert_eq!(conns.len(), 1, "one accept from outside: {notes:?}");
    assert!(conns[0].peer.is_empty(), "the reset peer has no name: {:?}", conns[0]);
    assert_eq!(conns[0].local, bound, "the local end is still named: {:?}", conns[0]);
    let _ = std::fs::remove_file(&trace);
}

/// The same reset peer, taken off the listener's queue by the program's own connect (record looks for the program's connection among the
/// queued ones, and holds the others for the program's accept). It is named when it is taken, with an empty `peer`, and the program's
/// first accept returns it with the address the host's own accept gave, as natively; the second is the program's own connection.
#[test]
fn a_reset_connection_taken_off_the_queue_by_the_programs_own_connect_is_recorded_with_an_empty_peer() {
    let (out, trace) = matches_native_keep(&["rstheld", PEER]);
    assert_eq!(out, "the peer is done: yes\nconnect rc=-1 errno=EINPROGRESS\naccept 1 ok len=16 fam=inet ip=127.0.0.1\n\
                     accept 2 ok len=16 fam=inet ip=127.0.0.1\nwaitpid ok exit=0\n");
    let notes = net_notes(&trace);
    let bound = notes.iter().find_map(|(_, n)| match n { retrace_trace::NetNote::Bound { addr } => Some(addr.clone()), _ => None }).expect("Bound");
    let kinds: Vec<_> = notes.iter().filter(|(num, _)| *num == 30).map(|(_, n)| n.clone()).collect();
    assert_eq!(kinds.len(), 2, "two accepts: {notes:?}");
    match &kinds[0] {
        retrace_trace::NetNote::Accepted(retrace_trace::AcceptFrom::Outside { conn }) => {
            assert!(conn.peer.is_empty(), "the reset peer has no name: {conn:?}");
            assert_eq!(conn.local, bound, "the local end is still named: {conn:?}");
        }
        other => panic!("the first accept is the reset connection from outside: {other:?}"),
    }
    assert_eq!(kinds[1], retrace_trace::NetNote::Accepted(retrace_trace::AcceptFrom::InProgram));
    let _ = std::fs::remove_file(&trace);
}

/// M66 review I1: a connect to another machine that is still in progress has no peer for the host to name, so record takes the peer from
/// the address the program passed. Rust's std leaves `sin_len` 0 in it, so the length is the call's own (`args[2]`), not that byte: the
/// peer is the whole `sockaddr_in` with its port and address, not two bytes. Needs a route to 192.0.2.1 (TEST-NET-1) that leaves the connect in
/// progress; without one the connect fails at once and there is nothing to record.
#[test]
fn an_in_progress_connect_to_another_machine_with_no_sa_len_records_its_peer() {
    let n = native(&["nolen"]);
    if n.stdout != b"connect rc=-1 errno=EINPROGRESS\n" {
        util::announce(&format!("SKIPPED an_in_progress_connect_to_another_machine_with_no_sa_len_records_its_peer: no route to 192.0.2.1 here, so the connect is not left in progress ({:?})",
                                String::from_utf8_lossy(&n.stdout)));
        return;
    }
    let (out, trace) = matches_native_keep(&["nolen"]);
    assert_eq!(out, "connect rc=-1 errno=EINPROGRESS\n");
    let notes = net_notes(&trace);
    let conn = notes.iter().find_map(|(num, n)| match n {
        retrace_trace::NetNote::Connect(retrace_trace::ConnectVerdict::Outside { conn }) if *num == 98 => Some(conn.clone()), _ => None })
        .expect("the connect's Outside note");
    assert_eq!(conn.peer[..8], [16, 2, 0, 9, 192, 0, 2, 1], "sa_len 16, AF_INET, port 9, 192.0.2.1: {conn:?}");
    assert_eq!(conn.peer.len(), 16, "{conn:?}");
    assert_eq!(conn.local[1], 2, "the local end is the host's own: {conn:?}");
    assert_ne!(sockaddr_port(&conn.local), 0, "{conn:?}");
    let _ = std::fs::remove_file(&trace);
}

/// The mio and tokio shape: one thread blocked with no deadline in `kevent` on a kqueue holding a listener, while a peer outside the program
/// connects. Natively it wakes with one pending connection. Before M66 this was a wall (waking it would need the arrival recorded); now the
/// arrival is the wake the peer's connect made, and the event is the host's.
#[test]
fn kevent_waiting_on_a_listener_alone_matches_native() {
    let (out, trace) = matches_native_keep(&["kqwait", PEER]);
    assert_eq!(out, "before the wait\nkevent add rc=0\nkevent wait rc=1\nevent: READ eof=0 data=1\naccept ok\nread 6 bytes\nwrite rc=3\nwaitpid ok exit=0\n");
    // The peer starts connecting as it is spawned, so the connection may arrive before the call (the call's own look finds it) or while it
    // waits (a wake): either way the event is the host's, a READ with the one pending connection.
    let delivered: Vec<_> = kevent_notes(&trace).into_iter().flatten().chain(kqueue_wakes(&trace).into_iter().flat_map(|(_, e)| e)).collect();
    assert!(delivered.iter().any(|e| e.filter == -1 && e.data == 1 && e.flags & 0x8000 == 0),
        "the READ event of one pending connection is in the recording: {delivered:?}");
    let _ = std::fs::remove_file(&trace);
}

/// The same wait through `poll`: one thread blocked with no deadline in `poll(POLLIN)` on a listener while a peer outside the program connects.
/// Before M66 this was a wall (waking it would need the arrival recorded); now the call blocks on the host's answer, and the recording holds
/// it: the call's note names the listener with nothing ready, and the wake the peer's connect made carries its `POLLIN`.
#[test]
fn poll_waiting_on_a_listener_alone_matches_native() {
    let (out, trace) = matches_native_keep(&["pollwait", PEER]);
    assert_eq!(out, "before the wait\npoll rc=1\naccept ok\nread 6 bytes\nwrite rc=3\nwaitpid ok exit=0\n");
    let calls: Vec<Option<Vec<(u64, i16)>>> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num: 230 | 417, net, .. } => Some(match net {
            Some(retrace_trace::NetNote::Polled { revents }) => Some(revents),
            None => None,
            other => panic!("a poll landmark carries a Polled note or none: {other:?}"),
        }),
        _ => None,
    }).collect();
    assert_eq!(calls.len(), 1, "one poll call: {calls:?}");
    let note = calls[0].as_ref().expect("a poll over a listener notes the host's answer for it");
    assert_eq!(note.len(), 1, "the listener is the only member the host answers: {note:?}");
    // The peer starts connecting as it is spawned, so the connection may be queued before the call (its own look finds it) or arrive while
    // it waits (a wake): either way the listener's `POLLIN` is in the recording.
    let woken: Vec<(u64, i16)> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::OutsideWake(w) => Some(w.ready), _ => None,
    }).flatten().filter_map(|r| match r {
        retrace_trace::WakeReady::Poll { revents, .. } => Some(revents), _ => None,
    }).flatten().collect();
    assert!(note[0].1 & 1 != 0 || woken.iter().any(|&(fd, rv)| fd == note[0].0 && rv & 1 != 0),
        "the listener's POLLIN reaches the trace, in the call's note or in a wake: {note:?} {woken:?}");
    let _ = std::fs::remove_file(&trace);
}

// ---- M65 task 10d: a blocking read on a connection from a peer outside the program ----
// The peer here is `tcp_peer_dyn slowsend`: it connects at once and sends "late\n" 1.5 s after the program's go, a byte the
// program writes on a pipe at the call under test (see `tcp_dyn.c`: from the thread that natively runs during the wait where
// a wall row has one, else from main just before the call). Counted from the peer's own start instead, a row's outcome
// depended on how long the program took to reach the call: under a loaded machine it arrived after the peer had answered.
// Before this task a blocking read on such a connection was forwarded as a real host wait, during which no other thread ran
// and the program's clock stood still. Natively another thread runs, or a timer fires, while the read waits; a recording
// that froze both could never come to the program's next step (charpente's proxy test hung for good this way).

/// Native, then the recording and two replays (`matches_native_keep`), with what M66 added to the recording: the wait on the other
/// program is parked (`OutsideParked`, `sent` 0 for a read; a write may have moved a first piece) and ended by an `OutsideWake`.
/// `call` is the park's syscall numbers (the plain and the `_nocancel` twin). Returns the recording's path for more assertions.
fn outside_wait_records(args: &[&str], stdout: &str, call: [u64; 2]) -> PathBuf {
    let (out, trace) = matches_native_keep(args);
    assert_eq!(out, stdout, "{args:?}");
    assert!(outside_parks(&trace).iter().any(|&(num, _)| call.contains(&num)),
        "the call parked on the other program: {:?}", outside_parks(&trace));
    assert!(outside_wakes(&trace) >= 1, "the peer's answer is a wake in the recording");
    trace
}

const READ_NUMS: [u64; 2] = [3, 396];
const READV_NUMS: [u64; 2] = [120, 411];
const WRITE_NUMS: [u64; 2] = [4, 397];

/// A thread sleeps 300 ms while main reads from a peer that answers after 1.5 s: natively `timer` prints first. Before M66 this
/// was a wall (which of the timer and the peer comes first would need that order recorded); now the sleeper's timer fires while
/// the read is parked, and the peer's answer is the wake after it.
#[test]
fn a_read_on_an_outside_connection_while_a_timer_runs_records() {
    let trace = outside_wait_records(&["childreadtimer", PEER], "accept ok\nbefore the read\ntimer\nread 5 bytes: late\nwaitpid ok exit=0\n", READ_NUMS);
    let _ = std::fs::remove_file(&trace);
}

/// A thread that has not run yet when main reads: natively it prints `worker` while main waits. It runs while the read is parked.
#[test]
fn a_read_on_an_outside_connection_while_another_thread_could_run_records() {
    let trace = outside_wait_records(&["childreadrun", PEER], "accept ok\nworker\nread 5 bytes: late\nwaitpid ok exit=0\n", READ_NUMS);
    let _ = std::fs::remove_file(&trace);
}

/// The same through `readv`, which record's iovec arm handles on its own.
#[test]
fn a_readv_on_an_outside_connection_while_another_thread_could_run_records() {
    let trace = outside_wait_records(&["childreadvrun", PEER], "accept ok\nworker\nreadv 5 bytes: late\nwaitpid ok exit=0\n", READV_NUMS);
    let _ = std::fs::remove_file(&trace);
}

/// The write side: the peer does not read at first, so non-blocking writes fill the send buffer (until it is steady: the first
/// EAGAIN is not a full buffer), and a blocking `write` that would wait for room parks while the thread that could run, runs.
#[test]
fn a_write_on_an_outside_connection_while_another_thread_could_run_records() {
    let trace = outside_wait_records(&["childwriterun", PEER], "accept ok\nsend buffer full: yes\nworker\nwrite rc=65536\nwaitpid ok exit=0\n", WRITE_NUMS);
    let _ = std::fs::remove_file(&trace);
}

/// The read's own `SO_RCVTIMEO` (200 ms) ends the wait before the sleeper's 3 s and before the peer's bytes, so the host
/// decides alone: native's `EAGAIN` is recorded and both replays repeat it.
#[test]
fn a_read_whose_own_timeout_comes_first_matches_native() {
    let out = matches_native(&["childreadtimeo", PEER]);
    assert_eq!(out, "accept ok\nsetsockopt SO_RCVTIMEO rc=0\nread rc=-1 errno=EAGAIN\nwaitpid ok exit=0\n");
}

/// The peer's bytes (1.5 s) come before the sleeper's deadline (3 s): the host wait for readiness ends first, so the read is
/// forwarded and the program goes on as natively.
#[test]
fn a_read_the_peer_answers_before_the_timer_matches_native() {
    let out = matches_native(&["childreadbefore", PEER]);
    assert_eq!(out, "accept ok\nread 5 bytes: late\nwaitpid ok exit=0\n");
}

/// Nothing else runs and no timer exists, so only the peer can end the wait: the read is forwarded, gets "late", and
/// replays.
#[test]
fn a_read_on_an_outside_connection_with_nothing_else_to_run_matches_native() {
    let out = matches_native(&["childread", PEER]);
    assert_eq!(out, "accept ok\nread 5 bytes: late\nwaitpid ok exit=0\n");
}

/// Task 10f: the peer's delay counts from the program's go, so a program slow to reach the call (`lag`: 2 s after the accept,
/// longer than the peer's 1.5 s) meets the same waits. Counted from the peer's own start, each of these failed (no wall, or
/// the wrong output), as the final gate's `childwriterun` did under load: by the call the host showed the peer's answer and
/// the call was forwarded. Since M66 each records, with the same lines as without `lag`.
#[test]
fn a_write_that_would_wait_records_for_a_program_slow_to_reach_the_call() {
    let trace = outside_wait_records(&["childwriterun", PEER, "lag"],
        "accept ok\nsend buffer full: yes\nworker\nwrite rc=65536\nwaitpid ok exit=0\n", WRITE_NUMS);
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn a_read_beside_a_runnable_thread_records_for_a_program_slow_to_reach_the_call() {
    let trace = outside_wait_records(&["childreadrun", PEER, "lag"], "accept ok\nworker\nread 5 bytes: late\nwaitpid ok exit=0\n", READ_NUMS);
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn a_read_beside_a_timer_records_for_a_program_slow_to_reach_the_call() {
    let trace = outside_wait_records(&["childreadtimer", PEER, "lag"],
        "accept ok\nbefore the read\ntimer\nread 5 bytes: late\nwaitpid ok exit=0\n", READ_NUMS);
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn an_accept_beside_a_read_records_for_a_program_slow_to_reach_the_call() {
    accept_beside_read_records(&["childacceptread", PEER, "lag"]);
}

/// The two rows that compare with native and depend on the wait's length: the read's own 200 ms timeout comes before the peer's
/// bytes, and the clock moves by the peer's 1.5 s across the read.
#[test]
fn a_read_timeout_and_a_clock_wait_hold_for_a_program_slow_to_reach_the_call() {
    let out = matches_native(&["childreadtimeo", PEER, "lag"]);
    assert_eq!(out, "accept ok\nsetsockopt SO_RCVTIMEO rc=0\nread rc=-1 errno=EAGAIN\nwaitpid ok exit=0\n");
    let out = matches_native(&["childreadclock", PEER, "lag"]);
    assert_eq!(out, "accept ok\nread 5 bytes: late\nthe clock moved at least 1 s across the read: yes\nwaitpid ok exit=0\n");
}

/// A blocking write larger than the buffers to an in-program end whose peer shut its read side. Natively the peer discards
/// what arrives and resets the writer, so the write answers -1 however many bytes it moved, the next write is EPIPE, and
/// the writer's read is ECONNRESET. The first answer is a race inside the kernel between the reset reaching the writer
/// mid-write (ECONNRESET: 39 of 40 runs, macOS 27.2) and the writer finding the end already closed (EPIPE: 1 of 40, and
/// 5 of 5 in an earlier batch), so native's own lines are not a fixed assertion and either is allowed. What is pinned: the
/// recording answers EPIPE (one of native's two), never parks for good (before 10d it waited for a wake nothing could make
/// until the program's `alarm` killed it), and both replays repeat it.
#[test]
fn a_big_write_to_an_end_that_shut_its_read_side_ends_as_native_does() {
    let lines = |first: &str| format!("shutdown SHUT_RD rc=0\nwrite rc=-1 errno={first}\nwrite again rc=-1 errno=EPIPE\nclient read rc=-1 errno=ECONNRESET\n");
    let allowed = |out: &str| out == lines("EPIPE") || out == lines("ECONNRESET");
    let n = native(&["shutrdbig"]);
    assert_eq!(n.code, Some(0));
    assert!(allowed(&String::from_utf8_lossy(&n.stdout)), "native: {}", String::from_utf8_lossy(&n.stdout));
    let (rec, trace) = record(&["shutrdbig"]);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!((rec.code, rec.stderr.as_str()), (Some(0), ""), "record: {out}");
    // Record's own answer is not a race: the model resets the writer at the first piece, so the call goes on to a host that
    // answers EPIPE every time (final review: pinned, where native's two answers stay allowed above).
    assert_eq!(out, lines("EPIPE"), "record");
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice(), rp.stderr.as_str()), (Some(0), rec.stdout.as_slice(), ""), "replay {k}");
    }
    let _ = std::fs::remove_file(&trace);
}

/// M66 Task 3b (Ruling R-BW1). The piece the recorder writes to the host first (the model's whole 256 KiB, `host_write_exact`)
/// races the reset the host sends back from the end that shut its read side: natively the reset lands before the write is done
/// about 4 times in 100 (EPIPE or ECONNRESET, from the write itself), and when the writer is descheduled mid-write far more
/// often. The recorder treated that answer as its own bug (the banner, exit 70, "the model said the host would take them"), though the
/// model already says this write resets its writer and the peer discards the bytes whichever the host took. `RETRACE_HOST_SNDBUF`
/// (a debug-build seam on the record side) shrinks the host's send buffer so the write must wait for ACKs and the reset lands
/// inside it every time. What is pinned is what the program sees: record's lines are the ones of the run where the host
/// takes the piece whole (`a_big_write_to_an_end_that_shut_its_read_side_ends_as_native_does`), whichever way the race went,
/// native's own are among the allowed ones, the recording ends at no bug, and both replays repeat it.
fn a_reset_that_lands_mid_write(mode: &str, call: &str) {
    let lines = |first: &str| format!("shutdown SHUT_RD rc=0\n{call} rc=-1 errno={first}\nwrite again rc=-1 errno=EPIPE\nclient read rc=-1 errno=ECONNRESET\n");
    let n = native(&[mode]);
    assert_eq!(n.code, Some(0));
    let nout = String::from_utf8_lossy(&n.stdout).into_owned();
    assert!(nout == lines("EPIPE") || nout == lines("ECONNRESET"), "native: {nout}");
    let trace = trace_path();
    let argv = ["record", "-o", trace.to_str().unwrap(), retrace_guest::TCP_DYN, mode];
    let rec = util::run_bounded(util::bin(), &argv, &[("RETRACE_HOST_SNDBUF", "16384")], BOUND);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!((rec.code, rec.stderr.as_str()), (Some(0), ""), "record: {out}");
    assert_eq!(out, lines("EPIPE"), "record");
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice(), rp.stderr.as_str()), (Some(0), rec.stdout.as_slice(), ""), "replay {k}");
    }
    let _ = std::fs::remove_file(&trace);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "RETRACE_HOST_SNDBUF is a debug-build seam, so without it the race is not forced")]
fn a_reset_that_lands_mid_write_does_not_stop_the_recording() { a_reset_that_lands_mid_write("shutrdbig", "write"); }

/// The same through one `writev` of three entries (`guest_iovec`'s clip loop, the second copy of the assumption).
#[test]
#[cfg_attr(not(debug_assertions), ignore = "RETRACE_HOST_SNDBUF is a debug-build seam, so without it the race is not forced")]
fn a_reset_that_lands_mid_writev_does_not_stop_the_recording() { a_reset_that_lands_mid_write("shutrdbigv", "writev"); }

/// A non-blocking write of 1 MiB to such an end (`write` or one `writev` of three entries): the model takes its 262144 bytes of room and
/// resets the writer, and the program is answered that count, as it is when the host takes them whole. With the host's send buffer
/// cut the piece is short, the rest waits for room, and the reset lands while it waits and leaves `POLLHUP` and never `POLLOUT`: that wait
/// ends at the reset, where it used to wait out `CATCH_UP_SECS` and end the recording at a second bug (`host_write_exact`'s wait, and
/// the same wait in `guest_iovec`'s clip loop). Native's count is whatever its buffer took, so these rows are pinned by value.
fn a_reset_that_lands_while_a_clipped_write_waits(mode: &str, call: &str) {
    let want = format!("shutdown SHUT_RD rc=0\n{call} took bytes: yes\nwrite again rc=-1 errno=EPIPE\nclient read rc=-1 errno=ECONNRESET\n");
    let trace = trace_path();
    let argv = ["record", "-o", trace.to_str().unwrap(), retrace_guest::TCP_DYN, mode];
    let rec = util::run_bounded(util::bin(), &argv, &[("RETRACE_HOST_SNDBUF", "16384")], 60);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!((rec.code, rec.stderr.as_str(), out.as_str()), (Some(0), "", want.as_str()), "record");
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice(), rp.stderr.as_str()), (Some(0), rec.stdout.as_slice(), ""), "replay {k}");
    }
    let _ = std::fs::remove_file(&trace);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "RETRACE_HOST_SNDBUF is a debug-build seam, so without it the race is not forced")]
fn a_reset_that_lands_while_a_clipped_write_waits_for_room_ends_the_wait() { a_reset_that_lands_while_a_clipped_write_waits("shutrdbignb", "write"); }

#[test]
#[cfg_attr(not(debug_assertions), ignore = "RETRACE_HOST_SNDBUF is a debug-build seam, so without it the race is not forced")]
fn a_reset_that_lands_while_a_clipped_writev_waits_for_room_ends_the_wait() { a_reset_that_lands_while_a_clipped_write_waits("shutrdbignbv", "writev"); }

// ---- M65 task 10e: the post-acceptance review's fixes ----

/// Native, then a recording with `env` added to the recorder's environment: record's stdout and exit are native's, and
/// retrace says nothing of its own. Returns the recorder's stderr and stdout.
fn record_env_matches_native(args: &[&str], env: &[(&str, &str)]) -> (util::Bounded, PathBuf) {
    let mode = args.join(" ");
    let n = native(args);
    assert!(n.code.is_some(), "{mode}: native hung");
    let trace = trace_path();
    let mut argv = vec!["record", "-o", trace.to_str().unwrap(), retrace_guest::TCP_DYN];
    argv.extend_from_slice(args);
    let rec = util::run_bounded(util::bin(), &argv, env, BOUND);
    assert_eq!((rec.code, String::from_utf8_lossy(&rec.stdout).as_ref()), (n.code, String::from_utf8_lossy(&n.stdout).as_ref()),
               "{mode}: record against native. stderr:\n{}", rec.stderr);
    (rec, trace)
}

/// The wait on a connection to a program outside this one is time the program lives through: natively the clock moves by
/// the peer's 1.5 s across the read. Before the fix the recorder waited on the host outside the clock (`outside_io_wall`'s
/// timed branch), the forward was instant, and the program measured no time at all.
#[test]
fn a_read_on_an_outside_connection_moves_the_programs_clock_by_its_wait() {
    let out = matches_native(&["childreadclock", PEER]);
    assert_eq!(out, "accept ok\nread 5 bytes: late\nthe clock moved at least 1 s across the read: yes\nwaitpid ok exit=0\n");
}

/// A `readv` whose host wait passes the stall threshold (1 s here, the peer answers at 1.5 s) is blocked, not running: the
/// iovec arm restarts the stall watch after its forward as the generic arm does. Before the fix the recorder said, on
/// stderr, that thread 0 had run for 1 s without blocking while the sleeper waited.
#[test]
fn a_readv_that_waits_on_an_outside_connection_is_not_a_stall() {
    let (rec, trace) = record_env_matches_native(&["childreadvbefore", PEER], &[("RETRACE_STALL_SECS", "1")]);
    assert_eq!((rec.code, rec.stderr.as_str()), (Some(0), ""), "no stall line, nothing of retrace's own");
    let _ = std::fs::remove_file(&trace);
}

/// The review's probe, run natively first (three runs, one answer): once `s` has reset `c` by shutting its read side, a write
/// from `s` to `c` is EPIPE, so `c` is owed nothing and its read is 0. The model counts a write only when it succeeded.
#[test]
fn a_write_back_to_the_writer_a_shut_read_side_reset_matches_native() {
    let out = matches_native(&["shutrdreply"]);
    assert_eq!(out, "shutdown SHUT_RD rc=0\nwrite rc=5\nclient read rc=-1 errno=ECONNRESET\nclient read again rc=0\n\
                     server write rc=-1 errno=EPIPE\nclient read after rc=0\n");
}

/// A `recv(MSG_WAITALL)` of 5 bytes when 3 are there and the rest come at 1.5 s, with a timer due at 300 ms: it still waits,
/// so the clock runs while it does, and natively `timer` prints first. Counted ready by `POLLIN` alone, it was forwarded and
/// waited for the peer's second part with the timer unrun (no wall, `timer` last). Parked, with the host's `POLLIN` taken off
/// while fewer than the 5 bytes are there, the timer fires first and the recv is woken by the peer's second part (M66).
#[test]
fn a_waitall_recv_for_more_than_the_host_holds_waits_while_a_timer_runs() {
    let (out, trace) = matches_native_keep(&["childwaitall", PEER]);
    assert_eq!(out, "accept ok\nbefore the read\ntimer\nrecv 5 bytes: late\nwaitpid ok exit=0\n");
    assert!(outside_parks(&trace).iter().any(|&(num, _)| matches!(num, 29 | 403)), "the recv parked: {:?}", outside_parks(&trace));
    assert!(outside_wakes(&trace) >= 1, "the peer's second part is a wake");
    let _ = std::fs::remove_file(&trace);
}

/// The control: the peer sends 5 bytes and closes, and a `recv(MSG_WAITALL)` of 10 returns the 5 at the close, as natively. The
/// host reports the close as `POLLHUP`, which counts as ready however few bytes are held; a call counted "not ready" for fewer
/// bytes than it asked for would wait out the sleeper's deadline and end at a wall natively never meets.
#[test]
fn a_waitall_recv_the_peers_close_ends_matches_native() {
    let out = matches_native(&["childwaiteof", PEER]);
    assert_eq!(out, "accept ok\nrecv 5 bytes: late\nwaitpid ok exit=0\n");
}

/// A thread waits in `accept` on a listener, and main blocks in a `read` on a connection to the first peer (bytes 1.5 s after
/// its go) while a second peer connects to the listener 0.5 s after its own go: natively the accept returns first. Both calls park
/// on the other programs and the recording holds the order they were answered in, as two wakes. (Before M66 this was a wall
/// naming both calls, and before M65's fix, no wall and `read 5 bytes` printed before `thread accept ok`.)
fn accept_beside_read_records(args: &[&str]) {
    let (out, trace) = matches_native_keep(args);
    assert_eq!(out, "accept ok\nbefore the read\nthread accept ok\nread 5 bytes: late\nwaitpid ok exit=0\nwaitpid ok exit=0\n");
    let parks = outside_parks(&trace);
    assert!(parks.iter().any(|&(num, _)| num == 30) && parks.iter().any(|&(num, _)| READ_NUMS.contains(&num)),
        "the accept and the read both parked on other programs: {parks:?}");
    assert!(outside_wakes(&trace) >= 2, "each answer is a wake in the recording: {}", outside_wakes(&trace));
    let _ = std::fs::remove_file(&trace);
}

#[test]
fn a_read_on_an_outside_connection_while_a_thread_waits_to_accept_records() { accept_beside_read_records(&["childacceptread", PEER]); }

/// The same with a sleeper, so a deadline exists and the idle point waits on the host for no longer than it.
#[test]
fn a_timed_read_on_an_outside_connection_while_a_thread_waits_to_accept_records() { accept_beside_read_records(&["childacceptreadtimed", PEER]); }

/// 262144 bytes written and the receiver shuts its read side at once, while the host still holds part of them in the writer's
/// buffer. The model says they were all discarded at the shutdown, so the recorder waits for them before it forwards the
/// shutdown (as a read's catch-up does); the late bytes then cannot reset the writer behind the model's back. Natively this is
/// a race with two answers (the late bytes reset the writer, so the send is EPIPE, or they had all arrived, so it returns 1:
/// 2 of 5 and 3 of 5 runs), and the record answers the second every time: the send returns 1 and the read is the reset the
/// send brings.
#[test]
fn a_shutdown_waits_for_the_bytes_the_model_says_it_discards() {
    let lines = |send: &str| format!("write rc=262144\nshutdown SHUT_RD rc=0\nclient send {send}\nclient read rc=-1 errno=ECONNRESET\nclient read again rc=0\n");
    let n = native(&["shutrdinflight"]);
    assert_eq!(n.code, Some(0));
    let nout = String::from_utf8_lossy(&n.stdout).into_owned();
    assert!(nout == lines("rc=1") || nout == lines("rc=-1 errno=EPIPE"), "native: {nout}");
    let (rec, trace) = record(&["shutrdinflight"]);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!((rec.code, rec.stderr.as_str()), (Some(0), ""), "record: {out}");
    assert_eq!(out, lines("rc=1"), "record");
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice(), rp.stderr.as_str()), (Some(0), rec.stdout.as_slice(), ""), "replay {k}");
    }
    let _ = std::fs::remove_file(&trace);
}
