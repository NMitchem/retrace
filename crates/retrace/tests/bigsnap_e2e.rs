// A program that writes to 4.25 GiB of memory. Up to 0.7.0 the recording ended in a copy of all of it, longer than 2^32 bytes, which a u32 record
// length lost as a torn tail (M64). Now it ends in digests, so the file stays small, and the length of a region is what has to pass 2^32.
mod util;

struct Cleanup(std::path::PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); }
}

#[test]
fn a_program_with_over_four_gib_of_memory_records_and_replays() {
    let (rec, trace) = util::record_dynamic(retrace_guest::BIGSNAP_DYN);
    let _guard = Cleanup(trace.clone());
    assert_eq!(rec.code, 0, "record failed: {}", rec.stderr);
    assert_eq!(rec.stdout, b"touched 278528\n", "record output");

    let (events, truncated) = retrace_trace::Reader::open_checked(&trace).unwrap();
    assert!(!truncated, "the recording is whole");
    let Some(retrace_trace::Event::FinalMemory { mem, .. }) = events.last() else { panic!("the last event must be the final memory") };
    let (size, memory) = (std::fs::metadata(&trace).unwrap().len(), mem.iter().map(|d| d.len).sum::<u64>());
    assert!(memory > 1u64 << 32 && size < 1 << 28, "{memory} bytes of memory in a recording of {size}");
    drop(events);

    // One replay: a second would show nothing more.
    let rp = util::replay(&trace);
    assert_eq!(rp.code, 0, "replay failed: {}", rp.stderr);
    assert_eq!(rp.stdout, rec.stdout, "replay stdout differs from the recording");
}
