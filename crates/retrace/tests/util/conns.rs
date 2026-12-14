//! M66: the connections to another program that a recording holds, read from its own landmarks, for the rows that ask the
//! debugger about a byte that came over one. This is the test's own oracle: the addresses are the ones the recorder noted at
//! `accept` and `connect`, and every offset is the sum of the returns of the reads before it, so a row never asks the
//! debugger what it should have answered.
use std::path::Path;
use retrace_trace::{AcceptFrom, ConnAddrs, ConnectVerdict, Event, NetNote};

/// One `read` of an outside connection: the position after it (`goto <landmark> 0`), the buffer it filled, what it returned and
/// the offset of its first byte in what the other program sent.
#[derive(Clone, Debug)]
pub struct ConnRead { pub landmark: u64, pub buf: u64, pub ret: u64, pub offset: u64 }

/// A connection to another program: its guest descriptor, the two addresses the recorder noted, the reads the program made on it
/// and the writes (`landmark`, `offset`, `len`).
#[derive(Clone, Debug)]
pub struct Conn { pub fd: u64, pub conn: ConnAddrs, pub reads: Vec<ConnRead>, pub writes: Vec<(u64, u64, u64)> }

/// The `read`, `write` and `_nocancel` twins' numbers.
const READS: [u64; 2] = [3, 396];
const WRITES: [u64; 2] = [4, 398];

/// The outside connections of the recording at `trace`, in the order the program made them.
pub fn connections(trace: &Path) -> Vec<Conn> {
    let (events, _) = retrace_trace::Reader::open_checked(trace).unwrap_or_else(|e| panic!("{trace:?}: {e}"));
    let mut conns: Vec<Conn> = Vec::new();
    // The landmarks are the events but for the outside wakes (records between landmarks, which the debugger's positions do not count), the opening
    // snapshot first: the landmark at index `i` of them is followed by the position `(i + 1, 0)`.
    let mut kept = 0u64;
    for e in &events {
        if matches!(e, Event::OutsideWake(_)) { continue; }
        kept += 1;
        let landmark = kept;
        let Event::Syscall { num, args, ret, err: false, net, .. } = e else { continue };
        match net {
            Some(NetNote::Accepted(AcceptFrom::Outside { conn })) => conns.push(Conn { fd: *ret, conn: conn.clone(), reads: vec![], writes: vec![] }),
            Some(NetNote::Connect(ConnectVerdict::Outside { conn })) => conns.push(Conn { fd: args[0], conn: conn.clone(), reads: vec![], writes: vec![] }),
            _ => {}
        }
        // A descriptor number may be reused after a close: the latest connection on it is the one a later call is on.
        let Some(c) = conns.iter_mut().rev().find(|c| c.fd == args[0]) else { continue };
        if READS.contains(num) && *ret > 0 {
            let offset = c.reads.iter().map(|r| r.ret).sum();
            c.reads.push(ConnRead { landmark, buf: args[1], ret: *ret, offset });
        } else if WRITES.contains(num) && *ret > 0 {
            let offset = c.writes.iter().map(|w| w.2).sum();
            c.writes.push((landmark, offset, *ret));
        }
    }
    conns
}

/// A `sockaddr_in` or `sockaddr_in6` as `127.0.0.1:5000` or `[::1]:5000`.
pub fn show(sa: &[u8]) -> String {
    let port = u16::from_be_bytes([sa[2], sa[3]]);
    match sa[1] {
        2 => format!("{}.{}.{}.{}:{port}", sa[4], sa[5], sa[6], sa[7]),
        30 => format!("[{}]:{port}", std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&sa[8..24]).unwrap())),
        f => panic!("family {f}"),
    }
}
