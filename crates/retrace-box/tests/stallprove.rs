//! M64: the pieces the recorder's endless-loop proof reads: the guest's timer-access register, the memory
//! digest and the register state. The proof's state machine is pinned in `stall.rs`; these pin what it is fed.
use retrace_box::Box_;
use retrace_guest::{parse_macho, slice_arm64e, DYLD_PATH, HELLO_DYN, SPINLOOP};

fn static_box() -> Box_ { Box_::load(&parse_macho(&std::fs::read(SPINLOOP).unwrap())) }

/// The spec's soundness argument needs the guest unable to read the virtual counter or timer without an
/// exit: CNTKCTL_EL1.EL0PCTEN, EL0VCTEN, EL0VTEN and EL0PTEN (bits 0, 1, 8, 9) clear. Measured on macOS 27.2 (M-series): see
/// CNTKCTL_EL1 = 0x0, so all four bits are clear.
#[test]
fn the_guest_cannot_read_the_timer_without_an_exit() {
    let exe = parse_macho(&std::fs::read(HELLO_DYN).unwrap());
    let dyld = parse_macho(slice_arm64e(&std::fs::read(DYLD_PATH).unwrap()));
    let b = Box_::load_dynamic(&exe, &dyld, &["hello_dyn".to_string()]);
    let v = b.cntkctl_el1();
    eprintln!("CNTKCTL_EL1 = {v:#x}");
    assert_eq!(v & ((1 << 0) | (1 << 1) | (1 << 8) | (1 << 9)), 0, "CNTKCTL_EL1 = {v:#x}");
}

#[test]
fn the_digest_moves_with_one_byte_and_comes_back() {
    let mut b = static_box();
    let addr = b.stack_top() - 0x100;
    let d0 = b.memory_digest();
    assert_eq!(d0, b.memory_digest(), "a digest of unchanged memory is stable");
    let old = b.read_guest(addr, 1)[0];
    b.poke_guest(addr, &[old ^ 1]);
    assert_ne!(b.memory_digest(), d0);
    b.poke_guest(addr, &[old]);
    assert_eq!(b.memory_digest(), d0);
}

#[test]
fn reg_state_starts_with_the_snapshot_registers() {
    let b = static_box();
    let r = b.regs_snapshot();
    let s = b.reg_state();
    assert_eq!(&s[..31], &r.x[..]);
    assert_eq!(s[31], r.pc);
    assert_eq!(s[32], r.sp_el0);
    assert_eq!(s[33], r.cpsr);
    assert_eq!(s.len(), retrace_box::stall::REG_WORDS);
}
