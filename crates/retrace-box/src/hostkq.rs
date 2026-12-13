//! M66 (D5): a guest kqueue's knotes on connections to other programs and on listeners, mirrored on record into a host kqueue, so that the
//! host kernel decides what retrace does not model for them: edge against level, `data`, `EV_EOF` and `fflags` (T0-kq). Record-only, like
//! `net.rs`; replay never touches a host descriptor, and what the host reported reaches it through the trace (a `Kevents` note on the call,
//! or the `Kqueue` part of an `OutsideWake`).
//!
//! The host kqueue is the one the forwarded `kqueue()` already made for the guest's descriptor, so the mirror holds no descriptor of its
//! own and a guest close of the kqueue closes it. What `HostKq` keeps, per guest kqueue (by id, which is never reused):
//!
//! - `by_host`: the host descriptor each mirrored knote was registered on, and the guest descriptor it stands for. The host kqueue
//!   names an event by the host's descriptor, and the guest is told under its own;
//! - `held`: events drained from the host kqueue that the guest's call had no room for (or whose knote is disabled), oldest first and one
//!   per `(guest fd, filter)`, as a native knote is on the queue at most once. A level-triggered knote the host stops reporting leaves it;
//! - `told`: for a listener's knote, how many of the connections record holds for it (`outside_held`, which the host cannot see: it took
//!   them off its queue itself) the guest has been told of, so that an `EV_CLEAR` knote reports them as the edge they were once.
//!
//! The guest's `udata` is never kept here: both sides read it from the model's knote when an event is delivered (`merge_host`), so a touch
//! that changes it is seen by the next event.
use super::*;
use retrace_arch::{Kevent, EV_CLEAR, EV_DELETE, EV_ERROR, EV_ONESHOT, EV_RECEIPT, EV_SYSFLAGS, EVFILT_READ};
use std::collections::{BTreeMap, VecDeque};

/// The most events one drain asks the host for. A drain that fills it may have left more behind, so it prunes nothing.
const DRAIN: usize = 1024;

#[derive(Debug, Default)]
struct Mirror {
    by_host: BTreeMap<i32, u64>,
    held: VecDeque<HostKevent>,
    told: BTreeMap<u64, usize>,
}

/// The room one drain reads the host kqueue's events into: made at the first drain and kept, since a look at the host drains every
/// mirrored kqueue and a zeroed 32 KiB on each would be most of what a look costs.
#[derive(Default)]
struct DrainBuf(Vec<libc::kevent>);

impl std::fmt::Debug for DrainBuf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "DrainBuf({} events)", self.0.len()) }
}

/// Record's mirrors, by guest kqueue id.
#[derive(Debug, Default)]
pub(crate) struct HostKq { kqs: BTreeMap<u64, Mirror>, drain: DrainBuf }

/// The name of the errno the host refused a registration with, as it appears in the wall line.
fn errno_name(e: i32) -> String {
    let n = match e {
        libc::EPERM => "EPERM", libc::ENOENT => "ENOENT", libc::EINTR => "EINTR", libc::EIO => "EIO", libc::EBADF => "EBADF",
        libc::ENOMEM => "ENOMEM", libc::EACCES => "EACCES", libc::EFAULT => "EFAULT", libc::EEXIST => "EEXIST", libc::ENODEV => "ENODEV",
        libc::EINVAL => "EINVAL", libc::EMFILE => "EMFILE", libc::ENOTSOCK => "ENOTSOCK", libc::EOPNOTSUPP => "EOPNOTSUPP",
        libc::ENOTSUP => "ENOTSUP", libc::ENOBUFS => "ENOBUFS", libc::ENOTCONN => "ENOTCONN", libc::ECONNRESET => "ECONNRESET",
        _ => return format!("errno {e}"),
    };
    n.to_string()
}

impl Box_ {
    /// Record only: repeat on the host kqueue the changes the model accepted that touched a mirrored knote (`Applied::mirror`), each with
    /// the guest's own flags and on the host descriptor behind the guest's, so that the host kernel keeps the knote's state. A change the
    /// guest kqueue accepted and the host refuses ends the recording at a wall: the knote's readiness could not be recorded.
    ///
    /// A change without `EV_RECEIPT` is made with no event list, so the call scans nothing and an event the host holds stays queued.
    pub(crate) fn hostkq_register(&mut self, kq: u64, changes: &[Kevent]) -> Result<(), String> {
        assert!(self.stall.is_some(), "the host kqueue is mirrored on record only");
        let hkq = self.fds.host(kq).ok_or_else(|| format!("kevent on guest kqueue {kq}: it has no host kqueue to mirror its knotes in"))?;
        let id = self.gkq.kq_id(kq).ok_or_else(|| format!("kevent on fd {kq}, which is not a guest kqueue"))?;
        for c in changes {
            let host = self.fds.host(c.ident).ok_or_else(|| format!("kevent on fd {}: a mirrored knote on a descriptor with no host descriptor", c.ident))?;
            let flags = c.flags & !EV_SYSFLAGS;
            // SAFETY: a zeroed `kevent` is a valid (empty) one.
            let mut ch: libc::kevent = unsafe { std::mem::zeroed() };
            ch.ident = host as usize;
            ch.filter = c.filter;
            ch.flags = flags;
            ch.udata = c.ident as usize as *mut libc::c_void;
            // SAFETY: a zeroed `kevent` is a valid (empty) one.
            let mut out: libc::kevent = unsafe { std::mem::zeroed() };
            let ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            let want = usize::from(flags & EV_RECEIPT != 0);
            // SAFETY: `ch` is one valid change and `out` room for the one receipt that asks for; `hkq` is a descriptor this box holds.
            let n = loop {
                let n = unsafe { libc::kevent(hkq, &ch, 1, &mut out, want as libc::c_int, &ts) };
                if n >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) { break n; }
            };
            let refused = if n < 0 { Some(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO)) }
                else if n >= 1 && out.flags & EV_ERROR != 0 && out.data != 0 { Some(out.data as i32) }
                else { None };
            if let Some(e) = refused {
                return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                    "kevent on fd {}: the host refused to watch this connection to another program ({}), so its readiness cannot be recorded",
                    c.ident, errno_name(e))));
            }
            if flags & EV_DELETE == 0 {
                self.net_held.hostkq.kqs.entry(id).or_default().by_host.insert(host, c.ident);
            }
        }
        Ok(())
    }

    /// Record only: forget what the guest's closes made stale. A kqueue the guest no longer holds goes; a held event whose knote is gone
    /// goes (natively a closed descriptor's pending event dies with its knote, T0-close, and the guest may reuse the number); so does a host
    /// descriptor that no longer stands for the guest descriptor it was registered for.
    pub(crate) fn hostkq_sweep(&mut self) {
        if self.stall.is_none() { return; }
        let (gkq, fds) = (&self.gkq, &self.fds);
        let hk = &mut self.net_held.hostkq;
        hk.kqs.retain(|id, _| gkq.kq_exists(*id));
        for (&id, m) in hk.kqs.iter_mut() {
            let live = |fd: u64, filter: i16| gkq.knote_in(id, fd, filter).is_some_and(|n| n.mirrored());
            m.held.retain(|e| live(e.fd, e.filter));
            m.told.retain(|&fd, _| live(fd, EVFILT_READ));
            m.by_host.retain(|&h, &mut g| fds.host(g) == Some(h));
        }
    }

    /// Record only: the events the guest's call on kqueue `kq` (or a wake of its waiter) is handed from the host, in the order they are
    /// delivered, at most `room` of them beyond the `model` events (`(ident, filter)`, which come first and which a listener's event can
    /// join without taking room). Each is the host's own event for the knote, under the guest's descriptor; a listener's `data` is the host's
    /// part of its count, the connections the host reports plus those record took off its queue and holds (`outside_held`), and the model's
    /// in-program connections are added on both sides (`GuestKqueues::merge_host`). A listener's event with nothing in its host part is not
    /// one (T0-taken).
    ///
    /// It drains the host kqueue first, without waiting, into `held`; what it delivers leaves `held`. An `EV_CLEAR` listener reports the
    /// connections record holds once, when they arrive (`told`), and a level one while there are any.
    pub(crate) fn hostkq_events(&mut self, kq: u64, room: usize, model: &[(u64, i16)]) -> Vec<HostKevent> {
        assert!(self.stall.is_some(), "the host kqueue is read on record only");
        self.hostkq_sweep();
        let Some(id) = self.gkq.kq_id(kq) else { return vec![] };
        if !self.gkq.has_mirrored(kq) { return vec![]; }
        self.hostkq_drain(kq, id);
        // The knotes of this kqueue as `(ident, filter, flags, enabled, listener id)`, for what the loop below needs of the model.
        let knotes: Vec<(u64, i16, u16, bool, Option<u64>)> = self.gkq.mirrored_knotes(kq).into_iter()
            .map(|(i, f, n)| (i, f, n.flags, n.enabled, self.gkq.listener_of(i))).collect();
        let mut told_now: BTreeMap<u64, usize> = BTreeMap::new();
        // The queue as it will be delivered: what the host drained, oldest first, then a listener's connections only record holds.
        let mut order: Vec<HostKevent> = self.net_held.hostkq.kqs.get(&id).map_or_else(Vec::new, |m| m.held.iter().cloned().collect());
        for &(ident, filter, flags, enabled, lid) in &knotes {
            let Some(lid) = lid.filter(|_| filter == EVFILT_READ) else { continue };
            told_now.insert(ident, self.listener_told(id, ident, lid));
            if !enabled { continue; }
            let raw = order.iter().any(|e| (e.fd, e.filter) == (ident, filter));
            let joins = model.contains(&(ident, filter)) && self.net_held.outside_held_len(lid) > 0;
            if !raw && (self.listener_fresh(id, ident, flags, lid) || joins) {
                // Nothing from the host, but connections record holds: the event the host cannot make. It carries the knote's flags, as
                // an event the model makes does.
                order.push(HostKevent { fd: ident, filter, flags, fflags: 0, data: 0 });
            }
        }
        let mut out: Vec<HostKevent> = Vec::new();
        let mut delivered: Vec<(u64, i16)> = Vec::new();
        let mut slots = 0;
        for mut e in order {
            let Some(&(_, _, _, enabled, lid)) = knotes.iter().find(|k| (k.0, k.1) == (e.fd, e.filter)) else { continue };
            if !enabled { continue; }
            if let Some(lid) = lid.filter(|_| e.filter == EVFILT_READ) {
                e.data += self.net_held.outside_held_len(lid) as i64;
                // T0-taken: a listener's event with nothing in its host part is not one. The host never makes it, so this only guards.
                if e.data == 0 { delivered.push((e.fd, e.filter)); continue; }
            }
            // A listener's event beside the model's own for it is one event, and takes no room of its own.
            let merges = lid.is_some() && model.contains(&(e.fd, e.filter));
            if !merges {
                if slots == room { continue; }
                slots += 1;
            }
            if let Some(lid) = lid.filter(|_| e.filter == EVFILT_READ) { told_now.insert(e.fd, self.net_held.outside_held_len(lid)); }
            delivered.push((e.fd, e.filter));
            out.push(e);
        }
        let m = self.net_held.hostkq.kqs.entry(id).or_default();
        m.held.retain(|e| !delivered.contains(&(e.fd, e.filter)));
        m.told = told_now;
        out
    }

    /// Record only: how many of the connections record holds for listener `lid` (`outside_held`) the guest has been told of through its
    /// knote `ident` on the kqueue with id `id`. Never more than are held now.
    fn listener_told(&self, id: u64, ident: u64, lid: u64) -> usize {
        let held = self.net_held.outside_held_len(lid);
        self.net_held.hostkq.kqs.get(&id).and_then(|m| m.told.get(&ident)).copied().unwrap_or(0).min(held)
    }

    /// Record only: does the enabled READ knote `ident` (flags `flags`) of the kqueue with id `id` on listener `lid` have an event only
    /// record can make: connections it holds for the listener that the guest has not been told of? An `EV_CLEAR` knote reports them once, when
    /// they arrive, and a level one while there are any. This is the one rule: `hostkq_events` synthesizes the event by it, and
    /// `hostkq_fresh` tells the idle look the kqueue is ready by it, so a kqueue the look takes for ready always delivers.
    fn listener_fresh(&self, id: u64, ident: u64, flags: u16, lid: u64) -> bool {
        let held = self.net_held.outside_held_len(lid);
        if flags & EV_CLEAR != 0 { held > self.listener_told(id, ident, lid) } else { held > 0 }
    }

    /// Record only: would a look at the kqueue `kq` names deliver an event the host does not report (`listener_fresh` for any of its
    /// enabled listener knotes)? `look_host` takes it for a kqueue that is readable without a host event.
    pub(crate) fn hostkq_fresh(&self, kq: u64) -> bool {
        let Some(id) = self.gkq.kq_id(kq) else { return false };
        self.gkq.mirrored_knotes(kq).into_iter().any(|(ident, filter, n)| {
            let Some(lid) = self.gkq.listener_of(ident).filter(|_| filter == EVFILT_READ && n.enabled) else { return false };
            self.listener_fresh(id, ident, n.flags, lid)
        })
    }

    /// Record only: the events a wake of the thread blocked in `kevent` on `kq` hands it, at most the room its call left after the events
    /// the model holds.
    pub(crate) fn hostkq_wake_events(&mut self, kq: u64) -> Vec<HostKevent> {
        let Some(w) = self.gkq.waiter(kq) else { return vec![] };
        let model = self.gkq.peek_events(kq, w.nevents);
        let room = w.nevents - model.len();
        if room == 0 { return vec![]; }
        self.hostkq_events(kq, room, &model)
    }

    /// Record only: take what the host kqueue behind `kq` has ready into `held`, without waiting. An event for a descriptor or knote the
    /// mirror does not know is dropped. A level knote the host no longer reports is not active, so its earlier event leaves `held`: a
    /// drain that was full may have left some behind, so it prunes nothing.
    fn hostkq_drain(&mut self, kq: u64, id: u64) {
        let Some(hkq) = self.fds.host(kq) else { return };
        // The one buffer, taken out so that `self` stays free while it is read, and put back below.
        let mut buf = std::mem::take(&mut self.net_held.hostkq.drain.0);
        if buf.is_empty() {
            // SAFETY: a zeroed `kevent` is a valid (empty) one; the call overwrites the entries it reports and the rest are never read.
            buf = vec![unsafe { std::mem::zeroed() }; DRAIN];
        }
        let ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `buf` is `DRAIN` kevents the call may fill; `hkq` is a descriptor this box holds.
        let n = loop {
            let n = unsafe { libc::kevent(hkq, std::ptr::null(), 0, buf.as_mut_ptr(), DRAIN as libc::c_int, &ts) };
            if n >= 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) { break n; }
        };
        assert!(n >= 0, "draining the host kqueue behind guest kqueue {kq} failed: {}", std::io::Error::last_os_error());
        let seen: Vec<HostKevent> = buf[..n as usize].iter().filter(|e| e.flags & EV_ERROR == 0).filter_map(|e| {
            let guest = *self.net_held.hostkq.kqs.get(&id)?.by_host.get(&(e.ident as i32))?;
            self.gkq.knote(kq, guest, e.filter).filter(|k| k.mirrored())?;
            Some(HostKevent { fd: guest, filter: e.filter, flags: e.flags, fflags: e.fflags, data: e.data as i64 })
        }).collect();
        self.net_held.hostkq.drain.0 = buf;
        let full = n as usize == DRAIN;
        let gkq = &self.gkq;
        let m = self.net_held.hostkq.kqs.entry(id).or_default();
        if !full {
            // A level knote the host did not report this time is no longer active.
            m.held.retain(|e| seen.iter().any(|s| (s.fd, s.filter) == (e.fd, e.filter))
                || gkq.knote(kq, e.fd, e.filter).is_none_or(|k| k.flags & (EV_CLEAR | EV_ONESHOT) != 0));
        }
        for s in seen {
            match m.held.iter_mut().find(|e| (e.fd, e.filter) == (s.fd, s.filter)) {
                Some(e) => *e = s,
                None => m.held.push_back(s),
            }
        }
    }
}
