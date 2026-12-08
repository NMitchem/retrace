// M64: Hypervisor.framework services an EL1 `hvc #0` as an SMCCC call when x0's low 32 bits are in
// 0xC100_0000..=0xC1FF_FFFF, and retrace's vector heads were `hvc #0`. A syscall whose first argument was a
// pointer in that window reached retrace with x0 = -1, on record and replay alike, so the oracle agreed with
// itself: access() answered EFAULT where native says 0. The fixture maps a page at 0x3C1000000 (the 4 GiB
// page-zero rules out 0xC1000000, and only the low 32 bits matter) and prints one line per call. Native,
// record and both replays must print the same lines, neither side may report a fall-through, and the
// recording's access landmark must hold the pointer.
mod util;
use retrace_trace::{Event, Reader};

const POINTER: u64 = 0x3_C100_0000;

#[test]
fn a_pointer_in_hvfs_smccc_window_reaches_the_kernel_as_the_program_passed_it() {
    let native = util::run_bounded(retrace_guest::SMCCC_DYN, &[], &[], 30);
    assert_eq!(native.code, Some(0), "native: {}", native.stderr);
    assert_eq!(String::from_utf8_lossy(&native.stdout), "access=0 errno=0\nsigaltstack=0 errno=0\n");

    let (rec, trace) = util::record_dynamic_args_env(retrace_guest::SMCCC_DYN, &[], &[("RETRACE_VERBOSE", "1")]);
    assert_eq!(rec.code, 0, "record: {}", rec.stderr);
    assert_eq!(rec.stdout, native.stdout, "record stdout differs from native: {}", rec.stderr);
    assert_eq!(count(&rec.stderr, "record"), 0, "record took fall-throughs");
    for i in 0..2 {
        let rep = util::replay_env(&trace, &[("RETRACE_VERBOSE", "1")]);
        assert_eq!(rep.code, 0, "replay {i}: {}", rep.stderr);
        assert_eq!(rep.stdout, native.stdout, "replay {i} stdout differs from native");
        assert_eq!(count(&rep.stderr, "replay"), 0, "replay {i} took fall-throughs");
    }

    let calls: Vec<u64> = Reader::open(&trace).unwrap().iter().filter_map(|e| match e {
        Event::Syscall { num, args, .. } if *num == 33 => Some(args[0]),
        _ => None,
    }).collect();
    assert!(calls.contains(&POINTER), "no access landmark carries {POINTER:#x}; access calls: {calls:x?}");
}

fn count(stderr: &str, side: &str) -> u64 {
    const TAG: &str = "[retrace] fall-throughs: ";
    let l = stderr.lines().find(|l| l.starts_with(TAG))
        .unwrap_or_else(|| panic!("{side} reported no fall-through count:\n{stderr}"));
    l[TAG.len()..].trim().parse().unwrap()
}
