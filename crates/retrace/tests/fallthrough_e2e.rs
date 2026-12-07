// M23 t2: the EL1 vector fall-through count must be IDENTICAL on record and replay.
mod util;

/// t1 made trampoline padding trap (`hvc #1`) instead of decoding as `UDF #0`, which means a
/// fall-through past a vector slot head now **recovers**: the padding leaves `ESR_EL1`/`ELR_EL1`
/// intact, so the dispatch re-reads the still-valid exception and carries on. A silent recovery is
/// precisely the failure a determinism oracle structurally cannot see — record and replay would
/// agree with each other while the anomaly vanished. It is the M18 `semaphore_wait_trap` argument
/// applied to a new case: the thing that must not happen is not a wrong answer, it is an *agreed*
/// wrong answer.
///
/// The count is deliberately **not** in the trace. An `Event` variant would renumber every landmark,
/// which `Event::Sched`'s removal already settled. `Box_::run()` is shared by record and replay
/// (symmetry rule 2), so both sides compute the count independently and this gate compares the two
/// reported numbers — which is why the invariant fails loud *here* rather than at a runtime assert:
/// no single process holds both numbers.
///
/// **Known limit (design risk R1):** the count is per-run, not per-position. A mismatch says
/// determinism broke, not where. Recording positions would be a trace-format change, and this gate
/// is what would justify spending it; if it ever fires, that is the moment.
///
/// **M64:** the cause of the fall-throughs is known (see `smccc_e2e`) and removed, so both fixtures,
/// `hello_dyn` and `/usr/bin/aa`, now pin 0. `aa` used to pin 5, which was the SMCCC window's doing.
/// The recovery and the counter stay for any other cause. It skips loudly if `aa` is absent.
#[test]
fn fall_through_counts_match_between_record_and_replay() {
    // The always-available baseline: zero, but it proves the reporting path exists at all.
    check("hello_dyn", retrace_guest::HELLO_DYN, None);

    // M64: `/usr/bin/aa` used to be the nonzero fixture, with a stable 5. Those were not an anomaly in
    // the box: a syscall whose w0 lay in Hypervisor.framework's SMCCC window (0xC1xx_xxxx) had its
    // `hvc #0` vector head serviced as an SMCCC call. Heads are `hvc #2` now, so aa takes none. The
    // record-equals-replay comparison stays; `check` asserts the two sides' counts agree.
    // The box-level `a_fall_through_onto_vector_padding_is_counted` guards a counter that stops counting.
    const AA: &str = "/usr/bin/aa";
    if !std::path::Path::new(AA).exists() {
        util::announce(&format!("SKIPPING the second half of this gate: {AA} is missing."));
        return;
    }
    check("aa", AA, Some(0));
}

/// Record and replay `guest`, require BOTH sides to report a count, and return it. `expect` pins the
/// value when the caller knows it.
fn check(name: &str, guest: &str, expect: Option<u64>) -> u64 {
    let (rec, trace) = util::record_dynamic_env(guest, &[("RETRACE_VERBOSE", "1")]);
    assert_eq!(rec.code, 0, "{name}: record failed: {}", rec.stderr);
    let rep = util::replay_env(&trace, &[("RETRACE_VERBOSE", "1")]);
    assert_eq!(rep.code, 0, "{name}: replay failed: {}", rep.stderr);
    let r = fall_throughs(&rec.stderr, "record");
    let p = fall_throughs(&rep.stderr, "replay");
    assert_eq!(r, p, "{name}: EL1 vector fall-through count diverged: record {r}, replay {p}");
    if let Some(e) = expect { assert_eq!(r, e, "{name}: expected {e} fall-throughs, got {r}"); }
    r
}

/// Both sides must *report* the count, not merely compute it — an unreported count is exactly as
/// invisible as an uncounted one, so the absence of the line is itself a failure, never a zero.
/// Since M51 the line is a diagnostic (R4), so both sides run under RETRACE_VERBOSE.
fn fall_throughs(stderr: &str, side: &str) -> u64 {
    const TAG: &str = "[retrace] fall-throughs: ";
    let line = stderr.lines().find(|l| l.starts_with(TAG)).unwrap_or_else(|| panic!(
        "{side} reported no fall-through count (expected a line starting {TAG:?}); \
         an unreported count is as invisible as an uncounted one.\nstderr:\n{stderr}"));
    line[TAG.len()..].trim().parse().unwrap_or_else(|e| panic!("{side}: parse {line:?}: {e}"))
}
