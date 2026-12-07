// M64: Hypervisor.framework services an EL1 `hvc #0` itself, as an Arm SMCCC call, whenever the low 32
// bits of x0 are in 0xC100_0000..=0xC1FF_FFFF: it writes x0 = 0xffff_ffff and resumes at the next
// instruction without a VM exit. retrace's vector heads and TLBI stub used to end in `hvc #0`, so a
// syscall with w0 in that window reached the box as the "fall-through" with x0 = -1. These tests pin the
// two places retrace leaves the guest through an `hvc` while the guest's own x0 is live.
use retrace_box::*;

fn at_first_syscall() -> (Box_, u64) {
    let loaded = retrace_guest::parse_macho(&std::fs::read(retrace_guest::SMCCC).unwrap());
    let mut b = Box_::load(&loaded);
    match b.run() {
        Stop::Syscall { num, args } => {
            assert_eq!(num, retrace_arch::SYS_GETPID);
            (b, args[0])
        }
        other => panic!("expected the getpid stop, got {other:?}"),
    }
}

#[test]
fn a_syscall_whose_x0_is_in_hvfs_smccc_window_keeps_its_x0() {
    let (b, x0) = at_first_syscall();
    assert_eq!(x0, 0xC112_3000, "x0 must reach the box as the guest set it");
    assert_eq!(b.fall_throughs(), 0, "the vector head must not be serviced as an SMCCC call");
}

#[test]
fn the_tlbi_stub_keeps_a_window_x0() {
    let (mut b, _) = at_first_syscall();
    // Independent of the first test: put the window value back by hand, as the guest had it.
    b.vcpu_set_x(0, 0xC112_3000);
    let before = (b.regs_snapshot(), b.position(), b.spsr(), b.esr_el1());
    assert_eq!(before.0.x[0], 0xC112_3000);
    b.flush_guest_tlb();
    let after = (b.regs_snapshot(), b.position(), b.spsr(), b.esr_el1());
    assert_eq!(after.0.x[0], 0xC112_3000, "the stub's exit must not be an SMCCC call");
    assert_eq!(after.0.pc, before.0.pc, "PC");
    assert_eq!(after.0.cpsr, before.0.cpsr, "CPSR");
    assert_eq!(after.1, before.1, "ELR_EL1");
    assert_eq!(after.2, before.2, "SPSR_EL1");
    assert_eq!(after.3, before.3, "ESR_EL1");
}
