//! M65 task 5a: loopback TCP, the record side. A program that is both the server and the client of a TCP
//! connection is modelled by `gkq`'s TCP model, which both sides keep from the calls' returns and the `NetNote`s
//! on their landmarks. This file is what only record can do, because only record has a host: it learns what
//! replay cannot recompute (a listener's address, a connect's verdict, which connection an accept took) and makes
//! the host agree with the model before a read. Everything here is record-only and guarded by `self.stall` (the
//! guard `sleep_for_child` uses); replay never touches a host descriptor.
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

/// Record-only: the host descriptors of connections record accepted ahead of the guest.
#[derive(Debug, Default)]
pub(crate) struct Held {
    /// Server end id (a pending end of the model) -> the host descriptor of its connection.
    held: BTreeMap<u64, i32>,
    /// Listener id -> connections taken from its host queue that belong to no in-program client.
    outside_held: BTreeMap<u64, VecDeque<HeldOutside>>,
    /// The connection `net_note` just matched, until `net_after` learns the server end the model made for it.
    staged: Option<i32>,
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
    /// The thread a connection from outside the program is granted to (`grant_outside_accept`, at the idle point). Its
    /// next accept does not park and goes to the host, once. Cleared by that accept.
    pub accept_from_host: Option<usize>,
    /// Per parked thread: the syscall number it re-issues, and for a send the room that wakes it.
    parked: BTreeMap<usize, (u64, u64)>,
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
fn ticks_to_ms(ticks: u64) -> i32 {
    (u128::from(ticks) * 1000).div_ceil(u128::from(stall::TICKS_PER_SEC)).min(i32::MAX as u128) as i32
}

fn host_poll(fd: i32, events: i16, ms: i32) -> i16 {
    let mut p = libc::pollfd { fd, events, revents: 0 };
    if unsafe { libc::poll(&mut p, 1, ms) } > 0 { p.revents } else { 0 }
}

/// Poll `pf` for `ticks` of host time (`None`: until one reports), and whether one did. A `poll` that returns early (a
/// signal) does not end the wait: it ends when a descriptor reports or the host clock says the time is up. `revents` are
/// those of the last `poll`. An empty `pf` is a sleep.
fn poll_for(pf: &mut [libc::pollfd], ticks: Option<u64>) -> bool {
    let end = ticks.map(|k| host_ticks().saturating_add(k));
    loop {
        for p in pf.iter_mut() { p.revents = 0; }
        let ms = end.map_or(1000, |e| ticks_to_ms(e.saturating_sub(host_ticks())));
        // SAFETY: `pf` is retrace's own array of `pf.len()` pollfds, alive for the call.
        if unsafe { libc::poll(pf.as_mut_ptr(), pf.len() as libc::nfds_t, ms) } > 0 { return true; }
        if end.is_some_and(|e| host_ticks() >= e) { return false; }
    }
}

/// Is host descriptor `h` ready for a call that waits for `events`? Any report counts (`POLLHUP`, `POLLERR` and `POLLNVAL`
/// too: the call then answers at once). A `recv(MSG_WAITALL)` of `waitall` bytes waits for all of them, so `POLLIN` with
/// fewer is not ready, unless the peer has closed (the host's `POLLHUP`, which it reports with the bytes still unread: the
/// call returns what is there).
fn host_ready(h: i32, events: i16, waitall: Option<u64>) -> bool {
    let r = host_poll(h, events, 0);
    if r == 0 { return false; }
    let Some(len) = waitall else { return true };
    if r & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 { return true; }
    let mut have: libc::c_int = 0;
    // SAFETY: `FIONREAD` stores one `c_int` through the pointer, which is retrace's own local.
    unsafe { libc::ioctl(h, libc::FIONREAD, &mut have) };
    have as u64 >= len
}

/// The timeout the host holds on socket `fd` for reads (`SO_RCVTIMEO`) or writes (`SO_SNDTIMEO`), in synthetic ticks, or
/// `None` when it is unset (a zero `timeval`) or the host cannot say.
fn host_timeo(fd: i32, send: bool) -> Option<u64> {
    let mut tv = libc::timeval { tv_sec: 0, tv_usec: 0 };
    let mut len = std::mem::size_of::<libc::timeval>() as libc::socklen_t;
    let opt = if send { libc::SO_SNDTIMEO } else { libc::SO_RCVTIMEO };
    // SAFETY: `tv` is retrace's own `timeval` and `len` its size, both alive for the call.
    if unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, opt, &mut tv as *mut _ as *mut libc::c_void, &mut len) } != 0 { return None; }
    if tv.tv_sec <= 0 && tv.tv_usec <= 0 { return None; }
    let ticks = (tv.tv_sec.max(0) as u128 * u128::from(stall::TICKS_PER_SEC))
        + (tv.tv_usec.max(0) as u128 * u128::from(stall::TICKS_PER_SEC)).div_ceil(1_000_000);
    Some(ticks.min(u128::from(u64::MAX)) as u64)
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
            Some((id, hfd)) => {
                self.net_held.staged = Some(hfd);
                Ok(Some(NetNote::Connect(ConnectVerdict::InProgram { listener: id })))
            }
            None => outside(),
        }
    }

    /// Accept from the guest listeners on `port` until the connection whose peer is `(mp, ma)`, our own socket's
    /// name, is held (a `[::]` listener reports the v4-mapped form, which `canon` has made one). A listener the
    /// target can reach must hold it, so waiting for it is bounded by `CATCH_UP_SECS` and a miss is a bug; any other
    /// listener of that port is looked at once. Connections taken on the way belong to someone else: outside.
    fn take_ours(&mut self, port: u16, target: [u8; 16], me: (u16, [u8; 16])) -> Result<Option<(u64, i32)>, String> {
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
                        Some((pp, pa, _)) if (pp, pa) == me => return Ok(Some((id, hfd))),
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
        let Some(fd) = self.net_held.staged.take() else { return };
        if let Some(NetNote::Connect(ConnectVerdict::InProgram { listener })) = net {
            if let Some(&end) = self.gkq.pending_ends(*listener).last() {
                self.net_held.held.insert(end, fd);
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
        for e in gone { if let Some(fd) = self.net_held.held.remove(&e) { close_with_reset(fd); } }
        let dead: Vec<u64> = self.net_held.outside_held.keys().copied().filter(|&id| !self.gkq.listener_exists(id)).collect();
        for id in dead { for h in self.net_held.outside_held.remove(&id).unwrap_or_default() { close_with_reset(h.fd); } }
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
            let fd = self.net_held.held.remove(&end)
                .ok_or_else(|| format!("accept on guest fd {lfd}: the model has a pending connection (end {end}) that record holds no host descriptor for"))?;
            let peer = host_name(fd, true).ok_or_else(|| format!("accept on guest fd {lfd}: the host has no peer address for the accepted connection (host fd {fd})"))?;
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
    fn host_write_exact(&mut self, num: u64, args: [u64; 8], skip: u64, n: u64) -> Result<(), String> {
        let fd = args[0];
        if matches!(num, SYS_WRITEV | SYS_WRITEV_NOCANCEL) {
            let (ret, err, _, _) = self.guest_iovec(num, args, skip, Some(n))?;
            return if err || ret != skip + n { Err(format!("writev of {n} bytes (after {skip}) on guest fd {fd}: the host answered ret={ret} err={err}")) } else { Ok(()) };
        }
        let mut done = 0u64;
        while done < n {
            let mut host = args;
            host[1] = args[1] + skip + done;
            host[2] = n - done;
            // A write call's kernel writes into guest memory are none, so the diff's `writes` are ignored.
            let (ret, _ret1, err, _writes) = self.forward_and_diff(num, host);
            if err && ret != retrace_arch::EWOULDBLOCK {
                return Err(format!("write of {} bytes on guest fd {fd}: the model said the host would take them, but it answered errno {ret}", n - done));
            }
            if !err { done += ret; }
            if done < n {
                let h = self.fds.host(fd).ok_or_else(|| format!("write on guest fd {fd}: no host descriptor"))?;
                self.wait_host(fd, h, libc::POLLOUT, "room for the rest of a clipped write", |r| r & libc::POLLOUT != 0)?;
            }
        }
        Ok(())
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
                            ConnectVerdict::Outside { .. } => self.gkq.tcp_outside(fd),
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
                    Some(NetNote::Accepted(AcceptFrom::Outside { .. })) => self.gkq.tcp_accept_outside(fd, ret)?,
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
                && (self.gkq.io_end(fd).is_some_and(|e| e.tcp) || self.gkq.is_plain_socket(fd)) => {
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

impl Box_ {
    /// M65 §3e: a blocking socket call on an in-program TCP end, or on a guest listener, that would wait for another
    /// thread of the program parks its thread instead of being forwarded (or refused): the thread blocks as
    /// `SockAccept`, `SockRecv` or `SockSend`, its `ELR_EL1` is rewound onto the `svc`, and `Ok(true)` tells the
    /// caller to resume it (`set_x0_err_and_return(args[0], false)`), which leaves it on its own `svc` with its own
    /// `x0`. It re-issues the call when `wake_socket_waiters` wakes it; the call then runs the same rules again, on
    /// whatever the model holds by then. Record appends a `NetNote::Parked` landmark (no return, no writes) and replay
    /// consumes it; both call this first for every syscall and decide from the model alone, so the schedule stays a
    /// pure function of the program's own calls.
    ///
    /// Returns `Ok(false)` unless every condition holds: the call is one `is_socket_wait` lists (not `recvmsg` or
    /// `sendmsg`, which keep their refusals), the descriptor is an in-program TCP end or a guest listener (never an
    /// outside end, a pipe or a socket pair), the call is blocking (neither the end's `O_NONBLOCK` nor
    /// `MSG_DONTWAIT`), and it would wait:
    /// - accept: no connection is pending, and the host has not granted this thread one. Record's `outside_held` is
    ///   never consulted, because replay's model cannot see it: the decision must be the same on both sides;
    /// - read family: a length over 0 and `gkq::tcp_read_waits`;
    /// - write family: `remaining = len - send_done` is over the room `TCP_CAPACITY - peer_unread`, on an end that
    ///   can still wait (`tcp_write_waits`). With room of `TCP_LOWAT` or more, a piece of `room` bytes is written
    ///   first (the host's write on record, `note_write` on both) and counted in `send_done`. A piece that resets the
    ///   writer (its peer shut its read side) leaves nothing to wait for: the call returns `Ok(false)` at once, after the
    ///   piece, and goes on to the host, which answers `EPIPE` as it does a write woken by its peer's close.
    pub fn park_socket_call(&mut self, num: u64, args: [u64; 8]) -> Result<bool, String> {
        if !retrace_arch::is_socket_wait(num) || matches!(num, 27 | 401 | 28 | 402) { return Ok(false); }
        let (tid, fd) = (self.threads.current(), args[0]);
        if matches!(num, retrace_arch::SYS_ACCEPT | retrace_arch::SYS_ACCEPT_NOCANCEL) {
            let Some(id) = self.gkq.listener_of(fd) else { return Ok(false) };
            // M65 task 7: the grant is one accept's. It lets this call through whatever the model says, and is spent.
            if self.sockpark.accept_from_host == Some(tid) { self.sockpark.accept_from_host = None; return Ok(false); }
            if self.gkq.listener_nonblock(id) != Some(false) || self.gkq.tcp_pending(id) > 0 { return Ok(false); }
            self.park(thread::BlockReason::SockAccept { fd }, num, 0);
            return Ok(true);
        }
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
        let (ret, err) = if send && done > 0 { (done, false) } else { (retrace_arch::EWOULDBLOCK, true) };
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

    /// M65 §3e: the write the current thread's landmark finishes had `done` bytes moved while it was parked.
    /// Cleared here, so a call that failed, or a thread that never parked, leaves nothing behind.
    pub(crate) fn take_send_done(&mut self, num: u64) -> u64 {
        if !matches!(num, retrace_arch::SYS_WRITE | retrace_arch::SYS_WRITE_NOCANCEL | SYS_WRITEV | SYS_WRITEV_NOCANCEL
            | retrace_arch::SYS_SENDTO | 413) { return 0; }
        self.sockpark.send_done.remove(&self.threads.current()).unwrap_or(0)
    }
}

// M65 task 7: a peer outside the program. Its connections wait in the host's queue, which the model cannot see, so
// the program may not wait on one while its own clock runs: which of the connection and a timer comes first would
// need an order recorded. With nothing else able to run and no deadline, one waiting accept is granted a real host
// accept instead (both sides decide that from the model alone).
impl Box_ {
    /// Every guest listener something waits on, as `(thread, guest fd, listener id, host fd)`, in thread order:
    /// a thread blocked in accept, in a kqueue's `kevent` over it, or in `poll`/`select` with it in the set.
    fn listener_targets(&self) -> Vec<(usize, u64, u64, i32)> {
        let mut watch: Vec<(usize, u64)> = self.threads.sock_waiters().into_iter().filter_map(|(t, r)| match r {
            thread::BlockReason::SockAccept { fd } => Some((t, fd)),
            _ => None,
        }).collect();
        watch.extend(self.gkq.listener_waiters().into_iter().map(|(t, fd, _)| (t, fd)));
        watch.sort_unstable();
        watch.dedup();
        watch.into_iter().filter_map(|(t, fd)| Some((t, fd, self.gkq.listener_of(fd)?, self.fds.host(fd)?))).collect()
    }

    /// Whether a thread waits on a guest listener that `outside_wait_wall` watches.
    pub(crate) fn watching_listeners(&self) -> bool { self.stall.is_some() && !self.listener_targets().is_empty() }

    /// Record only. Wait up to `wait_ticks` of the synthetic clock, in real time, for a connection from outside the
    /// program on a listener that a thread waits on, and answer the wall the moment one is there: the wait is
    /// happening while the program's clock runs (an idle jump to a deadline), so what comes first would need an order
    /// recorded. `None` once the time is up, or at once when nothing is watched. A zero wait only looks.
    pub(crate) fn outside_wait_wall(&self, wait_ticks: u64) -> Option<Unsupported> {
        self.stall.as_ref()?;
        let targets = self.listener_targets();
        if targets.is_empty() { return None; }
        let wall = |t: usize, fd: u64| Unsupported::new(WallCategory::Threads, format!(
            "thread {t} waits for a connection from outside the program on fd {fd} while its clock runs: deciding whether \
             the connection or a timer comes first would need that order recorded, which retrace does not do"));
        for &(t, fd, id, _) in &targets {
            if self.net_held.outside_held.get(&id).is_some_and(|q| !q.is_empty()) { return Some(wall(t, fd)); }
        }
        // A wrapped (huge) difference is not a jump; the clock never moves backwards.
        let ticks = if wait_ticks > (1 << 62) { 0 } else { wait_ticks };
        let mut pf: Vec<libc::pollfd> = targets.iter().map(|&(.., h)| libc::pollfd { fd: h, events: libc::POLLIN, revents: 0 }).collect();
        if !poll_for(&mut pf, Some(ticks)) { return None; }
        targets.iter().zip(&pf).find(|(_, p)| p.revents & libc::POLLIN != 0).map(|(&(t, fd, ..), _)| wall(t, fd))
    }

    /// Both sides, from `schedule_after_block` when nothing is runnable and no deadline is left. Decided from the model
    /// alone, in this order (nothing here looks at the host, so one program ends the same way every run):
    /// - a thread blocked in `kevent`, `poll`, `select` or `pselect` on a guest listener: a wall (waking it would need
    ///   the arrival recorded), naming the lowest such thread and the lowest listener fd it watches;
    /// - two or more threads blocked in `accept`: a wall (which connection arrives first would need an order);
    /// - exactly one: it is granted its accept, `Ok(Some(tid))`, already woken;
    /// - none: `Ok(None)`, the deadlock wall's.
    pub(crate) fn grant_outside_accept(&mut self) -> Result<Option<usize>, Unsupported> {
        // R-T7-nonearm (a)
        // `listener_waiters` is sorted: the first is the lowest thread and, for it, the lowest fd.
        if let Some(&(t, fd, call)) = self.gkq.listener_waiters().first() {
            return Err(Unsupported::new(WallCategory::Threads, format!(
                "thread {t} waits in {call} for a connection from outside the program on fd {fd}: waking it would need \
                 that arrival recorded, which retrace does not do")));
        }
        let accept: Vec<usize> = self.threads.sock_waiters().into_iter()
            .filter(|(_, r)| matches!(r, thread::BlockReason::SockAccept { .. })).map(|(t, _)| t).collect();
        match accept.len() {
            0 => Ok(None),
            1 => {
                let t = accept[0];
                self.sockpark.accept_from_host = Some(t);
                self.sockpark.parked.remove(&t);
                self.threads.wake(t).unwrap_or_else(|m| panic!("{m}"));
                Ok(Some(t))
            }
            _ => Err(Unsupported::new(WallCategory::Threads, format!(
                "threads {} and {} wait for connections from outside the program: which arrives first would need that \
                 order recorded, which retrace does not do", accept[0], accept[1]))),
        }
    }
}

// M65 task 10d: a blocking read or write on a connection to a program outside this one. Forwarded, it is a real host wait,
// during which no guest thread runs and the program's clock stands still: a thread that natively runs (or a timer that
// fires) while the call waits never does, and the peer may be waiting for exactly that thread. Decided on record only;
// replay never reaches a wait, because the recording ends at the wall.

/// What ended `Box_::wait_outside`: the call's own end is ready, a connection arrived on a listener some other thread waits
/// on (that thread and its descriptor), or the time was up.
enum Waited { Own, Listener(usize, u64), TimedOut }

impl Box_ {
    /// Record only, before a blocking read or write on an outside end (`gkq.is_outside`) is forwarded, in this order:
    /// 1. not a wait: a zero length, `MSG_DONTWAIT`, an `O_NONBLOCK` host descriptor, or the host ready now (`host_ready`:
    ///    `POLLIN` for a read, `POLLOUT` for a write, `POLLHUP`, `POLLERR` and `POLLNVAL` too; a `recv(MSG_WAITALL)` only with
    ///    its whole length held, or the peer closed): forwarded as it is;
    /// 2. another guest thread is runnable: a wall naming the lowest, because what it does during the wait would need that
    ///    order recorded;
    /// 3. a guest deadline exists (the three sources `schedule_after_block` jumps to: a workqueue timer, a timed wait, the
    ///    interval timer), or another thread waits on a guest listener (`listener_targets`, a thread in accept, or in a
    ///    `kevent`, `poll` or `select` over one). With neither, only the peer can end the wait and it is forwarded (as
    ///    `grant_outside_accept` does for an accept). The call's own timeout (`SO_RCVTIMEO` or `SO_SNDTIMEO`, read from the
    ///    host) no longer than the deadline, or with no deadline at all, means the host ends the wait first: forwarded.
    ///    Otherwise the host is waited on, in real time and for the deadline's length (without bound when there is none),
    ///    for the call's own end and for each such listener: ready first is forwarded; a connection on a listener first is a
    ///    wall (what the accepting thread would do with it would need that order recorded); the deadline first is a wall
    ///    too, because which comes first (the peer or the timer) would need that order recorded.
    ///
    /// The wait is time the program lived through, as a forwarded call's would be: its host ticks are added to `host_clock`
    /// before the call is forwarded, so they reach the event's recorded `clock`.
    ///
    /// A connection to or from a program outside this one is `FdKind::Outside`. M63's pipe ends a child holds are not (they
    /// are `external` ends of the pipe model), and are forwarded and replayed as before. A `Err` is always a marked wall.
    pub fn outside_io_wall(&mut self, num: u64, args: [u64; 8]) -> Result<(), String> {
        use retrace_arch::*;
        if self.stall.is_none() || !self.gkq.is_outside(args[0]) { return Ok(()); }
        // The calls `would_block` lists. `recvmsg` never reaches this point (its msghdr holds a nested destination, refused before
        // the forward), so `sendmsg` is the one `Msg` that does.
        enum Len { Direct(u64), Iov(u64, u64), Msg(u64) }
        let (read, flags, len) = match num {
            SYS_READ | SYS_READ_NOCANCEL => (true, 0, Len::Direct(args[2])),
            SYS_READV | SYS_READV_NOCANCEL => (true, 0, Len::Iov(args[1], args[2])),
            SYS_RECVFROM | SYS_RECVFROM_NOCANCEL => (true, args[3], Len::Direct(args[2])),
            27 | 401 => (true, args[2], Len::Msg(args[1])),
            SYS_WRITE | SYS_WRITE_NOCANCEL => (false, 0, Len::Direct(args[2])),
            SYS_WRITEV | SYS_WRITEV_NOCANCEL => (false, 0, Len::Iov(args[1], args[2])),
            SYS_SENDTO | 413 => (false, args[3], Len::Direct(args[2])),
            28 | 402 => (false, args[2], Len::Msg(args[1])),
            _ => return Ok(()),
        };
        // A length that cannot be read is a call that answers its own error, not a wait.
        let len = match len {
            Len::Direct(n) => n,
            Len::Iov(va, cnt) => match self.iov_total(va, cnt) { Some(n) => n, None => return Ok(()) },
            Len::Msg(va) => {
                let Some(h) = self.read_va_checked(va, 48) else { return Ok(()) };
                let iov = u64::from_le_bytes(h[16..24].try_into().unwrap());
                let cnt = u64::from(u32::from_le_bytes(h[24..28].try_into().unwrap()));
                match self.iov_total(iov, cnt) { Some(n) => n, None => return Ok(()) }
            }
        };
        let Some(h) = self.fds.host(args[0]) else { return Ok(()) };
        // 1. not a wait.
        // SAFETY: `fcntl(F_GETFL)` reads a descriptor flag word and touches no memory.
        let nonblock = unsafe { libc::fcntl(h, libc::F_GETFL) } & libc::O_NONBLOCK != 0;
        if len == 0 || flags & MSG_DONTWAIT != 0 || nonblock { return Ok(()); }
        let events = if read { libc::POLLIN } else { libc::POLLOUT };
        let waitall = (read && flags & MSG_WAITALL != 0).then_some(len);
        if host_ready(h, events, waitall) { return Ok(()); }
        let (t, fd) = (self.threads.current(), args[0]);
        let call = syscall_name(num).unwrap_or("a socket call");
        let wall = |why: String| retrace_arch::wall(WallCategory::Threads, format!(
            "thread {t} waits in {call} on fd {fd}, connected to a program outside this one, {why}"));
        // 2. another thread could run.
        if let Some(&u) = self.threads.runnable_except(t).first() {
            return Err(wall(format!("while thread {u} could run: what runs during the wait would need that order recorded, \
                which retrace does not do")));
        }
        // 3. the clock runs, or another thread waits for a connection.
        let deadline = [self.kq.earliest_deadline(), self.threads.earliest_deadline(), self.itimer.deadline()].into_iter().flatten().min();
        let listeners: Vec<(usize, u64, u64, i32)> = self.listener_targets().into_iter().filter(|l| l.0 != t).collect();
        if deadline.is_none() && listeners.is_empty() { return Ok(()); }
        let ticks = deadline.map(|d| kq::tsc_for_deadline(self.synthetic_tsc, self.timebase_offset(), d).wrapping_sub(self.synthetic_tsc));
        if let Some(own) = host_timeo(h, !read) {
            if ticks.is_none_or(|k| own <= k) { return Ok(()); }
        }
        let accept_wall = |u: usize, l: u64| retrace_arch::wall(WallCategory::Threads, format!(
            "thread {u} waits for a connection from outside the program on fd {l} while thread {t} waits in {call} on fd {fd}, \
             connected to a program outside this one: which comes first would need that order recorded, which retrace does not do"));
        // A connection already taken from a listener's host queue has arrived.
        if let Some(&(u, l, ..)) = listeners.iter().find(|&&(_, _, id, _)| self.net_held.outside_held.get(&id).is_some_and(|q| !q.is_empty())) {
            return Err(accept_wall(u, l));
        }
        let t0 = host_ticks();
        let waited = self.wait_outside(h, events, waitall, &listeners, ticks);
        // The program lived through the wait: it is on the clock the recorded `clock` moves.
        self.host_clock = self.host_clock.wrapping_add(host_ticks().wrapping_sub(t0));
        match waited {
            Waited::Own => Ok(()),
            Waited::Listener(u, l) => Err(accept_wall(u, l)),
            Waited::TimedOut => Err(wall("while its clock runs: deciding whether the peer or a timer comes first would need that order \
                recorded, which retrace does not do".to_string())),
        }
    }

    /// Record only: wait in real time, for `ticks` of host time (`None`: without bound), for host descriptor `h` to be ready
    /// for `events` (`host_ready`) or for a connection on one of `listeners`. The call's own end is looked at first when both
    /// are ready. A `recv(MSG_WAITALL)` with some of its bytes already there would make `poll` answer at once, so its
    /// descriptor is left out of the set and looked at every millisecond.
    fn wait_outside(&self, h: i32, events: i16, waitall: Option<u64>, listeners: &[(usize, u64, u64, i32)], ticks: Option<u64>) -> Waited {
        let end = ticks.map(|k| host_ticks().saturating_add(k));
        let ms_ticks = stall::TICKS_PER_SEC / 1000;
        loop {
            let partial = waitall.is_some() && host_poll(h, events, 0) != 0;
            let mut pf: Vec<libc::pollfd> = Vec::with_capacity(1 + listeners.len());
            if !partial { pf.push(libc::pollfd { fd: h, events, revents: 0 }); }
            let first = pf.len();
            pf.extend(listeners.iter().map(|l| libc::pollfd { fd: l.3, events: libc::POLLIN, revents: 0 }));
            let left = end.map(|e| e.saturating_sub(host_ticks()));
            poll_for(&mut pf, if partial { Some(left.map_or(ms_ticks, |l| l.min(ms_ticks))) } else { left });
            if host_ready(h, events, waitall) { return Waited::Own; }
            if let Some(i) = pf[first..].iter().position(|p| p.revents & libc::POLLIN != 0) { return Waited::Listener(listeners[i].0, listeners[i].1); }
            if end.is_some_and(|e| host_ticks() >= e) { return Waited::TimedOut; }
        }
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
        };
        self.stream_log.as_mut().expect("checked above").push(op);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The call's own timeout is read from the host: the unset `timeval` is none, and a set one is in synthetic ticks.
    #[test]
    fn host_timeo_reads_each_direction_from_the_socket() {
        let mut fds = [0i32; 2];
        // SAFETY: `fds` is retrace's own two-int array.
        assert_eq!(unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) }, 0);
        let fd = fds[0];
        assert_eq!((host_timeo(fd, false), host_timeo(fd, true)), (None, None));
        let tv = libc::timeval { tv_sec: 1, tv_usec: 500_000 };
        // SAFETY: `tv` is a live `timeval` of the size passed.
        let rc = unsafe { libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVTIMEO, &tv as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t) };
        assert_eq!(rc, 0);
        assert_eq!(host_timeo(fd, false), Some(stall::TICKS_PER_SEC * 3 / 2));
        assert_eq!(host_timeo(fd, true), None, "SO_SNDTIMEO is its own");
        assert_eq!(host_timeo(-1, false), None, "a host that cannot say is none");
        // SAFETY: both descriptors were opened above and are closed once.
        unsafe { libc::close(fds[0]); libc::close(fds[1]); }
    }

    /// A connected loopback TCP pair: `(a, b)`, `b` the end the tests look at.
    fn tcp_pair() -> (std::net::TcpStream, std::net::TcpStream) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let a = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (b, _) = l.accept().unwrap();
        (a, b)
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

    /// Minor 8 of the post-acceptance review: a signal that interrupts `poll` (`EINTR`) does not end the wait. A bare `poll` is
    /// ended early by it, which is how `outside_wait_wall` used to return before its time was up.
    #[test]
    fn poll_for_is_not_ended_early_by_a_signal() {
        use std::os::fd::AsRawFd;
        extern "C" fn noop(_: libc::c_int) {}
        let (_a, b) = tcp_pair();
        let mut pf = [libc::pollfd { fd: b.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        // SAFETY: a handler that does nothing, installed without `SA_RESTART`, so a delivery ends `poll` with `EINTR`.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = noop as extern "C" fn(libc::c_int) as usize;
            libc::sigaction(libc::SIGUSR1, &sa, std::ptr::null_mut());
        }
        let me = unsafe { libc::pthread_self() } as usize;
        let kick = || std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            // SAFETY: `me` is this test's own thread, which is parked in `poll` until the call returns.
            unsafe { libc::pthread_kill(me as libc::pthread_t, libc::SIGUSR1) };
        });
        let t0 = host_ticks();
        let k = kick();
        let rc = unsafe { libc::poll(pf.as_mut_ptr(), 1, 400) };
        k.join().unwrap();
        assert_eq!(rc, -1, "a bare poll is interrupted");
        assert!(host_ticks() - t0 < stall::TICKS_PER_SEC / 4, "and early");
        let t0 = host_ticks();
        let k = kick();
        assert!(!poll_for(&mut pf, Some(stall::TICKS_PER_SEC / 5)), "nothing to report");
        k.join().unwrap();
        assert!(host_ticks() - t0 >= stall::TICKS_PER_SEC / 5, "the whole 200 ms passed in spite of the signal");
    }

    /// `poll_for` returns the moment a descriptor reports, and otherwise only when the time is up, never before.
    #[test]
    fn poll_for_waits_the_whole_time_for_nothing_and_ends_at_once_for_something() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        let (mut a, b) = tcp_pair();
        let mut pf = [libc::pollfd { fd: b.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        let t0 = host_ticks();
        assert!(!poll_for(&mut pf, Some(stall::TICKS_PER_SEC / 5)), "nothing to report");
        assert!(host_ticks() - t0 >= stall::TICKS_PER_SEC / 5, "the whole 200 ms passed");
        a.write_all(b"x").unwrap();
        let t0 = host_ticks();
        assert!(poll_for(&mut pf, None), "a byte reports, with no time bound");
        assert!(pf[0].revents & libc::POLLIN != 0 && host_ticks() - t0 < stall::TICKS_PER_SEC, "and at once");
        assert!(!poll_for(&mut [], Some(0)), "an empty set with no time left reports nothing");
    }
}
