// M62 T1 gate: the recorded clock. `clockio_dyn.c` loops write+fsync for 200 ms of its own clock. Before
// M62 the synthetic clock advanced 5 ticks per timebase read and ignored the time its I/O took, so the
// loop ran millions of rounds and the recording never finished inside its bound. With each host call's
// duration recorded in `Event::Syscall::clock` and added to the clock on record and replay, the round
// count stays within an order of magnitude of native and both replays print what the recording did.
mod util;

fn rounds(stdout: &[u8]) -> u64 {
    let s = String::from_utf8_lossy(stdout);
    s.trim().strip_prefix("clockio n=").unwrap_or_else(|| panic!("no round count in {s:?}")).parse().expect("count")
}

#[test]
fn a_time_bounded_io_loop_records_promptly_and_replays() {
    let scratch = std::env::temp_dir().join(format!("retrace-clockio-{}", std::process::id()));
    let scratch_s = scratch.to_str().unwrap().to_string();
    let native = util::run_bounded(retrace_guest::CLOCKIO_DYN, &[&scratch_s], &[], 60);
    assert_eq!(native.code, Some(0), "native exit: {}", native.stderr);
    let n_native = rounds(&native.stdout);

    let trace = std::env::temp_dir().join(format!("retrace-clockio-{}.bin", std::process::id()));
    let t = trace.to_str().unwrap();
    let rec = util::run_bounded(util::bin(), &["record", "-o", t, retrace_guest::CLOCKIO_DYN, &scratch_s], &[], 60);
    assert_eq!(rec.code, Some(0), "the record bound must not fire (None) and the exit is 0: {}", rec.stderr);
    let n_rec = rounds(&rec.stdout);
    assert!(n_rec * 10 >= n_native && n_rec <= n_native * 10, "recorded rounds {n_rec} vs native {n_native}");

    for i in 0..2 {
        let rp = util::run_bounded(util::bin(), &["replay", t], &[], 60);
        assert_eq!(rp.code, Some(0), "replay {i}: {}", rp.stderr);
        assert_eq!(rp.stdout, rec.stdout, "replay {i} stdout");
    }
    let _ = std::fs::remove_file(&trace);
}
