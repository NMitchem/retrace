//! M64: a program that creates more than 1023 threads over its run records and replays. Thread
//! ids are never reused, so thread 1 050 carries a synthetic port name from the second range
//! (`0x0BB0_....`), and its handled `pthread_kill` and the uncontended `os_unfair_lock` on thread
//! 1 060 (which compares the lock's owner word with the caller's port name) must work as natively.
mod util;

const LINE: &str = "threads 1100 handled 1 lock ok\n";

#[test]
fn eleven_hundred_threads_record_and_replay_as_natively() {
    let native = util::run_bounded(retrace_guest::MANYTHREADS_DYN, &[], &[], 60);
    assert_eq!(native.stdout, LINE.as_bytes(), "native stdout");
    let out = util::assert_rung_records_and_replays(retrace_guest::MANYTHREADS_DYN, &[], LINE.as_bytes());
    use retrace_trace::Event;
    let events = retrace_trace::Reader::open(&out.trace).unwrap();
    let tags: Vec<u32> = events.iter().filter_map(|e| match e {
        Event::Syscall { num: 328, thread, .. } => Some(*thread),
        Event::Signal { thread, .. } | Event::SignalDelivery { thread, .. } => Some(*thread),
        _ => None,
    }).collect();
    // Measured: the recording's `__pthread_kill` landmark and its signal delivery both carry tag 1050.
    assert!(tags.contains(&1050), "a landmark tagged with thread 1050; tags: {tags:?}");
}
