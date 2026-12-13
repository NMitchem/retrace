//! M66 (D3, D4): waiting on another program. A thread that would wait on a connection to another program, or on a listener
//! another program connects to, parks (`net.rs`). What it waits on is the **watched set**. At the points where the scheduler
//! already decides (`schedule_after_block`) record looks at the host descriptors in that set and, when something is ready, writes
//! one `OutsideWake` and applies it; replay reads the same wake at the same point and applies it to the same threads. Both sides
//! apply a wake with the one method, `apply_wake`, so a wake means the same on each (symmetry rule 1), and replay never touches a
//! host descriptor.
//!
//! - `watched`: every thread parked on an outside end or a listener, and every thread blocked in `kevent` on a kqueue that mirrors a
//!   knote on such a descriptor, in thread order (a pure function of the model; `host` is the record-only host descriptor, and for a
//!   kqueue the host kqueue itself, which `hostkq.rs` keeps in step);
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
/// blocked in `BlockReason::Kevent` on a guest kqueue that mirrors a knote on another program's connection or listener (M66, D5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WatchKind { Accept, Read, Write, Kqueue }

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
    /// Record: the `MSG_WAITALL` length of the read each thread is parked in (a read with part of its bytes is not ready).
    pub(crate) waitall: BTreeMap<usize, u64>,
    /// Record: the answer of the write (or `sendmsg`) the park decision just made on the host and finished whole. The write arm
    /// answers the guest with it instead of forwarding again.
    pub(crate) answer: Option<(u64, bool)>,
}

/// Does a wake that reports `revents` end a wait of `kind`? The wanted event, or the end of the connection (`POLLHUP`), an error or
/// an invalid descriptor, which the re-issued call answers at once. A kqueue waiter is not judged by `revents` (a `WakeReady::Fd` never
/// names one): its wake carries the events themselves.
pub(crate) fn qualifies(kind: WatchKind, revents: i16) -> bool {
    if kind == WatchKind::Kqueue { return false; }
    if revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 { return true; }
    match kind {
        WatchKind::Accept | WatchKind::Read => revents & libc::POLLIN != 0,
        WatchKind::Write => revents & libc::POLLOUT != 0,
        WatchKind::Kqueue => unreachable!("returned above"),
    }
}

impl Box_ {
    /// Every thread parked on a descriptor another program can make ready, in thread order: an accept on a listener, a read or a
    /// write on an outside connection. A pure function of the model; `host` is filled on record only.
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
        out.sort_by_key(|w| w.thread);
        out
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
                let held = |fd: u64| on(fd).any(|w| match w.kind {
                    WatchKind::Accept => this.gkq.listener_of(fd).is_some_and(|id| this.net_held.outside_held_for(id)),
                    WatchKind::Kqueue => this.hostkq_fresh(fd),
                    _ => false,
                });
                let partial = |fd: u64, h: i32| {
                    let mut readers = on(fd).filter(|w| w.kind == WatchKind::Read).peekable();
                    readers.peek().is_some() && readers.all(|w| this.net_held.slots.waitall.get(&w.thread)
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
    /// name its mirrored, enabled knotes and fit the room the waiter's call left (`GuestKqueues::plan_host`).
    fn wake_plan(&self, w: &OutsideWake) -> Result<Vec<Watch>, String> {
        let watched = self.watched();
        let mut woken: Vec<Watch> = Vec::new();
        for r in &w.ready {
            match r {
                WakeReady::Fd { fd, revents } => {
                    // A kqueue's waiter is woken by its own part of the wake, never by a descriptor's `revents`.
                    let on: Vec<&Watch> = watched.iter().filter(|x| x.fd == *fd && x.kind != WatchKind::Kqueue).collect();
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
                WakeReady::Poll { .. } => {
                    return Err("the recording's outside wake names a poll set, which no thread waits on in this replay".to_string());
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
    /// event list as its wake (`deliver_wake`).
    fn apply_wake(&mut self, w: &OutsideWake, threads: Vec<Watch>) -> Result<(), Unsupported> {
        self.advance_clock(w.clock);
        let wall = |m: String| Unsupported::from_marked(&m).unwrap_or_else(|| Unsupported::new(WallCategory::Threads, m));
        for x in threads {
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
