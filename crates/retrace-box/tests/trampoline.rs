use retrace_box::*;
#[test]
fn el0_svc_reaches_vmm_via_trampoline() {
    let bytes = std::fs::read(retrace_guest::HELLO).unwrap();
    let loaded = retrace_guest::parse_macho(&bytes);
    let mut b = Box_::load(&loaded);
    // First stop must be the guest's write() syscall issued from EL0.
    match b.run() {
        Stop::Syscall { num, args } => {
            assert_eq!(num, retrace_arch::SYS_WRITE);
            assert_eq!(args[0], 1);          // fd = stdout
            assert_eq!(args[2], 6);          // len = 6
        }
        Stop::Other { esr } => panic!("expected SVC-via-trampoline, got esr=0x{esr:x}"),
        Stop::Fault { pc, esr, far } => panic!("guest crashed pc=0x{pc:x} esr=0x{esr:x} far=0x{far:x}"),
        Stop::Unsupported(u) => panic!("{u:?}"),
        Stop::Step => unreachable!("run() does not single-step"),
    }
}

/// True iff `insn` is an `HVC #imm16` (`1101 0100 000 imm16 000 10`), i.e. an instruction that traps
/// to EL2 rather than one that raises an undefined-instruction exception at EL1.
fn hvc_imm(insn: u32) -> Option<u32> {
    (insn & 0xffe0_001f == 0xd400_0002).then_some((insn >> 5) & 0xffff)
}

/// Every byte of the EL1 vector table must be a *trapping* instruction, not `UDF #0`.
///
/// M23 t1. Each of the 16 slots is 0x80 bytes but only its first 4 hold the head's `hvc`; the remaining 0x7c
/// were left zero, which decodes as `UDF #0`. When execution falls through a slot head (measured:
/// ~0.27% of vector entries, M23 measurements S2) the guest then executes that `UDF` **at EL1**,
/// which overwrites ELR_EL1/SPSR_EL1 with the trampoline's own address and vectors to VBAR+0x200 —
/// destroying the original exception's identity and reporting the notorious `pc=0x4204`, an address
/// inside retrace's trampoline that has nothing to do with the guest's actual fault. That single
/// misattribution accounted for 13 of the 20 Apple-system-binary failures in the M22 breadth sweep.
///
/// The padding's immediate must be NONZERO so that a fall-through is distinguishable at the VM exit
/// (ESR_EL2 ISS) from a genuine vector entry through a slot head — that distinguishability is what
/// makes the fall-through countable, and hence checkable across record and replay.
///
/// Asserted on BOTH construction paths, because there are two vector-table sites (`load_with_pac`
/// and `load_dynamic`) and `record-dyn` uses the second: patching only one is silently ineffective.
fn assert_vectors_all_trap(b: &Box_, path: &str) {
    for slot in 0..16u64 {
        let base = TRAMPOLINE_IPA + slot * 0x80;
        let head = u32::from_le_bytes(b.read_guest(base, 4).try_into().unwrap());
        assert_eq!(hvc_imm(head), Some(HVC_EXIT_IMM as u32),
            "{path}: slot {slot} head at {base:#x} must be `hvc #{HVC_EXIT_IMM}`, got {head:#010x}");
        for w in 1..0x20u64 {
            let a = base + w * 4;
            let insn = u32::from_le_bytes(b.read_guest(a, 4).try_into().unwrap());
            let imm = hvc_imm(insn).unwrap_or_else(|| panic!(
                "{path}: vector padding at {a:#x} is {insn:#010x}, not a trapping HVC \
                 (0x00000000 = `UDF #0` is the M22 pc=0x4204 masking defect)"));
            assert_ne!(imm, 0,
                "{path}: vector padding at {a:#x} is `hvc #0`, indistinguishable from a genuine \
                 vector entry — a fall-through must be countable");
        }
    }
}

#[test]
fn vector_padding_traps_rather_than_undefs_static() {
    let bytes = std::fs::read(retrace_guest::HELLO).unwrap();
    let loaded = retrace_guest::parse_macho(&bytes);
    assert_vectors_all_trap(&Box_::load(&loaded), "load_with_pac");
}

#[test]
fn vector_padding_traps_rather_than_undefs_dynamic() {
    let exe = retrace_guest::parse_macho(&std::fs::read(retrace_guest::HELLO_DYN).unwrap());
    let dyld = retrace_guest::parse_macho(
        retrace_guest::slice_arm64e(&std::fs::read(retrace_guest::DYLD_PATH).unwrap()));
    let b = Box_::load_dynamic(&exe, &dyld, &["hello_dyn".to_string()]);
    assert_vectors_all_trap(&b, "load_dynamic");
}

/// A fall-through onto the trapping padding must be COUNTED, so that record and replay can be
/// compared (M23 t1). Without a count the recovery is silent self-healing — record and replay would
/// agree with each other while the anomaly vanished, which is the one failure a determinism oracle
/// structurally cannot see. Real fall-throughs are rare (~0.27% of vector entries) and not
/// guest-controllable, so this parks the vCPU exactly where one lands and resumes.
#[test]
fn a_fall_through_onto_vector_padding_is_counted() {
    let bytes = std::fs::read(retrace_guest::HELLO).unwrap();
    let loaded = retrace_guest::parse_macho(&bytes);
    let mut b = Box_::load(&loaded);
    assert_eq!(b.fall_throughs(), 0, "a fresh box has taken no fall-throughs");
    // VBAR+0x400 is the lower-EL/AArch64 synchronous slot; +4 is its first padding word — precisely
    // where execution lands when it runs past the slot head. EL1h with DAIF masked is the PSTATE a
    // vector entry leaves behind (the same value the TLBI stub uses to run at EL1).
    let mut ctx = b.save_ctx();
    ctx.regs.pc = TRAMPOLINE_IPA + 0x404;
    ctx.regs.cpsr = 0x3C5;
    b.load_ctx(&ctx);
    let _ = b.run();
    assert_eq!(b.fall_throughs(), 1, "executing the vector padding must count as a fall-through");
}

/// ...and a NORMAL vector entry must not be counted. The guest's `write()` reaches the VMM through
/// the slot head's `hvc`; counting that too would make the record/replay comparison in t2 compare
/// syscall counts instead of anomalies, and it would never fail.
#[test]
fn normal_vector_entries_are_not_counted_as_fall_throughs() {
    let bytes = std::fs::read(retrace_guest::HELLO).unwrap();
    let loaded = retrace_guest::parse_macho(&bytes);
    let mut b = Box_::load(&loaded);
    assert!(matches!(b.run(), Stop::Syscall { .. }), "guest reaches its write() via the slot head");
    assert_eq!(b.fall_throughs(), 0, "a genuine vector entry is not a fall-through");
}

/// ...and the recovery must actually RECOVER: the interrupted exception is dispatched, not dropped.
///
/// M23 review F3. The counted test above discards `run()`'s `Stop`, so it passes just as happily
/// against a box that counts the fall-through and then throws the guest's exception away —
/// `set_reg(PC, pc + 4); continue;` in place of re-reading `ESR_EL1` satisfies every assertion in
/// it. Countable and recoverable are two different claims and t1 makes both, so both are asserted.
///
/// The entry is the load-bearing part. This runs the guest to a REAL EL0 `svc` first, so
/// `ESR_EL1`/`ELR_EL1`/`SPSR_EL1` hold a live, dispatchable exception rather than the zeroed state a
/// freshly-loaded box carries; parking on the padding then reproduces a fall-through *on top of a
/// genuine pending exception*, which is the only situation the trampoline actually meets. The
/// syscall is deliberately NOT serviced in between — servicing it is what `set_x0_and_return` does,
/// and doing so would consume the very exception this test needs to still be pending.
#[test]
fn a_fall_through_still_dispatches_the_exception_it_interrupted() {
    let bytes = std::fs::read(retrace_guest::HELLO).unwrap();
    let loaded = retrace_guest::parse_macho(&bytes);
    let mut b = Box_::load(&loaded);
    assert!(matches!(b.run(), Stop::Syscall { .. }), "guest reaches its write() via the slot head");
    assert_eq!(b.fall_throughs(), 0, "a genuine vector entry is not a fall-through");

    let mut ctx = b.save_ctx();
    ctx.regs.pc = TRAMPOLINE_IPA + 0x404;
    ctx.regs.cpsr = 0x3C5;
    b.load_ctx(&ctx);

    match b.run() {
        Stop::Syscall { num, args } => {
            assert_eq!(num, retrace_arch::SYS_WRITE,
                "the interrupted exception must survive the fall-through and still be dispatched");
            assert_eq!(args[0], 1, "fd = stdout");
            assert_eq!(args[2], 6, "len = 6");
        }
        Stop::Other { esr } =>
            panic!("fall-through dropped the guest's exception: Stop::Other esr=0x{esr:x}"),
        Stop::Fault { pc, esr, far } =>
            panic!("fall-through faulted: pc=0x{pc:x} esr=0x{esr:x} far=0x{far:x}"),
        Stop::Unsupported(u) => panic!("{u:?}"),
        Stop::Step => unreachable!("run() does not single-step"),
    }
    assert_eq!(b.fall_throughs(), 1, "and the fall-through must still be counted");
}

/// A fall-through reported from OUTSIDE the vector table must fail loud, not be counted.
///
/// M23 review F1. The counter's whole meaning is "execution ran past a slot head onto the padding",
/// and `hvc #1` is written to exactly one place in guest memory to make that inference safe
/// (`build_vector_table`). If one is ever reached from anywhere else, dispatching `ESR_EL1` on its
/// behalf would be a guess wearing a recovery's clothes, and the count would quietly stop meaning
/// what `fallthrough_e2e` compares it as meaning. Without this test the guard is an assert nothing
/// exercises.
///
/// The trampoline page is a full 16 KiB but `build_vector_table` fills only its first 0x800, so
/// `TRAMPOLINE_IPA + 0x800` is both executable and outside the table — the one address that can
/// stage this. That the region is reachable at all is the hazard the review logged as F8: it is
/// zero-filled, and zero is `UDF #0`, the same masking defect t1 removed from the slots themselves.
///
/// The bound is inclusive on purpose and this pins the edge: an HVC exit reports the address AFTER
/// the instruction, so the LAST padding word of the last slot (at 0x7fc) exits at exactly 0x800 and
/// must still count, while an `hvc #1` at 0x800 exits at 0x804 and must not.
#[test]
#[should_panic(expected = "outside the EL1 vector table")]
fn a_fall_through_from_outside_the_vector_table_fails_loud() {
    let bytes = std::fs::read(retrace_guest::HELLO).unwrap();
    let loaded = retrace_guest::parse_macho(&bytes);
    let mut b = Box_::load(&loaded);
    // `hvc #1` (0xd4000022) one word past the end of the 16-slot table, still on the exec page.
    b.poke_guest(TRAMPOLINE_IPA + 0x800, &0xd400_0022u32.to_le_bytes());
    let mut ctx = b.save_ctx();
    ctx.regs.pc = TRAMPOLINE_IPA + 0x800;
    ctx.regs.cpsr = 0x3C5;
    b.load_ctx(&ctx);
    let _ = b.run();
}

/// M64: no `hvc` retrace writes into guest memory to leave the guest uses immediate 0. HVF services an
/// EL1 `hvc #0` as an SMCCC call (and resumes the guest) whenever x0's low 32 bits are in
/// 0xC100_0000..=0xC1FF_FFFF, so the 16 slot heads and the TLBI stub's last word carry `HVC_EXIT_IMM`,
/// which is neither 0 nor the padding's `VECTOR_PAD_IMM` (a head must stay distinguishable from a
/// fall-through at the exit).
#[test]
fn no_exit_hvc_uses_immediate_zero() {
    assert_ne!(HVC_EXIT_IMM, 0);
    assert_ne!(HVC_EXIT_IMM as u64, VECTOR_PAD_IMM);
    let loaded = retrace_guest::parse_macho(&std::fs::read(retrace_guest::HELLO).unwrap());
    let mut b = Box_::load(&loaded);
    for slot in 0..16u64 {
        let a = TRAMPOLINE_IPA + slot * 0x80;
        let head = u32::from_le_bytes(b.read_guest(a, 4).try_into().unwrap());
        assert_eq!(hvc_imm(head), Some(HVC_EXIT_IMM as u32), "slot {slot} head {head:#010x}");
    }
    // The stub page exists once the guest has flushed; force it, then read its last word.
    b.flush_guest_tlb();
    let stub = u32::from_le_bytes(b.read_guest(TLBI_STUB_IPA + 12, 4).try_into().unwrap());
    assert_eq!(hvc_imm(stub), Some(HVC_EXIT_IMM as u32), "TLBI stub's last word {stub:#010x}");
}
