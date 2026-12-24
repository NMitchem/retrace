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
#[test] fn a_spawn_beside_more_mapping_than_retrace_compares_is_a_wall() { walls("spawn_big", "first=a\n", "posix_spawn while more than 128 KiB of writable shared file mappings are live"); }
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
/// The documented limit (docs/limits.md): a `poll` that blocked on another program's connection wakes without a call that could carry the bytes, so a read of the
/// memory straight after it sees the old ones, where natively it sees the new. The other program's bytes stay on disk. A fix turns this into the native line.
#[test]
fn a_read_straight_after_a_woken_poll_is_the_known_limit() {
    let d = scratch("told-poll");
    let (file, trace) = (d.join("record.bin"), d.join("t.bin"));
    let rec = util::run_bounded(util::bin(), &["record", "-o", &s(&trace), retrace_guest::SHAREDMAP_DYN, "told_poll", &s(&file)], &[], 120);
    assert_eq!((rec.code, out(&rec.stdout)), (Some(0), "seen=aa\n".to_string()), "{}", rec.stderr);
    assert_eq!(out(&std::fs::read(&file).expect("the data file")[100..102]), "CH");
    let _ = std::fs::remove_dir_all(&d);
}
#[test] fn a_program_that_waits_for_the_write_in_memory_alone_is_a_wall() { walls("polls_memory", "waiting\n", "calls in a row could not take the change in"); }
#[test] fn a_second_mapping_of_a_writable_one_is_a_wall() { walls("tworiters", "first=a\n", "a second shared mapping of the same part of a file"); }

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
    for args in [&["delete", "100", "mm"][..], &["deletetwo", "100", "mm"], &["wal", "100", "mm"], &["waltwo", "100"], &["walnockpt", "3000"], &["child_true", "0"], &["child_insert", "0"], &["child_read", "0"], &["child_read2", "0"]] {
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
    assert!(text.contains(&format!("last write to {at}: another program changed the file, seen at wait4 (7)")), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}
