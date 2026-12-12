//! M65 D9: following a byte a read wrote across an in-program stream (a pipe, a socket pair, a TCP connection) to the
//! send that wrote it. The box's model counts every stream's bytes from each call's own return, so a replay with the
//! box's stream log on yields, for every read and write call, the stream, the offset the call started at and the
//! guest buffers it moved. One pass over the whole recording builds the index; `sender_of` then maps a byte of a
//! read's buffer to its stream offset, and the offset to the write that covers it. Nothing here is recorded, and the
//! index only informs what the debugger prints: no replay decision reads it.

use std::collections::BTreeMap;
use retrace_core::{Advance, StreamKey, StreamOp};
use crate::debug::Exec;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    Sent(Sent),
    /// The read's other end is outside the program.
    Outside,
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
    /// One replay of the whole recording with the stream log on. The live session is dropped for it (one VM per
    /// process) and the cursor is put back afterwards.
    pub fn build(exec: &mut Exec) -> Result<StreamIndex, String> {
        let at = exec.cursor();
        let pass = Self::pass(exec);
        // The cursor goes back whether or not the pass worked: its live session was dropped for it.
        exec.recover(at)?;
        Ok(Self::from_ops(pass?))
    }

    fn pass(exec: &mut Exec) -> Result<Vec<(u64, StreamOp)>, String> {
        let mut s = exec.fresh_session()?;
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
        let Some(key) = read.key else { return Received::Outside };
        let Some((rpos, rrun)) = place(&read.spans, va) else { return Received::Unknown };
        let offset = read.offset + rpos;
        let Some(&wi) = self.writes.get(&key).and_then(|v| v.iter().find(|&&i| {
            let w = &self.ops[i].1;
            w.offset <= offset && offset < w.offset + w.spans.iter().map(|s| s.1).sum::<u64>()
        })) else { return Received::Unknown };
        let (landmark, w) = &self.ops[wi];
        if *landmark > read_landmark { return Received::Unknown; }
        let Some((wpos, wrun)) = place_offset(&w.spans, offset - w.offset) else { return Received::Unknown };
        // The asked bytes are followed whole when they lie in one run of the read's buffer and one run of the send's.
        let whole = len <= rrun && len <= wrun.1;
        Received::Sent(Sent { landmark: *landmark, thread: w.thread, source: wrun.0 + wpos, whole })
    }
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
        StreamOp { key, write, offset, spans: spans.to_vec(), thread }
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
    }

    #[test]
    fn no_covering_write_is_unknown_and_an_outside_read_says_so() {
        let idx = StreamIndex::from_ops(vec![
            (3, op(Some(K), true, 0, &[(0x1000, 4)], 1)),
            (5, op(Some(K), false, 4, &[(0x9000, 4)], 0)),
            (6, op(None, false, 0, &[(0xb000, 4)], 0)),
        ]);
        assert_eq!(idx.sender_of(5, 0x9000, 1), Received::Unknown, "offset 4 was never sent");
        assert_eq!(idx.sender_of(6, 0xb001, 1), Received::Outside);
        assert_eq!(idx.sender_of(6, 0xc000, 1), Received::Unknown, "not in the read's buffer");
        assert_eq!(idx.sender_of(9, 0x9000, 1), Received::Unknown, "no read ended at landmark 9");
    }
}
