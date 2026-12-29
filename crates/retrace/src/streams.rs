//! M65 D9: following a byte a read wrote across an in-program stream (a pipe, a socket pair, a TCP connection) to the
//! send that wrote it. The box's model counts every stream's bytes from each call's own return, so a replay with the
//! box's stream log on yields, for every read and write call, the stream, the offset the call started at and the
//! guest buffers it moved. One pass over the whole recording builds the index; `sender_of` then maps a byte of a
//! read's buffer to its stream offset, and the offset to the write that covers it. Nothing here is recorded, and the
//! index only informs what the debugger prints: no replay decision reads it.

use std::collections::BTreeMap;
use retrace_core::{Advance, ReplaySession, StreamKey, StreamOp};
use retrace_trace::ConnAddrs;

/// The write call that sent a byte.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// Landmarks consumed once the send is: `(landmark, 0)` is the position after it. A piece of a write that parked
    /// is tagged with its park's landmark.
    pub landmark: u64,
    pub thread: usize,
    /// The guest address the first asked byte was sent from.
    pub source: u64,
    /// False when the asked bytes are not one contiguous run of one send, so only the first byte is followed.
    pub whole: bool,
}

impl Sent {
    /// This send for a caller that asks about `len` bytes starting in a read's buffer, which holds only `room` of them from the first on: if the
    /// read runs out first the bytes are not one run, whatever the send held.
    pub fn within_read(mut self, len: u64, room: u64) -> Sent {
        self.whole &= len <= room;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    Sent(Sent),
    /// The read's other end is another program. `fd` is the descriptor the read was made on, `conn` the connection's two addresses as
    /// the recorder noted them (`None` for a pipe a child holds, which has none) and `offset` the byte's position in what that program
    /// sent, counted from the returns of the reads before it. `room` is how many bytes of the read's buffer lie from the asked byte to
    /// the end of the run the read wrote there, so a caller can tell whether the bytes it asked about were all this read's.
    Outside { fd: u64, conn: Option<ConnAddrs>, offset: u64, room: u64 },
    /// No write the index holds covers the byte.
    Unknown,
}

/// Every stream op of one recording, in the order the calls ran, each with the landmark count after its call.
#[derive(Debug, Default)]
pub struct StreamIndex {
    ops: Vec<(u64, StreamOp)>,
    /// Each stream's write ops, as indices into `ops`, in offset order.
    writes: BTreeMap<StreamKey, Vec<usize>>,
}

impl StreamIndex {
    /// The index of a recording, from one replay of it in `session` with the stream log on, which is a session at the recording's
    /// start. The process holds no other VM while it runs (one VM per process), so the caller has released its own. The
    /// error is the replay's, with no recording named: `Recordings::index` holds it and each caller adds the path it was given.
    pub fn of_session(session: ReplaySession) -> Result<StreamIndex, String> {
        Ok(Self::from_ops(Self::replay(session)?))
    }

    fn replay(mut s: ReplaySession) -> Result<Vec<(u64, StreamOp)>, String> {
        s.enable_stream_log();
        let mut tagged = Vec::new();
        loop {
            let adv = s.advance_or_end().map_err(|d| format!("the stream index's replay diverged at landmark {}: {}", d.landmark, d.detail))?;
            let l = s.landmark() as u64;
            tagged.extend(s.take_stream_ops().into_iter().map(|op| (l, op)));
            match adv {
                Advance::Exited(_) => return Ok(tagged),
                Advance::Event => {}
                _ => return Err("the stream index's replay stopped at a breakpoint it never armed".into()),
            }
        }
    }

    pub fn from_ops(ops: Vec<(u64, StreamOp)>) -> StreamIndex {
        let mut writes: BTreeMap<StreamKey, Vec<usize>> = BTreeMap::new();
        for (i, (_, op)) in ops.iter().enumerate() {
            if let (true, Some(k)) = (op.write, op.key) { writes.entry(k).or_default().push(i); }
        }
        for v in writes.values_mut() { v.sort_by_key(|&i| ops[i].1.offset); }
        StreamIndex { ops, writes }
    }

    /// Where the `len` bytes at `va`, which the read that ended at landmark `read_landmark` wrote, were sent from.
    /// The first byte decides: its stream offset is the read op's own offset plus its place in the read's buffers, and
    /// the write op of the same stream whose bytes cover that offset gives the address. `Unknown` when there is none.
    pub fn sender_of(&self, read_landmark: u64, va: u64, len: u64) -> Received {
        let Some((_, read)) = self.ops.iter().find(|(l, op)| *l == read_landmark && !op.write && place(&op.spans, va).is_some()) else {
            return Received::Unknown;
        };
        let Some((rpos, rrun)) = place(&read.spans, va) else { return Received::Unknown };
        let offset = read.offset + rpos;
        // Another program's connection, or a pipe a child holds: no write of this recording is its sender.
        let key = match read.key {
            None | Some(StreamKey::Outside { .. }) => return Received::Outside { fd: read.fd, conn: read.conn.clone(), offset, room: rrun },
            Some(key) => key,
        };
        let Some(&wi) = self.writes.get(&key).and_then(|v| v.iter().find(|&&i| covers(&self.ops[i].1, offset))) else { return Received::Unknown };
        let (landmark, w) = &self.ops[wi];
        if *landmark > read_landmark { return Received::Unknown; }
        let Some((wpos, wrun)) = place_offset(&w.spans, offset - w.offset) else { return Received::Unknown };
        // The asked bytes are followed whole when they lie in one run of the read's buffer and one run of the send's.
        Received::Sent(Sent { landmark: *landmark, thread: w.thread, source: wrun.0 + wpos, whole: len <= wrun.1 }.within_read(len, rrun))
    }

    /// Whether this recording's calls on a connection to another program, which `ours` accepts by its addresses, carried byte `offset`
    /// of the direction it sent (`sent`) or received: some call of that direction started at or before it and ended after it. The
    /// bytes a call moved are the spans it was logged with, so a call whose buffers were not readable carries none.
    pub fn outside_carried(&self, sent: bool, offset: u64, ours: impl Fn(&ConnAddrs) -> bool) -> bool {
        self.ops.iter().map(|(_, op)| op).any(|op| {
            matches!(op.key, Some(StreamKey::Outside { write, .. }) if write == sent)
                && op.conn.as_ref().is_some_and(&ours)
                && covers(op, offset)
        })
    }

    /// The send of this recording that carried byte `offset` of what it sent on the connection `ours` accepts by its addresses (this is the
    /// recording of the program that sent, found through `outside_carried`): the call whose bytes cover the offset, its landmark and thread, and
    /// the address the byte was sent from. `len` is how many bytes the caller asks about, which decides `Sent::whole`: they are one run only if
    /// they lie in the one span of the send's buffers that holds the first. None when no send covers the byte, or when more than one connection
    /// the recording holds accepts `ours` and carried it, since the other program's own count of bytes cannot tell which it meant.
    pub fn outside_send(&self, offset: u64, len: u64, ours: impl Fn(&ConnAddrs) -> bool) -> Option<Sent> {
        let mut covering = self.ops.iter().filter(|(_, op)| {
            matches!(op.key, Some(StreamKey::Outside { write: true, .. }))
                && op.conn.as_ref().is_some_and(&ours)
                && covers(op, offset)
        });
        let (landmark, send) = covering.next()?;
        if covering.any(|(_, other)| other.key != send.key) { return None; }
        let (into, run) = place_offset(&send.spans, offset - send.offset)?;
        Some(Sent { landmark: *landmark, thread: send.thread, source: run.0 + into, whole: len <= run.1 })
    }
}

/// Whether the bytes `op` moved, its spans laid end to end from its offset, include stream byte `offset`. `outside_carried` (which names the recording
/// that held a byte), `outside_send` (which names the call) and `sender_of` all ask it, so the recording found and the call named cannot drift apart.
fn covers(op: &StreamOp, offset: u64) -> bool {
    op.offset <= offset && offset < op.offset + op.spans.iter().map(|s| s.1).sum::<u64>()
}

/// Where `va` lies in `spans` laid end to end: its offset from the first byte and the bytes left in its span.
fn place(spans: &[(u64, u64)], va: u64) -> Option<(u64, u64)> {
    let mut before = 0;
    for &(base, len) in spans {
        if va >= base && va - base < len { return Some((before + (va - base), len - (va - base))); }
        before += len;
    }
    None
}

/// The span the byte at `off` of `spans` laid end to end falls in, as `(offset into the span, (the span's base, bytes from the byte to the span's end))`.
fn place_offset(spans: &[(u64, u64)], off: u64) -> Option<(u64, (u64, u64))> {
    let mut before = 0;
    for &(base, len) in spans {
        if off < before + len { let into = off - before; return Some((into, (base, len - into))); }
        before += len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(key: Option<StreamKey>, write: bool, offset: u64, spans: &[(u64, u64)], thread: usize) -> StreamOp {
        StreamOp { key, write, offset, spans: spans.to_vec(), thread, fd: 0, conn: None }
    }
    const K: StreamKey = StreamKey::Sock(7);

    #[test]
    fn a_byte_maps_through_the_offsets_to_its_send() {
        let idx = StreamIndex::from_ops(vec![
            (3, op(Some(K), true, 0, &[(0x1000, 10)], 1)),
            (5, op(Some(K), true, 10, &[(0x2000, 4), (0x3000, 6)], 1)),
            (8, op(Some(K), false, 4, &[(0x9000, 16)], 0)),
        ]);
        // read byte 0 is stream offset 4: the first send, at 0x1004.
        assert_eq!(idx.sender_of(8, 0x9000, 1), Received::Sent(Sent { landmark: 3, thread: 1, source: 0x1004, whole: true }));
        // read byte 6 (offset 10) is the second send's first byte.
        assert_eq!(idx.sender_of(8, 0x9006, 1), Received::Sent(Sent { landmark: 5, thread: 1, source: 0x2000, whole: true }));
        // 4 bytes from offset 10 are whole in the send's first span; 5 cross into its second.
        assert!(matches!(idx.sender_of(8, 0x9006, 4), Received::Sent(Sent { whole: true, .. })));
        assert!(matches!(idx.sender_of(8, 0x9006, 5), Received::Sent(Sent { whole: false, .. })));
        // read byte 10 (offset 14) is the second send's second span, its first byte.
        assert_eq!(idx.sender_of(8, 0x900a, 1), Received::Sent(Sent { landmark: 5, thread: 1, source: 0x3000, whole: true }));
        // 6 bytes from offset 4 would cross into the second send.
        assert!(matches!(idx.sender_of(8, 0x9000, 7), Received::Sent(Sent { whole: false, .. })));
        // Two bytes at the end of the read's buffer lie in the second send's second span, which holds both: whole. Asked from the buffer's last
        // byte, only one of them is the read's, so they are not one run, though the send held both.
        assert!(matches!(idx.sender_of(8, 0x900e, 2), Received::Sent(Sent { whole: true, .. })));
        assert!(matches!(idx.sender_of(8, 0x900f, 2), Received::Sent(Sent { whole: false, .. })), "the read has one byte from 0x900f");
    }

    #[test]
    fn a_send_is_whole_only_if_the_read_held_every_byte_asked() {
        let s = Sent { landmark: 5, thread: 0, source: 0x2000, whole: true };
        assert!(s.clone().within_read(8, 8).whole && s.clone().within_read(4, 8).whole);
        assert!(!s.clone().within_read(8, 7).whole, "the read's buffer ends first");
        assert!(!Sent { whole: false, ..s }.within_read(1, 8).whole, "a send that was not whole stays so");
    }

    #[test]
    fn no_covering_write_is_unknown() {
        let idx = StreamIndex::from_ops(vec![
            (3, op(Some(K), true, 0, &[(0x1000, 4)], 1)),
            (5, op(Some(K), false, 4, &[(0x9000, 4)], 0)),
        ]);
        assert_eq!(idx.sender_of(5, 0x9000, 1), Received::Unknown, "offset 4 was never sent");
        assert_eq!(idx.sender_of(5, 0xc000, 1), Received::Unknown, "not in the read's buffer");
        assert_eq!(idx.sender_of(9, 0x9000, 1), Received::Unknown, "no read ended at landmark 9");
    }

    fn addrs(local: u8, peer: u8) -> ConnAddrs {
        let sa = |port: u16| { let mut v = vec![16, 2, (port >> 8) as u8, port as u8, 127, 0, 0, 1]; v.resize(16, 0); v };
        ConnAddrs { local: sa(5000 + u16::from(local)), peer: sa(6000 + u16::from(peer)) }
    }

    /// A call on a connection to another program: its key is the connection's open file and the direction, and it carries the descriptor
    /// and the addresses the box noted.
    fn out(id: u64, write: bool, fd: u64, offset: u64, spans: &[(u64, u64)], conn: &ConnAddrs) -> StreamOp {
        StreamOp { key: Some(StreamKey::Outside { id, write }), write, offset, spans: spans.to_vec(), thread: 0, fd, conn: Some(conn.clone()) }
    }

    #[test]
    fn a_read_from_another_program_names_its_descriptor_connection_and_offset() {
        let c = addrs(1, 2);
        let idx = StreamIndex::from_ops(vec![
            // Two reads on fd 7: the second starts at offset 6 and its buffers are two runs.
            (4, out(0, false, 7, 0, &[(0x9000, 6)], &c)),
            (6, out(0, false, 7, 6, &[(0xa000, 2), (0xb000, 4)], &c)),
            // A read on another connection, and a send of this program's own on the first.
            (7, out(1, false, 9, 0, &[(0xc000, 3)], &addrs(3, 4))),
            (8, out(0, true, 7, 0, &[(0x1000, 5)], &c)),
        ]);
        assert_eq!(idx.sender_of(4, 0x9003, 1), Received::Outside { fd: 7, conn: Some(c.clone()), offset: 3, room: 3 });
        // The first byte of the second run of the second read is offset 6 + 2.
        assert_eq!(idx.sender_of(6, 0xb000, 1), Received::Outside { fd: 7, conn: Some(c.clone()), offset: 8, room: 4 });
        assert_eq!(idx.sender_of(7, 0xc002, 1), Received::Outside { fd: 9, conn: Some(addrs(3, 4)), offset: 2, room: 1 });
        // What the program sent is not what it read: a send of its own never answers a read from the other program.
        assert_eq!(idx.sender_of(4, 0x1000, 1), Received::Unknown);
        assert_eq!(idx.sender_of(4, 0xc000, 1), Received::Unknown, "not in this read's buffer");
    }

    #[test]
    fn a_read_from_a_pipe_a_child_holds_has_no_connection() {
        let idx = StreamIndex::from_ops(vec![(6, op(None, false, 12, &[(0xb000, 4)], 0))]);
        assert_eq!(idx.sender_of(6, 0xb001, 1), Received::Outside { fd: 0, conn: None, offset: 13, room: 3 });
        assert_eq!(idx.sender_of(6, 0xc000, 1), Received::Unknown, "not in the read's buffer");
    }

    /// The send in the other program's recording that carried a byte: the call whose bytes cover the offset, in the direction that program
    /// sent, on the connection the caller says is the one. The address is the span's own base plus the byte's place in it.
    #[test]
    fn outside_send_finds_the_piece_and_the_address() {
        let (c, other) = (addrs(1, 2), addrs(3, 4));
        let ours = |want: &ConnAddrs| { let want = want.clone(); move |c: &ConnAddrs| *c == want };
        let mut second = out(0, true, 5, 4, &[(0x2000, 4), (0x3000, 2)], &c);
        second.thread = 2;
        let idx = StreamIndex::from_ops(vec![
            // Two sends of 4 and 6 bytes, each in two spans, then a read of 12 bytes on the same connection, then a send on another.
            (3, out(0, true, 5, 0, &[(0x1000, 2), (0x1800, 2)], &c)),
            (5, second),
            (6, out(0, false, 5, 0, &[(0x9000, 12)], &c)),
            (8, out(1, true, 6, 0, &[(0x4000, 20)], &other)),
        ]);
        // Byte 5 is the second send's second byte, in its first span.
        let s = idx.outside_send(5, 1, ours(&c)).expect("byte 5 was sent");
        assert_eq!((s.landmark, s.thread, s.source, s.whole), (5, 2, 0x2001, true));
        // The pieces of one send: the first send's second span, the second send's first byte and its second span.
        assert_eq!(idx.outside_send(3, 1, ours(&c)).map(|s| (s.landmark, s.source)), Some((3, 0x1801)));
        assert_eq!(idx.outside_send(4, 1, ours(&c)).map(|s| (s.landmark, s.source)), Some((5, 0x2000)));
        assert_eq!(idx.outside_send(8, 1, ours(&c)).map(|s| (s.landmark, s.source)), Some((5, 0x3000)));
        assert_eq!(idx.outside_send(0, 1, ours(&c)).map(|s| (s.landmark, s.source)), Some((3, 0x1000)));
        // `len` decides `whole`: from 0x2001 three bytes are left in the span.
        assert!(idx.outside_send(5, 3, ours(&c)).unwrap().whole);
        assert!(!idx.outside_send(5, 4, ours(&c)).unwrap().whole);
        // Past the last byte sent (4 + 6 = 10) there is no send, though the read of 12 bytes covers offset 10: a read never answers.
        assert_eq!(idx.outside_send(10, 1, ours(&c)), None);
        assert_eq!(idx.outside_send(11, 1, ours(&c)), None);
        // Another connection has its own count of bytes.
        assert_eq!(idx.outside_send(5, 1, ours(&other)).map(|s| (s.landmark, s.source)), Some((8, 0x4005)));
        assert_eq!(idx.outside_send(5, 1, ours(&addrs(9, 9))), None, "a connection the recording does not hold");
        // A send whose buffers could not be read carries nothing.
        let idx = StreamIndex::from_ops(vec![(3, out(0, true, 5, 0, &[], &c))]);
        assert_eq!(idx.outside_send(0, 1, ours(&c)), None);
    }

    /// Two connections of one recording that carry the same pair of addresses (a port reused within a run) both cover offset 0; which one
    /// the other program meant cannot be told from here, so none is named.
    #[test]
    fn outside_send_names_none_when_two_connections_carry_the_byte() {
        let c = addrs(1, 2);
        let ours = |want: &ConnAddrs| { let want = want.clone(); move |c: &ConnAddrs| *c == want };
        let idx = StreamIndex::from_ops(vec![
            (3, out(0, true, 5, 0, &[(0x1000, 4)], &c)),
            (5, out(1, true, 6, 0, &[(0x2000, 4)], &c)),
            (7, out(1, true, 6, 4, &[(0x3000, 4)], &c)),
        ]);
        assert_eq!(idx.outside_send(1, 1, ours(&c)), None, "both connections sent byte 1");
        assert_eq!(idx.outside_send(6, 1, ours(&c)).map(|s| (s.landmark, s.source)), Some((7, 0x3002)), "only the second sent byte 6");
    }

    #[test]
    fn an_index_says_which_direction_of_which_connection_carried_a_byte() {
        let (c, other) = (addrs(1, 2), addrs(3, 4));
        let ours = |want: &ConnAddrs| { let want = want.clone(); move |c: &ConnAddrs| *c == want };
        let idx = StreamIndex::from_ops(vec![
            // This recording sent 5 then 3 bytes on `c` (offsets 0..8), and received 4 on it, and sent 9 on `other`.
            (3, out(0, true, 5, 0, &[(0x1000, 5)], &c)),
            (5, out(0, true, 5, 5, &[(0x2000, 3)], &c)),
            (6, out(0, false, 5, 0, &[(0x9000, 4)], &c)),
            (8, out(1, true, 6, 0, &[(0x3000, 9)], &other)),
        ]);
        assert!(idx.outside_carried(true, 0, ours(&c)) && idx.outside_carried(true, 7, ours(&c)), "both ends of what was sent");
        assert!(!idx.outside_carried(true, 8, ours(&c)), "one past the last byte sent");
        assert!(idx.outside_carried(false, 3, ours(&c)) && !idx.outside_carried(false, 4, ours(&c)), "the other direction counts its own bytes");
        assert!(idx.outside_carried(true, 8, ours(&other)) && !idx.outside_carried(false, 0, ours(&other)), "another connection, another count");
        assert!(!idx.outside_carried(true, 0, ours(&addrs(9, 9))), "a connection it does not hold");
        // A send whose buffers could not be read carries no byte.
        let idx = StreamIndex::from_ops(vec![(3, out(0, true, 5, 0, &[], &c))]);
        assert!(!idx.outside_carried(true, 0, ours(&c)));
    }
}
