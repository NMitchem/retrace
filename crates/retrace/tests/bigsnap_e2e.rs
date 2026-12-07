// M64: a record's length is a u64. The trace's final full-memory Snapshot of a guest that backs 4.25 GiB is
// larger than 2^32 bytes; with a u32 length it wrapped, `open_checked` dropped the record as a torn tail, `record`
// exited 0 anyway, and replay ended `expected final memory Snapshot, got None`. The test is heavy (a >4 GiB file,
// and replay reads it whole), so it removes the trace whatever happens.
mod util;

struct Cleanup(std::path::PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); }
}

#[test]
fn a_snapshot_over_four_gib_records_and_replays() {
    let (rec, trace) = util::record_dynamic(retrace_guest::BIGSNAP_DYN);
    let _guard = Cleanup(trace.clone());
    assert_eq!(rec.code, 0, "record failed: {}", rec.stderr);
    assert_eq!(rec.stdout, b"touched 278528\n", "record output");

    let size = std::fs::metadata(&trace).unwrap().len();
    assert!(size > 1u64 << 32, "the trace must pass 4 GiB to guard the length field; it is {size} bytes");
    let (events, truncated) = retrace_trace::Reader::open_checked(&trace).unwrap();
    assert!(!truncated, "the over-4-GiB snapshot was dropped as a torn tail");
    assert!(matches!(events.last(), Some(retrace_trace::Event::Snapshot { .. })), "the last event must be the final Snapshot");
    drop(events);

    // One replay, not two: the property is the framing, and a second pass adds ~9.5 min and another 14 GB for nothing.
    let rp = util::replay(&trace);
    assert_eq!(rp.code, 0, "replay failed: {}", rp.stderr);
    assert_eq!(rp.stdout, rec.stdout, "replay stdout differs from the recording");
}
