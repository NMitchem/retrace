//! M66 (D7, D8): the other end of a connection to another program, in a recording of the same run. A program recorded with
//! `--children` has its root recording and one recording per child (`X.retrace`, `X.child-<pid>.retrace`, a grandchild's
//! `X.child-<pid>.child-<pid>.retrace`), and a connection between two of them is noted by each: at `accept` or `connect` the recorder
//! stored the host's own two addresses, so one connection seen from its two programs carries the same pair, mirrored. This module
//! finds the recording that holds the mirror. It only informs what the debugger prints: no replay decision reads it.

use std::path::{Path, PathBuf};

use retrace_core::canon_addr;
use retrace_trace::ConnAddrs;

use crate::recordings::Shared;

/// The recordings of a run that hold the other end of a connection, for one byte of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerLookup {
    /// The one recording that holds the connection and sent the byte.
    Found(PathBuf),
    /// No recording of the run sent it: the other program was not recorded, its recording is not here, or the only recordings that hold
    /// the connection (by its addresses) never sent that byte on it.
    NotRecorded,
    /// More than one recording holds a connection with these addresses and sent the byte (a port reused within one run). None is
    /// picked; every one is named, in path order.
    Many(Vec<PathBuf>),
}

/// Whether `theirs`, a connection some recording noted, is the other end of `ours`: its local address is our peer and its peer our local
/// address, each compared as `canon_addr` reads it, so a dual-stack listener's `::ffff:127.0.0.1` and its client's `127.0.0.1` are one.
/// An address that cannot be read, an empty one included (a connection reset before it could be named records an empty peer), is
/// no address: it matches nothing, not even another empty one.
pub fn mirrors(ours: &ConnAddrs, theirs: &ConnAddrs) -> bool {
    let same = |a: &[u8], b: &[u8]| matches!((canon_addr(a), canon_addr(b)), (Some(x), Some(y)) if x == y);
    same(&theirs.local, &ours.peer) && same(&theirs.peer, &ours.local)
}

/// A connection both of whose addresses can be read, so that some other recording could hold its mirror.
fn nameable(c: &ConnAddrs) -> bool { canon_addr(&c.local).is_some() && canon_addr(&c.peer).is_some() }

/// `sa_family` of an IPv4 and an IPv6 address on macOS (`sys/socket.h`).
const AF_INET: u8 = 2;
const AF_INET6: u8 = 30;

/// A `sockaddr` as `127.0.0.1:5000` or `[::1]:5000`; `unknown` for bytes that are neither family's.
pub fn addr_text(sa: &[u8]) -> String {
    let port = |sa: &[u8]| u16::from_be_bytes([sa[2], sa[3]]);
    match sa.get(1).copied() {
        Some(AF_INET) if sa.len() >= 8 => format!("{}:{}", std::net::Ipv4Addr::new(sa[4], sa[5], sa[6], sa[7]), port(sa)),
        Some(AF_INET6) if sa.len() >= 24 => {
            let ip: [u8; 16] = sa[8..24].try_into().expect("16 bytes");
            format!("[{}]:{}", std::net::Ipv6Addr::from(ip), port(sa))
        }
        _ => "unknown".to_string(),
    }
}

/// The name a run's recordings share: `trace`'s file name without `.retrace` and without every `.child-<pid>` at its end, so that a
/// child's, a grandchild's and the root's all give the root's. The directory is kept as given.
fn root_stem(trace: &Path) -> PathBuf {
    let stem = crate::childrec::children_stem(trace);
    let name = stem.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut base = name.as_str();
    while let Some((head, pid)) = base.rsplit_once(".child-") {
        if head.is_empty() || pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) { break; }
        base = head;
    }
    stem.with_file_name(base)
}

/// The run's recordings other than `trace` itself: the root's (`X.retrace`, or `X` when it was named so) and every
/// `X.child-<pid>….retrace` in its directory, nested ones included, in path order. Files only; a recording still being written (a hidden
/// partial) is not one.
fn run_recordings(trace: &Path) -> Vec<PathBuf> {
    let root = root_stem(trace);
    let Some(name) = root.file_name().map(|n| n.to_string_lossy().into_owned()) else { return Vec::new() };
    let dir = match root.parent() { Some(d) if !d.as_os_str().is_empty() => d, _ => Path::new(".") };
    let own = trace.file_name();
    // Named through `trace`'s own directory, as the user gave it, so that what is printed is a path they can open from where they are.
    let mut all: Vec<PathBuf> = [format!("{name}.retrace"), name.clone()].iter().map(|n| trace.with_file_name(n)).filter(|p| p.is_file()).collect();
    all.extend(crate::runner::family_of(dir, &name).into_iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .filter(|n| n.ends_with(".retrace"))
        .map(|n| trace.with_file_name(n)));
    all.retain(|p| p.file_name() != own);
    all.sort();
    all.dedup();
    all
}

/// Whether `path` begins as a recording: this build's magic and a whole host record, which are the first few bytes and at most 4 KiB. A
/// run's candidates include the bare stem of a trace named `prog.retrace`, which is `prog`: possibly the program itself, which a full load
/// would read to its last byte before finding that it is not a recording.
fn is_recording(path: &Path) -> bool { matches!(retrace_trace::Reader::host(path), Ok(Some(_))) }

/// Whether the recording at `path` noted a connection that is the other end of `ours`. A file that is not a recording, and a recording that
/// cannot be read, is not one. The connections a recording noted are read from it once per command, whoever asks.
fn holds(run: &Shared, path: &Path, ours: &ConnAddrs) -> bool {
    if !is_recording(path) { return false; }
    let noted = run.borrow_mut().connections(path);
    noted.iter().any(|theirs| mirrors(ours, theirs))
}

/// The recordings of the run, other than `trace` itself, that noted a connection which is the other end of `conn`: those that hold it by
/// its addresses, whether or not they sent anything on it.
fn holders(run: &Shared, trace: &Path, conn: &ConnAddrs) -> Vec<PathBuf> {
    run_recordings(trace).into_iter().filter(|p| holds(run, p, conn)).collect()
}

/// The recording of the run that sent the byte at `offset` of the direction named by `dir_sent_by_peer` (true: what the other program sent,
/// so the program `trace` holds read it; false: what it received) on the connection `conn`, which the recording at `trace` noted. A
/// connection whose addresses cannot both be read was reset before it could be named: nothing is its mirror.
///
/// A recording is the answer only if it carried the byte, however many hold the connection: the addresses alone say the connection was
/// one of the program's, and a port reused within a run, or a recording that was copied from another run, can hold them without the byte.
/// Each recording that holds the mirror is replayed for its own stream index, which keeps those whose calls in that direction covered the
/// offset. None left is `NotRecorded`, one is the answer and several are all named. A candidate that does not replay is named on stderr and
/// left out. A caller holds no VM of its own while this runs: it replays the candidates, and a process holds one. Each recording is decoded
/// and replayed once per command, however often this is asked: `run` holds what was learned, and a candidate that failed is not tried again.
pub fn find_peer(run: &Shared, trace: &Path, conn: &ConnAddrs, offset: u64, dir_sent_by_peer: bool) -> Result<PeerLookup, String> {
    if !nameable(conn) { return Ok(PeerLookup::NotRecorded); }
    let mut carried = Vec::new();
    for p in holders(run, trace, conn) {
        // A recording of the run that does not replay (a copy that was edited, one from another build) cannot say what it carried. The
        // others still can, so it is named in one line and left out, not the end of the search.
        let index = run.borrow_mut().index(&p);
        match index {
            Ok(index) => if index.outside_carried(dir_sent_by_peer, offset, |theirs| mirrors(conn, theirs)) { carried.push(p); },
            Err(e) => eprintln!("retrace: left out of the search for the other program's recording, because it does not replay: {}: {e}", p.display()),
        }
    }
    Ok(match carried.len() {
        0 => PeerLookup::NotRecorded,
        1 => PeerLookup::Found(carried.remove(0)),
        _ => PeerLookup::Many(carried),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recordings::Recordings;
    use retrace_trace::{AcceptFrom, ConnectVerdict, Event, NetNote};

    fn v4(port: u16, last: u8) -> Vec<u8> {
        let mut v = vec![16, 2, (port >> 8) as u8, port as u8, 127, 0, 0, last];
        v.resize(16, 0);
        v
    }
    fn v6(port: u16, mapped_v4: Option<u8>) -> Vec<u8> {
        let mut v = vec![28, 30, (port >> 8) as u8, port as u8, 0, 0, 0, 0];
        let mut ip = [0u8; 16];
        match mapped_v4 { Some(last) => { ip[10] = 0xff; ip[11] = 0xff; ip[12..].copy_from_slice(&[127, 0, 0, last]); } None => ip[15] = 1 }
        v.extend(ip);
        v.resize(28, 0);
        v
    }
    fn conn(local: Vec<u8>, peer: Vec<u8>) -> ConnAddrs { ConnAddrs { local, peer } }

    #[test]
    fn a_connection_mirrors_the_one_with_its_addresses_swapped() {
        let ours = conn(v4(5000, 1), v4(50321, 1));
        assert!(mirrors(&ours, &conn(v4(50321, 1), v4(5000, 1))));
        assert!(!mirrors(&ours, &ours), "the same pair, not swapped, is not the other end");
        assert!(!mirrors(&ours, &conn(v4(50321, 1), v4(5001, 1))), "another port");
        assert!(!mirrors(&ours, &conn(v4(50321, 2), v4(5000, 1))), "another address");
    }

    #[test]
    fn a_dual_stack_listeners_mapped_address_is_the_clients_plain_one() {
        // The server's accept names its local `::ffff:127.0.0.1`; the client that connected to 127.0.0.1 names its peer so.
        let server = conn(v6(5000, Some(1)), v6(50321, Some(1)));
        let client = conn(v4(50321, 1), v4(5000, 1));
        assert!(mirrors(&server, &client) && mirrors(&client, &server));
        // An IPv6 loopback connection is its own family's: `[::1]` is not `127.0.0.1`.
        assert!(!mirrors(&conn(v6(5000, None), v6(50321, None)), &client));
        assert!(mirrors(&conn(v6(5000, None), v6(50321, None)), &conn(v6(50321, None), v6(5000, None))));
    }

    /// A connection reset before it could be named records an empty `peer`; one with no local address is as unnamed. Neither matches a
    /// recording, and two unnamed ends are not one connection.
    #[test]
    fn an_empty_address_matches_nothing() {
        let named = conn(v4(5000, 1), v4(50321, 1));
        let no_peer = conn(v4(5000, 1), vec![]);
        let no_local = conn(vec![], v4(50321, 1));
        for unnamed in [&no_peer, &no_local] {
            assert!(!mirrors(unnamed, &named) && !mirrors(&named, unnamed), "{unnamed:?}");
            assert!(!mirrors(unnamed, unnamed));
            assert!(!nameable(unnamed));
        }
        assert!(!mirrors(&conn(vec![], vec![]), &conn(vec![], vec![])));
        assert!(nameable(&named));
        // And it never reaches the directory: nothing is read for a connection that cannot be named.
        assert_eq!(find_peer(&Recordings::shared(), Path::new("/nonexistent/t.retrace"), &no_peer, 0, true), Ok(PeerLookup::NotRecorded));
    }

    #[test]
    fn addresses_print_as_the_program_wrote_them() {
        assert_eq!(addr_text(&v4(5000, 1)), "127.0.0.1:5000");
        assert_eq!(addr_text(&v6(50321, None)), "[::1]:50321");
        assert_eq!(addr_text(&v6(5000, Some(1))), "[::ffff:127.0.0.1]:5000");
        assert_eq!(addr_text(&[]), "unknown");
        assert_eq!(addr_text(&[16, 1, 0, 0, 0, 0, 0, 0]), "unknown", "a unix address");
        assert_eq!(addr_text(&[16, 2, 0, 80]), "unknown", "too short for its family");
    }

    fn touch(dir: &Path, names: &[&str]) {
        for n in names { std::fs::write(dir.join(n), b"x").unwrap(); }
    }
    fn names(v: Vec<PathBuf>) -> Vec<String> { v.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect() }
    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("retrace-peers-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Every recording of the run but the one asked from: the root's, a child's, a grandchild's. Another stem, a partial, a status and a
    /// name that only begins like the stem are not the run's.
    #[test]
    fn a_runs_recordings_are_the_roots_and_every_childs_but_not_the_asking_one() {
        let d = scratch("run");
        touch(&d, &["t.7.retrace", "t.7.child-1.retrace", "t.7.child-1.child-2.retrace", "t.7.child-9.retrace", "t.70.child-1.retrace",
                    "t.7.child-1.retrace.partial", ".t.7.child-3.status", ".t.7.child-4.retrace.partial", "u.retrace"]);
        let all = ["t.7.child-1.child-2.retrace", "t.7.child-1.retrace", "t.7.child-9.retrace", "t.7.retrace"];
        // From the root, from a child and from a grandchild the run is the same, less the one asking.
        for (from, without) in [("t.7.retrace", "t.7.retrace"), ("t.7.child-1.retrace", "t.7.child-1.retrace"), ("t.7.child-1.child-2.retrace", "t.7.child-1.child-2.retrace")] {
            let want: Vec<&str> = all.iter().copied().filter(|n| *n != without).collect();
            assert_eq!(names(run_recordings(&d.join(from))), want, "from {from}");
        }
        // A root named without `.retrace` (`-o t.bin`) is its own stem.
        touch(&d, &["t.bin", "t.bin.child-5.retrace", "t.bin.child-6.retrace"]);
        assert_eq!(names(run_recordings(&d.join("t.bin"))), ["t.bin.child-5.retrace", "t.bin.child-6.retrace"]);
        assert_eq!(names(run_recordings(&d.join("t.bin.child-5.retrace"))), ["t.bin", "t.bin.child-6.retrace"]);
        // A name the files do not have: nothing, and no directory is made up.
        assert!(run_recordings(&d.join("nothere.child-1.retrace")).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Candidates are named in the directory the trace was named in, as the user gave it.
    #[test]
    fn candidates_keep_the_directory_the_trace_was_named_in() {
        let d = scratch("rel");
        touch(&d, &["t.retrace", "t.child-1.retrace"]);
        assert_eq!(run_recordings(&d.join("t.child-1.retrace")), [d.join("t.retrace")]);
        assert_eq!(run_recordings(&d.join("t.retrace")), [d.join("t.child-1.retrace")]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// One accept noted by a recording, written with no program behind it: enough for the lookup that reads only landmarks' notes.
    fn recording_with(path: &Path, notes: Vec<NetNote>) {
        let mut w = retrace_trace::Writer::create(path).unwrap();
        for net in notes {
            w.append(&Event::Syscall { num: 30, args: [0; 8], ret: 5, ret1: 0, err: false, writes: vec![], thread: 0, clock: 0, net: Some(net) }).unwrap();
        }
    }

    /// Which recordings hold the other end of a connection by its addresses: an accept or a connect noted for the mirrored pair, in any
    /// recording of the run but the one asking. Whether a holder sent the byte is `find_peer`'s own question, answered by replaying it
    /// (`streamchase_e2e`), which a recording written with no program behind it cannot be.
    #[test]
    fn the_holders_of_a_connection_are_the_recordings_that_noted_its_mirror() {
        let d = scratch("find");
        let ours = conn(v4(5000, 1), v4(50321, 1));
        let theirs = conn(v4(50321, 1), v4(5000, 1));
        recording_with(&d.join("t.retrace"), vec![]);
        recording_with(&d.join("t.child-1.retrace"), vec![NetNote::Connect(ConnectVerdict::Outside { conn: theirs.clone() })]);
        recording_with(&d.join("t.child-2.retrace"), vec![NetNote::Accepted(AcceptFrom::Outside { conn: conn(v4(7000, 1), v4(7001, 1)) })]);
        let from = d.join("t.retrace");
        let run = Recordings::shared();
        assert_eq!(holders(&run, &from, &ours), [d.join("t.child-1.retrace")]);
        // Asked from the child that holds `theirs`, the same connection has no mirror anywhere: the root holds none, and the other child's pair is
        // another connection.
        assert_eq!(holders(&run, &d.join("t.child-1.retrace"), &theirs), Vec::<PathBuf>::new());
        // An accept noted for the same pair is as good as a connect. A command that has read a recording keeps what it read, so this is
        // a new command's view of the directory.
        recording_with(&d.join("t.child-2.retrace"), vec![NetNote::Accepted(AcceptFrom::Outside { conn: theirs.clone() })]);
        assert_eq!(holders(&Recordings::shared(), &from, &ours), [d.join("t.child-1.retrace"), d.join("t.child-2.retrace")]);
        // A connection that cannot be named has no holder, and no directory is read for it.
        assert_eq!(find_peer(&run, &from, &conn(v4(5000, 1), vec![]), 0, true), Ok(PeerLookup::NotRecorded));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The bare stem of `prog.retrace` is `prog`, which can be the program itself: a file that does not begin as a recording is no holder,
    /// and costs its header, not a decode of the whole file.
    #[test]
    fn a_file_that_is_not_a_recording_is_skipped_without_a_load() {
        let d = scratch("notrec");
        let ours = conn(v4(5000, 1), v4(50321, 1));
        let theirs = conn(v4(50321, 1), v4(5000, 1));
        recording_with(&d.join("prog.retrace"), vec![]);
        recording_with(&d.join("prog.child-1.retrace"), vec![NetNote::Connect(ConnectVerdict::Outside { conn: theirs })]);
        // The program: no magic, megabytes long. And one whose magic is another build's, and an empty file.
        std::fs::write(d.join("prog"), vec![0xcf; 8 << 20]).unwrap();
        let mut other = retrace_trace::TRACE_MAGIC.to_vec();
        other[3] ^= 0xff;
        other.resize(4096, 0);
        std::fs::write(d.join("prog.child-2.retrace"), other).unwrap();
        std::fs::write(d.join("prog.child-3.retrace"), b"").unwrap();
        let from = d.join("prog.retrace");
        let decodes = retrace_trace::decode_count();
        let run = Recordings::shared();
        assert_eq!(holders(&run, &from, &ours), [d.join("prog.child-1.retrace")]);
        assert_eq!(retrace_trace::decode_count() - decodes, 1, "only the one recording was decoded");
        assert_eq!(run.borrow().work(), (1, 0), "and none was indexed");
        // Asked again, in the same command, nothing is read again.
        assert_eq!(holders(&run, &from, &ours), [d.join("prog.child-1.retrace")]);
        assert_eq!(retrace_trace::decode_count() - decodes, 1, "a second question decoded nothing");
        assert!(is_recording(&d.join("prog.child-1.retrace")));
        for not in ["prog", "prog.child-2.retrace", "prog.child-3.retrace"] { assert!(!is_recording(&d.join(not)), "{not}"); }
        let _ = std::fs::remove_dir_all(&d);
    }
}
