//! Single steps without a VM exit, for the debugger.
//!
//! `Box_::step()` leaves the VM once for every instruction, which makes some 170,000 steps a second. Here the software-step
//! exception goes to the guest's own EL1 vector instead (`set_trap_debug_exceptions(false)`), where a few instructions count it
//! and return: some 25 million a second.
//!
//! It retires only ordinary instructions. Before anything else (an exclusive, a system call, a trap retrace emulates, a fault, a
//! page that isn't there yet, an armed breakpoint or watchpoint) it stops with the guest at EL0 on that instruction, and the
//! caller's next `step()` deals with it as it always has. So nothing that `step()` knows is known twice.
//!
//! Record and plain replay never come here, and nothing of it is part of the program: its pages are no `backings`, so no
//! snapshot, checkpoint or comparison of memory sees them, and the page tables of the program aren't touched.

use super::*;

/// The registers and the instruction before one step of a logged run.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StepRegs {
    pub x: [u64; 31],
    pub sp: u64,
    pub pc: u64,
    pub pstate: u64,
    pub word: u32,
    pad: [u32; 3],
}

const LOG_ENTRY: usize = std::mem::size_of::<StepRegs>();
const LOG_BYTES: usize = 64 * GRANULE;
const LOG_CAP: u64 = (LOG_BYTES / LOG_ENTRY) as u64;

// The pages, in the order they lie in: the handler, its data, the three tables that map them, the log.
const CODE: usize = 0;
const DATA: usize = 1;
const L1: usize = 2;
const L2: usize = 3;
const L3: usize = 4;
const LOG: usize = 5;
const PAGES: usize = LOG + LOG_BYTES / GRANULE;

/// Where the pages lie: the last of the L3 window. Stage 1 doesn't map the window for the program and nothing is ever placed there
/// (`STAGE1_UNMAPPED`, `range_is_free`), and the tables that do lie there grow from its other end.
const IPA: u64 = PT_L3_CEIL - (PAGES * GRANULE) as u64;

/// The L1 slot that maps them, the last of the 47-bit space. The program's own slots end at `L2_PAGES`.
const SLOT: usize = 2047;
const VA: u64 = (SLOT as u64) << 36;
/// Their mapping belongs to this ASID. The program's belongs to all, and it runs under 0, so a translation that is still cached
/// afterwards can't be used by it.
const ASID: u64 = 1 << 48;
const NG: u64 = 1 << 11;

// The handler's data, by offset.
const D_X0: usize = 0;
const D_X1: usize = 8;
const D_LEFT: usize = 16;
const D_LOG: usize = 24;
const D_PC: usize = 32;
const D_PSTATE: usize = 40;

/// The fewest steps worth a run, which has a fixed cost of about a dozen steps of `step()`.
const WORTH: u64 = 32;
/// The most steps `step()` is left alone for after runs that weren't.
const REST_MAX: u32 = 256;

// SP_EL1 is the data page. x0 and x1 are the only registers it uses, but for the log.
std::arch::global_asm!(
    // One atom for the linker, which may move or drop atoms: the labels inside it are `alt_entry`.
    ".globl _retrace_faststep",
    ".globl _retrace_faststep_read",
    ".globl _retrace_faststep_exit",
    ".globl _retrace_faststep_end",
    ".alt_entry _retrace_faststep_read",
    ".alt_entry _retrace_faststep_exit",
    ".alt_entry _retrace_faststep_end",
    ".p2align 2",
    "_retrace_faststep:",
    "stp x0, x1, [sp, #0]",
    "mrs x0, esr_el1",
    "lsr x0, x0, #26",
    "cmp x0, #0x32",            // a software step from EL0: the instruction retired
    "b.ne 9f",
    "ldr x0, [sp, #16]",
    "subs x0, x0, #1",
    "str x0, [sp, #16]",
    "mrs x0, elr_el1",          // kept, because the read below may fault and overwrite both
    "mrs x1, spsr_el1",
    "stp x0, x1, [sp, #32]",
    "b.eq 9f",
    "_retrace_faststep_read:",
    "ldr w1, [x0]",             // what runs next
    "ubfx w0, w1, #23, #7",     // a load or store exclusive, whose monitor an exception would clear
    "cmp w0, #0x10",
    "b.eq 9f",
    "ldr x0, [sp, #24]",
    "cbnz x0, 5f",
    "1:",
    "ldr x1, [sp, #40]",
    "orr x1, x1, #0x200000",    // SPSR.SS: one more
    "msr spsr_el1, x1",
    "ldp x0, x1, [sp, #0]",
    "eret",
    "5:",
    "stp x2, x3, [x0, #16]",
    "stp x4, x5, [x0, #32]",
    "stp x6, x7, [x0, #48]",
    "stp x8, x9, [x0, #64]",
    "stp x10, x11, [x0, #80]",
    "stp x12, x13, [x0, #96]",
    "stp x14, x15, [x0, #112]",
    "stp x16, x17, [x0, #128]",
    "stp x18, x19, [x0, #144]",
    "stp x20, x21, [x0, #160]",
    "stp x22, x23, [x0, #176]",
    "stp x24, x25, [x0, #192]",
    "stp x26, x27, [x0, #208]",
    "stp x28, x29, [x0, #224]",
    "str w1, [x0, #272]",
    "ldp x2, x3, [sp, #0]",
    "stp x2, x3, [x0, #0]",
    "mrs x1, sp_el0",
    "stp x30, x1, [x0, #240]",
    "ldp x2, x3, [sp, #32]",
    "stp x2, x3, [x0, #256]",
    "ldp x2, x3, [x0, #16]",
    "add x0, x0, #288",
    "str x0, [sp, #24]",
    "b 1b",
    "9:",
    "ldp x0, x1, [sp, #0]",
    "_retrace_faststep_exit:",
    "hvc #2",
    "_retrace_faststep_end:",
);

extern "C" {
    #[link_name = "retrace_faststep"]
    static HANDLER: u8;
    #[link_name = "retrace_faststep_read"]
    static HANDLER_READ: u8;
    #[link_name = "retrace_faststep_exit"]
    static HANDLER_EXIT: u8;
    #[link_name = "retrace_faststep_end"]
    static HANDLER_END: u8;
    fn sys_icache_invalidate(start: *mut libc::c_void, len: usize);
}

/// The handler follows the vector table in its page.
const HANDLER_AT: usize = 0x800;
/// The vector a synchronous exception from EL0 takes, and the one from EL1, which is only ever the read of what runs next.
const FROM_EL0: usize = 0x400;
const FROM_EL1: usize = 0x200;

fn offset_of(label: *const u8) -> u64 { (HANDLER_AT + (label as usize - &raw const HANDLER as usize)) as u64 }

/// The pages of the handler, mapped into the VM.
pub(crate) struct FastStep { mem: Backing }

impl FastStep {
    fn page(&self, i: usize) -> *mut u8 { unsafe { self.mem.host.add(i * GRANULE) } }

    fn data(&self, at: usize) -> u64 {
        // SAFETY: inside the data page, aligned, and the guest isn't running.
        unsafe { self.page(DATA).add(at).cast::<u64>().read_volatile() }
    }

    fn set_data(&self, at: usize, v: u64) {
        // SAFETY: as `data`.
        unsafe { self.page(DATA).add(at).cast::<u64>().write_volatile(v) }
    }

    fn make(vm: &Vm) -> FastStep {
        let (host, len) = alloc_pages(PAGES * GRANULE);
        let made = FastStep { mem: Backing { host, ipa: IPA, len } };
        // SAFETY: each write lies inside the page it names, and the handler (some 50 instructions) fits behind the vectors.
        unsafe {
            let code = made.page(CODE);
            let vectors = build_vector_table();
            std::ptr::copy_nonoverlapping(vectors.as_ptr(), code, vectors.len());
            let (from, end) = (&raw const HANDLER, &raw const HANDLER_END);
            std::ptr::copy_nonoverlapping(from, code.add(HANDLER_AT), end as usize - from as usize);
            code.add(FROM_EL0).cast::<u32>().write(0x1400_0000 | ((HANDLER_AT - FROM_EL0) / 4) as u32); // b
            sys_icache_invalidate(code.cast(), GRANULE);

            let table = |i: usize| std::slice::from_raw_parts_mut(made.page(i).cast::<u64>(), 2048);
            let ipa = |i: usize| IPA + (i * GRANULE) as u64;
            // The program's own slots, as `build_tables` fills them: they never change.
            for (i, e) in table(L1).iter_mut().take(L2_PAGES).enumerate() { *e = (PT_L2_IPA + (i * GRANULE) as u64) | DESC_TABLE; }
            table(L1)[SLOT] = ipa(L2) | DESC_TABLE;
            table(L2)[0] = ipa(L3) | DESC_TABLE;
            table(L3)[CODE] = ipa(CODE) | ATTR_TRAMP | NG | DESC_PAGE;
            table(L3)[DATA] = ipa(DATA) | ATTR_NONE | NG | DESC_PAGE;
            for (i, e) in table(L3).iter_mut().enumerate().take(PAGES).skip(LOG) { *e = ipa(i) | ATTR_NONE | NG | DESC_PAGE; }
        }
        vm.map(host, IPA, len, MemFlags::RWX).expect("hv_vm_map (faststep)");
        made
    }
}

/// How often runs are worth it, so that code full of what they stop at costs no more than it did.
#[derive(Default)]
pub(crate) struct Rest { left: u32, next: u32 }

impl Box_ {
    /// Retire up to `max` instructions, as many calls of `step()` would, and say how many. 0 is always a right answer, and so is any
    /// other number below `max`: what comes next is `step()`'s. A stop that is armed ends the run before its instruction.
    ///
    /// Only right after a `step()` that returned `Stop::Step`: the schedule and the timers are settled by then, and nothing before the
    /// trap that ends the window can change them.
    pub fn run_steps(&mut self, max: u64) -> u64 { self.fast_run(max, None) }

    /// `run_steps`, with what each instruction found when it ran: of a run of `n` steps the `n - 1` after the first, since the caller
    /// can read the first before it asks, and where the run ended after it.
    pub fn run_steps_logged(&mut self, max: u64, log: &mut Vec<StepRegs>) -> u64 {
        self.fast_run(max.min(LOG_CAP), Some(log))
    }

    /// Step the slow way only, to compare the two.
    pub fn set_fast_steps_for_test(&mut self, on: bool) { self.fast_off = !on; }

    /// The pages are given back where the program's tables need the room. Steps are slow from then on.
    pub(crate) fn make_room_for_l3(&mut self, next_l3: u64, pages: u64) {
        if next_l3 + pages * GRANULE as u64 <= IPA { return; }
        if let Some(f) = self.faststep.take() { self.vm.unmap(f.mem.ipa, f.mem.len).expect("hv_vm_unmap (faststep)"); }
    }

    fn fast_run(&mut self, max: u64, log: Option<&mut Vec<StepRegs>>) -> u64 {
        if self.fast_off || max < WORTH || self.excl.is_some() || self.next_l3 > IPA { return 0; }
        if self.fast_rest.left > 0 { self.fast_rest.left -= 1; return 0; }
        // A page that isn't there, or an exclusive, which is `step()`'s.
        if !self.insn_at(self.pc()).is_some_and(|w| w >> 23 & 0x7f != 0x10) { return 0; }
        if self.faststep.is_none() { self.faststep = Some(FastStep::make(&self.vm)); }
        let ran = self.fast_run_in_guest(max, log);
        self.fast_rest = if ran >= WORTH { Rest::default() } else {
            let next = (self.fast_rest.next * 2).clamp(1, REST_MAX);
            Rest { left: next, next }
        };
        ran
    }

    fn fast_run_in_guest(&mut self, max: u64, log: Option<&mut Vec<StepRegs>>) -> u64 {
        const KEPT: [hv_sys::SysReg; 8] = [sysreg::VBAR_EL1, sysreg::TTBR0_EL1, sysreg::SP_EL1, sysreg::MDSCR_EL1,
            sysreg::ELR_EL1, sysreg::SPSR_EL1, sysreg::ESR_EL1, sysreg::FAR_EL1];
        let kept = KEPT.map(|r| self.vcpu.get_sys(r).unwrap());
        let (ttbr0, mdscr) = (kept[1], kept[3]);
        assert_eq!(ttbr0, PT_L1_IPA, "the program's tables aren't where the copy of them was made from");
        let f = self.faststep.as_ref().expect("made by fast_run");
        let log_va = VA + (LOG * GRANULE) as u64;
        f.set_data(D_LEFT, max);
        f.set_data(D_LOG, if log.is_some() { log_va } else { 0 });

        let set = |r, v| self.vcpu.set_sys(r, v).unwrap();
        set(sysreg::VBAR_EL1, VA);
        set(sysreg::TTBR0_EL1, (IPA + (L1 * GRANULE) as u64) | ASID);
        set(sysreg::SP_EL1, VA + (DATA * GRANULE) as u64);
        set(sysreg::MDSCR_EL1, mdscr | MDSCR_SS);
        self.vcpu.set_trap_debug_exceptions(false).unwrap();
        let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
        assert!((cpsr >> 2) & 3 == 0, "a fast run from EL1, at pc {:#x}", self.pc());
        self.vcpu.set_reg(reg::CPSR, cpsr | PSTATE_SS).unwrap();

        let e = loop {
            let e = self.vcpu.run().expect("hv_vcpu_run (faststep)");
            if e.reason == EXIT_EXCEPTION { break e; } // a timer or a cancel is retrace's own, and may come anywhere, the handler included
        };

        // Where the program is: on the instruction that comes next, which hasn't run.
        let f = self.faststep.as_ref().expect("made by fast_run");
        let (pc, cpsr) = (self.vcpu.get_reg(reg::PC).unwrap(), self.vcpu.get_reg(reg::CPSR).unwrap());
        let in_guest = (cpsr >> 2) & 3 == 0;
        let (ec, sys) = (ec_of(e.syndrome), |r| self.vcpu.get_sys(r).unwrap());
        let mut retired = max - f.data(D_LEFT);
        let (at, pstate) = if in_guest {
            (pc, cpsr) // a fault the hypervisor took, from the program itself
        } else if matches!(ec, Ec::Hvc) && pc == VA + offset_of(&raw const HANDLER_EXIT) + 4 {
            let elr = sys(sysreg::ELR_EL1);
            // A system call's return address is behind it. Nothing else that comes here ran.
            (if matches!(ec_of(sys(sysreg::ESR_EL1)), Ec::Svc) { elr - 4 } else { elr }, sys(sysreg::SPSR_EL1))
        } else {
            // The read of what runs next faulted: its page isn't there yet. The step before it counted.
            let read = VA + offset_of(&raw const HANDLER_READ);
            let stage1 = matches!(ec, Ec::Hvc) && pc == VA + FROM_EL1 as u64 + 4 && sys(sysreg::ELR_EL1) == read;
            assert!(stage1 || pc == read, "faststep left the guest at pc {pc:#x}: {ec:?} (syndrome {:#x}, far {:#x}, ESR_EL1 {:#x}, ELR_EL1 {:#x})",
                e.syndrome, e.virtual_address, sys(sysreg::ESR_EL1), sys(sysreg::ELR_EL1));
            self.vcpu.set_reg(reg::x(0), f.data(D_X0)).unwrap();
            self.vcpu.set_reg(reg::x(1), f.data(D_X1)).unwrap();
            (f.data(D_PC), f.data(D_PSTATE))
        };
        if let Some(log) = log {
            // The last entry is of the instruction the run ended on, where that was tried and didn't retire.
            let n = (retired.saturating_sub(1)).min((f.data(D_LOG) - log_va) / LOG_ENTRY as u64) as usize;
            // SAFETY: the handler wrote `n` whole entries there, and it isn't running.
            log.extend_from_slice(unsafe { std::slice::from_raw_parts(f.page(LOG).cast::<StepRegs>(), n) });
            debug_assert_eq!(n as u64, retired.saturating_sub(1));
        }
        self.vcpu.set_reg(reg::PC, at).unwrap();
        self.vcpu.set_reg(reg::CPSR, pstate & !PSTATE_SS).unwrap();
        for (r, v) in KEPT.into_iter().zip(kept) { self.vcpu.set_sys(r, v).unwrap(); }
        self.vcpu.set_trap_debug_exceptions(true).unwrap();
        if self.fast_miscount { retired += 1; }
        retired
    }

    /// Count one step too many in every run: what the comparison with the slow way has to notice.
    pub fn miscount_fast_steps_for_test(&mut self) { self.fast_miscount = true; }
}
