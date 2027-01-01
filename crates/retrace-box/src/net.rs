//! M65 task 5a: loopback TCP, the record side. A program that is both the server and the client of a TCP
//! connection is modelled by `gkq`'s TCP model, which both sides keep from the calls' returns and the `NetNote`s
//! on their landmarks. This file is what only record can do, because only record has a host: it learns what
//! replay cannot recompute (a listener's address, a connect's verdict, which connection an accept took) and makes
//! the host agree with the model before a read. Everything here is record-only and guarded by `self.stall` (the
//! guard `sleep_real_time_for_jump` uses); replay never touches a host descriptor.
//!
//! - `net_note`: after a forwarded `listen`, `connect` or host `accept`, the note for the landmark;
//! - `accept_held`: an accept on a guest listener answered from the connections record already holds;
//! - `catch_up`: before a read, wait until the host holds what the model says the read will see;
//! - `backlog_wall`: a connect to a listener whose queue is full (both sides, a pure function of the model);
//! - `reap_held` / `net_after`: the record-only host descriptors follow the model's pending ends.
use super::*;
use retrace_trace::{AcceptFrom, ConnAddrs, ConnectVerdict, NetNote};
use std::collections::{BTreeMap, VecDeque};

/// How long a catch-up waits for the host to show what the model says is there before it calls it a bug.
pub const CATCH_UP_SECS: u64 = 10;
const PASS_MS: i32 = 10;
const AF_INET: u8 = 2;
const AF_INET6: u8 = 30;
const SOL_SOCKET: u64 = 0xffff;
const SO_RCVTIMEO: u64 = 0x1006;
const SO_SNDTIMEO: u64 = 0x1005;
const SO_ERROR: u64 = 0x1007;
/// `recv`'s `MSG_WAITALL`: wait for the whole length, or for the peer's close.
const MSG_WAITALL: u64 = 0x40;
/// `recv`'s `MSG_PEEK`: return the bytes without taking them.
const MSG_PEEK: u64 = 0x2;

/// Record-only: the host descriptors of connections record accepted ahead of the guest.
#[derive(Debug, Default)]
pub(crate) struct Held {
    /// Server end id (a pending end of the model) -> the host descriptor of its connection, and the peer address the host's own
    /// `accept` returned for it when record took it (0.5.1: a client that resets before the guest's accept takes away the host's
    /// `getpeername`, EINVAL, but natively the guest's accept still returns that address).
    held: BTreeMap<u64, (i32, Vec<u8>)>,
    /// Listener id -> connections taken from its host queue that belong to no in-program client.
    outside_held: BTreeMap<u64, VecDeque<HeldOutside>>,
    /// The connection `net_note` just matched, with its accepted address, until `net_after` learns the server end the model made for it.
    staged: Option<(i32, Vec<u8>)>,
    /// M66: the wake slots and what a park decision leaves for the arm that finishes the call (`outside.rs`).
    pub(crate) slots: outside::Slots,
    /// M66: what record keeps for the guest kqueues' mirrored knotes (`hostkq.rs`).
    pub(crate) hostkq: hostkq::HostKq,
}

impl Held {
    /// Does listener `id` hold a connection record took off its host queue for no in-program client?
    pub(crate) fn outside_held_for(&self, id: u64) -> bool { self.outside_held.get(&id).is_some_and(|q| !q.is_empty()) }
    /// M66: how many connections record holds for listener `id` that no in-program client made (see `outside_held_for`).
    pub(crate) fn outside_held_len(&self, id: u64) -> usize { self.outside_held.get(&id).map_or(0, VecDeque::len) }
}

/// M66: a connection record took from a guest listener's host queue that belongs to no in-program client, named when it was taken.
#[derive(Debug)]
pub(crate) struct HeldOutside {
    fd: i32,
    /// Its two addresses, as `conn_addrs` names them at that point (an empty `peer` if the peer had already reset).
    conn: ConnAddrs,
    /// The peer address the host's own `accept` returned for it, which a reset peer does not take away. It is what the guest's accept
    /// of this connection writes into its address buffer, as the kernel would.
    accepted: Vec<u8>,
}

/// M65 §3e: what the parked socket calls remember. Box state (`BoxState.sockpark`), rebuilt on both sides from
/// the guest's own calls. The only record of a park is its `NetNote::Parked` landmark, which carries no return.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SockPark {
    /// Bytes of a blocking write already moved to the peer while its thread was parked, by thread. Set when a piece
    /// is written, and cleared by the call's own landmark (`note_fd_effects`) or by its timeout.
    pub send_done: BTreeMap<usize, u64>,
    /// M66: bytes of a blocking `recv(MSG_WAITALL)` on another program's connection already taken while its thread was parked, by thread.
    /// Set when a piece is taken, and cleared by the call's own landmark (`note_fd_effects`) or by its timeout. The bytes are in the guest's
    /// buffer, put there by the park landmark that took them.
    pub recv_done: BTreeMap<usize, u64>,
    /// Per parked thread: the syscall number it re-issues, and for a send the room that wakes it.
    parked: BTreeMap<usize, (u64, u64)>,
}

impl SockPark {
    /// `tid`'s park is over (a wake made it runnable).
    pub(crate) fn forget(&mut self, tid: usize) { self.parked.remove(&tid); }
}

/// M65 5b: the model's answer for a write on an in-program TCP end (`Box_::tcp_write_plan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TcpWrite {
    /// Forward the call as it is.
    Plain,
    /// Answer `(ret, err)` without forwarding: `EAGAIN`.
    Answer(u64, bool),
    /// Write exactly this many bytes to the host: a short write by the model's room.
    Clip(u64),
}

/// What `accept_held` answers an accept with: `(ret, err, writes, note)`.
pub type HeldAccept = (u64, bool, Vec<Region>, NetNote);

/// A decoded sockaddr: port, address in IPv6 form (an IPv4 address is v4-mapped), and whether it was `AF_INET6`.
type Canon = (u16, [u8; 16], bool);

fn canon(sa: &[u8]) -> Option<Canon> {
    match *sa.get(1)? {
        AF_INET if sa.len() >= 8 => {
            let mut a = [0u8; 16];
            a[10] = 0xff;
            a[11] = 0xff;
            a[12..].copy_from_slice(&sa[4..8]);
            Some((u16::from_be_bytes([sa[2], sa[3]]), a, false))
        }
        AF_INET6 if sa.len() >= 24 => Some((u16::from_be_bytes([sa[2], sa[3]]), sa[8..24].try_into().ok()?, true)),
        _ => None,
    }
}

/// M66 (D8): a `sockaddr`'s port and address in IPv6 form, an IPv4 address v4-mapped, so that an address a dual-stack listener reports
/// (`::ffff:127.0.0.1`) and the one its client sees (`127.0.0.1`) compare equal. `None` for bytes that are no `AF_INET` or `AF_INET6` address
/// (an empty one included).
pub fn canon_addr(addr: &[u8]) -> Option<(u16, [u8; 16])> { canon(addr).map(|(port, a, _)| (port, a)) }

fn v4_of(a: &[u8; 16]) -> Option<[u8; 4]> {
    (a[..10] == [0u8; 10] && a[10] == 0xff && a[11] == 0xff).then(|| [a[12], a[13], a[14], a[15]])
}

/// A connect to a wildcard reaches loopback (T0-connect): `0.0.0.0` becomes `127.0.0.1` and `::` becomes `::1`.
fn reached(a: [u8; 16]) -> [u8; 16] {
    if a == [0u8; 16] { let mut l = [0u8; 16]; l[15] = 1; return l; }
    if v4_of(&a) == Some([0; 4]) { let mut l = a; l[12..].copy_from_slice(&[127, 0, 0, 1]); return l; }
    a
}

/// Loopback or a wildcard (which reaches loopback): decided from the address bytes alone.
fn static_local(a: [u8; 16]) -> bool {
    let a = reached(a);
    a == { let mut l = [0u8; 16]; l[15] = 1; l } || v4_of(&a).is_some_and(|v| v[0] == 127)
}

/// Can a connect to `target` (already `reached`) land on a listener bound to `listener`? The listener's bound
/// address is its family's wildcard or equals the target (T0-connect, and Task 5's brief).
fn compatible(listener: &Canon, target: [u8; 16]) -> bool {
    let (_, la, v6) = *listener;
    if !v6 { return if v4_of(&la) == Some([0; 4]) { v4_of(&target).is_some() } else { la == target }; }
    la == [0u8; 16] || la == target
}

/// Every address `getifaddrs` reports on this host, in IPv6 form.
fn host_addresses() -> Vec<[u8; 16]> {
    let mut out = vec![];
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut head) } != 0 { return out; }
    let mut p = head;
    while !p.is_null() {
        let ifa = unsafe { &*p };
        if !ifa.ifa_addr.is_null() {
            let sa = unsafe { &*ifa.ifa_addr };
            let len = sa.sa_len as usize;
            let bytes = unsafe { std::slice::from_raw_parts(ifa.ifa_addr as *const u8, len) };
            if let Some((_, a, _)) = canon(bytes) { out.push(a); }
        }
        p = ifa.ifa_next;
    }
    unsafe { libc::freeifaddrs(head) };
    out
}

/// The bytes of a `sockaddr_storage` the host filled in, `len` being what it reported.
fn sockaddr_bytes(ss: &libc::sockaddr_storage, len: libc::socklen_t) -> Vec<u8> {
    let sa_len = (ss.ss_len as usize).min(len as usize).min(std::mem::size_of_val(ss));
    // SAFETY: `ss` is a live `sockaddr_storage`, and `sa_len` is at most its size.
    unsafe { std::slice::from_raw_parts(ss as *const _ as *const u8, sa_len) }.to_vec()
}

/// The host's `getsockname` (or, with `peer`, `getpeername`) of `fd` as `sockaddr` bytes, or the errno it failed with.
fn host_name_errno(fd: i32, peer: bool) -> Result<Vec<u8>, i32> {
    let mut ss: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    let p = &mut ss as *mut _ as *mut libc::sockaddr;
    let rc = unsafe { if peer { libc::getpeername(fd, p, &mut len) } else { libc::getsockname(fd, p, &mut len) } };
    if rc != 0 { return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0)); }
    Ok(sockaddr_bytes(&ss, len))
}

fn host_name(fd: i32, peer: bool) -> Option<Vec<u8>> { host_name_errno(fd, peer).ok() }

/// M66 (D7), record-only: the two addresses of the outside connection host descriptor `h` holds, as the host's `getsockname` and
/// `getpeername` give them. `what` names the call.
///
/// A connection is named at the earliest point record has it (a forwarded accept or connect straight after the call, a connection
/// taken from a listener's queue as it is taken), because the host stops naming the peer once it resets: `getpeername` then fails
/// with EINVAL (measured on macOS 27.2, for accepted and queued sockets alike), and ENOTCONN and ECONNRESET are the same fact. That
/// is the program's peer having gone, not a failure of record, so the connection is recorded with an empty `peer`. `getsockname` keeps
/// answering, and any other error from either call is a bug.
fn conn_addrs(h: i32, what: &str) -> Result<ConnAddrs, String> {
    let local = host_name_errno(h, false)
        .map_err(|e| format!("{what}: the host's getsockname of the outside connection (host fd {h}) failed with errno {e}"))?;
    let peer = match host_name_errno(h, true) {
        Ok(p) => p,
        Err(libc::EINVAL | libc::ENOTCONN | libc::ECONNRESET) => Vec::new(),
        Err(e) => return Err(format!("{what}: the host's getpeername of the outside connection (host fd {h}) failed with errno {e}")),
    };
    Ok(ConnAddrs { local, peer })
}

/// Host milliseconds, rounded up, for `ticks` of the synthetic clock (`stall::TICKS_PER_SEC`), at most `i32::MAX` (`poll`'s
/// limit). Zero is zero: a deadline already past is only looked at.
pub(crate) fn ticks_to_ms(ticks: u64) -> i32 {
    (u128::from(ticks) * 1000).div_ceil(u128::from(stall::TICKS_PER_SEC)).min(i32::MAX as u128) as i32
}

fn host_poll(fd: i32, events: i16, ms: i32) -> i16 {
    let mut p = libc::pollfd { fd, events, revents: 0 };
    if unsafe { libc::poll(&mut p, 1, ms) } > 0 { p.revents } else { 0 }
}

/// Is host descriptor `h` ready for a call that waits for `events`? Any report counts (`POLLHUP`, `POLLERR` and `POLLNVAL`
/// too: the call then answers at once). A `recv(MSG_WAITALL)` of `waitall` bytes waits for all of them, so `POLLIN` with
/// fewer is not ready, unless the peer has closed (the host's `POLLHUP`, which it reports with the bytes still unread: the
/// call returns what is there).
pub(crate) fn host_ready(h: i32, events: i16, waitall: Option<u64>) -> bool {
    let r = host_poll(h, events, 0);
    if r == 0 { return false; }
    let Some(len) = waitall else { return true };
    if r & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 { return true; }
    let mut have: libc::c_int = 0;
    // SAFETY: `FIONREAD` stores one `c_int` through the pointer, which is retrace's own local.
    unsafe { libc::ioctl(h, libc::FIONREAD, &mut have) };
    have as u64 >= len
}

/// The bytes the host holds unread on `h` (`FIONREAD`).
fn host_unread(h: i32) -> u64 {
    let mut have: libc::c_int = 0;
    // SAFETY: `FIONREAD` stores one `c_int` through the pointer, which is retrace's own local.
    unsafe { libc::ioctl(h, libc::FIONREAD, &mut have) };
    have.max(0) as u64
}

/// The bytes the host holds unread on `h`, and whether the peer's end has come. The end is asked first: no byte comes after it, so the count is
/// all there is. Asked the other way round, the last bytes and the end can both come between the two questions, and a connection that still holds
/// bytes looks finished (measured: in up to 31 % of connections whose peer sends and closes at once).
fn host_holds(h: i32) -> (u64, bool) {
    let ended = host_poll(h, libc::POLLIN, 0) & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0;
    (host_unread(h), ended)
}

/// The size of the host socket's receive buffer (`SO_RCVBUF`, which is the kernel's `sb_hiwat` for it).
fn host_rcvbuf(h: i32) -> u64 {
    let mut v: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `SO_RCVBUF` stores one `c_int` through the pointer and its length through the other, both retrace's own locals.
    unsafe { libc::getsockopt(h, libc::SOL_SOCKET, libc::SO_RCVBUF, &mut v as *mut _ as *mut libc::c_void, &mut len) };
    v.max(0) as u64
}

/// Close a host connection the way a reset is made: no linger, so the peer reads `ECONNRESET`.
fn close_with_reset(fd: i32) {
    let l = libc::linger { l_onoff: 1, l_linger: 0 };
    unsafe {
        libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_LINGER, &l as *const _ as *const libc::c_void,
                         std::mem::size_of::<libc::linger>() as libc::socklen_t);
        libc::close(fd);
    }
}

fn set_host_nonblock(fd: i32, on: bool) {
    unsafe {
        let fl = libc::fcntl(fd, libc::F_GETFL);
        if fl >= 0 { libc::fcntl(fd, libc::F_SETFL, if on { fl | libc::O_NONBLOCK } else { fl & !libc::O_NONBLOCK }); }
    }
}

/// Test seam, debug builds only (as `RETRACE_DEBUG_PANIC` is): `RETRACE_HOST_SNDBUF=<bytes>` shrinks the send buffer of host
/// descriptor `h` before a clipped write is made to it (`host_write_exact`, `guest_iovec`'s clip), so a write the model says the
/// host takes whole must wait for ACKs and meets a reset that lands mid-write every time instead of once in a few dozen. Read on
/// record only (both callers are record-only), never reaches the trace or the program (`RETRACE_*` is stripped from its
/// environment), and a release build has no such variable. `tcp_e2e`'s `a_reset_that_lands_...` rows set it.
#[cfg(debug_assertions)]
pub(crate) fn shrink_host_sndbuf(h: i32) {
    let Some(sz) = std::env::var("RETRACE_HOST_SNDBUF").ok().and_then(|v| v.parse::<libc::c_int>().ok()) else { return };
    // SAFETY: `SO_SNDBUF` reads one `c_int` through the pointer, which is a local.
    unsafe { libc::setsockopt(h, libc::SOL_SOCKET, libc::SO_SNDBUF, &sz as *const _ as *const libc::c_void, 4); }
}
#[cfg(not(debug_assertions))]
pub(crate) fn shrink_host_sndbuf(_h: i32) {}

/// The errnos a host write answers when the reset the model predicts for it landed first: `EPIPE` (the end was already closed)
/// and `ECONNRESET` (the reset arrived while the write was in progress). Which of the two a write meets is the race itself, so
/// both are the model's own prediction (`write_hit_reset`); any other errno is not. A pure function, pinned by a unit test: the
/// seam's rows always meet `EPIPE`, so only this test holds `ECONNRESET` (the errno of the original report).
fn is_reset_errno(errno: u64) -> bool { matches!(errno as i32, libc::EPIPE | libc::ECONNRESET) }

/// A TCP socket the model can hold: an IPv4 or IPv6 stream.
fn is_tcp_socket(b: &Box_, fd: u64) -> bool { matches!(b.gkq.socket_type(fd), Some((2 | 30, 1))) }

impl Box_ {
    /// Wait, in 10 ms passes, until `ok(revents)` holds for `events` on host descriptor `h`; a host that never shows
    /// it within `CATCH_UP_SECS` is a bug (a plain `Err`), naming the guest descriptor and what was awaited.
    pub(crate) fn wait_host(&self, fd: u64, h: i32, events: i16, what: &str, ok: impl Fn(i16) -> bool) -> Result<i16, String> {
        let start = host_ticks();
        loop {
            let r = host_poll(h, events, PASS_MS);
            if ok(r) { return Ok(r); }
            if host_ticks().wrapping_sub(start) > CATCH_UP_SECS * stall::TICKS_PER_SEC {
                return Err(format!("catch-up: waited {CATCH_UP_SECS} s on guest fd {fd} (host fd {h}) for {what}; the host never showed it"));
            }
        }
    }

    /// The guest listeners bound to `port`: `(listener id, a guest descriptor of it with a host descriptor, bound
    /// address)`. A pure function of the model, except the host descriptor (record only).
    fn listeners_on(&self, port: u16) -> Vec<(u64, u64, Canon)> {
        let mut out: Vec<(u64, u64, Canon)> = vec![];
        for (fd, id) in self.gkq.listeners() {
            if out.iter().any(|(i, ..)| *i == id) { continue; }
            if let Some(c) = self.gkq.listener_addr(id).and_then(canon).filter(|c| c.0 == port) { out.push((id, fd, c)); }
        }
        out
    }

    /// The sockaddr a `connect(args)` names: `args[2]` bytes at `args[1]` (at least 2, at most 255), with byte 0, `sa_len`, set to that
    /// length. The program's own `sa_len` is not trusted, because the kernel does not need it and some programs leave it 0 (Rust's std
    /// does), where the host would report the length of what it holds.
    fn guest_sockaddr(&self, args: &[u64; 8]) -> Option<Vec<u8>> {
        let n = (args[2] as usize).clamp(2, 255);
        let mut sa = self.read_va_checked(args[1], n)?;
        sa[0] = n as u8;
        Some(sa)
    }

    /// The target of a `connect(args)` on a TCP socket the model has no object for yet, decoded; `None` for any other
    /// call or an address this model does not take.
    fn connect_target(&self, num: u64, args: &[u64; 8]) -> Option<Canon> {
        if !matches!(num, retrace_arch::SYS_CONNECT | retrace_arch::SYS_CONNECT_NOCANCEL) { return None; }
        if self.gkq.kind_of(args[0]) != gkq::FdKind::Other || !is_tcp_socket(self, args[0]) { return None; }
        canon(&self.guest_sockaddr(args)?)
    }

    /// D11 (T0-backlog), both sides: a connect whose target is a guest listener with a full accept queue ends at a
    /// wall before anything is forwarded, since native's reset of the overflow is racy. A pure function of guest
    /// memory and the model, called by record and by replay's mirror of it (symmetry rule 1).
    pub fn backlog_wall(&self, num: u64, args: [u64; 8]) -> Result<(), String> {
        let Some((port, addr, _)) = self.connect_target(num, &args) else { return Ok(()) };
        let target = reached(addr);
        for (id, _, c) in self.listeners_on(port) {
            if compatible(&c, target) && self.gkq.tcp_backlog(id).is_some_and(|b| self.gkq.tcp_pending(id) as u64 >= b) {
                return Err(Self::backlog_full(args[0]));
            }
        }
        Ok(())
    }

    fn backlog_full(fd: u64) -> String {
        retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
            "connect on fd {fd}: the listener's backlog is full; waiting for a slot is not modelled"))
    }

    /// Is `a` an address of this machine? Loopback and the wildcards by their bytes, anything else by `getifaddrs`.
    fn is_this_machine(a: [u8; 16]) -> bool {
        static_local(a) || { let t = reached(a); host_addresses().contains(&t) }
    }

    /// Record-only: the note for a forwarded socket call, from the host. `None` for a call with nothing to learn.
    /// - `listen`: `Bound`, the host's `getsockname` of the listener (an ephemeral port is the host's choice);
    /// - `connect` on a TCP socket: the verdict (see `connect_note`);
    /// - `accept` on a guest listener that reached the host (no connection was held): `Accepted(Outside)`, with the
    ///   connection's two addresses (M66).
    pub fn net_note(&mut self, num: u64, args: [u64; 8], ret: u64, err: bool) -> Result<Option<NetNote>, String> {
        if self.stall.is_none() { return Ok(None); }
        match num {
            retrace_arch::SYS_LISTEN if !err && is_tcp_socket(self, args[0]) => {
                let Some(h) = self.fds.host(args[0]) else { return Ok(None) };
                let addr = host_name(h, false).ok_or_else(|| format!("listen: the host's getsockname of guest fd {} failed", args[0]))?;
                Ok(Some(NetNote::Bound { addr }))
            }
            retrace_arch::SYS_CONNECT | retrace_arch::SYS_CONNECT_NOCANCEL => self.connect_note(num, args, ret, err),
            retrace_arch::SYS_ACCEPT | retrace_arch::SYS_ACCEPT_NOCANCEL if !err && self.gkq.listener_of(args[0]).is_some() => {
                // `ret` is the new guest descriptor, bound by the forward.
                let h = self.fds.host(ret).ok_or_else(|| format!("accept on guest fd {}: the new guest fd {ret} has no host descriptor", args[0]))?;
                Ok(Some(NetNote::Accepted(AcceptFrom::Outside { conn: conn_addrs(h, &format!("accept on guest fd {}", args[0]))? })))
            }
            _ => Ok(None),
        }
    }

    /// A connect's verdict (T0-connect, T0-events). It never reads `SO_ERROR`: that consumes the error the program
    /// reads next. A non-blocking loopback connect is always `EINPROGRESS`, so record waits for the host with
    /// `poll(POLLOUT)`: `POLLHUP` is a refusal, `POLLOUT` a connection.
    fn connect_note(&mut self, num: u64, args: [u64; 8], ret: u64, err: bool) -> Result<Option<NetNote>, String> {
        const EINPROGRESS: u64 = 36;
        const ECONNREFUSED: u64 = 61;
        let Some((port, addr, _)) = self.connect_target(num, &args) else { return Ok(None) };
        let fd = args[0];
        if err && ret == ECONNREFUSED { return Ok(Some(NetNote::Connect(ConnectVerdict::Refused))); }
        if err && ret != EINPROGRESS { return Ok(None); }
        let Some(h) = self.fds.host(fd) else { return Ok(None) };
        let target = reached(addr);
        if !Self::is_this_machine(addr) {
            // Another machine. A connect still in progress has no peer for the host to name yet (`getpeername` says ENOTCONN, which
            // `conn_addrs` records as an empty peer), so its peer is the address the program passed; a connect that completed is
            // named by the host like any other.
            let what = format!("connect on guest fd {fd}");
            let mut conn = conn_addrs(h, &what)?;
            if err && conn.peer.is_empty() {
                conn.peer = self.guest_sockaddr(&args)
                    .ok_or_else(|| format!("{what}: the address at {:#x} is not readable after the call", args[1]))?;
            }
            return Ok(Some(NetNote::Connect(ConnectVerdict::Outside { conn })));
        }
        if err {
            let r = self.wait_host(fd, h, libc::POLLOUT, "the connect's verdict (POLLOUT or POLLHUP)",
                                   |r| r & (libc::POLLOUT | libc::POLLHUP) != 0)?;
            if r & libc::POLLHUP != 0 {
                // A reset by a listener of the program is its accept queue overflowing, which the model's own count
                // missed (D11's backstop); any other is a refusal.
                if self.listeners_on(port).iter().any(|(_, _, c)| compatible(c, target)) { return Err(Self::backlog_full(fd)); }
                return Ok(Some(NetNote::Connect(ConnectVerdict::Refused)));
            }
        }
        // Connected. Which connection on which guest listener is ours?
        let me = host_name(h, false).ok_or_else(|| format!("connect: the host's getsockname of guest fd {fd} failed"))?;
        let outside = || -> Result<Option<NetNote>, String> {
            Ok(Some(NetNote::Connect(ConnectVerdict::Outside { conn: conn_addrs(h, &format!("connect on guest fd {fd}"))? })))
        };
        let Some((mp, ma, _)) = canon(&me) else { return outside() };
        match self.take_ours(port, target, (mp, ma))? {
            Some((id, hfd, accepted)) => {
                self.net_held.staged = Some((hfd, accepted));
                Ok(Some(NetNote::Connect(ConnectVerdict::InProgram { listener: id })))
            }
            None => outside(),
        }
    }

    /// Accept from the guest listeners on `port` until the connection whose peer is `(mp, ma)`, our own socket's
    /// name, is held (a `[::]` listener reports the v4-mapped form, which `canon` has made one). A listener the
    /// target can reach must hold it, so waiting for it is bounded by `CATCH_UP_SECS` and a miss is a bug; any other
    /// listener of that port is looked at once. Connections taken on the way belong to someone else: outside.
    /// Ours comes back with the peer address the host's accept gave (see `Held::held`).
    fn take_ours(&mut self, port: u16, target: [u8; 16], me: (u16, [u8; 16])) -> Result<Option<(u64, i32, Vec<u8>)>, String> {
        let cands: Vec<(u64, u64, bool)> = self.listeners_on(port).into_iter()
            .map(|(id, fd, c)| (id, fd, compatible(&c, target))).collect();
        if cands.is_empty() { return Ok(None); }
        let start = host_ticks();
        loop {
            for &(id, lfd, _) in &cands {
                let Some(lh) = self.fds.host(lfd) else { continue };
                while host_poll(lh, libc::POLLIN, 0) & libc::POLLIN != 0 {
                    // The poll said a connection was waiting, but it may reset before this accept: never block here.
                    let flags = unsafe { libc::fcntl(lh, libc::F_GETFL) };
                    unsafe { libc::fcntl(lh, libc::F_SETFL, flags | libc::O_NONBLOCK) };
                    let mut ss: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
                    let mut sl = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
                    let hfd = unsafe { libc::accept(lh, &mut ss as *mut _ as *mut libc::sockaddr, &mut sl) };
                    unsafe { libc::fcntl(lh, libc::F_SETFL, flags) };
                    if hfd < 0 { break; }
                    match host_name(hfd, true).and_then(|p| canon(&p)) {
                        Some((pp, pa, _)) if (pp, pa) == me => return Ok(Some((id, hfd, sockaddr_bytes(&ss, sl)))),
                        _ => {
                            // M66 (D7): someone else's connection, named now, while the host still can (see `conn_addrs`).
                            let conn = conn_addrs(hfd, &format!("a connection taken from a guest listener of port {port}"))?;
                            self.net_held.outside_held.entry(id).or_default().push_back(HeldOutside { fd: hfd, conn, accepted: sockaddr_bytes(&ss, sl) });
                        }
                    }
                }
            }
            if !cands.iter().any(|c| c.2) { return Ok(None); }
            if host_ticks().wrapping_sub(start) > CATCH_UP_SECS * stall::TICKS_PER_SEC {
                return Err(format!("catch-up: waited {CATCH_UP_SECS} s for the connection from our own socket to appear on a \
                                    guest listener of port {port}; the host never showed it"));
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Record-only, after `note_fd_effects`: the connection `connect_note` matched is held under the server end the
    /// model made for it.
    pub fn net_after(&mut self, net: Option<&NetNote>) {
        let Some((fd, accepted)) = self.net_held.staged.take() else { return };
        if let Some(NetNote::Connect(ConnectVerdict::InProgram { listener })) = net {
            if let Some(&end) = self.gkq.pending_ends(*listener).last() {
                self.net_held.held.insert(end, (fd, accepted));
                return;
            }
        }
        unsafe { libc::close(fd); }
    }

    /// Record-only, after a close: a pending end its listener dropped, and every connection held for a listener that
    /// closed, are reset, as the kernel resets what its closed listener never accepted (`dropped` in tcp_e2e).
    pub fn reap_held(&mut self) {
        if self.stall.is_none() { return; }
        let gone: Vec<u64> = self.net_held.held.keys().copied().filter(|&e| !self.gkq.is_pending_end(e)).collect();
        for e in gone { if let Some((fd, _)) = self.net_held.held.remove(&e) { close_with_reset(fd); } }
        let dead: Vec<u64> = self.net_held.outside_held.keys().copied().filter(|&id| !self.gkq.listener_exists(id)).collect();
        for id in dead { for h in self.net_held.outside_held.remove(&id).unwrap_or_default() { close_with_reset(h.fd); } }
        // M66: a closed descriptor's mirrored knote went with it on the host, and any event it had drained is no longer the guest's.
        self.hostkq_sweep();
    }

    /// Record-only, instead of the forward: an accept on a guest listener answered from the connections record already
    /// holds. `(ret, err, writes, note)`; the new descriptor is bound and the peer address written, as a forwarded
    /// accept's diff would. `Ok(None)` means the host must be asked (the generic forward runs), unless a blocking
    /// listener would wait for a connection, which is a wall until a parked accept exists.
    pub fn accept_held(&mut self, num: u64, args: [u64; 8]) -> Result<Option<HeldAccept>, String> {
        if self.stall.is_none() { return Ok(None); }
        let lfd = args[0];
        let Some(id) = self.gkq.listener_of(lfd) else { return Ok(None) };
        let (hfd, from, peer) = if let Some(h) = self.net_held.outside_held.get_mut(&id).and_then(VecDeque::pop_front) {
            // M66 (D7): the two addresses it was named with when record took it, and the peer address the host's accept gave then.
            (h.fd, AcceptFrom::Outside { conn: h.conn }, h.accepted)
        } else if let Some(&end) = self.gkq.pending_ends(id).first() {
            let (fd, peer) = self.net_held.held.remove(&end)
                .ok_or_else(|| format!("accept on guest fd {lfd}: the model has a pending connection (end {end}) that record holds no host descriptor for"))?;
            (fd, AcceptFrom::InProgram, peer)
        } else {
            // Nothing held. A blocking accept with nothing pending in the model was parked before it got here
            // (`park_socket_call`), so this is a non-blocking one, or one the host was granted: the host answers it.
            return Ok(None);
        };
        // The accepted socket inherits the listener's O_NONBLOCK as of this call (T0-accept).
        set_host_nonblock(hfd, self.gkq.listener_nonblock(id) == Some(true));
        let mut writes = vec![];
        if args[1] != 0 && args[2] != 0 {
            let want = self.read_va_checked(args[2], 4).map(|b| u32::from_le_bytes(b[..4].try_into().unwrap()) as usize).unwrap_or(0);
            let n = want.min(peer.len());
            if self.prepare_reply(args[2], 4) && (n == 0 || self.prepare_reply(args[1], n)) {
                if n > 0 {
                    self.write_va_committing(args[1], &peer[..n]).map_err(|e| format!("accept: the peer address: {e}"))?;
                    writes.push(Region { ipa: args[1], bytes: peer[..n].to_vec() });
                }
                // A forwarded accept writes the FULL length of the peer address and copies only what fits.
                let len = (peer.len() as u32).to_le_bytes();
                self.write_va_committing(args[2], &len).map_err(|e| format!("accept: the address length: {e}"))?;
                writes.push(Region { ipa: args[2], bytes: len.to_vec() });
            }
        }
        let ret = self.bind_returned_fd(num, hfd as u64);
        Ok(Some((ret, false, writes, NetNote::Accepted(from))))
    }

    /// M65 5b: what the model says a write on an in-program TCP end does, from `room = TCP_CAPACITY - peer_unread`
    /// (T0-lowat). A pure function of the model; the callers are record's.
    /// The length and flags of a write-family call the plan covers (`write`, `sendto`, `writev`), or `None`.
    fn tcp_write_len(&self, num: u64, args: [u64; 8]) -> Option<(u64, u64)> {
        match num {
            retrace_arch::SYS_WRITE | retrace_arch::SYS_WRITE_NOCANCEL => Some((args[2], 0)),
            retrace_arch::SYS_SENDTO | 413 => Some((args[2], args[3])),
            SYS_WRITEV | SYS_WRITEV_NOCANCEL => self.iov_total(args[1], args[2]).map(|n| (n, 0)),
            _ => None,
        }
    }

    /// Both sides, from `note_fd_effects` before its early return on an error: the recording's answer to a write on
    /// an in-program TCP end must be the model's (R-T5b-exact). `Clip(n)` returns exactly `n`; `Answer` is `EAGAIN`;
    /// `Plain` is forwarded, so only the safe bound `ret <= len` holds.
    /// `done` is what a parked write had already moved (its call's `ret` counts it).
    pub(crate) fn check_tcp_write(&self, num: u64, args: [u64; 8], ret: u64, err: bool, done: u64) -> Result<(), String> {
        let Some((len, _)) = self.tcp_write_len(num, args) else { return Ok(()) };
        if !self.gkq.io_end(args[0]).is_some_and(|e| e.tcp) { return Ok(()); }
        let bad = |want: String| Err(format!("write on TCP fd {}: the recording answers ret={ret:#x} err={err}, the model answers {want}", args[0]));
        match self.tcp_write_plan_after(num, args, done)? {
            TcpWrite::Clip(n) if err || ret != done + n => bad(format!("exactly {} bytes", done + n)),
            TcpWrite::Answer(r, e) if err != e || ret != r => bad(format!("errno {r}")),
            TcpWrite::Plain if !err && ret > len => bad(format!("at most {len} bytes")),
            _ => Ok(()),
        }
    }

    /// Bytes of the current thread's blocking write already moved while it was parked (0 for any other call).
    pub fn send_skip(&self) -> u64 { self.sockpark.send_done.get(&self.threads.current()).copied().unwrap_or(0) }

    pub fn tcp_write_plan(&self, num: u64, args: [u64; 8]) -> Result<TcpWrite, String> {
        self.tcp_write_plan_after(num, args, self.send_skip())
    }

    /// `tcp_write_plan` for a call whose first `skip` bytes a parked write already moved.
    fn tcp_write_plan_after(&self, num: u64, args: [u64; 8], skip: u64) -> Result<TcpWrite, String> {
        let Some((len, flags)) = self.tcp_write_len(num, args) else { return Ok(TcpWrite::Plain) };
        let len = len.saturating_sub(skip);
        let Some(e) = self.gkq.io_end(args[0]).filter(|e| e.tcp) else { return Ok(TcpWrite::Plain) };
        if self.gkq.tcp_reset(args[0]) { return Ok(TcpWrite::Plain); }
        let Some(held) = e.held else { return Ok(TcpWrite::Plain) };
        let room = gkq::TCP_CAPACITY.saturating_sub(held);
        // A blocking call longer than the room parks (`park_socket_call`) and is `Plain` once it fits.
        if len <= room || !(e.nonblock || flags & MSG_DONTWAIT != 0) { return Ok(TcpWrite::Plain); }
        Ok(if room >= gkq::TCP_LOWAT { TcpWrite::Clip(room) } else { TcpWrite::Answer(retrace_arch::EWOULDBLOCK, true) })
    }

    /// Record-only: a `write` or `sendto` on an in-program TCP end whose model holds less than the call's length.
    /// The host's buffer is larger than the model's, so forwarding the call whole would take bytes the model says
    /// are not there. This answers as the model does: `EAGAIN` without forwarding when the room is under
    /// `TCP_LOWAT`, else exactly `room` bytes, written to the host until it has taken them all (between short host
    /// writes it polls `POLLOUT`, bounded by `CATCH_UP_SECS`). A host error the model did not predict is a plain
    /// `Err` (a bug). `None` means the call is not one of these and goes the generic way. `writev` goes through
    /// `guest_iovec`'s `host_cap` instead, from the same `tcp_write_plan`.
    pub fn forward_tcp_write(&mut self, num: u64, args: [u64; 8]) -> Result<Option<(u64, bool)>, String> {
        // M66: a write (or `sendmsg`) on another program's connection that the park decision already tried on the host and finished.
        if let Some(a) = self.take_outside_answer() { return Ok(Some(a)); }
        if self.stall.is_none() || !matches!(num, retrace_arch::SYS_WRITE | retrace_arch::SYS_WRITE_NOCANCEL | retrace_arch::SYS_SENDTO | 413) {
            return Ok(None);
        }
        let skip = self.send_skip();
        let n = match self.tcp_write_plan(num, args)? {
            TcpWrite::Plain if skip == 0 => return Ok(None),
            // The last call of a write that was parked: the host takes what is left after the pieces it already took,
            // and the answer counts them. An error (the peer closed meanwhile) is the host's own.
            TcpWrite::Plain => {
                let mut host = args;
                host[1] = args[1] + skip;
                host[2] = args[2] - skip;
                let (ret, _ret1, err, _writes) = self.forward_and_diff(num, host);
                return Ok(Some((if err { ret } else { ret + skip }, err)));
            }
            TcpWrite::Answer(ret, err) => return Ok(Some((ret, err))),
            TcpWrite::Clip(n) => n,
        };
        self.host_write_exact(num, args, skip, n)?;
        Ok(Some((skip + n, false)))
    }

    /// Record-only: write exactly `n` bytes of the call's buffer, from offset `skip`, to the host; between short host
    /// writes it polls `POLLOUT`, bounded by `CATCH_UP_SECS`. A host error is a bug: the model said the host would
    /// take them. The pieces of a parked write and a clipped non-blocking write both come here.
    ///
    /// The one error that is not a bug (M66, Ruling R-BW1): the model resets the writer for this write
    /// (`gkq::tcp_write_resets`: the peer shut its read side, or is gone) and the host's reset reached the writer before the
    /// write was done (`write_hit_reset`). Whether the reset lands before, during or after a 256 KiB write is a race inside
    /// the host's kernel (measured: about 4 in 100 natively at the model's own capacity, far more when the writer is
    /// descheduled), and the peer discards the bytes of such a write whichever the host took, so nothing the program can see
    /// depends on how many it took. The piece ends there and the call goes on as it does when the host took every byte: it
    /// waits for the reset to land (`catch_up`) and the host answers `EPIPE`. The piece leaves nothing in the trace and
    /// replay never runs it. A reset where the model predicts none stays a bug.
    fn host_write_exact(&mut self, num: u64, args: [u64; 8], skip: u64, n: u64) -> Result<(), String> {
        let fd = args[0];
        if matches!(num, SYS_WRITEV | SYS_WRITEV_NOCANCEL) {
            let (ret, err, _, _) = self.guest_iovec(num, args, skip, Some(n))?;
            return if err || ret != skip + n { Err(format!("writev of {n} bytes (after {skip}) on guest fd {fd}: the host answered ret={ret} err={err}")) } else { Ok(()) };
        }
        if let Some(h) = self.fds.host(fd) { shrink_host_sndbuf(h); }
        let mut done = 0u64;
        while done < n {
            let mut host = args;
            host[1] = args[1] + skip + done;
            host[2] = n - done;
            // A write call's kernel writes into guest memory are none, so the diff's `writes` are ignored.
            let (ret, _ret1, err, _writes) = self.forward_and_diff(num, host);
            if err && self.write_hit_reset(fd, ret) { return Ok(()); }
            if err && ret != retrace_arch::EWOULDBLOCK {
                return Err(format!("write of {} bytes on guest fd {fd}: the model said the host would take them, but it answered errno {ret}", n - done));
            }
            if !err { done += ret; }
            if done < n {
                let h = self.fds.host(fd).ok_or_else(|| format!("write on guest fd {fd}: no host descriptor"))?;
                // A reset that lands while the rest waits for room leaves `POLLHUP` and never `POLLOUT` (measured), so
                // when the model predicts it, it ends the wait too: the next write then answers the reset, above.
                let resets = self.gkq.tcp_write_resets(fd);
                self.wait_host(fd, h, libc::POLLOUT, "room for the rest of a clipped write",
                               |r| r & libc::POLLOUT != 0 || (resets && r & libc::POLLHUP != 0))?;
            }
        }
        Ok(())
    }

    /// Record-only: did the host answer a write of `fd`'s with `errno` because the reset the model predicts for it
    /// (`gkq::tcp_write_resets`) landed before the write was done? `EPIPE` (the end was already closed) and `ECONNRESET`
    /// (the reset arrived while the write was in progress) are both that; both were measured on the same program, in the
    /// same state. Any other errno, or either one where the model predicts no reset, is not.
    pub(crate) fn write_hit_reset(&self, fd: u64, errno: u64) -> bool {
        is_reset_errno(errno) && self.gkq.tcp_write_resets(fd)
    }

    /// Record-only, before a read: wait until the host holds what the model says the read will see, so the forwarded
    /// call returns what a replay of the model returns. A zero length never waits.
    /// - unread bytes (`u > 0`): the host's `FIONREAD` is at least `min(len, u)`;
    /// - none, and the end was reset: the reset has landed (a `POLLOUT`-only poll shows `POLLHUP`, T0-events);
    /// - none, and the peer closed or shut its write side: the host reports the end readable.
    ///
    /// A `shutdown` of the read side (`SHUT_RD` or `SHUT_RDWR`) on an in-program TCP end waits as a read of every unread byte
    /// would: the model discards them at the call, so they must all be in the host's buffer first. Bytes still on their way
    /// would reach the end after the shutdown and reset the writer, which the model, and so replay, never saw.
    pub fn catch_up(&mut self, num: u64, args: [u64; 8]) -> Result<(), String> {
        if self.stall.is_none() { return Ok(()); }
        if num == retrace_arch::SYS_SHUTDOWN {
            if args[1] == 1 { return Ok(()); }
            let fd = args[0];
            let Some(e) = self.gkq.io_end(fd).filter(|e| e.tcp) else { return Ok(()) };
            let Some(h) = self.fds.host(fd) else { return Ok(()) };
            // A reset end's bytes may be gone from the host already, so there is nothing to wait for there.
            if self.gkq.tcp_reset(fd) { return Ok(()); }
            if let Some(u) = e.unread.filter(|&u| u > 0) { self.wait_unread(fd, h, u)?; }
            return Ok(());
        }
        // M65 5b: a write on an end the model holds in the reset state waits for the reset to land, so the host
        // answers the `EPIPE` the model predicts (R-T1-reset, applied to writes).
        let writer = matches!(num, retrace_arch::SYS_WRITE | retrace_arch::SYS_WRITE_NOCANCEL | retrace_arch::SYS_SENDTO | 413
            | SYS_WRITEV | SYS_WRITEV_NOCANCEL);
        if writer {
            if self.gkq.tcp_reset(args[0]) {
                if let Some(h) = self.fds.host(args[0]) {
                    self.wait_host(args[0], h, libc::POLLOUT, "the reset (POLLHUP on POLLOUT) before a write", |r| r & libc::POLLHUP != 0)?;
                }
            }
            return Ok(());
        }
        let len = match num {
            retrace_arch::SYS_READ | retrace_arch::SYS_READ_NOCANCEL | retrace_arch::SYS_RECVFROM | retrace_arch::SYS_RECVFROM_NOCANCEL => args[2],
            SYS_READV | SYS_READV_NOCANCEL => match self.iov_total(args[1], args[2]) { Some(n) => n, None => return Ok(()) },
            _ => return Ok(()),
        };
        let fd = args[0];
        let Some(e) = self.gkq.io_end(fd).filter(|e| e.tcp) else { return Ok(()) };
        let Some(h) = self.fds.host(fd) else { return Ok(()) };
        if len == 0 { return Ok(()); }
        let Some(u) = e.unread else { return Ok(()) };
        if u > 0 {
            self.wait_unread(fd, h, len.min(u))?;
        } else if self.gkq.tcp_reset(fd) {
            self.wait_host(fd, h, libc::POLLOUT, "the reset (POLLHUP on POLLOUT)", |r| r & libc::POLLHUP != 0)?;
        } else if !e.other_open || e.peer_shut_wr {
            self.wait_host(fd, h, libc::POLLIN, "the end readable (the peer's close or shutdown)", |r| r & (libc::POLLIN | libc::POLLHUP) != 0)?;
        }
        Ok(())
    }

    /// Wait, in 1 ms passes, until the host's `FIONREAD` on `h` is at least `need`; a host that never holds that many within
    /// `CATCH_UP_SECS` is a bug (a plain `Err`), naming the guest descriptor.
    fn wait_unread(&self, fd: u64, h: i32, need: u64) -> Result<(), String> {
        let start = host_ticks();
        loop {
            let mut have: libc::c_int = 0;
            // SAFETY: `FIONREAD` stores one `c_int` through the pointer, which is retrace's own local.
            unsafe { libc::ioctl(h, libc::FIONREAD, &mut have) };
            if have as u64 >= need { return Ok(()); }
            if host_ticks().wrapping_sub(start) > CATCH_UP_SECS * stall::TICKS_PER_SEC {
                return Err(format!("catch-up: waited {CATCH_UP_SECS} s on guest fd {fd} (host fd {h}) for {need} unread bytes; the host holds {have}"));
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Both sides: the descriptors whose `O_NONBLOCK`, `SO_NOSIGPIPE` and timeouts the TCP model keeps. A TCP socket
    /// before `listen` or `connect`, a listener, an end, or an outside connection.
    pub(crate) fn holds_socket_flags(&self, fd: u64) -> bool {
        self.gkq.io_end(fd).is_some() || self.gkq.listener_of(fd).is_some() || self.gkq.is_outside(fd) || is_tcp_socket(self, fd)
    }

    /// Both sides, the TCP half of `note_fd_effects`. `err` calls come here too: a connect's verdict applies to
    /// `EINPROGRESS` and `ECONNREFUSED`, and a read that returned `ECONNRESET` takes the end's error. `Ok(true)` means
    /// the call was a TCP one and is fully handled (the caller still wakes waiters).
    pub(crate) fn note_tcp(&mut self, num: u64, args: [u64; 8], ret: u64, err: bool, net: Option<&NetNote>) -> Result<bool, String> {
        use retrace_arch::*;
        let fd = args[0];
        match num {
            SYS_SOCKET | SYS_CONNECT | SYS_CONNECT_NOCANCEL | SYS_LISTEN | SYS_ACCEPT | SYS_ACCEPT_NOCANCEL | SYS_SHUTDOWN
            | SYS_SETSOCKOPT | SYS_GETSOCKOPT | SYS_READ | SYS_READ_NOCANCEL | SYS_RECVFROM | SYS_RECVFROM_NOCANCEL => {}
            _ => return Ok(false),
        }
        match num {
            SYS_CONNECT | SYS_CONNECT_NOCANCEL => {
                let eligible = self.gkq.kind_of(fd) == gkq::FdKind::Other && is_tcp_socket(self, fd) && (!err || ret == 36 || ret == 61);
                match net {
                    Some(NetNote::Connect(v)) => {
                        let res = match v {
                            ConnectVerdict::InProgram { listener } => self.gkq.tcp_connect_in(fd, *listener),
                            ConnectVerdict::Refused => self.gkq.tcp_refused(fd),
                            ConnectVerdict::Outside { conn } => self.gkq.tcp_outside(fd, conn),
                        };
                        res?;
                        // A blocking connect's refusal was delivered by the return itself (T0-reads).
                        if err && ret == 61 { self.gkq.take_error(fd); }
                    }
                    Some(other) => return Err(format!("connect: the landmark carries {other:?}, not a connect verdict")),
                    None if eligible => return Err(format!("connect on fd {fd}: the landmark carries no verdict")),
                    None => {}
                }
                Ok(true)
            }
            SYS_READ | SYS_READ_NOCANCEL | SYS_RECVFROM | SYS_RECVFROM_NOCANCEL => {
                // A read that answers the reset takes the error (the next read is 0); the byte count is `note_read`'s.
                if err && ret == 54 && self.gkq.io_end(fd).is_some_and(|e| e.tcp) { self.gkq.take_error(fd); return Ok(true); }
                Ok(false)
            }
            _ if err => Ok(false),
            SYS_SOCKET => Ok(false),
            SYS_LISTEN => {
                match net {
                    Some(NetNote::Bound { addr }) => {
                        let n = args[1] as i32;
                        let backlog = if (1..=128).contains(&n) { n as u64 } else { 128 };
                        self.gkq.tcp_listen(fd, addr.clone(), backlog)?;
                    }
                    Some(other) => return Err(format!("listen: the landmark carries {other:?}, not a bound address")),
                    None if is_tcp_socket(self, fd) => return Err(format!("listen on fd {fd}: the landmark carries no bound address")),
                    None => {}
                }
                Ok(true)
            }
            SYS_ACCEPT | SYS_ACCEPT_NOCANCEL => {
                if self.gkq.listener_of(fd).is_none() { return Ok(false); }
                match net {
                    Some(NetNote::Accepted(AcceptFrom::InProgram)) => { self.gkq.tcp_accept_in(fd, ret)?; }
                    Some(NetNote::Accepted(AcceptFrom::Outside { conn })) => self.gkq.tcp_accept_outside(fd, ret, conn)?,
                    Some(other) => return Err(format!("accept: the landmark carries {other:?}, not an accept")),
                    None => return Err(format!("accept on fd {fd}: the landmark carries no note")),
                }
                if let Some((f, t)) = self.gkq.socket_type(fd) { self.gkq.note_socket(ret, f, t); }
                Ok(true)
            }
            SYS_SHUTDOWN => {
                if self.gkq.io_end(fd).is_some_and(|e| e.tcp) || self.gkq.is_outside(fd) { self.gkq.note_shutdown(fd, args[1])?; }
                Ok(true)
            }
            SYS_SETSOCKOPT if args[1] == SOL_SOCKET && matches!(args[2], SO_RCVTIMEO | SO_SNDTIMEO)
                && (self.gkq.io_end(fd).is_some_and(|e| e.tcp) || self.gkq.is_plain_socket(fd) || self.gkq.is_outside(fd)) => {
                let tv = self.read_va_checked(args[3], 16)
                    .ok_or_else(|| format!("setsockopt on fd {fd}: the timeval at {:#x} is not readable after the call", args[3]))?;
                let (sec, usec) = (i64::from_le_bytes(tv[..8].try_into().unwrap()), i32::from_le_bytes(tv[8..12].try_into().unwrap()));
                let ticks = (sec > 0 || usec > 0).then(|| {
                    let ns = (sec.max(0) as u64).saturating_mul(1_000_000_000).saturating_add(usec.max(0) as u64 * 1_000);
                    sleep::ns_to_ticks(ns)
                });
                self.gkq.set_timeo(fd, args[2] == SO_SNDTIMEO, ticks);
                Ok(true)
            }
            SYS_GETSOCKOPT if args[1] == SOL_SOCKET && args[2] == SO_ERROR && self.gkq.io_end(fd).is_some_and(|e| e.tcp) => {
                self.gkq.take_error(fd);
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

/// How a blocking call of a parkable family reads its length.
enum ParkLen { Direct(u64), Iov(u64, u64) }

/// M66: what a replay hands `park_socket_call` for a call whose answer depends on the host, which replay cannot ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParkVerdict {
    /// Record: ask the host.
    Decide,
    /// Replay: the recording's answer. `Some(sent)`: the recording parked this call after `sent` bytes went in a non-blocking piece
    /// (0 for an accept or a read). `None`: it did not park.
    Recorded(Option<u64>),
}

/// M66: what `park_socket_call` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Park {
    /// The call does not park.
    No,
    /// The thread parked on another thread of the program (an in-program end), decided from the model. Its landmark is `NetNote::Parked`.
    InProgram,
    /// The thread parked on another program's connection or listener, after `sent` bytes went in a piece. Its landmark is
    /// `NetNote::OutsideParked { sent }`.
    Outside { sent: u64 },
}

/// M66: a blocking call on another program's connection or listener, as the model sees it (a pure function of the model and the
/// call's own arguments, so record and replay agree on it).
#[derive(Clone, Copy, Debug)]
enum OutCall {
    /// `accept` on listener `id` with no in-program connection pending.
    Accept { id: u64 },
    /// A read family call; with `MSG_WAITALL`, the length it waits for. `peek` is `MSG_PEEK`: the bytes stay in the socket, so the call cannot
    /// go in pieces and waits for the whole length at once.
    Read { waitall: Option<u64>, peek: bool },
    /// A write family call of `len` bytes.
    Write { len: u64 },
    /// `sendmsg` of `len` bytes in its iovec.
    Msg { len: u64 },
}

impl Box_ {
    /// The blocking call `num(args)` as a call on another program's connection or listener, or `None` when it is not one: not a
    /// socket wait (`recvmsg` keeps its refusal), a guest-non-blocking call, `MSG_DONTWAIT`, a length of 0, an accept with an
    /// in-program connection pending, or a descriptor that is neither an outside end nor a listener.
    fn outside_call(&self, num: u64, args: [u64; 8]) -> Option<OutCall> {
        use retrace_arch::*;
        if !is_socket_wait(num) || matches!(num, 27 | 401) { return None; }
        let fd = args[0];
        if matches!(num, SYS_ACCEPT | SYS_ACCEPT_NOCANCEL) {
            let id = self.gkq.listener_of(fd)?;
            return (self.gkq.listener_nonblock(id) == Some(false) && self.gkq.tcp_pending(id) == 0).then_some(OutCall::Accept { id });
        }
        if self.gkq.outside_nonblock(fd) != Some(false) { return None; }
        let read = matches!(num, SYS_READ | SYS_READ_NOCANCEL | SYS_RECVFROM | SYS_RECVFROM_NOCANCEL | SYS_READV | SYS_READV_NOCANCEL);
        let (flags, len, msg) = match num {
            SYS_READ | SYS_READ_NOCANCEL | SYS_WRITE | SYS_WRITE_NOCANCEL => (0, args[2], false),
            SYS_RECVFROM | SYS_RECVFROM_NOCANCEL | SYS_SENDTO | 413 => (args[3], args[2], false),
            SYS_READV | SYS_READV_NOCANCEL | SYS_WRITEV | SYS_WRITEV_NOCANCEL => (0, self.iov_total(args[1], args[2])?, false),
            28 | 402 => {
                let h = self.read_va_checked(args[1], 48)?;
                let cnt = u64::from(u32::from_le_bytes(h[24..28].try_into().unwrap()));
                (args[2], self.iov_total(u64::from_le_bytes(h[16..24].try_into().unwrap()), cnt)?, true)
            }
            _ => return None,
        };
        if flags & MSG_DONTWAIT != 0 || len == 0 { return None; }
        Some(if read { OutCall::Read { waitall: (flags & MSG_WAITALL != 0).then_some(len), peek: flags & MSG_PEEK != 0 } }
             else if msg { OutCall::Msg { len } } else { OutCall::Write { len } })
    }

    /// M66, both sides: does whether this call parks depend on the host? Decided from the model, so replay knows to read the
    /// recording for it (`ParkVerdict::Recorded`). True for a blocking accept with no in-program connection pending, and for a
    /// blocking read or write family call on an outside connection.
    pub fn park_needs_recording(&self, num: u64, args: [u64; 8]) -> bool { self.outside_call(num, args).is_some() }

    /// M65 §3e, M66: a blocking socket call that would wait parks its thread instead of being forwarded (or refused): the thread
    /// blocks as `SockAccept`, `SockRecv` or `SockSend`, its `ELR_EL1` is rewound onto the `svc`, and a result other than `Park::No`
    /// tells the caller to resume it (`set_x0_err_and_return(args[0], false)`), which leaves it on its own `svc` with its own
    /// `x0`. It re-issues the call when it is woken; the call then runs the same rules again, on whatever the model, and on record the
    /// host, holds by then. Record appends a landmark (`NetNote::Parked` or `OutsideParked`; no return, no writes) and replay
    /// consumes it; both call this first for every syscall.
    ///
    /// - **An in-program end** decides from the model, whatever the verdict (`park_in_program`): the answer is a pure function of
    ///   the program's own calls, and replay compares it with the recording.
    /// - **Another program's connection, or a listener with no in-program connection pending** (`outside_call`): whether it waits
    ///   depends on the host. With `Decide` (record) the host is asked without waiting; `Recorded` (replay) is the recording's answer.
    ///   The call parks when the host has nothing for it: an accept with nothing queued (`outside_held` and the host's queue), a
    ///   read with no byte, a `MSG_WAITALL` read the host holds less for than the kernel would copy (`outside_waitall_piece`: it goes in
    ///   pieces, each taken without waiting and counted in `recv_done`), a write that fit part of its bytes or none (the part
    ///   went in a non-blocking piece, counted in `send_done` as M65's pieces are). A write that fit whole is answered by the
    ///   decision itself, which leaves the answer for the write arm (`slots.answer`) and returns `Park::No`.
    /// - `sendmsg` parks whole; one the host took part of is a wall by value, because its message's buffers are not translated.
    pub fn park_socket_call(&mut self, num: u64, args: [u64; 8], verdict: ParkVerdict) -> Result<Park, String> {
        // A park decision's answer belongs to the call it was made for (record: the arm that follows takes it at once).
        self.net_held.slots.answer = None;
        self.net_held.slots.read_answer = None;
        self.net_held.slots.park_writes.clear();
        // A `MSG_WAITALL` length belongs to the read this thread is parked in. Any later call by the thread (the re-issued read, an
        // accept, a write) finds it gone, so a completed or timed-out read leaves nothing behind (a wake clears it too).
        let tid = self.threads.current();
        self.net_held.slots.waitall.remove(&tid);
        if !retrace_arch::is_socket_wait(num) || matches!(num, 27 | 401) { return Ok(Park::No); }
        if let Some(kind) = self.outside_call(num, args) { return self.park_outside(num, args, kind, verdict); }
        Ok(if self.park_in_program(num, args)? { Park::InProgram } else { Park::No })
    }

    /// The decision of `park_socket_call` for another program's connection or listener.
    fn park_outside(&mut self, num: u64, args: [u64; 8], kind: OutCall, verdict: ParkVerdict) -> Result<Park, String> {
        let (tid, fd) = (self.threads.current(), args[0]);
        let sent = match verdict {
            ParkVerdict::Recorded(None) => return Ok(Park::No),
            ParkVerdict::Recorded(Some(sent)) => sent,
            ParkVerdict::Decide => {
                if self.stall.is_none() { return Err(format!("syscall {num} on fd {fd} waits on another program, and only record can ask the host")); }
                match self.outside_decide(num, args, kind)? { Some(sent) => sent, None => return Ok(Park::No) }
            }
        };
        match kind {
            OutCall::Accept { .. } | OutCall::Msg { .. } | OutCall::Read { waitall: None, .. } | OutCall::Read { peek: true, .. } if sent != 0 =>
                return Err(format!("the recording parked syscall {num} on fd {fd} after {sent} bytes, but this call has no piece to send")),
            OutCall::Write { len } if self.send_skip() + sent >= len =>
                return Err(format!("the recording parked a write of {len} bytes on fd {fd} after {} bytes, which is all of it", self.send_skip() + sent)),
            OutCall::Read { waitall: Some(len), .. } if self.recv_skip() + sent >= len =>
                return Err(format!("the recording parked a read of {len} bytes on fd {fd} after {} bytes, which is all of it", self.recv_skip() + sent)),
            _ => {}
        }
        match kind {
            OutCall::Accept { .. } => self.park(thread::BlockReason::SockAccept { fd }, num, 0),
            OutCall::Read { .. } => {
                if sent > 0 {
                    // The piece is a read of its own on the stream, at the offset the end has reached, and part of the call (as a write's).
                    let done = self.recv_skip();
                    self.log_stream_op(num, args, done, sent);
                    self.gkq.note_read(fd, sent)?;
                    self.sockpark.recv_done.insert(tid, done + sent);
                }
                let deadline = self.gkq.outside_timeo(fd, false).map(|t| self.now_guest().saturating_add(t));
                self.park(thread::BlockReason::SockRecv { fd, deadline }, num, 0);
            }
            OutCall::Write { .. } | OutCall::Msg { .. } => {
                if sent > 0 {
                    // The piece is a write of its own on the stream, at the offset the end has reached (M65 D9), and part of the call.
                    let done = self.send_skip();
                    self.log_stream_op(num, args, done, sent);
                    // M66: counted now, as an in-program end's piece is, so the call's own landmark counts the rest and the offsets add up.
                    self.gkq.note_write(fd, sent)?;
                    self.sockpark.send_done.insert(tid, done + sent);
                }
                let deadline = self.gkq.outside_timeo(fd, true).map(|t| self.now_guest().saturating_add(t));
                self.park(thread::BlockReason::SockSend { fd, deadline }, num, 0);
            }
        }
        Ok(Park::Outside { sent })
    }

    /// Record only: ask the host whether the call waits. `Some(sent)`: it does, after `sent` bytes went in a piece. `None`: it does
    /// not, and whatever the host held for it, the forward that follows takes (a read, an accept) or the decision already took
    /// (a write that fit whole, a `sendmsg`: its answer is in `slots.answer`).
    fn outside_decide(&mut self, num: u64, args: [u64; 8], kind: OutCall) -> Result<Option<u64>, String> {
        let (tid, fd) = (self.threads.current(), args[0]);
        let Some(h) = self.fds.host(fd) else { return Ok(None) };
        match kind {
            OutCall::Accept { id } => {
                if self.net_held.outside_held_for(id) { return Ok(None); }
                Ok((!host_ready(h, libc::POLLIN, None)).then_some(0))
            }
            // A `MSG_WAITALL` read goes in pieces, as the kernel does it for a length the receive buffer cannot hold.
            OutCall::Read { waitall: Some(len), peek: false } => self.outside_waitall_piece(num, args, h, len),
            OutCall::Read { waitall, .. } => {
                let parks = !host_ready(h, libc::POLLIN, waitall);
                // Only a read that parks keeps its length, for as long as it is parked (`look_host` judges the wake by it).
                if let (true, Some(len)) = (parks, waitall) { self.net_held.slots.waitall.insert(tid, len); }
                Ok(parks.then_some(0))
            }
            OutCall::Write { len } => self.outside_write_piece(num, args, h, len),
            OutCall::Msg { len } => self.outside_sendmsg(num, args, h, len),
        }
    }

    /// Record only: a blocking write on another program's connection, tried once on the host without waiting. The calls the box
    /// could not forward (a bad buffer, an entry it cannot translate) are not tried: the arm that follows answers them.
    fn outside_write_piece(&mut self, num: u64, args: [u64; 8], h: i32, len: u64) -> Result<Option<u64>, String> {
        let done = self.send_skip();
        let remaining = len.checked_sub(done).ok_or_else(|| format!(
            "a parked write on guest fd {} has moved {done} bytes of a call of {len}", args[0]))?;
        let writev = matches!(num, SYS_WRITEV | SYS_WRITEV_NOCANCEL);
        if writev {
            if !matches!(self.iovec_prepare(num, args)?, IovPrep::Forward { partial: false, reader: false, .. }) { return Ok(None); }
        } else if self.prepare_forward_pointers(num, &args).is_err() {
            return Ok(None);
        }
        set_host_nonblock(h, true);
        let tried = if writev {
            self.guest_iovec(num, args, done, None).map(|(ret, err, ..)| (ret, err))
        } else {
            let mut host = args;
            host[1] = args[1] + done;
            host[2] = remaining;
            let (ret, _ret1, err, _writes) = self.forward_and_diff(num, host);
            Ok((if err { ret } else { ret + done }, err))
        };
        set_host_nonblock(h, false);
        let (ret, err) = tried?;
        if err && ret == retrace_arch::EWOULDBLOCK { return Ok(Some(0)); }
        if err || ret >= len {
            // The host's own answer: the whole write, or an error (the peer closed meanwhile).
            self.net_held.slots.answer = Some((ret, err));
            return Ok(None);
        }
        Ok(Some(ret - done))
    }

    /// Record only: a blocking `recv(MSG_WAITALL)` of `len` bytes on another program's connection (the call as the guest wrote it, so after
    /// `recv_skip` bytes of it went into the guest's buffer in earlier pieces), decided on the host without waiting.
    ///
    /// Measured natively (macOS 27.2, `waitall.c` in the final fix report): for a length above the socket's receive buffer the kernel copies
    /// bytes as they arrive and returns the whole length, or the count it had when the peer closes or `SO_RCVTIMEO` runs out (EAGAIN when it
    /// had none); for a length the buffer can hold it copies nothing until the whole length is there, so a timeout is EAGAIN with the bytes
    /// still in the socket, and the peer's close returns what is there. Waiting for the whole length at once, as this did before, is
    /// right for the second and a deadlock for the first (the peer cannot finish, and so cannot close, until the reader drains the buffer).
    ///
    /// So a call that has taken a piece, or asks for more than the buffer holds, is **ready at the first byte** (or the end of the
    /// connection), and a piece is every byte the host holds, taken with a non-blocking `recv` into the buffer after the bytes already
    /// taken. A piece that fills the length, or that leaves the peer's end with nothing more to come, answers the call (`read_answer`,
    /// `Ok(None)`); any other piece parks the thread for the rest (`Ok(Some(taken))`, the bytes in `park_writes`), and the re-issued call
    /// starts here again. A call that waits for the whole length parks without taking anything (and keeps its length in `waitall`).
    /// A call that has taken a piece and finds the host with nothing more and the connection at its end answers with what it took, and
    /// leaves the end (a reset's `ECONNRESET`) for the next call to meet, as the kernel does.
    fn outside_waitall_piece(&mut self, num: u64, args: [u64; 8], h: i32, len: u64) -> Result<Option<u64>, String> {
        let (tid, fd) = (self.threads.current(), args[0]);
        let done = self.recv_skip();
        let remaining = len.checked_sub(done).ok_or_else(|| format!(
            "a parked read on guest fd {fd} has taken {done} bytes of a call of {len}"))?;
        if self.prepare_forward_pointers(num, &args).is_err() { return Ok(None); }
        let streaming = done > 0 || remaining > host_rcvbuf(h);
        let (have, ended) = host_holds(h);
        let finish = |this: &mut Self, ret: u64, err: bool, writes: Vec<Region>| { this.net_held.slots.read_answer = Some((ret, err, writes)); Ok(None) };
        if done > 0 && have == 0 && ended { return finish(self, done, false, Vec::new()); }
        if !(ended || have > 0 && (streaming || have >= remaining)) {
            if !streaming { self.net_held.slots.waitall.insert(tid, len); }
            return Ok(Some(0));
        }
        // Take what the host holds, never more than the call still wants and never waiting. `MSG_WAITALL` is left off: the descriptor does not wait.
        let mut host = args;
        host[1] = args[1] + done;
        host[2] = remaining.min(have.max(1));
        host[3] = args[3] & !MSG_WAITALL;
        set_host_nonblock(h, true);
        let (ret, _ret1, err, writes) = self.forward_and_diff(num, host);
        set_host_nonblock(h, false);
        if err && ret == retrace_arch::EWOULDBLOCK {
            if !streaming { self.net_held.slots.waitall.insert(tid, len); }
            return Ok(Some(0));
        }
        // The host's own error answers a call that took nothing; one that took a piece is answered with the piece, as the kernel does.
        if err { return if done > 0 { finish(self, done, false, Vec::new()) } else { finish(self, ret, true, Vec::new()) }; }
        if ret == 0 || ret >= remaining { return finish(self, done + ret, false, writes); }
        // A piece short of the length: the peer's end is the end of the call, and anything else parks for the rest.
        if host_holds(h) == (0, true) {
            return finish(self, done + ret, false, writes);
        }
        self.net_held.slots.park_writes = writes;
        Ok(Some(ret))
    }

    /// Bytes of the current thread's blocking `recv(MSG_WAITALL)` already taken while it was parked (0 for any other call).
    pub fn recv_skip(&self) -> u64 { self.sockpark.recv_done.get(&self.threads.current()).copied().unwrap_or(0) }

    /// Replay: where the buffer of the parked `recv(MSG_WAITALL)` piece of `sent` bytes (already counted in `recv_skip`) lies, as the guest
    /// addresses `[lo, hi)` from the piece's first byte to the end of the call's buffer. `None` for a call whose park records no bytes of its
    /// own. The one definition of that window, for the check of a park landmark's writes (`park_writes_fit` in `retrace-core`).
    pub fn park_piece_window(&self, num: u64, args: [u64; 8], sent: u64) -> Option<(u64, u64)> {
        let OutCall::Read { waitall: Some(len), peek: false } = self.outside_call(num, args)? else { return None };
        let lo = args[1].checked_add(self.recv_skip().checked_sub(sent)?)?;
        Some((lo, args[1].checked_add(len)?))
    }

    /// Record only: the answer the park decision made for a `recv(MSG_WAITALL)` it finished, taken: `(ret, err, writes)`.
    pub fn take_outside_read_answer(&mut self) -> Option<(u64, bool, Vec<Region>)> { self.net_held.slots.read_answer.take() }

    /// Record only: the bytes the park decision took in a piece before it parked, taken, for the park landmark's writes.
    pub fn take_park_writes(&mut self) -> Vec<Region> { std::mem::take(&mut self.net_held.slots.park_writes) }

    /// Record only: a blocking `sendmsg` on another program's connection, tried once on the host without waiting, as a plain `send` of
    /// the bytes its iovec names. One that carries a name or control data is the old forward's. One the host took part of cannot go in
    /// pieces (its message's buffers are not translated), so it is a wall.
    fn outside_sendmsg(&mut self, num: u64, args: [u64; 8], h: i32, len: u64) -> Result<Option<u64>, String> {
        let fd = args[0];
        if self.prepare_forward_pointers(num, &args).is_err() { return Ok(None); }
        let Some(hdr) = self.read_va_checked(args[1], 48) else { return Ok(None) };
        let (name, control) = (u64::from_le_bytes(hdr[0..8].try_into().unwrap()), u64::from_le_bytes(hdr[32..40].try_into().unwrap()));
        if name != 0 || control != 0 { return Ok(None); }
        let Some(spans) = self.stream_spans(num, args, 0, len) else { return Ok(None) };
        let mut buf = Vec::with_capacity(len as usize);
        for (va, n) in spans {
            let Some(b) = self.read_va_checked(va, n as usize) else { return Ok(None) };
            buf.extend_from_slice(&b);
        }
        let t0 = host_ticks();
        // The descriptor is made non-blocking for the call: xnu's `MSG_DONTWAIT` does not keep a large `send` on a blocking socket
        // from waiting (measured: a 4 MiB send to a peer that does not read blocks).
        set_host_nonblock(h, true);
        // SAFETY: `buf` is retrace's own buffer of `buf.len()` bytes, alive for the call; `h` is a connected socket.
        let n = unsafe { libc::send(h, buf.as_ptr() as *const libc::c_void, buf.len(), (args[2] as i32) | libc::MSG_DONTWAIT) };
        let errno = if n < 0 { std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u64 } else { 0 };
        set_host_nonblock(h, false);
        self.host_clock = self.host_clock.wrapping_add(host_ticks().wrapping_sub(t0));
        if n < 0 {
            if errno == retrace_arch::EWOULDBLOCK { return Ok(Some(0)); }
            self.net_held.slots.answer = Some((errno, true));
            return Ok(None);
        }
        if (n as u64) < len {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!(
                "sendmsg on fd {fd}, connected to a program outside this one, would have to go in pieces: its message's buffers are not translated")));
        }
        self.net_held.slots.answer = Some((n as u64, false));
        Ok(None)
    }

    /// Record only: the answer a park decision left for the write that follows it (see `outside_write_piece`), taken.
    pub fn take_outside_answer(&mut self) -> Option<(u64, bool)> { self.net_held.slots.answer.take() }

    /// Record only: before a guest-blocking call on another program's connection or listener is forwarded, its host descriptor is
    /// made non-blocking, so a host that changed its mind since the look (a connection reset before the `accept`) answers `EAGAIN`
    /// where it would wait. Returns the descriptor to hand `outside_forward_end`, or `None` when the call is no such call.
    pub fn outside_forward_begin(&self, num: u64, args: [u64; 8]) -> Option<i32> {
        self.stall.as_ref()?;
        self.outside_call(num, args)?;
        let h = self.fds.host(args[0])?;
        set_host_nonblock(h, true);
        Some(h)
    }

    /// Record only: the host descriptor `outside_forward_begin` made non-blocking is blocking again, as the guest left it. An `accept`
    /// that returned a connection made it while the listener was non-blocking, and the new socket inherits that (T0-accept), so it is
    /// made blocking too: the program's listener was blocking.
    pub fn outside_forward_end(&self, h: Option<i32>, num: u64, ret: u64, err: bool) {
        let Some(h) = h else { return };
        set_host_nonblock(h, false);
        if !err && matches!(num, retrace_arch::SYS_ACCEPT | retrace_arch::SYS_ACCEPT_NOCANCEL) {
            if let Some(n) = self.fds.host(ret) { set_host_nonblock(n, false); }
        }
    }

    /// Record only, after a forward made non-blocking: the host answered `EAGAIN` to a call the guest made blocking, which means its
    /// readiness went away between the look and the call. A read or accept parks again (a second `OutsideParked` landmark) rather than
    /// answering the guest an error it never had; `true` means the thread parked and the caller appends that landmark. A write the park
    /// decision could not try on the host is a wall (below).
    pub fn outside_reparks(&mut self, num: u64, args: [u64; 8], ret: u64, err: bool) -> Result<bool, String> {
        if !err || ret != retrace_arch::EWOULDBLOCK || self.stall.is_none() { return Ok(false); }
        let Some(kind) = self.outside_call(num, args) else { return Ok(false) };
        if matches!(kind, OutCall::Write { .. } | OutCall::Msg { .. }) {
            // A blocking write the park decision could try on the host parks there when the host has no room (`outside_write_piece`), so
            // this is a call it could not try: a `writev` whose iovec has an unreachable entry after the first, or a `sendmsg` with a
            // name or control data. Measured natively (macOS 27.2): the first never waits, whatever the socket holds, since the kernel
            // queues the first entry's bytes and answers EFAULT at once; parking would wait where the program does not, and answering
            // the host's EAGAIN is not what the program gets. Neither is reproduced, and a blocking call must not see EAGAIN: a wall.
            let what = retrace_arch::syscall_display(num);
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!(
                "{what} on fd {}, connected to a program outside this one, found the other end's socket full in a call retrace cannot send in \
                 pieces ({}): natively {}",
                args[0] as u32,
                if matches!(kind, OutCall::Msg { .. }) { "its message carries a name or control data" } else { "an entry after the first is unreachable" },
                if matches!(kind, OutCall::Msg { .. }) { "the call waits for room" } else { "the kernel queues the first entry's bytes and answers EFAULT at once" })));
        }
        if let OutCall::Read { waitall: Some(len), peek: true } = kind { self.net_held.slots.waitall.insert(self.threads.current(), len); }
        self.park_outside(num, args, kind, ParkVerdict::Recorded(Some(0)))?;
        Ok(true)
    }

    /// M65 §3e: a blocking call on an in-program TCP end, or on a guest listener an in-program connection is pending on, that
    /// would wait for another thread of the program parks its thread. Decided from the model alone.
    ///
    /// Returns `Ok(false)` unless every condition holds: the call is one `is_socket_wait` lists (not `recvmsg` or
    /// `sendmsg`, which keep their refusals), the descriptor is an in-program TCP end (never an
    /// outside end, a pipe or a socket pair), the call is blocking (neither the end's `O_NONBLOCK` nor
    /// `MSG_DONTWAIT`), and it would wait:
    /// - read family: a length over 0 and `gkq::tcp_read_waits`;
    /// - write family: `remaining = len - send_done` is over the room `TCP_CAPACITY - peer_unread`, on an end that
    ///   can still wait (`tcp_write_waits`). With room of `TCP_LOWAT` or more, a piece of `room` bytes is written
    ///   first (the host's write on record, `note_write` on both) and counted in `send_done`. A piece that resets the
    ///   writer (its peer shut its read side) leaves nothing to wait for: the call returns `Ok(false)` at once, after the
    ///   piece, and goes on to the host, which answers `EPIPE` as it does a write woken by its peer's close.
    fn park_in_program(&mut self, num: u64, args: [u64; 8]) -> Result<bool, String> {
        if !retrace_arch::is_socket_wait(num) || matches!(num, 27 | 401 | 28 | 402) { return Ok(false); }
        let (tid, fd) = (self.threads.current(), args[0]);
        // An accept parks only on another program (`outside_call`); with an in-program connection pending it does not.
        if matches!(num, retrace_arch::SYS_ACCEPT | retrace_arch::SYS_ACCEPT_NOCANCEL) { return Ok(false); }
        let read = matches!(num, retrace_arch::SYS_READ | retrace_arch::SYS_READ_NOCANCEL | retrace_arch::SYS_RECVFROM
            | retrace_arch::SYS_RECVFROM_NOCANCEL | SYS_READV | SYS_READV_NOCANCEL);
        let (flags, len) = match num {
            retrace_arch::SYS_READ | retrace_arch::SYS_READ_NOCANCEL | retrace_arch::SYS_WRITE | retrace_arch::SYS_WRITE_NOCANCEL =>
                (0, ParkLen::Direct(args[2])),
            retrace_arch::SYS_RECVFROM | retrace_arch::SYS_RECVFROM_NOCANCEL | retrace_arch::SYS_SENDTO | 413 =>
                (args[3], ParkLen::Direct(args[2])),
            _ => (0, ParkLen::Iov(args[1], args[2])),
        };
        let Some(e) = self.gkq.io_end(fd).filter(|e| e.tcp && !e.external) else { return Ok(false) };
        if e.nonblock || flags & MSG_DONTWAIT != 0 { return Ok(false); }
        let len = match len {
            ParkLen::Direct(n) => n,
            ParkLen::Iov(va, cnt) => match self.iov_total(va, cnt) { Some(n) => n, None => return Ok(false) },
        };
        if len == 0 { return Ok(false); }
        if read {
            if self.gkq.tcp_read_waits(fd) != Some(true) { return Ok(false); }
            let deadline = e.rcvtimeo.map(|t| self.now_guest().saturating_add(t));
            self.park(thread::BlockReason::SockRecv { fd, deadline }, num, 0);
            return Ok(true);
        }
        // The write family.
        if !self.gkq.tcp_write_waits(fd) { return Ok(false); }
        let Some(held) = e.held else { return Ok(false) };
        let done = self.send_skip();
        let remaining = len.checked_sub(done).ok_or_else(|| format!(
            "a parked write on guest fd {fd} has moved {done} bytes of a call of {len}"))?;
        let room = gkq::TCP_CAPACITY.saturating_sub(held);
        if remaining <= room { return Ok(false); }
        // The call must be one the box could forward: its buffer reachable, its entries too.
        if matches!(num, SYS_WRITEV | SYS_WRITEV_NOCANCEL) {
            if !matches!(self.iovec_prepare(num, args)?, IovPrep::Forward { partial: false, reader: false, .. }) { return Ok(false); }
        } else if self.prepare_forward_pointers(num, &args).is_err() {
            return Ok(false);
        }
        let need = if room >= gkq::TCP_LOWAT {
            // A piece now, then wait for the reader. The piece activates the peer's knotes as a write of that size does.
            if self.stall.is_some() { self.host_write_exact(num, args, done, room)?; }
            // M65 D9: the piece is a write of its own on the stream, at the offset the end has reached.
            self.log_stream_op(num, args, done, room);
            self.gkq.note_write(fd, room)?;
            self.sockpark.send_done.insert(tid, done + room);
            self.wake_kevent_waiters()?;
            self.wake_poll_waiters()?;
            self.wake_socket_waiters()?;
            // M65 10d (measured, shutrdbig): a piece to an end that shut its read side resets the writer (`note_write`), so
            // there is no room to wait for: no reader will ever make it. Parking here would wait for a wake nothing can
            // make (the alarm ended the run). The call goes on to the host, which answers `EPIPE` as natively, exactly as
            // a write woken by its peer's close does.
            if !self.gkq.tcp_write_waits(fd) { return Ok(false); }
            (remaining - room).min(gkq::TCP_LOWAT)
        } else {
            remaining.min(gkq::TCP_LOWAT)
        };
        let deadline = e.sndtimeo.map(|t| self.now_guest().saturating_add(t));
        self.park(thread::BlockReason::SockSend { fd, deadline }, num, need);
        Ok(true)
    }

    /// Block the current thread as `reason` and rewind its `ELR_EL1` onto the `svc` (`park_on_svc`'s two moves).
    fn park(&mut self, reason: thread::BlockReason, num: u64, need: u64) {
        self.sockpark.parked.insert(self.threads.current(), (num, need));
        self.park_on_svc_as(reason);
    }

    /// M65 §3e: wake every thread parked in a socket call whose condition the model now meets, in thread order. It
    /// runs at the end of `note_fd_effects` on both sides, and after a parked write's piece. The woken thread is
    /// only made runnable: it is still on its `svc` and issues the call again.
    /// - `SockAccept`: a connection is pending, or the listener is gone (the call then answers its own error);
    /// - `SockRecv`: unread bytes, the peer closed or shut its write side, an error, or the end is gone;
    /// - `SockSend`: the room is what the write needs (the lower of what is left and `TCP_LOWAT`), or the end can no
    ///   longer wait (the peer closed or reset it), where the call goes to the host and records its answer.
    pub(crate) fn wake_socket_waiters(&mut self) -> Result<(), String> {
        for (tid, reason) in self.threads.sock_waiters() {
            use thread::BlockReason as B;
            let go = match reason {
                B::SockAccept { fd, .. } => self.gkq.listener_of(fd).is_none_or(|id| self.gkq.tcp_pending(id) > 0),
                // M66: a wait on another program's connection ends at an outside wake (or its deadline), never by what the model holds.
                B::SockRecv { fd, .. } | B::SockSend { fd, .. } if self.gkq.is_outside(fd) => false,
                B::SockRecv { fd, .. } => self.gkq.tcp_read_waits(fd) != Some(true),
                B::SockSend { fd, .. } => {
                    let need = self.sockpark.parked.get(&tid).map_or(0, |p| p.1);
                    !self.gkq.tcp_write_waits(fd)
                        || self.gkq.io_end(fd).and_then(|e| e.held).is_none_or(|h| gkq::TCP_CAPACITY.saturating_sub(h) >= need)
                }
                _ => unreachable!("sock_waiters lists only socket reasons"),
            };
            if go {
                self.sockpark.parked.remove(&tid);
                self.threads.wake(tid)?;
            }
        }
        Ok(())
    }

    /// M65 §3e (T0-timeo): `tid`'s parked socket call reached its deadline. The thread leaves the call: its pc moves
    /// past the `svc` (undoing the rewind) and the answer is native's: `EAGAIN` for a read, and for a write the bytes
    /// it already moved, or `EAGAIN` if none. Below the trace, so a refusal panics with its text on both sides.
    pub(crate) fn sock_timed_out(&mut self, tid: usize) {
        let send = matches!(self.threads.state_of(tid), thread::ThreadState::Blocked(thread::BlockReason::SockSend { .. }));
        self.sockpark.parked.remove(&tid);
        let done = self.sockpark.send_done.remove(&tid).unwrap_or(0);
        // M66: a `recv(MSG_WAITALL)` that took pieces answers them at its timeout, as the kernel does (EAGAIN when it took none).
        let taken = self.sockpark.recv_done.remove(&tid).unwrap_or(0);
        let (ret, err) = if send && done > 0 { (done, false) } else if !send && taken > 0 { (taken, false) } else { (retrace_arch::EWOULDBLOCK, true) };
        self.deliver_wake(tid, ret, err, &[]).unwrap_or_else(|m| panic!("{m}"));
        if tid == self.threads.current() {
            let pc = self.vcpu.get_reg(reg::PC).unwrap();
            self.vcpu.set_reg(reg::PC, pc + 4).unwrap();
            let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
            self.vcpu.set_sys(sysreg::ELR_EL1, elr + 4).unwrap();
        } else {
            let ctx = self.threads.ctx_mut(tid);
            ctx.regs.pc += 4;
            ctx.elr += 4;
        }
    }

    /// The syscall number a thread parked in a socket call re-issues, for the raise's refusal text.
    pub(crate) fn parked_call(&self, tid: usize) -> Option<u64> { self.sockpark.parked.get(&tid).map(|p| p.0) }

    /// M66: the `recv(MSG_WAITALL)` the current thread's landmark finishes had `done` bytes taken while it was parked, counted into its
    /// return. Cleared here, as `take_send_done` clears a write's.
    pub(crate) fn take_recv_done(&mut self, num: u64) -> u64 {
        if !matches!(num, retrace_arch::SYS_RECVFROM | retrace_arch::SYS_RECVFROM_NOCANCEL) { return 0; }
        self.sockpark.recv_done.remove(&self.threads.current()).unwrap_or(0)
    }

    /// M65 §3e: the write the current thread's landmark finishes had `done` bytes moved while it was parked.
    /// Cleared here, so a call that failed, or a thread that never parked, leaves nothing behind.
    pub(crate) fn take_send_done(&mut self, num: u64) -> u64 {
        if !matches!(num, retrace_arch::SYS_WRITE | retrace_arch::SYS_WRITE_NOCANCEL | SYS_WRITEV | SYS_WRITEV_NOCANCEL
            | retrace_arch::SYS_SENDTO | 413) { return 0; }
        self.sockpark.send_done.remove(&self.threads.current()).unwrap_or(0)
    }
}

// M65 D9: the debugger's stream log. `stream_log` is `None` unless a debugger pass enabled it, which only replay does;
// nothing here changes the model, and nothing reads the log to decide an answer, a schedule or a comparison.
impl Box_ {
    /// The guest buffers of a read- or write-family call as `(address, length)` pairs in order, the first `skip` bytes
    /// left out and no more than `take` kept. `None` when an iovec array or a message header cannot be read.
    fn stream_spans(&self, num: u64, args: [u64; 8], skip: u64, take: u64) -> Option<Vec<(u64, u64)>> {
        use retrace_arch::*;
        let entries: Vec<(u64, u64)> = match num {
            SYS_READ | SYS_READ_NOCANCEL | SYS_WRITE | SYS_WRITE_NOCANCEL | SYS_RECVFROM | SYS_RECVFROM_NOCANCEL | SYS_SENDTO
                | 413 => vec![(args[1], args[2])],
            SYS_READV | SYS_READV_NOCANCEL | SYS_WRITEV | SYS_WRITEV_NOCANCEL => self.stream_iov(args[1], args[2])?,
            // sendmsg: `msg_iov` at +16 and `msg_iovlen` (an int) at +24 of the message header.
            28 | 402 => {
                let hdr = self.read_va_checked(args[1], 32)?;
                self.stream_iov(u64::from_le_bytes(hdr[16..24].try_into().unwrap()),
                                u64::from(u32::from_le_bytes(hdr[24..28].try_into().unwrap())))?
            }
            _ => return None,
        };
        let (mut skip, mut left) = (skip, take);
        let mut out = Vec::new();
        for (base, len) in entries {
            let cut = skip.min(len);
            skip -= cut;
            let n = (len - cut).min(left);
            if n > 0 { out.push((base + cut, n)); left -= n; }
        }
        Some(out)
    }

    fn stream_iov(&self, va: u64, cnt: u64) -> Option<Vec<(u64, u64)>> {
        let cnt = cnt as i32;
        if cnt <= 0 || cnt as u64 > retrace_arch::IOV_MAX { return None; }
        Some(iov::decode(&self.read_va_checked(va, cnt as usize * 16)?))
    }

    /// M65 D9: whether guest descriptor `fd` is a stream end in the model (see `GuestKqueues::is_stream_fd`).
    pub fn is_stream_fd(&self, fd: u64) -> bool { self.gkq.is_stream_fd(fd) }

    /// Append an op for the call `num` on `args[0]` to the stream log, when it is on and the descriptor is a stream: the
    /// offset is the end's own counter now, so it must run before the call is counted. `skip` is what an earlier piece
    /// of a parked write already logged, and `n` how many bytes this op covers.
    pub(crate) fn log_stream_op(&mut self, num: u64, args: [u64; 8], skip: u64, n: u64) {
        if self.stream_log.is_none() { return; }
        let fd = args[0];
        if !self.gkq.is_stream_fd(fd) { return; }
        let write = retrace_arch::is_write_syscall(num) || matches!(num, SYS_WRITEV | SYS_WRITEV_NOCANCEL | retrace_arch::SYS_SENDTO | 413 | 28 | 402);
        let op = gkq::StreamOp {
            key: self.gkq.stream_key(fd, write),
            write,
            offset: self.gkq.stream_offset(fd, write),
            spans: self.stream_spans(num, args, skip, n).unwrap_or_default(),
            thread: self.threads.current(),
            fd,
            conn: self.gkq.outside_conn(fd).cloned(),
        };
        self.stream_log.as_mut().expect("checked above").push(op);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M66 (R-T3b-a): the two errnos of a write that met the reset the model predicts, and none other. `tcp_e2e`'s seam rows meet
    /// `EPIPE` every time, so this is the test that holds `ECONNRESET`, the errno the original banner reported ("answered errno 54").
    #[test]
    fn a_write_meets_the_predicted_reset_as_epipe_or_econnreset_and_no_other_errno() {
        assert!(is_reset_errno(libc::EPIPE as u64), "EPIPE: the end was already closed");
        assert!(is_reset_errno(libc::ECONNRESET as u64), "ECONNRESET: the reset landed mid-write");
        for (name, errno) in [("EAGAIN", libc::EAGAIN), ("EBADF", libc::EBADF), ("EINTR", libc::EINTR), ("ECONNREFUSED", libc::ECONNREFUSED),
                              ("ETIMEDOUT", libc::ETIMEDOUT), ("ENOTCONN", libc::ENOTCONN), ("EFAULT", libc::EFAULT)] {
            assert!(!is_reset_errno(errno as u64), "{name} is no reset");
        }
        assert!(!is_reset_errno(0), "no error is no reset");
    }

    #[test]
    fn ticks_become_host_milliseconds_rounded_up_and_capped() {
        let tps = stall::TICKS_PER_SEC;
        assert_eq!(ticks_to_ms(0), 0, "a deadline already past is only looked at");
        assert_eq!(ticks_to_ms(1), 1);
        assert_eq!(ticks_to_ms(tps / 1000), 1);
        assert_eq!(ticks_to_ms(tps / 1000 + 1), 2);
        assert_eq!(ticks_to_ms(tps), 1000);
        assert_eq!(ticks_to_ms(u64::MAX), i32::MAX, "poll's limit");
    }

    /// A connected loopback TCP pair: `(a, b)`, `b` the end the tests look at.
    fn tcp_pair() -> (std::net::TcpStream, std::net::TcpStream) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (b, _) = l.accept().unwrap();
        (a, b)
    }

    /// The host's unread count and receive buffer size, which a `recv(MSG_WAITALL)`'s decision reads (`outside_waitall_piece`): the count
    /// follows the bytes written and read, and the buffer is a size no length below it fits in pieces.
    #[test]
    fn the_hosts_unread_count_follows_the_bytes_and_its_receive_buffer_is_a_size() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        let (mut a, mut b) = tcp_pair();
        let h = b.as_raw_fd();
        assert_eq!(host_unread(h), 0);
        a.write_all(&[7u8; 1000]).unwrap();
        let start = host_ticks();
        while host_unread(h) < 1000 { assert!(host_ticks() - start < 5 * stall::TICKS_PER_SEC, "1000 bytes never arrived"); }
        let mut got = [0u8; 400];
        b.read_exact(&mut got).unwrap();
        assert_eq!(host_unread(h), 600);
        assert!(host_rcvbuf(h) >= 1024, "a socket's receive buffer is a real size: {}", host_rcvbuf(h));
    }

    /// A peer that sends and closes at once: where its end is seen, its bytes are too. A `recv(MSG_WAITALL)` that took pieces answered the program
    /// with fewer bytes than were sent, where the last of them and the end came between the two questions.
    #[test]
    fn the_end_of_a_connection_is_not_seen_without_its_last_bytes() {
        use std::os::fd::AsRawFd;
        for round in 0..400 {
            let (a, b) = tcp_pair();
            // SAFETY: the child calls only `write`, `shutdown` and `_exit`, on a buffer of its own. The `shutdown` ends the connection right after the bytes, as a
            // `close` does, though this process holds `a` too.
            let peer = unsafe { libc::fork() };
            assert!(peer >= 0);
            if peer == 0 { unsafe { libc::write(a.as_raw_fd(), [7u8; 16].as_ptr().cast(), 16); libc::shutdown(a.as_raw_fd(), libc::SHUT_RDWR); libc::_exit(0) } }
            let start = host_ticks();
            let have = loop {
                if let (have, true) = host_holds(b.as_raw_fd()) { break have; }
                assert!(host_ticks() - start < 20 * stall::TICKS_PER_SEC, "the end never showed");
            };
            unsafe { libc::waitpid(peer, std::ptr::null_mut(), 0) };
            assert_eq!(have, 16, "round {round}");
        }
    }

    /// A `recv(MSG_WAITALL)` is ready with its whole length held, or once the peer has closed (the host's `POLLHUP`, with the
    /// bytes still unread); any other call is ready at the first byte.
    #[test]
    fn host_ready_counts_a_waitall_recv_by_its_length_or_the_peers_close() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut a, b) = tcp_pair();
        let h = b.as_raw_fd();
        assert!(!host_ready(h, libc::POLLIN, None), "nothing held");
        assert!(!host_ready(h, libc::POLLIN, Some(5)));
        a.write_all(b"lat").unwrap();
        let start = host_ticks();
        while !host_ready(h, libc::POLLIN, None) { assert!(host_ticks() - start < 5 * stall::TICKS_PER_SEC, "3 bytes never arrived"); }
        assert!(!host_ready(h, libc::POLLIN, Some(5)), "3 of 5 bytes is not ready for a MSG_WAITALL of 5");
        assert!(host_ready(h, libc::POLLIN, Some(3)), "all 3 bytes are");
        drop(a);
        let start = host_ticks();
        while !host_ready(h, libc::POLLIN, Some(5)) { assert!(host_ticks() - start < 5 * stall::TICKS_PER_SEC, "the close never showed"); }
        assert!(host_ready(h, libc::POLLOUT, None), "a write is ready while the end has room");
    }
}
