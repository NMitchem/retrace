//! M52 §3i: the stall watch. A pure state machine over host ticks; `Box_` owns the clock and the
//! timer. It decides one thing: whether the thread that has run since its switch-in, with others
//! ready, gets C8's line. Control-plane only: nothing here reaches the trace.

/// Host ticks per second (the 24 MHz mach timebase).
pub const TICKS_PER_SEC: u64 = 24_000_000;

pub struct StallWatch {
    threshold: u64,
    since: u64,
    fired: bool,
    /// M62 T2: a fired line ends the recording (`RETRACE_STALL_ENDS`) instead of only being printed.
    ends: bool,
    /// M64: set once the line is owed no more and the prover decides instead; dropped at a switch-in.
    prover: Option<Prover>,
}

impl StallWatch {
    pub fn new(threshold: u64) -> Self { Self { threshold, since: 0, fired: false, ends: false, prover: None } }

    pub fn ending(mut self, ends: bool) -> Self { self.ends = ends; self }

    pub fn ends(&self) -> bool { self.ends }

    /// M64: the threshold in host ticks (the verbose line names it in seconds).
    pub fn threshold(&self) -> u64 { self.threshold }

    /// A thread was picked to run (C8): restart the clock and allow the line again.
    pub fn switched_in(&mut self, now: u64) { self.since = now; self.fired = false; self.prover = None; }

    /// M64: the threshold passed with others waiting; mark the line fired and start a prover.
    pub fn start_proving(&mut self) { self.fired = true; self.prover = Some(Prover::new()); }

    pub fn prover(&mut self) -> Option<&mut Prover> { self.prover.as_mut() }

    /// The host tick at which the running thread reaches the threshold.
    pub fn fire_at(&self) -> u64 { self.since + self.threshold }

    pub fn fired(&self) -> bool { self.fired }

    /// Whether the threshold has passed since the switch-in and the line is still owed.
    pub fn elapsed(&self, now: u64) -> bool { !self.fired && now.saturating_sub(self.since) >= self.threshold }

    /// C8's line, once per switch-in, when `runnable` (the other ready threads, ascending) or `timed`
    /// (the other threads blocked with a deadline, ascending: a spinner never reaches the settle that
    /// wakes them) is nonempty and the threshold has passed. Ready threads only: C8's original text;
    /// any timed thread: the ids are the union and the line says "ready to run or waiting on a timeout".
    pub fn check(&mut self, now: u64, cur: usize, runnable: &[usize], timed: &[usize]) -> Option<String> {
        if (runnable.is_empty() && timed.is_empty()) || !self.elapsed(now) { return None; }
        self.fired = true;
        let mut all: Vec<usize> = runnable.iter().chain(timed).copied().collect();
        all.sort_unstable();
        let ids: Vec<String> = all.iter().map(|t| t.to_string()).collect();
        let what = if timed.is_empty() { "ready to run" } else { "ready to run or waiting on a timeout" };
        Some(format!(
            "retrace: thread {cur} has run for {} s without blocking while thread(s) {} are {what}. \
             retrace runs another thread only when this one blocks, so if it is waiting for one of them, \
             the program will not finish (see docs/walls.md#threads)",
            self.threshold / TICKS_PER_SEC, ids.join(", ")))
    }
}

/// M64: one register sample every 10 ms of host time.
pub const SAMPLE_TICKS: u64 = 240_000;
/// M64: how many past samples the prover remembers (the longest cycle it can see).
pub const RING: usize = 256;
/// M64: at most one memory digest per second, so hashing a big guest stays cheap.
pub const DIGEST_GAP: u64 = TICKS_PER_SEC;
/// x0..x30, pc, SP_EL0, CPSR, q0..q31 (low, high), FPCR, FPSR, TPIDR_EL0, TPIDRRO_EL0.
pub const REG_WORDS: usize = 102;
pub type RegState = [u64; REG_WORDS];

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Continue,
    /// The same registers and memory at two points `apart` host ticks apart.
    Proven { apart: u64 },
}

struct Candidate { regs: RegState, digest: u64, at: u64 }

/// M64: tells an endless loop from long work. A thread whose registers recur within the ring and
/// whose memory digest is equal at two recurrences a second apart has run nothing in between that
/// the program could observe (no syscall, no trap: an interruption clears the ring), so it will
/// repeat forever.
pub struct Prover {
    ring: std::collections::VecDeque<RegState>,
    candidate: Option<Candidate>,
    last_digest: Option<u64>,
}

impl Default for Prover { fn default() -> Self { Self::new() } }

impl Prover {
    pub fn new() -> Prover { Prover { ring: Default::default(), candidate: None, last_digest: None } }

    /// A trap or an EL1 sample broke the run of samples: forget the ring and the candidate. The
    /// time of the last digest is kept, so the gap bounds cost across interruptions.
    pub fn interrupted(&mut self) { self.ring.clear(); self.candidate = None; }

    fn gap_allows(&self, now: u64) -> bool {
        self.last_digest.is_none_or(|t| now.saturating_sub(t) >= DIGEST_GAP)
    }

    pub fn sample(&mut self, now: u64, regs: &RegState, digest: &mut dyn FnMut() -> u64) -> Verdict {
        let mut verdict = Verdict::Continue;
        if self.candidate.as_ref().is_some_and(|c| &c.regs == regs) {
            if self.gap_allows(now) {
                let d = digest();
                self.last_digest = Some(now);
                let c = self.candidate.as_mut().unwrap();
                if d == c.digest {
                    verdict = Verdict::Proven { apart: now - c.at };
                } else {
                    c.digest = d;
                    c.at = now;
                }
            }
        } else if self.candidate.is_none() && self.ring.contains(regs) && self.gap_allows(now) {
            let d = digest();
            self.last_digest = Some(now);
            self.candidate = Some(Candidate { regs: *regs, digest: d, at: now });
        }
        if self.ring.len() == RING { self.ring.pop_front(); }
        self.ring.push_back(*regs);
        verdict
    }
}

/// M64: the `what` of a proven stall; the CLI adds `retrace: unsupported: ` and the `#threads` link.
pub fn proven_what(cur: usize, runnable: &[usize], timed: &[usize], apart: u64) -> String {
    let mut all: Vec<usize> = runnable.iter().chain(timed).copied().collect();
    all.sort_unstable();
    let ids: Vec<String> = all.iter().map(|t| t.to_string()).collect();
    let state = if timed.is_empty() { "ready to run" } else { "ready to run or waiting on a timeout" };
    format!(
        "thread {cur} is in a loop it cannot leave: its registers and memory were the same at two points \
         {:.2} s apart with nothing in between, while thread(s) {} are {state}. \
         retrace runs another thread only when this one blocks",
        apart as f64 / TICKS_PER_SEC as f64, ids.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    const T: u64 = 20 * TICKS_PER_SEC;

    #[test]
    fn no_line_while_no_other_thread_is_runnable() {
        let mut w = StallWatch::new(T);
        w.switched_in(100);
        assert_eq!(w.check(100 + T, 0, &[], &[]), None);
        assert_eq!(w.check(100 + 10 * T, 0, &[], &[]), None);
    }

    #[test]
    fn no_line_before_the_threshold() {
        let mut w = StallWatch::new(T);
        w.switched_in(100);
        assert_eq!(w.check(100 + T - 1, 0, &[1], &[]), None);
    }

    #[test]
    fn one_line_after_the_threshold_naming_the_thread_and_the_runnable_ones() {
        let mut w = StallWatch::new(T);
        w.switched_in(100);
        assert_eq!(w.fire_at(), 100 + T);
        assert_eq!(w.check(100 + T, 0, &[1, 3], &[]).as_deref(), Some(
            "retrace: thread 0 has run for 20 s without blocking while thread(s) 1, 3 are ready to run. \
             retrace runs another thread only when this one blocks, so if it is waiting for one of them, \
             the program will not finish (see docs/walls.md#threads)"));
    }

    #[test]
    fn a_timed_blocked_thread_alone_gets_the_line_and_the_timeout_wording() {
        let mut w = StallWatch::new(T);
        w.switched_in(100);
        assert_eq!(w.check(100 + T, 0, &[], &[1]).as_deref(), Some(
            "retrace: thread 0 has run for 20 s without blocking while thread(s) 1 are ready to run or waiting on a timeout. \
             retrace runs another thread only when this one blocks, so if it is waiting for one of them, \
             the program will not finish (see docs/walls.md#threads)"));
    }

    #[test]
    fn ready_and_timed_threads_are_named_together_in_order() {
        let mut w = StallWatch::new(T);
        w.switched_in(0);
        let line = w.check(T, 0, &[3], &[1, 2]).unwrap();
        assert!(line.contains("thread(s) 1, 2, 3 are ready to run or waiting on a timeout."), "{line}");
    }

    #[test]
    fn a_switch_resets_the_watch() {
        let mut w = StallWatch::new(T);
        w.switched_in(100);
        w.switched_in(100 + T - 1);
        assert_eq!(w.check(100 + T, 0, &[1], &[]), None);
        assert!(w.check(100 + T - 1 + T, 0, &[1], &[]).is_some());
    }

    #[test]
    fn the_line_prints_once_per_switch_in() {
        let mut w = StallWatch::new(T);
        w.switched_in(0);
        assert!(w.check(T, 0, &[1], &[]).is_some());
        assert_eq!(w.check(T + 1, 0, &[1], &[]), None);
        w.switched_in(T + 2);
        assert!(w.check(2 * T + 2, 0, &[1], &[]).is_some());
    }

    fn st(n: u64) -> RegState { [n; REG_WORDS] }

    /// Samples `states` cyclically every SAMPLE_TICKS from t = 0; the first Proven's (index, apart).
    fn run(prover: &mut Prover, from: u64, n: u64, states: &[RegState], d: &mut dyn FnMut() -> u64) -> Option<(u64, u64)> {
        for i in from..from + n {
            if let Verdict::Proven { apart } = prover.sample(i * SAMPLE_TICKS, &states[(i as usize) % states.len()], d) {
                return Some((i, apart));
            }
        }
        None
    }

    #[test]
    fn a_two_state_cycle_with_constant_memory_is_proven() {
        let mut p = Prover::new();
        let mut calls = 0;
        let r = run(&mut p, 0, 10_000, &[st(1), st(2)], &mut || { calls += 1; 7 });
        let (_, apart) = r.expect("proven");
        assert!(apart >= DIGEST_GAP);
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_fifty_state_cycle_is_proven() {
        let states: Vec<RegState> = (0..50).map(st).collect();
        let mut p = Prover::new();
        let bound = 2 * 50 + DIGEST_GAP / SAMPLE_TICKS + 50;
        let r = run(&mut p, 0, 10_000, &states, &mut || 7);
        assert!(r.expect("proven").0 <= bound);
    }

    #[test]
    fn memory_that_changes_between_recurrences_is_never_proven() {
        let mut p = Prover::new();
        let mut n = 0;
        assert_eq!(run(&mut p, 0, 10_000, &[st(1), st(2)], &mut || { n += 1; n }), None);
    }

    #[test]
    fn an_interruption_forgets_the_candidate() {
        let mut p = Prover::new();
        let ab = [st(1), st(2)];
        assert_eq!(run(&mut p, 0, 3, &ab, &mut || 7), None); // A, B, A: candidate formed
        // Interrupt long after the last digest (several DIGEST_GAPs), so a surviving candidate would prove at
        // the very first sample after it; a forgotten one needs two fresh digests a DIGEST_GAP apart.
        let t_int = 3 * SAMPLE_TICKS + 5 * DIGEST_GAP;
        p.interrupted();
        let mut first = None;
        for k in 0..10_000u64 {
            let now = t_int + k * SAMPLE_TICKS;
            if let Verdict::Proven { .. } = p.sample(now, &st(1), &mut || 7) { first = Some(now); break; }
        }
        assert!(first.expect("proven again") >= t_int + DIGEST_GAP + SAMPLE_TICKS);
    }

    #[test]
    fn at_most_one_digest_per_second() {
        let mut p = Prover::new();
        let mut n = 0;
        run(&mut p, 0, 3 * TICKS_PER_SEC / SAMPLE_TICKS, &[st(1), st(2)], &mut || { n += 1; n });
        assert!(n <= 4, "{n}");
    }

    #[test]
    fn a_cycle_longer_than_the_ring_is_never_proven() {
        let states: Vec<RegState> = (0..300).map(st).collect();
        let mut p = Prover::new();
        let mut calls = 0;
        assert_eq!(run(&mut p, 0, 600, &states, &mut || { calls += 1; 7 }), None);
        assert_eq!(calls, 0);
    }

    #[test]
    fn a_switch_in_drops_the_prover() {
        let mut w = StallWatch::new(T);
        w.switched_in(0);
        w.start_proving();
        assert!(w.prover().is_some());
        w.switched_in(T);
        assert!(w.prover().is_none());
        assert!(!w.elapsed(T + T - 1));
    }

    #[test]
    fn proven_what_names_the_threads_and_the_gap() {
        assert_eq!(proven_what(0, &[1], &[], TICKS_PER_SEC * 3 / 2),
            "thread 0 is in a loop it cannot leave: its registers and memory were the same at two points 1.50 s apart \
             with nothing in between, while thread(s) 1 are ready to run. retrace runs another thread only when this one blocks");
        assert!(proven_what(0, &[1], &[2], TICKS_PER_SEC).contains("thread(s) 1, 2 are ready to run or waiting on a timeout."));
    }
}
