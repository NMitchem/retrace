// The memory at the end of a run is recorded as digests (`Event::FinalMemory`, format 0x001a), not as a copy. What replay found with the copy it
// finds with them: a page whose digest is another one, anywhere in the memory and after each way to end, is a divergence that names the page. A
// recording of an older format, which ends in a second `Snapshot`, still replays and is still compared byte by byte.
mod util;
use retrace_core::{Advance, ReplaySession};
use retrace_trace::{Event, Kind, Reader, Writer, DIGEST_PAGE};
use std::path::{Path, PathBuf};

fn written(like: &Path, name: &str, events: &[Event]) -> PathBuf {
    let out = like.with_extension(name);
    let mut w = Writer::create_with_host(&out, &Reader::host(like).unwrap().unwrap()).unwrap();
    for e in events { w.append(e).unwrap(); }
    out
}

/// An exit, a crash and a signal, with the status each ends in.
fn ends() -> [(&'static str, i32); 3] {
    [(retrace_guest::HELLO_DYN, 0), (retrace_guest::CRASHY, 139), (retrace_guest::PANICKY, 134)]
}

fn recorded(guest: &str, code: i32) -> (util::RunOut, PathBuf) {
    let (rec, trace) = util::record_dynamic(guest);
    assert_eq!(rec.code, code, "{guest}: {}", rec.stderr);
    (rec, trace)
}

#[test]
fn a_changed_digest_is_a_divergence_that_names_its_page() {
    for (guest, code) in ends() {
        let (_, trace) = recorded(guest, code);
        let mut events = Reader::open(&trace).unwrap();
        let last = events.len() - 1;
        let Event::FinalMemory { mem, .. } = &events[last] else { panic!("{guest}: the recording ends with the final memory") };
        // The child recordings' bookkeeping (`childrec.rs`) knows a whole recording by this, from the headers alone.
        let kinds = Reader::kinds(&trace).unwrap();
        assert_eq!((kinds.len(), kinds[last].1), (events.len(), Kind::FinalMemory), "{guest}");
        assert!(matches!(kinds[last - 1].1, Kind::Exit | Kind::Crash | Kind::Signal), "{guest}: {:?}", kinds[last - 1]);
        assert!(mem.iter().all(|d| d.pages.len() as u64 == d.len.div_ceil(DIGEST_PAGE as u64)), "{guest}: one digest for each page");
        // The first page, the last one, and eight between them, each in another region. Zero pages and others are among them.
        let places: Vec<(usize, usize)> = (0..10).map(|i| i * (mem.len() - 1) / 9).map(|r| (r, if r % 2 == 0 { 0 } else { mem[r].pages.len() - 1 })).collect();
        for (r, p) in places {
            let flip = |events: &mut [Event]| { let Event::FinalMemory { mem, .. } = &mut events[last] else { unreachable!() }; mem[r].pages[p][15] ^= 1; mem[r].ipa };
            let ipa = flip(&mut events);
            let out = util::replay(&written(&trace, "flipped.bin", &events));
            assert_eq!(out.code, 3, "{guest}, region {r}, page {p}: {}", out.stderr);
            assert!(out.stderr.contains(&format!("bytes at ipa {:#x}: they are not what the recording ended with", ipa + (p * DIGEST_PAGE) as u64)), "{guest}, region {r}, page {p}: {}", out.stderr);
            flip(&mut events);
        }
        assert_eq!(util::replay(&written(&trace, "flipped.bin", &events)).code, code, "{guest}: with every digest as it was");
    }
}

/// `trace`'s events, ending as they did up to 0.7.0: in a copy of the memory, which a replay that reaches its end has.
fn ending_in_a_copy(trace: &Path) -> Vec<Event> {
    let mut events = Reader::open(trace).unwrap();
    let mut s = ReplaySession::open(trace).unwrap();
    while !matches!(s.advance().unwrap(), Advance::Exited(_)) {}
    let (regs, mem) = s.snapshot();
    *events.last_mut().unwrap() = Event::Snapshot { regs, mem };
    events
}

/// `events` with one byte of what call `i` wrote changed, and how its replay ends: the status, and the address a divergence of the memory names.
fn with_a_byte_changed(trace: &Path, events: &[Event], i: usize, at: usize) -> (i32, Option<u64>) {
    let mut events = events.to_vec();
    let Event::Syscall { writes, .. } = &mut events[i] else { unreachable!() };
    writes.iter_mut().rev().find(|r| !r.bytes.is_empty()).unwrap().bytes[at] ^= 0x40;
    let out = util::replay(&written(trace, "byte.bin", &events));
    let place = out.stderr.split("at ipa 0x").nth(1).map(|a| u64::from_str_radix(a.split(':').next().unwrap(), 16).unwrap());
    (out.code, place)
}

/// The other side: the recording's end is right, and the replay's memory isn't. A byte that a call wrote is changed, and the copy is the judge of
/// whether there is anything to find at the end: `hello_dyn` writes over some of them later, and stumbles over others before it gets there. What
/// `bigread` reads stays until its end.
#[test]
fn what_differs_from_a_copy_differs_from_the_digests() {
    let length = |e: &Event| match e { Event::Syscall { writes, .. } => writes.iter().rev().map(|r| r.bytes.len()).find(|n| *n > 0).unwrap_or(0), _ => 0 };
    let mut found = 0;
    for (trace, bytes) in [(recorded(retrace_guest::HELLO_DYN, 0).1, 1), (util::record(retrace_guest::BIGREAD).1, 12)] {
        let (digests, copy) = (Reader::open(&trace).unwrap(), ending_in_a_copy(&trace));
        for i in (0..digests.len()).rev().filter(|i| length(&digests[*i]) > 0).take(12) {
            let n = length(&digests[i]);
            for at in (1..=bytes).map(|k| k * n / bytes - 1) {
                let (by_copy, by_digests) = (with_a_byte_changed(&trace, &copy, i, at), with_a_byte_changed(&trace, &digests, i, at));
                assert_eq!(by_digests.0, by_copy.0, "{}: event {i}, byte {at}", trace.display());
                match (by_copy.1, by_digests.1) {
                    // The copy names the byte, and the digests its page.
                    (Some(byte), Some(page)) => {
                        assert!((page..page + DIGEST_PAGE as u64).contains(&byte), "event {i}: {byte:#x} is not in the page at {page:#x}");
                        found += 1;
                    }
                    (None, None) => {}
                    other => panic!("{}: event {i}, byte {at}: {other:x?}", trace.display()),
                }
            }
        }
    }
    assert!(found >= 12, "only {found} of the changed bytes got as far as the comparison at the end");
}

/// Up to 0.7.0 a recording ended in a whole copy. Such a one is made here from a new one: the copy is what a replay ends with.
#[test]
fn a_recording_that_ends_in_a_copy_of_the_memory_still_replays() {
    for (guest, code) in ends() {
        let (rec, trace) = recorded(guest, code);
        let mut events = ending_in_a_copy(&trace);
        let last = events.len() - 1;
        for version in [0x18, 0x19] {
            let old = written(&trace, "old.bin", &events);
            let mut file = std::fs::read(&old).unwrap();
            file[3] = version;
            std::fs::write(&old, file).unwrap();
            let out = util::replay(&old);
            assert_eq!((out.code, out.stdout.as_slice()), (code, rec.stdout.as_slice()), "{guest}, {version:#x}: {}", out.stderr);
        }
        let Event::Snapshot { mem, .. } = &mut events[last] else { unreachable!() };
        let at = mem.len() / 2;
        mem[at].bytes[5] ^= 1;
        let want = format!("memory divergence at ipa {:#x}: replay=", mem[at].ipa + 5);
        let out = util::replay(&written(&trace, "old.bin", &events));
        assert!(out.code == 3 && out.stderr.contains(&want), "{guest}: {}", out.stderr);
    }
}

/// What it is for: the memory is the program's, and the recording doesn't grow with it.
#[test]
fn a_recording_is_far_smaller_than_the_memory_at_its_end() {
    let (_, trace) = recorded(retrace_guest::HELLO_DYN, 0);
    let events = Reader::open(&trace).unwrap();
    let Some(Event::FinalMemory { mem, .. }) = events.last() else { panic!("the final memory last") };
    let (memory, file) = (mem.iter().map(|d| d.len).sum::<u64>(), std::fs::metadata(&trace).unwrap().len());
    assert!(file * 4 < memory, "the recording has {file} bytes, and the memory {memory}");
}
