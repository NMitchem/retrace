// M15 Task 4. The replay divergence oracle now compares the RECORDED thread tag against the LIVE
// scheduled thread on every syscall — this is the gap M14's Status section named as the oracle's
// sharpest limit: two threads running the SAME code issue byte-identical (num, args), so without a
// thread compare a wrong-thread replay of identical code continues in silence.
//
// `a_rust_guest_spawns_a_thread_and_joins_it` (thread_rust_e2e.rs) already proves replay stays
// byte-identical on an UNTAMPERED trace, but that test cannot distinguish a working thread oracle
// from no oracle at all — on the happy path record and replay schedule identically regardless, so
// the check never fires either way. This test exists to make the oracle itself observable: it must
// refuse a trace whose recorded schedule the live run does not match.
mod util;
use retrace_trace::Event;

#[test]
fn a_wrong_thread_on_replay_is_a_divergence() {
    // THREADRUST, not a single-threaded guest, and deliberately so: a single-threaded recording
    // tags every syscall with the same thread id, so there is no OTHER valid id to retag to — the
    // mutation below would have to invent a bogus constant, which would test something weaker (that
    // an out-of-range id is rejected) rather than the real property (that a wrong but genuinely
    // live thread is caught). THREADRUST's main spawns a child that itself prints and thus issues
    // its own syscalls, so the trace contains at least two distinct, real, scheduled thread ids.
    let (rec, trace) = util::record_dynamic(retrace_guest::THREADRUST);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);
    let out = String::from_utf8_lossy(&rec.stdout);
    assert!(out.contains("child ran"),
        "the child thread must actually run for this trace to contain more than one live thread \
         id; stdout:\n{out}");

    let mut events = retrace_trace::Reader::open(&trace).unwrap();

    // The set of thread ids that actually issued a syscall in this recording.
    let mut ids: Vec<u32> = events.iter().filter_map(|e| match e {
        Event::Syscall { thread, .. } => Some(*thread),
        _ => None,
    }).collect();
    ids.sort_unstable();
    ids.dedup();
    assert!(ids.len() >= 2,
        "need syscalls from at least two different threads to express this mutation meaningfully — \
         got thread ids {ids:?}. If THREADRUST's schedule ever changes such that the child issues \
         no syscall of its own, this trace would carry only one live thread id and this test would \
         need a different guest.");

    // Retag the FIRST syscall event (issued by main, before the child is even spawned) to some
    // OTHER thread id that genuinely appears elsewhere in THIS SAME trace — a real live thread the
    // guest actually scheduled, not an out-of-range constant.
    let first_idx = events.iter().position(|e| matches!(e, Event::Syscall { .. }))
        .expect("a recording of a guest that prints must contain a syscall");
    let orig = match &events[first_idx] { Event::Syscall { thread, .. } => *thread, _ => unreachable!() };
    let other = *ids.iter().find(|&&t| t != orig)
        .expect("at least one other id exists in `ids`, asserted above");
    if let Event::Syscall { thread, .. } = &mut events[first_idx] { *thread = other; }

    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);

    // CLI exit 3 is the Divergence convention (main.rs's `Err(d)` arm on `replay`), the same
    // convention every other divergence e2e in this crate checks against.
    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3,
        "a wrong-thread replay must be reported as a DIVERGENCE, not silently accepted; stderr:\n{}",
        rep.stderr);
    assert!(rep.stderr.contains("schedule diverged"),
        "the divergence detail should name what diverged (the schedule), not just that something \
         did; stderr:\n{}", rep.stderr);
}

/// M16 Task 11. The three terminal-ish landmarks gained a thread tag; retagging any of them to a
/// genuinely live thread id must diverge. `Exit` is the one every guest reaches, so it is the one
/// that can be tested against a real threaded recording without a bespoke fixture.
#[test]
fn a_wrong_thread_on_the_exit_landmark_is_a_divergence() {
    let (rec, trace) = util::record_dynamic(retrace_guest::THREADRUST);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);

    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let ids: Vec<u32> = { let mut v: Vec<u32> = events.iter().filter_map(|e| match e {
        Event::Syscall { thread, .. } => Some(*thread), _ => None }).collect();
        v.sort_unstable(); v.dedup(); v };
    assert!(ids.len() >= 2, "need a genuinely threaded recording; got {ids:?}");

    let i = events.iter().position(|e| matches!(e, Event::Exit { .. }))
        .expect("a clean run ends in Exit");
    let orig = match &events[i] { Event::Exit { thread, .. } => *thread, _ => unreachable!() };
    let other = *ids.iter().find(|&&t| t != orig).expect("a second live id exists");
    if let Event::Exit { thread, .. } = &mut events[i] { *thread = other; }

    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);

    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("schedule diverged"),
        "the divergence detail should name what diverged (the schedule), not just that something \
         did; stderr:\n{}", rep.stderr);
}

/// M16 Task 12a. The CAUGHT-RAISE mirror, reached with two live threads for the first time.
///
/// M15 could only prove this arm FIRES: SIGFRAME is single-threaded, so there was no other live id
/// to retag to and the test had to use a bogus constant. SIGTHREAD's pthread_kill lands here with a
/// real second thread in the table, so the retag below is to a thread the guest actually scheduled.
#[test]
fn a_wrong_thread_at_the_caught_raise_mirror_is_a_divergence() {
    retag_and_expect_divergence(retrace_arch::SYS_PTHREAD_KILL);
}

/// M16 Task 12b. The SIGRETURN mirror. Stronger than 12a: the thread current at this landmark is
/// the CHILD, so the recorded tag here is a nonzero id — a value this arm has never seen.
#[test]
fn a_wrong_thread_at_the_sigreturn_mirror_is_a_divergence() {
    let orig = retag_and_expect_divergence(retrace_arch::SYS_SIGRETURN);
    // The precondition that makes 12b STRONGER than 12a, asserted rather than asserted-in-prose: the
    // thread current at this landmark must be the CHILD. If the fixture ever schedules sigreturn on
    // main instead, this test silently degrades into a duplicate of 12a — still green, no longer
    // covering the nonzero-tag case its doc comment claims.
    assert_ne!(orig, 0,
        "sigreturn must be tagged with a nonzero (child) thread id for this test to cover what 12a \
         does not; got {orig} — the fixture's schedule changed");
}

/// Retag the first `Syscall` landmark for `num` to some OTHER live thread id from this same trace
/// and assert replay refuses it. Shared by 12a and 12b; the reasoning for why the retag target must
/// be a genuinely live id, not an out-of-range constant, is the same one
/// `a_wrong_thread_on_replay_is_a_divergence` above already documents.
/// Returns the tag it found BEFORE retagging, so a caller can assert on what the fixture actually
/// scheduled rather than trusting the comment above it.
fn retag_and_expect_divergence(num_wanted: u64) -> u32 {
    let (rec, trace) = util::record_dynamic(retrace_guest::SIGTHREAD);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);

    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let mut ids: Vec<u32> = events.iter().filter_map(|e| match e {
        Event::Syscall { thread, .. } => Some(*thread), _ => None }).collect();
    ids.sort_unstable(); ids.dedup();
    assert!(ids.len() >= 2,
        "SIGTHREAD must schedule at least two threads that issue syscalls, or this mutation is the \
         bogus-constant one M15 was stuck with; got {ids:?}");

    let i = events.iter().position(|e| matches!(e, Event::Syscall { num, .. } if *num == num_wanted))
        .unwrap_or_else(|| panic!("no Syscall landmark for num {num_wanted} — this fixture no \
                                   longer reaches the mirror this test exists to cover"));
    let orig = match &events[i] { Event::Syscall { thread, .. } => *thread, _ => unreachable!() };
    let other = *ids.iter().find(|&&t| t != orig)
        .expect("a genuinely live second id, not a constant");
    if let Event::Syscall { thread, .. } = &mut events[i] { *thread = other; }

    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);

    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    // Exit 3 alone is too weak: it is the convention for EVERY divergence, so a trace that diverged
    // for some unrelated reason would pass this test while proving nothing about the thread oracle.
    // Pin the message `verify_thread` actually emits.
    assert!(rep.stderr.contains("the schedule diverged"),
        "the divergence must be the THREAD oracle's, not merely some divergence; stderr:\n{}",
        rep.stderr);
    orig
}

/// M16 Task 12c. `SignalDelivery.thread` is the one tag whose check the frame byte-compare does NOT
/// subsume — and the only one with no test until now.
///
/// The retag leaves `writes` untouched on purpose. A wrong-thread DELIVERY lands the frame on a
/// different stack, so `Region`'s derived PartialEq (over `ipa` as well as `bytes`) trips the frame
/// compare first and this check never speaks. Corrupting only the TAG is the one input that isolates
/// it. Task 8's review measured the failure this guards: changing record's `thread: target as u32`
/// to `thread` — tagging the delivery with the caller instead of the resolved target, the exact
/// "simplification" the comments there warn against — yields a perfectly valid trace that every
/// other check accepts.
#[test]
fn a_wrong_thread_on_the_delivery_landmark_is_a_divergence() {
    let (rec, trace) = util::record_dynamic(retrace_guest::SIGTHREAD);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);

    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let i = events.iter().position(|e| matches!(e, Event::SignalDelivery { .. }))
        .expect("SIGTHREAD must record a delivery");
    let orig = match &events[i] { Event::SignalDelivery { thread, .. } => *thread, _ => unreachable!() };
    assert_eq!(orig, 1, "the delivery must be tagged with the CHILD, or this fixture no longer \
                         exercises a cross-thread delivery and the retag below proves nothing");
    // Only the tag. Not one byte of `writes`.
    if let Event::SignalDelivery { thread, .. } = &mut events[i] { *thread = 0; }

    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);

    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("signal delivery thread mismatch"),
        "the divergence must be the DELIVERY thread check, not the frame compare — if the frame \
         compare fired, the retag touched `writes` and the test is measuring the wrong thing:\n{}",
        rep.stderr);
}

/// M17. The signal materialised at a WAKE is tagged with the woken thread — neither the caller of
/// the syscall that produced the landmark (that is the waker) nor the thread that was current. No
/// other delivery in the tree has that shape, so `mirror_delivery`'s inline receiving-thread check
/// reaches this route for the first time here.
///
/// Only the TAG is corrupted, not one byte of `writes` — the same isolation
/// `a_wrong_thread_on_the_delivery_landmark_is_a_divergence` documents above: a wrong-thread
/// delivery lands the frame on a different stack, so `Region`'s derived `PartialEq` would trip the
/// frame compare first and this check would never speak.
#[test]
fn a_wrong_thread_on_a_wake_materialised_delivery_is_a_divergence() {
    let (rec, trace) = util::record_dynamic(retrace_guest::SIGBLOCKED);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);

    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let i = events.iter().position(|e| matches!(e, Event::SignalDelivery { sig: 30, .. }))
        .expect("SIGBLOCKED must record exactly one SIGUSR1 delivery — sigblocked_e2e asserts it");
    let orig = match &events[i] { Event::SignalDelivery { thread, .. } => *thread, _ => unreachable!() };
    assert_eq!(orig, 1,
        "the delivery must be tagged with `a` (tid 1), the BLOCKED target — if this is 0 or 2 the \
         signal went to the waker or to main and M17's whole claim is wrong");

    // Retag to the WAKER (tid 2, `b`), which is the specific wrong answer this route invites: it is
    // the thread whose syscall produced the landmark, and therefore the tag a careless
    // implementation would reach for.
    if let Event::SignalDelivery { thread, .. } = &mut events[i] { *thread = 2; }

    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);

    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("signal delivery thread mismatch"),
        "the divergence must be the DELIVERY thread check, not merely some divergence — exit 3 \
         alone would pass on any of them; stderr:\n{}", rep.stderr);
}

/// M18 fast-follow. **The last unexercised `verify_thread` site.**
///
/// `CLAUDE.md` has carried this hole since M16, in as many words: "One site is still unexercised —
/// `Crash`, because no threaded guest in the tree crashes, so its retag mutation has no live second
/// thread to target." Every other landmark got its retag test as its milestone landed; this one
/// could not, because the fixture did not exist. `crashy` and `segvy` are single-threaded, and every
/// threaded guest — `threadrust`, `watchthread`, `sigthread`, `sigblocked`, `dispatch_dyn` — exits
/// cleanly. CRASHTHREAD is the missing intersection: threaded AND fatal.
///
/// The hole matters because the `Crash` arm is the one place a wrong-thread replay is *least*
/// visible from the outside. A crash reports the same `(pc, esr, far)` whichever thread took it, so
/// the triple compare above the oracle call cannot distinguish them, and the run ends either way —
/// there is no subsequent divergence to catch what this check misses.
///
/// **VERIFIED ABLE TO FAIL, and the failure is worse than a bare red.** With
/// `self.verify_thread(*rthread, pc)?` deleted from the `Crash` arm (`retrace-core/src/lib.rs`) and
/// nothing else changed, this test fails — but *not* by replay reporting some other problem. Replay
/// accepts the retagged trace, completes the crash, and exits **139**: byte-for-byte the outcome a
/// CORRECT replay of this guest produces. So the uncaught case is not merely undetected, it is
/// indistinguishable from success by every signal outside the oracle — which is precisely why the
/// check cannot be left unexercised. Restored, this test passes.
///
/// The retag touches ONLY the tag, for `a_wrong_thread_on_the_delivery_landmark_is_a_divergence`'s
/// reason: leaving `(pc, esr, far)` alone is what forces the divergence to come from
/// `verify_thread` rather than from the triple compare that sits above it.
#[test]
fn a_wrong_thread_on_the_crash_landmark_is_a_divergence() {
    let (rec, trace) = util::record_dynamic(retrace_guest::CRASHTHREAD);
    // 139 is the uncaught-fault signature `crashy_e2e` pins. Asserted here only as a precondition
    // — that the guest really did die on the fault rather than exiting some other way — never as
    // the thing under test, per the honest-gate rule that a weaker failure must not produce it.
    assert_eq!(rec.code, 139,
        "the child thread must actually fault for this trace to contain a Crash landmark; \
         stderr:\n{}", rec.stderr);
    let out = String::from_utf8_lossy(&rec.stdout);
    assert!(out.contains("main") && out.contains("child"),
        "both threads must issue a syscall of their own, or the trace carries only one live thread \
         id and the retag below has nothing genuine to retag to; stdout:\n{out}");

    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let mut ids: Vec<u32> = events.iter().filter_map(|e| match e {
        Event::Syscall { thread, .. } => Some(*thread), _ => None }).collect();
    ids.sort_unstable(); ids.dedup();
    assert!(ids.len() >= 2,
        "need syscalls from at least two live threads, or this mutation degrades into the \
         bogus-constant one M15 was stuck with; got {ids:?}");

    let i = events.iter().position(|e| matches!(e, Event::Crash { .. }))
        .expect("a guest that faults with no handler must record a terminal Event::Crash");
    let orig = match &events[i] { Event::Crash { thread, .. } => *thread, _ => unreachable!() };
    // The strong form, and the whole reason this fixture had to be built rather than reusing
    // `crashy`: the faulting thread must be the CHILD. A crash tagged with main is a tag this arm
    // has already seen on every single-threaded crash gate in the tree, so retagging it would
    // re-prove nothing. A NONZERO tag here is the case no recording has ever produced.
    assert_ne!(orig, 0,
        "the CHILD must be the thread that faults, or this test degrades into a single-threaded \
         crash retag; got tag {orig}. The fixture's schedule changed — main is expected to block in \
         pthread_join before the child runs.");
    let other = *ids.iter().find(|&&t| t != orig)
        .expect("a genuinely live second id, not an out-of-range constant");
    if let Event::Crash { thread, .. } = &mut events[i] { *thread = other; }

    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);

    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("the schedule diverged"),
        "the divergence must be the THREAD oracle's, not the (pc, esr, far) compare that sits above \
         it — if the crash compare fired, the retag touched more than the tag; stderr:\n{}",
        rep.stderr);
}

/// M51 §3g (C5): `abort_with_payload` from a child thread ends in an `Event::Signal` tagged with the
/// child, consumed by `signal_terminal`, which holds that landmark's `verify_thread`. Retagged to
/// main, replay must diverge as the schedule, not as the signal compare above it.
#[test]
fn a_wrong_thread_on_a_payload_landmark_is_a_divergence() {
    let (rec, trace) = util::record_dynamic_args(retrace_guest::FID_SIGNALS, &["payloadthread"]);
    assert_eq!(rec.code, 134, "{}", rec.stderr);
    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let i = events.iter().position(|e| matches!(e, Event::Signal { .. })).expect("the payload's terminal Event::Signal");
    let orig = match &events[i] { Event::Signal { thread, .. } => *thread, _ => unreachable!() };
    assert_ne!(orig, 0, "the child must be the thread that called abort_with_payload");
    if let Event::Signal { thread, .. } = &mut events[i] { *thread = 0; }
    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);
    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("the schedule diverged"), "the thread oracle's divergence; stderr:\n{}", rep.stderr);
}

/// M48 Task 10 (spec §3j as corrected by §11a item 1). The `kevent` mirror sits inside the
/// `Syscall` chain after the arm-top `verify_thread`, so that one call is what guards it, and a
/// `kevent` landmark retagged to another live thread must diverge as the schedule. `kq_dyn wake`:
/// thread A blocks in `kevent` and thread B triggers it, so two live threads issue syscalls and the
/// retag target is real.
#[test]
fn a_wrong_thread_on_a_kevent_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::KQ_DYN, &["wake"], retrace_arch::SYS_KEVENT);
}

/// M53 Task 4 (spec §3e): the poll family's mirror sits inside the `Syscall` chain after the arm-top
/// `verify_thread`, so a `poll` landmark retagged to another live thread must diverge as the
/// schedule. `pollsel_dyn cross`: main blocks in `poll` while a writer thread sleeps and writes, so
/// two live threads issue syscalls and the retag target is real.
#[test]
fn a_wrong_thread_on_a_poll_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::POLLSEL_DYN, &["cross"], retrace_arch::SYS_POLL);
}

/// M53 Task 5 (spec §3f): the `sigsuspend` mirror sits inside the `Syscall` chain after the arm-top
/// `verify_thread`, so a 111 (or 410) landmark retagged to another live thread must diverge as the
/// schedule. `alarm_dyn suspend`: main blocks in `sigsuspend` while a worker sleeps and signals it.
#[test]
fn a_wrong_thread_on_a_sigsuspend_landmark_is_a_divergence() {
    retag_fixture_where_and_expect_divergence(retrace_guest::ALARM_DYN, &["suspend"], "sigsuspend",
        |num, _| num == retrace_arch::SYS_SIGSUSPEND || num == retrace_arch::SYS_SIGSUSPEND_NOCANCEL);
}

/// M53 Task 5 (spec §3f): the same for `setitimer`'s mirror. `alarm_dyn target` arms the timer on main
/// with a worker alive, so two live threads issue syscalls and the retag target is real.
#[test]
fn a_wrong_thread_on_a_setitimer_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::ALARM_DYN, &["target"], retrace_arch::SYS_SETITIMER);
}

/// M55 Task 1 (spec 3b): `socketpair`'s mirror (the pair check in the generic tail) is a landmark of the
/// `Syscall` chain, so a 135 landmark made on a worker and retagged to another live thread must diverge as
/// the schedule. `sockpair_dyn worker` makes its pair on a pthread while main is blocked in `pthread_join`.
#[test]
fn a_wrong_thread_on_a_socketpair_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::SOCKPAIR_DYN, &["worker"], retrace_arch::SYS_SOCKETPAIR);
}

/// M52 Task 2 (spec §3c): the `thread_selfid` mirror sits inside the `Syscall` chain after the
/// arm-top `verify_thread`, so a 372 landmark retagged to another live thread must diverge as the
/// schedule. `tid_dyn routes` runs four threads, each issuing 372.
#[test]
fn a_wrong_thread_on_a_thread_id_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::TID_DYN, &["routes"], retrace_arch::SYS_THREAD_SELFID);
}

/// M48 Task 10: the same for `psynch_cvwait`, on `condvar_dyn pingpong`, whose two threads each wait.
#[test]
fn a_wrong_thread_on_a_psynch_cvwait_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::CONDVAR_DYN, &["pingpong"], retrace_arch::SYS_PSYNCH_CVWAIT);
}

/// M49 Task 5: the same for `__semwait_signal` (334), on `sleep_dyn twosleepers`, whose two
/// sleeper threads each sleep. Its mirror sits inside the `Syscall` chain after the arm-top
/// `verify_thread`, so the site count stays seven.
#[test]
fn a_wrong_thread_on_a_semwait_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::SLEEP_DYN, &["twosleepers"], retrace_arch::SYS___SEMWAIT_SIGNAL);
}

/// M49 Task 5: the same for `clock_get_time` (mach_msg2 msgh_id 1000), each sleeper's clock read
/// before its `sleep`. The mach_msg2 mirror also sits after the arm-top `verify_thread`.
#[test]
fn a_wrong_thread_on_a_clock_get_time_landmark_is_a_divergence() {
    retag_fixture_where_and_expect_divergence(retrace_guest::SLEEP_DYN, &["twosleepers"], "mach_msg2 msgh_id 1000",
        |num, args| num == (-47i64) as u64 && args[4] >> 32 == 1000);
}

/// M52 Task 3: the same for `semaphore_timedwait_trap` (-38), on `semtimed_dyn signalled`, whose main
/// waits and whose child signals. Its mirror sits inside the `Syscall` chain after the arm-top
/// `verify_thread`, so the site count stays seven.
#[test]
fn a_wrong_thread_on_a_timed_semaphore_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::SEMTIMED_DYN, &["signalled"], retrace_arch::MACH_SEMAPHORE_TIMEDWAIT);
}

/// M52 Task 4: the same for `swtch_pri` (-59), on `yield_dyn peer`, whose main yields beside a child.
/// The yield mirror sits inside the `Syscall` chain after the arm-top `verify_thread`.
#[test]
fn a_wrong_thread_on_a_yield_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::YIELD_DYN, &["peer"], retrace_arch::MACH_SWTCH_PRI);
}

/// M52 Task 5: the same for `psynch_mutexwait` (301), on `mutex_dyn two`, whose contenders each block in
/// it. Its mirror is the psynch mirror, inside the `Syscall` chain after the arm-top `verify_thread`.
#[test]
fn a_wrong_thread_on_a_mutex_wait_landmark_is_a_divergence() {
    retag_fixture_and_expect_divergence(retrace_guest::MUTEX_DYN, &["two"], 301);
}

/// `retag_and_expect_divergence` over any fixture and argv: retag the first `Syscall` landmark for
/// `num_wanted` to another thread id that genuinely appears in the same trace, and assert replay
/// refuses it as the schedule. The reasoning for a live id, not a constant, is
/// `a_wrong_thread_on_replay_is_a_divergence`'s.
fn retag_fixture_and_expect_divergence(guest: &str, argv: &[&str], num_wanted: u64) {
    retag_fixture_where_and_expect_divergence(guest, argv, &format!("num {num_wanted}"), |num, _| num == num_wanted);
}

/// The same, retagging the first `Syscall` landmark `pick(num, args)` selects (M49: a mach_msg2 is
/// told apart by its `msgh_id`, not its number). `what` names the landmark in the failure text.
fn retag_fixture_where_and_expect_divergence(guest: &str, argv: &[&str], what: &str, pick: impl Fn(u64, &[u64; 8]) -> bool) {
    let (rec, trace) = util::record_dynamic_args(guest, argv);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);

    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let mut ids: Vec<u32> = events.iter().filter_map(|e| match e {
        Event::Syscall { thread, .. } => Some(*thread), _ => None }).collect();
    ids.sort_unstable(); ids.dedup();
    assert!(ids.len() >= 2, "{guest} {argv:?} must schedule two threads that issue syscalls; got {ids:?}");

    let i = events.iter().position(|e| matches!(e, Event::Syscall { num, args, .. } if pick(*num, args)))
        .unwrap_or_else(|| panic!("no Syscall landmark for {what} — {guest} {argv:?} no \
                                   longer reaches the mirror this test exists to cover"));
    let orig = match &events[i] { Event::Syscall { thread, .. } => *thread, _ => unreachable!() };
    let other = *ids.iter().find(|&&t| t != orig).expect("a genuinely live second id, not a constant");
    if let Event::Syscall { thread, .. } = &mut events[i] { *thread = other; }

    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);

    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("the schedule diverged"),
        "the divergence must be the THREAD oracle's, not merely some divergence; stderr:\n{}", rep.stderr);
}

/// M54 t3 (spec 3h): `Event::Exec` is a new landmark variant whose replay arm consumes it and returns, so it
/// carries an eighth `verify_thread`. Retag an exec landmark, made from a worker thread so the recorded tag is
/// nonzero, to another genuinely live thread (main, which is blocked in `pthread_join`) and replay must
/// refuse it. With the arm's check deleted the replay accepts the wrong-thread trace and exits 0.
#[test]
fn a_wrong_thread_on_an_exec_landmark_is_a_divergence() {
    let (rec, trace) = util::record_dynamic_args(retrace_guest::EXECSELF_DYN, &["worker"]);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);
    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let i = events.iter().position(|e| matches!(e, Event::Exec { .. })).expect("an Exec landmark");
    let orig = match &events[i] { Event::Exec { thread, .. } => *thread, _ => unreachable!() };
    assert_eq!(orig, 1, "the worker made the call: a nonzero tag, which this test needs");
    if let Event::Exec { thread, .. } = &mut events[i] { *thread = 0; }
    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);
    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("schedule diverged"), "the detail names the schedule; stderr:\n{}", rep.stderr);
}

/// M65 Task 6: a blocking `accept` parks its thread and is re-issued after the wake, so its landmark carries the
/// thread that made it, and the schedule that decides which thread that is is not recorded. `tcp_dyn blocking`'s
/// server thread accepts while main sleeps; its landmark (30) retagged to main must diverge as the schedule.
#[test]
fn a_retagged_tcp_accept_diverges() {
    let (rec, trace) = util::record_dynamic_args(retrace_guest::TCP_DYN, &["blocking"]);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);
    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    // The re-issued accept's own landmark, not the park's (`a_retagged_tcp_park_diverges` has that).
    let i = events.iter().position(|e| matches!(e, Event::Syscall { num: 30, net, .. }
            if !matches!(net, Some(retrace_trace::NetNote::Parked | retrace_trace::NetNote::OutsideParked { .. }))))
        .expect("tcp_dyn blocking records the accept that completed");
    if let Event::Syscall { thread, .. } = &mut events[i] { *thread = if *thread == 0 { 1 } else { 0 }; }
    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);
    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("the schedule diverged"), "must be the thread oracle's; stderr:\n{}", rep.stderr);
}

/// R-T6-parklandmark: a park is a landmark with a mirror of its own (the ninth `verify_thread`). `tcp_dyn blocking`'s
/// server thread parks in accept while main sleeps; that `Parked` landmark retagged to main must diverge as the schedule.
#[test]
fn a_retagged_tcp_park_diverges() {
    let (rec, trace) = util::record_dynamic_args(retrace_guest::TCP_DYN, &["blocking"]);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);
    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let i = events.iter().position(|e| matches!(e, Event::Syscall { net: Some(retrace_trace::NetNote::Parked), .. }))
        .expect("tcp_dyn blocking records a Parked landmark");
    if let Event::Syscall { thread, .. } = &mut events[i] { *thread = if *thread == 0 { 1 } else { 0 }; }
    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);
    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("the schedule diverged"), "must be the thread oracle's; stderr:\n{}", rep.stderr);
}

/// M66: the park of a call that waits on another program (`OutsideParked`) is a landmark with its own mirror, the same ninth
/// `verify_thread`. `tcp_dyn blocking`'s server thread parks in accept on a listener with nothing pending, which is the outside
/// kind (the host may hold a connection the model does not); retagged to main it must diverge as the schedule.
#[test]
fn a_retagged_outside_park_diverges() {
    let (rec, trace) = util::record_dynamic_args(retrace_guest::TCP_DYN, &["blocking"]);
    assert_eq!(rec.code, 0, "clean exit; stderr:\n{}", rec.stderr);
    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let i = events.iter().position(|e| matches!(e, Event::Syscall { net: Some(retrace_trace::NetNote::OutsideParked { .. }), .. }))
        .expect("tcp_dyn blocking records an OutsideParked landmark");
    if let Event::Syscall { thread, .. } = &mut events[i] { *thread = if *thread == 0 { 1 } else { 0 }; }
    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);
    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("the schedule diverged"), "must be the thread oracle's; stderr:\n{}", rep.stderr);
}

/// M66: an outside wake is not a landmark, and replay applies it in the settle of the landmark before it; the thread it names is the one
/// that blocked at that scheduling point, which replay checks (the tenth `verify_thread` site). `ctlshape` holds two wakes, each after a
/// park landmark of main's. Retagged to the other live thread (the cond-wait thread B), replay must call it a divergence in the schedule,
/// naming the wake and both threads, and not run on as the recording's own run.
///
/// Only the wake's tag changes, as in the delivery row above: its `ready` set and `clock` are untouched, so what trips is the thread check
/// and not a recomputation.
#[test]
fn a_retagged_outside_wake_diverges() {
    let trace = std::env::temp_dir().join(format!("retrace-oracle-wake-{}.bin", std::process::id()));
    let rec = util::run_bounded(util::bin(), &["record", "-o", trace.to_str().unwrap(), retrace_guest::OUTSIDE_DYN, "ctlshape",
        retrace_guest::TCP_PEER_DYN], &[], 60);
    assert_eq!(rec.code, Some(0), "clean exit; stderr:\n{}", rec.stderr);
    let mut events = retrace_trace::Reader::open(&trace).unwrap();
    let mut ids: Vec<u32> = events.iter().filter_map(|e| match e { Event::Syscall { thread, .. } => Some(*thread), _ => None }).collect();
    ids.sort_unstable(); ids.dedup();
    assert!(ids.len() >= 2, "ctlshape has a second live thread (B, in its timed wait); got {ids:?}");
    let i = events.iter().position(|e| matches!(e, Event::OutsideWake(_))).expect("ctlshape records outside wakes");
    let orig = match &events[i] { Event::OutsideWake(w) => w.thread, _ => unreachable!() };
    let other = *ids.iter().find(|&&t| t != orig).expect("another live thread, not a constant");
    if let Event::OutsideWake(w) = &mut events[i] { w.thread = other; }
    let mut w = retrace_trace::Writer::create(&trace).unwrap();
    for e in &events { w.append(e).unwrap(); }
    drop(w);
    let rep = util::replay(&trace);
    assert_eq!(rep.code, 3, "CLI exit 3 is the Divergence convention; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("the schedule diverged"), "must be the thread oracle's; stderr:\n{}", rep.stderr);
    assert!(rep.stderr.contains("outside wake") && rep.stderr.contains(&format!("{orig} on replay, {other} recorded")),
        "naming the wake and both threads; stderr:\n{}", rep.stderr);
    let _ = std::fs::remove_file(&trace);
}
