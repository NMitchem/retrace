//! M14: the guest's thread table and its cooperative scheduler. M16 additionally makes this module
//! the owner of per-thread signal state — the blocked mask, the pending set and the alternate stack
//! (see `Thread`'s `mask`/`pending`/`altstack` fields below), moved here from `SigTable` because
//! POSIX makes those three per-thread while dispositions stay process-wide and remain in `sig.rs`.
//!
//! **This module is deliberately VM-free.** Nothing here touches HVF, the vCPU, or guest memory —
//! it is bookkeeping plus one pick function, which is why it can be unit-tested exhaustively in
//! milliseconds while the rest of M14 needs a VM and `--test-threads=1`.
//!
//! **Why the scheduler is a pure function.** `pick_next` returns the lowest-indexed runnable
//! thread. Given the guest's own syscall sequence the choice is forced, so record and replay
//! schedule identically with nothing recorded and no trace-format change. That is symmetry rule 2:
//! deterministic behaviour belongs below the trace, where it fires identically on both sides.
// `retrace-box` imports Regs PRIVATELY at lib.rs:4 (`use retrace_trace::{Regs, Region};`), so
// `crate::Regs` does NOT resolve from a submodule. Import it from its own crate.
use retrace_trace::Regs;

/// One thread's register context.
///
/// This is `BoxState`'s register subset — which M4's checkpoint tests already prove is sufficient
/// to restore a vCPU mid-run — **plus `tpidrro_el0`, which `BoxState` does not carry.** Its absence
/// there is correct: the thread pointer is a constant (`TSD_IPA`) until threads exist. Threads are
/// exactly what makes it vary, so the one register the existing context set omits is the one M14
/// makes per-thread. Note `tpidr_el0` is NOT here: macOS 26 reads the CPU number from its low bits
/// and it must stay 0 for every thread (M2-cpuid).
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadCtx {
    pub regs: Regs,
    pub fp: [u128; 32],
    pub fpcr: u64,
    pub fpsr: u64,
    pub tpidrro_el0: u64,
    pub elr: u64,
    pub spsr: u64,
}

impl ThreadCtx {
    pub fn zeroed() -> Self {
        Self {
            // `Regs` derives Debug/Clone/PartialEq/Eq/Serialize/Deserialize but NOT Default —
            // construct it field-by-field rather than adding a derive to the trace crate.
            regs: Regs { x: [0u64; 31], pc: 0, sp_el0: 0, cpsr: 0 },
            fp: [0u128; 32],
            fpcr: 0,
            fpsr: 0,
            tpidrro_el0: 0,
            elr: 0,
            spsr: 0,
        }
    }
}

/// Why a thread cannot currently run.
///
/// The variants are deliberately concrete rather than an opaque token: `unblock_joiners_of` has to
/// decide who a thread exit wakes, and that is only answerable if the reason names its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// Waiting for thread `target` to exit (`pthread_join`).
    Join { target: usize },
    /// Waiting on a futex-shaped address (the primitive Task 1 measured).
    Wait { addr: u64 },
    /// M18 Stage 2b: waiting on a mach semaphore, keyed by PORT NAME.
    ///
    /// **The key lives in a different address space from every other variant here, and that is the
    /// whole point.** `Wait { addr }` correlates on `pthread + 0x34`, a guest memory address the box
    /// already tracks, because that is the value `__ulock_wait`/`__ulock_wake` name. A mach
    /// semaphore names a PORT in retrace's OWN IPC space, minted by a forwarded `semaphore_create`
    /// (a `mach_msg2` RPC, msgh_id 3418) and reaching the guest in that call's recorded reply. Both
    /// halves of the pair then carry it in `args[0]` — the traps name no guest address at all, so
    /// there is nothing here for `Wait`'s correlation to work on.
    /// Stage 2a measured that `dispatch_semaphore_wait` does not lower to a ulock at all
    /// (`num=515` appears nowhere in either trace), so there is no address to correlate on and this
    /// cannot be folded into `Wait`.
    ///
    /// That port name **varies between recordings** — `0x1403` in Stage 2a's traces, `0x1103` in
    /// Stage 2b Task 2's run — because it is whatever the host kernel handed retrace's own
    /// `semaphore_create`. Harmless, and load-bearing to keep harmless: replay applies the recorded
    /// reply verbatim, so both halves of ONE record/replay pair key on an identical value. Nothing
    /// may cache, hardcode, or compare this port across runs.
    ///
    /// Numeric collision with a `Wait` address is possible and harmless: the variants are distinct,
    /// so `unblock_waiters_on` and `unblock_sem_waiters_on` cannot wake each other's sleepers.
    ///
    /// M52 §3d: `deadline` is `None` for `semaphore_wait_trap` (-36) and a guest-clock value, in
    /// `Kevent`'s domain, for `semaphore_timedwait_trap` (-38), which `Box_::sem_timed_out` answers
    /// `KERN_OPERATION_TIMED_OUT`. A signal or a destroy ends either wait first.
    Sem { port: u64, deadline: Option<u64> },
    /// M18 Stage 2b: a workqueue worker parked in `workq_kernreturn(0x4)`, waiting for the kernel
    /// to hand it more work.
    ///
    /// **Keyless.** A plain worker parked here is never woken: M18's scope excludes thread reuse, so
    /// it stays parked for the rest of the run, which is what makes `pick_next` hand the vCPU back to
    /// main. The one exception since M46 is the event manager, parked in
    /// `workq_kernreturn(THREAD_KEVENT_RETURN)`: a knote activation re-enters it through
    /// `ThreadTable::unpark` with a fresh register block (`Box_::request_manager`).
    ///
    /// `Blocked`, not `Exited`, because a parked workqueue thread is **alive**: the real kernel can
    /// re-enter it with new work. `Exited` carries a return value a parked worker does not have, and
    /// would make `live()` lie about how many threads the guest has. If a later stage models reuse,
    /// the wake belongs here — re-entering at `_start_wqthread` with a fresh register block (flags
    /// bit 17 SET, the reused path), not resuming the park trap's return.
    Parked,
    /// M48 §3c: blocked in `kevent` on the guest kqueue `kq` (its guest fd).
    ///
    /// `deadline` is on the guest clock (`Box_::now_guest`'s domain, the same as M46's timer
    /// deadlines), or `None` for a NULL timeout. A 1 ns timeout converts to 0 ticks, so its deadline
    /// is the call's own "now": it blocks and is woken in the same `schedule_after_block` (§11b item
    /// 8). Woken by a change that activates one of the kqueue's knotes, by a pipe write it watches,
    /// or by its deadline (`Box_::wake_due_threads`). The waiter's event list lives in `gkq`, not
    /// here, so the variant stays `Copy`.
    Kevent { kq: u64, deadline: Option<u64> },
    /// M48 §3e: blocked in `psynch_cvwait` on the condition variable at guest address `addr`. The
    /// key is the address for the reason `Wait`'s is: the kernel keys a cv's wait queue by it, and
    /// so does `psynch.rs`. Woken by a `psynch_cvsignal` or `psynch_cvbroad` the port says reaches
    /// it (`Box_::guest_psynch`), or at `deadline`, a guest-clock value in `Kevent`'s domain, which
    /// is `None` for an untimed wait (`Box_::cv_timed_out`).
    Cv { addr: u64, deadline: Option<u64> },
    /// M52 §3f: blocked in `psynch_mutexwait` on the mutex at guest address `addr`, for the reason
    /// `Cv`'s key is an address: the kernel keys a private mutex's wait queue by it, and so does
    /// `psynch.rs`. Never timed. Woken by a `psynch_mutexdrop` the port says reaches it
    /// (`Box_::guest_psynch`), in queue order, with the word the drop computed.
    Mutex { addr: u64 },
    /// M49 §3f S3: asleep in `__semwait_signal`'s relative-timeout shape until `deadline`, a
    /// guest-clock value in `Kevent`'s domain (R6). **Keyed by thread, not by port**: every sleeper
    /// passes libc's one `clock_sem`, so a port key would make every sleeper one waiter. Nothing
    /// signals the semaphore, in either order: the model refuses a `cond_sem` the semaphore traps
    /// touched before the sleep (`SleepModel::admit`), and a semaphore trap or `semaphore_destroy`
    /// on one an admitted sleep used (`SleepModel::check_sleep_semaphore`, Ruling T5-I2). So the
    /// deadline is the only wake (`Box_::sleep_timed_out`), and a sleep always has one.
    Sleep { deadline: u64 },
    /// M52 §3e: the thread yielded (`swtch_pri` -59, `thread_switch` -61). Blocked only for the
    /// instant between the trap and the settle that ends it (`ThreadTable::end_yield`, called by
    /// `Box_::schedule_after_block`), so it carries nothing and no other event can see it.
    Yield,
    /// M53 §3e: blocked in `poll`, `select` or `pselect` over guest pipes. `deadline` is on the guest
    /// clock, or `None` for an infinite timeout. The descriptors and the reply's address live in
    /// `gkq`, not here, so the variant stays `Copy`. Woken by a pipe change that makes one ready
    /// (`Box_::wake_poll_waiters`) or by its deadline (`Box_::poll_timed_out`).
    Poll { deadline: Option<u64> },
    /// M53 §3f: blocked in `sigsuspend` (`pause` is libc's `sigsuspend` of the current mask), the
    /// thread's mask now the call's argument and `saved_mask` the mask the call found. Never timed.
    /// Woken only by a signal the argument mask lets through (`ThreadTable::interrupt`), which runs
    /// its handler and returns `EINTR`. With no signal source left it is the deadlock wall (D1).
    SigSuspend { saved_mask: u32 },
    /// M65 §3e: parked in a blocking `accept` on the TCP listener at guest descriptor `fd`, which had no
    /// connection pending. The thread's context is rewound onto its `svc` (`Box_::park_socket_call`), so it
    /// re-issues the call when `Box_::wake_socket_waiters` wakes it. Never timed: a listener's `SO_RCVTIMEO` does not end an accept natively (measured, `tcp_dyn accepttimeo`).
    SockAccept { fd: u64 },
    /// M65 §3e: parked in a blocking read on the in-program TCP end at `fd` with nothing to read. `deadline` is
    /// on the guest clock, from `SO_RCVTIMEO`; `Box_::sock_timed_out` answers `EAGAIN` there.
    SockRecv { fd: u64, deadline: Option<u64> },
    /// M65 §3e: parked in a blocking write on the in-program TCP end at `fd` that its peer's buffer cannot take.
    /// `deadline` is from `SO_SNDTIMEO`; `Box_::sock_timed_out` answers the bytes already written, or `EAGAIN`.
    SockSend { fd: u64, deadline: Option<u64> },
}

impl BlockReason {
    /// M48 §3d: the guest-clock deadline a timed wait ends at. `None` for a wait with no timeout and
    /// for every reason that is not a timed wait. The match names every variant, so a new blocking
    /// primitive must say here whether it carries one.
    pub fn deadline(&self) -> Option<u64> {
        match *self {
            BlockReason::Kevent { deadline, .. } | BlockReason::Cv { deadline, .. }
            | BlockReason::Sem { deadline, .. } | BlockReason::Poll { deadline }
            | BlockReason::SockRecv { deadline, .. } | BlockReason::SockSend { deadline, .. } => deadline,
            BlockReason::Sleep { deadline } => Some(deadline),
            BlockReason::Join { .. } | BlockReason::Wait { .. } | BlockReason::Parked | BlockReason::Yield
            | BlockReason::Mutex { .. } | BlockReason::SigSuspend { .. } | BlockReason::SockAccept { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadState {
    Runnable,
    Blocked(BlockReason),
    /// Exited with this return value. Kept in the table rather than removed: `join` may arrive
    /// AFTER the exit, and a removed thread cannot answer it. Indices must also stay stable.
    Exited(u64),
}

/// M52 §3c: the synthetic id `thread_selfid` answers for the main thread. Natively ids run around
/// 49 490 000; any nonzero constant serves, and this one is plainly not a host id.
pub const MAIN_THREAD_ID: u64 = 0x10_0000;

#[derive(Clone, Debug)]
pub struct Thread {
    /// M52 §3c: this thread's `thread_selfid`, assigned at creation, never reused.
    pub id: u64,
    pub ctx: ThreadCtx,
    pub state: ThreadState,
    /// `(base, len)` of the guest-allocated stack. The guest maps its own thread stacks, so M14
    /// never places one; this is recorded for teardown and for diagnostics only.
    pub stack: (u64, u64),
    /// M16: bit `(sig - 1)`, the same `sigset_t` encoding `SigTable.blocked` used before the split.
    /// Per-thread because POSIX makes it so; INHERITED by value at `spawn`.
    pub mask: u32,
    /// M16: signals raised for this thread while its mask blocked them. Materialised at the next
    /// unmask, which is a syscall landmark — the anchor that keeps delivery above the trace.
    pub pending: u32,
    /// M16: per-thread, and deliberately NOT inherited — a new thread starts with no alt stack.
    pub altstack: Option<(u64, u64, u64)>,
    /// M16: this thread has been redirected into a handler and has not been scheduled since.
    /// A second signal arriving now would stack a frame on a context that never ran the first —
    /// fail loud rather than guess at the kernel's queueing order.
    pub redirected: bool,
    /// M48 §3f: this thread's `S3_6_C15_C1_5`, the JIT write-protect register. Per thread, as
    /// native's is (§2c). It starts at 0 for every thread, main included (R1), and is never
    /// inherited: native starts a thread protected even when its creator is write-enabled. Only
    /// `Box_::sprr_write` changes it, with an admitted value.
    pub sprr: u64,
    /// M53 §3f: the mask the NEXT signal frame built for this thread records as the one `sigreturn`
    /// restores, in place of its current mask. Set by `sigsuspend` to the pre-call mask (xnu's
    /// `uu_oldmask`: the handler runs under the argument mask, and returns to the mask the call
    /// found). Consumed by `Box_::deliver_signal_to`.
    pub frame_mask: Option<u32>,
    /// M55 §3f: bit `(sig - 1)` of the pending signals the kernel raised (SIGPIPE after an `EPIPE`), whose
    /// frame carries `si_code` 0 rather than `SI_USER` when they are materialised.
    pub kernel_origin: u32,
}

#[derive(Clone, Debug)]
pub struct ThreadTable {
    threads: Vec<Thread>,
    current: usize,
    /// M52 §3c: the id the next `spawn` assigns; an exited thread's id is never reused.
    next_id: u64,
}

impl ThreadTable {
    /// A guest starts with exactly one thread, so a single-threaded guest has a one-entry table and
    /// takes precisely the pre-M14 path. That is the compatibility argument for every M0–M13 gate.
    pub fn new(main: ThreadCtx) -> Self {
        Self {
            threads: vec![Thread {
                id: MAIN_THREAD_ID,
                ctx: main,
                state: ThreadState::Runnable,
                stack: (0, 0),
                mask: 0,
                pending: 0,
                altstack: None,
                redirected: false,
                sprr: 0,
                frame_mask: None,
                kernel_origin: 0,
            }],
            current: 0,
            next_id: MAIN_THREAD_ID + 1,
        }
    }

    /// M54 t3: the id `reset_for_exec` will give the new image's thread (an exited thread's id is never
    /// reused, so it is the one `spawn` would assign next).
    pub fn next_id(&self) -> u64 { self.next_id }

    /// M54 t3 (Ruling T0-i): what is pending on the process's only thread after exec: the union (a set)
    /// of every thread's pending signals, M17's pends on blocked threads and M53's process-directed pends
    /// on main among them, less `ignored` (bit `sig - 1`), the signals that are `SIG_IGN` after exec. An
    /// ignored signal is dropped at generation, so the subtraction is defensive.
    pub fn exec_pending(&self, ignored: u32) -> u32 {
        self.threads.iter().fold(0u32, |m, t| m | t.pending) & !ignored
    }

    /// M54 t3 (Ruling T3-a): the lowest signal pending after exec that the caller's mask, which the new
    /// thread keeps, does not block. Natively the new image takes it as soon as it starts. `None` when
    /// every pending signal stays masked.
    pub fn exec_unmasked_pending(&self, caller: usize, ignored: u32) -> Option<u64> {
        let open = self.exec_pending(ignored) & !self.threads[caller].mask;
        (open != 0).then(|| u64::from(open.trailing_zeros()) + 1)
    }

    /// M54 t3 (spec 3d): exec. The caller becomes the only thread: at table index 0, running, holding
    /// `ctx` (the new image's start state) and the fresh id `next_id` (returned). Every other thread is
    /// dropped with its context and blocked state. The caller's mask is kept; its pending set becomes
    /// `exec_pending(ignored)`; its alternate stack, SPRR view, `redirected` and `frame_mask` reset.
    pub fn reset_for_exec(&mut self, caller: usize, ctx: ThreadCtx, ignored: u32) -> u64 {
        let pending = self.exec_pending(ignored);
        let mask = self.threads[caller].mask;
        let id = self.next_id;
        self.next_id += 1;
        self.threads = vec![Thread {
            id, ctx, state: ThreadState::Runnable, stack: (0, 0), mask, pending,
            altstack: None, redirected: false, sprr: 0, frame_mask: None, kernel_origin: 0,
        }];
        self.current = 0;
        id
    }

    pub fn current(&self) -> usize { self.current }
    pub fn id_of(&self, tid: usize) -> u64 { self.threads[tid].id }
    pub fn len(&self) -> usize { self.threads.len() }
    pub fn is_empty(&self) -> bool { self.threads.is_empty() }
    pub fn state_of(&self, tid: usize) -> ThreadState { self.threads[tid].state }

    /// `(base, len)` of `tid`'s stack. M46's manager re-entry reads the base: it is the `x2` a
    /// workqueue upcall carries.
    pub fn stack_of(&self, tid: usize) -> (u64, u64) { self.threads[tid].stack }

    /// M46: make a parked workqueue thread runnable again. This is the reuse wake
    /// `BlockReason::Parked`'s doc reserved, used only for the event manager. Asserts the thread was
    /// parked, because waking anything else here would be a scheduling bug.
    ///
    /// **Asserts no signal is pending on it, masked or not.** `Box_::should_pend_for` pends a
    /// signal on any `Blocked(_)` target, `Parked` included. While the thread stayed parked,
    /// `assert_no_stranded_signals` would catch that signal at exit. This wake makes the thread
    /// Runnable, and its caller then replaces the thread's context with a fresh upcall block
    /// (`Box_::enter_manager`). A signal pending here would vanish where no assert sees it, and
    /// record and replay would agree while it did. That is the class the M18 `semaphore_signal_trap`
    /// arm asserts against.
    ///
    /// The predicate is the whole pending set, not `peek_deliverable`, which filters by mask. The
    /// mask a pending-but-masked signal waits on is not measured for this thread either. The
    /// manager's mask is inherited from whichever thread requested it (`spawn`), not whatever the
    /// kernel gives a workqueue thread, and whether the kernel's reuse re-entry resets it is part of
    /// the owed measurement. Below the trace, so it fires identically on record and replay.
    pub fn unpark(&mut self, tid: usize) {
        let pending = self.threads[tid].pending;
        if pending != 0 {
            retrace_arch::refuse!(Threads, "unpark of parked workqueue thread {tid} with signal set {pending:#x} pending (bit n \
                 is signal n+1, masked or not). The re-entry replaces its context with a fresh upcall \
                 block, so the signal would vanish where assert_no_stranded_signals cannot see it. \
                 Measure the kernel's register state for a parked workqueue manager that a signal \
                 interrupts, as blockedctx.rs does for a __ulock_wait-blocked thread, and model the \
                 delivery on both sides before allowing this.");
        }
        assert_eq!(self.threads[tid].state, ThreadState::Blocked(BlockReason::Parked),
            "unpark of thread {tid}, which is not parked");
        self.threads[tid].state = ThreadState::Runnable;
    }

    pub fn ctx_of(&self, tid: usize) -> &ThreadCtx { &self.threads[tid].ctx }
    pub fn ctx_mut(&mut self, tid: usize) -> &mut ThreadCtx { &mut self.threads[tid].ctx }

    // ---- M16: per-thread mask, pending set, and alternate stack ----------------------------

    /// `1u32 << (sig - 1)`, guarded — the moved counterpart of `SigTable::idx`, which used to sit
    /// between every mask access and the shift. Range-checked against the SAME bound `SigTable`
    /// uses (`NSIG` == 32, i.e. signals 1..=31), deliberately, not 1..=32: `take_deliverable`'s
    /// result is looked up in `SigTable::action`, so a signal this guard admitted but `idx` rejected
    /// would panic far from the mistake instead of here, at the point it was made. Fix round 2
    /// (review finding 1): the review found `is_blocked_for`/`pend`/`take_deliverable` computed this
    /// shift unguarded — `sig == 0` underflows `sig - 1` (a shift-overflow panic in debug, a masked
    /// shift onto bit 31 in release), and `sig == 32` is representable in the `u32` mask but not in
    /// `SigTable`'s 1..=31.
    fn sig_bit(sig: u64) -> u32 {
        assert!(
            sig >= 1 && (sig as usize) < retrace_arch::NSIG,
            "signal {sig} out of range 1..{} — the caller passed a signal number no thread's mask \
             can represent; widen the mask or reject it at the syscall arm",
            retrace_arch::NSIG
        );
        1u32 << (sig - 1)
    }

    pub fn mask_of(&self, tid: usize) -> u32 { self.threads[tid].mask }

    /// `SigTable::set_mask`'s arithmetic, moved verbatim, including its fail-loud `how` panic.
    pub fn set_mask_of(&mut self, tid: usize, how: u64, set: u32) -> u32 {
        let old = self.threads[tid].mask;
        self.threads[tid].mask = match how {
            retrace_arch::SIG_BLOCK => old | set,
            retrace_arch::SIG_UNBLOCK => old & !set,
            retrace_arch::SIG_SETMASK => set,
            _ => retrace_arch::refuse!(Signals, "sigprocmask how={how} is not BLOCK(1)/UNBLOCK(2)/SETMASK(3) — an unmodelled \
                 value, not a guest error to swallow"),
        };
        old
    }

    pub fn is_blocked_for(&self, tid: usize, sig: u64) -> bool {
        self.threads[tid].mask & Self::sig_bit(sig) != 0
    }

    /// M55 §3f: pend `sig` as one the kernel raised (its frame is `si_code` 0).
    pub fn pend_kernel(&mut self, tid: usize, sig: u64) {
        self.pend(tid, sig);
        self.threads[tid].kernel_origin |= Self::sig_bit(sig);
    }

    /// Was `sig` pended on `tid` by the kernel? Clears the mark: asked once, at the delivery.
    pub fn take_kernel_origin(&mut self, tid: usize, sig: u64) -> bool {
        let bit = Self::sig_bit(sig);
        let was = self.threads[tid].kernel_origin & bit != 0;
        self.threads[tid].kernel_origin &= !bit;
        was
    }

    pub fn pend(&mut self, tid: usize, sig: u64) {
        self.threads[tid].pending |= Self::sig_bit(sig);
    }

    /// M54 t4 (C5): drop `bits` (bit `sig - 1`) from `tid`'s pending set: the signals exec discards.
    pub fn clear_pending_of(&mut self, tid: usize, bits: u32) { self.threads[tid].pending &= !bits; }

    pub fn pending_of(&self, tid: usize) -> u32 { self.threads[tid].pending }

    /// M17: the same question `take_deliverable` answers, WITHOUT clearing the bit.
    ///
    /// Needed because the wake site must count how many woken threads have a deliverable signal
    /// before materialising any of them — and `take_deliverable`'s clear is exactly what makes it
    /// safe to call once per landmark. Asking with it would consume the signal it was asking about.
    pub fn peek_deliverable(&self, tid: usize) -> Option<u64> {
        let t = &self.threads[tid];
        let ready = t.pending & !t.mask;
        if ready == 0 { return None; }
        Some(ready.trailing_zeros() as u64 + 1)
    }

    /// The lowest-numbered pending signal this thread's mask no longer blocks, CLEARED as it is
    /// taken.
    pub fn take_deliverable(&mut self, tid: usize) -> Option<u64> {
        let t = &mut self.threads[tid];
        let ready = t.pending & !t.mask;
        if ready == 0 {
            return None;
        }
        let sig = ready.trailing_zeros() as u64 + 1;
        t.pending &= !Self::sig_bit(sig);
        Some(sig)
    }

    pub fn altstack_of(&self, tid: usize) -> Option<(u64, u64, u64)> { self.threads[tid].altstack }

    /// M16: has `tid` been redirected into a handler it has not yet run?
    pub fn is_redirected(&self, tid: usize) -> bool { self.threads[tid].redirected }

    /// M16: mark (or clear) `tid`'s redirected flag. `deliver_signal_to` sets it on the target it
    /// just redirected; `switch_to` clears it for the thread being switched TO, because that thread
    /// is now running the handler it was given.
    pub fn set_redirected(&mut self, tid: usize, redirected: bool) {
        self.threads[tid].redirected = redirected;
    }

    pub fn set_altstack_of(
        &mut self,
        tid: usize,
        ss: Option<(u64, u64, u64)>,
    ) -> Option<(u64, u64, u64)> {
        std::mem::replace(&mut self.threads[tid].altstack, ss)
    }

    /// M48 §3f: `tid`'s `S3_6_C15_C1_5` (R1: 0 until written).
    pub fn sprr_of(&self, tid: usize) -> u64 { self.threads[tid].sprr }

    /// M48 §3f: set `tid`'s register. `Box_::sprr_write` is the only production caller, with an
    /// admitted value, and it syncs the view after.
    pub fn set_sprr_of(&mut self, tid: usize, value: u64) { self.threads[tid].sprr = value; }

    /// Threads that have not exited.
    pub fn live(&self) -> usize {
        self.threads.iter().filter(|t| !matches!(t.state, ThreadState::Exited(_))).count()
    }

    /// Append a runnable thread. Does **not** switch: the real kernel returns to the caller after
    /// `bsdthread_create`, and a switch here would reorder the guest's own output.
    ///
    /// POSIX inherits the creating thread's signal mask at `pthread_create`, BY VALUE. The
    /// alternate stack is NOT inherited — a new thread starts with none.
    pub fn spawn(&mut self, ctx: ThreadCtx, stack: (u64, u64)) -> usize {
        let mask = self.threads[self.current].mask;
        let id = self.next_id;
        self.next_id += 1;
        self.threads.push(Thread {
            id,
            ctx,
            state: ThreadState::Runnable,
            stack,
            mask,
            pending: 0,
            altstack: None,
            redirected: false,
            sprr: 0,
            frame_mask: None,
            kernel_origin: 0,
        });
        self.threads.len() - 1
    }

    /// Block the current thread on `reason`.
    ///
    /// For `Join { target }`: guarded against a target that has ALREADY exited (fix round 1,
    /// M-1). `unblock_joiners_of(target)` fires exactly once, at `target`'s exit — if that has
    /// already happened, it will not fire again, so blocking anyway waits forever on a wake that
    /// already happened (M14 Task 4's review; carried forward and made mandatory at Task 8). This
    /// used to live in a separate wrapper (`block_on_join`) that callers had to opt into; folded
    /// into `block` itself so every caller of the ONE public entry point — including this
    /// module's own tests — gets the guard, not just callers who remembered the wrapper existed.
    /// `Wait { .. }` is unaffected: it has no analogous "already satisfied" state to check here
    /// (that check is `guest_ulock_wait`'s, against live guest memory, not this table's).
    /// `Sem { .. }` and `Parked` are unaffected for the same shape of reason: a mach semaphore's
    /// count lives in guest memory libdispatch owns — this table never sees it, and the guest's own
    /// fast path already decided it must block before issuing the trap — and a park is
    /// unconditional, having nothing to be already-satisfied by.
    pub fn block(&mut self, reason: BlockReason) {
        if let BlockReason::Join { target } = reason {
            if matches!(self.state_of(target), ThreadState::Exited(_)) {
                return;
            }
        }
        self.threads[self.current].state = ThreadState::Blocked(reason);
    }

    pub fn switch_to(&mut self, tid: usize) {
        assert!(tid < self.threads.len(), "switch to nonexistent thread {tid}");
        self.current = tid;
        // M16: `tid` is now running — if it was redirected into a handler, it is about to run that
        // handler, so the "un-run redirection" this flag guards against no longer holds.
        self.threads[tid].redirected = false;
    }

    pub fn exit_current(&mut self, code: u64) {
        self.threads[self.current].state = ThreadState::Exited(code);
    }

    /// Wake everyone joined on `tid`. Called on thread exit.
    ///
    /// M17: returns the woken tids, for the same reason `unblock_waiters_on` does — except here the
    /// caller uses them only as a TRIPWIRE. Nothing produces `BlockReason::Join` today, so this
    /// wakes nobody; M17's "exactly one materialisation site" rests on that, and a silent change
    /// would strand a signal rather than fail.
    pub fn unblock_joiners_of(&mut self, tid: usize) -> Vec<usize> {
        let mut woken = Vec::new();
        for (i, t) in self.threads.iter_mut().enumerate() {
            if let ThreadState::Blocked(BlockReason::Join { target }) = t.state {
                if target == tid {
                    t.state = ThreadState::Runnable;
                    woken.push(i);
                }
            }
        }
        woken
    }

    /// Wake every thread waiting on exactly `addr`. Returns which tids were woken.
    ///
    /// **This is the wake seam, and it matches by ADDRESS EQUALITY — measured, not fabricated.**
    /// Task 8's review established that nothing woke a `Blocked(Wait { addr })` thread in any form,
    /// and correctly declined to invent an address→thread-index correlation. It does not need one:
    /// M14 Task 9 disassembled both halves of the pair (`.superpowers/…/task-9-measurements.md`) and
    /// they name the *same word*, `pthread + 0x34` —
    ///   * `__pthread_join` at `0x9028`:        `add x21, x19, #0x34` … `bl ___ulock_wait`
    ///   * `__pthread_joiner_wake` at `0x66f0`: `add x1,  x19, #0x34` … `bl ___ulock_wake`
    ///
    /// so equality on the address the guest itself supplies is the whole correlation.
    ///
    /// Returning the woken tids rather than `()` is what lets the caller's test tell "woke the
    /// right one" apart from "woke everything" — `Vec::len()` still answers that older question —
    /// and since M17 the IDENTITY is what lets the dispatch arms materialise a pending signal on
    /// the thread that just became runnable. An empty result is legal and not an error: the real
    /// kernel answers `ENOENT` when no one is waiting and `__pthread_joiner_wake` treats that as
    /// success (its `cmn w0, #0x2` / `b.eq` return path).
    pub fn unblock_waiters_on(&mut self, addr: u64) -> Vec<usize> {
        let mut woken = Vec::new();
        for (tid, t) in self.threads.iter_mut().enumerate() {
            if let ThreadState::Blocked(BlockReason::Wait { addr: a }) = t.state {
                if a == addr {
                    t.state = ThreadState::Runnable;
                    woken.push(tid);
                }
            }
        }
        woken
    }

    /// Wake every thread waiting on the mach semaphore named by `port`. Returns which tids woke.
    ///
    /// Sibling of `unblock_waiters_on`, and identical in every respect except the namespace of the
    /// key — see `BlockReason::Sem`. Returning the tids rather than `()` is what lets the caller
    /// materialise a signal pended on a thread that could not run, exactly as M17 uses the ulock
    /// wake's return. An empty result is legal and not an error: a counting semaphore is signalled
    /// freely whether or not anyone is parked on it — and the semaphore signal's FAST path issues
    /// **no trap at all** (Task 1 §5 item 7: it is a pure atomic increment, and only the slow path,
    /// which has a waiter, traps), so "woke nobody" is never evidence of a lost wake.
    ///
    /// **Waking ALL waiters is this function's contract, and its `-33` caller assumes there is at
    /// most one.** `semaphore_signal_trap` (-33) wakes exactly one waiter; the wake-everybody
    /// selector is `_semaphore_signal_all_trap` (-34), a separate trap no run has issued. The
    /// all-waiters shape here is kept because it is what a future `-34` arm needs; the single-waiter
    /// assumption is enforced BY VALUE in `Box_::guest_sem_signal`, which asserts `woken.len() <= 1`
    /// rather than trusting that no guest ever parks two threads on one port.
    pub fn unblock_sem_waiters_on(&mut self, port: u64) -> Vec<usize> {
        let mut woken = Vec::new();
        for (tid, t) in self.threads.iter_mut().enumerate() {
            if let ThreadState::Blocked(BlockReason::Sem { port: p, .. }) = t.state {
                if p == port {
                    t.state = ThreadState::Runnable;
                    woken.push(tid);
                }
            }
        }
        woken
    }

    /// M52 §3d: every thread blocked on the mach semaphore `port`, timed or not, in table order. Pure.
    pub fn sem_waiters_on(&self, port: u64) -> Vec<usize> {
        self.threads.iter().enumerate()
            .filter(|(_, t)| matches!(t.state, ThreadState::Blocked(BlockReason::Sem { port: p, .. }) if p == port))
            .map(|(tid, _)| tid)
            .collect()
    }

    /// M65 §3e: every thread parked in a socket call, with its reason, in table order. Pure.
    pub fn sock_waiters(&self) -> Vec<(usize, BlockReason)> {
        self.threads.iter().enumerate().filter_map(|(tid, t)| match t.state {
            ThreadState::Blocked(r @ (BlockReason::SockAccept { .. } | BlockReason::SockRecv { .. } | BlockReason::SockSend { .. })) => Some((tid, r)),
            _ => None,
        }).collect()
    }

    /// M66: is any thread blocked in a call that another program's answer could end (a socket call or a `kevent`)? A cheap necessary
    /// condition for `Box_::watched` to name anything; it allocates nothing. Pure.
    pub fn any_blocked_on_a_socket_or_kevent(&self) -> bool {
        self.threads.iter().any(|t| matches!(t.state, ThreadState::Blocked(
            BlockReason::SockAccept { .. } | BlockReason::SockRecv { .. } | BlockReason::SockSend { .. } | BlockReason::Kevent { .. })))
    }

    /// M66: every thread blocked in `kevent`, with the guest kqueue descriptor it blocked through, in table order. Pure.
    pub fn kevent_waiters(&self) -> Vec<(usize, u64)> {
        self.threads.iter().enumerate().filter_map(|(tid, t)| match t.state {
            ThreadState::Blocked(BlockReason::Kevent { kq, .. }) => Some((tid, kq)),
            _ => None,
        }).collect()
    }

    /// M48 §3c–§3d: make `tid`, blocked in a timed-wait primitive, runnable. Its caller writes the
    /// reply (`Box_::deliver_wake`).
    ///
    /// **Refuses, with nothing changed, when a signal is pending on it, masked or not** (K8), as a
    /// `refuse!` wall (M50 C3: a deadline reaches this below the trace, where no `Err` can travel). The
    /// kernel interrupts these waits with `EINTR`, which is unmeasured. A reply written over the
    /// blocked context would make the signal vanish where `assert_no_stranded_signals` cannot see
    /// it, with record and replay agreeing: `unpark`'s posture, as a `Result` because a wake can
    /// be reached above the trace (a trigger) as well as below it (a deadline).
    pub fn wake(&mut self, tid: usize) -> Result<(), String> {
        // M53 §3f (t0 M8): a signal pending on a sleeper but MASKED does not interrupt it, and does
        // not make its timeout a wall: `sleep(2)` with SIGALRM blocked returns 0 and the handler
        // runs at the unmask (M16's masked pend). A signal that is deliverable cannot be pending
        // here, because it would have ended the sleep (`interrupt`).
        // M55 §3h: the same holds for a semaphore or `kevent` waiter, because a signal that is
        // deliverable interrupts it at the raise; only a masked one can be pending here, and it rides
        // through the wake until the unmask (M16).
        // M65 §3e: a parked socket call is the same: a deliverable signal is refused at the raise, so only a masked
        // one can be pending, and it stays so across the wake.
        let pending = if matches!(self.threads[tid].state,
            ThreadState::Blocked(BlockReason::Sleep { .. } | BlockReason::Sem { .. } | BlockReason::Kevent { .. }
                | BlockReason::SockAccept { .. } | BlockReason::SockRecv { .. } | BlockReason::SockSend { .. })) {
            self.threads[tid].pending & !self.threads[tid].mask
        } else {
            self.threads[tid].pending
        };
        if pending != 0 {
            retrace_arch::refuse!(Threads, "a signal is pending on thread {tid} (set {pending:#x}; bit n is signal n+1, \
                 masked or not), and this wake would write its reply over the blocked context. \
                 What still reaches this is a masked or unmasked signal on a condition-variable, mutex or poll waiter's \
                 wake (a kevent, semaphore or sleep waiter is interrupted at the raise).");
        }
        assert!(matches!(self.threads[tid].state,
                ThreadState::Blocked(BlockReason::Kevent { .. } | BlockReason::Cv { .. } | BlockReason::Sleep { .. }
                    | BlockReason::Sem { .. } | BlockReason::Mutex { .. } | BlockReason::Poll { .. }
                    | BlockReason::SockAccept { .. } | BlockReason::SockRecv { .. } | BlockReason::SockSend { .. })),
            "wake of thread {tid}, which is {:?}, not blocked in a psynch, kevent, poll, sleep, semaphore or socket wait",
            self.threads[tid].state);
        self.threads[tid].state = ThreadState::Runnable;
        Ok(())
    }

    /// M53 §3f (C2): a signal ends `tid`'s sleep or `sigsuspend`: make it runnable. The caller writes
    /// the `EINTR` return and builds the handler's frame. A `sigsuspend` leaves its pre-call mask as
    /// the next frame's `frame_mask`. Only these two reasons are interrupted: any other blocked
    /// thread keeps K8's posture (the signal pends and the wake refuses).
    pub fn interrupt(&mut self, tid: usize) {
        match self.threads[tid].state {
            ThreadState::Blocked(BlockReason::Sleep { .. } | BlockReason::Sem { .. } | BlockReason::Kevent { .. }) => {}
            ThreadState::Blocked(BlockReason::SigSuspend { saved_mask }) => self.threads[tid].frame_mask = Some(saved_mask),
            s => panic!("interrupt of thread {tid}, which is {s:?}, not asleep, in sigsuspend, a semaphore wait or kevent"),
        }
        self.threads[tid].state = ThreadState::Runnable;
    }

    /// M53 §3f: remember the mask the next signal frame for `tid` restores (`Thread::frame_mask`).
    pub fn set_frame_mask(&mut self, tid: usize, mask: u32) { self.threads[tid].frame_mask = Some(mask); }

    /// M53 §3f: `Thread::frame_mask`, unconsumed.
    pub fn frame_mask_of(&self, tid: usize) -> Option<u32> { self.threads[tid].frame_mask }

    /// M53 §3f: consume `Thread::frame_mask`.
    pub fn take_frame_mask(&mut self, tid: usize) -> Option<u32> { self.threads[tid].frame_mask.take() }

    /// M52 §3e: end `tid`'s yield, making it runnable again. Called by `Box_::schedule_after_block`
    /// in the settle that blocked it, so a yield is never observable as a blocked thread.
    pub fn end_yield(&mut self, tid: usize) {
        assert_eq!(self.threads[tid].state, ThreadState::Blocked(BlockReason::Yield),
            "end_yield of thread {tid}, which is {:?}, not yielding", self.threads[tid].state);
        self.threads[tid].state = ThreadState::Runnable;
    }

    /// M48 §3d: every blocked thread whose deadline `now` has reached, in deadline order with ties
    /// by thread index (R7). Pure: it wakes nobody.
    pub fn due_waiters(&self, now: u64) -> Vec<usize> {
        let mut due: Vec<(u64, usize)> = self.threads.iter().enumerate()
            .filter_map(|(tid, t)| match t.state {
                ThreadState::Blocked(r) => r.deadline().filter(|&d| d <= now).map(|d| (d, tid)),
                _ => None,
            })
            .collect();
        due.sort_unstable();
        due.into_iter().map(|(_, tid)| tid).collect()
    }

    /// M48 §3d: the earliest deadline over blocked threads, which the idle jump may land on.
    pub fn earliest_deadline(&self) -> Option<u64> {
        self.threads.iter()
            .filter_map(|t| match t.state { ThreadState::Blocked(r) => r.deadline(), _ => None })
            .min()
    }

    /// Does the vCPU need to be moved to a different thread before it can run again?
    ///
    /// The predicate `Box_::run()` consults on every entry, named so it can be unit-tested here
    /// rather than living as an inline condition inside the trap loop. **This is the compatibility
    /// argument for every M0–M13 gate:** a single-threaded guest has a one-entry table whose only
    /// thread is `Runnable`, so this is always false and `run()` takes precisely the pre-M14 path.
    pub fn needs_reschedule(&self) -> bool {
        !matches!(self.state_of(self.current), ThreadState::Runnable)
    }

    /// The scheduler. Lowest-indexed runnable thread, or `None` if nobody can run.
    ///
    /// `None` is a deadlock, and the caller must fail loud rather than spin — see `Box_`'s
    /// deadlock assert. Returning an `Option` instead of panicking here keeps this module pure and
    /// lets the table be unit-tested for the deadlock case without catching a panic.
    pub fn pick_next(&self) -> Option<usize> {
        self.threads.iter().position(|t| matches!(t.state, ThreadState::Runnable))
    }

    /// M52 §3i: the runnable threads other than `cur`, ascending. The stall line names them.
    pub fn runnable_except(&self, cur: usize) -> Vec<usize> {
        (0..self.threads.len()).filter(|&i| i != cur && matches!(self.threads[i].state, ThreadState::Runnable)).collect()
    }

    /// Final-review I3: the threads other than `cur` blocked with a deadline (`Sleep`, and `Sem`, `Cv`
    /// and `Kevent` with a timeout), ascending. They become runnable only in `wake_due_threads`, which a
    /// spinner that never blocks does not reach, so the stall line names them beside the ready ones.
    pub fn timed_blocked_except(&self, cur: usize) -> Vec<usize> {
        (0..self.threads.len()).filter(|&i| i != cur
            && matches!(&self.threads[i].state, ThreadState::Blocked(r) if r.deadline().is_some())).collect()
    }

    /// M49 Ruling T5-I1: the next runnable thread AFTER `tid` in index order, wrapping around, with
    /// `tid` itself last. `Box_::schedule_after_block` picks with this, not `pick_next`, when `tid`'s
    /// sleep was due in the very settle that blocked it: a poller on a 0-tick sleep is the
    /// lowest-indexed thread whenever it created the thread it waits on, so `pick_next` would take
    /// it again at once and the worker would never run. Pure, like `pick_next`.
    pub fn pick_after(&self, tid: usize) -> Option<usize> {
        let n = self.threads.len();
        (1..=n).map(|k| (tid + k) % n).find(|&i| matches!(self.threads[i].state, ThreadState::Runnable))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_thread_gets_a_distinct_id_never_reused() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        assert_eq!(t.id_of(0), MAIN_THREAD_ID);
        let a = t.spawn(ThreadCtx::zeroed(), (0, 0));
        let b = t.spawn(ThreadCtx::zeroed(), (0, 0));
        let c = t.spawn(ThreadCtx::zeroed(), (0, 0));
        assert_eq!((t.id_of(a), t.id_of(b), t.id_of(c)), (MAIN_THREAD_ID + 1, MAIN_THREAD_ID + 2, MAIN_THREAD_ID + 3));
        t.switch_to(b);
        t.exit_current(0);
        let d = t.spawn(ThreadCtx::zeroed(), (0, 0));
        assert_eq!(t.id_of(d), MAIN_THREAD_ID + 4, "an exited thread's id is not reused");
    }

    /// M66: the cheap test `look_host` makes before it builds its watched set sees a thread blocked on a socket or a `kevent`, and no other.
    #[test]
    fn a_thread_blocked_on_a_socket_or_kevent_is_the_only_kind_that_can_be_watched() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        assert!(!t.any_blocked_on_a_socket_or_kevent(), "one running thread");
        let b = t.spawn(ThreadCtx::zeroed(), (0, 0));
        t.switch_to(b);
        t.block(BlockReason::Sleep { deadline: 1 });
        assert!(!t.any_blocked_on_a_socket_or_kevent(), "a sleeper is woken by its deadline alone");
        let c = t.spawn(ThreadCtx::zeroed(), (0, 0));
        t.switch_to(c);
        t.block(BlockReason::SockRecv { fd: 9, deadline: None });
        assert!(t.any_blocked_on_a_socket_or_kevent());
    }

    // M54 t3 (spec 3d): exec leaves the caller as the only thread, at index 0, with a fresh id from `next_id`.
    #[test]
    fn exec_leaves_one_thread_at_index_0_with_a_fresh_id() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        t.spawn(ThreadCtx::zeroed(), (0, 0));
        let caller = t.spawn(ThreadCtx::zeroed(), (0, 0));
        assert_eq!(caller, 2);
        t.switch_to(caller);
        t.set_mask_of(caller, retrace_arch::SIG_BLOCK, 1 << 6);
        t.set_altstack_of(caller, Some((1, 2, 0)));
        t.set_sprr_of(caller, 5);
        t.set_redirected(caller, true);
        t.set_frame_mask(caller, 7);
        let want = t.next_id();
        assert_eq!(want, MAIN_THREAD_ID + 3);
        let mut ctx = ThreadCtx::zeroed();
        ctx.regs.pc = 0x1234;
        let id = t.reset_for_exec(caller, ctx, 0);
        assert_eq!(id, want, "the id the table promised");
        assert_eq!((t.len(), t.current()), (1, 0), "one thread, at index 0, running");
        assert_eq!(t.id_of(0), want);
        assert_eq!(t.next_id(), want + 1, "next_id advanced");
        assert_eq!(t.ctx_of(0).regs.pc, 0x1234, "the new context");
        assert_eq!(t.mask_of(0), 1 << 6, "the caller's mask is kept");
        assert_eq!(t.state_of(0), ThreadState::Runnable);
        assert_eq!((t.altstack_of(0), t.sprr_of(0), t.is_redirected(0), t.frame_mask_of(0)), (None, 0, false, None),
            "altstack, sprr, redirected and frame_mask reset");
    }

    // Ruling T0-i: a signal pending on a dropped thread is not lost; the survivor holds the union of every
    // thread's pending set, less what the dispositions after exec ignore.
    #[test]
    fn exec_gives_the_survivor_the_union_of_every_threads_pending_less_ignored() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        let w = t.spawn(ThreadCtx::zeroed(), (0, 0));
        let w2 = t.spawn(ThreadCtx::zeroed(), (0, 0));
        t.pend(0, 1);   // main's own
        t.pend(w, 30);  // a worker's
        t.pend(w2, 31); // another worker's, which is ignored after exec
        t.pend(w2, 1);  // already pending on main: a set, not a count
        t.set_mask_of(w, retrace_arch::SIG_BLOCK, (1 << 29) | (1 << 0));
        let ignored = 1u32 << 30; // signal 31
        assert_eq!(t.exec_pending(ignored), (1 << 0) | (1 << 29), "the union less the ignored");
        assert_eq!(t.exec_unmasked_pending(w, ignored), None, "signals 1 and 30 are both blocked by the caller's mask, so nothing is taken at once");
        assert_eq!(t.exec_unmasked_pending(0, ignored), Some(1), "main's mask is empty: signal 1 would be taken at once");
        t.reset_for_exec(w, ThreadCtx::zeroed(), ignored);
        assert_eq!(t.pending_of(0), (1 << 0) | (1 << 29));
        assert_eq!(t.mask_of(0), (1 << 29) | (1 << 0), "the caller's mask, not main's");
    }

    #[test]
    fn a_spawned_thread_inherits_the_creators_mask_by_value() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        t.set_mask_of(0, retrace_arch::SIG_BLOCK, 1 << 29); // SIGUSR1 (30) => bit 29
        let child = t.spawn(ThreadCtx::zeroed(), (0, 0));
        assert_eq!(t.mask_of(child), 1 << 29, "POSIX inherits the mask at creation");
        // BY VALUE: changing the creator afterwards must not reach the child.
        t.set_mask_of(0, retrace_arch::SIG_SETMASK, 0);
        assert_eq!(t.mask_of(child), 1 << 29, "inheritance is a copy, not a reference");
        assert_eq!(t.mask_of(0), 0);
    }

    // Relocated from sig.rs's SigTable::set_mask test (M16 fix round 1): the BLOCK/UNBLOCK/SETMASK
    // arithmetic table, including the OLD-mask return value at every step — nothing else in this
    // module asserts on set_mask_of's return, and "UNBLOCK clears" is the trigger the pending-signal
    // delivery path (a_pended_signal_is_taken_only_once_and_lowest_first, below) rests on.
    #[test]
    fn set_mask_of_honours_block_unblock_setmask_and_returns_the_old_mask() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        assert_eq!(t.set_mask_of(0, retrace_arch::SIG_BLOCK, 0b0110), 0, "returns the OLD mask");
        assert_eq!(t.mask_of(0), 0b0110);
        assert_eq!(t.set_mask_of(0, retrace_arch::SIG_BLOCK, 0b1000), 0b0110);
        assert_eq!(t.mask_of(0), 0b1110, "BLOCK is a union");
        assert_eq!(t.set_mask_of(0, retrace_arch::SIG_UNBLOCK, 0b0100), 0b1110);
        assert_eq!(t.mask_of(0), 0b1010, "UNBLOCK clears");
        assert_eq!(t.set_mask_of(0, retrace_arch::SIG_SETMASK, 0b0001), 0b1010);
        assert_eq!(t.mask_of(0), 0b0001, "SETMASK replaces");
    }

    #[test]
    fn masks_are_independent_between_threads() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        let child = t.spawn(ThreadCtx::zeroed(), (0, 0));
        t.set_mask_of(0, retrace_arch::SIG_BLOCK, 1 << 29);
        assert!(t.is_blocked_for(0, 30));
        assert!(!t.is_blocked_for(child, 30),
            "this is the whole per-thread claim: main blocking a signal must not block it for the child");
    }

    // Restored from sig.rs's SigTable::is_blocked_indexes_by_sig_minus_one (M16 fix round 2, review
    // finding 4): the same-thread NEIGHBOUR negatives. masks_are_independent_between_threads (above)
    // pins the shift amount and polarity via a different thread's mask, which is a real but distinct
    // property — this restores the direct, same-thread, both-neighbours check the earlier test
    // dropped.
    #[test]
    fn is_blocked_for_indexes_by_sig_minus_one() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        t.set_mask_of(0, retrace_arch::SIG_SETMASK, 1 << 5); // bit 5 == signal 6
        assert!(t.is_blocked_for(0, 6), "bit (sig-1) is the encoding");
        assert!(!t.is_blocked_for(0, 5));
        assert!(!t.is_blocked_for(0, 7));
    }

    // M16 fix round 2 (review finding 1): the guard `sig_bit` adds. sig=0 is the underflow case
    // (shift-overflow panic in debug, masked shift onto bit 31 in release, pre-fix); sig=32 is the
    // aliasing case (representable in the u32 mask, NOT in SigTable's 1..=31, pre-fix silently
    // accepted by pend and deferred to a far-away panic in SigTable::idx when take_deliverable later
    // handed 32 back).
    #[test]
    #[should_panic(expected = "out of range")]
    fn is_blocked_for_rejects_signal_zero() {
        let t = ThreadTable::new(ThreadCtx::zeroed());
        let _ = t.is_blocked_for(0, 0);
    }

    #[test]
    #[should_panic(expected = "out of range")]
    fn pend_rejects_signal_32_which_the_mask_could_alias_but_sigtable_cannot_represent() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        t.pend(0, 32);
    }

    #[test]
    fn a_pended_signal_is_taken_only_once_and_lowest_first() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        t.set_mask_of(0, retrace_arch::SIG_BLOCK, (1 << 29) | (1 << 30)); // 30 and 31
        t.pend(0, 31);
        t.pend(0, 30);
        assert_eq!(t.take_deliverable(0), None, "both are still masked");
        t.set_mask_of(0, retrace_arch::SIG_UNBLOCK, 1 << 29);
        assert_eq!(t.take_deliverable(0), Some(30), "lowest deliverable first");
        assert_eq!(t.take_deliverable(0), None, "taking clears the bit; 31 is still masked");
        t.set_mask_of(0, retrace_arch::SIG_UNBLOCK, 1 << 30);
        assert_eq!(t.take_deliverable(0), Some(31));
        assert_eq!(t.take_deliverable(0), None);
    }

    // M17: the peek must be non-destructive, which is the entire reason it exists — the wake site
    // asks the question before deciding to materialise, and `take_deliverable`'s clear would
    // consume the signal it was asking about.
    #[test]
    fn peek_deliverable_does_not_clear_the_bit() {
        // `ThreadCtx::zeroed()`, not the `ctx(pc)` helper — that helper lives in
        // `crates/retrace-box/tests/threads.rs`, a different file. Every test in THIS inline module
        // builds its table the way the siblings above do.
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        t.pend(0, 30);
        assert_eq!(t.peek_deliverable(0), Some(30));
        assert_eq!(t.peek_deliverable(0), Some(30), "peeking twice must answer twice");
        assert_eq!(t.take_deliverable(0), Some(30), "and the real take still finds it");
        assert_eq!(t.peek_deliverable(0), None, "which DID clear it");
    }

    #[test]
    fn alternate_stacks_are_per_thread() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        let child = t.spawn(ThreadCtx::zeroed(), (0, 0));
        t.set_altstack_of(0, Some((0x9000, 0x1000, 0)));
        assert_eq!(t.altstack_of(0), Some((0x9000, 0x1000, 0)));
        assert_eq!(t.altstack_of(child), None,
            "sigaltstack is per-thread, and is NOT inherited across pthread_create");
    }

    // Relocated from sig.rs's SigTable::set_altstack test (M16 fix round 1): the previous-value
    // return, which alternate_stacks_are_per_thread (above) never checks.
    #[test]
    fn set_altstack_of_returns_the_previous_value() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        assert_eq!(t.set_altstack_of(0, Some((0x9000, 0x4000, 0))), None);
        assert_eq!(t.altstack_of(0), Some((0x9000, 0x4000, 0)));
        assert_eq!(t.set_altstack_of(0, None), Some((0x9000, 0x4000, 0)));
    }

    // M48 §3d, R7: the queue's order is the deadline, then the thread index, and a deadline equal
    // to now is due. A wait with no timeout carries no deadline and is never due.
    #[test]
    fn due_waiters_are_in_deadline_order_with_ties_by_thread_index() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        for _ in 0..3 { t.spawn(ThreadCtx::zeroed(), (0, 0)); }
        // `block` acts on the current thread, so switch to each one first.
        for (tid, deadline) in [(0, Some(300)), (1, Some(100)), (2, None), (3, Some(100))] {
            t.switch_to(tid);
            t.block(BlockReason::Kevent { kq: 3 + tid as u64, deadline });
        }
        assert_eq!(t.earliest_deadline(), Some(100));
        assert!(t.due_waiters(99).is_empty());
        assert_eq!(t.due_waiters(100), vec![1, 3], "a deadline equal to now is due; ties by thread index");
        assert_eq!(t.due_waiters(u64::MAX), vec![1, 3, 0], "deadline order; the NULL timeout is never due");
        t.wake(1).unwrap();
        assert_eq!(t.state_of(1), ThreadState::Runnable);
        assert_eq!(t.earliest_deadline(), Some(100), "thread 3's, now that 1 is awake");
    }

    // M48 K8: a wake refuses a thread with a signal pending, masked or not, and changes nothing.
    #[test]
    fn a_wake_refuses_a_thread_with_a_signal_pending_and_changes_nothing() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        t.block(BlockReason::Kevent { kq: 3, deadline: None });
        t.pend(0, 30);
        let e = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.wake(0))).unwrap_err();
        let u = retrace_arch::Unsupported::from_panic(e.as_ref()).expect("the refusal is a wall");
        assert!(u.what.starts_with("a signal is pending on thread 0 (set 0x20000000"), "{}", u.what);
        assert_eq!(t.state_of(0), ThreadState::Blocked(BlockReason::Kevent { kq: 3, deadline: None }));
        assert_eq!(BlockReason::Kevent { kq: 3, deadline: Some(7) }.deadline(), Some(7));
        assert_eq!(BlockReason::Wait { addr: 8 }.deadline(), None, "only a timed wait carries a deadline");
    }

    // M49 §3f S3 (R6): a sleeper joins the one deadline queue. A sleep always carries its deadline,
    // equal deadlines wake by thread index as every timed wait's do (M48 R7), and `wake` takes a
    // sleeper. sleep_e2e's two sleepers pin deadline order end to end; ties are pinned only here,
    // because no native run orders two equal sleeps deterministically.
    #[test]
    fn a_sleep_joins_the_deadline_queue_with_ties_by_thread_index() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        for _ in 0..2 { t.spawn(ThreadCtx::zeroed(), (0, 0)); }
        for (tid, deadline) in [(0, 200), (1, 100), (2, 100)] {
            t.switch_to(tid);
            t.block(BlockReason::Sleep { deadline });
        }
        assert_eq!(BlockReason::Sleep { deadline: 9 }.deadline(), Some(9), "a sleep always has its deadline");
        assert_eq!(t.earliest_deadline(), Some(100));
        assert!(t.due_waiters(99).is_empty());
        assert_eq!(t.due_waiters(100), vec![1, 2], "equal deadlines wake by thread index");
        assert_eq!(t.due_waiters(200), vec![1, 2, 0], "then by deadline");
        t.wake(2).unwrap();
        assert_eq!(t.state_of(2), ThreadState::Runnable, "wake takes a sleeper");
    }

    // M49 Ruling T5-I1: `pick_after` wraps. A 0-tick poller ABOVE its worker has nothing runnable
    // at a higher index, so a `pick_after` that stopped at the end of the table would answer the
    // poller (or `None`), and the poller would re-pick itself forever. sleep_e2e's `pollzero` has
    // its poller below the worker, so only this test reaches the wrap.
    #[test]
    fn pick_after_wraps_to_a_runnable_thread_at_a_lower_index() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        for _ in 0..2 { t.spawn(ThreadCtx::zeroed(), (0, 0)); }
        // Main joins the poller (thread 2); thread 1 is the worker. The poller's sleep was due in
        // the settle that blocked it, so it is runnable again when the pick runs.
        t.block(BlockReason::Join { target: 2 });
        assert_eq!(t.pick_after(2), Some(1), "past the poller, wrap to the worker below it");
        t.switch_to(1);
        t.block(BlockReason::Wait { addr: 8 });
        assert_eq!(t.pick_after(2), Some(2), "the poller itself only when nothing else can run");
    }

    // M52 §3e: a yield ends in the settle that blocked it, and the pick after it is another runnable
    // thread, wrapping, with the yielder itself last.
    #[test]
    fn a_yield_ends_in_the_settle_that_blocked_it() {
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        let child = t.spawn(ThreadCtx::zeroed(), (0, 0));
        t.block(BlockReason::Yield);
        assert!(t.needs_reschedule(), "a yielder is not runnable until its settle");
        t.end_yield(0);
        assert_eq!(t.state_of(0), ThreadState::Runnable);
        assert_eq!(t.pick_after(0), Some(child), "another runnable thread runs first, though main is lowest");
        t.switch_to(child);
        t.exit_current(0);
        assert_eq!(t.pick_after(0), Some(0), "a sole yielder picks itself");
    }

    #[test]
    fn a_spawned_thread_starts_protected_whatever_its_creator_wrote() {
        // M48 R1, §2c (sprr.out): native's main thread starts protected, and so does a thread
        // created while its parent is write-enabled. retrace's protected initial value is 0.
        let mut t = ThreadTable::new(ThreadCtx::zeroed());
        assert_eq!(t.sprr_of(0), 0, "main starts at R1's 0");
        t.set_sprr_of(0, 0x2010_0020_3030_0000); // the probe host's +0x110: write-enabled
        let child = t.spawn(ThreadCtx::zeroed(), (0, 0));
        assert_eq!(t.sprr_of(child), 0, "a child is never write-enabled by inheritance");
        assert_eq!(t.sprr_of(0), 0x2010_0020_3030_0000, "the creator keeps its own value");
    }
}
