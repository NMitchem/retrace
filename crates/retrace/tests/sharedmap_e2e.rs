//! Shared file mappings tell the truth (`crates/retrace-box/src/shared.rs`). A recorded program reads through a mapping what the file holds after a write, and what
//! it stores through a mapping reaches the file. Each mode of `c/sharedmap_dyn.c` runs natively and under retrace, on a file of its own each; the output, the exit
//! status and the file's bytes must be equal, and two replays must print the same with the file gone. In 0.5.1 these recordings exited 0 with old bytes or lost stores.

mod util;

use std::path::{Path, PathBuf};

const PG: usize = 16384;

fn scratch(mode: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("retrace-sharedmap-{}-{mode}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("scratch dir");
    d
}

fn s(p: &Path) -> String { p.to_str().unwrap().to_string() }
fn out(b: &[u8]) -> String { String::from_utf8_lossy(b).into_owned() }

/// Native, then record, then two replays with the data file removed. Returns (native's output, its file) after the comparisons.
fn same_as_native(mode: &str) -> (String, Vec<u8>) {
    let d = scratch(mode);
    let (nfile, rfile, trace) = (d.join("native.bin"), d.join("record.bin"), d.join("t.bin"));
    let native = util::run_bounded(retrace_guest::SHAREDMAP_DYN, &[mode, &s(&nfile)], &[], 60);
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, mode, &s(&rfile)], &[], 120);
    assert_eq!(out(&rec.stdout), out(&native.stdout), "{mode}: record's output (stderr: {})", rec.stderr);
    assert_eq!(rec.code, native.code, "{mode}: record's exit (stderr: {})", rec.stderr);
    let (nb, rb) = (std::fs::read(&nfile).ok(), std::fs::read(&rfile).ok());
    assert_eq!(rb.as_ref().map(|b| b.len()), nb.as_ref().map(|b| b.len()), "{mode}: the file's length");
    if let (Some(n), Some(r)) = (&nb, &rb) {
        assert_eq!(n.iter().zip(r).position(|(a, b)| a != b), None, "{mode}: the first byte of the file that differs from native's");
    }
    let _ = std::fs::remove_file(&rfile);
    for turn in 1..3 {
        let rep = util::run_bounded(util::bin(), &["replay", &s(&trace)], &[], 120);
        assert_eq!(out(&rep.stdout), out(&native.stdout), "{mode}: replay {turn}'s output (stderr: {})", rep.stderr);
        assert_eq!(rep.code, rec.code, "{mode}: replay {turn}'s exit (stderr: {})", rep.stderr);
        assert!(!rfile.exists(), "{mode}: replay made the data file");
    }
    let _ = std::fs::remove_dir_all(&d);
    (out(&native.stdout), nb.unwrap_or_default())
}

/// The file changes and the mapping shows it. The expected output is asserted too, so a fixture that stopped testing anything fails.
fn reads(mode: &str, expect: &str) {
    let (out, _) = same_as_native(mode);
    assert_eq!(out, expect, "{mode}");
}

#[test] fn a_pwrite_shows_in_the_mapping() { reads("pwrite", "seen=XY\n"); }
#[test] fn a_write_on_another_descriptor_shows_in_the_mapping() { reads("write2", "seen=XY\n"); }
#[test] fn a_writev_shows_in_the_mapping() { reads("writev", "seen=XY\n"); }
#[test] fn a_pwritev_shows_in_the_mapping() { reads("pwritev", "seen=XY\n"); }
#[test] fn a_file_that_grew_shows_in_the_mapping() { reads("grow", "seen=XY\nold=aa\n"); }
#[test] fn ftruncate_shows_in_the_mapping() { reads("shrink", "kept=aa\ncut=00\nregrown=00\n"); }
#[test] fn truncate_by_path_shows_in_the_mapping() { reads("truncate", "kept=aa\ncut=00\nregrown=00\n"); }
#[test] fn o_trunc_shows_in_the_mapping() { reads("otrunc", "new=XY\ncut=00\n"); }
#[test] fn two_read_only_mappings_both_see_a_write() { reads("tworeaders", "first=XY\nsecond=XY\n"); }
#[test] fn a_write_to_another_file_changes_nothing() { reads("otherfile", "seen=aa\n"); }

/// The program stores and the file has it: `at` holds `want` in the file natively and, by `same_as_native`, under record.
fn stores(mode: &str, at: &[(usize, &str)]) {
    let (_, file) = same_as_native(mode);
    for &(at, want) in at {
        assert_eq!(out(&file[at..at + want.len()]), want, "{mode}: the file at {at}");
    }
}

#[test] fn stores_reach_the_file_at_exit() { stores("store_exit", &[(5, "XY"), (2 * PG + 5, "ZW")]); }
#[test] fn stores_reach_the_file_before_a_read() { stores("store_read", &[(5, "XY"), (100, "QR")]); }
#[test] fn stores_reach_the_file_at_msync() { stores("store_msync", &[(5, "XY")]); }
#[test] fn stores_reach_the_file_at_munmap() { stores("store_munmap", &[(5, "XY"), (2 * PG + 5, "ZW")]); }
#[test] fn stores_around_a_partial_munmap_reach_the_file() { stores("store_partial", &[(5, "XY"), (2 * PG + 100, "QR")]); }
#[test] fn stores_reach_a_private_mapping_made_later() { stores("store_private", &[(5, "XY")]); }
#[test] fn stores_reach_the_file_at_a_crash() { stores("store_crash", &[(5, "XY")]); }
#[test] fn stores_reach_the_file_at_an_abort() { stores("store_abort", &[(5, "XY")]); }
#[test] fn stores_reach_the_file_when_the_program_kills_itself() { stores("store_kill", &[(5, "XY")]); }
#[test] fn stores_reach_the_file_at_exec() { stores("store_exec", &[(5, "XY")]); }
// Above the size written at every syscall, only the end of the run writes these: one row for each way it ends.
#[test] fn a_large_mapping_is_written_at_exit() { stores("end_exit", &[(9 * PG + 5, "XY")]); }
#[test] fn a_large_mapping_is_written_at_exec() { stores("end_exec", &[(9 * PG + 5, "XY")]); }
#[test] fn a_large_mapping_is_written_at_a_crash() { stores("end_crash", &[(9 * PG + 5, "XY")]); }
#[test] fn a_large_mapping_is_written_at_an_abort() { stores("end_abort", &[(9 * PG + 5, "XY")]); }
#[test] fn a_large_mapping_is_written_when_the_program_kills_itself() { stores("end_kill", &[(9 * PG + 5, "XY")]); }
#[test] fn a_large_mapping_is_written_when_the_recording_ends_at_a_wall() {
    let file = walls_keeping("end_wall", "", "chroot");
    assert_eq!(out(&file[9 * PG + 5..9 * PG + 7]), "XY");
}
#[test] fn stores_through_a_mapping_made_writable_later_reach_the_file() { stores("mprotect", &[(5, "XY")]); }
#[test] fn a_store_past_the_end_of_the_file_stays_out_of_it() { stores("pasteof", &[(5, "XY")]); }
#[test] fn an_unlinked_mapped_file_is_no_trouble() { reads("store_unlink", "unlinked\n"); }

/// A case retrace cannot keep true ends the recording at one line naming it.
fn walls(mode: &str, before: &str, names: &str) { walls_keeping(mode, before, names); }

/// `walls`, returning the data file as the recording left it.
fn walls_keeping(mode: &str, before: &str, names: &str) -> Vec<u8> {
    let d = scratch(mode);
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, mode, &s(&file)], &[], 120);
    assert_eq!(out(&rec.stdout), before, "{mode}: {}", rec.stderr);
    assert_eq!(rec.code, Some(4), "{mode}: {}", rec.stderr);
    let lines: Vec<&str> = rec.stderr.lines().filter(|l| l.starts_with("retrace: unsupported:")).collect();
    assert_eq!(lines.len(), 1, "{mode}: {}", rec.stderr);
    assert!(lines[0].contains(names), "{mode}: {}", lines[0]);
    let left = std::fs::read(&file).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&d);
    left
}

#[test] fn a_child_that_leaves_the_file_alone_records() { stores("spawn_harmless", &[(5, "XY"), (200, "ZW")]); }
#[test] fn a_spawn_beside_more_mapping_than_retrace_compares_is_a_wall() { walls("spawn_big", "first=a\n", "posix_spawn while more than 16 MiB of writable shared file mappings are live"); }
#[test] fn a_child_beside_a_large_writable_mapping_records() { stores("spawn_rwbig", &[(5, "XY"), (200, "ZW")]); }
#[test] fn a_childs_store_through_its_own_large_mapping_is_read() { stores("big_child_store", &[(5, "P"), (100, "CH")]); }
// Another process writes the mapped file: the program reads its bytes, as natively, and both writers' bytes are on disk. The bytes are the writes of the call at which
// they were seen.
#[test] fn a_childs_write_is_read_through_the_mapping() { stores("spawn_writes", &[(5, "XY"), (100, "CH"), (200, "ZW")]); }
#[test] fn a_running_processs_write_is_read_through_the_mapping() { stores("outside_writes", &[(5, "XY"), (100, "CH")]); }
#[test] fn another_processs_write_is_seen_at_flock() { stores("sync_flock", &[(100, "CH")]); }
#[test] fn another_processs_write_is_seen_at_poll() { stores("sync_poll", &[(100, "CH")]); }
#[test] fn another_processs_write_is_seen_at_kevent() { stores("sync_kevent", &[(100, "CH")]); }
#[test] fn a_write_announced_over_a_socket_is_read_straight_after_recv() { reads("told_then_reads", "seen=CH\n"); }
#[test] fn a_write_announced_over_a_socket_is_read_after_a_waitall_recv() { reads("told_waitall", "seen=CH\n"); }
#[test] fn a_write_announced_over_a_socket_is_read_after_a_lock() { reads("told_then_locks", "seen=CH\n"); }
#[test] fn a_write_announced_over_a_socket_is_read_after_poll_and_a_lock() { reads("told_poll_locks", "seen=CH\n"); }
#[test] fn a_read_straight_after_a_woken_poll_sees_the_write() { reads("told_poll", "seen=CH\n"); }
#[test] fn a_program_that_waits_for_the_write_in_memory_alone_sees_it() { reads("polls_memory", "waiting\nseen\n"); }
#[test] fn a_worker_that_sleeps_while_main_joins_sees_the_write() { reads("worker_sleeps", "seen=N.\n"); }

// What another process wrote is an event of its own, so no call's recorded writes hold it, whatever the call: here the write is pending at each call in turn, and at
// a stretch of page faults with no call in it.
#[test]
fn a_change_pending_at_any_call_is_read_after_it() {
    let d = scratch("every_call-trace");
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    reads("every_call", "getppid=A\ngetentropy=B\nfstat=C\nreadlink=D\ngetcwd=E\nread=F\nreadv=G\npreadv=H\npwritev=I\npreadv-errno=J err\nreadv-errno=K err\n\
        pwritev-errno=L err\nwritev-errno=M err\nw\nwritev-console=N\nx\nwrite-console=O\nclose=P\nmmap=Q\nsigprocmask=R\npoll=S\nselect=T\nkevent=U\nnanosleep=V\n\
        gettimeofday=W\nflock=X\nsched_yield=Y\nposix_spawn=Z\nfaults=[\n");
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "every_call", &s(&file)], &[], 120);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    let events = retrace_trace::Reader::open(&trace).expect("the recording");
    let spawned: Vec<usize> = events.iter().filter_map(|e| match e {
        retrace_trace::Event::Syscall { num, writes, .. } if *num == 244 => Some(writes.iter().map(|w| w.bytes.len()).sum()),
        _ => None,
    }).collect();
    assert_eq!(spawned, [4, 4], "posix_spawn writes the child's pid and nothing else");
    assert!(events.iter().filter(|e| matches!(e, retrace_trace::Event::OutsideWrite(_))).count() >= 27, "one outside write for each change");
    let _ = std::fs::remove_dir_all(&d);
}

// A recording whose outside write was taken out, moved or given to another thread does not replay as if nothing had happened.
#[test]
fn a_tampered_outside_write_is_not_replayed() {
    use retrace_trace::{Event, Reader, Writer};
    let d = scratch("tamper");
    let (file, trace, altered) = (d.join("record.bin"), d.join("t.bin"), d.join("a.bin"));
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "spawn_writes", &s(&file)], &[], 120);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    let events = Reader::open(&trace).expect("the recording");
    let at = events.iter().position(|e| matches!(e, Event::OutsideWrite(_))).expect("an outside write");
    let replay = |events: &[Event]| {
        let mut w = Writer::create_with_host(&altered, &Reader::host(&trace).unwrap().expect("host")).expect("create");
        for e in events { w.append(e).expect("append"); }
        drop(w);
        util::run_bounded(util::bin(), &["replay", &s(&altered)], &[], 120)
    };
    let control = replay(&events);
    assert_eq!((control.code, out(&control.stdout)), (Some(0), out(&rec.stdout)), "the control: {}", control.stderr);
    let mut removed = events.clone();
    removed.remove(at);
    let mut moved = events.clone();
    moved.swap(at, at + 1);
    let mut retagged = events.clone();
    if let Event::OutsideWrite(w) = &mut retagged[at] { w.thread += 1; }
    for (name, events, says) in [("removed", removed, ""), ("moved", moved, "it was moved"), ("retagged", retagged, "the outside write after event")] {
        let got = replay(&events);
        assert!(got.code != Some(0), "{name}: replay accepted it: {}", out(&got.stdout));
        assert!(got.stderr.contains(says), "{name}: {}", got.stderr);
    }
    let _ = std::fs::remove_dir_all(&d);
}

// A process that is no child of the program sets a mapped flag a second after the program starts to wait for it, between sleeps, with a budget of 5 s. Natively it is
// seen; a recording whose sleeps took no time would run the budget out first.
#[test]
fn flag_from_outside() {
    use std::io::{BufRead, Read};
    use std::os::unix::fs::FileExt;
    use std::process::{Command, Stdio};
    let d = scratch("flag");
    let trace = d.join("t.bin");
    let waiting = |mut c: Command, file: &Path| -> (Option<i32>, String) {
        let mut child = c.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("spawn");
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap());
        let mut got = String::new();
        lines.read_line(&mut got).expect("the program's first line");
        std::thread::sleep(std::time::Duration::from_secs(1));
        std::fs::OpenOptions::new().write(true).open(file).and_then(|f| f.write_all_at(b"C", 100)).expect("set the flag");
        lines.read_to_string(&mut got).expect("the rest");
        (child.wait().expect("wait").code(), got)
    };
    let (nfile, rfile) = (d.join("native.bin"), d.join("record.bin"));
    let mut native = Command::new(retrace_guest::SHAREDMAP_DYN);
    native.args(["flag_from_outside", &s(&nfile)]);
    let native = waiting(native, &nfile);
    assert_eq!(native, (Some(0), "waiting\nseen\n".to_string()));
    let mut record = Command::new(util::bin());
    record.args(["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "flag_from_outside", &s(&rfile)]);
    assert_eq!(waiting(record, &rfile), native, "record");
    std::fs::remove_file(&rfile).unwrap();
    let rep = util::run_bounded(util::bin(), &["replay", &s(&trace)], &[], 120);
    assert_eq!((rep.code, out(&rep.stdout)), native, "replay: {}", rep.stderr);
    let _ = std::fs::remove_dir_all(&d);
}

// The bytes an outside write replaces are part of it: an earlier one taken out, emptied or altered is caught by the next, though the program never reads the byte.
#[test]
fn a_lost_outside_write_is_caught_by_the_next() {
    use retrace_trace::{Event, Reader, Writer};
    let d = scratch("lost");
    let (file, trace, altered) = (d.join("record.bin"), d.join("t.bin"), d.join("a.bin"));
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "steps", &s(&file)], &[], 120);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    let events = Reader::open(&trace).expect("the recording");
    let at: Vec<usize> = events.iter().enumerate().filter(|(_, e)| matches!(e, Event::OutsideWrite(_))).map(|(i, _)| i).collect();
    assert_eq!(at.len(), 3, "one outside write for each change");
    let changed = |i: usize, how: fn(&mut retrace_trace::OutsideWrite)| {
        let mut e = events.clone();
        if let Event::OutsideWrite(w) = &mut e[at[i]] { how(w); }
        e
    };
    let removed = |i: usize| { let mut e = events.clone(); e.remove(at[i]); e };
    let cases = [("removed first", removed(0)), ("removed middle", removed(1)),
        ("emptied first", changed(0, |w| { w.writes.clear(); w.replaced.clear(); })), ("emptied middle", changed(1, |w| { w.writes.clear(); w.replaced.clear(); })),
        ("altered first", changed(0, |w| w.writes[0].bytes[0] ^= 1)), ("altered middle", changed(1, |w| w.writes[0].bytes[0] ^= 1))];
    for (name, events) in cases {
        let mut w = Writer::create_with_host(&altered, &Reader::host(&trace).unwrap().expect("host")).expect("create");
        for e in &events { w.append(e).expect("append"); }
        drop(w);
        let got = util::run_bounded(util::bin(), &["replay", &s(&altered)], &[], 120);
        assert!(got.code != Some(0) && got.stderr.contains("the bytes it replaces"), "{name}: {:?} {}", got.code, got.stderr);
    }
    let _ = std::fs::remove_dir_all(&d);
}

// A 0x0018 recording is a 0x0019 one without outside writes, so it still replays.
#[test]
fn a_recording_of_the_format_before_still_replays() {
    let d = scratch("v18");
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "pwrite", &s(&file)], &[], 120);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    let mut bytes = std::fs::read(&trace).unwrap();
    assert_eq!(bytes[..4], *b"RT\x00\x19");
    bytes[3] = 0x18;
    std::fs::write(&trace, bytes).unwrap();
    let rep = util::run_bounded(util::bin(), &["replay", &s(&trace)], &[], 120);
    assert_eq!((rep.code, out(&rep.stdout)), (Some(0), out(&rec.stdout)), "{}", rep.stderr);
    let _ = std::fs::remove_dir_all(&d);
}

// Two processes change the same bytes, or one reads what the other wrote while it slept: a wall, and the other process's bytes stay on disk.
fn clash(mode: &str, names: &str, at_5: &str) {
    let file = walls_keeping(mode, "", names);
    assert_eq!(out(&file[5..6]), at_5, "{mode}: the file");
}
// Read after the sleep, and stored after that: nothing was changed by both at once, so both writers' work is there, as natively.
#[test] fn two_adds_around_a_sleep_are_both_kept() { stores("sleep_inc", &[]); }
#[test] fn two_adds_around_a_timed_condition_wait_are_both_kept() { stores("cond_inc", &[]); }
#[test] fn an_exit_status_read_after_a_sleep_is_natives() { same_as_native("sleep_exit"); }
#[test] fn a_line_read_after_a_sleep_is_natives() { same_as_native("sleep_print"); }
#[test] fn a_hand_over_with_sleeps_is_natives() { same_as_native("handover"); }
#[test] fn a_store_over_another_processs_byte_is_a_wall() { clash("spin_same", "where this program had stored", "N"); }
#[test] fn another_write_to_a_large_mapping_after_a_store_stays() { stores("big_over", &[(5, "N")]); }
#[test] fn a_process_told_to_read_a_large_mapping_reads_the_store() { reads("tell_reader", "reader=P.\n"); }
#[test] fn a_file_another_process_grew_is_read() { reads("grow_read", "read=NN\n"); }
#[test] fn a_store_into_the_grown_part_reaches_the_file() { reads("grow_store", "read=PP\n"); }
#[test] fn a_punched_hole_shows_in_a_small_mapping() { reads("punch_small", "seen=00\n"); }
#[test] fn a_punched_hole_shows_in_a_large_mapping() { reads("punch_big", "seen=00\n"); }
#[test] fn a_mapping_grown_by_mapping_again_records() { stores("remap", &[(5, "N"), (PG + 5, "M")]); }
#[test] fn an_unmapped_overlap_is_no_clash() { reads("false_clash", "seen=Pa\n"); }
#[test] fn a_second_store_into_one_shared_memory_object_is_a_wall() { walls("shm_two", "", "two of its shared mappings hold"); }
#[test] fn a_childs_store_into_shared_memory_is_read() { reads("shm_child", "seen=N.\n"); }

/// Standard output is the mapped file: what the program prints is in its mapping, as natively.
#[test]
fn a_print_to_the_mapped_file_shows_in_the_mapping() {
    let d = scratch("stdout-mapped");
    let trace = d.join("t.bin");
    let run = |file: &Path, args: &[&str], prog: &str| {
        std::fs::write(file, vec![b'a'; PG]).expect("data file");
        let out_file = std::fs::OpenOptions::new().write(true).open(file).expect("open");
        let done = std::process::Command::new(prog).args(args).env_clear().stdout(out_file).output().expect("run");
        (done.status.code(), out(&done.stderr))
    };
    let (n, r) = (d.join("native.bin"), d.join("record.bin"));
    let native = run(&n, &["stdout_mapped", &s(&n)], retrace_guest::SHAREDMAP_DYN);
    let rec = run(&r, &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "stdout_mapped", &s(&r)], util::bin());
    assert_eq!(native, (Some(0), "seen=N\n".to_string()));
    assert_eq!(rec.0, Some(0), "{}", rec.1);
    assert!(rec.1.lines().any(|l| l == "seen=N"), "{}", rec.1);
    assert_eq!(std::fs::read(&r).unwrap(), std::fs::read(&n).unwrap());
    let rep = util::run_bounded(util::bin(), &["replay", &s(&trace)], &[], 120);
    assert_eq!(rep.code, Some(0), "{}", rep.stderr);
    let _ = std::fs::remove_dir_all(&d);
}

/// Ctrl-C reaches the child even where this test was started with SIGINT ignored (a script's `&`), which a child inherits: without this the rows that send it would
/// wait for ever.
fn interruptible(c: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::unix::process::CommandExt;
    // SAFETY: `signal` is async-signal-safe, and this runs in the child between fork and exec.
    unsafe { c.pre_exec(|| { libc::signal(libc::SIGINT, libc::SIG_DFL); Ok(()) }) }
}

/// A server stopped with Ctrl-C has what it answered for in its file, though the mapping is too large to be written at every call.
#[test]
fn a_server_stopped_by_an_interrupt_has_its_store_on_disk() {
    use std::io::{BufRead, Read, Write};
    let d = scratch("server");
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let mut child = interruptible(&mut std::process::Command::new(util::bin())).args(["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "server", &s(&file)])
        .env_clear().stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().expect("record");
    let mut port = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut port).expect("the port");
    let mut conn = std::net::TcpStream::connect(("127.0.0.1", port.trim().parse::<u16>().expect("a port"))).expect("connect");
    conn.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    conn.write_all(b"k").expect("send");
    let mut ok = [0u8; 3];
    conn.read_exact(&mut ok).expect("the answer");
    // SAFETY: a signal to the child this test started.
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    child.wait().expect("wait");
    assert_eq!(out(&std::fs::read(&file).expect("the data file")[5..6]), "k");
    let _ = std::fs::remove_dir_all(&d);
}
#[test] fn a_store_into_a_part_two_mappings_share_is_a_wall() { walls("tworiters", "first=a\n", "two of its shared mappings hold"); }

/// The bytes a mapping took from the file are the call's writes, so the debugger names the call, going backwards from the end.
#[test]
fn last_write_names_the_pwrite_that_changed_a_mapped_byte() {
    let d = scratch("where");
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "where", &s(&file)], &[], 120);
    let stdout = out(&rec.stdout);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    let at = stdout.lines().find_map(|l| l.strip_prefix("at=")).unwrap_or_else(|| panic!("{stdout}"));
    let (code, text, err) = util::debug_bounded(&s(&trace), &format!("continue; last-write {at}"), 120);
    assert_eq!(code, Some(0), "{err}");
    assert!(text.contains(&format!("last write to {at}: syscall pwrite (154)")), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Where Homebrew's SQLite is, the fixture built against it into `d`; None, and a line saying so, where it is not.
fn sqlite_fixture(d: &Path, test: &str) -> Option<PathBuf> {
    let lib = Path::new("/opt/homebrew/opt/sqlite/lib/libsqlite3.a");
    if !lib.exists() {
        util::announce(&format!("SKIPPED {test}: no /opt/homebrew/opt/sqlite. This gate did NOT run."));
        return None;
    }
    let bin = d.join("sq");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../retrace-guest/c/sharedmap_sqlite.c");
    let built = std::process::Command::new("clang").args(["-g", "-o"]).arg(&bin).arg(&src).arg("-I/opt/homebrew/opt/sqlite/include").arg(lib)
        .status().expect("clang");
    assert!(built.success(), "sharedmap_sqlite did not build");
    Some(bin)
}

/// SQLite's own use of shared mappings: the WAL index, and the database itself under `mmap_size`.
#[test]
fn homebrew_sqlite_reads_what_it_wrote_through_its_mappings() {
    let d = scratch("sqlite");
    let Some(bin) = sqlite_fixture(&d, "homebrew_sqlite_reads_what_it_wrote_through_its_mappings") else { return };
    for args in [&["delete", "100", "mm"][..], &["deletetwo", "100", "mm"], &["wal", "100", "mm"], &["waltwo", "100"], &["walnockpt", "3000"], &["child_true", "0"], &["child_insert", "0"], &["child_read", "0"], &["child_read2", "0"], &["rollback_big", "0"]] {
        let (n, r) = (d.join(format!("n-{}", args.concat())), d.join(format!("r-{}", args.concat())));
        let trace = d.join("t.bin");
        for dir in [&n, &r] { std::fs::create_dir_all(dir).expect("run dir"); }
        let native = util::run_bounded_in(&n, &s(&bin), args, &[], 120);
        let mut argv = vec!["record", "-o", trace.to_str().unwrap(), bin.to_str().unwrap()];
        argv.extend_from_slice(args);
        let rec = util::run_in(&r, &argv, &[], 240);
        assert_eq!((rec.code, out(&rec.stdout)), (native.code, out(&native.stdout)), "{args:?}: {}", rec.stderr);
        assert!(!out(&rec.stdout).contains("ERR"), "{args:?}: {}", out(&rec.stdout));
        // The WAL holds random salts, so the files are compared by what they hold: each is read back natively.
        let again = |dir: &Path| out(&util::run_bounded_in(dir, "/opt/homebrew/opt/sqlite/bin/sqlite3",
            &["t.db", "select count(*), sum(length(v)) from t; pragma integrity_check"], &[], 60).stdout);
        assert_eq!(again(&r), again(&n), "{args:?}: the database on disk");
        let rep = util::run_bounded(util::bin(), &["replay", &s(&trace)], &[], 240);
        assert_eq!(out(&rep.stdout), out(&native.stdout), "{args:?}: replay {}", rep.stderr);
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Two programs, neither the other's child, write one SQLite database: `p` recorded, `q` native. Every insert either reported as successful is in the database, the database
/// is sound, and the replay prints the same. `big` has a -shm above the size compared at every call, `five` is SQLite with everything at its default.
fn two_writers(form: &str, test: &str) {
    const N: &str = "500";
    let d = scratch(&format!("two-{form}"));
    let Some(bin) = sqlite_fixture(&d, test) else { return };
    let trace = d.join("t.bin");
    let mut q = std::process::Command::new(&bin).args(["two_q", N]).current_dir(&d).stdout(std::process::Stdio::piped()).spawn().expect("the other writer");
    let rec = util::run_in(&d, &["record", "-o", trace.to_str().unwrap(), bin.to_str().unwrap(), "two_p", N, form], &[], 300);
    if rec.code != Some(0) { let _ = q.kill(); }
    let other = q.wait_with_output().expect("the other writer");
    assert_eq!((rec.code, out(&rec.stdout)), (Some(0), "done\n".to_string()), "{}", rec.stderr);
    assert_eq!((other.status.code(), out(&other.stdout)), (Some(0), "done\n".to_string()));
    let has = util::run_bounded_in(&d, "/opt/homebrew/opt/sqlite/bin/sqlite3", &["t.db", "select who, count(distinct n) from t group by who; pragma integrity_check"], &[], 60);
    assert_eq!(out(&has.stdout), format!("p|{N}\nq|{N}\nok\n"), "what is in the database");
    let rep = util::run_bounded(util::bin(), &["replay", &s(&trace)], &[], 300);
    assert_eq!((rep.code, out(&rep.stdout)), (Some(0), "done\n".to_string()), "{}", rep.stderr);
    let _ = std::fs::remove_dir_all(&d);
}
#[test] fn two_programs_write_one_database_with_a_large_wal_index() { two_writers("big", "two_programs_write_one_database_with_a_large_wal_index"); }
#[test] fn two_programs_write_one_database_at_its_defaults() { two_writers("five", "two_programs_write_one_database_at_its_defaults"); }

// Another process is told that bytes are there by a lock given up: they are in the file by then.
#[test]
fn a_store_is_in_the_file_when_the_lock_is_given_up() {
    let d = scratch("unlock");
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let mut reader = std::process::Command::new(retrace_guest::SHAREDMAP_DYN).args(["reader_beside", &s(&file)]).spawn().expect("the reader");
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "unlock_big", &s(&file)], &[], 120);
    if rec.code != Some(0) { let _ = reader.kill(); }
    let _ = reader.wait();
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    assert_eq!(std::fs::read_to_string(d.join("record.bin.ans")).unwrap(), "NNNNNNNNNNN", "what the other program read after each look");
    let _ = std::fs::remove_dir_all(&d);
}

/// A program of its own reads, with no lock, what the recorded one stores: `writer`'s stores, looked at by `reader`, which counts the states that no store made.
fn read_without_a_lock(writer: &str, reader: &str) {
    assert_eq!(seen_without_a_lock(writer, reader), "0", "{writer}: how often the other program saw what was never stored");
}

fn seen_without_a_lock(writer: &str, reader: &str) -> String {
    let d = scratch(writer);
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let mut beside = std::process::Command::new(retrace_guest::SHAREDMAP_DYN).args([reader, &s(&file)]).spawn().expect("the reader");
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, writer, &s(&file)], &[], 120);
    if rec.code != Some(0) { let _ = beside.kill(); }
    let _ = beside.wait();
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    let seen = std::fs::read_to_string(d.join("record.bin.ans")).unwrap();
    let _ = std::fs::remove_dir_all(&d);
    seen
}
#[test] fn another_program_never_sees_half_a_64_bit_number() { read_without_a_lock("counter", "reader_counter"); }
#[test] fn another_program_never_sees_a_count_before_its_entry() { read_without_a_lock("header", "reader_header"); }
#[test] fn the_same_with_both_on_one_page() { read_without_a_lock("up", "reader_up"); }
// A limit (docs/limits.md), pinned: which store came first is not known, and they go out from the end of the file to its start, so a count that lies behind its entries is
// seen before them. If this stops failing, the sentence there is out of date.
#[test] fn a_count_behind_its_entries_can_be_seen_first() { assert_ne!(seen_without_a_lock("down", "reader_down"), "0"); }

// The other way round: the recorded program reads, with no lock, a flag another program stores behind its number.
fn reads_flag(writer: &str, reader: &str) {
    let d = scratch(reader);
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let mut beside = std::process::Command::new(retrace_guest::SHAREDMAP_DYN).args([writer, &s(&file)]).spawn().expect("the writer");
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, reader, &s(&file)], &[], 120);
    if rec.code != Some(0) { let _ = beside.kill(); }
    let _ = beside.wait();
    assert_eq!((rec.code, out(&rec.stdout)), (Some(0), "older 0\n".to_string()), "{}", rec.stderr);
    let rep = util::run_bounded(util::bin(), &["replay", &s(&trace)], &[], 120);
    assert_eq!((rep.code, out(&rep.stdout)), (Some(0), "older 0\n".to_string()), "{}", rep.stderr);
    let _ = std::fs::remove_dir_all(&d);
}

#[test] fn a_number_is_never_older_than_the_flag_read_before_it() { reads_flag("writer_flag", "reads_flag"); }
#[test] fn the_same_in_a_shared_memory_object() { reads_flag("writer_flag_shm", "reads_flag_shm"); }

/// Records `mode`, and once it has said "ready" runs `then` beside it. Returns the program's output after that line.
fn beside_when_ready(mode: &str, d: &Path, then: impl FnOnce(&Path)) -> (Option<i32>, String) {
    use std::io::{BufRead, Read};
    use std::process::{Command, Stdio};
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let mut child = Command::new(util::bin()).args(["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, mode, &s(&file)])
        .stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("record");
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut got = String::new();
    lines.read_line(&mut got).expect("the program's first line");
    assert_eq!(got, "ready\n", "{mode}");
    then(&file);
    let mut rest = String::new();
    lines.read_to_string(&mut rest).expect("the rest");
    (child.wait().expect("wait").code(), rest)
}

// A name taken away tells another program that the bytes are there: they are in the file by then.
#[test]
fn a_store_is_in_the_file_when_a_name_is_removed() {
    let d = scratch("unlink-tells");
    let (code, _) = beside_when_ready("tell_unlink", &d, |file| {
        let side = PathBuf::from(format!("{}.side", s(file)));
        for _ in 0..2000 { if !side.exists() { break; } std::thread::sleep(std::time::Duration::from_millis(10)); }
        assert_eq!(std::fs::read(file).expect("the file")[5], b'N', "what the other program reads when the name is gone");
    });
    assert_eq!(code, Some(0));
    let _ = std::fs::remove_dir_all(&d);
}

/// Another program stores under a lock; this one takes a lock and reads.
fn reads_after_a_lock(mode: &str) {
    let d = scratch(mode);
    let got = beside_when_ready(mode, &d, |file| {
        // Not at once: the file the program has just made is compared until its time is 10 ms old, which would take the store in by itself.
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(std::process::Command::new(retrace_guest::SHAREDMAP_DYN).args(["store_locked", &s(file)]).status().expect("the writer").success());
    });
    assert_eq!(got, (Some(0), "seen=N\n".to_string()), "{mode}");
    let _ = std::fs::remove_dir_all(&d);
}
#[test] fn a_read_only_mapping_sees_what_was_stored_under_a_lock() { reads_after_a_lock("take_flock"); }
#[test] fn a_lock_file_taken_shows_what_was_stored() { reads_after_a_lock("take_excl"); }
#[test] fn a_childs_store_is_seen_beside_a_large_file_of_the_systems() { reads("ro_beside_system_file", "before a\nafter N\n"); }

// Another program takes half of a number that the recorded one counts in: a wall, and nothing of the number after it goes out.
#[test]
fn a_number_half_taken_by_another_program_is_never_mixed() {
    let d = scratch("half");
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let beside = std::process::Command::new(retrace_guest::SHAREDMAP_DYN).args(["takes_a_half", &s(&file)]).stdout(std::process::Stdio::piped()).spawn().expect("the other");
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "half", &s(&file)], &[], 120);
    let other = beside.wait_with_output().expect("the other");
    assert_eq!(rec.code, Some(4), "{}", rec.stderr);
    assert!(rec.stderr.contains("where this program had stored"), "{}", rec.stderr);
    assert_eq!(out(&other.stdout), "kept\n", "the number the other program holds");
    let _ = std::fs::remove_dir_all(&d);
}

#[test] fn neighbouring_numbers_of_two_processes_are_both_kept() { reads("slots", "child 0, own kept\n"); }
#[test] fn a_childs_store_under_a_large_read_only_mapping_is_read() { reads("ro_big_old", "before a\nafter N\n"); }
#[test] fn a_living_childs_store_under_a_large_read_only_mapping_is_read() { reads("ro_big_old_live", "before a\nwhile it lives N\nafter N\n"); }
#[test] fn a_punched_hole_leaves_the_programs_own_store() { reads("punch_own", "N 0\n"); }

/// Another process's bytes are writes of the call at which they were seen, and that call did not write them: the debugger says so.
#[test]
fn last_write_says_another_program_wrote_the_byte() {
    let d = scratch("where-child");
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "where_child", &s(&file)], &[], 120);
    let stdout = out(&rec.stdout);
    assert_eq!(rec.code, Some(0), "{}", rec.stderr);
    let at = stdout.lines().find_map(|l| l.strip_prefix("at=")).unwrap_or_else(|| panic!("{stdout}"));
    let (code, text, err) = util::debug_bounded(&s(&trace), &format!("continue; last-write {at}"), 120);
    assert_eq!(code, Some(0), "{err}");
    assert!(text.contains(&format!("last write to {at}: another program changed the file, seen after wait4 (7)")), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}

/// Records `mode` with `args`, standard input a pipe, and reads the program's "ready" line. Returns the recorder, the rest of its output, and the data file.
fn started(mode: &str, d: &Path, args: &[&str]) -> (std::process::Child, std::io::BufReader<std::process::ChildStdout>, PathBuf) { started_with(mode, d, args, |_| {}) }

/// `started`, with `prepare` run on the recorder's command before it is spawned.
fn started_with(mode: &str, d: &Path, args: &[&str], prepare: impl FnOnce(&mut std::process::Command))
    -> (std::process::Child, std::io::BufReader<std::process::ChildStdout>, PathBuf) {
    use std::io::BufRead;
    use std::process::Stdio;
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let mut command = std::process::Command::new(util::bin());
    interruptible(&mut command).args(["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, mode, &s(&file)]).args(args)
        .env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    prepare(&mut command);
    let mut child = command.spawn().expect("record");
    let mut lines = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut got = String::new();
    lines.read_line(&mut got).expect("the program's first line");
    assert_eq!(got, "ready\n", "{mode} {args:?}");
    (child, lines, file)
}

/// Looks until the file holds the program's store; the recorder must still be running then, or the end of the run could be what put it there.
fn stored_while_running(child: &mut std::process::Child, file: &Path, when: &str) {
    use std::os::unix::fs::FileExt;
    let data = std::fs::File::open(file).expect("the data file");
    let byte_5 = || { let mut b = [0u8]; data.read_exact_at(&mut b, 5).expect("the data file"); b[0] };
    // About 4 s: well before the end of the program's wait, so that its end cannot be what put the byte there.
    for _ in 0..800 {
        if byte_5() == b'N' || child.try_wait().expect("wait").is_some() { break; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let (byte, running) = (byte_5(), child.try_wait().expect("wait").is_none());
    if !(byte == b'N' && running) { let _ = child.kill(); }
    assert_eq!((byte as char, running), ('N', true), "{when}: the file's byte, and whether the program still ran");
}

/// The recorder ends on its own, its output ends "done", and the recording replays.
fn ends_and_replays(mut child: std::process::Child, mut lines: std::io::BufReader<std::process::ChildStdout>, d: &Path, when: &str) {
    use std::io::Read;
    let mut rest = String::new();
    lines.read_to_string(&mut rest).expect("the rest");
    assert_eq!((child.wait().expect("wait").code(), rest.as_str()), (Some(0), "done\n"), "{when}");
    let rep = util::run_bounded(util::bin(), &["replay", &s(&d.join("t.bin"))], &[], 120);
    assert_eq!((rep.code, out(&rep.stdout)), (Some(0), "ready\ndone\n".to_string()), "{when}: {}", rep.stderr);
}

// A wait can be long, and another program may be waiting for what was stored before it.
#[test]
fn a_store_is_in_the_file_while_the_program_sleeps() {
    let d = scratch("wait-sleep");
    let (mut child, lines, file) = started("wait_sleep", &d, &[]);
    stored_while_running(&mut child, &file, "sleep");
    ends_and_replays(child, lines, &d, "sleep");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_store_is_in_the_file_while_the_program_waits_for_input() {
    use std::io::Write;
    let d = scratch("wait-stdin");
    let (mut child, lines, file) = started("wait_stdin", &d, &[]);
    let mut input = child.stdin.take().unwrap();
    stored_while_running(&mut child, &file, "a read of an empty pipe");
    input.write_all(b"x").expect("the input");
    ends_and_replays(child, lines, &d, "stdin");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_store_is_in_the_file_while_a_timer_nobody_takes_goes_off() {
    for signal in ["ignored", "masked"] {
        let d = scratch(&format!("wait-timer-{signal}"));
        let (mut child, lines, file) = started("wait_timer", &d, &[signal]);
        stored_while_running(&mut child, &file, signal);
        ends_and_replays(child, lines, &d, signal);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn a_store_is_in_the_file_while_the_program_waits_for_a_grandchild() {
    for call in ["poll", "select"] {
        let d = scratch(&format!("wait-grand-{call}"));
        let (mut child, lines, file) = started("wait_grand", &d, &[call]);
        stored_while_running(&mut child, &file, call);
        ends_and_replays(child, lines, &d, call);
        let _ = std::fs::remove_dir_all(&d);
    }
}

// `/dev/tty` opened by name, as a password prompt does: the host's `poll` can't say of it whether there is something to read. The recorder gets a terminal of its own.
#[test]
fn a_store_is_in_the_file_while_the_program_waits_at_a_terminal() {
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    let d = scratch("wait-tty");
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: `openpty` writes the two descriptors; no name, settings or size are passed.
    let made = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
    assert_eq!(made, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: both are open and nothing else owns them.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    for fd in [&master, &slave] {
        // SAFETY: an open descriptor.
        unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    let terminal = slave.as_raw_fd();
    let (mut child, lines, file) = started_with("wait_tty", &d, &[], |c| {
        // SAFETY: `setsid` and `ioctl` are async-signal-safe, and this runs in the child between fork and exec.
        unsafe {
            c.pre_exec(move || {
                if libc::setsid() < 0 || libc::ioctl(terminal, libc::TIOCSCTTY.into(), 0) != 0 { return Err(std::io::Error::last_os_error()); }
                Ok(())
            })
        };
    });
    // What the terminal echoes is read, or the program could not close it.
    let mut master = std::fs::File::from(master);
    let mut echoed = master.try_clone().expect("the terminal");
    std::thread::spawn(move || { let mut b = [0u8; 64]; while echoed.read(&mut b).is_ok_and(|n| n > 0) {} });
    stored_while_running(&mut child, &file, "a read of /dev/tty");
    master.write_all(b"x\n").expect("type a line");
    ends_and_replays(child, lines, &d, "tty");
    drop(slave);
    let _ = std::fs::remove_dir_all(&d);
}

// The other reads that wait in the host: a `recv` on a socket the program was given as standard input (node starts its children so), one that wants all of its bytes
// with some already there, and a raw terminal that waits for a pause after the bytes.
#[test]
fn a_store_is_in_the_file_while_the_program_waits_to_receive() {
    use std::io::Write;
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::net::UnixStream;
    use std::process::Stdio;
    for mode in ["wait_recv", "wait_waitall", "wait_raw"] {
        let d = scratch(mode);
        let (mut ours, theirs): (Box<dyn Write>, OwnedFd) = if mode == "wait_raw" {
            let (mut master, mut slave) = (-1, -1);
            // SAFETY: `openpty` writes the two descriptors; no name, settings or size are passed.
            let made = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
            assert_eq!(made, 0, "openpty: {}", std::io::Error::last_os_error());
            // SAFETY: both are open and nothing else owns them; the master must not stay open in the recorder.
            unsafe {
                libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
                (Box::new(std::fs::File::from_raw_fd(master)), OwnedFd::from_raw_fd(slave))
            }
        } else {
            let (a, b) = UnixStream::pair().expect("a socket pair");
            (Box::new(a), OwnedFd::from(b))
        };
        let (mut child, lines, file) = started_with(mode, &d, &[], |c| { c.stdin(Stdio::from(theirs)); });
        // Some of what `wait_waitall` and `wait_raw` wait for is there already.
        if mode != "wait_recv" { ours.write_all(b"a").expect("the first byte"); }
        stored_while_running(&mut child, &file, mode);
        if mode != "wait_raw" { ours.write_all(b"b").expect("the last byte"); }
        ends_and_replays(child, lines, &d, mode);
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[test]
fn a_store_made_before_a_wait_survives_an_interrupt() {
    let d = scratch("wait-interrupt");
    let (mut child, _lines, file) = started("wait_sleep", &d, &[]);
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(child.try_wait().expect("wait").is_none(), "the program ended before the interrupt");
    // SAFETY: a signal to the child this test started.
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    child.wait().expect("wait");
    assert_eq!(std::fs::read(&file).expect("the data file")[5] as char, 'N');
    let _ = std::fs::remove_dir_all(&d);
}

// What tells another program that the bytes are there, without a write to a file or a message: each row waits for that sign and then looks at the file.
#[test]
fn a_store_is_in_the_file_at_each_sign_to_another_program() {
    use std::sync::mpsc::channel;
    use std::time::Duration;
    let shm = std::ffi::CString::new(format!("/rtsm-{}", std::process::id())).unwrap();
    let mut late = Vec::new();
    for how in ["ftruncate", "connect", "shutdown", "fifo", "shm_open"] {
        let d = scratch(&format!("sign-{how}"));
        let side = d.join(format!("record.bin.{how}"));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("listen");
        let port = listener.local_addr().unwrap().port().to_string();
        // SAFETY: the name is NUL-terminated.
        unsafe { libc::shm_unlink(shm.as_ptr()) };
        if how == "fifo" { assert!(std::process::Command::new("mkfifo").arg(&side).status().expect("mkfifo").success()); }
        let arg = if how == "shm_open" { shm.to_str().unwrap() } else { &port };
        let (mut child, lines, file) = started("sign", &d, &[how, arg]);
        // The sign that is waited for in the kernel is waited for on a thread of its own, so that one that never comes fails the row.
        let (told, sign) = channel();
        match how {
            "connect" | "shutdown" => {
                let shutdown = how == "shutdown";
                std::thread::spawn(move || {
                    use std::io::Read;
                    let (mut c, _) = listener.accept().expect("accept");
                    if shutdown { let _ = c.read_to_end(&mut Vec::new()); }
                    let _ = told.send(());
                    std::thread::sleep(Duration::from_secs(30));
                });
            }
            "fifo" => {
                let side = side.clone();
                std::thread::spawn(move || {
                    let _end = std::fs::File::open(side).expect("the FIFO");
                    let _ = told.send(());
                    std::thread::sleep(Duration::from_secs(30));
                });
            }
            _ => {
                let (side, shm) = (side.clone(), shm.clone());
                std::thread::spawn(move || {
                    for _ in 0..60_000 {
                        // SAFETY: the name is NUL-terminated, and the descriptor, when there is one, is closed here.
                        let there = if how == "shm_open" {
                            unsafe { let fd = libc::shm_open(shm.as_ptr(), libc::O_RDONLY); fd >= 0 && libc::close(fd) == 0 }
                        } else { std::fs::metadata(&side).is_ok_and(|m| m.len() == 77) };
                        if there { let _ = told.send(()); return; }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                });
            }
        }
        if sign.recv_timeout(Duration::from_secs(60)).is_err() { let _ = child.kill(); panic!("{how}: no sign"); }
        let (byte, running) = (std::fs::read(&file).expect("the data file")[5] as char, child.try_wait().expect("wait").is_none());
        if byte == 'N' && running {
            ends_and_replays(child, lines, &d, how);
        } else {
            late.push(format!("{how}: at the sign the file held {byte:?}, the program still running: {running}"));
            let _ = child.kill();
            let _ = child.wait();
        }
        // SAFETY: the name is NUL-terminated.
        unsafe { libc::shm_unlink(shm.as_ptr()) };
        let _ = std::fs::remove_dir_all(&d);
    }
    assert!(late.is_empty(), "{}", late.join("\n"));
}
