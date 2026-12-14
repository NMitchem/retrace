//! M66 (D3, D4): waiting on another program. A thread that would wait on a connection to another program, or on a listener
//! another program connects to, parks (`net.rs`). What it waits on is the **watched set**. At the points where the scheduler
//! already decides (`schedule_after_block`) record looks at the host descriptors in that set and, when something is ready, writes
//! one `OutsideWake` and applies it; replay reads the same wake at the same point and applies it to the same threads. Both sides
//! apply a wake with the one method, `apply_wake`, so a wake means the same on each (symmetry rule 1), and replay never touches a
//! host descriptor.
//!
//! - `watched`: every thread parked on an outside end or a listener, every thread blocked in `kevent` on a kqueue that mirrors a
//!   knote on such a descriptor, and every descriptor of a blocked `poll` or `select` that the host answers, in thread order (a pure
//!   function of the model; `host` is the record-only host descriptor, and for a kqueue the host kqueue itself, which `hostkq.rs` keeps
//!   in step);
//! - `outside_look`: the look, called by `schedule_after_block` at its entry and at each idle pass;
//! - `take_outside_wake`: the wake record's last settle took, for the record loop to append;
//! - `set_replay_wake` and `take_replay_wake`: the wake replay's `finish_event` hands the settle, and what no look consumed;
//! - `take_wake_mismatch`: a recorded wake that does not fit what replay has parked, which `finish_event` reports as a divergence.
//!
//! The slots live in `net::Held` (`slots`), which is not part of `BoxState`: a wake is applied at the settle that reads it, and
//! what it did (the threads it woke, the clock it moved) is in the box state that follows.
use super::*;
use retrace_trace::{HostKevent, OutsideWake, WakeAt, WakeReady};
use std::collections::BTreeMap;

/// What a watched thread waits for. The first three map to `BlockReason::SockAccept`, `SockRecv` and `SockSend`; `Kqueue` is a thread
/// blocked in `BlockReason::Kevent` on a guest kqueue that mirrors a knote on another program's connection or listener, and `Poll` one
/// blocked in `poll` or `select` on a descriptor the host answers (an outside end, a pipe a child holds, a listener) (M66, D5). A
/// thread blocked in a poll has one `Poll` watch per such descriptor, in the order the call names them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WatchKind { Accept, Read, Write, Kqueue, Poll }

/// One thread parked on one guest descriptor that another program can make ready.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Watch {
    pub thread: usize,
    /// The guest descriptor (for `Kqueue`, the kqueue the thread blocked through).
    pub fd: u64,
    /// The host descriptor behind it. Record only: `None` on replay.
    pub host: Option<i32>,
    /// What the thread waits for (`POLLIN` or `POLLOUT`).
    pub events: i16,
    pub kind: WatchKind,
}

/// The record-side and replay-side wake slots, and the record-only state a park decision leaves behind.
#[derive(Debug, Default)]
pub(crate) struct Slots {
    /// Record: the wake the last settle took, until the record loop appends it.
    taken: Option<OutsideWake>,
    /// Replay: the wake recorded for the settle about to run, until a look applies it.
    pending: Option<OutsideWake>,
    /// Replay: why the wake a look met does not fit what this replay has parked. The wake is not applied and the look wakes nobody;
    /// `finish_event` reads this after the settle and reports a divergence, which a wall would not be (the recording is what is wrong).
    mismatch: Option<String>,
    /// Record: the `MSG_WAITALL` length of the read each thread is parked in when it waits for the whole length (a `MSG_PEEK` read, or one
    /// for a length the host's receive buffer can hold, which the kernel does not start to copy until it is all there). A read with part
    /// of its bytes is not ready.
    pub(crate) waitall: BTreeMap<usize, u64>,
    /// Record: the answer of the write (or `sendmsg`) the park decision just made on the host and finished whole. The write arm
    /// answers the guest with it instead of forwarding again.
    pub(crate) answer: Option<(u64, bool)>,
    /// Record: the answer of a `recv(MSG_WAITALL)` the park decision finished on the host (the whole length, or the bytes it had at the
    /// peer's end or an error), with the bytes of the last piece it took (`ret`, `err`, `writes`). The record loop appends it as the
    /// call's landmark instead of forwarding again.
    pub(crate) read_answer: Option<(u64, bool, Vec<Region>)>,
    /// Record: the bytes the park decision just took in a piece of a `recv(MSG_WAITALL)` before it parked, which the park landmark carries
    /// as its writes (the kernel wrote them into the guest's buffer, as a forwarded read's).
    pub(crate) park_writes: Vec<Region>,
}

/// Does a wake that reports `revents` end a wait of `kind`? The wanted event, or the end of the connection (`POLLHUP`), an error or
/// an invalid descriptor, which the re-issued call answers at once. A kqueue or poll waiter is not judged by `revents` (a
/// `WakeReady::Fd` never names one): its wake carries the events themselves.
pub(crate) fn qualifies(kind: WatchKind, revents: i16) -> bool {
    if matches!(kind, WatchKind::Kqueue | WatchKind::Poll) { return false; }
    if revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 { return true; }
    match kind {
        WatchKind::Accept | WatchKind::Read => revents & libc::POLLIN != 0,
        WatchKind::Write => revents & libc::POLLOUT != 0,
        WatchKind::Kqueue | WatchKind::Poll => unreachable!("returned above"),
    }
}

/// The bits a `poll` entry that asked for `events` can come back with: what it asked for, and the three the kernel always reports.
pub(crate) fn poll_reply_mask(events: i16) -> i16 { events | libc::POLLERR | libc::POLLHUP | libc::POLLNVAL }

/// The `revents` of one descriptor of a `poll` or `select` call that asked for `events`, from what the host's `poll` reported for it
/// (`host_revents`) and whether it is a listener that holds a connection record took off the host's queue (`held`: the host cannot see
/// it, R-T1b, so a read bit the call asked for is set for it). The one rule for the answer at the call and the answer at the look.
pub(crate) fn poll_member_revents(host_revents: i16, events: i16, held: bool) -> i16 {
    let mut rv = host_revents & poll_reply_mask(events);
    if held { rv |= events & (libc::POLLIN | libc::POLLRDNORM); }
    rv
}

/// What a `select` takes of a member the host answers (`h`: its `revents` from `poll_member_revents`) when the call has it in its read
/// set (`inr`) and its write set (`inw`): ready to read for `POLLIN`, ready to write for `POLLOUT`, and either for the end of the
/// connection (`POLLHUP`), an error or an invalid descriptor. The one rule for every member the host answers, a listener as much as a
/// connection to another program: the look wakes a thread on any non-zero `revents`, so what the call counts must be exactly that.
pub(crate) fn select_host_ready(h: i16, inr: bool, inw: bool) -> (bool, bool) {
    let end = h & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0;
    (inr && (h & libc::POLLIN != 0 || end), inw && (h & libc::POLLOUT != 0 || end))
}

/// Does `recorded` answer the descriptors `members` of one `poll` or `select` call (`GuestKqueues::poll_host_members`) and no others?
/// Each member exactly once, each with only the bits its entry asked for or the kernel always reports. Pure. `what` begins the text of the
/// refusal, which replay reports as a divergence: the recording is what does not fit.
pub(crate) fn plan_polled(members: &[(u64, i16)], recorded: &[(u64, i16)], what: &str) -> Result<(), String> {
    for (i, &(fd, rv)) in recorded.iter().enumerate() {
        let Some(&(_, events)) = members.iter().find(|m| m.0 == fd) else {
            return Err(format!("{what} names fd {fd}, which is not one of its descriptors the host answers"));
        };
        if recorded[..i].iter().any(|r| r.0 == fd) { return Err(format!("{what} names fd {fd} twice")); }
        if rv & !poll_reply_mask(events) != 0 {
            return Err(format!("{what} gives fd {fd} the revents {rv:#x}, which its call did not ask for (it asked {events:#x})"));
        }
    }
    match members.iter().find(|m| !recorded.iter().any(|r| r.0 == m.0)) {
        Some(&(fd, _)) => Err(format!("{what} gives no answer for fd {fd}, which the host answers in its call")),
        None => Ok(()),
    }
}

impl Box_ {
    /// Is `fd` a listener that holds a connection record took off the host's queue while catching up an in-program connect? The host cannot
    /// see it (R-T1b), so a read the listener is asked for is ready without a host event. The one statement of it: the call's own look
    /// (`poll_host_look`) and the wait's (`look_host`) both ask it.
    pub(crate) fn listener_held(&self, fd: u64) -> bool {
        self.gkq.listener_of(fd).is_some_and(|id| self.net_held.outside_held_for(id))
    }

    /// M66 (D5, R-FR-I1): the descriptors of a `poll` or `select` call the host answers (`GuestKqueues::poll_host_members` with this
    /// box's descriptor table). One definition for the call's own look, the watched set and the wake's plan.
    pub(crate) fn poll_members(&self, w: &gkq::PollWait) -> Vec<(u64, i16)> {
        self.gkq.poll_host_members(w, |fd| self.fds.is_open(fd))
    }

    /// Every thread waiting on a descriptor another program can make ready, in thread order: an accept on a listener, a read or a
    /// write on an outside connection, a `kevent` on a kqueue that mirrors such a descriptor, a `poll` or `select` that names one (one
    /// watch for each). A pure function of the model; `host` is filled on record only.
    pub(crate) fn watched(&self) -> Vec<Watch> {
        use thread::BlockReason as B;
        let host = |fd: u64| if self.stall.is_some() { self.fds.host(fd) } else { None };
        let mut out: Vec<Watch> = self.threads.sock_waiters().into_iter().filter_map(|(thread, reason)| match reason {
            B::SockAccept { fd } if self.gkq.listener_of(fd).is_some() =>
                Some(Watch { thread, fd, host: host(fd), events: libc::POLLIN, kind: WatchKind::Accept }),
            B::SockRecv { fd, .. } if self.gkq.is_outside(fd) =>
                Some(Watch { thread, fd, host: host(fd), events: libc::POLLIN, kind: WatchKind::Read }),
            B::SockSend { fd, .. } if self.gkq.is_outside(fd) =>
                Some(Watch { thread, fd, host: host(fd), events: libc::POLLOUT, kind: WatchKind::Write }),
            _ => None,
        }).collect();
        // A thread blocked in `kevent` on a kqueue that mirrors a knote on another program's connection or listener: its host kqueue
        // is readable when the host has an event for one of them. A kqueue with no such knote waits on the program alone.
        out.extend(self.threads.kevent_waiters().into_iter().filter(|&(_, kq)| self.gkq.has_mirrored(kq)).map(|(thread, kq)|
            Watch { thread, fd: kq, host: host(kq), events: libc::POLLIN, kind: WatchKind::Kqueue }));
        // A thread blocked in `poll` or `select` on descriptors the host answers: one watch for each, in the order its call names them.
        for (thread, spec) in self.gkq.poll_waiters() {
            for (fd, events) in self.poll_members(&spec) {
                out.push(Watch { thread, fd, host: host(fd), events, kind: WatchKind::Poll });
            }
        }
        // Stable, so a poll thread's watches keep the order its call names them in.
        out.sort_by_key(|w| w.thread);
        out
    }

    /// Record only: the host's answer for the descriptors of a `poll` or `select` call that it answers (`members`, from
    /// `GuestKqueues::poll_host_members`): one `poll` of their host descriptors that does not wait, each member's `revents` by guest
    /// descriptor (`poll_member_revents`). A listener that holds a connection record took off the host's queue is ready for a read
    /// the call asked for, which the host cannot say (R-T1b). A host `poll` that fails is a bug in retrace, not a wall.
    pub(crate) fn poll_host_look(&self, members: &[(u64, i16)]) -> Result<Vec<(u64, i16)>, String> {
        assert!(self.stall.is_some(), "a look at the host's descriptors on a box that is not recording");
        // A call with nothing the host answers makes no host call: most programs' polls and selects.
        if members.is_empty() { return Ok(Vec::new()); }
        let mut pf: Vec<libc::pollfd> = Vec::with_capacity(members.len());
        for &(fd, events) in members {
            let Some(h) = self.fds.host(fd) else {
                return Err(format!("poll or select on fd {fd}: a descriptor the host answers has no host descriptor to ask"));
            };
            pf.push(libc::pollfd { fd: h, events, revents: 0 });
        }
        loop {
            // SAFETY: `pf` is retrace's own array of `pf.len()` pollfds, alive for the call; a zero timeout does not wait.
            let n = unsafe { libc::poll(pf.as_mut_ptr(), pf.len() as libc::nfds_t, 0) };
            if n >= 0 { break; }
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() != Some(libc::EINTR) { return Err(format!("the host's poll over {} descriptors of a guest poll or select failed: {e}", pf.len())); }
        }
        Ok(members.iter().zip(&pf).map(|(&(fd, events), p)| {
            (fd, poll_member_revents(p.revents, events, self.listener_held(fd)))
        }).collect())
    }

    /// Both sides: the wake of the thread `tid` blocked in `poll` or `select` is its reply, written at the wake (`deliver_wake`): the
    /// model's answer for the descriptors it holds as they are now, and the host's for the others, which the wake carries
    /// (`poll_answer`). The wait ends here, so the thread's waiter goes with it.
    pub(crate) fn deliver_poll_host(&mut self, tid: usize, revents: &[(u64, i16)]) -> Result<(), String> {
        let spec = self.gkq.poll_waiters().into_iter().find(|(t, _)| *t == tid).map(|(_, s)| s)
            .ok_or_else(|| format!("thread {tid} is woken from a poll or select it is not blocked in"))?;
        let (rc, err, writes) = self.poll_answer("poll or select", &spec, revents)?;
        self.gkq.take_poll_waiter(tid);
        self.deliver_wake(tid, rc, err, &writes)
    }

    /// Record: the wake the last settle took, if it took one.
    pub fn take_outside_wake(&mut self) -> Option<OutsideWake> { self.net_held.slots.taken.take() }

    /// Replay: the wake recorded for the settle that is about to run (`None` clears the slot, and so does a mismatch an earlier settle left).
    pub fn set_replay_wake(&mut self, w: Option<OutsideWake>) {
        self.net_held.slots.pending = w;
        self.net_held.slots.mismatch = None;
    }

    /// Replay: the wake `set_replay_wake` handed over that no look consumed.
    pub fn take_replay_wake(&mut self) -> Option<OutsideWake> { self.net_held.slots.pending.take() }

    /// Replay: why the wake the last settle met did not fit (`None` when it fitted, or no look met one).
    pub fn take_wake_mismatch(&mut self) -> Option<String> { self.net_held.slots.mismatch.take() }

    /// The look at another program's answer, called by `schedule_after_block` on both sides: at its entry (`WakeAt::Entry`, `Some(0)`)
    /// and in each idle pass (`WakeAt::Idle`). Returns whether a wake was applied.
    ///
    /// - **record** polls the host descriptors of the watched set: not at all for `Entry`, up to `wait_ticks` in real time for `Idle`
    ///   (without bound for `None`). When something is ready it writes the `OutsideWake`, applies it, and keeps it for
    ///   `take_outside_wake`. The wait is time the program lived through: the wake's `clock` is the host ticks waited, which both
    ///   sides add to the synthetic clock;
    /// - **replay** applies the recorded wake when it was taken at this point, and otherwise does nothing.
    pub(crate) fn outside_look(&mut self, at: WakeAt, wait_ticks: Option<u64>) -> Result<bool, Unsupported> {
        if self.stall.is_none() {
            // A wake that did not fit was reported once; the settle that met it looks no further.
            if self.net_held.slots.mismatch.is_some() { return Ok(false); }
            let Some(w) = self.net_held.slots.pending.take_if(|w| w.at == at) else { return Ok(false) };
            // The recording is the host's answer here, and what it names must be what this replay has parked. If it is not, the replay
            // found something other than what was recorded: a divergence (`finish_event` reads the slot), and nothing is woken.
            return match self.wake_plan(&w) {
                Ok(threads) => { self.apply_wake(&w, threads)?; Ok(true) }
                Err(why) => { self.net_held.slots.mismatch = Some(why); Ok(false) }
            };
        }
        let Some(w) = self.look_host(at, wait_ticks) else { return Ok(false) };
        // Record built the wake from the watched set a moment ago, so it fits; a plan that fails here is a bug in retrace.
        let threads = self.wake_plan(&w).unwrap_or_else(|why| panic!("record made an outside wake that does not fit its own watched set: {why}"));
        self.apply_wake(&w, threads)?;
        assert!(self.net_held.slots.taken.replace(w).is_none(), "a settle took two outside wakes");
        Ok(true)
    }

    /// Record only: look at the host descriptors of the watched set, waiting up to `wait_ticks` (`None`: until something is ready). The
    /// wake for what is ready, or `None`. A descriptor the host reports ready that nothing waiting on it would take (a `MSG_WAITALL`
    /// read with part of its bytes) is not ready, and a wake that would wake nobody is never made.
    ///
    /// A kqueue in the set (M66) is ready when its host kqueue is readable, or when it watches a listener that holds connections record took
    /// off the host's queue and the guest has not been told of: the look then drains it (`hostkq_wake_events`), and what it delivers is the
    /// wake's part for that kqueue. A host kqueue that is readable and delivers nothing (its events were for a knote that is gone, or a
    /// listener's with nothing in its host part) wakes nobody, and the look goes on waiting (M4).
    fn look_host(&mut self, at: WakeAt, wait_ticks: Option<u64>) -> Option<OutsideWake> {
        // Every scheduling decision looks here, so a program with no thread blocked on a connection, a kqueue or a poll builds nothing:
        // `watched` names only those threads.
        if !self.threads.any_blocked_on_a_socket_or_kevent() && !self.gkq.has_poll_waiters() { return None; }
        let watches = self.watched();
        if watches.is_empty() { return None; }
        // Guest descriptors, once each, in watched order.
        let mut fds: Vec<u64> = Vec::new();
        for w in &watches { if !fds.contains(&w.fd) { fds.push(w.fd); } }
        let on = |fd: u64| watches.iter().filter(move |w| w.fd == fd);
        let mut pf: Vec<libc::pollfd> = fds.iter().map(|&fd| libc::pollfd {
            fd: on(fd).find_map(|w| w.host).unwrap_or(-1),
            events: on(fd).fold(0, |e, w| e | w.events),
            revents: 0,
        }).collect();
        // Part of a `MSG_WAITALL` read's bytes is not what it waits for: every read parked on the descriptor is a `MSG_WAITALL` one for
        // more bytes than the host holds (a plain read, an accept or a write on it is never partial; the peer's close is `POLLHUP`, which
        // `host_ready` counts as enough). Such a descriptor is polled without `POLLIN` for this pass, so the wait sleeps in `poll` instead
        // of returning at once with bytes it will not take.
        let partial_possible = watches.iter().any(|w| w.kind == WatchKind::Read && self.net_held.slots.waitall.contains_key(&w.thread));
        // A wrapped (huge) difference is not a wait; the clock never moves backwards.
        let limit = wait_ticks.map(|k| if k > (1 << 62) { 0 } else { k });
        let no_wait = matches!(at, WakeAt::Entry) || limit == Some(0);
        let start = host_ticks();
        loop {
            let mut ready = Vec::new();
            // The kqueues whose host kqueue is readable or that hold an event only record can make; read below, which needs `&mut self`.
            let mut kqueues: Vec<u64> = Vec::new();
            {
                let this = &*self;
                // A connection record took off a listener's queue while catching up an in-program connect is invisible to the host (R-T1b):
                // the listener is ready for a parked accept, and for a kqueue's knote on it, without a host event.
                // A poll that asks a listener for a read is ready for it too; one that asks for nothing a connection would make ready is not,
                // or the wait would not sleep (the look would be ready and wake nobody).
                let held_for = |w: &Watch| this.listener_held(w.fd);
                let held = |fd: u64| on(fd).any(|w| match w.kind {
                    WatchKind::Accept => held_for(w),
                    WatchKind::Poll => w.events & (libc::POLLIN | libc::POLLRDNORM) != 0 && held_for(w),
                    WatchKind::Kqueue => this.hostkq_fresh(fd),
                    _ => false,
                });
                // A poll thread on the descriptor wants the bytes there are, whole or not.
                let partial = |fd: u64, h: i32| {
                    let mut readers = on(fd).filter(|w| w.kind == WatchKind::Read).peekable();
                    readers.peek().is_some() && !on(fd).any(|w| w.kind == WatchKind::Poll) && readers.all(|w| this.net_held.slots.waitall.get(&w.thread)
                        .is_some_and(|&len| !net::host_ready(h, libc::POLLIN, Some(len))))
                };
                for (p, &fd) in pf.iter_mut().zip(&fds) {
                    p.revents = 0;
                    p.events = on(fd).fold(0, |e, w| e | w.events);
                    if partial(fd, p.fd) { p.events &= !libc::POLLIN; }
                }
                let held_now = fds.iter().any(|&fd| held(fd));
                let ms = if no_wait || held_now { 0 }
                    else if partial_possible { 1 }
                    else { limit.map_or(1000, |k| net::ticks_to_ms((start.saturating_add(k)).saturating_sub(host_ticks()))) };
                // SAFETY: `pf` is retrace's own array of `pf.len()` pollfds, alive for the call; a negative descriptor is skipped.
                unsafe { libc::poll(pf.as_mut_ptr(), pf.len() as libc::nfds_t, ms) };
                for (i, &fd) in fds.iter().enumerate() {
                    let mut eff = pf[i].revents;
                    if on(fd).any(|w| w.kind == WatchKind::Kqueue) {
                        if eff & libc::POLLIN != 0 || held(fd) { kqueues.push(fd); }
                        continue;
                    }
                    if held(fd) { eff |= libc::POLLIN; }
                    if on(fd).any(|w| qualifies(w.kind, eff)) { ready.push(WakeReady::Fd { fd, revents: eff }); }
                }
                // A thread blocked in `poll` or `select` wakes when the host has anything for one of its descriptors, and the wake carries
                // the host's answer for every one of them (the thread's reply is made from it). The same rule as the call's own look.
                let mut polled: Vec<usize> = watches.iter().filter(|w| w.kind == WatchKind::Poll).map(|w| w.thread).collect();
                polled.dedup();
                for t in polled {
                    let revents: Vec<(u64, i16)> = watches.iter().filter(|w| w.kind == WatchKind::Poll && w.thread == t).map(|w| {
                        let i = fds.iter().position(|&f| f == w.fd).expect("the fd list holds every watch's descriptor");
                        (w.fd, poll_member_revents(pf[i].revents, w.events, held_for(w)))
                    }).collect();
                    if revents.iter().any(|r| r.1 != 0) { ready.push(WakeReady::Poll { thread: t as u32, revents }); }
                }
            }
            for fd in kqueues {
                let events = self.hostkq_wake_events(fd);
                if !events.is_empty() { ready.push(WakeReady::Kqueue { kq: fd, events }); }
            }
            if !ready.is_empty() {
                // A look that does not wait (an entry look, or an idle pass with nothing to wait out) records 0, however long its poll took.
                let clock = if no_wait { 0 } else { host_ticks().wrapping_sub(start) };
                return Some(OutsideWake { thread: self.threads.current() as u32, clock, at, ready });
            }
            if no_wait { return None; }
            if let Some(k) = limit { if host_ticks().wrapping_sub(start) >= k { return None; } }
        }
    }

    /// Both sides: the threads a wake wakes, in thread order, or why it does not fit this box's state. Pure: nothing changes. Each ready
    /// descriptor must be one some thread waits on (a wake for a descriptor nothing waits on is not a guess to make), and the whole wake
    /// must wake somebody (record never makes one that wakes nobody).
    ///
    /// A kqueue's part (M66) must name a kqueue some thread is blocked in `kevent` on, that holds a mirrored knote, and give it events that
    /// name its mirrored, enabled knotes and fit the room the waiter's call left (`GuestKqueues::plan_host`). A poll's part must name a
    /// thread blocked in `poll` or `select` whose call holds descriptors the host answers, give each exactly one `revents` of bits its entry
    /// could come back with (`plan_polled`), report something ready, and leave the call with an answer (not the timeout's).
    fn wake_plan(&self, w: &OutsideWake) -> Result<Vec<Watch>, String> {
        let watched = self.watched();
        let mut woken: Vec<Watch> = Vec::new();
        for r in &w.ready {
            match r {
                WakeReady::Fd { fd, revents } => {
                    // A kqueue's or a poll's waiter is woken by its own part of the wake, never by a descriptor's `revents`.
                    let on: Vec<&Watch> = watched.iter().filter(|x| x.fd == *fd && !matches!(x.kind, WatchKind::Kqueue | WatchKind::Poll)).collect();
                    if on.is_empty() {
                        return Err(format!("the recording's outside wake names fd {fd}, which no thread waits on in this replay"));
                    }
                    for x in on.into_iter().filter(|x| qualifies(x.kind, *revents)) {
                        if !woken.iter().any(|y| y.thread == x.thread) { woken.push(x.clone()); }
                    }
                }
                WakeReady::Kqueue { kq, events } => {
                    let Some(&(thread, _)) = self.threads.kevent_waiters().iter().find(|&&(_, f)| f == *kq) else {
                        return Err(format!("the recording's outside wake names kqueue {kq}, which no thread waits on in kevent in this replay"));
                    };
                    if !self.gkq.has_mirrored(*kq) {
                        return Err(format!("the recording's outside wake names kqueue {kq}, which holds no knote on a connection to another program in this replay"));
                    }
                    if events.is_empty() {
                        return Err(format!("the recording's outside wake gives kqueue {kq} no events"));
                    }
                    let Some(waiter) = self.gkq.waiter(*kq).filter(|x| x.tid == thread) else {
                        return Err(format!("the recording's outside wake names kqueue {kq}, whose waiter this replay holds no record of"));
                    };
                    let model = self.gkq.peek_events(*kq, waiter.nevents);
                    self.gkq.plan_host(*kq, &model, events, waiter.nevents).map_err(|m| format!("the recording's outside wake: {m}"))?;
                    if woken.iter().any(|y| y.thread == thread) {
                        return Err(format!("the recording's outside wake wakes thread {thread} twice (kqueue {kq})"));
                    }
                    woken.push(Watch { thread, fd: *kq, host: None, events: libc::POLLIN, kind: WatchKind::Kqueue });
                }
                WakeReady::Poll { thread, revents } => {
                    let t = *thread as usize;
                    let Some(spec) = self.gkq.poll_waiters().into_iter().find(|(x, _)| *x == t).map(|(_, s)| s) else {
                        return Err(format!("the recording's outside wake names the poll or select of thread {t}, which that thread is not blocked in in this replay"));
                    };
                    let what = format!("the recording's outside wake for the poll or select of thread {t}");
                    let members = self.poll_members(&spec);
                    if members.is_empty() {
                        return Err(format!("{what} names a call that holds no descriptor the host answers"));
                    }
                    plan_polled(&members, revents, &what)?;
                    // It must end the wait: the host reports something, and the reply made from it is not the call's own timeout.
                    if revents.iter().all(|r| r.1 == 0) {
                        return Err(format!("{what} reports nothing ready for any of its descriptors"));
                    }
                    let (rc, err, _) = self.poll_answer("poll or select", &spec, revents).map_err(|m| format!("{what}: {m}"))?;
                    if rc == 0 && !err {
                        return Err(format!("{what} leaves the call with nothing ready: what it reports does not answer what the call asked"));
                    }
                    if woken.iter().any(|y| y.thread == t) {
                        return Err(format!("the recording's outside wake wakes thread {t} twice"));
                    }
                    woken.push(Watch { thread: t, fd: members[0].0, host: None, events: members[0].1, kind: WatchKind::Poll });
                }
            }
        }
        if woken.is_empty() {
            return Err("the recording's outside wake wakes no thread: what it reports ready does not end any wait this replay has parked".to_string());
        }
        woken.sort_by_key(|x| x.thread);
        Ok(woken)
    }

    /// Both sides: apply a wake. The clock moves by what the program lived through, then every thread `wake_plan` chose, parked on a
    /// ready descriptor whose wait the host's `revents` satisfy, is made runnable, in thread order. Each one re-issues its call. A thread
    /// blocked in `kevent` is given its reply here instead: the model's own ready events, then the host's (`merge_host`), written to its
    /// event list as its wake (`deliver_wake`). So is a thread blocked in `poll` or `select`: the model's answer as it is now, with the
    /// host's `revents` the wake carries (`deliver_poll_host`).
    fn apply_wake(&mut self, w: &OutsideWake, threads: Vec<Watch>) -> Result<(), Unsupported> {
        self.advance_clock(w.clock);
        let wall = |m: String| Unsupported::from_marked(&m).unwrap_or_else(|| Unsupported::new(WallCategory::Threads, m));
        for x in threads {
            if x.kind == WatchKind::Poll {
                let revents: &[(u64, i16)] = w.ready.iter().find_map(|r| match r {
                    WakeReady::Poll { thread, revents } if *thread as usize == x.thread => Some(revents.as_slice()),
                    _ => None,
                }).expect("wake_plan chose this thread from the wake's own parts");
                self.deliver_poll_host(x.thread, revents).map_err(wall)?;
                continue;
            }
            if x.kind == WatchKind::Kqueue {
                let events: &[HostKevent] = w.ready.iter().find_map(|r| match r {
                    WakeReady::Kqueue { kq, events } if *kq == x.fd => Some(events.as_slice()),
                    _ => None,
                }).expect("wake_plan chose this kqueue from the wake's own parts");
                self.deliver_kevent_host(x.fd, events).map_err(wall)?;
                continue;
            }
            self.sockpark.forget(x.thread);
            // The wake ends the wait the `MSG_WAITALL` length belonged to.
            self.net_held.slots.waitall.remove(&x.thread);
            self.threads.wake(x.thread).map_err(wall)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A poll thread's wait is never ended by a descriptor's `revents`: its wake carries the events (`WakeReady::Poll`).
    #[test]
    fn a_poll_watch_is_not_woken_by_a_descriptors_revents() {
        assert!(!qualifies(WatchKind::Poll, libc::POLLIN | libc::POLLHUP | libc::POLLERR));
        assert!(qualifies(WatchKind::Read, libc::POLLHUP) && qualifies(WatchKind::Accept, libc::POLLIN) && !qualifies(WatchKind::Write, libc::POLLIN));
    }

    /// One descriptor's `revents` are the host's bits for what its entry asked and the three the kernel always reports, and a listener
    /// that holds a connection record took off the host's queue (which the host cannot see) is ready for a read the entry asked for.
    #[test]
    fn a_members_revents_are_what_it_asked_for_and_what_is_always_reported() {
        let (i, o) = (libc::POLLIN, libc::POLLOUT);
        assert_eq!(poll_member_revents(i | o, i, false), i, "a bit it did not ask for is the other call's");
        assert_eq!(poll_member_revents(libc::POLLHUP | i, o, false), libc::POLLHUP, "the end of a connection is always reported");
        assert_eq!(poll_member_revents(0, i, true), i, "a held connection is a read");
        assert_eq!(poll_member_revents(0, libc::POLLRDNORM, true), libc::POLLRDNORM, "as the bit it asked for");
        assert_eq!(poll_member_revents(0, o, true), 0, "and nothing for a call that asks only to write");
        assert_eq!(poll_member_revents(0, i, false), 0);
    }

    /// A recorded answer fits a call exactly when it names each descriptor the host answers once and no other, with only bits that entry could
    /// come back with.
    #[test]
    fn a_recorded_poll_answer_must_name_the_calls_descriptors_exactly() {
        let members = [(9, libc::POLLIN | libc::POLLOUT), (4, libc::POLLIN)];
        let fits = |r: &[(u64, i16)]| plan_polled(&members, r, "the note");
        assert_eq!(fits(&[(9, libc::POLLIN), (4, 0)]), Ok(()));
        assert_eq!(fits(&[(4, libc::POLLHUP), (9, libc::POLLOUT | libc::POLLERR)]), Ok(()), "any order, and the always-reported bits");
        assert_eq!(fits(&[(9, 0), (5, 0)]).unwrap_err(), "the note names fd 5, which is not one of its descriptors the host answers");
        assert_eq!(fits(&[(9, 0), (9, 0), (4, 0)]).unwrap_err(), "the note names fd 9 twice");
        assert_eq!(fits(&[(9, 0)]).unwrap_err(), "the note gives no answer for fd 4, which the host answers in its call");
        assert_eq!(fits(&[(9, 0), (4, libc::POLLOUT)]).unwrap_err(), "the note gives fd 4 the revents 0x4, which its call did not ask for (it asked 0x1)");
        assert_eq!(plan_polled(&[], &[], "the note"), Ok(()), "a call with no such descriptor has no answer");
        assert!(plan_polled(&[], &[(3, 0)], "the note").is_err(), "and a note for one is not its own");
    }

    /// One rule for the look and the call (review of task 6, M1): the look wakes a `poll` or `select` thread when any of its members'
    /// `revents` is non-zero, so every non-zero `revents` the host can give a member must be a descriptor the call counts ready, or the wake
    /// would not fit the call it wakes. A `select` counts a member from `select_host_ready`, a listener's included.
    #[test]
    fn a_member_the_look_calls_ready_is_one_the_select_counts() {
        let bits = [libc::POLLIN, libc::POLLOUT, libc::POLLERR, libc::POLLHUP, libc::POLLNVAL];
        for (inr, inw) in [(true, false), (false, true), (true, true)] {
            let events = if inr { libc::POLLIN } else { 0 } | if inw { libc::POLLOUT } else { 0 };
            for mask in 0..1 << bits.len() {
                let host = bits.iter().enumerate().filter(|(i, _)| mask >> i & 1 != 0).fold(0, |a, (_, b)| a | b);
                for held in [false, true] {
                    let rv = poll_member_revents(host, events, held);
                    let (r, w) = select_host_ready(rv, inr, inw);
                    assert_eq!(rv != 0, r || w, "host revents {host:#x}, held {held}, asked read {inr} write {inw}: the look sees {rv:#x}, the select counts ({r}, {w})");
                }
            }
        }
    }
}
