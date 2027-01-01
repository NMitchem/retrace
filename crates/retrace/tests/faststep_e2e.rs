// Single steps inside the guest (`retrace-box`'s `faststep.rs`) against `Box_::step()`, which leaves the VM for each: every position of a window has the
// same pc, registers, stack pointer and flags either way, and every window ends at the same step. The two must agree on everything, because a position
// (landmark, steps) means what the slow way counts.
//
// `walk` goes through one recording in one session, from landmark to landmark, so what a run left behind would show in the windows after it, and
// replay's own comparison of the whole memory at the exit has the last word.
mod util;
use retrace_core::{Advance, ReplaySession, Stepped};
use std::hash::{Hash, Hasher};
use std::path::Path;

fn hash(x: &[u64; 31], sp: u64, pc: u64, pstate: u64) -> u64 {
    let mut h = std::hash::DefaultHasher::new();
    (x, sp, pc, pstate).hash(&mut h);
    h.finish()
}

fn here(s: &ReplaySession) -> u64 {
    let c = s.thread_ctx(s.current_thread() as usize).expect("the thread that runs");
    hash(&c.regs.x, c.regs.sp_el0, c.regs.pc, c.regs.cpsr)
}

/// The positions of each window, up to `cap` of each, then the other registers where it was left and how many steps were counted to there. With them, how
/// many steps a fast run made.
fn walk(trace: &Path, cap: u64, set: impl Fn(&mut ReplaySession)) -> (Vec<Vec<u64>>, u64) {
    let mut s = ReplaySession::open(trace).unwrap();
    set(&mut s);
    let (mut windows, mut fast) = (Vec::new(), 0);
    loop {
        let (mut at, mut k, mut faulted) = (vec![here(&s)], 0u64, false);
        while k < cap {
            match s.step_watched() {
                Ok(Stepped::Retired) => { k += 1; at.push(here(&s)); }
                Ok(Stepped::AtTrap) => break,
                Err(_) => { faulted = true; break; }
                Ok(Stepped::Watch) => unreachable!("nothing is armed"),
            }
            let mut log = Vec::new();
            let ran = s.run_ahead_logged(cap - k, &mut log);
            if ran == 0 { continue; }
            for e in &log {
                assert_eq!(Some(e.word.to_le_bytes().to_vec()), s.read_mem(e.pc, 4), "the word logged for {:#x}", e.pc);
                // The slow way reads the flags with the step bit gone.
                at.push(hash(&e.x, e.sp, e.pc, e.pstate & !(1 << 21)));
            }
            at.push(here(&s));
            k += ran;
            fast += ran;
        }
        let mut h = std::hash::DefaultHasher::new();
        (s.dbg_fp_regs(), format!("{:?}", s.dbg_excl())).hash(&mut h);
        at.push(h.finish());
        at.push(k);
        windows.push(at);
        if faulted {
            // A step into a fault leaves the step bit in the flags the program's handler would be given, so the event is made from a session that
            // wasn't stepped, as the debugger's `continue` does.
            let n = s.landmark();
            drop(s); // one VM per process
            s = retrace_core::seek(trace, n, 0).unwrap();
            set(&mut s);
        }
        match s.advance_or_end().unwrap_or_else(|d| panic!("landmark {}: {}", d.landmark, d.detail)) {
            Advance::Exited(_) => return (windows, fast),
            _ => continue,
        }
    }
}

/// Both ways over one recording. Returns the positions walked and how many of them were fast.
fn same(trace: &Path, cap: u64) -> (u64, u64) {
    let (slow, none) = walk(trace, cap, |s| s.set_fast_steps_for_test(false));
    assert_eq!(none, 0, "the slow way ran fast");
    let (quick, fast) = walk(trace, cap, |_| ());
    assert_eq!(slow.len(), quick.len(), "the windows of the recording");
    for (n, (a, b)) in slow.iter().zip(&quick).enumerate() {
        if let Some(k) = a.iter().zip(b).position(|(a, b)| a != b) { panic!("window {n}: the ways part at step {k} of {}", a.len() - 3); }
        assert_eq!(a.len(), b.len(), "window {n}: its length");
    }
    (slow.iter().map(|w| w.len() as u64 - 3).sum(), fast)
}

fn recorded(out: (util::RunOut, std::path::PathBuf)) -> std::path::PathBuf {
    assert!(out.1.exists(), "no recording: {}", out.0.stderr);
    out.1
}

fn dynamic(guest: &str, args: &[&str], cap: u64) {
    let trace = recorded(util::record_dynamic_args(guest, args));
    let (all, fast) = same(&trace, cap);
    util::announce(&format!("faststep: {guest} {args:?}: {fast} of {all} steps were fast"));
    assert!(fast * 2 > all, "only {fast} of {all} steps were fast");
    let _ = std::fs::remove_file(trace);
}

#[test]
fn a_program_without_libraries_is_the_same_both_ways() {
    for guest in [retrace_guest::STEPPY, retrace_guest::SPINLOOP, retrace_guest::WATCHSWEEP, retrace_guest::LLSC, retrace_guest::LLSC_EDGE, retrace_guest::CRASH, retrace_guest::PACGUEST] {
        let trace = recorded(util::record(guest));
        same(&trace, 20_000);
        let _ = std::fs::remove_file(trace);
    }
}

#[test]
fn a_c_program_is_the_same_both_ways() { dynamic(retrace_guest::HELLO_DYN, &[], 2_000); }

#[test]
fn a_rust_program_is_the_same_both_ways() { dynamic(retrace_guest::HELLO_RUST, &[], 2_000); }

/// A thread that faults while another waits for it, and a handler that runs: the switches and the signal frames lie between the windows.
#[test]
fn threads_and_signals_are_the_same_both_ways() {
    dynamic(retrace_guest::CRASHTHREAD, &[], 2_000);
    dynamic(retrace_guest::SIGCATCH_DYN, &[], 2_000);
}

/// Code whose pages change between writable and executable inside a window.
#[test]
fn code_made_at_run_time_is_the_same_both_ways() { dynamic(retrace_guest::JITWP_DYN, &["basic"], 2_000); }

/// 600,008 steps to the exit: the length of a window, and a seek into it.
#[test]
fn a_long_window_has_the_length_that_single_steps_count() {
    let trace = recorded(util::record(retrace_guest::LONGSPIN));
    let len = |fast: bool| {
        let mut s = retrace_core::seek(&trace, 2, 0).unwrap();
        s.set_fast_steps_for_test(fast);
        s.window_len_here().unwrap()
    };
    assert_eq!((len(true), len(false)), (600_008, 600_008));
    let at = |k: u64| retrace_core::seek(&trace, 2, k).unwrap().dbg_regs();
    let slowly = |k: u64| {
        let mut s = retrace_core::seek(&trace, 2, 0).unwrap();
        s.set_fast_steps_for_test(false);
        s.step_insns(k).unwrap();
        s.dbg_regs()
    };
    for k in [31, 32, 33, 34, 3_641, 3_642, 50_000] { assert_eq!(at(k), slowly(k), "step {k}"); }
}

/// What is armed stops a run before its instruction, with the stop still to be made, and `stops` does without being armed.
#[test]
fn a_run_ends_before_what_is_armed() {
    let trace = recorded(util::record(retrace_guest::LONGSPIN));
    // `str w3, [x4]` is the third instruction before the exit's trap.
    let (store, held) = {
        let s = retrace_core::seek(&trace, 2, 600_005).unwrap();
        (s.pc(), s.thread_ctx(0).unwrap().regs.x[4])
    };
    let begun = |arm: &dyn Fn(&mut ReplaySession)| {
        let mut s = retrace_core::seek(&trace, 2, 0).unwrap();
        arm(&mut s);
        assert_eq!(s.step_watched().unwrap(), Stepped::Retired);
        s
    };
    let mut s = begun(&|s| s.arm_watchpoints(&[(held, 4)]));
    assert_eq!((s.run_ahead(&[], u64::MAX), s.pc()), (600_004, store));
    assert_eq!(s.step_watched().unwrap(), Stepped::Watch, "the stop itself is the next step's");
    drop(s);
    let mut s = begun(&|_| ());
    assert_eq!((s.run_ahead(&[store], u64::MAX), s.pc()), (600_004, store));
    assert_eq!(s.step_watched().unwrap(), Stepped::Retired, "nothing stays armed");
}

/// The comparison can fail: a run that counts one step too many is seen.
#[test]
#[should_panic(expected = "the ways part at step")]
fn a_wrong_count_is_seen() {
    let trace = recorded(util::record(retrace_guest::SPINLOOP));
    let (slow, _) = walk(&trace, 2_000, |s| s.set_fast_steps_for_test(false));
    let (quick, _) = walk(&trace, 2_000, |s| s.miscount_fast_steps_for_test());
    for (a, b) in slow.iter().zip(&quick) {
        if let Some(k) = a.iter().zip(b).position(|(a, b)| a != b) { panic!("the ways part at step {k}"); }
        assert_eq!(a.len(), b.len(), "the ways part at step: the end");
    }
}
