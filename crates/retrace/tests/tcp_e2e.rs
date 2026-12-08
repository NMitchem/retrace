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

fn record(args: &[&str]) -> (util::Bounded, PathBuf) {
    let trace = trace_path();
    let mut argv = vec!["record", "-o", trace.to_str().unwrap(), retrace_guest::TCP_DYN];
    argv.extend_from_slice(args);
    (util::run_bounded(util::bin(), &argv, &[], BOUND), trace)
}

/// `matches_native_keep`, then the recording is deleted (TMPDIR fills during the gate). Returns the output.
fn matches_native(args: &[&str]) -> String {
    let (out, trace) = matches_native_keep(args);
    let _ = std::fs::remove_file(&trace);
    out
}

/// Native, then record and two replays: stdout, stderr and the exit code agree in all four, and nothing stops
/// at a wall. Returns the output and the recording's path, which the caller deletes.
fn matches_native_keep(args: &[&str]) -> (String, PathBuf) {
    let mode = args.join(" ");
    let n = native(args);
    assert!(n.code.is_some(), "{mode}: native hung");
    let (rec, trace) = record(args);
    assert!(!rec.stderr.contains("retrace: unsupported:"), "{mode}: no wall. stderr:\n{}", rec.stderr);
    assert!(!rec.stderr.contains("internal error"), "{mode}: no bug banner. stderr:\n{}", rec.stderr);
    let out = String::from_utf8_lossy(&rec.stdout).into_owned();
    assert_eq!((rec.code, out.as_str(), rec.stderr.as_str()),
               (n.code, String::from_utf8_lossy(&n.stdout).as_ref(), n.stderr.as_str()), "{mode}: record against native");
    for k in 1..=2 {
        let rp = util::run_bounded(util::bin(), &["replay", trace.to_str().unwrap()], &[], BOUND);
        assert_eq!((rp.code, rp.stdout.as_slice(), rp.stderr.as_str()), (rec.code, rec.stdout.as_slice(), ""),
                   "{mode}: replay {k}");
    }
    (out, trace)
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

/// The record must have kept the listener's host address: the note is on the `listen` landmark.
#[test]
fn the_listen_landmark_carries_the_bound_address() {
    let (_, trace) = matches_native_keep(&["selfpair"]);
    let notes: Vec<_> = retrace_trace::Reader::open(&trace).unwrap().into_iter().filter_map(|e| match e {
        Event::Syscall { num, net: Some(n), .. } => Some((num, n)),
        _ => None,
    }).collect();
    let nums: Vec<u64> = notes.iter().map(|(n, _)| *n).collect();
    assert_eq!(nums, [106, 98, 30], "listen, connect, accept carry a note: {notes:?}");
    assert!(matches!(&notes[0].1, retrace_trace::NetNote::Bound { addr } if addr.len() >= 16 && addr[1] == 2), "{:?}", notes[0]);
    assert!(matches!(&notes[1].1, retrace_trace::NetNote::Connect(retrace_trace::ConnectVerdict::InProgram { .. })), "{:?}", notes[1]);
    assert!(matches!(&notes[2].1, retrace_trace::NetNote::Accepted(retrace_trace::AcceptFrom::InProgram)), "{:?}", notes[2]);
    let _ = std::fs::remove_file(&trace);
}

fn retrace_lines(stderr: &str) -> Vec<&str> { stderr.lines().filter(|l| l.starts_with("retrace:")).collect() }

/// cleanfail_e2e's guest-wall checks: the output before the wall, one `retrace: unsupported:` line ending in
/// the anchor, exit 4, and a replay ending at the incomplete-recording line.
fn assert_wall(mode: &str, stdout: &str, starts: &str, contains: &str, anchor: &str) {
    let (rec, trace) = record(&[mode]);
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
/// what native prints too; the exact numbers are in the recording.
#[test]
fn a_write_past_the_model_buffer_is_short_by_the_model_and_ends_in_eagain() {
    let (out, trace) = matches_native_keep(&["fill"]);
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
/// model's 262144, so replay stops as a divergence.
#[test]
fn a_tampered_clipped_write_return_diverges() {
    let (_, trace) = matches_native_keep(&["fill"]);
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
