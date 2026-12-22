// A19b: the test harness's own codesign race. `util::bin()` used to codesign
// CARGO_BIN_EXE_retrace **in place** — `codesign -f` replaces the file, so while one test
// process re-signs it, a concurrent test process (cargo runs test *binaries* as separate
// processes; `--test-threads=1` only serialises threads within one) can observe it missing
// and fail with "No such file or directory". Measured during M16 by passing 13 `--test`
// targets in one invocation: `kport` failed, then passed 2/2 alone.
//
// The property that kills the race is "calling bin() does not modify the shared binary" —
// that is what this test pins. It does NOT prove the concurrent race is fixed (a passing
// race is not evidence of anything); it proves the shared file is never touched, which makes
// the race structurally impossible regardless of scheduling.
mod util;
use std::os::unix::fs::{MetadataExt, PermissionsExt};

#[test]
fn bin_does_not_modify_the_shared_binary() {
    let shared = env!("CARGO_BIN_EXE_retrace");
    let before = std::fs::metadata(shared).expect("shared binary must exist before bin()");

    let signed = util::bin();

    let after = std::fs::metadata(shared).expect("shared binary must exist after bin()");
    assert_eq!(before.ino(), after.ino(),
        "bin() replaced the shared binary's inode — codesign -f is still writing {shared} in place");
    assert_eq!(before.mtime(), after.mtime(),
        "bin() modified the shared binary's mtime — codesign -f is still writing {shared} in place");

    assert_ne!(signed, shared,
        "bin() must return a path distinct from the shared binary, not the shared path itself");
    let signed_meta = std::fs::metadata(signed)
        .unwrap_or_else(|e| panic!("bin()'s returned path {signed} does not exist: {e}"));
    assert!(signed_meta.is_file(), "bin()'s returned path {signed} is not a regular file");
    assert!(signed_meta.permissions().mode() & 0o111 != 0,
        "bin()'s returned path {signed} is not executable (mode {:o})", signed_meta.permissions().mode());
}

/// `bin()` clears the copies of test processes that are gone before it makes its own: 14 MB each, and nothing
/// else removes them.
#[test]
fn the_signed_copies_of_dead_processes_are_removed() {
    let dir = std::env::temp_dir().join(format!("retrace-harness-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let live = std::process::id();
    let kept = [format!("retrace-signed-{live}"), "retrace".into(), "retrace-signed-".into(), format!("retrace-signed-{dead}.d"),
        format!("other-signed-{dead}"), format!("retrace-signed-x{dead}")];
    let gone = format!("retrace-signed-{dead}");
    for n in kept.iter().chain([&gone]) { std::fs::write(dir.join(n), b"x").unwrap(); }

    util::remove_dead_copies(&dir.join("retrace"));

    let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    left.sort();
    let mut want = kept.to_vec();
    want.sort();
    assert_eq!(left, want);
    let _ = std::fs::remove_dir_all(&dir);
}
