//! M48 §3c (K1): the guest's own kqueues, and the byte counts of the guest's pipes that their read
//! and write filters answer from (R4). Pure data with no `Box_` access, the `kq.rs` pattern:
//! `Box_` owns one (`Box_::gkq`) and carries it through every rebuild path in `BoxState`, because
//! a mid-run capture cannot re-derive it.
//!
//! Natively, a change the kernel rejects becomes an `EV_ERROR` event, and a change carrying `EV_RECEIPT` an
//! event of its own. Since M55 the model makes both (`apply`, T0-receipt): a call whose changes produced
//! any returns them without scanning, and one with none scans exactly when it has an event list (F7).
//! A shape the model does not know is still refused by value, naming its index and fields (R5).

use std::collections::{BTreeMap, VecDeque};

use retrace_arch::{Kevent, EVFILT_READ, EVFILT_USER, EVFILT_WRITE, EV_ADD, EV_CLEAR, EV_DELETE,
                   EV_ENABLE, EV_EOF, EV_ERROR, EV_ONESHOT, EV_RECEIPT, EV_SYSFLAGS, NOTE_FFAND, NOTE_FFCOPY,
                   NOTE_FFCTRLMASK, NOTE_FFLAGSMASK, NOTE_FFOR, NOTE_TRIGGER};
use retrace_trace::{ConnAddrs, HostKevent};

/// `EV_DISABLE` (SDK `sys/event.h`). Task 2's constants stop short of it.
pub const EV_DISABLE: u16 = 0x0008;
/// `sizeof(struct kevent)` (SDK `sys/event.h`).
pub const KEVENT_BYTES: usize = 32;
/// A new guest pipe's buffer: `EVFILT_WRITE`'s `data` on an empty pipe (t0 M3).
pub const PIPE_SIZE: u64 = 16384;
/// What the buffer grows to when a write takes the held bytes past `PIPE_SIZE` (Ruling T4-pipesize,
/// `pipesizeprobe.c`: even one byte past it grows it, and it never shrinks).
pub const PIPE_SIZE_GROWN: u64 = 65536;
/// `PIPE_BUF` (SDK `sys/syslimits.h`): a write end is ready while this much room is left (F9).
pub const PIPE_BUF: u64 = 512;
/// A Unix stream socket pair's buffer, each direction (M55, `p0/sockprobe.txt`): `SO_SNDBUF` and `SO_RCVBUF`
/// are 8192 and `EVFILT_WRITE`'s `data` on an empty pair.
pub const SOCK_CAPACITY: u64 = 8192;
/// `SO_SNDLOWAT` (M55): a write end is ready while at least this much room is free.
pub const SOCK_LOWAT: u64 = 2048;
/// M65 (T0-cap): what a loopback TCP end accepts with no reader, the model's own number (native's autotunes).
pub const TCP_CAPACITY: u64 = 262144;
/// M65 (T0-lowat): a TCP end's write is ready while at least this much room is free.
pub const TCP_LOWAT: u64 = 2048;
/// The bits of a knote's creating flags a delivery hands back (t0 M3, `read on the write end,
/// reader closed`, whose knote was added `EV_ADD|EV_ENABLE`). Every measured delivery returns the
/// add's flags verbatim (`detect`: `0x21`).
pub const ADD_FLAGS_RETURNED: u16 = !EV_SYSFLAGS;

/// The most a blocking write to an empty guest pipe completes at once (T0-blockwrite: 65536 from the first
/// write, measured; a socket direction is `SOCK_CAPACITY`). It is NOT `PIPE_SIZE`, which answers a different
/// question: the `data` of `EVFILT_WRITE` on an empty pipe (16384). The two disagree on purpose.
pub const PIPE_WRITE_CAPACITY: u64 = 65536;

/// What a guest pipe or socket end is to a blocking call (M55 3g, 3f).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoEnd {
    pub socket: bool,
    /// A read call can use this end / a write call can use it. A socket end is both.
    pub readable: bool,
    pub writable: bool,
    /// Bytes this end has to read. `None` once the model lost the count.
    pub unread: Option<u64>,
    /// Bytes already held in the buffer a write on this end fills.
    pub held: Option<u64>,
    /// What a blocking write can complete: `capacity - held`.
    pub capacity: u64,
    pub other_open: bool,
    pub nonblock: bool,
    pub nosigpipe: bool,
    /// M63: a child process holds an end of this pipe, so its bytes follow from the child and not from the
    /// guest's own calls: its calls are forwarded and replayed like a file's, and the byte count is not kept.
    pub external: bool,
    /// M65: a TCP end inside the program, whether the peer shut its write side, and the end's socket timeouts
    /// in guest-clock ticks.
    pub tcp: bool,
    pub peer_shut_wr: bool,
    /// The end's own `shutdown(SHUT_RD)`: its reads are end-of-file.
    pub shut_rd: bool,
    pub rcvtimeo: Option<u64>,
    pub sndtimeo: Option<u64>,
}

/// `(nonblock, nosigpipe, rcvtimeo, sndtimeo)` of a socket not yet bound to a model object.
type PlainFlags = (bool, bool, Option<u64>, Option<u64>);

/// M65 D9: which byte stream a read or write call is on. A read's key is its peer's writer key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum StreamKey {
    /// The direction a socket end (by id) writes.
    Sock(u64),
    /// A guest pipe (by id).
    Pipe(u64),
    /// M66: the direction an outside connection (by its open file's id) carries: `write` is what the program sent, otherwise what it
    /// received. Its other end is another program, so no write of this recording matches a read's key.
    Outside { id: u64, write: bool },
}

/// M65 D9: one read or write call (or one piece of a parked write) on a stream, as the debugger's index pass sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamOp {
    /// `None`: the other end is outside the program (an outside connection, or a pipe a child holds).
    pub key: Option<StreamKey>,
    pub write: bool,
    /// The stream position before the call.
    pub offset: u64,
    /// The call's buffers in order, trimmed to what it moved: guest address and length.
    pub spans: Vec<(u64, u64)>,
    pub thread: usize,
    /// M66: the guest descriptor the call was made on.
    pub fd: u64,
    /// M66: for a call on a connection to another program, the connection's two addresses as the recorder noted them.
    pub conn: Option<ConnAddrs>,
}

/// The refusal for a guest end whose byte count the model lost (the pipe and socket spellings).
pub fn lost_count(fd: u64, socket: bool) -> String {
    if socket { sock_lost(fd) } else {
        retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
            "pipe {fd}: the byte count is unknown: a read returned more bytes than the model \
             counted, so a write reached the pipe by a path note_fd_effects does not see"))
    }
}

/// What a guest descriptor is to the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FdKind {
    /// A kqueue the guest's `kqueue()` returned.
    Kqueue,
    /// The read end of guest pipe `id`.
    PipeRead(u64),
    /// The write end of guest pipe `id`.
    PipeWrite(u64),
    /// End `id` of a guest Unix stream socket pair (M55). An end is an open file shared by its dups.
    Sock(u64),
    /// M65: a TCP listener (open file `id`).
    Listener(u64),
    /// M65: a TCP connection whose peer is a program outside this one (open file `id`).
    Outside(u64),
    /// Anything else: a file, a socket, a tty, or a descriptor the guest inherited (its 0, 1, 2).
    Other,
}

/// What happened to a pipe or socket end that wakes the `EV_CLEAR` knotes watching it (M55 §3d). A
/// level-triggered knote needs none: `refresh` re-evaluates it after every call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    /// The peer of the acting socket end wrote: its read knotes.
    PeerWrote,
    /// The peer of the acting socket end read, freeing space: its write knotes.
    PeerRead,
    /// The end of the named descriptor lost its peer's last descriptor: both its filters, `EV_EOF`.
    PeerClosed,
    /// A read or write of a pipe: every knote on either end.
    PipeIo,
}

/// What `apply` made of a call's changes (T0-receipt).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// The receipts and error events, in change order, at most the event list's room.
    pub events: Vec<Kevent>,
    /// `Some(errno)` when a failing change found no room left for its event: the call returns -1 with it.
    pub errno: Option<u64>,
    /// M66: the changes that succeeded and touched a mirrored knote (one on a connection to another program or on a listener), in
    /// change order and as the guest made them. Record repeats each on the host kqueue with the guest's own flags; replay ignores them.
    pub mirror: Vec<Kevent>,
}

/// One change's fate in `apply_one`. `Done` says whether the knote it touched is mirrored (M66).
enum Step { Done(bool), Errno(u64) }

/// One knote, keyed in its kqueue by `(ident, filter)`, the kernel's key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Knote {
    /// The creating `EV_ADD`'s flags, less `EV_SYSFLAGS`. A touch never changes them (K9).
    pub flags: u16,
    /// `kn_sfflags`: what an `EVFILT_USER` delivery returns as `fflags` (F8).
    pub sfflags: u32,
    /// `kn_sdata`: what an `EVFILT_USER` delivery returns as `data` (F8).
    pub sdata: i64,
    pub udata: u64,
    pub enabled: bool,
    /// `Some(n)` while active: `n` is its place in the activation order, which is delivery order. For an
    /// `EV_CLEAR` pipe or socket knote it is the queue slot (M55): set by `activate` when the filter holds,
    /// or at the add, and cleared by delivery, never by re-evaluation (`refresh` skips it).
    pub active: Option<u64>,
    /// For `EVFILT_READ`/`EVFILT_WRITE`: what the descriptor was at `EV_ADD`.
    pub watch: Option<FdKind>,
}

impl Knote {
    /// M66: is this knote on a connection to another program, or on a listener such a program connects to? Its readiness comes from the
    /// host, through a host kqueue that record keeps in step (`hostkq.rs`); the model adds only a listener's in-program connections.
    pub fn mirrored(&self) -> bool { matches!(self.watch, Some(FdKind::Outside(_) | FdKind::Listener(_))) }
}

/// The thread blocked in `kevent` on a kqueue, and where its events go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waiter {
    pub tid: usize,
    /// The descriptor it blocked through. A kqueue may have several (M53 t3), and its close is the
    /// one refused while the thread waits.
    pub fd: u64,
    /// The guest VA of its event list.
    pub events: u64,
    pub nevents: usize,
}

/// What a thread blocked in `poll` or `select` waits on, parsed at the call (M53 §3e). The reply
/// goes to the same addresses when the wait ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PollWait {
    /// `poll`: the `pollfd` array at `va`, as the guest passed it (8 bytes an entry).
    Poll { va: u64, raw: Vec<u8> },
    /// `select` and `pselect`: the guest VAs of the three sets (0 for a NULL set), `nfds`, and the
    /// read and write sets as passed (`ceil(nfds / 32) * 4` bytes each).
    Select { nfds: usize, vas: [u64; 3], rset: Vec<u8>, wset: Vec<u8>, pselect: bool },
}

impl PollWait {
    /// Does this wait watch descriptor `fd`?
    fn watches(&self, fd: u64) -> bool {
        match self {
            PollWait::Poll { raw, .. } => raw.chunks_exact(8)
                .any(|e| i32::from_le_bytes(e[..4].try_into().unwrap()) as i64 == fd as i64),
            PollWait::Select { nfds, rset, wset, .. } => (fd as usize) < *nfds
                && [rset, wset].iter().any(|s| s.get(fd as usize / 8).is_some_and(|b| b >> (fd % 8) & 1 != 0)),
        }
    }

    /// The descriptors this wait names that `keep` accepts, with the events it asks of each, each descriptor once and in the order the
    /// call names it. A poll array's entries for one descriptor add their events (a negative descriptor names none); a select asks
    /// `POLLIN` of a descriptor in its read set and `POLLOUT` of one in its write set.
    fn members(&self, keep: impl Fn(u64) -> bool) -> Vec<(u64, i16)> {
        let mut out: Vec<(u64, i16)> = Vec::new();
        let mut add = |fd: u64, events: i16| {
            if !keep(fd) { return; }
            match out.iter_mut().find(|m| m.0 == fd) { Some(m) => m.1 |= events, None => out.push((fd, events)) }
        };
        match self {
            PollWait::Poll { raw, .. } => for e in raw.chunks_exact(8) {
                let fd = i32::from_le_bytes(e[..4].try_into().unwrap());
                if fd >= 0 { add(fd as u64, i16::from_le_bytes(e[4..6].try_into().unwrap())); }
            },
            PollWait::Select { nfds, rset, wset, .. } => for fd in 0..*nfds {
                let bit = |s: &Vec<u8>| s.get(fd / 8).is_some_and(|b| b >> (fd % 8) & 1 != 0);
                let events = if bit(rset) { retrace_arch::POLLIN as i16 } else { 0 } | if bit(wset) { retrace_arch::POLLOUT as i16 } else { 0 };
                if events != 0 { add(fd as u64, events); }
            },
        }
        out
    }
}

/// What a pipe end is to a poller: whether it has anything to read, room to write, and whether the
/// other end is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PipeState {
    /// M55: a socket end, which is both readable and writable and answers `poll` and `select` by its own rules.
    pub socket: bool,
    pub write_end: bool,
    pub readable: bool,
    pub writable: bool,
    pub other_closed: bool,
}

/// One guest kqueue.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kqueue {
    knotes: BTreeMap<(u64, i16), Knote>,
    /// At most one (K2).
    waiter: Option<Waiter>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pipe {
    /// Unread bytes. `None` once a read returned more than the count, so the model lost it.
    count: Option<u64>,
    /// The buffer's size: `PIPE_SIZE`, then `PIPE_SIZE_GROWN` for good once a write passes the first.
    size: u64,
    /// Open guest descriptors on each end. A `dup` adds one, and the end closes at zero.
    readers: u32,
    writers: u32,
    /// M55 §3f, §3g: `O_NONBLOCK` and the no-SIGPIPE bit of each end's open file, `[read, write]`. A dup
    /// shares the open file, so they live here and not per descriptor.
    nonblock: [bool; 2],
    nosigpipe: [bool; 2],
    /// M63: a child holds an end (set by `mark_external`, both sides, from the spawn's plan). Never cleared: the
    /// child's copy is not counted in `readers` or `writers`, so nothing says when it has gone.
    external: bool,
    /// M65 D9: the cumulative bytes written to and read from this pipe, the stream offsets `StreamOp`s carry.
    written: u64,
    read: u64,
}

/// The guest's pipes, by descriptor (R4). The counts move only by the calls' own returns:
/// forwarded on record, recorded on replay (`Box_::note_fd_effects`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pipes {
    /// Guest fd -> (pipe id, is the write end).
    ends: BTreeMap<u64, (u64, bool)>,
    pipes: BTreeMap<u64, Pipe>,
    next: u64,
}

impl Pipes {
    fn kind_of(&self, fd: u64) -> Option<FdKind> {
        self.ends.get(&fd).map(|&(id, w)| if w { FdKind::PipeWrite(id) } else { FdKind::PipeRead(id) })
    }

    fn bind(&mut self, fd: u64, id: u64, write: bool) {
        self.ends.insert(fd, (id, write));
        let p = self.pipes.get_mut(&id).expect("a bound end's pipe exists");
        if write { p.writers += 1 } else { p.readers += 1 }
    }

    /// Forget `fd`. Returns whether it was a pipe end. A pipe with no descriptor left goes.
    fn unbind(&mut self, fd: u64) -> bool {
        let Some((id, write)) = self.ends.remove(&fd) else { return false };
        let p = self.pipes.get_mut(&id).expect("a bound end's pipe exists");
        if write { p.writers -= 1 } else { p.readers -= 1 }
        if p.readers == 0 && p.writers == 0 { self.pipes.remove(&id); }
        true
    }

    /// Is `filter` on descriptor `fd`, which `watch` describes, ready, and with what `EV_EOF` bit
    /// and `data`? `sys_pipe.c:filt_piperead_common` and `:filt_pipewrite_common` (F9).
    pub fn ready(&self, fd: u64, watch: FdKind, filter: i16) -> Result<Option<(u16, i64)>, String> {
        let lost = || retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
            "pipe {fd}: the byte count is unknown: a read returned more bytes than the model \
             counted, so a write reached the pipe by a path note_fd_effects does not see"));
        match (watch, filter) {
            (FdKind::PipeRead(id), EVFILT_READ) => {
                let p = self.pipes[&id];
                let eof = p.writers == 0;
                let count = p.count.ok_or_else(lost)?;
                Ok((count >= 1 || eof).then_some((if eof { EV_EOF } else { 0 }, count as i64)))
            }
            // Each end has its own buffer and nothing writes into the write end's, so its read
            // filter fires only at EOF (F9).
            (FdKind::PipeWrite(id), EVFILT_READ) => Ok((self.pipes[&id].readers == 0).then_some((EV_EOF, 0))),
            (FdKind::PipeWrite(id), EVFILT_WRITE) => {
                let p = self.pipes[&id];
                if p.readers == 0 { return Ok(Some((EV_EOF, 0))); }
                let count = p.count.ok_or_else(lost)?;
                let room = p.size.checked_sub(count).ok_or_else(lost)?;
                Ok((room >= PIPE_BUF).then_some((0, room as i64)))
            }
            // K3: libuv's uv__stream_try_select probe, never ready.
            (FdKind::Other, _) => Ok(None),
            (w, f) => unreachable!("apply admits no filter {f} on {w:?}"),
        }
    }
}

/// What a socket end is to the model (M55 3c).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SockState {
    /// Bytes the peer wrote that this end has not read. `None` once a read returned more than the count.
    pub unread: Option<u64>,
    /// The same for the peer's end: what this end's writes have left it to read.
    pub peer_unread: Option<u64>,
    pub peer_open: bool,
    pub nonblock: bool,
    pub nosigpipe: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SockEnd {
    peer: u64,
    unread: Option<u64>,
    /// Open guest descriptors on this end. A `dup` adds one, and the end is closed at zero.
    open: u32,
    nonblock: bool,
    nosigpipe: bool,
    // M65: TCP ends. A pair's end leaves these at their defaults.
    tcp: bool,
    /// A server end queued on a listener, not yet accepted: its peer still sees it open.
    pending: bool,
    shut_wr: bool,
    shut_rd: bool,
    /// The end received a reset (or was refused): reads end, writes fail, and WRITE reports `EV_EOF`.
    reset: bool,
    refused: bool,
    /// The errno `fflags` carries beside `EV_EOF` until a read, `recv` or `SO_ERROR` takes it.
    error: Option<u32>,
    rcvtimeo: Option<u64>,
    sndtimeo: Option<u64>,
    sent: u64,
    recvd: u64,
}

impl SockEnd {
    fn new(peer: u64, tcp: bool) -> Self {
        SockEnd { peer, unread: Some(0), open: 0, nonblock: false, nosigpipe: false, tcp, pending: false,
                  shut_wr: false, shut_rd: false, reset: false, refused: false, error: None,
                  rcvtimeo: None, sndtimeo: None, sent: 0, recvd: 0 }
    }
}

/// The guest's socket pairs (M55 3c). Like `Pipes`, the counts move only by the calls' own returns:
/// forwarded on record, recorded on replay (`Box_::note_fd_effects`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Socks {
    /// Guest fd -> end id.
    fds: BTreeMap<u64, u64>,
    ends: BTreeMap<u64, SockEnd>,
    next: u64,
}

impl Socks {
    fn kind_of(&self, fd: u64) -> Option<FdKind> { self.fds.get(&fd).map(|&e| FdKind::Sock(e)) }

    fn bind(&mut self, fd: u64, end: u64) {
        self.fds.insert(fd, end);
        self.ends.get_mut(&end).expect("a bound descriptor's end exists").open += 1;
    }

    /// Forget `fd`. Returns whether it was a socket end. A pair with no descriptor left on either end goes.
    fn unbind(&mut self, fd: u64) -> bool {
        let Some(end) = self.fds.remove(&fd) else { return false };
        let e = self.ends.get_mut(&end).expect("a bound descriptor's end exists");
        e.open -= 1;
        if e.open == 0 && e.tcp { self.close_tcp(end); }
        self.gc(end);
        true
    }

    /// An end with no descriptor and not queued on a listener, whose peer is the same, goes with it.
    fn gc(&mut self, end: u64) {
        let Some(e) = self.ends.get(&end) else { return };
        let peer = e.peer;
        let gone = |x: &SockEnd| x.open == 0 && !x.pending;
        if gone(e) && gone(&self.ends[&peer]) { self.ends.remove(&end); self.ends.remove(&peer); }
    }

    /// TCP end `end` lost its last descriptor (T0-reads): with bytes it never read the kernel answers its peer's
    /// next call with a reset, and with none it is a FIN. Either way the bytes it held are gone.
    fn close_tcp(&mut self, end: u64) {
        let e = self.ends.get_mut(&end).expect("a closing end exists");
        let (peer, unread) = (e.peer, e.unread.unwrap_or(0));
        e.unread = Some(0);
        if unread > 0 {
            let p = self.ends.get_mut(&peer).expect("a connected end's peer exists");
            p.reset = true;
            p.error = Some(54);
        }
    }

    /// A server end its listener dropped unaccepted: closed like any end, except that the kernel resets the
    /// connection whether or not the end held bytes (measured, `dropped` in tcp_e2e: the client's read is
    /// `ECONNRESET`, then 0). Returns its peer, if that survives.
    fn drop_pending(&mut self, end: u64) -> Option<u64> {
        let peer = self.ends[&end].peer;
        self.ends.get_mut(&end).expect("a pending end exists").pending = false;
        self.close_tcp(end);
        if let Some(p) = self.ends.get_mut(&peer) {
            p.reset = true;
            p.error = Some(54);
        }
        self.gc(end);
        self.ends.contains_key(&peer).then_some(peer)
    }

    fn state(&self, end: u64) -> SockState {
        let e = self.ends[&end];
        let p = self.ends[&e.peer];
        SockState { unread: e.unread, peer_unread: p.unread, peer_open: p.open > 0 || p.pending, nonblock: e.nonblock, nosigpipe: e.nosigpipe }
    }

    /// Is `filter` on descriptor `fd`, an end of the pair, ready, and with what `EV_EOF` bit and `data`
    /// (spec 2b, measured): read from one unread byte or a closed peer, `data` the unread count; write
    /// while `SOCK_CAPACITY - peer_unread >= SOCK_LOWAT` with `data` that free space, or a closed peer
    /// (`EV_EOF`, `data` 8192).
    pub fn ready(&self, fd: u64, end: u64, filter: i16) -> Result<Option<(u16, i64)>, String> {
        if self.ends[&end].tcp { return self.tcp_ready(fd, end, filter); }
        let st = self.state(end);
        match filter {
            EVFILT_READ => {
                let unread = st.unread.ok_or_else(|| sock_lost(fd))?;
                Ok((unread >= 1 || !st.peer_open).then_some((if st.peer_open { 0 } else { EV_EOF }, unread as i64)))
            }
            EVFILT_WRITE => {
                if !st.peer_open { return Ok(Some((EV_EOF, SOCK_CAPACITY as i64))); }
                let free = SOCK_CAPACITY.checked_sub(st.peer_unread.ok_or_else(|| sock_lost(fd))?).ok_or_else(|| sock_lost(fd))?;
                Ok((free >= SOCK_LOWAT).then_some((0, free as i64)))
            }
            f => unreachable!("apply admits no filter {f} on a socket"),
        }
    }

    /// The errno a TCP end's `EV_EOF` events carry as `fflags`, 0 once taken (or for any other end).
    fn error_of(&self, kind: FdKind) -> u32 {
        match kind {
            FdKind::Sock(end) => self.ends[&end].error.unwrap_or(0),
            _ => 0,
        }
    }

    /// A TCP end's filters (T0-events and its Ruling). READ: from one unread byte, or at end of file (the peer
    /// closed or shut its write side, or this end shut its read side or was reset) with `data` the unread
    /// count. WRITE: while `TCP_CAPACITY - peer_unread >= TCP_LOWAT` with `data` that free space; `EV_EOF` once
    /// this end was reset or shut its write side (a peer that merely closed leaves it plain), and a refused end
    /// reports `TCP_LOWAT`.
    fn tcp_ready(&self, fd: u64, end: u64, filter: i16) -> Result<Option<(u16, i64)>, String> {
        let e = &self.ends[&end];
        let p = &self.ends[&e.peer];
        match filter {
            EVFILT_READ => {
                let unread = e.unread.ok_or_else(|| sock_lost(fd))?;
                let eof = (p.open == 0 && !p.pending) || p.shut_wr || e.shut_rd || e.reset;
                Ok((unread >= 1 || eof).then_some((if eof { EV_EOF } else { 0 }, unread as i64)))
            }
            EVFILT_WRITE => {
                if e.refused { return Ok(Some((EV_EOF, TCP_LOWAT as i64))); }
                let free = TCP_CAPACITY.checked_sub(p.unread.ok_or_else(|| sock_lost(fd))?).ok_or_else(|| sock_lost(fd))?;
                if e.reset || e.shut_wr { return Ok(Some((EV_EOF, free as i64))); }
                Ok((free >= TCP_LOWAT).then_some((0, free as i64)))
            }
            f => unreachable!("apply admits no filter {f} on a socket"),
        }
    }
}

/// M65: a TCP listener (an open file shared by its dups).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Listener {
    addr: Vec<u8>,
    backlog: u64,
    open: u32,
    /// Server ends (ids in `Socks::ends`) connected and not yet accepted, oldest first.
    pending: VecDeque<u64>,
    nonblock: bool,
    nosigpipe: bool,
    /// M66 (R-a3-sleep): a connection from inside the program was made to this listener, so it serves the program's own clients (a server
    /// and a client of one program, whose waits are the program's alone) and not another program.
    own_clients: bool,
}

/// M65: a connection to a program outside this one (an open file shared by its dups).
#[derive(Clone, Debug, PartialEq, Eq)]
struct OutFile {
    open: u32,
    nonblock: bool,
    nosigpipe: bool,
    /// M66: the connection's two addresses as record learned them from the host, bound from the landmark's note on both sides.
    conn: ConnAddrs,
    /// M66: the bytes this program sent and received on it, each counted from its call's own recorded return (a piece of a write that
    /// parked is counted when it was written). They are the offsets of the next call in each direction.
    sent: u64,
    recvd: u64,
    /// M66: `SO_RCVTIMEO` and `SO_SNDTIMEO` in guest-clock ticks, as an in-program end keeps them. A connection made after the
    /// program set them on its socket carries them (`tcp_outside`); an accepted one starts with none (T0-accept, measured).
    rcvtimeo: Option<u64>,
    sndtimeo: Option<u64>,
}

/// M65: the guest's TCP listeners and outside connections. In-program connection ends are `Socks` ends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tcp {
    /// Guest fd -> `Listener(id)` or `Outside(id)`.
    fds: BTreeMap<u64, FdKind>,
    listeners: BTreeMap<u64, Listener>,
    outside: BTreeMap<u64, OutFile>,
    next: u64,
}

impl Tcp {
    fn kind_of(&self, fd: u64) -> Option<FdKind> { self.fds.get(&fd).copied() }

    fn bind(&mut self, fd: u64, k: FdKind) {
        self.fds.insert(fd, k);
        match k {
            FdKind::Listener(id) => self.listeners.get_mut(&id).expect("a bound listener exists").open += 1,
            FdKind::Outside(id) => self.outside.get_mut(&id).expect("a bound outside file exists").open += 1,
            k => unreachable!("Tcp binds no {k:?}"),
        }
    }

    /// Forget `fd`. `None` if it was neither; else the pending server ends a closed listener drops.
    fn unbind(&mut self, fd: u64) -> Option<Vec<u64>> {
        let k = self.fds.remove(&fd)?;
        match k {
            FdKind::Listener(id) => {
                let l = self.listeners.get_mut(&id).expect("a bound listener exists");
                l.open -= 1;
                if l.open > 0 { return Some(vec![]); }
                Some(self.listeners.remove(&id).expect("just seen").pending.into())
            }
            FdKind::Outside(id) => {
                let o = self.outside.get_mut(&id).expect("a bound outside file exists");
                o.open -= 1;
                if o.open == 0 { self.outside.remove(&id); }
                Some(vec![])
            }
            k => unreachable!("Tcp binds no {k:?}"),
        }
    }
}

/// The refusal for a socket whose byte count the model lost.
fn sock_lost(fd: u64) -> String {
    retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
        "socket {fd}: the byte count is unknown: a read returned more bytes than the model \
         counted, so a write reached the socket by a path note_fd_effects does not see"))
}

/// Is `filter` on descriptor `fd`, which `watch` describes, ready? One answer over the pipe and socket
/// models; a descriptor that is neither is never ready (K3, libuv's probe).
fn ready_of(pipes: &Pipes, socks: &Socks, tcp: &Tcp, fd: u64, watch: FdKind, filter: i16) -> Result<Option<(u16, i64)>, String> {
    match watch {
        FdKind::Sock(end) => socks.ready(fd, end, filter),
        // M65: a listener's read fires with its pending count (not clamped to the backlog); its write never.
        FdKind::Listener(id) => Ok(match filter {
            EVFILT_READ => Some(tcp.listeners[&id].pending.len()).filter(|&n| n > 0).map(|n| (0, n as i64)),
            _ => None,
        }),
        // M66: the readiness of a connection to another program is the host's, which record reads through a host kqueue and the
        // trace carries (`Box_::guest_kevent`); the model never holds one ready.
        FdKind::Outside(_) => Ok(None),
        w => pipes.ready(fd, w, filter),
    }
}

/// Every guest kqueue, by id, the descriptors on each, and the guest's pipes. The kernel's kqueue is
/// per open file, so a `dup` of its descriptor shares the one table (M53 t3, t0 §M4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuestKqueues {
    kqs: BTreeMap<u64, Kqueue>,
    /// Guest fd -> the id of the kqueue it names.
    fd_kq: BTreeMap<u64, u64>,
    next_id: u64,
    pipes: Pipes,
    /// The guest's socket pairs (M55).
    socks: Socks,
    /// M65: TCP listeners and outside connections.
    tcp: Tcp,
    /// M65: `O_NONBLOCK` and `SO_NOSIGPIPE` set on a socket the program made but not yet bound to a model
    /// object (before `listen` or `connect`), by guest fd, `(nonblock, nosigpipe, rcvtimeo, sndtimeo)`. A later bind
    /// takes them; a listener drops the timeouts (an accepted end does not inherit them, measured).
    sock_flags: BTreeMap<u64, PlainFlags>,
    /// M65: the `(family, type)` each socket descriptor was created with, by guest fd. Kept through `dup`,
    /// dropped by `close` (which exec's close-on-exec closes reach too).
    sock_types: BTreeMap<u64, (u32, u32)>,
    /// Threads blocked in `poll` or `select`, by thread (M53 §3e).
    poll_waiters: BTreeMap<usize, PollWait>,
    /// The activation counter, one for every kqueue, so the order is total.
    seq: u64,
}

impl GuestKqueues {
    pub fn is_kqueue(&self, fd: u64) -> bool { self.fd_kq.contains_key(&fd) }

    fn kq_of(&self, fd: u64) -> Option<&Kqueue> { self.fd_kq.get(&fd).and_then(|id| self.kqs.get(id)) }

    fn kq_of_mut(&mut self, fd: u64) -> Option<&mut Kqueue> {
        let id = *self.fd_kq.get(&fd)?;
        self.kqs.get_mut(&id)
    }

    pub fn kind_of(&self, fd: u64) -> FdKind {
        if self.is_kqueue(fd) { FdKind::Kqueue } else {
            self.pipes.kind_of(fd).or_else(|| self.socks.kind_of(fd)).or_else(|| self.tcp.kind_of(fd)).unwrap_or(FdKind::Other)
        }
    }

    /// M65: a successful `socket(family, type, _)` returned guest fd `fd`. A stale entry for a reused number
    /// is replaced.
    pub fn note_socket(&mut self, fd: u64, family: u32, stype: u32) {
        self.sock_types.insert(fd, (family, stype));
    }

    /// M65: the `(family, type)` `fd` was made with, if it is a socket the program created.
    pub fn socket_type(&self, fd: u64) -> Option<(u32, u32)> { self.sock_types.get(&fd).copied() }

    /// A forwarded `kqueue()` returned guest fd `fd`: an empty table for it (M48 §3c).
    pub fn create(&mut self, fd: u64) -> Result<(), String> {
        let k = self.kind_of(fd);
        if k != FdKind::Other {
            return Err(format!("kevent on fd {fd}: kqueue() returned fd {fd}, which the model \
                                still holds as {k:?}: a close it never saw"));
        }
        let id = self.next_id;
        self.next_id += 1;
        self.kqs.insert(id, Kqueue::default());
        self.fd_kq.insert(fd, id);
        Ok(())
    }

    /// A forwarded `pipe()` returned the guest pair `(r, w)` (M38's `Ret::FdPair`), empty.
    pub fn pipe(&mut self, r: u64, w: u64) -> Result<(), String> {
        for fd in [r, w] {
            let k = self.kind_of(fd);
            if k != FdKind::Other {
                return Err(format!("pipe {fd}: pipe() returned fd {fd}, which the model still \
                                    holds as {k:?}: a close it never saw"));
            }
        }
        let id = self.pipes.next;
        self.pipes.next += 1;
        self.pipes.pipes.insert(id, Pipe { count: Some(0), size: PIPE_SIZE, readers: 0, writers: 0, nonblock: [false; 2], nosigpipe: [false; 2], external: false, written: 0, read: 0 });
        self.pipes.bind(r, id, false);
        self.pipes.bind(w, id, true);
        Ok(())
    }

    /// A forwarded `socketpair(AF_UNIX, SOCK_STREAM, 0)` wrote the guest pair `(g0, g1)` (M55 `Ret::FdPairOut`):
    /// two connected ends, nothing unread, blocking, and `SO_NOSIGPIPE` off.
    pub fn socket_pair(&mut self, g0: u64, g1: u64) -> Result<(), String> {
        for fd in [g0, g1] {
            let k = self.kind_of(fd);
            if k != FdKind::Other {
                return Err(format!("socketpair: socketpair() returned fd {fd}, which the model still \
                                    holds as {k:?}: a close it never saw"));
            }
        }
        let (a, b) = (self.socks.next, self.socks.next + 1);
        self.socks.next += 2;
        for (id, peer) in [(a, b), (b, a)] {
            self.socks.ends.insert(id, SockEnd::new(peer, false));
        }
        self.socks.bind(g0, a);
        self.socks.bind(g1, b);
        Ok(())
    }

    /// What socket end `fd` is, or `None` for any other descriptor (M55).
    pub fn sock_state(&self, fd: u64) -> Option<SockState> {
        self.socks.fds.get(&fd).map(|&e| self.socks.state(e))
    }

    /// `O_NONBLOCK` is a bit of the open file, shared by every dup of the end (M55 3g).
    pub fn set_nonblock(&mut self, fd: u64, on: bool) {
        match self.tcp.kind_of(fd) {
            Some(FdKind::Listener(id)) => self.tcp.listeners.get_mut(&id).expect("a bound listener exists").nonblock = on,
            Some(FdKind::Outside(id)) => self.tcp.outside.get_mut(&id).expect("a bound outside file exists").nonblock = on,
            _ => {}
        }
        if self.sock_types.contains_key(&fd) && self.kind_of(fd) == FdKind::Other { self.sock_flags.entry(fd).or_default().0 = on; }
        if let Some(&e) = self.socks.fds.get(&fd) { self.socks.ends.get_mut(&e).expect("a bound end exists").nonblock = on; }
        if let Some(&(id, w)) = self.pipes.ends.get(&fd) {
            self.pipes.pipes.get_mut(&id).expect("a bound end's pipe exists").nonblock[w as usize] = on;
        }
    }

    /// The no-SIGPIPE bit of the end's open file: `SO_NOSIGPIPE` on a socket end, `F_SETNOSIGPIPE` on a pipe
    /// end (M55 3f, T0-nosigpipe).
    pub fn set_nosigpipe(&mut self, fd: u64, on: bool) {
        match self.tcp.kind_of(fd) {
            Some(FdKind::Listener(id)) => self.tcp.listeners.get_mut(&id).expect("a bound listener exists").nosigpipe = on,
            Some(FdKind::Outside(id)) => self.tcp.outside.get_mut(&id).expect("a bound outside file exists").nosigpipe = on,
            _ => {}
        }
        if self.sock_types.contains_key(&fd) && self.kind_of(fd) == FdKind::Other { self.sock_flags.entry(fd).or_default().1 = on; }
        if let Some(&e) = self.socks.fds.get(&fd) { self.socks.ends.get_mut(&e).expect("a bound end exists").nosigpipe = on; }
        if let Some(&(id, w)) = self.pipes.ends.get(&fd) {
            self.pipes.pipes.get_mut(&id).expect("a bound end's pipe exists").nosigpipe[w as usize] = on;
        }
    }

    /// What guest pipe or socket end `fd` is to a blocking call (M55 3g), or `None` for any other descriptor.
    pub fn io_end(&self, fd: u64) -> Option<IoEnd> {
        if let Some(&e) = self.socks.fds.get(&fd) {
            let st = self.socks.state(e);
            let tcp = self.socks.ends[&e].tcp;
            return Some(IoEnd { socket: true, writable: true, readable: true, unread: st.unread, held: st.peer_unread,
                                capacity: if tcp { TCP_CAPACITY } else { SOCK_CAPACITY }, other_open: st.peer_open,
                                nonblock: st.nonblock, nosigpipe: st.nosigpipe, external: false, tcp,
                                peer_shut_wr: tcp && self.socks.ends[&self.socks.ends[&e].peer].shut_wr,
                                shut_rd: tcp && self.socks.ends[&e].shut_rd,
                                rcvtimeo: self.socks.ends[&e].rcvtimeo, sndtimeo: self.socks.ends[&e].sndtimeo });
        }
        let &(id, w) = self.pipes.ends.get(&fd)?;
        let p = self.pipes.pipes[&id];
        Some(IoEnd { socket: false, writable: w, readable: !w, unread: p.count, held: p.count, capacity: PIPE_WRITE_CAPACITY,
                     other_open: if w { p.readers > 0 } else { p.writers > 0 },
                     nonblock: p.nonblock[w as usize], nosigpipe: p.nosigpipe[w as usize], external: p.external,
                     tcp: false, peer_shut_wr: false, shut_rd: false, rcvtimeo: None, sndtimeo: None })
    }

    /// M63: a child process now holds guest descriptor `fd` (a spawn's file actions or an inherited standard
    /// descriptor). If `fd` is a pipe end, the whole pipe becomes external, both ends. Any other descriptor is
    /// ignored. A knote already watching the pipe is a wall by value: its readiness would be the model's count,
    /// which a child's writes never move. Called by `Box_::note_spawn` on both sides, so replay's model matches
    /// record's with nothing recorded.
    pub fn mark_external(&mut self, fd: u64) -> Result<(), String> {
        let Some(&(id, _)) = self.pipes.ends.get(&fd) else { return Ok(()) };
        let watched = self.pipe_watched(fd);
        if watched {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::ProcessCreation, format!(
                "spawn gave a child pipe descriptor {fd}, which a kqueue already watches: kevent on a child's pipe \
                 is not modelled")));
        }
        self.pipes.pipes.get_mut(&id).expect("a bound end's pipe exists").external = true;
        Ok(())
    }

    /// M63: does a kqueue watch (any end of) the pipe `fd` is an end of?
    pub fn pipe_watched(&self, fd: u64) -> bool {
        let Some(&(id, _)) = self.pipes.ends.get(&fd) else { return false };
        self.kqs.values().any(|k| k.knotes.values().any(|n| matches!(n.watch,
            Some(FdKind::PipeRead(i) | FdKind::PipeWrite(i)) if i == id)))
    }

    /// M63: is `fd` an end of a pipe a child holds?
    pub fn is_external(&self, fd: u64) -> bool {
        self.pipes.ends.get(&fd).is_some_and(|&(id, _)| self.pipes.pipes[&id].external)
    }

    /// M66 (D5): is `fd` a socket of the model's: an end of a socket pair or a TCP connection inside the program, a listener, or a
    /// connection to another program? A `poll` or `select` set that holds one is answered by `Box_::guest_poll`, whatever else is in it.
    pub fn is_socket(&self, fd: u64) -> bool {
        matches!(self.kind_of(fd), FdKind::Sock(_) | FdKind::Listener(_) | FdKind::Outside(_))
    }

    /// M66 (D5): is `fd` a descriptor of a `poll` or `select` set that only the host can answer: a connection to another program, or
    /// an end of a pipe a child holds? The model holds nothing for it. (A listener is the host's too, beside the model's pending count.)
    pub fn is_host_only(&self, fd: u64) -> bool { self.is_outside(fd) || self.is_external(fd) }

    /// M66 (D5, R-FR-I1): is `fd` a descriptor the model holds nothing for (a console, a file, an inherited pipe, `/dev/null`, a socket the
    /// program has not connected or bound) that the program has open (`is_open`, the descriptor table's answer)? Open ones have a host
    /// descriptor on record; a closed one has none and answers `POLLNVAL`, and a guest kqueue is not one.
    fn is_unmodelled_open(&self, fd: u64, is_open: &impl Fn(u64) -> bool) -> bool {
        is_open(fd) && matches!(self.kind_of(fd), FdKind::Other)
    }

    /// M66 (D5): the descriptors of `w` the host answers, `(guest descriptor, events asked)`, each once in the order the call names it:
    /// the host-only ones (`is_host_only`) and the listeners. A call with none has no host answer and carries no note.
    ///
    /// **R-FR-I1:** in a call that has one of those, an open descriptor the model holds nothing for (`is_unmodelled_open`: a console, a
    /// regular file, an inherited pipe, `/dev/null`) is a host member too, so that a program that watches its standard input and a
    /// connection in one set (every interactive client) is answered by the host for both. A call with none of the first kind keeps the
    /// model's answer, and its other descriptors stay refused as before. `is_open` is the descriptor table's (the model holds no table).
    pub fn poll_host_members(&self, w: &PollWait, is_open: impl Fn(u64) -> bool) -> Vec<(u64, i16)> {
        let base = |fd: u64| self.is_host_only(fd) || self.listener_of(fd).is_some();
        if w.members(base).is_empty() { return Vec::new(); }
        w.members(|fd| base(fd) || self.is_unmodelled_open(fd, &is_open))
    }

    /// M66 (R-FR-I1): is `fd` one of the descriptors of `members` (`poll_host_members`) that the host answers alone, the model having
    /// nothing for it: a connection to another program, a pipe a child holds, or an unmodelled open descriptor in a call that has a host
    /// member? (A listener is the host's beside the model's pending count, so it is not.)
    pub fn answered_by_host_alone(&self, fd: u64, members: &[(u64, i16)]) -> bool {
        self.is_host_only(fd) || (matches!(self.kind_of(fd), FdKind::Other) && members.iter().any(|m| m.0 == fd))
    }

    /// M54 t3 (spec 2b, measured): exec closes every kqueue descriptor, and the threads that waited on
    /// anything are gone with their image. Every kqueue (its knotes and its waiter) and every poll waiter is
    /// dropped, and the descriptors that named a kqueue come back so the caller closes their slots. The
    /// pipes and their counts stay: both ends survive exec (measured), less the descriptors the caller then
    /// closes. Ids and the activation counter only ever grow, so they stay too.
    pub fn reset_for_exec(&mut self) -> Vec<u64> {
        let fds: Vec<u64> = self.fd_kq.keys().copied().collect();
        self.kqs.clear();
        self.fd_kq.clear();
        self.poll_waiters.clear();
        fds
    }

    /// `fd` closed. A kqueue's table goes with its last descriptor; every knote on `fd` leaves every
    /// kqueue (`kern_event.c:knote_fdclose`); and a pipe end loses a descriptor. The close of the
    /// very descriptor a thread blocked in `kevent` through is refused: natively that thread wakes at
    /// once with EBADF, which is unmodelled (Ruling T0-M4). The close of another descriptor of the
    /// same kqueue is a plain close, and the waiter is not woken (t0 §M4).
    pub fn close(&mut self, fd: u64) -> Result<(), String> {
        // Ruling T4-closepolled (a): what natively happens to a poller whose descriptor is closed under
        // it is unmeasured.
        if let Some((&tid, _)) = self.poll_waiters.iter().find(|(_, w)| w.watches(fd)) {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "close of descriptor {fd} while thread {tid} waits in poll or select on it: what the \
                 waiter then sees is not modelled")));
        }
        if let Some(w) = self.kq_of(fd).and_then(|k| k.waiter).filter(|w| w.fd == fd) {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "close of kqueue descriptor {fd} while thread {} waits in kevent on it: natively the \
                 waiter wakes at once with EBADF, which is not modelled", w.tid)));
        }
        if let Some(id) = self.fd_kq.remove(&fd) {
            if !self.fd_kq.values().any(|&v| v == id) { self.kqs.remove(&id); }
        }
        for k in self.kqs.values_mut() {
            k.knotes.retain(|&(ident, filter), _| !(ident == fd && matches!(filter, EVFILT_READ | EVFILT_WRITE)));
        }
        self.sock_types.remove(&fd);
        self.sock_flags.remove(&fd);
        let sock = self.socks.fds.get(&fd).map(|&e| (e, self.socks.ends[&e].peer));
        let closer = sock.map(|(e, _)| { let x = &self.socks.ends[&e]; (x.tcp, x.shut_wr) });
        let pipe = self.pipes.ends.get(&fd).copied();
        // M65: the last descriptor of a listener drops its pending ends; each one's client sees a closed peer.
        let dropped = self.tcp.unbind(fd);
        let mut told = vec![];
        for &end in dropped.iter().flatten() {
            if let Some(peer) = self.socks.drop_pending(end) { told.push(peer); }
        }
        if !told.is_empty() { self.activate_where(|w, _| matches!(w, FdKind::Sock(e) if told.contains(&e)))?; }
        if dropped.is_some() | self.pipes.unbind(fd) | self.socks.unbind(fd) {
            // M55: the last descriptor of an end gone, its peer's `EV_CLEAR` knotes are told (§3d).
            if let Some((_, peer)) = sock.filter(|(e, _)| self.socks.ends.get(e).is_none_or(|x| x.open == 0)) {
                match closer {
                    // Measured (tcp_e2e kq1): a TCP close queues the peer's READ edge (the FIN), and its WRITE edge too
                    // when the close reset it; after a `shutdown(SHUT_WR)` the FIN was already sent and nothing is new.
                    Some((true, shut_wr)) => {
                        let reset = self.socks.ends.get(&peer).is_some_and(|p| p.reset);
                        if !shut_wr || reset {
                            self.activate_where(|w, f| w == FdKind::Sock(peer) && (f == EVFILT_READ || reset))?;
                        }
                    }
                    _ => self.activate_where(|w, _| w == FdKind::Sock(peer))?,
                }
            }
            if let Some((id, write)) = pipe {
                if self.pipes.pipes.get(&id).is_some_and(|p| if write { p.writers == 0 } else { p.readers == 0 }) {
                    let other = if write { FdKind::PipeRead(id) } else { FdKind::PipeWrite(id) };
                    self.activate_where(|w, _| w == other)?;
                }
            }
            self.refresh()?;
        }
        Ok(())
    }

    /// `dup`, `dup2` or `F_DUPFD` made `new` a copy of `old`. Closing `new` first is `dup2`'s
    /// implicit close. A kqueue's new descriptor names the same kqueue (M53 t3). A pipe end gains a
    /// descriptor.
    pub fn dup(&mut self, old: u64, new: u64) -> Result<(), String> {
        if old == new { return Ok(()); }
        let id = self.fd_kq.get(&old).copied();
        let ty = self.sock_types.get(&old).copied();
        self.close(new)?;
        if let Some(t) = ty { self.sock_types.insert(new, t); }
        if let Some(id) = id { self.fd_kq.insert(new, id); }
        if let Some(&(id, write)) = self.pipes.ends.get(&old) { self.pipes.bind(new, id, write); }
        if let Some(&end) = self.socks.fds.get(&old) { self.socks.bind(new, end); }
        if let Some(k) = self.tcp.kind_of(old) { self.tcp.bind(new, k); }
        if let Some(&f) = self.sock_flags.get(&old) { self.sock_flags.insert(new, f); }
        Ok(())
    }

    /// A read from `fd` returned `n` bytes. A pipe's read end counts, and a socket end's own unread bytes. A connection to another
    /// program counts what it received (M66: its offsets, not a state: the other program's bytes are not in the model).
    pub fn note_read(&mut self, fd: u64, n: u64) -> Result<(), String> {
        if let Some(FdKind::Outside(id)) = self.tcp.kind_of(fd) {
            self.tcp.outside.get_mut(&id).expect("a bound outside file exists").recvd += n;
            return Ok(());
        }
        if let Some(&end) = self.socks.fds.get(&fd) {
            let e = self.socks.ends.get_mut(&end).expect("a bound descriptor's end exists");
            e.unread = e.unread.and_then(|c| c.checked_sub(n));
            e.recvd += n;
            // M65 (kq1, measured): a TCP read frees no edge for the peer; only a pair's read does (M55).
            if n > 0 && !e.tcp { self.activate(fd, Activation::PeerRead)?; }
            return self.refresh();
        }
        let Some(&(id, false)) = self.pipes.ends.get(&fd) else { return Ok(()) };
        let p = self.pipes.pipes.get_mut(&id).expect("a bound end's pipe exists");
        // M66: what a read took from a pipe a child holds is counted, though what the pipe holds is not (a child writes it): the byte offset of
        // what the program has received from its child.
        if p.external { p.read += n; return Ok(()); }
        p.count = p.count.and_then(|c| c.checked_sub(n));
        p.read += n;
        if n > 0 { self.activate(fd, Activation::PipeIo)?; }
        self.refresh()
    }

    /// A write to `fd` returned `n` bytes. A pipe's write end counts, and a socket end's write adds to its
    /// peer's unread bytes. A connection to another program counts what it sent (M66).
    pub fn note_write(&mut self, fd: u64, n: u64) -> Result<(), String> {
        if let Some(FdKind::Outside(id)) = self.tcp.kind_of(fd) {
            self.tcp.outside.get_mut(&id).expect("a bound outside file exists").sent += n;
            return Ok(());
        }
        if let Some(&end) = self.socks.fds.get(&fd) {
            let peer = self.socks.ends[&end].peer;
            let tcp_to_shut_rd = self.socks.ends[&end].tcp && self.socks.ends[&peer].shut_rd;
            // The reset this write brings is `end_write_resets`'s rule, asked before anything changes, as `tcp_write_resets` asks it.
            let resets = n > 0 && self.end_write_resets(end);
            let p = self.socks.ends.get_mut(&peer).expect("a connected end's peer exists");
            // Final review (measured): bytes sent to a TCP end that shut its read side are discarded; its reads stay 0.
            // Task 10c (measured, shutrd3): the kernel answers them with a reset, open end or not (below).
            if !tcp_to_shut_rd { p.unread = p.unread.map(|c| c + n); }
            let e = self.socks.ends.get_mut(&end).expect("a bound descriptor's end exists");
            let mut reset_now = false;
            e.sent += n;
            // T0-reads: a write the kernel accepted for a peer that closed is answered with a reset. So is one for a
            // peer that shut its read side (Task 10c), whether or not it is still open; the write itself returns its count.
            if resets { e.reset = true; e.error = Some(54); reset_now = true; }
            if n > 0 { self.activate(fd, Activation::PeerWrote)?; }
            // M65 (kq1, measured): the peer's ACK frees the writer's own send buffer, so a TCP write also queues the
            // writer's WRITE edge.
            if n > 0 && self.is_tcp_end(fd) {
                self.activate_where(|w, f| w == FdKind::Sock(end) && f == EVFILT_WRITE)?;
            }
            // M65 5b (kqreset, measured): the reset the write brings back wakes the writer's own READ knote too.
            if reset_now {
                self.activate_where(|w, f| w == FdKind::Sock(end) && f == EVFILT_READ)?;
            }
            return self.refresh();
        }
        let Some(&(id, true)) = self.pipes.ends.get(&fd) else { return Ok(()) };
        let p = self.pipes.pipes.get_mut(&id).expect("a bound end's pipe exists");
        if p.external { return Ok(()); }
        p.count = p.count.map(|c| c + n);
        p.written += n;
        if p.count.is_some_and(|c| c > PIPE_SIZE) { p.size = PIPE_SIZE_GROWN; }
        if n > 0 { self.activate(fd, Activation::PipeIo)?; }
        self.refresh()
    }

    /// Queue the `EV_CLEAR` knotes `which` names whose filter holds now (M55 §3d, measured in
    /// `p0/sockprobe.txt`, `sockprobe2.txt`). `fd` is the descriptor the call acted on for `PeerWrote`,
    /// `PeerRead` and `PipeIo`, and for `PeerClosed` a descriptor of the end being told (its peer's last
    /// descriptor just went; `close` makes that activation itself). A knote already queued keeps its
    /// place, so an activation is one queue entry. Called by `note_read` and `note_write` after the
    /// counts move, and by `close`, which `Box_::note_fd_effects` reaches on record and replay alike.
    pub fn activate(&mut self, fd: u64, which: Activation) -> Result<(), String> {
        let want = match (self.kind_of(fd), which) {
            (FdKind::Sock(e), Activation::PeerWrote) => (FdKind::Sock(self.socks.ends[&e].peer), Some(EVFILT_READ)),
            (FdKind::Sock(e), Activation::PeerRead) => (FdKind::Sock(self.socks.ends[&e].peer), Some(EVFILT_WRITE)),
            (k @ FdKind::Sock(_), Activation::PeerClosed) => (k, None),
            (FdKind::PipeRead(id) | FdKind::PipeWrite(id), Activation::PipeIo) => return self
                .activate_where(|w, _| matches!(w, FdKind::PipeRead(i) | FdKind::PipeWrite(i) if i == id)),
            (k @ (FdKind::PipeRead(_) | FdKind::PipeWrite(_)), Activation::PeerClosed) => (k, None),
            _ => return Ok(()),
        };
        self.activate_where(|w, f| w == want.0 && want.1.is_none_or(|x| x == f))
    }

    /// Queue every `EV_CLEAR` fd knote `hit` selects, in each kqueue's order: write filters before read
    /// filters, then by ident (the measured order: a socket's close and a pipe's I/O both delivered write
    /// first, `sockprobe.txt`). One whose filter does not hold is left alone.
    fn activate_where(&mut self, hit: impl Fn(FdKind, i16) -> bool) -> Result<(), String> {
        let Self { kqs, pipes, socks, tcp, seq, .. } = self;
        for k in kqs.values_mut() {
            let mut keys: Vec<(i16, u64)> = k.knotes.iter()
                .filter(|(&(_, f), n)| n.flags & EV_CLEAR != 0 && n.watch.is_some_and(|w| hit(w, f)))
                .map(|(&(i, f), _)| (f, i)).collect();
            keys.sort_unstable();
            for (f, i) in keys {
                let n = k.knotes.get_mut(&(i, f)).expect("collected from this table just above");
                if n.active.is_none() && ready_of(pipes, socks, tcp, i, n.watch.expect("selected for its watch"), f)?.is_some() {
                    *seq += 1;
                    n.active = Some(*seq);
                }
            }
        }
        Ok(())
    }

    // ---- M65: TCP ----

    fn is_tcp_end(&self, fd: u64) -> bool {
        self.socks.fds.get(&fd).is_some_and(|e| self.socks.ends[e].tcp)
    }

    /// `fd` must be a socket the model holds no object for yet; its pre-bind flags come back and are consumed.
    fn take_plain(&mut self, fd: u64, what: &str) -> Result<PlainFlags, String> {
        let k = self.kind_of(fd);
        if k != FdKind::Other {
            return Err(format!("{what}: fd {fd} is held as {k:?} by the model"));
        }
        Ok(self.sock_flags.remove(&fd).unwrap_or_default())
    }

    fn tcp_end_mut(&mut self, fd: u64, what: &str) -> Result<&mut SockEnd, String> {
        let end = *self.socks.fds.get(&fd).ok_or_else(|| format!("{what}: fd {fd} is not a socket end"))?;
        let e = self.socks.ends.get_mut(&end).expect("a bound descriptor's end exists");
        if !e.tcp { return Err(format!("{what}: fd {fd} is not a TCP end")); }
        Ok(e)
    }

    /// `listen` on `fd` (called at `listen` only; `bind` makes no listener). `addr` is `listen`'s recorded
    /// address and `backlog` the effective backlog. Returns the listener's id; a second call on the same
    /// listener keeps the id and updates both.
    pub fn tcp_listen(&mut self, fd: u64, addr: Vec<u8>, backlog: u64) -> Result<u64, String> {
        if let Some(FdKind::Listener(id)) = self.tcp.kind_of(fd) {
            let l = self.tcp.listeners.get_mut(&id).expect("a bound listener exists");
            l.addr = addr;
            l.backlog = backlog;
            return Ok(id);
        }
        let (nonblock, nosigpipe, ..) = self.take_plain(fd, "listen")?;
        let id = self.tcp.next;
        self.tcp.next += 1;
        self.tcp.listeners.insert(id, Listener { addr, backlog, open: 0, pending: VecDeque::new(), nonblock, nosigpipe, own_clients: false });
        self.tcp.bind(fd, FdKind::Listener(id));
        Ok(id)
    }

    pub fn listener_of(&self, fd: u64) -> Option<u64> {
        match self.tcp.kind_of(fd) { Some(FdKind::Listener(id)) => Some(id), _ => None }
    }
    pub fn listener_addr(&self, id: u64) -> Option<&[u8]> { self.tcp.listeners.get(&id).map(|l| l.addr.as_slice()) }
    pub fn tcp_backlog(&self, id: u64) -> Option<u64> { self.tcp.listeners.get(&id).map(|l| l.backlog) }
    /// Connections queued on listener `id` and not yet accepted (0 for an unknown id).
    pub fn tcp_pending(&self, id: u64) -> usize { self.tcp.listeners.get(&id).map_or(0, |l| l.pending.len()) }
    /// A socket the program made and the model holds no object for yet (before `listen` or `connect`).
    pub fn is_plain_socket(&self, fd: u64) -> bool { self.sock_types.contains_key(&fd) && self.kind_of(fd) == FdKind::Other }
    pub fn is_outside(&self, fd: u64) -> bool { matches!(self.tcp.kind_of(fd), Some(FdKind::Outside(_))) }

    /// M66 (R-a3-sleep): does the program hold a descriptor another program can answer through: an open connection to another program, or
    /// a listener that no connection from inside the program was made to (one that is there for a program outside to connect to; a listener
    /// the program's own client connected to is the program's own server, and its waits are on the program's clock alone)? A pure function of
    /// the model, built the same way on both sides.
    pub fn holds_outside_connection(&self) -> bool {
        self.tcp.fds.values().any(|k| match k {
            FdKind::Outside(_) => true,
            FdKind::Listener(id) => self.tcp.listeners.get(id).is_some_and(|l| !l.own_clients),
            _ => false,
        })
    }

    fn new_tcp_end(&mut self, fd: u64, flags: PlainFlags, peer_open: bool) -> (u64, u64) {
        let (c, s) = (self.socks.next, self.socks.next + 1);
        self.socks.next += 2;
        let mut ce = SockEnd::new(s, true);
        (ce.nonblock, ce.nosigpipe, ce.rcvtimeo, ce.sndtimeo) = flags;
        let mut se = SockEnd::new(c, true);
        se.pending = peer_open;
        self.socks.ends.insert(c, ce);
        self.socks.ends.insert(s, se);
        self.socks.bind(fd, c);
        (c, s)
    }

    /// `fd` connected to listener `listener` inside the program: it becomes a connected client end, and a new
    /// server end is queued on the listener (the peer sees it open before it is accepted).
    pub fn tcp_connect_in(&mut self, fd: u64, listener: u64) -> Result<(), String> {
        if !self.tcp.listeners.contains_key(&listener) { return Err(format!("connect: no listener {listener}")); }
        let flags = self.take_plain(fd, "connect")?;
        let (_, s) = self.new_tcp_end(fd, flags, true);
        let l = self.tcp.listeners.get_mut(&listener).expect("checked above");
        l.pending.push_back(s);
        l.own_clients = true;
        self.activate_where(|w, _| w == FdKind::Listener(listener))?;
        self.refresh()
    }

    /// `fd` was refused: it becomes an end whose peer is already closed, in error 61 (T0-reads, T0-events e).
    pub fn tcp_refused(&mut self, fd: u64) -> Result<(), String> {
        let flags = self.take_plain(fd, "connect")?;
        let (c, _) = self.new_tcp_end(fd, flags, false);
        let e = self.socks.ends.get_mut(&c).expect("just made");
        e.reset = true;
        e.refused = true;
        e.error = Some(61);
        self.refresh()
    }

    /// `fd` connected to a program outside this one: it becomes `FdKind::Outside`, holding the connection's addresses `conn`.
    pub fn tcp_outside(&mut self, fd: u64, conn: &ConnAddrs) -> Result<(), String> {
        let (nonblock, nosigpipe, rcvtimeo, sndtimeo) = self.take_plain(fd, "connect")?;
        let id = self.tcp.next;
        self.tcp.next += 1;
        self.tcp.outside.insert(id, OutFile { open: 0, nonblock, nosigpipe, conn: conn.clone(), sent: 0, recvd: 0, rcvtimeo, sndtimeo });
        self.tcp.bind(fd, FdKind::Outside(id));
        Ok(())
    }

    fn listener_mut(&mut self, lfd: u64, what: &str) -> Result<&mut Listener, String> {
        let id = self.listener_of(lfd).ok_or_else(|| format!("{what}: fd {lfd} is not a listener"))?;
        Ok(self.tcp.listeners.get_mut(&id).expect("a bound listener exists"))
    }

    /// `accept` on listener `lfd` returned `new_fd` for the oldest pending end, which it binds and returns the
    /// id of. The end copies the listener's `O_NONBLOCK` and `SO_NOSIGPIPE` (T0-accept).
    pub fn tcp_accept_in(&mut self, lfd: u64, new_fd: u64) -> Result<u64, String> {
        let k = self.kind_of(new_fd);
        if k != FdKind::Other { return Err(format!("accept: fd {new_fd} is held as {k:?} by the model")); }
        let l = self.listener_mut(lfd, "accept")?;
        let (nonblock, nosigpipe) = (l.nonblock, l.nosigpipe);
        let end = l.pending.pop_front().ok_or_else(|| format!("accept on fd {lfd}: no connection is pending"))?;
        let e = self.socks.ends.get_mut(&end).expect("a pending end exists");
        e.pending = false;
        e.nonblock = nonblock;
        e.nosigpipe = nosigpipe;
        self.socks.bind(new_fd, end);
        self.refresh()?;
        Ok(end)
    }

    /// `accept` on listener `lfd` returned `new_fd` for a connection from outside the program, whose addresses are `conn`.
    pub fn tcp_accept_outside(&mut self, lfd: u64, new_fd: u64, conn: &ConnAddrs) -> Result<(), String> {
        let k = self.kind_of(new_fd);
        if k != FdKind::Other { return Err(format!("accept: fd {new_fd} is held as {k:?} by the model")); }
        let l = self.listener_mut(lfd, "accept")?;
        let (nonblock, nosigpipe) = (l.nonblock, l.nosigpipe);
        let id = self.tcp.next;
        self.tcp.next += 1;
        self.tcp.outside.insert(id, OutFile { open: 0, nonblock, nosigpipe, conn: conn.clone(), sent: 0, recvd: 0, rcvtimeo: None, sndtimeo: None });
        self.tcp.bind(new_fd, FdKind::Outside(id));
        Ok(())
    }

    /// `shutdown(fd, how)` succeeded: `SHUT_RD` 0, `SHUT_WR` 1, `SHUT_RDWR` 2. An outside connection keeps no state.
    pub fn note_shutdown(&mut self, fd: u64, how: u64) -> Result<(), String> {
        if self.is_outside(fd) { return Ok(()); }
        if how > 2 { return Err(format!("shutdown: how {how} is not SHUT_RD, SHUT_WR or SHUT_RDWR")); }
        let e = self.tcp_end_mut(fd, "shutdown")?;
        if how != 1 {
            e.shut_rd = true;
            // Task 10c (measured, macOS 27.2): the end's own SHUT_RD discards the bytes it held, so its later close is a
            // FIN, not a reset. A count the model lost stays lost.
            e.unread = e.unread.map(|_| 0);
        }
        if how != 0 { e.shut_wr = true; }
        let (end, peer) = (self.socks.fds[&fd], self.socks.ends[&self.socks.fds[&fd]].peer);
        // Measured (tcp_e2e kq1): SHUT_WR queues the end's WRITE edge and the peer's READ edge; SHUT_RD the end's READ.
        self.activate_where(|w, f| (how != 1 && w == FdKind::Sock(end) && f == EVFILT_READ)
            || (how != 0 && ((w == FdKind::Sock(end) && f == EVFILT_WRITE) || (w == FdKind::Sock(peer) && f == EVFILT_READ))))?;
        self.refresh()
    }

    /// `SO_RCVTIMEO` (or `SO_SNDTIMEO` with `send`) on a TCP end, in guest-clock ticks; `None` is off.
    pub fn set_timeo(&mut self, fd: u64, send: bool, ticks: Option<u64>) {
        if self.sock_types.contains_key(&fd) && self.kind_of(fd) == FdKind::Other {
            // Final review (measured): a timeout set before `connect` applies to the connected end.
            let f = self.sock_flags.entry(fd).or_default();
            if send { f.3 = ticks } else { f.2 = ticks }
        } else if let Some(FdKind::Outside(id)) = self.tcp.kind_of(fd) {
            // M66: a connection to another program keeps them too, so a parked call on it has a deadline both sides know.
            let o = self.tcp.outside.get_mut(&id).expect("a bound outside file exists");
            if send { o.sndtimeo = ticks } else { o.rcvtimeo = ticks }
        } else if let Ok(e) = self.tcp_end_mut(fd, "setsockopt") {
            if send { e.sndtimeo = ticks } else { e.rcvtimeo = ticks }
        }
    }

    /// M66: the `SO_RCVTIMEO` (or, with `send`, `SO_SNDTIMEO`) of outside connection `fd`, in guest-clock ticks; `None` when unset
    /// or when `fd` is no outside connection.
    pub fn outside_timeo(&self, fd: u64, send: bool) -> Option<u64> {
        let Some(FdKind::Outside(id)) = self.tcp.kind_of(fd) else { return None };
        let o = &self.tcp.outside[&id];
        if send { o.sndtimeo } else { o.rcvtimeo }
    }

    /// M66: the addresses of outside connection `fd`, as its landmark's note gave them; `None` for any other descriptor.
    pub fn outside_conn(&self, fd: u64) -> Option<&ConnAddrs> {
        let Some(FdKind::Outside(id)) = self.tcp.kind_of(fd) else { return None };
        Some(&self.tcp.outside[&id].conn)
    }

    /// M66: outside connection `fd`'s `O_NONBLOCK` (open file state, shared by its dups); `None` for any other descriptor.
    pub fn outside_nonblock(&self, fd: u64) -> Option<bool> {
        let Some(FdKind::Outside(id)) = self.tcp.kind_of(fd) else { return None };
        Some(self.tcp.outside[&id].nonblock)
    }

    /// Take the errno (54 reset, 61 refused) the end's `EV_EOF` events carry as `fflags`: after a read or `recv`
    /// returned it, or `SO_ERROR` did. The end stays at end of file.
    pub fn take_error(&mut self, fd: u64) -> Option<u32> {
        self.tcp_end_mut(fd, "take_error").ok().and_then(|e| e.error.take())
    }

    /// M65, record-only host bookkeeping: is server end `end` still queued on some listener, unaccepted?
    pub fn is_pending_end(&self, end: u64) -> bool { self.socks.ends.get(&end).is_some_and(|e| e.pending) }
    /// M65: listener `id`'s `O_NONBLOCK`.
    pub fn listener_nonblock(&self, id: u64) -> Option<bool> { self.tcp.listeners.get(&id).map(|l| l.nonblock) }
    /// M65: is TCP end `fd` in the reset state (a read returns `ECONNRESET` once, then 0)?
    pub fn tcp_reset(&self, fd: u64) -> bool {
        self.socks.fds.get(&fd).is_some_and(|e| { let e = &self.socks.ends[e]; e.tcp && e.reset })
    }
    /// M65 §3e: would a blocking read of at least one byte on in-program TCP end `fd` wait for its peer? Nothing is
    /// unread, the peer is open and has not shut its write side, the end is not reset (its read answers the reset),
    /// holds no error and has not shut its own read side (its read is 0). `None` for any other descriptor, and for an
    /// end whose count the model lost.
    pub fn tcp_read_waits(&self, fd: u64) -> Option<bool> {
        let e = &self.socks.ends[self.socks.fds.get(&fd)?];
        if !e.tcp { return None; }
        let p = &self.socks.ends[&e.peer];
        let unread = e.unread?;
        Some(unread == 0 && (p.open > 0 || p.pending) && !p.shut_wr && !e.reset && e.error.is_none() && !e.shut_rd)
    }

    /// M65 §3e: can a write on in-program TCP end `fd` still wait for room, rather than fail? The end is not reset
    /// and has not shut its write side, and its peer is open. `false` for any other descriptor.
    pub fn tcp_write_waits(&self, fd: u64) -> bool {
        let Some(e) = self.socks.fds.get(&fd).map(|e| &self.socks.ends[e]) else { return false };
        let p = &self.socks.ends[&e.peer];
        e.tcp && !e.reset && !e.shut_wr && (p.open > 0 || p.pending)
    }

    /// M66 (Ruling R-BW1): will a write of one byte or more on in-program TCP end `fd` reset its writer? This is `note_write`'s
    /// own rule (the one function both use): the end is a TCP end that is not reset yet, and its peer shut its read side (the
    /// kernel discards what reaches it and answers with a reset) or is gone. The host reaches the same state, but how far into a
    /// write the reset lands is a race inside its kernel, so a record-side host write that this holds for may fail at any byte
    /// (`EPIPE` or `ECONNRESET`) without the model being wrong. `false` for any other descriptor.
    pub fn tcp_write_resets(&self, fd: u64) -> bool {
        self.socks.fds.get(&fd).is_some_and(|&end| self.end_write_resets(end))
    }

    /// `tcp_write_resets` for the end itself: a TCP end not yet reset, whose peer shut its read side or is gone (closed with
    /// no connection still pending on it).
    fn end_write_resets(&self, end: u64) -> bool {
        let e = &self.socks.ends[&end];
        let p = &self.socks.ends[&e.peer];
        e.tcp && !e.reset && ((p.open == 0 && !p.pending) || p.shut_rd)
    }

    /// M65: does listener `id` still exist (some descriptor of it is open)?
    pub fn listener_exists(&self, id: u64) -> bool { self.tcp.listeners.contains_key(&id) }
    /// M65: the pending server ends of listener `id`, oldest first.
    pub fn pending_ends(&self, id: u64) -> Vec<u64> {
        self.tcp.listeners.get(&id).map_or_else(Vec::new, |l| l.pending.iter().copied().collect())
    }
    /// M65: every guest descriptor that is a listener, with its id.
    pub fn listeners(&self) -> Vec<(u64, u64)> {
        self.tcp.fds.iter().filter_map(|(&fd, k)| match k { FdKind::Listener(id) => Some((fd, *id)), _ => None }).collect()
    }
    /// The id of the end `fd` is, for a socket-pair or TCP end.
    pub fn end_id(&self, fd: u64) -> Option<u64> { self.socks.fds.get(&fd).copied() }
    pub fn peer_end(&self, end: u64) -> Option<u64> { self.socks.ends.get(&end).map(|e| e.peer) }
    /// `(sent, recvd)`: the cumulative bytes a socket end's calls moved, the stream index.
    pub fn stream_pos(&self, end: u64) -> Option<(u64, u64)> {
        self.socks.ends.get(&end).map(|e| (e.sent, e.recvd))
    }

    /// M65 D9: is `fd` a descriptor whose bytes `StreamOp`s describe: a socket-pair or TCP end inside the program, a
    /// guest pipe end (internal or shared with a child), or a connection to a peer outside the program?
    pub fn is_stream_fd(&self, fd: u64) -> bool {
        self.socks.fds.contains_key(&fd) || self.pipes.ends.contains_key(&fd) || self.is_outside(fd)
    }

    /// M65 D9: the stream a call on `fd` reads (`write` false) or writes. A read's key is its peer's writer key, so
    /// both sides of one direction share it. `None` for an end whose peer is not a recorded one: a pipe a child
    /// process holds, and a descriptor that is not a stream at all (`is_stream_fd` tells them apart).
    pub fn stream_key(&self, fd: u64, write: bool) -> Option<StreamKey> {
        // M66: a connection to another program is keyed by its open file and the direction: no write of this recording is the other
        // direction's, so a read's key never finds a send, and the debugger names the other program instead.
        if let Some(FdKind::Outside(id)) = self.tcp.kind_of(fd) { return Some(StreamKey::Outside { id, write }); }
        if let Some(&end) = self.socks.fds.get(&fd) {
            return Some(StreamKey::Sock(if write { end } else { self.socks.ends[&end].peer }));
        }
        let &(id, _) = self.pipes.ends.get(&fd)?;
        (!self.pipes.pipes[&id].external).then_some(StreamKey::Pipe(id))
    }

    /// M65 D9: the offset a call on `fd` starts at in its stream: the bytes this end has sent (`write`) or received,
    /// or the pipe's cumulative written/read. 0 for a descriptor with no count.
    pub fn stream_offset(&self, fd: u64, write: bool) -> u64 {
        if let Some(FdKind::Outside(id)) = self.tcp.kind_of(fd) {
            let o = &self.tcp.outside[&id];
            return if write { o.sent } else { o.recvd };
        }
        if let Some(&end) = self.socks.fds.get(&fd) {
            let e = &self.socks.ends[&end];
            return if write { e.sent } else { e.recvd };
        }
        match self.pipes.ends.get(&fd) {
            Some(&(id, _)) => { let p = &self.pipes.pipes[&id]; if write { p.written } else { p.read } }
            None => 0,
        }
    }

    pub fn pipe_count(&self, fd: u64) -> Option<u64> {
        self.pipes.ends.get(&fd).and_then(|(id, _)| self.pipes.pipes[id].count)
    }

    /// Re-evaluate every pipe knote: one that became ready joins the activation order at its tail,
    /// and one that stopped being ready leaves it (level-triggered).
    fn refresh(&mut self) -> Result<(), String> {
        let Self { kqs, pipes, socks, tcp, seq, .. } = self;
        for k in kqs.values_mut() {
            for (&(ident, filter), n) in k.knotes.iter_mut() {
                let Some(watch) = n.watch else { continue };
                // M55: an `EV_CLEAR` knote is queued by `activate` and cleared by delivery, never re-evaluated.
                if n.flags & EV_CLEAR != 0 { continue; }
                match ready_of(pipes, socks, tcp, ident, watch, filter)? {
                    Some(_) if n.active.is_none() => { *seq += 1; n.active = Some(*seq); }
                    Some(_) => {}
                    None => n.active = None,
                }
            }
        }
        Ok(())
    }

    /// `apply_room` for a caller with no event list to size: every change finds room for its event.
    pub fn apply(&mut self, kq: u64, changes: &[Kevent]) -> Result<Applied, String> {
        self.apply_room(kq, changes, &[], usize::MAX)
    }

    /// Apply `changes` to kqueue `kq`, in list order and one at a time (`kern_event.c:kevent_register`, F8;
    /// T0-receipt). `open[i]` says whether change `i`'s descriptor is open in the guest (a missing entry
    /// is open) and `room` is the event list's length:
    /// - a change that succeeds with `EV_RECEIPT` stores its receipt if there is room, and drops it if not;
    /// - a change that fails with an errno stores an `EV_ERROR` event if there is room, and the call goes
    ///   on; with none it ends the call with that errno, the earlier changes applied and the later ones not.
    ///
    /// A refusal (`Err`) is a wall: it applies nothing, as the recording ends there.
    pub fn apply_room(&mut self, kq: u64, changes: &[Kevent], open: &[bool], room: usize) -> Result<Applied, String> {
        let id = *self.fd_kq.get(&kq)
            .ok_or_else(|| format!("kevent on fd {kq}, which is not a guest kqueue"))?;
        let mut k = self.kqs[&id].clone();
        let mut seq = self.seq;
        let mut out = Applied::default();
        for (i, c) in changes.iter().enumerate() {
            let flags = c.flags & !EV_SYSFLAGS;
            let ev = |errno: u64| Kevent { ident: c.ident, filter: c.filter, flags: flags | EV_ERROR, fflags: c.fflags,
                                           data: errno as i64, udata: c.udata };
            let step = self.apply_one(&mut k, &mut seq, i, c, open.get(i).copied().unwrap_or(true))?;
            if let Step::Done(true) = step { out.mirror.push(*c); }
            match step {
                Step::Done(_) if flags & EV_RECEIPT != 0 => if out.events.len() < room { out.events.push(ev(0)); },
                Step::Done(_) => {}
                Step::Errno(e) if out.events.len() < room => out.events.push(ev(e)),
                Step::Errno(e) => { out.errno = Some(e); break; }
            }
        }
        self.kqs.insert(id, k);
        self.seq = seq;
        Ok(out)
    }

    fn apply_one(&self, k: &mut Kqueue, seq: &mut u64, i: usize, c: &Kevent, open: bool) -> Result<Step, String> {
        // F8: input flags lose EV_SYSFLAGS at copyin.
        let flags = c.flags & !EV_SYSFLAGS;
        let at = format!("kevent change {i}: (ident {:#x}, filter {}, flags {flags:#x}, fflags {:#x}, data {:#x})",
                         c.ident, c.filter, c.fflags, c.data);
        const ENOENT: u64 = 2;
        const EBADF: u64 = 9;
        const MODELLED: u16 = EV_ADD | EV_DELETE | EV_ENABLE | EV_DISABLE | EV_CLEAR | EV_ONESHOT | EV_RECEIPT;
        if flags & !MODELLED != 0 {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: flags {:#x} are not modelled (EV_DISPATCH, \
                                EV_UDATA_SPECIFIC and the rest are unmeasured)", flags & !MODELLED)));
        }
        if flags & (EV_ADD | EV_DELETE) == EV_ADD | EV_DELETE || flags & (EV_ENABLE | EV_DISABLE) == EV_ENABLE | EV_DISABLE {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: contradictory flags are not modelled")));
        }
        if !matches!(c.filter, EVFILT_USER | EVFILT_READ | EVFILT_WRITE) {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: filter {} is not modelled: only EVFILT_USER and the pipe filters \
                                are", c.filter)));
        }
        let key = (c.ident, c.filter);
        if flags & EV_DELETE != 0 {
            // An unregistered knote is ENOENT, even for a descriptor that is not open (T0-receipt).
            return Ok(match k.knotes.remove(&key) { Some(n) => Step::Done(n.mirrored()), None => Step::Errno(ENOENT) });
        }
        let fd_filter = c.filter != EVFILT_USER;
        if fd_filter && (c.fflags != 0 || c.data != 0) {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: a pipe filter with fflags or data (NOTE_LOWAT and the rest) is not modelled")));
        }
        let Some(n) = k.knotes.get_mut(&key) else {
            if flags & EV_ADD == 0 { return Ok(Step::Errno(ENOENT)); }
            if fd_filter && !open { return Ok(Step::Errno(EBADF)); }
            let mut n = Knote { flags, sfflags: 0, sdata: c.data, udata: c.udata,
                                enabled: flags & EV_DISABLE == 0, active: None, watch: None };
            if fd_filter {
                let watch = self.kind_of(c.ident);
                if self.is_external(c.ident) {
                    return Err(retrace_arch::wall(retrace_arch::WallCategory::ProcessCreation, format!(
                        "kevent on a child's pipe: {at} registers fd {}, an end of a pipe a child process holds; \
                         its readiness comes from the child, which the model cannot see", c.ident)));
                }
                match (watch, c.filter) {
                    (FdKind::PipeRead(_), EVFILT_READ) | (FdKind::PipeWrite(_), EVFILT_READ | EVFILT_WRITE) => {}
                    (FdKind::Sock(_) | FdKind::Listener(_), EVFILT_READ | EVFILT_WRITE) => {}
                    // M66: a connection to another program is watched through the host's own kqueue (mirrored on record).
                    (FdKind::Outside(_), EVFILT_READ | EVFILT_WRITE) => {}
                    (FdKind::Other, EVFILT_READ) if flags == EV_ADD | EV_ENABLE => {}
                    (FdKind::Other, f) => return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                        "kevent on fd {}: change {i}'s filter {f} with flags {flags:#x} asks about a \
                         descriptor that is not a guest pipe end: readiness of a file, socket, tty or \
                         inherited descriptor is not modelled; only uv__stream_try_select's \
                         EVFILT_READ, EV_ADD|EV_ENABLE is answered, never ready (K3)", c.ident))),
                    (w, f) => return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: filter {f} on {w:?} is not modelled"))),
                }
                // T0-clear-oneshot: `EV_CLEAR` alone is modelled on every pipe and socket filter, and the pair
                // only on a socket's read filter (as a one-shot); `EV_ONESHOT` alone stays unmeasured.
                let pair_ok = flags & EV_CLEAR != 0 && c.filter == EVFILT_READ && matches!(watch, FdKind::Sock(_));
                // M66 (R-T1d): a knote on a connection to another program carries the guest's flags to the host, which decides what a
                // one-shot delivers. Unmeasured. A listener's does not: the model drops its one-shot knote at delivery, before the host's part
                // of the count (the connections record holds and the host's own) is read, and the host's knote would stay registered.
                if flags & EV_ONESHOT != 0 && matches!(watch, FdKind::Listener(_)) {
                    return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: EV_ONESHOT on a listening socket's filter is not modelled")));
                }
                let outside = matches!(watch, FdKind::Outside(_));
                if flags & EV_ONESHOT != 0 && !pair_ok && !outside {
                    return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: EV_ONESHOT on a pipe or socket filter is not modelled \
                                        (only EV_CLEAR|EV_ONESHOT on a socket's read filter)")));
                }
                n.active = match ready_of(&self.pipes, &self.socks, &self.tcp, c.ident, watch, c.filter)? {
                    Some(_) => { *seq += 1; Some(*seq) }
                    None => None,
                };
                n.watch = Some(watch);
            } else {
                if c.fflags & !(NOTE_FFLAGSMASK | NOTE_TRIGGER) != 0 {
                    return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: an EV_ADD whose fflags carry a NOTE_FF* \
                                        operation: what the kernel then delivers as fflags is unmeasured")));
                }
                if c.fflags & NOTE_TRIGGER != 0 && flags & EV_DISABLE != 0 {
                    return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: an EV_ADD carrying both EV_DISABLE and NOTE_TRIGGER: whether the \
                                        trigger is held for a later EV_ENABLE is unmeasured")));
                }
                n.sfflags = c.fflags & NOTE_FFLAGSMASK;
                // `kern_event.c:filt_userattach` (inferred from source): an add carrying NOTE_TRIGGER
                // activates at once. mio's waker registers and wakes in this one change.
                if c.fflags & NOTE_TRIGGER != 0 && n.enabled {
                    *seq += 1;
                    n.active = Some(*seq);
                }
            }
            let mirrored = n.mirrored();
            k.knotes.insert(key, n);
            return Ok(Step::Done(mirrored));
        };
        // A touch (K9).
        let kind = flags & (EV_CLEAR | EV_ONESHOT);
        if kind != 0 && kind != n.flags & (EV_CLEAR | EV_ONESHOT) {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{at}: a touch that changes EV_CLEAR or EV_ONESHOT on a registered knote \
                                is not modelled")));
        }
        n.udata = c.udata;
        if flags & EV_ENABLE != 0 { n.enabled = true; }
        if flags & EV_DISABLE != 0 { n.enabled = false; }
        if !fd_filter {
            // kern_event.c:filt_usertouch (F8).
            let ff = c.fflags & NOTE_FFLAGSMASK;
            match c.fflags & NOTE_FFCTRLMASK {
                NOTE_FFAND => n.sfflags &= ff,
                NOTE_FFOR => n.sfflags |= ff,
                NOTE_FFCOPY => n.sfflags = ff,
                _ => {} // NOTE_FFNOP
            }
            n.sdata = c.data;
            if c.fflags & NOTE_TRIGGER != 0 && n.active.is_none() {
                *seq += 1;
                n.active = Some(*seq);
            }
        }
        Ok(Step::Done(n.mirrored()))
    }

    /// Does `kq` hold an event a scan would deliver?
    pub fn has_events(&self, kq: u64) -> bool {
        self.kq_of(kq).is_some_and(|k| k.knotes.values().any(|n| n.enabled && n.active.is_some()))
    }

    /// Deliver up to `max` active, enabled knotes of `kq` in activation order
    /// (`kern_event.c:kqueue_process`, F8): `EV_ONESHOT` drops a knote, `EV_CLEAR` deactivates it,
    /// and any other is re-activated at the tail. A pipe knote's `data` and `EV_EOF` are read now.
    pub fn take_events(&mut self, kq: u64, max: usize) -> Result<Vec<Kevent>, String> {
        let Self { kqs, fd_kq, pipes, socks, tcp, seq, .. } = self;
        let id = fd_kq.get(&kq).expect("take_events on a guest kqueue");
        let k = kqs.get_mut(id).expect("a mapped kqueue id is live");
        let mut due: Vec<((u64, i16), u64)> = k.knotes.iter()
            .filter_map(|(&key, n)| n.active.filter(|_| n.enabled).map(|s| (key, s)))
            .collect();
        due.sort_by_key(|&(_, s)| s);
        let mut out = Vec::with_capacity(due.len().min(max));
        for (key, _) in due {
            if out.len() == max { break; }
            let n = k.knotes.get_mut(&key).expect("collected from this table just above");
            let (eof, data, fflags) = match n.watch {
                None => (0, n.sdata, n.sfflags),
                // A queued `EV_CLEAR` knote whose filter stopped holding before the scan is dropped
                // unreported (`filt_proc` re-evaluates); a level one is kept in step by `refresh`.
                Some(w) => match ready_of(pipes, socks, tcp, key.0, w, key.1)? {
                    Some((eof, data)) => (eof, data, if eof != 0 { socks.error_of(w) } else { 0 }),
                    None if n.flags & EV_CLEAR != 0 => { n.active = None; continue; }
                    None => unreachable!("refresh keeps a level knote's activation in step with its filter"),
                },
            };
            out.push(Kevent { ident: key.0, filter: key.1, flags: (n.flags & ADD_FLAGS_RETURNED) | eof,
                              fflags, data, udata: n.udata });
            if n.flags & EV_ONESHOT != 0 {
                k.knotes.remove(&key);
            } else if n.flags & EV_CLEAR != 0 {
                n.active = None;
            } else {
                *seq += 1;
                n.active = Some(*seq);
            }
        }
        Ok(out)
    }

    /// What `fd` is to a poller, or the refusal's tail for a descriptor that is not a guest pipe end
    /// (M53 §3e; the caller names the call and the descriptor). `Err` also reports a byte count the
    /// model lost, as `Pipes::ready` does.
    pub fn pipe_state(&self, fd: u64) -> Result<PipeState, String> {
        let lost = || format!("pipe {fd}: the byte count is unknown: a read returned more bytes than the model \
                               counted, so a write reached the pipe by a path note_fd_effects does not see");
        if self.is_external(fd) {
            return Err("an end of a pipe a child holds: its readiness is the host's, forwarded only when the \
                        whole set is one call".to_string());
        }
        match self.kind_of(fd) {
            FdKind::PipeRead(id) => {
                let p = self.pipes.pipes[&id];
                let count = p.count.ok_or_else(lost)?;
                let closed = p.writers == 0;
                Ok(PipeState { socket: false, write_end: false, readable: count >= 1 || closed, writable: false, other_closed: closed })
            }
            FdKind::PipeWrite(id) => {
                let p = self.pipes.pipes[&id];
                let count = p.count.ok_or_else(lost)?;
                let room = p.size.checked_sub(count).ok_or_else(lost)?;
                Ok(PipeState { socket: false, write_end: true, readable: false,
                               writable: p.readers > 0 && room >= PIPE_BUF,
                               other_closed: p.readers == 0 })
            }
            // M55: `readable` is `unread >= 1` alone and `writable` the peer-open free-space rule; a closed
            // peer is `other_closed`, which `poll_ready` and `select` each turn into their own answer.
            // M65: a TCP end or listener is what its READ and WRITE filters say (select's sets are those filters
            // firing), so `other_closed` stays false and a closed peer shows through `readable` alone.
            FdKind::Sock(end) if self.socks.ends[&end].tcp => {
                let r = self.ready_filter(fd, EVFILT_READ)?.is_some();
                let w = self.ready_filter(fd, EVFILT_WRITE)?.is_some();
                Ok(PipeState { socket: true, write_end: false, readable: r, writable: w, other_closed: false })
            }
            FdKind::Listener(_) => {
                let r = self.ready_filter(fd, EVFILT_READ)?.is_some();
                Ok(PipeState { socket: true, write_end: false, readable: r, writable: false, other_closed: false })
            }
            FdKind::Outside(_) => Err("a socket connected to a peer outside the program".to_string()),
            FdKind::Sock(end) => {
                let st = self.socks.state(end);
                let unread = st.unread.ok_or_else(|| sock_lost(fd))?;
                let free = SOCK_CAPACITY.checked_sub(st.peer_unread.ok_or_else(|| sock_lost(fd))?).ok_or_else(|| sock_lost(fd))?;
                Ok(PipeState { socket: true, write_end: false, readable: unread >= 1,
                               writable: st.peer_open && free >= SOCK_LOWAT, other_closed: !st.peer_open })
            }
            FdKind::Kqueue => Err("a kqueue, not a guest pipe".to_string()),
            FdKind::Other => Err("not a guest pipe end".to_string()),
        }
    }

    /// Is `filter` on `fd` ready, by the model's own rules (`ready_of`)? A descriptor that is no socket is not.
    fn ready_filter(&self, fd: u64, filter: i16) -> Result<Option<(u16, i64)>, String> {
        ready_of(&self.pipes, &self.socks, &self.tcp, fd, self.kind_of(fd), filter)
    }

    /// `poll`'s `revents` for descriptor `fd` asked about `events` (t0 M7, Ruling T0-M7: computed from
    /// the requested bits and the pipe's state, never a fixed pair). A requested read-ish bit reports
    /// itself when the pipe is readable or its other end is closed; a requested write-ish bit reports
    /// `POLLOUT` (`POLLWRBAND` reports `0x100`) when the pipe is writable and nothing otherwise;
    /// `POLLHUP` is added when the other end is closed and some bit but `POLLERR` was requested.
    /// `POLLERR` is never reported on a pipe. `Err` is `pipe_state`'s refusal.
    pub fn poll_ready(&self, fd: u64, events: u16) -> Result<u16, String> {
        use retrace_arch::{POLLERR, POLLHUP, POLLIN, POLLOUT, POLLPRI, POLLRDBAND, POLLRDNORM, POLLWRBAND, POLLWRNORM};
        let st = self.pipe_state(fd)?;
        // M65 (R-T4-poll): a TCP end or listener answers as xnu's poll does, from its filters. A requested read
        // bit reports itself when READ fires, `POLLOUT` when WRITE fires, `POLLHUP` when a requested filter
        // fires with `EV_EOF`, and `POLLOUT` is cleared whenever `POLLHUP` is set.
        if matches!(self.kind_of(fd), FdKind::Listener(_)) || self.is_tcp_end(fd) {
            let mut r = 0;
            let mut hup = false;
            if events & (POLLIN | POLLRDNORM) != 0 {
                if let Some((eof, _)) = self.ready_filter(fd, EVFILT_READ)? {
                    r |= events & (POLLIN | POLLRDNORM);
                    hup |= eof != 0;
                }
            }
            if events & (POLLOUT | POLLWRNORM | POLLWRBAND) != 0 {
                if let Some((eof, _)) = self.ready_filter(fd, EVFILT_WRITE)? {
                    if events & (POLLOUT | POLLWRNORM) != 0 { r |= POLLOUT; }
                    if events & POLLWRBAND != 0 { r |= POLLWRBAND; }
                    hup |= eof != 0;
                }
            }
            if hup { r = (r & !POLLOUT) | POLLHUP; }
            return Ok(r);
        }
        let mut r = 0;
        for bit in [POLLIN, POLLPRI, POLLRDNORM, POLLRDBAND] {
            // T0-poll: an open socket end never answers POLLPRI or POLLRDBAND, a closed peer answers every
            // requested read-ish bit.
            let by_data = st.readable && !(st.socket && matches!(bit, POLLPRI | POLLRDBAND));
            if events & bit != 0 && (by_data || st.other_closed) { r |= bit; }
        }
        if st.writable {
            if events & (POLLOUT | POLLWRNORM) != 0 { r |= POLLOUT; }
            if events & POLLWRBAND != 0 { r |= POLLWRBAND; }
        }
        if st.other_closed && events & !POLLERR != 0 { r |= POLLHUP; }
        Ok(r)
    }

    pub fn set_poll_waiter(&mut self, tid: usize, w: PollWait) {
        let old = self.poll_waiters.insert(tid, w);
        assert!(old.is_none(), "thread {tid} blocked in poll twice");
    }

    pub fn take_poll_waiter(&mut self, tid: usize) -> Option<PollWait> { self.poll_waiters.remove(&tid) }

    /// The threads blocked in `poll` or `select`, with what they wait on, in thread order.
    /// Is any thread blocked in `poll` or `select`? Allocates nothing.
    pub fn has_poll_waiters(&self) -> bool { !self.poll_waiters.is_empty() }

    pub fn poll_waiters(&self) -> Vec<(usize, PollWait)> {
        self.poll_waiters.iter().map(|(&t, w)| (t, w.clone())).collect()
    }

    pub fn waiter(&self, kq: u64) -> Option<Waiter> { self.kq_of(kq).and_then(|k| k.waiter) }

    /// Record `w` as `kq`'s waiter. `Box_::guest_kevent` refuses a second one first (K2).
    pub fn set_waiter(&mut self, kq: u64, w: Waiter) {
        let k = self.kq_of_mut(kq).expect("set_waiter on a guest kqueue");
        assert!(k.waiter.is_none(), "a second waiter on kq {kq}; guest_kevent refuses it first (K2)");
        k.waiter = Some(w);
    }

    pub fn take_waiter(&mut self, kq: u64) -> Option<Waiter> {
        self.kq_of_mut(kq).and_then(|k| k.waiter.take())
    }

    /// The descriptor each ready waiter blocked through, in kqueue creation order.
    pub fn ready_waiters(&self) -> Vec<u64> {
        self.kqs.values()
            .filter_map(|k| k.waiter.filter(|_| k.knotes.values().any(|n| n.enabled && n.active.is_some())))
            .map(|w| w.fd).collect()
    }

    pub fn knote(&self, kq: u64, ident: u64, filter: i16) -> Option<&Knote> {
        self.kq_of(kq).and_then(|k| k.knotes.get(&(ident, filter)))
    }

    /// M66: the knote `(ident, filter)` of the kqueue with this id, if it holds one.
    pub fn knote_in(&self, id: u64, ident: u64, filter: i16) -> Option<&Knote> {
        self.kqs.get(&id).and_then(|k| k.knotes.get(&(ident, filter)))
    }

    /// M66: the id of the kqueue descriptor `fd` names (a dup of a kqueue shares its table), if it names one.
    pub fn kq_id(&self, fd: u64) -> Option<u64> { self.fd_kq.get(&fd).copied() }

    /// M66: is guest kqueue `id` still held (a kqueue's id is never reused, so a `false` is final)?
    pub fn kq_exists(&self, id: u64) -> bool { self.kqs.contains_key(&id) }

    /// M66: does the kqueue `fd` names hold a mirrored knote (see `Knote::mirrored`)? Its `kevent` calls then carry a note.
    pub fn has_mirrored(&self, fd: u64) -> bool {
        self.kq_of(fd).is_some_and(|k| k.knotes.values().any(Knote::mirrored))
    }

    /// M66: the mirrored knotes of the kqueue `fd` names, as `(ident, filter, knote)` in key order.
    pub fn mirrored_knotes(&self, fd: u64) -> Vec<(u64, i16, &Knote)> {
        self.kq_of(fd).map_or_else(Vec::new, |k| k.knotes.iter().filter(|(_, n)| n.mirrored()).map(|(&(i, f), n)| (i, f, n)).collect())
    }

    /// M66: the `(ident, filter)` of the events a scan of the kqueue `fd` names would look at first, up to `max`, in activation order: its
    /// active, enabled knotes. A pure upper bound of what `take_events` delivers (it drops a queued `EV_CLEAR` knote whose filter stopped
    /// holding), which is what `merge_host`'s fit check and the plan of a recorded wake count against.
    pub fn peek_events(&self, fd: u64, max: usize) -> Vec<(u64, i16)> {
        let Some(k) = self.kq_of(fd) else { return vec![] };
        let mut due: Vec<((u64, i16), u64)> = k.knotes.iter().filter_map(|(&key, n)| n.active.filter(|_| n.enabled).map(|s| (key, s))).collect();
        due.sort_by_key(|&(_, s)| s);
        due.into_iter().take(max).map(|(key, _)| key).collect()
    }

    /// M66: check the events the host reported for the kqueue `fd` names against what this model holds, and how many of the call's `nevents`
    /// slots they take beyond `model` (the `(ident, filter)` of the model's own events, which come first). Pure.
    ///
    /// Each event must name a mirrored, enabled knote of that kqueue, once; a listener's event beside the model's own event for the same
    /// listener is one event (their counts add) and takes no slot of its own. The whole must fit `nevents`. `Err` names the first misfit:
    /// on record the events were chosen from this same state, so it is a bug there, and on replay a recording that does not match.
    pub fn plan_host(&self, fd: u64, model: &[(u64, i16)], host: &[HostKevent], nevents: usize) -> Result<usize, String> {
        let k = self.kq_of(fd).ok_or_else(|| format!("kevent on fd {fd}, which is not a guest kqueue"))?;
        let mut slots = 0;
        for (i, h) in host.iter().enumerate() {
            let at = format!("the recording gives kqueue {fd} a host event for fd {} (filter {})", h.fd, h.filter);
            let n = k.knotes.get(&(h.fd, h.filter)).ok_or_else(|| format!("{at}, which that kqueue holds no knote for"))?;
            if !n.mirrored() { return Err(format!("{at}, whose knote is not on a connection to another program or a listener")); }
            if !n.enabled { return Err(format!("{at}, whose knote is disabled")); }
            if host[..i].iter().any(|o| (o.fd, o.filter) == (h.fd, h.filter)) { return Err(format!("{at} twice")); }
            let merges = matches!(n.watch, Some(FdKind::Listener(_))) && model.contains(&(h.fd, h.filter));
            if !merges { slots += 1; }
        }
        if model.len() + slots > nevents {
            return Err(format!("the recording gives kqueue {fd} {} events beside the {} its own knotes hold, for room for {nevents}", host.len(), model.len()));
        }
        Ok(slots)
    }

    /// M66: the events a `kevent` call or a wake hands the guest: the model's own `events`, then the host's, each under the guest's own
    /// descriptor and the udata its knote holds. A host event is the knote's flags and counts as the host reported them. A listener's
    /// carries the host's part of its count, so its `data` is the in-program connections the model holds plus that (T0-taken), and it
    /// joins the model's event for the same listener when there is one. A one-shot knote the host delivered is dropped, as the host's is.
    ///
    /// Checked first by `plan_host`, so `Err` changes nothing.
    pub fn merge_host(&mut self, fd: u64, mut events: Vec<Kevent>, host: &[HostKevent], nevents: usize) -> Result<Vec<Kevent>, String> {
        let model: Vec<(u64, i16)> = events.iter().map(|e| (e.ident, e.filter)).collect();
        self.plan_host(fd, &model, host, nevents)?;
        let id = self.fd_kq[&fd];
        for h in host {
            let (watch, udata, flags) = { let n = &self.kqs[&id].knotes[&(h.fd, h.filter)]; (n.watch, n.udata, n.flags) };
            let pending = match watch {
                Some(FdKind::Listener(l)) => self.tcp.listeners[&l].pending.len() as i64,
                _ => 0,
            };
            match events.iter_mut().find(|e| (e.ident, e.filter) == (h.fd, h.filter)) {
                // The model's event for this listener carries its in-program count; the host's part joins it.
                Some(e) => e.data += h.data,
                None => events.push(Kevent { ident: h.fd, filter: h.filter, flags: h.flags, fflags: h.fflags, data: pending + h.data, udata }),
            }
            if flags & EV_ONESHOT != 0 { self.kqs.get_mut(&id).expect("a mapped kqueue id is live").knotes.remove(&(h.fd, h.filter)); }
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retrace_arch::Unmark;
    use retrace_arch::EVFILT_TIMER;

    const KQ: u64 = 3;
    const ID: u64 = 0x1e7e_7711;

    fn ch(ident: u64, filter: i16, flags: u16, fflags: u32, data: i64, udata: u64) -> Kevent {
        Kevent { ident, filter, flags, fflags, data, udata }
    }
    fn user(flags: u16, fflags: u32) -> Kevent { ch(ID, EVFILT_USER, flags, fflags, 0, 0) }
    fn kq() -> GuestKqueues {
        let mut g = GuestKqueues::default();
        g.create(KQ).unwrap();
        g
    }

    /// M65: a socket's family and type follow `dup` and end at the last `close` of that descriptor number.
    #[test]
    fn socket_types_follow_dup_and_close() {
        let mut g = GuestKqueues::default();
        g.note_socket(5, 2, 1);
        assert_eq!(g.socket_type(5), Some((2, 1)));
        g.dup(5, 6).unwrap();
        g.close(5).unwrap();
        assert_eq!(g.socket_type(6), Some((2, 1)));
        assert_eq!(g.socket_type(5), None);
    }

    /// M55 spec 2b: read is ready from one unread byte (`data` the count); write is ready while at least
    /// 2048 bytes are free (`data` the free space): 1024 free is not ready, 3072 is.
    #[test]
    fn a_socket_end_is_readable_from_one_byte_and_writable_while_2048_are_free() {
        let mut g = kq();
        g.socket_pair(10, 11).unwrap();
        let end = g.socks.fds[&10];
        assert_eq!(g.socks.ready(10, end, EVFILT_READ).unwrap(), None);
        assert_eq!(g.socks.ready(10, end, EVFILT_WRITE).unwrap(), Some((0, 8192)));
        g.note_write(11, 1).unwrap();
        assert_eq!(g.socks.ready(10, end, EVFILT_READ).unwrap(), Some((0, 1)));
        g.note_read(10, 1).unwrap();
        g.note_write(10, 7168).unwrap(); // 1024 free in 10's direction
        assert_eq!(g.socks.ready(10, end, EVFILT_WRITE).unwrap(), None);
        g.note_read(11, 2048).unwrap(); // 3072 free
        assert_eq!(g.socks.ready(10, end, EVFILT_WRITE).unwrap(), Some((0, 3072)));
        g.note_read(11, 8000).unwrap(); // more than counted: lost
        let e = g.socks.ready(11, g.socks.fds[&11], EVFILT_READ).unwrap_err().unmark();
        assert!(e.starts_with("socket 11: the byte count is unknown"), "{e}");
    }

    /// M55 spec 2b: the peer's last close fires both filters with `EV_EOF`: read's `data` is the unread
    /// count, write's is 8192; and a registered knote is re-queued by the close.
    #[test]
    fn a_socket_peer_close_sets_eof_on_both_filters() {
        let mut g = kq();
        g.socket_pair(10, 11).unwrap();
        g.apply(KQ, &[ch(10, EVFILT_READ, EV_ADD, 0, 0, 0)]).unwrap();
        g.apply(KQ, &[ch(10, EVFILT_WRITE, EV_ADD, 0, 0, 0)]).unwrap();
        g.note_write(11, 2).unwrap();
        g.close(11).unwrap();
        let end = g.socks.fds[&10];
        assert_eq!(g.socks.ready(10, end, EVFILT_READ).unwrap(), Some((EV_EOF, 2)));
        assert_eq!(g.socks.ready(10, end, EVFILT_WRITE).unwrap(), Some((EV_EOF, 8192)));
        let ev = g.take_events(KQ, 4).unwrap();
        assert_eq!(ev.len(), 2);
        assert!(ev.iter().all(|e| e.flags & EV_EOF != 0), "{ev:?}");
        assert!(!g.sock_state(10).unwrap().peer_open);
    }

    /// A dup shares the open file: closing one of the peer's descriptors changes nothing; the last close does.
    #[test]
    fn a_dup_of_a_socket_end_keeps_the_peer_open_until_the_last_close() {
        let mut g = kq();
        g.socket_pair(10, 11).unwrap();
        g.dup(11, 12).unwrap();
        assert_eq!(g.kind_of(12), g.kind_of(11));
        g.close(11).unwrap();
        assert!(g.sock_state(10).unwrap().peer_open, "a dup of the peer remains");
        g.close(12).unwrap();
        assert!(!g.sock_state(10).unwrap().peer_open, "the last close ends it");
        g.close(10).unwrap();
        assert!(g.sock_state(10).is_none() && g.socks.ends.is_empty(), "a pair with no descriptor goes");
    }

    /// `kern_event.c:knote_fdclose`: a close drops the descriptor's READ and WRITE knotes in every
    /// kqueue, and a kqueue's own close drops its table. An `EVFILT_USER` knote names no descriptor
    /// and stays. Closing a kqueue a thread is blocked on is refused, because the kernel's answer
    /// to that thread is unmeasured.
    #[test]
    fn a_close_drops_the_descriptors_knotes_and_a_waited_kqueue_is_refused() {
        let mut g = kq();
        g.create(4).unwrap();
        g.apply(KQ, &[ch(9, EVFILT_READ, EV_ADD | EV_ENABLE, 0, 0, 0), user(EV_ADD, 0)]).unwrap();
        g.apply(4, &[ch(9, EVFILT_READ, EV_ADD | EV_ENABLE, 0, 0, 0)]).unwrap();
        g.close(9).unwrap();
        assert!(g.knote(KQ, 9, EVFILT_READ).is_none() && g.knote(4, 9, EVFILT_READ).is_none(),
            "every kqueue loses fd 9's knote");
        assert!(g.knote(KQ, ID, EVFILT_USER).is_some(), "an EVFILT_USER knote names no descriptor and stays");
        g.set_waiter(4, Waiter { tid: 1, fd: 4, events: 0x1000, nevents: 1 });
        let e = g.close(4).unwrap_err().unmark();
        assert!(e.starts_with("close of kqueue descriptor 4 while thread 1 waits in kevent on it"), "{e}");
        assert!(g.is_kqueue(4), "the refused close changed nothing");
        g.close(KQ).unwrap();
        assert!(!g.is_kqueue(KQ) && g.knote(KQ, ID, EVFILT_USER).is_none(), "a kqueue's close drops its table");
    }

    /// K4, M55 (T0-receipt): the kernel answers a change to an unregistered knote with an ENOENT `EV_ERROR`
    /// event, which the model now makes: the change is not applied, the earlier ones are, and the call goes on
    /// while the event list has room. Its event echoes the change's flags with `EV_ERROR` set, and its `fflags`
    /// (measured natively: a `NOTE_TRIGGER` change comes back with `fflags` 0x1000000, a receipt or an error alike).
    #[test]
    fn a_change_to_an_unregistered_knote_is_an_enoent_error_event_and_the_call_goes_on() {
        let mut g = kq();
        let a = g.apply(KQ, &[user(0, NOTE_TRIGGER)]).unwrap();
        assert_eq!((a.errno, a.events), (None, vec![ch(ID, EVFILT_USER, EV_ERROR, NOTE_TRIGGER, 2, 0)]));
        let a = g.apply(KQ, &[user(EV_DELETE, 0)]).unwrap();
        assert_eq!(a.events, vec![ch(ID, EVFILT_USER, EV_DELETE | EV_ERROR, 0, 2, 0)]);
        let a = g.apply(KQ, &[user(EV_ADD, 0), ch(9, EVFILT_USER, 0, NOTE_TRIGGER, 0, 0), user(EV_DELETE | EV_RECEIPT, 0)]).unwrap();
        assert_eq!(a.events, vec![ch(9, EVFILT_USER, EV_ERROR, NOTE_TRIGGER, 2, 0), ch(ID, EVFILT_USER, EV_DELETE | EV_RECEIPT | EV_ERROR, 0, 0, 0)],
            "the error, then the delete's receipt");
        assert!(g.knote(KQ, ID, EVFILT_USER).is_none(), "the add applied, then the delete removed it");
    }

    /// A receipt for a change that succeeded echoes its `fflags` too, `NOTE_TRIGGER` and the `NOTE_FF*` control
    /// bits included, and its `data` is 0, not the change's (measured natively: a trigger change with `fflags`
    /// `NOTE_TRIGGER | NOTE_FFOR | 0x30` and `data` 9 comes back `fflags` 0x81000030, `data` 0). mio's
    /// `Waker::wake` reads this event.
    #[test]
    fn a_receipt_echoes_the_changes_fflags_and_not_its_data() {
        let mut g = kq();
        let add = Kevent { ident: ID, filter: EVFILT_USER, flags: EV_ADD | EV_RECEIPT, fflags: 0, data: 9, udata: 0x11 };
        let a = g.apply(KQ, &[add]).unwrap();
        assert_eq!(a.events, vec![ch(ID, EVFILT_USER, EV_ADD | EV_RECEIPT | EV_ERROR, 0, 0, 0x11)]);
        let trig = Kevent { flags: EV_RECEIPT, fflags: NOTE_TRIGGER | NOTE_FFOR | 0x30, udata: 0x22, ..add };
        let a = g.apply(KQ, &[trig]).unwrap();
        assert_eq!(a.events, vec![ch(ID, EVFILT_USER, EV_RECEIPT | EV_ERROR, NOTE_TRIGGER | NOTE_FFOR | 0x30, 0, 0x22)]);
    }

    /// T0-receipt: a receipt with no room is dropped, a failing change with no room ends the call with its
    /// errno after the earlier changes applied, and `open` false on an add is `EBADF`.
    #[test]
    fn a_failing_change_with_no_room_ends_the_call_with_its_errno() {
        let mut g = kq();
        g.pipe(5, 6).unwrap();
        let add = |fd| ch(fd, EVFILT_READ, EV_ADD | EV_RECEIPT, 0, 0, fd);
        let a = g.apply_room(KQ, &[add(5), add(6), add(9), add(5)], &[true, true, false, true], 1).unwrap();
        assert_eq!((a.errno, a.events.len()), (Some(9), 1), "receipt 1 stored, receipt 2 dropped, the EBADF has no room");
        assert!(g.knote(KQ, 5, EVFILT_READ).is_some() && g.knote(KQ, 6, EVFILT_READ).is_some(), "earlier changes applied");
        let a = g.apply_room(KQ, &[add(9)], &[false], 0).unwrap();
        assert_eq!(a.errno, Some(9), "nevents 0: no room at all");
        let a = g.apply_room(KQ, &[add(9), add(6)], &[false, true], 3).unwrap();
        assert_eq!((a.errno, a.events.len()), (None, 2), "with room the error is an event and the call goes on");
        assert_eq!(a.events[0], ch(9, EVFILT_READ, EV_ADD | EV_RECEIPT | EV_ERROR, 0, 9, 9));
    }

    /// M55 3d: an `EV_CLEAR` knote is queued by an activation whose filter holds, once however many
    /// activations come before a scan, and a re-evaluation never queues it. A queue slot whose filter stopped
    /// holding before the scan is dropped unreported.
    #[test]
    fn an_edge_triggered_knote_is_queued_once_per_activation() {
        let mut g = kq();
        g.socket_pair(7, 8).unwrap();
        g.apply(KQ, &[ch(7, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0)]).unwrap();
        assert!(!g.has_events(KQ), "an empty end is not readable at the add");
        g.note_write(8, 2).unwrap();
        g.note_write(8, 1).unwrap();
        assert_eq!(g.take_events(KQ, 16).unwrap(), vec![ch(7, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 3, 0)],
            "two writes before a scan are one event, with the count at the scan");
        assert!(g.take_events(KQ, 16).unwrap().is_empty(), "delivery cleared it; still readable, but no re-queue");
        g.note_read(7, 1).unwrap();
        assert!(g.take_events(KQ, 16).unwrap().is_empty(), "the end's own read activates nothing");
        g.note_write(8, 1).unwrap();
        g.note_read(7, 3).unwrap();
        assert!(g.has_events(KQ), "queued by the write");
        assert!(g.take_events(KQ, 16).unwrap().is_empty(), "drained before the scan: dropped unreported");
        assert!(!g.has_events(KQ));
        // The peer's last close queues it with EV_EOF, even with nothing unread.
        g.close(8).unwrap();
        assert_eq!(g.take_events(KQ, 16).unwrap(), vec![ch(7, EVFILT_READ, EV_ADD | EV_CLEAR | EV_EOF, 0, 0, 0)]);
    }

    /// M55 2c: any read or write of a pipe queues both ends' `EV_CLEAR` knotes whose filter holds, write
    /// filter first (`p0/sockprobe.txt`), and the last writer's close queues the read knote with `EV_EOF`.
    #[test]
    fn an_edge_triggered_pipe_knote_is_queued_by_any_io_and_the_last_close() {
        let mut g = kq();
        g.pipe(5, 6).unwrap();
        g.apply(KQ, &[ch(5, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0), ch(6, EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, 0, 0)]).unwrap();
        let cap = PIPE_SIZE as i64;
        assert_eq!(g.take_events(KQ, 16).unwrap(), vec![ch(6, EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, cap, 0)], "queued at the add");
        g.note_write(6, 2).unwrap();
        assert_eq!(g.take_events(KQ, 16).unwrap(),
            vec![ch(6, EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, cap - 2, 0), ch(5, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 2, 0)]);
        g.close(6).unwrap();
        assert_eq!(g.take_events(KQ, 16).unwrap(), vec![ch(5, EVFILT_READ, EV_ADD | EV_CLEAR | EV_EOF, 0, 2, 0)]);
    }

    /// T0-clear-oneshot: the pair is allowed on a socket's read filter alone, and is a one-shot.
    #[test]
    fn ev_clear_with_ev_oneshot_is_a_one_shot_on_a_socket_read_filter_only() {
        let mut g = kq();
        g.socket_pair(7, 8).unwrap();
        g.pipe(5, 6).unwrap();
        let both = EV_ADD | EV_CLEAR | EV_ONESHOT;
        for c in [ch(5, EVFILT_READ, both, 0, 0, 0), ch(7, EVFILT_WRITE, both, 0, 0, 0), ch(7, EVFILT_READ, EV_ADD | EV_ONESHOT, 0, 0, 0)] {
            let e = g.apply(KQ, &[c]).unwrap_err().unmark();
            assert!(e.contains("EV_ONESHOT on a pipe or socket filter is not modelled"), "{e}");
        }
        g.apply(KQ, &[ch(7, EVFILT_READ, both, 0, 0, 0)]).unwrap();
        g.note_write(8, 1).unwrap();
        assert_eq!(g.take_events(KQ, 4).unwrap(), vec![ch(7, EVFILT_READ, both, 0, 1, 0)]);
        assert!(g.knote(KQ, 7, EVFILT_READ).is_none(), "delivery dropped it");
        g.note_write(8, 1).unwrap();
        assert!(g.take_events(KQ, 4).unwrap().is_empty());
    }

    /// F8: a trigger activates; two before a scan are one event; `EV_CLEAR` deactivates at delivery.
    #[test]
    fn two_triggers_before_a_scan_are_one_event_and_ev_clear_resets_it() {
        let mut g = kq();
        g.apply(KQ, &[user(EV_ADD | EV_CLEAR, 0)]).unwrap();
        assert!(!g.has_events(KQ), "an add without a trigger is not active");
        g.apply(KQ, &[user(0, NOTE_TRIGGER)]).unwrap();
        g.apply(KQ, &[user(0, NOTE_TRIGGER)]).unwrap();
        assert_eq!(g.take_events(KQ, 16).unwrap().len(), 1, "two triggers before a scan are one event");
        assert!(!g.has_events(KQ));
        g.apply(KQ, &[user(0, NOTE_TRIGGER)]).unwrap();
        assert!(g.has_events(KQ), "a trigger after the reset raises a new event");
    }

    /// F8: a knote with neither `EV_CLEAR` nor `EV_ONESHOT` is re-activated after its delivery.
    #[test]
    fn a_knote_with_neither_clear_nor_oneshot_stays_active_after_delivery() {
        let mut g = kq();
        g.apply(KQ, &[user(EV_ADD, 0), user(0, NOTE_TRIGGER)]).unwrap();
        assert_eq!(g.take_events(KQ, 1).unwrap(), vec![ch(ID, EVFILT_USER, EV_ADD, 0, 0, 0)]);
        assert_eq!(g.take_events(KQ, 1).unwrap().len(), 1, "level: delivered again on the next scan");
    }

    /// F8: `EV_ONESHOT` drops the knote at its delivery.
    #[test]
    fn ev_oneshot_drops_the_knote_at_delivery() {
        let mut g = kq();
        g.apply(KQ, &[user(EV_ADD | EV_ONESHOT, 0), user(0, NOTE_TRIGGER)]).unwrap();
        assert_eq!(g.take_events(KQ, 1).unwrap(), vec![ch(ID, EVFILT_USER, EV_ADD | EV_ONESHOT, 0, 0, 0)]);
        assert!(g.knote(KQ, ID, EVFILT_USER).is_none(), "dropped");
        assert!(g.take_events(KQ, 1).unwrap().is_empty());
    }

    /// F8 (`filt_usertouch`) and K9: the `NOTE_FF*` operations act on `kn_sfflags`, a touch sets
    /// `kn_sdata` and replaces `udata`, and a delivery returns the creating flags.
    #[test]
    fn the_note_ff_operations_apply_to_the_saved_fflags_and_a_touch_sets_data_and_udata() {
        let mut g = kq();
        g.apply(KQ, &[ch(ID, EVFILT_USER, EV_ADD | EV_CLEAR, 0b1100, 0, 0x1234)]).unwrap();
        g.apply(KQ, &[ch(ID, EVFILT_USER, 0, NOTE_FFOR | 0b0011, 0, 0x1234)]).unwrap();
        assert_eq!(g.knote(KQ, ID, EVFILT_USER).unwrap().sfflags, 0b1111, "NOTE_FFOR");
        g.apply(KQ, &[ch(ID, EVFILT_USER, 0, NOTE_FFAND | 0b0110, 0, 0x1234)]).unwrap();
        assert_eq!(g.knote(KQ, ID, EVFILT_USER).unwrap().sfflags, 0b0110, "NOTE_FFAND");
        g.apply(KQ, &[ch(ID, EVFILT_USER, 0, NOTE_TRIGGER | NOTE_FFCOPY | 5, 9, 0x5678)]).unwrap();
        assert_eq!(g.take_events(KQ, 1).unwrap(), vec![ch(ID, EVFILT_USER, EV_ADD | EV_CLEAR, 5, 9, 0x5678)],
            "fflags = kn_sfflags after NOTE_FFCOPY, data = kn_sdata, udata = the trigger's");
    }

    /// `EV_DISABLE` holds an active knote back, `EV_ENABLE` releases it, `EV_DELETE` removes it.
    #[test]
    fn a_disabled_knote_is_held_until_enabled_and_ev_delete_removes_it() {
        let mut g = kq();
        g.apply(KQ, &[user(EV_ADD | EV_CLEAR | EV_DISABLE, 0), user(0, NOTE_TRIGGER)]).unwrap();
        assert!(!g.has_events(KQ), "active but disabled");
        g.apply(KQ, &[user(EV_ENABLE, 0)]).unwrap();
        assert!(g.has_events(KQ), "enabled, and still active");
        g.apply(KQ, &[user(EV_DELETE, 0)]).unwrap();
        assert!(g.knote(KQ, ID, EVFILT_USER).is_none() && !g.has_events(KQ));
    }

    /// Delivery is in activation order (`kern_event.c:knote_enqueue` appends to the active queue's
    /// tail), not in the table's ident order, and a knote past `max` stays active for the next scan.
    #[test]
    fn events_are_delivered_in_activation_order_up_to_max() {
        let mut g = kq();
        g.apply(KQ, &[ch(1, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, 0), ch(2, EVFILT_USER, EV_ADD | EV_CLEAR, 0, 0, 0)]).unwrap();
        g.apply(KQ, &[ch(2, EVFILT_USER, 0, NOTE_TRIGGER, 0, 0)]).unwrap();
        g.apply(KQ, &[ch(1, EVFILT_USER, 0, NOTE_TRIGGER, 0, 0)]).unwrap();
        assert_eq!(g.take_events(KQ, 1).unwrap()[0].ident, 2, "ident 2 was activated first");
        let rest = g.take_events(KQ, 16).unwrap();
        assert_eq!(rest.iter().map(|e| e.ident).collect::<Vec<_>>(), vec![1], "the knote past max was kept");
    }

    /// F9 and R4: a read end is ready from one byte with `data` the count; a write end while at
    /// least `PIPE_BUF` of the buffer is free, with `data` the room. Both are level-triggered, so
    /// a delivered one re-queues at the tail of the order.
    #[test]
    fn a_pipe_read_end_is_ready_from_one_byte_and_the_write_end_while_room_is_left() {
        let mut g = kq();
        g.pipe(5, 6).unwrap();
        g.apply(KQ, &[ch(5, EVFILT_READ, EV_ADD, 0, 0, 0xabc), ch(6, EVFILT_WRITE, EV_ADD, 0, 0, 0)]).unwrap();
        let cap = PIPE_SIZE as i64;
        assert_eq!(g.take_events(KQ, 16).unwrap(), vec![ch(6, EVFILT_WRITE, EV_ADD, 0, cap, 0)],
            "an empty pipe: writable with the whole buffer, not readable");
        g.note_write(6, 5).unwrap();
        assert_eq!(g.take_events(KQ, 16).unwrap(),
            vec![ch(6, EVFILT_WRITE, EV_ADD, 0, cap - 5, 0), ch(5, EVFILT_READ, EV_ADD, 0, 5, 0xabc)],
            "the write knote re-queued at its delivery; the read knote joined behind it at the write");
        g.note_read(5, 5).unwrap();
        assert_eq!(g.pipe_count(5), Some(0));
        let filters = |g: &mut GuestKqueues| g.take_events(KQ, 16).unwrap().iter().map(|e| e.filter).collect::<Vec<_>>();
        assert_eq!(filters(&mut g), vec![EVFILT_WRITE], "drained: not readable");
        g.note_write(6, PIPE_SIZE - (PIPE_BUF - 1)).unwrap();
        assert_eq!(filters(&mut g), vec![EVFILT_READ], "PIPE_BUF - 1 bytes of room: not writable");
    }

    /// F9: the last writer's close is `EV_EOF` to the reader (a `dup`'d descriptor keeps the end
    /// open), and the reader's close is `EV_EOF` to a read filter on the write end (t0 M3).
    #[test]
    fn a_closed_writer_reports_eof_to_the_reader_and_a_closed_reader_to_the_writer() {
        let mut g = kq();
        g.pipe(5, 6).unwrap();
        g.dup(6, 7).unwrap();
        g.apply(KQ, &[ch(5, EVFILT_READ, EV_ADD, 0, 0, 0)]).unwrap();
        g.close(6).unwrap();
        assert!(!g.has_events(KQ), "fd 7 still holds the write end open");
        g.close(7).unwrap();
        assert_eq!(g.take_events(KQ, 1).unwrap(), vec![ch(5, EVFILT_READ, EV_ADD | EV_EOF, 0, 0, 0)],
            "the last writer gone: EV_EOF, data the count");
        let mut g = kq();
        g.pipe(5, 6).unwrap();
        g.apply(KQ, &[ch(6, EVFILT_READ, EV_ADD, 0, 0, 0)]).unwrap();
        assert!(!g.has_events(KQ), "a write end's read filter waits for EOF (t0 M3: `read on a pipe write end, 1 ns`)");
        g.close(5).unwrap();
        let e = g.take_events(KQ, 1).unwrap();
        assert_eq!((e[0].ident, e[0].flags & EV_EOF, e[0].data), (6, EV_EOF, 0), "t0 M3: `read on the write end, reader closed`");
    }

    /// R5 and K3: every unmodelled filter, flag, descriptor or kqueue `dup` is refused by value,
    /// naming it. (M55: `EV_RECEIPT` is modelled now, so `EV_DISPATCH` is the refused flag.) libuv's `uv__stream_try_select` probe on a descriptor that is not a guest pipe is
    /// the one external shape admitted, and it is never ready.
    #[test]
    fn an_unmodelled_filter_flag_or_descriptor_is_refused_by_value() {
        let mut g = kq();
        for (c, why) in [
            (ch(1, EVFILT_TIMER, EV_ADD, 0, 0, 0), "filter -7 is not modelled"),
            (ch(1, EVFILT_USER, EV_ADD | retrace_arch::EV_DISPATCH, 0, 0, 0), "flags 0x80 are not modelled"),
            (ch(1, EVFILT_USER, EV_ADD, NOTE_FFCOPY, 0, 0), "an EV_ADD whose fflags carry a NOTE_FF* operation"),
            (ch(1, EVFILT_USER, EV_ADD | EV_DISABLE, NOTE_TRIGGER, 0, 0), "both EV_DISABLE and NOTE_TRIGGER"),
            (ch(1, EVFILT_READ, EV_ADD, 0, 0, 0), "not a guest pipe end"),
            (ch(KQ, EVFILT_READ, EV_ADD, 0, 0, 0), "filter -1 on Kqueue is not modelled"),
        ] {
            let e = g.apply(KQ, &[c]).unwrap_err().unmark();
            assert!(e.starts_with("kevent ") && e.contains(why), "{why}: {e}");
        }
        g.apply(KQ, &[ch(1, EVFILT_READ, EV_ADD | EV_ENABLE, 0, 0, 0)]).unwrap();
        assert!(!g.has_events(KQ), "§11b item 7: registered, never ready");
    }

    /// M53 t3 (t0 §M4): a dup of a kqueue's descriptor names the same kqueue, so a knote added
    /// through one is delivered through the other, and a kqueue lives until its last descriptor closes.
    #[test]
    fn a_dup_shares_the_knotes_and_the_last_close_drops_the_kqueue() {
        let mut g = kq();
        g.apply(KQ, &[user(EV_ADD | EV_CLEAR, 0)]).unwrap();
        g.dup(KQ, 9).unwrap();
        assert!(g.is_kqueue(9) && g.knote(9, ID, EVFILT_USER).is_some(), "the copy sees the knote");
        g.apply(9, &[user(0, NOTE_TRIGGER)]).unwrap();
        assert!(g.has_events(KQ), "a trigger through the copy is an event on the original");
        g.close(KQ).unwrap();
        assert!(!g.is_kqueue(KQ) && g.knote(9, ID, EVFILT_USER).is_some(), "the kqueue outlives one close");
        assert_eq!(g.take_events(9, 4).unwrap().len(), 1);
        g.close(9).unwrap();
        assert!(!g.is_kqueue(9) && g.kqs.is_empty(), "the last close drops the kqueue");
    }

    /// A close of another descriptor leaves a waiter and the knotes alone (t0 §M4); the close of the
    /// descriptor the waiter blocked through is the refusal, even with a copy alive.
    #[test]
    fn closing_a_descriptor_the_waiter_is_not_on_is_plain_and_the_waited_one_is_refused() {
        let mut g = kq();
        g.dup(KQ, 9).unwrap();
        g.apply(KQ, &[user(EV_ADD, 0)]).unwrap();
        g.set_waiter(9, Waiter { tid: 2, fd: 9, events: 0x2000, nevents: 4 });
        g.close(KQ).unwrap();
        assert_eq!(g.waiter(9).map(|w| w.tid), Some(2), "the waiter stays");
        assert!(g.knote(9, ID, EVFILT_USER).is_some(), "the knotes stay");
        g.dup(9, 11).unwrap();
        let e = g.close(9).unwrap_err().unmark();
        assert!(e.starts_with("close of kqueue descriptor 9 while thread 2 waits in kevent on it"), "{e}");
        assert!(g.is_kqueue(9) && g.is_kqueue(11));
        g.close(11).unwrap();
        assert_eq!(g.waiter(9).map(|w| w.tid), Some(2));
    }

    /// `filt_userattach`: an add carrying NOTE_TRIGGER is active at once and delivers its fflags.
    #[test]
    fn an_add_carrying_note_trigger_activates_at_once() {
        let mut g = kq();
        g.apply(KQ, &[user(EV_ADD | EV_ONESHOT, NOTE_TRIGGER | 5)]).unwrap();
        assert!(g.has_events(KQ));
        let e = g.take_events(KQ, 4).unwrap();
        assert_eq!((e.len(), e[0].fflags), (1, 5));
        assert!(g.knote(KQ, ID, EVFILT_USER).is_none(), "EV_ONESHOT drops it at delivery");
    }

    /// The probe's `EV`: IN|OUT|PRI|ERR|HUP|NVAL|RDNORM|WRNORM.
    const EVERY_BIT: u16 = 0x1 | 0x4 | 0x2 | 0x8 | 0x10 | 0x20 | 0x40;

    /// t0 M7: `revents` follows the requested bits and the pipe's state, never a fixed pair.
    #[test]
    fn poll_ready_answers_each_pipe_state_by_the_requested_bits() {
        use retrace_arch::{POLLERR, POLLHUP, POLLIN, POLLOUT, POLLPRI, POLLRDBAND, POLLRDNORM, POLLWRBAND, POLLWRNORM};
        let mut g = GuestKqueues::default();
        g.pipe(5, 6).unwrap();
        for bit in [POLLIN, POLLPRI, POLLOUT, POLLRDNORM, POLLRDBAND, POLLWRNORM, POLLWRBAND, POLLERR, POLLHUP] {
            assert_eq!(g.poll_ready(5, bit).unwrap(), 0, "an empty read end, bit {bit:#x}");
        }
        g.note_write(6, 3).unwrap();
        assert_eq!(g.poll_ready(5, POLLIN).unwrap(), 0x1);
        assert_eq!(g.poll_ready(5, POLLIN | POLLOUT).unwrap(), 0x1, "POLLOUT is not reported for a read end");
        assert_eq!(g.poll_ready(5, 0).unwrap(), 0, "nothing requested, nothing reported");
        assert_eq!(g.poll_ready(5, EVERY_BIT).unwrap(), 0x43);
        assert_eq!(g.poll_ready(5, POLLRDBAND).unwrap(), 0x80);
        // The write end: room, then exactly 512 bytes of it, then 511.
        assert_eq!(g.poll_ready(6, POLLOUT).unwrap(), 0x4);
        assert_eq!(g.poll_ready(6, POLLWRBAND).unwrap(), 0x100);
        assert_eq!(g.poll_ready(6, POLLIN).unwrap(), 0);
        g.note_write(6, PIPE_SIZE_GROWN - 512 - 3).unwrap();
        assert_eq!(g.poll_ready(6, POLLOUT).unwrap(), 0x4, "512 bytes free");
        g.note_write(6, 1).unwrap();
        assert_eq!(g.poll_ready(6, POLLOUT).unwrap(), 0, "511 bytes free");
        g.note_write(6, 511).unwrap();
        assert_eq!(g.poll_ready(6, POLLOUT).unwrap(), 0, "full");
        // The writer closes: the read end reports HUP beside the bit it was asked about.
        g.close(6).unwrap();
        assert_eq!(g.poll_ready(5, POLLIN).unwrap(), 0x11);
        assert_eq!(g.poll_ready(5, POLLPRI).unwrap(), 0x12);
        assert_eq!(g.poll_ready(5, POLLRDNORM).unwrap(), 0x50);
        assert_eq!(g.poll_ready(5, POLLOUT).unwrap(), 0x10);
        assert_eq!(g.poll_ready(5, POLLHUP).unwrap(), 0x10);
        assert_eq!(g.poll_ready(5, POLLERR).unwrap(), 0, "POLLERR is never reported on a pipe");
        assert_eq!(g.poll_ready(5, 0).unwrap(), 0);
    }

    /// t0 M7: a write end whose reader closed answers POLLHUP alone for a write request, and POLLIN
    /// with it for a read request; `select` treats the same end as writable (`other_closed`).
    #[test]
    fn a_write_end_with_its_reader_closed_polls_as_hup() {
        use retrace_arch::{POLLIN, POLLOUT};
        let mut g = GuestKqueues::default();
        g.pipe(5, 6).unwrap();
        g.close(5).unwrap();
        assert_eq!(g.poll_ready(6, POLLOUT).unwrap(), 0x10);
        assert_eq!(g.poll_ready(6, POLLIN).unwrap(), 0x11);
        assert_eq!(g.poll_ready(6, 0).unwrap(), 0);
        let st = g.pipe_state(6).unwrap();
        assert!(st.write_end && st.other_closed && !st.writable);
    }

    /// A descriptor that is not a guest pipe end is the caller's refusal, named by kind.
    #[test]
    fn poll_ready_refuses_a_descriptor_that_is_not_a_guest_pipe_end() {
        let mut g = kq();
        assert_eq!(g.poll_ready(9, 1).unwrap_err(), "not a guest pipe end");
        assert_eq!(g.poll_ready(KQ, 1).unwrap_err(), "a kqueue, not a guest pipe");
        g.pipe(5, 6).unwrap();
        g.note_read(5, 1).unwrap();
        assert!(g.poll_ready(5, 1).unwrap_err().contains("byte count is unknown"), "a lost count is not guessed");
    }

    /// Ruling T4-pipesize: the buffer starts at 16,384 and grows to 65,536 once a write passes it,
    /// never shrinking; room is size - held, ready at PIPE_BUF (`pipesizeprobe.c`).
    #[test]
    fn a_pipes_buffer_grows_once_and_the_write_filter_follows_it() {
        let data = |g: &mut GuestKqueues| -> Option<i64> {
            g.take_events(KQ, 16).unwrap().iter().find(|e| e.filter == EVFILT_WRITE).map(|e| e.data)
        };
        let fresh = || { let mut g = kq(); g.pipe(5, 6).unwrap(); g.apply(KQ, &[ch(6, EVFILT_WRITE, EV_ADD, 0, 0, 0)]).unwrap(); g };
        let mut g = fresh();
        assert_eq!(data(&mut g), Some(16384));
        g.note_write(6, 15872).unwrap();
        assert_eq!(data(&mut g), Some(512), "15,872 held: ready");
        g.note_write(6, 1).unwrap();
        assert_eq!(data(&mut g), None, "15,873 held: not ready");
        g.note_write(6, 511).unwrap();
        assert_eq!(data(&mut g), None, "16,384 held: not ready");
        g.note_write(6, 1).unwrap();
        assert_eq!(data(&mut g), Some(49151), "one byte more grows it");
        g.note_write(6, 65536 - 16385).unwrap();
        assert_eq!(data(&mut g), None, "full at 65,536");
        g.note_read(5, 65536).unwrap();
        assert_eq!(data(&mut g), Some(65536), "drained after growth: it stays grown");
        g.note_write(6, 16384).unwrap();
        assert_eq!(data(&mut g), Some(49152));
        let mut g = fresh();
        g.note_write(6, 20000).unwrap();
        assert_eq!(data(&mut g), Some(45536), "one 20,000-byte write");
        let mut g = fresh();
        g.note_write(6, 16384).unwrap();
        assert_eq!(data(&mut g), None, "4 x 4096: not ready");
        g.note_write(6, 4096).unwrap();
        assert_eq!(data(&mut g), Some(45056), "a fifth succeeds");
    }

    /// M63 §6b: marking one end external marks the pipe (both ends and every dup), the model stops counting
    /// it (a read of more than was counted loses nothing), and a clone keeps the mark (a checkpoint).
    #[test]
    fn an_external_pipe_is_not_counted() {
        let mut g = kq();
        g.pipe(5, 6).unwrap();
        g.pipe(7, 8).unwrap();
        g.dup(6, 9).unwrap();
        g.mark_external(9).unwrap();
        assert!([5, 6, 9].iter().all(|&fd| g.is_external(fd)), "the whole pipe");
        assert!(!g.is_external(7) && !g.is_external(8) && !g.is_external(100), "no other");
        assert!(g.io_end(5).unwrap().external && !g.io_end(7).unwrap().external);
        g.note_read(5, 300_000).unwrap();
        g.note_write(6, 10).unwrap();
        assert!(g.pipe_state(5).unwrap_err().contains("a child holds"));
        assert!(g.clone().is_external(6), "a checkpoint keeps the mark");
        assert_eq!(g, g.clone());
        g.mark_external(100).unwrap();
    }

    // ---- M65: the TCP model ----

    use retrace_arch::{POLLHUP, POLLIN, POLLOUT};

    const L: u64 = 3;

    /// Two `sockaddr_in`s, as the host names a loopback connection's ends.
    fn addrs() -> ConnAddrs {
        let sa = |port: u16| { let mut v = vec![16, 2, (port >> 8) as u8, port as u8, 127, 0, 0, 1]; v.resize(16, 0); v };
        ConnAddrs { local: sa(5000), peer: sa(50321) }
    }

    /// Listener on fd 3, client 4 connected, server 6 accepted.
    fn conn() -> GuestKqueues {
        let mut g = GuestKqueues::default();
        let l = g.tcp_listen(L, vec![1, 2, 3], 128).unwrap();
        g.tcp_connect_in(4, l).unwrap();
        g.tcp_accept_in(L, 6).unwrap();
        g
    }
    fn rd(g: &GuestKqueues, fd: u64) -> Option<(u16, i64)> { g.ready_filter(fd, EVFILT_READ).unwrap() }
    fn wr(g: &GuestKqueues, fd: u64) -> Option<(u16, i64)> { g.ready_filter(fd, EVFILT_WRITE).unwrap() }
    fn poll(g: &GuestKqueues, fd: u64) -> [u16; 3] {
        [POLLIN | POLLOUT, POLLIN, POLLOUT].map(|ev| g.poll_ready(fd, ev).unwrap())
    }

    #[test]
    fn a_connect_queues_a_pending_end_and_accept_takes_it_in_order() {
        let mut g = GuestKqueues::default();
        let l = g.tcp_listen(L, vec![], 5).unwrap();
        assert_eq!(g.listener_of(L), Some(l));
        g.tcp_connect_in(4, l).unwrap();
        g.tcp_connect_in(5, l).unwrap();
        assert_eq!(g.tcp_pending(l), 2);
        let end = g.tcp_accept_in(L, 6).unwrap();
        assert_eq!(g.tcp_pending(l), 1);
        assert_eq!(g.end_id(6), Some(end));
        g.note_write(4, 7).unwrap();
        assert_eq!(g.io_end(6).unwrap().unread, Some(7));
        assert_eq!(g.io_end(6).unwrap().capacity, TCP_CAPACITY);
        // The second accept is the end paired with fd 5.
        g.tcp_accept_in(L, 7).unwrap();
        g.note_write(5, 2).unwrap();
        assert_eq!(g.io_end(7).unwrap().unread, Some(2));
        assert!(g.tcp_accept_in(L, 8).is_err());
        // A second listen keeps the id and updates the address and backlog.
        assert_eq!(g.tcp_listen(L, vec![9], 3).unwrap(), l);
        assert_eq!((g.listener_addr(l), g.tcp_backlog(l)), (Some(&[9u8][..]), Some(3)));
        // Wrong kinds are errors, not panics.
        assert!(g.tcp_listen(6, vec![], 1).is_err());
        assert!(g.tcp_accept_in(6, 9).is_err());
    }

    #[test]
    fn a_listener_is_read_ready_with_its_pending_count() {
        let mut g = GuestKqueues::default();
        let l = g.tcp_listen(L, vec![], 128).unwrap();
        assert_eq!(rd(&g, L), None);
        g.tcp_connect_in(4, l).unwrap();
        g.tcp_connect_in(5, l).unwrap();
        assert_eq!(rd(&g, L), Some((0, 2)));
        assert_eq!(wr(&g, L), None);
        g.tcp_accept_in(L, 6).unwrap();
        assert_eq!(rd(&g, L), Some((0, 1)));
        // Admitted to a kqueue for both filters; READ becomes active.
        g.create(20).unwrap();
        g.apply(20, &[ch(L, EVFILT_READ, EV_ADD, 0, 0, 0), ch(L, EVFILT_WRITE, EV_ADD, 0, 0, 0)]).unwrap();
        let ev = g.take_events(20, 8).unwrap();
        assert_eq!(ev.len(), 1);
        assert_eq!((ev[0].filter, ev[0].flags, ev[0].data), (EVFILT_READ, EV_ADD, 1));
        // M66: a connection to another program is admitted as a mirrored knote, and the model never holds it ready: its readiness is
        // the host's (`Box_::guest_kevent` merges it in on both sides). Record repeats the change on the host kqueue.
        g.tcp_accept_outside(L, 9, &addrs()).unwrap();
        assert!(g.is_outside(9));
        assert!(!g.has_mirrored(20) || g.mirrored_knotes(20).iter().all(|&(i, _, _)| i == L), "only the listener's knotes so far");
        let a = g.apply_room(20, &[ch(9, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0x99)], &[true], 4).unwrap();
        assert_eq!(a.mirror.len(), 1, "the change is one record repeats on the host");
        assert_eq!((a.mirror[0].ident, a.mirror[0].filter), (9, EVFILT_READ));
        assert!(g.knote(20, 9, EVFILT_READ).unwrap().mirrored());
        assert!(g.take_events(20, 8).unwrap().iter().all(|e| e.ident != 9), "the model holds no event for an outside end");
        // A WRITE knote on it is admitted too, and a one-shot one (carried to the host with the guest's flags).
        g.apply(20, &[ch(9, EVFILT_WRITE, EV_ADD | EV_ONESHOT, 0, 0, 0)]).unwrap();
        assert_eq!(g.mirrored_knotes(20).len(), 4, "the listener's two and the outside end's two");
        // The listener is mirrored, so a kqueue holding it has a mirrored knote.
        assert!(g.has_mirrored(20));
    }

    /// M66 (R-a3-sleep): a program holds a connection to another program from the accept (or connect) that made it until its last
    /// descriptor for it closes, and a listener nothing in the program connected to from `listen` until its last close; a listener its own
    /// client connected to, and an end of an in-program connection, are the program's own.
    #[test]
    fn a_program_holds_an_outside_connection_while_an_outside_end_or_a_listener_for_others_is_open() {
        let mut g = GuestKqueues::default();
        assert!(!g.holds_outside_connection(), "nothing open");
        g.tcp_listen(L, vec![], 128).unwrap();
        assert!(g.holds_outside_connection(), "a listener nothing in the program connected to");
        let l = g.listener_of(L).unwrap();
        g.tcp_connect_in(4, l).unwrap();
        assert!(!g.holds_outside_connection(), "a listener that serves the program's own client is the program's own");
        g.tcp_accept_outside(L, 9, &addrs()).unwrap();
        assert!(g.holds_outside_connection(), "an end that is connected to another program");
        g.close(L).unwrap();
        assert!(g.holds_outside_connection(), "the listener is gone and the outside end is not");
        g.close(9).unwrap();
        assert!(!g.holds_outside_connection(), "an end of an in-program connection is neither");
    }

    /// M66: `EV_ONESHOT` is a wall on a listener's filter, whatever its clients, and still admitted on a connection to another program.
    #[test]
    fn a_one_shot_on_a_listener_is_refused_by_value_and_on_an_outside_end_admitted() {
        let mut g = GuestKqueues::default();
        g.tcp_listen(L, vec![], 128).unwrap();
        g.create(20).unwrap();
        for flags in [EV_ADD | EV_ONESHOT, EV_ADD | EV_CLEAR | EV_ONESHOT] {
            let e = g.apply(20, &[ch(L, EVFILT_READ, flags, 0, 0, 0)]).unwrap_err().unmark();
            assert!(e.ends_with("EV_ONESHOT on a listening socket's filter is not modelled"), "{e}");
        }
        assert!(g.knote(20, L, EVFILT_READ).is_none(), "a refused add registers nothing");
        g.tcp_accept_outside(L, 9, &addrs()).unwrap();
        g.apply(20, &[ch(9, EVFILT_READ, EV_ADD | EV_ONESHOT, 0, 0, 0)]).unwrap();
        assert!(g.knote(20, 9, EVFILT_READ).unwrap().mirrored());
    }

    /// M66: the host's events for a kqueue's mirrored knotes are checked against the model, then merged after its own events under the
    /// guest's own descriptor and `udata`; a listener's joins the model's event for it, and a one-shot knote is dropped on delivery.
    #[test]
    fn host_events_merge_after_the_models_own_and_are_checked_first() {
        let mut g = GuestKqueues::default();
        let l = g.tcp_listen(L, vec![], 128).unwrap();
        g.tcp_connect_in(4, l).unwrap();
        g.create(20).unwrap();
        g.apply(20, &[ch(L, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0x11)]).unwrap();
        g.tcp_accept_outside(L, 9, &addrs()).unwrap();
        g.apply(20, &[ch(9, EVFILT_READ, EV_ADD | EV_ONESHOT, 0, 0, 0x22)]).unwrap();
        let hk = |fd: u64, data: i64| HostKevent { fd, filter: EVFILT_READ, flags: EV_ADD, fflags: 0, data };
        // The model's event for the listener (one in-program connection) and the host's part for it join into one event, count added.
        let model = g.take_events(20, 8).unwrap();
        assert_eq!(model.len(), 1);
        let ids: Vec<(u64, i16)> = model.iter().map(|e| (e.ident, e.filter)).collect();
        assert_eq!(g.plan_host(20, &ids, &[hk(L, 2), hk(9, 5)], 2), Ok(1), "the listener's joins, the outside end takes the second slot");
        assert!(g.plan_host(20, &ids, &[hk(L, 2), hk(9, 5)], 1).is_err(), "one slot is not room for both");
        assert!(g.plan_host(20, &ids, &[hk(77, 1)], 8).is_err(), "no knote for fd 77");
        assert!(g.plan_host(20, &ids, &[hk(9, 1), hk(9, 2)], 8).is_err(), "twice");
        let evs = g.merge_host(20, model, &[hk(L, 2), hk(9, 5)], 2).unwrap();
        assert_eq!(evs.len(), 2);
        assert_eq!((evs[0].ident, evs[0].data, evs[0].udata), (L, 1 + 2, 0x11), "the in-program count and the host's part");
        assert_eq!((evs[1].ident, evs[1].data, evs[1].udata), (9, 5, 0x22), "the host's data, the knote's udata");
        assert!(g.knote(20, 9, EVFILT_READ).is_none(), "a delivered one-shot knote is gone, as the host's is");
        assert!(g.knote(20, L, EVFILT_READ).is_some());
    }

    /// M66 (Ruling R-BW1): `tcp_write_resets` is `note_write`'s own reset rule, asked before the write: the record-side host
    /// write tolerates a host reset exactly when this holds, and `note_write` resets the writer exactly when it held.
    #[test]
    fn a_write_resets_its_writer_when_its_peer_shut_its_read_side_or_is_gone() {
        let mut g = conn();
        assert!(!g.tcp_write_resets(4), "a peer that still reads takes the bytes");
        assert!(!g.tcp_write_resets(99), "not an end");
        g.note_shutdown(6, 0).unwrap();
        assert!(g.tcp_write_resets(4), "the peer shut its read side");
        assert!(!g.tcp_write_resets(6), "the end that shut its read side is not the one a write resets");
        g.note_write(4, 1).unwrap();
        assert!(g.tcp_reset(4) && !g.tcp_write_resets(4), "once reset, a write has nothing left to reset");
        let mut g = conn();
        g.close(6).unwrap();
        assert!(g.tcp_write_resets(4), "the peer is gone");
        g.note_write(4, 0).unwrap();
        assert!(!g.tcp_reset(4), "a write of no bytes resets nothing");
        g.note_write(4, 1).unwrap();
        assert!(g.tcp_reset(4) && !g.tcp_write_resets(4));
        // Whatever the rule says before a write is what the write does: a peer that reads is never reset by one.
        let mut g = conn();
        assert!(!g.tcp_write_resets(4));
        g.note_write(4, 5).unwrap();
        assert!(!g.tcp_reset(4));
    }

    #[test]
    fn shutdown_wr_gives_the_peer_end_of_file() {
        let mut g = conn();
        g.note_shutdown(4, 1).unwrap();
        assert_eq!(rd(&g, 6), Some((EV_EOF, 0)));
        assert_eq!(wr(&g, 6).map(|x| x.0), Some(0));
        // The shut end itself: WRITE with EOF, READ not ready, and it can still read what 6 writes.
        assert_eq!(wr(&g, 4).map(|x| x.0), Some(EV_EOF));
        assert_eq!(rd(&g, 4), None);
        g.note_write(6, 4).unwrap();
        assert_eq!(rd(&g, 4), Some((0, 4)));
        g.note_read(4, 4).unwrap();
        assert_eq!(rd(&g, 4), None);
    }

    #[test]
    fn a_refused_end_is_ready_both_ways_with_eof() {
        let mut g = GuestKqueues::default();
        g.tcp_refused(4).unwrap();
        assert_eq!(rd(&g, 4), Some((EV_EOF, 0)));
        assert_eq!(wr(&g, 4), Some((EV_EOF, TCP_LOWAT as i64)));
        assert_eq!(g.take_error(4), Some(61));
        assert_eq!(g.take_error(4), None);
        // End of file stays after the error is taken.
        assert_eq!(rd(&g, 4), Some((EV_EOF, 0)));
        g.close(4).unwrap();
        assert_eq!(g.sock_state(4), None);
        assert!(g.socks.ends.is_empty());
    }

    #[test]
    fn tcp_capacity_and_lowat_gate_write_readiness() {
        let mut g = conn();
        assert_eq!(wr(&g, 4), Some((0, TCP_CAPACITY as i64)));
        g.note_write(4, TCP_CAPACITY - TCP_LOWAT + 1).unwrap();
        assert_eq!(wr(&g, 4), None);
        assert_eq!(poll(&g, 4), [0, 0, 0]);
        g.note_read(6, 1).unwrap();
        assert_eq!(wr(&g, 4), Some((0, TCP_LOWAT as i64)));
    }

    #[test]
    fn closing_a_listener_drops_its_pending_ends() {
        let mut g = GuestKqueues::default();
        let l = g.tcp_listen(L, vec![], 128).unwrap();
        g.tcp_connect_in(4, l).unwrap();
        assert_eq!(rd(&g, 4), None);
        g.close(L).unwrap();
        assert_eq!(g.listener_of(L), None);
        assert_eq!(rd(&g, 4), Some((EV_EOF, 0)));
        assert_eq!(g.take_error(4), Some(54), "the kernel resets a connection its listener never accepted");
        g.close(4).unwrap();
        assert!(g.socks.ends.is_empty());
        // A client that wrote before the drop is reset.
        let l = g.tcp_listen(L, vec![], 128).unwrap();
        g.tcp_connect_in(4, l).unwrap();
        g.note_write(4, 3).unwrap();
        g.close(L).unwrap();
        assert_eq!(g.take_error(4), Some(54), "the client wrote and the server end held it: reset");
    }

    #[test]
    fn a_stream_has_a_key_and_an_offset_for_each_kind_of_end() {
        let mut g = GuestKqueues::default();
        // A pipe: both ends are the one stream, and its offsets are what was written and read.
        g.pipe(3, 4).unwrap();
        g.note_write(4, 5).unwrap();
        g.note_read(3, 2).unwrap();
        let pipe = g.stream_key(4, true).unwrap();
        assert!(matches!(pipe, StreamKey::Pipe(_)));
        assert_eq!(g.stream_key(3, false), Some(pipe));
        assert_eq!((g.stream_offset(4, true), g.stream_offset(3, false)), (5, 2));
        // A socket pair: a read's key is its peer's writer key, and each direction counts on its own.
        g.socket_pair(5, 6).unwrap();
        g.note_write(5, 3).unwrap();
        g.note_write(6, 7).unwrap();
        g.note_read(6, 3).unwrap();
        let (a, b) = (g.stream_key(5, true).unwrap(), g.stream_key(6, true).unwrap());
        assert_ne!(a, b);
        assert_eq!((g.stream_key(6, false), g.stream_key(5, false)), (Some(a), Some(b)));
        assert_eq!((g.stream_offset(5, true), g.stream_offset(6, false), g.stream_offset(6, true), g.stream_offset(5, false)), (3, 3, 7, 0));
        // A descriptor that is no stream has no key and no op; a pipe a child holds is a stream with no key.
        assert!(!g.is_stream_fd(9) && g.stream_key(9, true).is_none());
        assert!(g.is_stream_fd(3));
        g.mark_external(3).unwrap();
        assert!(g.is_stream_fd(3) && g.stream_key(3, false).is_none() && g.stream_key(4, true).is_none());
    }

    #[test]
    fn sent_and_recvd_follow_returns() {
        let mut g = conn();
        g.note_write(4, 3).unwrap();
        g.note_write(4, 5).unwrap();
        g.note_read(6, 6).unwrap();
        let (c, s) = (g.end_id(4).unwrap(), g.end_id(6).unwrap());
        assert_eq!(g.stream_pos(c).unwrap().0, 8);
        assert_eq!(g.stream_pos(s).unwrap().1, 6);
        assert_eq!(g.peer_end(c), Some(s));
    }

    #[test]
    fn a_listener_keeps_its_flags_and_accept_copies_them() {
        let mut g = GuestKqueues::default();
        g.note_socket(L, 2, 1);
        g.set_nonblock(L, true);
        g.set_nosigpipe(L, true);
        let l = g.tcp_listen(L, vec![], 128).unwrap();
        g.tcp_connect_in(4, l).unwrap();
        g.tcp_accept_in(L, 6).unwrap();
        let e = g.io_end(6).unwrap();
        assert!(e.nonblock && e.nosigpipe && e.tcp);
        let c = g.io_end(4).unwrap();
        assert!(!c.nonblock && !c.nosigpipe, "the connecting end is unaffected");
        g.set_nonblock(L, false);
        g.tcp_accept_outside(L, 7, &addrs()).unwrap();
        assert!(g.is_outside(7));
        g.dup(L, 8).unwrap();
        g.close(L).unwrap();
        assert_eq!(g.listener_of(8), Some(l));
        g.close(8).unwrap();
        assert_eq!(g.listener_of(8), None);
    }

    #[test]
    fn a_close_with_unread_data_resets_and_without_is_a_fin() {
        // FIN: nothing unread at the closer.
        let mut g = conn();
        g.close(4).unwrap();
        assert_eq!(rd(&g, 6), Some((EV_EOF, 0)));
        assert_eq!(g.take_error(6), None);
        // The survivor's write is answered with a reset: error 54, WRITE with EOF.
        g.note_write(6, 5).unwrap();
        assert_eq!(wr(&g, 6), Some((EV_EOF, TCP_CAPACITY as i64 - 5)));
        assert_eq!(g.take_error(6), Some(54));
        assert_eq!(g.take_error(6), None);
        assert_eq!(rd(&g, 6), Some((EV_EOF, 0)));
        // RST: the closer held unread bytes.
        let mut g = conn();
        g.note_write(6, 5).unwrap();
        g.close(4).unwrap();
        assert_eq!(g.take_error(6), Some(54));
        assert_eq!(wr(&g, 6), Some((EV_EOF, TCP_CAPACITY as i64)));
        // The error shows as fflags on both filters with EOF, once.
        let mut g = conn();
        g.note_write(6, 5).unwrap();
        g.close(4).unwrap();
        g.create(20).unwrap();
        g.apply(20, &[ch(6, EVFILT_READ, EV_ADD, 0, 0, 0), ch(6, EVFILT_WRITE, EV_ADD, 0, 0, 0)]).unwrap();
        let ev = g.take_events(20, 8).unwrap();
        assert_eq!(ev.iter().map(|e| (e.filter, e.flags, e.fflags)).collect::<Vec<_>>(),
                   vec![(EVFILT_READ, EV_ADD | EV_EOF, 54), (EVFILT_WRITE, EV_ADD | EV_EOF, 54)]);
        assert_eq!(g.take_error(6), Some(54));
        let ev = g.take_events(20, 8).unwrap();
        assert!(ev.iter().all(|e| e.fflags == 0 && e.flags & EV_EOF != 0));
    }

    /// Task 10c (measured, macOS 27.2): an end discards the bytes it held at its own `shutdown(SHUT_RD)` or
    /// `SHUT_RDWR`, so it closes with a FIN and its peer is not reset. `SHUT_WR` discards nothing.
    #[test]
    fn an_end_that_shuts_its_read_side_discards_what_it_held_and_closes_with_a_fin() {
        for how in [0, 2] {
            let mut g = conn();
            g.note_write(4, 5).unwrap();
            assert_eq!(g.io_end(6).unwrap().unread, Some(5));
            g.note_shutdown(6, how).unwrap();
            assert_eq!(g.io_end(6).unwrap().unread, Some(0), "how {how}: the held bytes are gone");
            // Native (kqshut probe): its READ filter reports EV_EOF with data 0, and a POLLIN poll IN|HUP.
            assert_eq!(rd(&g, 6), Some((EV_EOF, 0)), "how {how}");
            assert_eq!(g.poll_ready(6, POLLIN).unwrap(), POLLIN | POLLHUP, "how {how}");
            g.close(6).unwrap();
            assert!(!g.tcp_reset(4), "how {how}: a FIN, not a reset");
            assert_eq!(g.take_error(4), None);
            assert_eq!(rd(&g, 4), Some((EV_EOF, 0)));
            // The survivor's POLLOUT-only poll shows no hang-up.
            assert_eq!(poll(&g, 4)[2], POLLOUT, "how {how}");
        }
        // SHUT_WR keeps what the end held: closing it afterwards is the reset.
        let mut g = conn();
        g.note_write(4, 5).unwrap();
        g.note_shutdown(6, 1).unwrap();
        assert_eq!(g.io_end(6).unwrap().unread, Some(5));
        g.close(6).unwrap();
        assert!(g.tcp_reset(4));
        // A count the model lost stays lost.
        let mut g = conn();
        g.note_write(4, 5).unwrap();
        g.note_read(6, 9).unwrap();
        assert_eq!(g.io_end(6).unwrap().unread, None);
        g.note_shutdown(6, 0).unwrap();
        assert_eq!(g.io_end(6).unwrap().unread, None);
    }

    /// Task 10c (measured, `shutrd3.c`): a write that reaches an end which shut its read side, still open,
    /// resets the writer (its read is `ECONNRESET` once, its write `EPIPE`) exactly as a write to a closed peer
    /// does, with the same knote activations. The write counts, and the peer keeps nothing and stays open.
    #[test]
    fn a_write_to_an_end_that_shut_its_read_side_resets_the_writer_while_it_stays_open() {
        for held in [0, 5] {
            let mut g = conn();
            if held > 0 { g.note_write(4, held).unwrap(); }
            g.note_shutdown(6, 0).unwrap();
            g.note_write(4, 5).unwrap();
            assert!(g.tcp_reset(4), "held {held}");
            assert_eq!(poll(&g, 4), [POLLIN | POLLHUP, POLLIN | POLLHUP, POLLHUP], "held {held}");
            assert_eq!(g.take_error(4), Some(54));
            assert_eq!(g.take_error(4), None);
            assert_eq!(g.io_end(6).unwrap().unread, Some(0), "the bytes are discarded");
            assert!(g.sock_state(6).is_some_and(|st| st.peer_open), "the end that shut its read side is still open");
            assert_eq!(g.io_end(4).unwrap().held, Some(0));
        }
        // A write of no bytes resets nothing.
        let mut g = conn();
        g.note_shutdown(6, 0).unwrap();
        g.note_write(4, 0).unwrap();
        assert!(!g.tcp_reset(4));
        // The writer's knotes are queued as for a write to a closed peer.
        let events = |closed: bool| {
            let mut g = conn();
            g.create(20).unwrap();
            g.apply(20, &[ch(4, EVFILT_READ, EV_ADD | EV_CLEAR, 0, 0, 0), ch(4, EVFILT_WRITE, EV_ADD | EV_CLEAR, 0, 0, 0)]).unwrap();
            g.take_events(20, 8).unwrap();
            if closed { g.close(6).unwrap() } else { g.note_shutdown(6, 0).unwrap() }
            g.take_events(20, 8).unwrap();
            g.note_write(4, 5).unwrap();
            g.take_events(20, 8).unwrap()
        };
        let (shut, closed) = (events(false), events(true));
        assert!(shut.iter().any(|e| e.filter == EVFILT_READ && e.flags & EV_EOF != 0 && e.fflags == 54), "{shut:?}");
        // The same events, compared by ident, filter, flags and fflags. Their `data` is not compared: natively the writer's
        // WRITE `data` falls by the bytes written in both cases (146988 -> 146983, a kevent probe on macOS 27.2), while this
        // model charges the late write to a closed peer's unread count (262144 -> 262139) and discards it for a peer that
        // shut its read side (262144 stays). The model's capacity is its own, so native's absolute numbers differ anyway;
        // only a WRITE `data` read on a reset writer shows the difference, and the model is left as it is.
        let shape = |v: &[Kevent]| v.iter().map(|e| (e.ident, e.filter, e.flags, e.fflags)).collect::<Vec<_>>();
        assert_eq!(shape(&shut), shape(&closed));
    }

    /// R-T4-poll: T0-events' TCP rows, `[IN|OUT, IN, OUT]`.
    #[test]
    fn tcp_poll_follows_the_events_table() {
        const I: u16 = POLLIN;
        const O: u16 = POLLOUT;
        const H: u16 = POLLHUP;
        // fresh, either end
        let g = conn();
        assert_eq!(poll(&g, 4), [O, 0, O]);
        assert_eq!(poll(&g, 6), [O, 0, O]);
        // unread
        let mut g = conn();
        g.note_write(4, 5).unwrap();
        assert_eq!(poll(&g, 6), [I | O, I, O]);
        assert_eq!(poll(&g, 4), [O, 0, O]);
        // peer SHUT_WR, survivor; own SHUT_WR
        let mut g = conn();
        g.note_shutdown(4, 1).unwrap();
        assert_eq!(poll(&g, 6), [I | H, I | H, O]);
        assert_eq!(poll(&g, 4), [H, 0, H]);
        // own SHUT_RD
        let mut g = conn();
        g.note_shutdown(6, 0).unwrap();
        assert_eq!(poll(&g, 6), [I | H, I | H, O]);
        // peer closed, nothing unread; peer wrote 5 then closed
        let mut g = conn();
        g.note_write(4, 5).unwrap();
        g.close(4).unwrap();
        assert_eq!(poll(&g, 6), [I | H, I | H, O]);
        // RST
        let mut g = conn();
        g.note_write(6, 1).unwrap();
        g.close(4).unwrap();
        assert_eq!(poll(&g, 6), [I | H, I | H, H]);
        assert_eq!(g.take_error(6), Some(54));
        assert_eq!(poll(&g, 6), [I | H, I | H, H]);
        // the survivor writes to a FIN-closed peer
        let mut g = conn();
        g.close(4).unwrap();
        g.note_write(6, 5).unwrap();
        assert_eq!(poll(&g, 6), [I | H, I | H, H]);
        // refused
        let mut g = GuestKqueues::default();
        g.tcp_refused(4).unwrap();
        assert_eq!(poll(&g, 4), [I | H, I | H, H]);
        g.take_error(4);
        assert_eq!(poll(&g, 4), [I | H, I | H, H]);
        // listener with 0, 1 and 2 pending
        let mut g = GuestKqueues::default();
        let l = g.tcp_listen(L, vec![], 128).unwrap();
        assert_eq!(poll(&g, L), [0, 0, 0]);
        g.tcp_connect_in(4, l).unwrap();
        assert_eq!(poll(&g, L), [I, I, 0]);
        g.tcp_connect_in(5, l).unwrap();
        assert_eq!(poll(&g, L), [I, I, 0]);
        // select's sets are the filters firing.
        let st = g.pipe_state(L).unwrap();
        assert!(st.readable && !st.writable);
        let g = conn();
        let st = g.pipe_state(4).unwrap();
        assert!(!st.readable && st.writable && !st.other_closed);
    }

    /// M66: an end that is another program's keeps its addresses and counts each direction from the returns of its calls, so a read's
    /// key and offset name where in what the other program sent its first byte is, and a send's name where it began.
    #[test]
    fn an_outside_connection_holds_its_addresses_and_counts_each_direction() {
        let mut g = GuestKqueues::default();
        g.note_socket(5, 2, 1);
        let c = addrs();
        g.tcp_outside(5, &c).unwrap();
        assert_eq!(g.outside_conn(5), Some(&c));
        assert_eq!(g.outside_conn(6), None, "no other descriptor has one");
        let (r, w) = (g.stream_key(5, false).unwrap(), g.stream_key(5, true).unwrap());
        let StreamKey::Outside { id, write: false } = r else { panic!("{r:?}") };
        assert_eq!(w, StreamKey::Outside { id, write: true }, "one connection, two directions");
        assert!(g.is_stream_fd(5));
        assert_eq!((g.stream_offset(5, false), g.stream_offset(5, true)), (0, 0));
        g.note_read(5, 3).unwrap();
        g.note_read(5, 4).unwrap();
        g.note_write(5, 9).unwrap();
        assert_eq!((g.stream_offset(5, false), g.stream_offset(5, true)), (7, 9));
        // A dup is the same open file, so its calls move the same counts; another connection counts for itself.
        g.dup(5, 6).unwrap();
        g.note_read(6, 1).unwrap();
        assert_eq!((g.stream_offset(5, false), g.stream_offset(6, false)), (8, 8));
        assert_eq!(g.outside_conn(6), Some(&c));
        assert_eq!(g.stream_key(6, true), Some(w));
        g.note_socket(7, 2, 1);
        g.tcp_outside(7, &addrs()).unwrap();
        g.note_read(7, 2).unwrap();
        assert_eq!((g.stream_offset(7, false), g.stream_offset(5, false)), (2, 8));
        assert_ne!(g.stream_key(7, false), Some(r), "another open file, another key");
        // An accepted connection holds its note's addresses too.
        g.tcp_listen(L, vec![], 128).unwrap();
        let accepted = ConnAddrs { local: addrs().peer, peer: addrs().local };
        g.tcp_accept_outside(L, 8, &accepted).unwrap();
        assert_eq!(g.outside_conn(8), Some(&accepted));
        // Counts go with the file: closed every descriptor, it is gone, and a new connection on the number starts at 0.
        g.close(5).unwrap();
        g.close(6).unwrap();
        assert_eq!(g.outside_conn(5), None);
        g.note_socket(5, 2, 1);
        g.tcp_outside(5, &c).unwrap();
        assert_eq!(g.stream_offset(5, false), 0);
    }

    /// M66: what the program read from a pipe a child holds is counted too, so the offset a read reports is the byte's place in what the
    /// child wrote; the unread count is not kept, as a child writes it.
    #[test]
    fn a_pipe_a_child_holds_counts_what_the_program_read() {
        let mut g = GuestKqueues::default();
        g.pipe(3, 4).unwrap();
        g.note_read(3, 2).unwrap();
        g.mark_external(3).unwrap();
        assert_eq!(g.stream_key(3, false), None);
        g.note_read(3, 5).unwrap();
        assert_eq!(g.stream_offset(3, false), 7, "the read before the child and the one after");
    }

    #[test]
    fn a_connection_outside_the_program_is_not_a_pipe() {
        let mut g = GuestKqueues::default();
        g.tcp_outside(5, &addrs()).unwrap();
        assert!(g.is_outside(5));
        assert_eq!(g.kind_of(5), FdKind::Outside(0));
        assert!(g.io_end(5).is_none());
        assert!(g.pipe_state(5).is_err());
        assert!(g.tcp_outside(5, &addrs()).is_err());
        g.dup(5, 6).unwrap();
        g.close(5).unwrap();
        assert!(g.is_outside(6));
        g.close(6).unwrap();
        assert!(!g.is_outside(6));
        assert!(g.note_shutdown(6, 1).is_err() || !g.is_outside(6));
    }

    /// M66 (D5): the descriptors of a poll or select call that the host answers are the connections to other programs, the pipe ends a
    /// child holds and the listeners, each once, in the order the call names them, with the events asked of each (a poll array's entries
    /// for one descriptor add theirs; a select asks `POLLIN` of its read set and `POLLOUT` of its write set). The model's own ends are not
    /// among them, and nor is a negative or unknown descriptor.
    #[test]
    fn a_poll_set_names_the_descriptors_the_host_answers_once_each_in_call_order() {
        let mut g = GuestKqueues::default();
        g.pipe(5, 6).unwrap();
        g.tcp_listen(L, vec![], 128).unwrap();
        g.tcp_accept_outside(L, 9, &addrs()).unwrap();
        g.pipe(10, 11).unwrap();
        g.mark_external(10).unwrap();
        let entry = |fd: i32, ev: u16| { let mut e = fd.to_le_bytes().to_vec(); e.extend(ev.to_le_bytes()); e.extend([0, 0]); e };
        let raw = [entry(9, POLLIN), entry(5, POLLIN), entry(-1, POLLIN), entry(L as i32, POLLIN), entry(9, POLLOUT), entry(10, POLLIN), entry(77, POLLIN)].concat();
        let w = PollWait::Poll { va: 0, raw };
        assert_eq!(g.poll_host_members(&w, |_| false), vec![(9, 0x5), (L, 0x1), (10, 0x1)], "the outside end once with both events, the listener, the child's pipe");
        let set = |fds: &[usize]| { let mut s = vec![0u8; 4]; for &f in fds { s[f / 8] |= 1 << (f % 8); } s };
        let sel = PollWait::Select { nfds: 12, vas: [0; 3], rset: set(&[5, 9, 10]), wset: set(&[9, 11]), pselect: false };
        // The pipe's other end (11) is external too: it asks for a write.
        assert_eq!(g.poll_host_members(&sel, |_| false), vec![(9, 0x5), (10, 0x1), (11, 0x4)]);
        assert!(g.is_host_only(9) && g.is_host_only(10) && !g.is_host_only(L) && !g.is_host_only(5), "a listener has a model part too");
        assert!(g.is_socket(9) && g.is_socket(L) && !g.is_socket(10) && !g.is_socket(5), "a child's pipe end is not a socket");
    }

    /// M66 (R-FR-I1): an open descriptor the model holds nothing for (a console, a file, an inherited pipe) is a host member in a call that
    /// holds another host member, in the order the call names it; in a call that holds none it is not, and the call stays the model's. A
    /// descriptor that is not open (it answers `POLLNVAL`) and a guest kqueue are never one.
    #[test]
    fn an_open_descriptor_the_model_has_nothing_for_is_a_host_member_only_beside_another() {
        let mut g = GuestKqueues::default();
        g.pipe(5, 6).unwrap();
        g.tcp_listen(12, vec![], 128).unwrap();
        g.tcp_accept_outside(12, 9, &addrs()).unwrap();
        g.create(13).unwrap();
        // 0 is the console, 40 a file, 9 the outside end, 12 a listener, 13 the kqueue; 41 is not open.
        let open = |fd: u64| matches!(fd, 0 | 5 | 6 | 9 | 12 | 13 | 40);
        let entry = |fd: i32, ev: u16| { let mut e = fd.to_le_bytes().to_vec(); e.extend(ev.to_le_bytes()); e.extend([0, 0]); e };
        let poll = |es: &[(i32, u16)]| PollWait::Poll { va: 0, raw: es.iter().flat_map(|&(f, e)| entry(f, e)).collect() };
        assert_eq!(g.poll_host_members(&poll(&[(0, POLLIN), (9, POLLIN), (40, POLLOUT)]), open), vec![(0, 0x1), (9, 0x1), (40, 0x4)],
            "the console and the file join the outside end, in the call's order");
        assert_eq!(g.poll_host_members(&poll(&[(0, POLLIN), (5, POLLIN), (40, POLLIN)]), open), vec![], "a set with no host member keeps the model's answer");
        assert_eq!(g.poll_host_members(&poll(&[(0, POLLIN), (12, POLLIN)]), open).first(), Some(&(0, 0x1)), "a listener is a host member too");
        assert_eq!(g.poll_host_members(&poll(&[(41, POLLIN), (9, POLLIN), (13, POLLIN), (-1, POLLIN)]), open), vec![(9, 0x1)],
            "a closed descriptor, a kqueue and a negative one are none");
        let set = |fds: &[usize]| { let mut s = vec![0u8; 8]; for &f in fds { s[f / 8] |= 1 << (f % 8); } s };
        let sel = PollWait::Select { nfds: 41, vas: [0; 3], rset: set(&[0, 9, 40]), wset: set(&[40]), pselect: false };
        assert_eq!(g.poll_host_members(&sel, open), vec![(0, 0x1), (9, 0x1), (40, 0x5)]);
        let members = g.poll_host_members(&sel, open);
        assert!(g.answered_by_host_alone(0, &members) && g.answered_by_host_alone(40, &members) && g.answered_by_host_alone(9, &members));
        assert!(!g.answered_by_host_alone(5, &members) && !g.answered_by_host_alone(12, &members), "a pipe and a listener have a model part");
        assert!(!g.answered_by_host_alone(0, &[]), "a descriptor of a call with no host member is the model's to refuse");
    }
}
