//! M64 gate (spec G3): Quarantine's `getinfo_fd` (0x52) and `setinfo_fd` (0x53) through
//! `__mac_syscall`, which `std::fs::copy` onto an existing file reaches through `fcopyfile`. Each
//! row is compared with the fixture run natively, recorded and replayed. Every file is fresh per
//! run, because `setinfo_fd` labels it.
mod util;
use retrace_trace::Event;
use std::ffi::CString;
use std::path::{Path, PathBuf};

const LABEL: &str = "0081;674e1c00;retrace-test;";
const BOUND: u64 = 120;

fn scratch(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!("retrace-m64-qtn-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn file(dir: &Path, name: &str, body: &str, labelled: bool) -> String {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    if labelled {
        let c = CString::new(p.to_str().unwrap()).unwrap();
        let k = CString::new("com.apple.quarantine").unwrap();
        let r = unsafe { libc::setxattr(c.as_ptr(), k.as_ptr(), LABEL.as_ptr().cast(), LABEL.len(), 0, 0) };
        assert_eq!(r, 0, "setxattr {}", std::io::Error::last_os_error());
    }
    p.to_str().unwrap().to_owned()
}

fn has_label(path: &str) -> bool {
    let c = CString::new(path).unwrap();
    let k = CString::new("com.apple.quarantine").unwrap();
    unsafe { libc::getxattr(c.as_ptr(), k.as_ptr(), std::ptr::null_mut(), 0, 0, 0) >= 0 }
}

fn native(guest: &str, args: &[&str]) -> String {
    let b = util::run_bounded(guest, args, &[], BOUND);
    assert_eq!(b.code, Some(0), "native {guest} {args:?}: {}", b.stderr);
    String::from_utf8_lossy(&b.stdout).into_owned()
}

/// Record `guest args`, replay twice, and hold all three to `want`.
fn records_and_replays(guest: &str, args: &[&str], want: &str) -> PathBuf {
    let (rec, trace) = util::record_dynamic_args(guest, args);
    assert_eq!(rec.code, 0, "record {guest} {args:?}: {}", rec.stderr);
    assert_eq!(String::from_utf8_lossy(&rec.stdout), want, "record stdout differs from native");
    for i in 0..2 {
        let rp = util::replay(&trace);
        assert_eq!(rp.code, 0, "replay {i}: {}", rp.stderr);
        assert_eq!(String::from_utf8_lossy(&rp.stdout), want, "replay {i} stdout differs");
    }
    trace
}

fn tamper(trace: &Path, tag: &str, mut edit: impl FnMut(&mut Event) -> bool) -> PathBuf {
    let mut ev = retrace_trace::Reader::open(trace).unwrap();
    assert!(ev.iter_mut().any(&mut edit), "no event in {} to tamper", trace.display());
    let out = trace.with_extension(format!("{tag}.tampered.bin"));
    let mut w = retrace_trace::Writer::create(&out).unwrap();
    for e in &ev { w.append(e).unwrap(); }
    out
}

#[test]
fn getinfo_answers_as_natively() {
    let d = scratch("get");
    let (p, q) = (file(&d, "plain", "p", false), file(&d, "quar", "q", true));
    let want = native(retrace_guest::QTN_DYN, &["getinfo", &p, &q]);
    assert!(want.contains("quarantined r=0"), "the native run must read the label: {want}");
    assert!(want.contains("hibits r=-1 errno=9"), "{want}");
    records_and_replays(retrace_guest::QTN_DYN, &["getinfo", &p, &q], &want);
}

#[test]
fn setinfo_answers_as_natively_and_labels_the_file() {
    let d = scratch("set");
    let nf = file(&d, "native", "n", false);
    let want = native(retrace_guest::QTN_DYN, &["setinfo", &nf]);
    assert!(has_label(&nf), "natively the call labels the file");
    let rf = file(&d, "rec", "r", false);
    assert!(!has_label(&rf));
    records_and_replays(retrace_guest::QTN_DYN, &["setinfo", &rf], &want);
    assert!(has_label(&rf), "the recorded run must label the file (the host call ran on record)");
}

#[test]
fn a_kqueue_descriptor_is_refused_by_value() {
    let (rec, _) = util::record_dynamic_args(retrace_guest::QTN_DYN, &["kq"]);
    assert_eq!(rec.code, 4, "{}", rec.stderr);
    let lines: Vec<_> = rec.stderr.lines().filter(|l| l.starts_with("retrace: unsupported:")).collect();
    assert_eq!(lines.len(), 1, "{}", rec.stderr);
    assert!(lines[0].contains("Quarantine") && lines[0].contains("#syscalls"), "{}", lines[0]);
}

fn copy_case(guest: &str, mk_args: impl Fn(&str, &str) -> Vec<String>, labelled: bool, tag: &str) {
    let d = scratch(tag);
    let (ns, nd) = (file(&d, "nsrc", "source body\n", labelled), file(&d, "ndst", "old destination contents\n", false));
    let (rs, rd) = (file(&d, "rsrc", "source body\n", labelled), file(&d, "rdst", "old destination contents\n", false));
    let na = mk_args(&ns, &nd);
    let want = native(guest, &na.iter().map(String::as_str).collect::<Vec<_>>());
    let ra = mk_args(&rs, &rd);
    records_and_replays(guest, &ra.iter().map(String::as_str).collect::<Vec<_>>(), &want);
    assert_eq!(std::fs::read(&rd).unwrap(), std::fs::read(&nd).unwrap(), "dst contents as native's");
    assert_eq!(has_label(&nd), labelled, "native dst label");
    assert_eq!(has_label(&rd), labelled, "recorded dst label");
}

// `fcopyfile(COPYFILE_ALL)` and `std::fs::copy` onto an existing file read the source's label (0x52), and
// for a labelled source write it onto the destination (0x53), beside `fchmod_extended` and `ffsctl`.

#[test]
fn fcopyfile_onto_an_existing_file_from_a_plain_source_matches_native() {
    let args = |s: &str, d: &str| vec!["fcopyfile".to_owned(), s.to_owned(), d.to_owned()];
    copy_case(retrace_guest::QTN_DYN, args, false, "fcp-plain");
}

#[test]
fn fcopyfile_onto_an_existing_file_from_a_quarantined_source_matches_native() {
    let args = |s: &str, d: &str| vec!["fcopyfile".to_owned(), s.to_owned(), d.to_owned()];
    copy_case(retrace_guest::QTN_DYN, args, true, "fcp-quar");
}

#[test]
fn rust_fs_copy_onto_an_existing_file_matches_native() {
    let args = |s: &str, d: &str| vec![s.to_owned(), d.to_owned()];
    copy_case(retrace_guest::FSCOPY, args, false, "fscopy");
}

#[test]
fn ffsctl_with_another_command_is_refused_by_value() {
    let d = scratch("ffsctl");
    let f = file(&d, "f", "x", false);
    let (rec, _) = util::record_dynamic_args(retrace_guest::QTN_DYN, &["ffsctl", &f]);
    assert_eq!(rec.code, 4, "{}", rec.stderr);
    let lines: Vec<_> = rec.stderr.lines().filter(|l| l.starts_with("retrace: unsupported:")).collect();
    assert_eq!(lines.len(), 1, "{}", rec.stderr);
    assert!(lines[0].contains("ffsctl (syscall 245)") && lines[0].contains("0x20004163") && lines[0].contains("#syscalls"), "{}", lines[0]);
}

/// Replay of `bad` must end in a divergence that names the Quarantine classification.
fn assert_quarantine_divergence(bad: &Path, why: &str) {
    let rp = util::replay(bad);
    assert_eq!(rp.code, 3, "{why}: {}", rp.stderr);
    assert!(rp.stderr.contains("QuarantineGetinfoFd"), "{why}: the divergence must name the Quarantine classification: {}", rp.stderr);
}

fn getinfo_trace(tag: &str) -> PathBuf {
    let d = scratch(tag);
    let (p, q) = (file(&d, "plain", "p", false), file(&d, "quar", "q", true));
    let want = native(retrace_guest::QTN_DYN, &["getinfo", &p, &q]);
    records_and_replays(retrace_guest::QTN_DYN, &["getinfo", &p, &q], &want)
}

fn is_getinfo(num: u64, args: &[u64; 8]) -> bool {
    num == retrace_arch::SYS_MAC_SYSCALL && args[1] as u32 == retrace_arch::QUARANTINE_GETINFO_FD
}

#[test]
fn a_moved_label_write_is_a_divergence() {
    let trace = getinfo_trace("tamper");
    let bad = tamper(&trace, "qtn", |e| match e {
        Event::Syscall { num, args, writes, .. } if is_getinfo(*num, args) && !writes.is_empty() => {
            writes.last_mut().unwrap().ipa += 1;
            true
        }
        _ => false,
    });
    assert_quarantine_divergence(&bad, "a moved label write");
}

#[test]
fn a_recorded_length_above_the_one_read_is_a_divergence() {
    let trace = getinfo_trace("tamper-len");
    let bad = tamper(&trace, "qtnlen", |e| match e {
        Event::Syscall { num, args, writes, .. } if is_getinfo(*num, args) && !writes.is_empty() && writes[0].bytes.len() == 8 => {
            writes[0].bytes = 0x10000u64.to_le_bytes().to_vec();
            true
        }
        _ => false,
    });
    assert_quarantine_divergence(&bad, "a recorded *lenp above the length read");
}

#[test]
fn a_write_added_to_an_error_recording_is_a_divergence() {
    let trace = getinfo_trace("tamper-err");
    // Copy the first write of a successful getinfo onto an error getinfo (the plain file's ENOATTR-style answer).
    let mut w = None;
    for e in retrace_trace::Reader::open(&trace).unwrap().iter() {
        if let Event::Syscall { num, args, err: false, writes, .. } = e {
            if is_getinfo(*num, args) && !writes.is_empty() { w = Some(writes[0].clone()); break; }
        }
    }
    let w = w.expect("a successful getinfo");
    let bad = tamper(&trace, "qtnerr", |e| match e {
        Event::Syscall { num, args, err: true, writes, .. } if is_getinfo(*num, args) && writes.is_empty() => {
            writes.push(w.clone());
            true
        }
        _ => false,
    });
    assert_quarantine_divergence(&bad, "a write on an error recording");
}
