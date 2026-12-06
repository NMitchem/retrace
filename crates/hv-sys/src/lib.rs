#![allow(non_upper_case_globals, non_camel_case_types, non_snake_case, dead_code)]
pub mod raw {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}
use raw::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HvError(pub u32);
fn check(r: hv_return_t) -> Result<(), HvError> {
    if r == 0 { Ok(()) } else { Err(HvError(r as u32)) }
}

#[derive(Clone, Copy)]
pub struct MemFlags(pub u64);
impl MemFlags {
    // bindgen emits the memory flags as a bare anonymous enum (`HV_MEMORY_READ`),
    // not under an `hv_memory_flags_t_` prefix.
    pub const RWX: MemFlags = MemFlags(
        (HV_MEMORY_READ | HV_MEMORY_WRITE | HV_MEMORY_EXEC) as u64);
}

extern "C" { fn os_release(object: *mut std::ffi::c_void); }

/// M57 §3c: the widest guest IPA this Mac's hypervisor allows, in bits. Needs no VM and no entitlement
/// (measured on 27.2 unsigned: max 40, default 36).
pub fn max_ipa_bits() -> Result<u32, HvError> {
    let mut bits = 0u32;
    check(unsafe { hv_vm_config_get_max_ipa_size(&mut bits) })?;
    Ok(bits)
}

pub struct Vm(());
impl Vm {
    pub fn create() -> Result<Vm, HvError> {
        check(unsafe { hv_vm_create(std::ptr::null_mut()) })?;
        Ok(Vm(()))
    }
    /// A VM whose guest IPA is `bits` wide. The configuration object is released once creation is done, as
    /// hv_vm_config.h asks ("should be released with os_release when no longer used").
    pub fn create_with_ipa(bits: u32) -> Result<Vm, HvError> {
        unsafe {
            let cfg = hv_vm_config_create();
            let r = check(hv_vm_config_set_ipa_size(cfg, bits)).and_then(|()| check(hv_vm_create(cfg)));
            os_release(cfg as *mut std::ffi::c_void);
            r?;
        }
        Ok(Vm(()))
    }
    pub fn map(&self, host: *mut u8, ipa: u64, len: usize, flags: MemFlags) -> Result<(), HvError> {
        check(unsafe { hv_vm_map(host as *mut _, ipa, len, flags.0) })
    }
    pub fn protect(&self, ipa: u64, len: usize, flags: MemFlags) -> Result<(), HvError> {
        check(unsafe { hv_vm_protect(ipa, len, flags.0) })
    }
    pub fn unmap(&self, ipa: u64, len: usize) -> Result<(), HvError> {
        check(unsafe { hv_vm_unmap(ipa, len) })
    }
}
impl Drop for Vm {
    fn drop(&mut self) { unsafe { hv_vm_destroy(); } }
}

#[derive(Clone, Copy)] pub struct Reg(pub hv_reg_t);
#[derive(Clone, Copy)] pub struct SysReg(pub hv_sys_reg_t);
pub mod reg {
    use super::*;
    pub const X0: Reg = Reg(hv_reg_t_HV_REG_X0);
    pub const PC: Reg = Reg(hv_reg_t_HV_REG_PC);
    pub const FP: Reg = Reg(hv_reg_t_HV_REG_FP);
    pub const LR: Reg = Reg(hv_reg_t_HV_REG_LR);
    pub const CPSR: Reg = Reg(hv_reg_t_HV_REG_CPSR);
    pub const FPCR: Reg = Reg(hv_reg_t_HV_REG_FPCR);
    pub const FPSR: Reg = Reg(hv_reg_t_HV_REG_FPSR);
    pub fn x(n: u32) -> Reg { Reg(hv_reg_t_HV_REG_X0 + n) } // X0..X30 are contiguous
}
pub mod sysreg {
    use super::*;
    pub const SP_EL0:   SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_SP_EL0);
    pub const SP_EL1:   SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_SP_EL1);
    pub const SCTLR_EL1:SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_SCTLR_EL1);
    pub const VBAR_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_VBAR_EL1);
    pub const ELR_EL1:  SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_ELR_EL1);
    pub const SPSR_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_SPSR_EL1);
    pub const ESR_EL1:  SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_ESR_EL1);
    pub const FAR_EL1:  SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_FAR_EL1);
    pub const CPACR_EL1:SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_CPACR_EL1);
    pub const TPIDRRO_EL0:SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_TPIDRRO_EL0);
    pub const TTBR0_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_TTBR0_EL1);
    pub const TCR_EL1:   SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_TCR_EL1);
    pub const MAIR_EL1:  SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_MAIR_EL1);
    pub const TPIDR_EL0: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_TPIDR_EL0);
    pub const MDSCR_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_MDSCR_EL1);
    // M52 §3i: the guest's virtual timer, armed only by the recorder's stall watch.
    pub const CNTV_CTL_EL0:  SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_CNTV_CTL_EL0);
    pub const CNTV_CVAL_EL0: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_CNTV_CVAL_EL0);
    // M64: read once, to know the guest cannot read the virtual counter or timer without an exit.
    pub const CNTKCTL_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_CNTKCTL_EL1);
    // Hardware instruction-breakpoint slots (6 comparators on Apple Silicon). DBGBVRn holds the
    // match VA; DBGBCRn is the control word. Verified in the M3 sstep spike (F3): a match delivers
    // direct to EL2 with ESR_EL2 EC=0x30 at pc==BVR, before the instruction retires.
    pub const DBGBVR0_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBVR0_EL1);
    pub const DBGBCR0_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBCR0_EL1);
    pub const DBGBVR1_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBVR1_EL1);
    pub const DBGBCR1_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBCR1_EL1);
    pub const DBGBVR2_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBVR2_EL1);
    pub const DBGBCR2_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBCR2_EL1);
    pub const DBGBVR3_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBVR3_EL1);
    pub const DBGBCR3_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBCR3_EL1);
    pub const DBGBVR4_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBVR4_EL1);
    pub const DBGBCR4_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBCR4_EL1);
    pub const DBGBVR5_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBVR5_EL1);
    pub const DBGBCR5_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGBCR5_EL1);
    // Hardware data-watchpoint slots (4 comparators on Apple Silicon — spikes/README.md hvprobe).
    // DBGWVRn holds the 8-aligned doubleword base; DBGWCRn is the control word (E/PAC/LSC/BAS).
    // Verified in the M5 dbgw spike (F4): a watched EL0 store delivers direct to EL2, EC=0x34.
    pub const DBGWVR0_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGWVR0_EL1);
    pub const DBGWCR0_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGWCR0_EL1);
    pub const DBGWVR1_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGWVR1_EL1);
    pub const DBGWCR1_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGWCR1_EL1);
    pub const DBGWVR2_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGWVR2_EL1);
    pub const DBGWCR2_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGWCR2_EL1);
    pub const DBGWVR3_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGWVR3_EL1);
    pub const DBGWCR3_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_DBGWCR3_EL1);
    pub const APIAKEYLO_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APIAKEYLO_EL1);
    pub const APIAKEYHI_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APIAKEYHI_EL1);
    pub const APIBKEYLO_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APIBKEYLO_EL1);
    pub const APIBKEYHI_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APIBKEYHI_EL1);
    pub const APDAKEYLO_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APDAKEYLO_EL1);
    pub const APDAKEYHI_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APDAKEYHI_EL1);
    pub const APDBKEYLO_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APDBKEYLO_EL1);
    pub const APDBKEYHI_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APDBKEYHI_EL1);
    pub const APGAKEYLO_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APGAKEYLO_EL1);
    pub const APGAKEYHI_EL1: SysReg = SysReg(hv_sys_reg_t_HV_SYS_REG_APGAKEYHI_EL1);
}

#[derive(Clone, Copy)] pub struct SimdReg(pub hv_simd_fp_reg_t);
pub mod simd {
    use super::*;
    pub fn q(n: u32) -> SimdReg { SimdReg(hv_simd_fp_reg_t_HV_SIMD_FP_REG_Q0 + n) } // Q0..Q31 contiguous
}

pub struct Vcpu { id: hv_vcpu_t, exit: *mut hv_vcpu_exit_t }
impl Vcpu {
    pub fn create(_vm: &Vm) -> Result<Vcpu, HvError> {
        let mut id: hv_vcpu_t = 0;
        let mut exit: *mut hv_vcpu_exit_t = std::ptr::null_mut();
        let cfg = unsafe { hv_vcpu_config_create() };
        check(unsafe { hv_vcpu_create(&mut id, &mut exit, cfg) })?;
        Ok(Vcpu { id, exit })
    }
    pub fn set_reg(&self, r: Reg, v: u64) -> Result<(), HvError> { check(unsafe { hv_vcpu_set_reg(self.id, r.0, v) }) }
    pub fn get_reg(&self, r: Reg) -> Result<u64, HvError> { let mut v=0; check(unsafe { hv_vcpu_get_reg(self.id, r.0, &mut v) })?; Ok(v) }
    pub fn set_sys(&self, r: SysReg, v: u64) -> Result<(), HvError> { check(unsafe { hv_vcpu_set_sys_reg(self.id, r.0, v) }) }
    pub fn get_sys(&self, r: SysReg) -> Result<u64, HvError> { let mut v=0; check(unsafe { hv_vcpu_get_sys_reg(self.id, r.0, &mut v) })?; Ok(v) }
    pub fn get_simd(&self, r: SimdReg) -> Result<u128, HvError> {
        let mut v: u128 = 0;
        check(unsafe { hv_vcpu_get_simd_fp_reg(self.id, r.0, &mut v) })?;
        Ok(v)
    }
    /// Install `v` in SIMD/FP register `r`.
    ///
    /// M48 Task 1. `hv_vcpu_set_simd_fp_reg` takes `hv_simd_fp_uchar16_t`, a 16-byte
    /// `ext_vector_type`, BY VALUE, and AAPCS64 passes a short vector in `v0`. bindgen maps the
    /// type to `u128`, which Rust passes in a general-register pair, so the framework installed
    /// whatever the host process last left in `v0`. That gave host-environment-dependent guest
    /// state: a node replay that diverged under one login environment and not another (walls.md
    /// §4 item 1). This calls the function by hand, with the value where the ABI puts it. Stable
    /// Rust has no vector FFI (`simd_ffi` is unstable), hence the asm. `get_simd` takes a pointer
    /// and was always right.
    pub fn set_simd(&self, r: SimdReg, v: u128) -> Result<(), HvError> {
        let (lo, hi) = (v as u64, (v >> 64) as u64);
        let f = hv_vcpu_set_simd_fp_reg as *const () as usize;
        let ret: u64;
        // SAFETY: a call to the framework function under its C signature: the vCPU in x0, the
        // register in w1, the vector in v0, the result in w0. `clobber_abi("C")` declares every
        // caller-saved register the callee may use (x0-x17, x30, v0-v7, v16-v31, and the upper
        // halves of v8-v15) clobbered. The block is not `nostack`, so the compiler keeps nothing
        // below sp and sp is call-aligned on entry.
        unsafe {
            core::arch::asm!(
                "fmov d0, {lo}",
                "mov v0.d[1], {hi}",
                "blr {f}",
                lo = in(reg) lo, hi = in(reg) hi, f = in(reg) f,
                inlateout("x0") self.id => ret, in("x1") r.0 as u64,
                clobber_abi("C"),
            );
        }
        check(ret as u32 as i32 as hv_return_t)
    }
    /// M52 §3i: mask or unmask the virtual timer's interrupt line. HVF masks it itself on an
    /// `EXIT_VTIMER`; the caller unmasks to re-arm.
    pub fn set_vtimer_mask(&self, masked: bool) -> Result<(), HvError> { check(unsafe { hv_vcpu_set_vtimer_mask(self.id, masked) }) }
    /// M52 §3i: the vCPU's virtual-count offset. The guest's virtual count is the host's
    /// `mach_absolute_time()` minus this.
    pub fn vtimer_offset(&self) -> Result<u64, HvError> { let mut v = 0; check(unsafe { hv_vcpu_get_vtimer_offset(self.id, &mut v) })?; Ok(v) }
    pub fn set_trap_debug_exceptions(&self, on: bool) -> Result<(), HvError> { check(unsafe { hv_vcpu_set_trap_debug_exceptions(self.id, on) }) }
    /// Run until VMEXIT. Returns (reason, esr_el2, far/ipa) copied out of the exit struct.
    pub fn run(&mut self) -> Result<Exit, HvError> {
        check(unsafe { hv_vcpu_run(self.id) })?;
        // `exit` points at HVF-owned memory populated by hv_vcpu_run; `exception` is a
        // plain struct (not a union), so reading its fields off the reference is safe.
        let e = unsafe { &*self.exit };
        Ok(Exit { reason: e.reason, syndrome: e.exception.syndrome,
                  virtual_address: e.exception.virtual_address })
    }
}
impl Drop for Vcpu { fn drop(&mut self) { unsafe { hv_vcpu_destroy(self.id); } } }

#[derive(Debug, Clone, Copy)]
pub struct Exit { pub reason: u32, pub syndrome: u64, pub virtual_address: u64 }
// Verified in spike: HV_EXIT_REASON_EXCEPTION == 1.
pub const EXIT_EXCEPTION: u32 = hv_exit_reason_t_HV_EXIT_REASON_EXCEPTION;
pub const EXIT_VTIMER: u32 = hv_exit_reason_t_HV_EXIT_REASON_VTIMER_ACTIVATED;
pub const EXIT_CANCELED: u32 = hv_exit_reason_t_HV_EXIT_REASON_CANCELED;
