//! M47 (spec §3b–§3e): the pure halves of git's mechanisms — the path rows, `madvise_effect`,
//! `mac_syscall_model` with `sandbox_check_continuity`, and `fork_refusal_errno`. VM-free. Every
//! number is read from the SDK's headers at test time (M44 R5's method), so a value typed from
//! memory cannot satisfy these.
use retrace_arch::{arg_kinds, fork_refusal_errno, mac_syscall_model, madvise_effect, sandbox_check_continuity, ArgKind, QUARANTINE_GETINFO_FD, QUARANTINE_SETINFO_FD, MacCall, MadviseEffect, Ret,
                   AMFI_DYLD_POLICY_SELF, ENOTSUP, MADV_FREE_REUSABLE, MADV_FREE_REUSE, MADV_ZERO, SANDBOX_CHECK,
                   SANDBOX_CONTAINER_PATH, SYS_FORK, SYS_MADVISE, SYS_MAC_SYSCALL};

fn sdk_header(rel: &str) -> String {
    let out = std::process::Command::new("xcrun").arg("--show-sdk-path").output().expect("run xcrun");
    assert!(out.status.success(), "xcrun --show-sdk-path failed");
    let path = format!("{}/usr/include/{rel}", String::from_utf8(out.stdout).unwrap().trim());
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The value of `#define <name> <value>` in `text`: parentheses stripped, decimal or `0x` hex, an
/// optional leading minus. `None` if the header does not define `name` numerically.
fn define(text: &str, name: &str) -> Option<i64> {
    text.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        if w.next() != Some("#define") || w.next() != Some(name) { return None; }
        let v = w.next()?.trim_start_matches('(').trim_end_matches(')');
        let (neg, v) = match v.strip_prefix('-') { Some(r) => (true, r), None => (false, v) };
        let n = match v.strip_prefix("0x") { Some(h) => i64::from_str_radix(h, 16).ok()?, None => v.parse().ok()? };
        Some(if neg { -n } else { n })
    })
}

/// M47 §3b: the numbers the new rows are keyed by are the SDK's.
#[test]
fn the_path_rows_are_the_sdks_numbers() {
    let h = sdk_header("sys/syscall.h");
    for (name, n) in [("SYS_link", 9), ("SYS_chdir", 12), ("SYS_mkdir", 136), ("SYS_utimes", 138),
                      ("SYS___pthread_canceled", 333)] {
        assert_eq!(define(&h, name), Some(n), "{name}");
    }
}

/// M47 §3b: each row is its C prototype, argument by argument. All five are forwarded (R1 for
/// chdir; 333 on the 331 precedent), so none is a refusal and each returns a plain value.
#[test]
fn the_path_rows_are_written_from_their_prototypes() {
    use ArgKind::*;
    let want: [(u64, &[ArgKind]); 5] =
        [(12, &[Path]), (136, &[Path, Scalar]), (9, &[Path, Path]), (138, &[Path, Ptr]), (333, &[Scalar])];
    for (n, kinds) in want {
        let s = arg_kinds(n).unwrap_or_else(|| panic!("syscall {n} has no arg_kinds row"));
        assert_eq!((s.args, s.ret), (kinds, Ret::Plain), "syscall {n}");
    }
}

/// M47 §3c: the advice values are the SDK's (`sys/mman.h`), and so is `madvise`'s number.
#[test]
fn the_madvise_values_are_the_sdks() {
    assert_eq!(define(&sdk_header("sys/syscall.h"), "SYS_madvise"), Some(SYS_MADVISE as i64));
    let m = sdk_header("sys/mman.h");
    for (name, v) in [("MADV_FREE_REUSABLE", MADV_FREE_REUSABLE), ("MADV_FREE_REUSE", MADV_FREE_REUSE),
                      ("MADV_ZERO", MADV_ZERO)] {
        assert_eq!(define(&m, name), Some(i64::from(v)), "{name}");
    }
}

/// M47 §3c: t0 M1(a)'s census, and only it, is modelled.
#[test]
fn the_measured_advice_values_are_modelled() {
    assert_eq!(madvise_effect(MADV_FREE_REUSABLE), Ok(MadviseEffect::NoOp));
    assert_eq!(madvise_effect(MADV_FREE_REUSE), Ok(MadviseEffect::NoOp));
    assert_eq!(madvise_effect(MADV_ZERO), Ok(MadviseEffect::Zero));
}

/// M50: each of these refusals is a wall, so its text travels marked; the assertions read what it says.
fn marked_what(e: String) -> String {
    retrace_arch::Unsupported::from_marked(&e).unwrap_or_else(|| panic!("not a marked wall: {e}")).what
}

/// M47 §3c: every other value is refused by value, naming it — the kernel's whole `int` range is
/// swept at its edges and densely where `sys/mman.h` defines values.
#[test]
fn every_other_advice_value_is_refused_naming_it() {
    let accepted = [MADV_FREE_REUSABLE, MADV_FREE_REUSE, MADV_ZERO];
    for v in (0..=64u32).chain([0x7fff_ffff, 0x8000_0000, 0xffff_fff9, u32::MAX]) {
        if accepted.contains(&v) { continue; }
        let e = marked_what(madvise_effect(v).unwrap_err());
        assert!(e.starts_with(&format!("unmeasured madvise advice {v}.")), "{v}: {e}");
    }
}

/// M47 §3d: the three modelled pairs, `__mac_syscall`'s number from the SDK, and the errno Sandbox
/// call 4 answers (t0, after H7).
#[test]
fn the_three_modelled_mac_syscalls_are_classified() {
    assert_eq!(define(&sdk_header("sys/syscall.h"), "SYS___mac_syscall"), Some(SYS_MAC_SYSCALL as i64));
    assert_eq!(define(&sdk_header("sys/errno.h"), "ENOTSUP"), Some(ENOTSUP as i64));
    assert_eq!(mac_syscall_model(b"AMFI", AMFI_DYLD_POLICY_SELF), Ok(MacCall::AmfiDyldPolicy));
    assert_eq!(mac_syscall_model(b"Sandbox", SANDBOX_CHECK), Ok(MacCall::SandboxCheck));
    assert_eq!(mac_syscall_model(b"Sandbox", SANDBOX_CONTAINER_PATH), Ok(MacCall::SandboxContainerPath));
    assert_eq!(mac_syscall_model(b"Quarantine", QUARANTINE_GETINFO_FD), Ok(MacCall::QuarantineGetinfoFd));
    assert_eq!(mac_syscall_model(b"Quarantine", QUARANTINE_SETINFO_FD), Ok(MacCall::QuarantineSetinfoFd));
}

/// M47 §3d: a policy with any bit flipped or any byte missing, or a call with any bit flipped, is a
/// different call, and is refused naming what it got. No single-bit flip of 2 is 4, or of 4 is 2, so
/// the two Sandbox pairs cannot satisfy each other's sweep.
#[test]
fn every_flipped_or_truncated_policy_or_call_is_refused() {
    for (policy, call) in [(&b"AMFI"[..], AMFI_DYLD_POLICY_SELF), (&b"Sandbox"[..], SANDBOX_CHECK),
                           (&b"Sandbox"[..], SANDBOX_CONTAINER_PATH), (&b"Quarantine"[..], QUARANTINE_GETINFO_FD),
                           (&b"Quarantine"[..], QUARANTINE_SETINFO_FD)] {
        for i in 0..policy.len() {
            for bit in 0..8 {
                let mut p = policy.to_vec();
                p[i] ^= 1 << bit;
                let e = marked_what(mac_syscall_model(&p, call).unwrap_err());
                assert!(e.starts_with(&format!("unmodelled __mac_syscall policy {:?} call {call:#x}", String::from_utf8_lossy(&p))), "{e}");
            }
        }
        for n in 0..policy.len() { assert!(mac_syscall_model(&policy[..n], call).is_err(), "{policy:?} cut to {n}"); }
        for bit in 0..32 {
            // 0x52 and 0x53 differ in one bit and are both Quarantine pairs.
            if policy == b"Quarantine" && (call ^ (1 << bit)) & !1 == QUARANTINE_GETINFO_FD { continue; }
            assert!(mac_syscall_model(policy, call ^ (1 << bit)).is_err(), "{policy:?} call bit {bit}");
        }
    }
    assert!(mac_syscall_model(b"AMFI", SANDBOX_CHECK).is_err() && mac_syscall_model(b"Sandbox", AMFI_DYLD_POLICY_SELF).is_err());
    assert!(mac_syscall_model(b"AMFI", SANDBOX_CONTAINER_PATH).is_err());
}

/// R7 (t0 M2(b)): Sandbox call 2 keeps the errno the pre-M47 forward returned, by operation name.
#[test]
fn sandbox_continuity_is_by_operation_and_refuses_the_rest() {
    assert_eq!(sandbox_check_continuity(b"syscall-unix"), Ok(14));
    assert_eq!(sandbox_check_continuity(b"file-write-data"), Ok(22));
    for op in [&b"syscall-uni"[..], b"syscall-unix2", b"file-read-data", b"", b"SYSCALL-UNIX"] {
        let e = marked_what(sandbox_check_continuity(op).unwrap_err());
        assert!(e.starts_with(&format!("a Sandbox check for {:?}", String::from_utf8_lossy(op))), "{e}");
    }
}

/// M47 §3d: both spellings of `__mac_syscall` are nested destinations, so the generic arm's
/// `writes_via_nested_pointer` assert is the backstop if the record arm (which refuses an
/// unmodelled pair by value, `mac_syscall_model`) is ever removed.
#[test]
fn the_mac_syscall_rows_are_nested_destinations() {
    use ArgKind::*;
    for n in [SYS_MAC_SYSCALL, 0x8000_0000] {
        assert_eq!(arg_kinds(n).unwrap().args, &[Path, Scalar, NestedDest], "{n:#x}");
        assert!(retrace_arch::writes_via_nested_pointer(n), "{n:#x}");
    }
}

/// M47 §3e, R2: fork, and only fork, is refused, with the errno `fork(2)` documents for a process
/// limit reached. Its row exists for the census and says it takes no arguments.
#[test]
fn fork_alone_is_refused_with_eagain() {
    assert_eq!(define(&sdk_header("sys/syscall.h"), "SYS_fork"), Some(SYS_FORK as i64));
    assert_eq!(define(&sdk_header("sys/errno.h"), "EAGAIN"), Some(35));
    assert_eq!(fork_refusal_errno(SYS_FORK), Some(35));
    for n in (0..=1023u64).filter(|&n| n != SYS_FORK) { assert_eq!(fork_refusal_errno(n), None, "{n}"); }
    assert_eq!(arg_kinds(SYS_FORK).map(|s| (s.args.len(), s.ret)), Some((0, Ret::Plain)));
}

/// M64: the two rows the copy path reaches, pinned apart from the copy: `fchmod_extended` (283) and
/// `ffsctl` (245), and `ffsctl`'s refusal of every command but copyfile's measured one.
#[test]
fn fchmod_extended_and_ffsctl_have_their_rows_and_ffsctl_admits_one_command() {
    use retrace_arch::{ffsctl_refusal, ptr_use, PtrUse, FFSCTL_COPYFILE_CMD};
    assert_eq!(arg_kinds(283).unwrap().args, &[ArgKind::Fd, ArgKind::Scalar, ArgKind::Scalar, ArgKind::Scalar, ArgKind::Ptr]);
    assert_eq!(ptr_use(283, 4), Some(PtrUse::Reads));
    assert_eq!(arg_kinds(245).unwrap().args, &[ArgKind::Fd, ArgKind::Scalar, ArgKind::Ptr, ArgKind::Scalar]);
    assert_eq!(ptr_use(245, 2), Some(PtrUse::Either));
    let call = |cmd: u64| [4, cmd, 0x27f_0000, 0, 0, 0, 0, 0];
    assert_eq!(ffsctl_refusal(245, &call(FFSCTL_COPYFILE_CMD)), None);
    for cmd in [0x2000_4114u64, 0x4004_4114, 0xc00c_4115, 0, 0x1_c00c_4114] {
        let u = ffsctl_refusal(245, &call(cmd)).unwrap_or_else(|| panic!("{cmd:#x} must be refused"));
        assert!(u.what.contains(&format!("{cmd:#x}")), "{}", u.what);
    }
    assert_eq!(ffsctl_refusal(54, &call(0)), None, "only ffsctl is judged");
}
