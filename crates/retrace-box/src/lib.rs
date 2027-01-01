use hv_sys::{Vm, Vcpu, reg, sysreg, simd, MemFlags, EXIT_EXCEPTION, EXIT_VTIMER};
use retrace_arch::{decode_excl, ec_of, Ec, ExclInsn, SprrAccess, Unsupported, WallCategory};
use retrace_guest::Loaded;
use retrace_trace::{HostKevent, Regs, Region, WakeAt};

mod backings;
use backings::Backings;
mod cache;
pub use cache::{AuthSlot, DEFAULT_CACHE_PATH};
use cache::{walk_page, CacheMeta};

mod sig;
mod exec;
pub mod children;
mod record_children;
pub use record_children::{ChildRecording, RecordedChild, Unrecorded};
pub use exec::{decode_spawn, final_args_refusal, image_layout_refusal, script_argv, SHEBANG_MAX, ExecCall, ExecImage, ExecRefusal, FileAction, SpawnFail, SpawnPlan, SpawnTxn};
pub mod thread;
pub mod kq;
pub mod jit;
pub mod gkq;
mod net;
mod outside;
mod hostkq;
pub use net::{Park, ParkVerdict, TcpWrite};
pub use net::canon_addr;
pub mod iov;
pub mod psynch;
pub mod sleep;
pub mod sema;
mod shared;
pub mod timer;
mod excl;
mod faststep;
pub use faststep::StepRegs;
pub mod stall;
pub use excl::{Excl, SetBy};
/// M49 §3e: the store-exclusive rewrite (X1, X2), applied where the box stages code (X3).
mod xrewrite;
mod reclaim;
pub use reclaim::{ReclaimRing, NO_DEADLINE as RECLAIM_NO_DEADLINE};
pub use sig::{
    build_frame, choose_frame_base, decode_act, decode_stack, encode_oldact, encode_oldstack, oldstack_answer,
    sigreturn_token, Disposition, EntryRegs, FrameInput, NeonState, SigAction, SigTable,
    ThreadState, FRAME_LEN, FRAME_MCONTEXT_OFF, FRAME_SIGINFO_OFF, FRAME_SLACK, FRAME_UCONTEXT_OFF,
};

/// PSTATE bits a guest may set through its own signal frame: NZCV only.
///
/// The frame sits on the GUEST's stack, so `__ss.__cpsr` is guest-writable before `sigreturn`.
/// Restoring it verbatim into the resume PSTATE would let a guest select its own exception level.
/// This is the only place in M12 where guest-controlled bytes reach a system register.
///
/// Masking to the user bits and forcing EL0t coincide here, which is worth stating rather than
/// leaving as a coincidence: this guest runs at **EL0t**, whose mode bits are zero (`CPSR = 0` at
/// load — see `load_static`/`load_dynamic`). So zeroing everything outside NZCV lands exactly on
/// the guest's own legitimate execution state. A design that ran the guest at any other EL would
/// need to OR the trusted mode bits back in rather than rely on that.
pub const PSTATE_USER_MASK: u64 = 0xf000_0000;

pub const TRAMPOLINE_IPA: u64 = 0x0000_4000; // 16 KiB-aligned (hv_vm_map rejects 4 KiB alignment under the default granule)

/// The immediate of every `hvc` retrace writes into guest memory to leave the guest (the vector slot
/// heads and the TLBI stub's last word).
///
/// M64: never `#0`. Hypervisor.framework services an EL1 `hvc #0` itself, as an Arm SMCCC call, with no
/// VM exit, whenever the low 32 bits of x0 are in `0xC100_0000..=0xC1FF_FFFF` (SMC64 fast call, owner 1):
/// it writes x0 = 0xffff_ffff (NOT_SUPPORTED) and resumes at the next instruction. A guest syscall whose
/// `w0` lay in that window therefore fell through to the padding and was dispatched with `x0 = -1` on
/// record and replay alike. That is the M23 "fall-through" that was long left unexplained. A nonzero
/// immediate is never serviced, whatever x0 holds (measured with `hvcprobe.c`).
pub const HVC_EXIT_IMM: u16 = 2;
/// `hvc #2` — the instruction at each EL1 vector slot head; traps straight to EL2 so the VMM sees
/// every exception the guest takes.
const HVC_VECTOR_HEAD: u32 = 0xd400_0002 | ((HVC_EXIT_IMM as u32) << 5);
/// `hvc #1` — the instruction filling the rest of every slot. A slot is 0x80 bytes but only its
/// first 4 are the head, and the remaining 0x7c used to be left ZERO, which decodes as `UDF #0`.
///
/// M23 t1: execution occasionally fell through a slot head (measured ~0.27% of vector entries). M64
/// found the cause: HVF serviced the head's `hvc #0` as an SMCCC call when x0 was in its window (see
/// `HVC_EXIT_IMM`), and the head is now `hvc #2`, so none should occur; the recovery stays for any
/// other cause. Landing on `UDF #0` raised an undefined-instruction exception
/// **at EL1**, which overwrote ELR_EL1/SPSR_EL1 with the trampoline's own address and re-vectored to
/// VBAR+0x200 — destroying the original exception before any handler could read it, and reporting
/// `pc=0x4204`. That one misattribution accounted for 13 of the 20 Apple-system-binary failures in
/// the M22 breadth sweep. Padding that TRAPS keeps ESR_EL1/ELR_EL1 intact, so the dispatch simply
/// re-reads the still-valid exception and resumes.
///
/// The immediate is 1, not 0, on purpose: it is what distinguishes a fall-through from a genuine
/// vector entry at the VM exit (ESR_EL2 ISS), which is what makes fall-throughs *countable* — and a
/// silently self-healing recovery is exactly the failure a determinism oracle cannot see.
const HVC_VECTOR_PAD: u32 = 0xd400_0022;
/// The `HVC_VECTOR_PAD` immediate, as it appears in ESR_EL2's ISS field on a fall-through exit.
pub const VECTOR_PAD_IMM: u64 = 1;

/// Build the 16-slot EL1 vector table: `hvc #2` at each slot head, `hvc #1` filling the rest.
///
/// **One builder, deliberately.** There are two construction sites (`load_with_pac` and
/// `load_dynamic`) and `record-dyn` uses the second; while these were two copies of the same loop,
/// a change applied to only one was silently ineffective — a trap that cost four misdirected probes
/// during the M23 measurements. They now share this.
fn build_vector_table() -> Vec<u8> {
    let mut v = vec![0u8; 0x800];
    for slot in 0..16 {
        for w in 0..0x20 {
            let insn = if w == 0 { HVC_VECTOR_HEAD } else { HVC_VECTOR_PAD };
            v[slot * 0x80 + w * 4..slot * 0x80 + w * 4 + 4].copy_from_slice(&insn.to_le_bytes());
        }
    }
    v
}
pub const STACK_TOP_IPA:  u64 = 0x0002_0000;
// Dynamic-path constants (M1 static path is untouched). dyld is a PIE MH_DYLINKER at vmaddr 0,
// so it must be slid to a free base: 5 GiB is above the exe (~4 GiB) and below guest_mmap (8 GiB).
pub const DYLD_BASE: u64 = 0x1_4000_0000;      // 5 GiB slide for dyld
// The dynamic guest's stack. The TOP is load-bearing in a way the size is not: libstd's
// `install_main_guard` mmaps its stack-overflow guard page MAP_FIXED at
// `pthread_get_stackaddr_np() - pthread_get_stacksize_np()`, and macOS 26's libpthread reports the
// main thread's size as a CONSTANT 0x7fc000 (8 MiB minus one granule) — it calls
// `getrlimit(RLIMIT_STACK)` and then ignores the reply (measured: answering 0x10000000 instead of
// 0x40000 left the computed address bit-identical). Retrace cannot influence that subtrahend, so the
// top must leave room above it: at the old 2 MiB the subtraction UNDERFLOWED to 0xffffffffffa04000
// and the guard-page mmap was refused, which is what parked rung 1 (`hello_rust`) through M7 and M8.
//
// 40 MiB puts the computed guard page at 0x2004000 — just above PT_L3_CEIL (32 MiB), so it cannot
// collide with the L3 translation tables, and comfortably below the stack backing it guards. Only
// the top moved: the guard page lands in FREE address space and is mapped fresh on demand, so the
// stack itself stays 256 KiB and no per-syscall memory diff got any more expensive. (Backing a full
// 8 MiB instead was measured at ~1.7x on `hello_rust` and far worse across the dyld suite — the
// diff scales with total mapped memory.) `stack_geometry_tests` pins the arithmetic.
//
// Fidelity gap, unchanged and tracked as spec risk R3: the guest BELIEVES it has an 8 MiB stack
// while 256 KiB is backed, so a deep enough recursion faults on unmapped IPA instead of striking
// the guard page. That was equally true when the stack sat at 2 MiB.
const DYN_STACK_TOP:  u64 = 0x0280_0000;       // 40 MiB — above PT_L3_CEIL by libpthread's 0x7fc000
const DYN_STACK_SIZE: u64 = 0x0004_0000;       // 256 KiB
/// M51 §3f (R3): approximately the bytes `argv` and `envp` take in the start stack: each string with
/// its NUL, one pointer each, and the two terminators. It excludes the apple[] strings and the word
/// padding, which `START_ARGS_LIMIT`'s margin covers. The CLI compares it with the limit before it
/// creates the VM.
pub fn start_args_bytes(argv: &[String], envp: &[Vec<u8>]) -> usize {
    argv.iter().map(|a| a.len() + 1 + 8).sum::<usize>() + envp.iter().map(|e| e.len() + 1 + 8).sum::<usize>() + 16
}

/// M51 §3f (R3, t0 M9): the most arguments and environment the 256 KiB start stack (`DYN_STACK_SIZE`)
/// takes while leaving the program the stack its own code needs. Measured, not derived: under the
/// base binary `fc_stack_overflow` still overflowed cleanly (139, the stack guard) with up to 240 KiB
/// of argument strings; at 250 KiB the strings corrupted the layout (a crash in libc) and at 256 KiB
/// `build_start_stack` panicked (`attempt to subtract with overflow`). 128 KiB is the largest power
/// of two KiB below 240, and more than four times a developer's environment (3.3 KiB measured).
pub const START_ARGS_LIMIT: usize = 128 * 1024;
/// macOS 26 libpthread's main-thread stack size: 8 MiB minus one 16 KiB page. It calls
/// `getrlimit(RLIMIT_STACK)` and then IGNORES the reply — M8 measured that answering 0x10000000
/// instead of 0x40000 left libstd's computed guard address bit-identical, so retrace cannot
/// influence this subtrahend and must lay its geometry out around it.
pub const LIBPTHREAD_MAIN_STACK_SIZE: u64 = 0x7fc000;
/// The guest's BELIEVED stack bottom — where libstd's `install_main_guard` mmaps its guard page.
const GUARD_PAGE_IPA: u64 = DYN_STACK_TOP - LIBPTHREAD_MAIN_STACK_SIZE;   // 0x2004000
/// The believed-but-unbacked window M21 reserves: one granule ABOVE the guard page (so the guard
/// stays in free space and faults at stage 1), up to the real backed stack bottom.
const GUARD_TOP: u64 = GUARD_PAGE_IPA + GRANULE as u64;                    // 0x2008000
const DYN_STACK_BOTTOM: u64 = DYN_STACK_TOP - DYN_STACK_SIZE;              // 0x27C0000
pub const PTR_WINDOW_CAP: usize = 64 * 1024;
/// Bytes snapshotted immediately PAST a capped diff window, to detect a kernel write that ran
/// past it (M27).
///
/// One byte would suffice for contiguity — kernel writes into a destination buffer start at the
/// buffer and run forward, so an overrun always touches the first byte past the window. Sixty-four
/// is for confidence rather than coverage: a single byte matching its pre-image by chance is ~1/256
/// for random data and far likelier for the zero-heavy data a `.pyc` or a freshly zeroed page
/// contains, and the consequence of a miss is a silently incomplete recording.
pub const GUARD_BAND: usize = 64;
// Bump-allocation base for guest_mmap / mach_vm allocations: 40 GiB. Within the 40-bit (1 TiB)
// IPA space and ABOVE the loaded segments (~4-5 GiB), the demand-paged shared-cache window
// [SHARED_REGION_START, Box_::shared_region_end), AND libmalloc's FIXED 24-GiB nano "pointer range"
// reservation [NANO_BAND_START, NANO_BAND_END). The last is critical: libmalloc reserves that
// band and then commits nano sub-ranges at EXACT addresses inside it, both with the ANYWHERE bit
// CLEAR (`_nano_common_map_vm_space` in nano_malloc_common.c) — i.e. plain FIXED placement, not a
// hinted-ANYWHERE request. Retrace's FIXED map path (`unmap_overlapping` + map) never consults
// `range_is_free`, so nano's commits are unaffected by whether `range_is_free` treats reservations
// as occupied (see M2-carveout, which made `range_is_free` reservation-aware for ANYWHERE placement
// only — `nano_fixed_commit_lands_at_requested_base_inside_a_reservation` in
// crates/retrace-box/tests/carveout.rs is the regression guard). If the bump allocator's IPAs fell
// inside the band, an early dyld allocation would still occupy a nano sub-range and nano's FIXED
// commit there would unmap-and-overwrite it — leaving libmalloc's nano zone pointing at the wrong
// page (wild-pointer abort). Basing bumps ABOVE the band keeps it pristine for libmalloc.
pub const NANO_BAND_START: u64 = 0x4_0000_0000;
pub const NANO_BAND_END:   u64 = 0xA_0000_0000; // 0x4_0000_0000 + 0x6_0000_0000 (24 GiB)
pub const MMAP_BASE: u64 = NANO_BAND_END;
const GRANULE: usize = 0x4000; // 16 KiB default granule
// The dyld shared cache is mapped into every process (a nested VM submap) in this fixed VA window
// (~6 GiB base + boot slide, up to ~11.6 GiB). dyld reads/executes it directly at these addresses,
// so the guest needs it in stage-2. We do NOT forward the cache-mapping syscall; instead we
// DEMAND-PAGE: on a guest stage-2 fault in this window, copy the corresponding page from retrace's
// own (identical, read-only) cache mapping into an anon backing at the same IPA. The cache's exec
// regions' stage-1 attributes are pre-set to ATTR_CODE at load (see host_exec_regions) so a text
// fault is a pure stage-2 translation fault and demand-paging needs no runtime promotion / TLBI.
pub const SHARED_REGION_START: u64 = 0x1_8000_0000;
/// The smallest end the window has (6 GiB past its start): macOS 26's whole cache fits inside it.
/// The box's own end is `Box_::shared_region_end`, which is this or the host cache's end if that is
/// past it (M57: macOS 27's cache ends at 0x3_4BB2_8000).
pub const SHARED_REGION_END_MIN: u64 = 0x3_0000_0000;

/// The window's end for a cache at `[base, base + size)`: the constant, or the cache's end rounded
/// up to 32 MiB (the granule the box places things on) when that is past it.
pub fn shared_region_end_for(base: u64, size: u64) -> u64 {
    SHARED_REGION_END_MIN.max(base.saturating_add(size).next_multiple_of(0x200_0000))
}
// The kernel maps a read-only "commpage" of CPU capabilities / cached timing into every process
// at this fixed high VA; dyld reads it during early init. It is within the guest IPA identity space
// (block 2047, a default RW/non-exec data block) but not in the guest's stage-2, so load_dynamic
// stages a FROZEN anon copy of the host commpage here (one granule). Freezing a copy — not the
// live kernel page — makes record and replay read identical bytes; the copy is captured in the
// initial snapshot, so restore re-maps it and replay diverges nowhere.
pub const COMMPAGE_IPA: u64 = 0x0000_000F_FFFF_C000;
/// M46: `_COMM_PAGE_TIMEBASE_OFFSET` (xnu `osfmk/arm/cpu_capabilities.h`): what the guest's
/// `mach_absolute_time` adds to the counter it reads (t0 M1(c)). The commpage is a copy frozen at
/// load and restored from the snapshot, so this word is identical on every rebuild path.
const COMMPAGE_TIMEBASE_OFFSET_IPA: u64 = COMMPAGE_IPA + 0x88;
/// M54 t0b: pin the frozen commpage copy's `_COMM_PAGE_TIMEBASE_OFFSET` (`COMMPAGE_TIMEBASE_OFFSET_IPA`)
/// to 0. The live word is -(the host's accumulated sleep time) in ticks. The guest's
/// `mach_absolute_time` is `synthetic_tsc + this` and `synthetic_tsc` starts at 2^32, so a host that
/// has slept more than 2^32 ticks (~3 min) wrapped the guest clock below zero and broke every timed
/// wait that compares or converts it (fc_sw_sleep, fc_rs_threads). `Box_::timebase_offset` reads the
/// same word back from guest memory, so the write and read sides share one constant. Only this word
/// is pinned: `+0x98` (the continuous-time offset) is a positive sleep total that never wraps and
/// rides in the snapshot, so it stays as the host has it (Ruling T0b-a).
pub fn pin_commpage_timebase_offset(granule: &mut [u8]) {
    let at = (COMMPAGE_TIMEBASE_OFFSET_IPA - COMMPAGE_IPA) as usize;
    granule[at..at + 8].fill(0);
}

/// M54 t1: what `stage_image` returns; the start writes it to the new vCPU (`start_sysregs`), exec
/// (t3) to the live one.
struct StagedImage { sp: u64, entry: u64, ttbr0: u64, l2_host: *mut u8, next_l3: u64, pac: bool, cache: CacheMeta }

/// M48 §2c: the two commpage words `pthread_jit_write_protect_np` loads and `msr`s into
/// `S3_6_C15_C1_5` (`pthread-jit-disasm.txt`): `+0x110` write-enables the thread's `MAP_JIT`
/// pages and `+0x118`, eight bytes on, protects them (t0 M1(c)). Frozen with the rest of the
/// commpage, so record and replay admit the same two values (R2).
const COMMPAGE_SPRR_IPA: u64 = COMMPAGE_IPA + 0x110;
// A second commpage-region page the kernel maps just below the data commpage (dyld reads it in
// early init). Same treatment: freeze a host copy. Both pages are one granule each.
pub const COMMPAGE2_IPA: u64 = 0x0000_000F_FFFF_4000;
// Thread-pointer TSD block. The kernel points TPIDRRO_EL0 at the main thread's thread-specific
// data; dyld/libSystem read it (errno slot, pthread self) via `mrs x, TPIDRRO_EL0; ldr .., [x,#N]`.
// We stage a zeroed region and set TPIDRRO_EL0 to `TSD_IPA` in load_dynamic AND restore, so record
// and replay share the same thread pointer. Fixed IPA so restore can re-establish it without
// threading the value through the snapshot. The thread pointer points into the MIDDLE of the
// staged region [TSD_REGION_BASE, TSD_REGION_BASE+TSD_REGION_SIZE): libpthread/libplatform touch
// both positive TSD-key slots (`[tp,#+N]`) AND negative pthread-struct fields (`[tp,#-N]`, observed
// as low as tp-0xE0), so the backing must span generously below and above tp. The whole region sits
// in block 0's free area below the sign scratch (0x40000) and above the stack (0x1C000).
// TPIDR_EL0 is a SEPARATE register and is NOT a second TSD pointer: macOS 26 reads the guest's
// current CPU number from TPIDR_EL0[11:0] and cluster number from TPIDR_EL0[>=12] (see the
// set-sys call sites in load_dynamic/restore for the full rationale); it is set to 0 (cpu 0 /
// cluster 0), never to `TSD_IPA` (M2-cpuid).
pub const TSD_IPA: u64 = 0x0003_0000;
const TSD_REGION_BASE: u64 = 0x0002_8000; // 0x8000 below tp
const TSD_REGION_SIZE: u64 = 0x0001_0000; // 4 granules; tp = TSD_IPA sits 0x8000 into it
// Deterministic synthetic timebase: an emulated timebase MRS (Apple fast counter / CNTVCT)
// advances SYNTH_TSC_START by SYNTH_TSC_STRIDE per read (yields and idle jumps move it too). Identical on record & replay
// (both re-execute the same reads from the same entry), so timing dyld folds into memory can't
// diverge. Monotonic and nonzero so a delta is always positive.
const SYNTH_TSC_START:  u64 = 0x0000_0001_0000_0000;
/// What one emulated timebase read moves the synthetic clock, in ticks of the guest's 24 MHz timebase:
/// 5, about 208 ns. M52 §3h, C9's rule: no measured binary's guest time may outrun its native wall
/// time. The binding row is memchr's test suite under `--test-threads=1`, 23 459 070 reads against
/// 5.759 s native (min of 7; re-timed alone at 5.87-6.00 s), so the largest admissible stride is
/// `floor(5.759 * 24e6 / 23 459 070) = 5`; at 5 its guest time is 4.89 s. Every other measured binary
/// has at least 4.6x headroom (rand 23, serde 32, builder 35, the rest 64 or more). It was 0x2400 =
/// 9216 ticks (about 384 us), which made a suite that reads the clock often see time run hundreds of
/// times fast (libtest's "running for over 60 seconds" warning).
///
/// The safer error (spec §3h): a smaller stride undercounts the time compute takes between reads, so
/// a timeout fires later than native's on the monotonic clock, never earlier. The cost: a guest that busy-waits on the
/// clock makes one VM exit per 5 ticks, so a 100 ms wait is about 480 000 reads, roughly 0.5 s of
/// host time. That is the documented speed limit, and §3h says speed never overrides the rule.
pub const SYNTH_TSC_STRIDE: u64 = 5;

/// M52 §3i: how long a thread may run without blocking, while others are ready, before the
/// recorder names it on stderr.
pub const STALL_AFTER_SECS: u64 = 20;

extern "C" { fn mach_absolute_time() -> u64; }

/// The host clock. Two uses, both on record: the stall watch (control-plane, decides only whether one
/// stderr line prints), and since M62 the duration of each host call that forwards a guest call, which
/// reaches the trace through `Event::Syscall::clock` and advances the guest's clock identically on
/// record and replay (`take_host_clock`, `advance_clock`). Replay never calls it: it reads the recorded
/// value. `clippy.toml` bans `Instant::now`; this call is the one deliberate, documented exception.
fn host_ticks() -> u64 { unsafe { mach_absolute_time() } }

/// M57 §3c: the guest IPA width. 40 bits (1 TiB): macOS 27's xzone malloc reserves a 24 GiB range group at an address
/// it draws from entropy above 0x70_0000_0000 and commits segments in it FIXED (native-xzm-vmlog.txt, M0 wall 3).
pub const IPA_BITS: u32 = 40;
pub const IPA_LIMIT: u64 = 1 << IPA_BITS;
/// One L2 page per 64 GiB L1 slot, contiguous, so the existing `l2[ipa / BLK]` indexing reaches all of `IPA_LIMIT`.
const L2_PAGES: usize = 1 << (IPA_BITS - 36);
const L2_ENTRIES: usize = 2048 * L2_PAGES;
/// The L2 array, at the base of the old L3 window (spec §3c).
pub const PT_L2_IPA: u64 = 0x0080_0000;
/// The single L2 page before M57. Nothing lives there now; it stays unmapped at stage 1, so the holes a guest can see are unchanged.
const PT_L2_OLD_IPA: u64 = 0x8000;
pub const PT_L1_IPA:  u64 = 0xC000;           // L1 table (TTBR0 target under the 47-bit VA); one
                                              // 16 KiB page, L1[0..L2_PAGES] valid (-> L2 pages).
// L3 tables live at 8 MiB..32 MiB inside block 0 (above the stack IPA at 0x1C000, below the
// 32 MiB block boundary), so they're identity-covered by block 0's own L3 (block 0 is already
// L3-promoted for the trampoline). ~1500 tables' worth of room; bump by GRANULE per promoted block.
pub const PT_L3_BASE: u64 = PT_L2_IPA + (L2_PAGES * GRANULE) as u64;
const PT_L3_CEIL: u64 = 0x0200_0000;          // 32 MiB block boundary
// M49 F3 (spec §3d, R3): the IPA ranges stage 1 does not map: page 0 (a NULL access then takes the
// stage-1 fault native takes, so a call through NULL is SIGSEGV, not a permission fault's SIGBUS),
// retrace's L2 array and L1 page (a guest store there used to rewrite retrace's own tables:
// `faults-retrace.txt`, store @0x8000, then the single L2 page), the vacated old L2 page, and the L3 window. All sit in block 0, whose L3 table
// `build_tables` creates for the trampoline. The hardware walker reads the tables by IPA, never
// through stage 1, so unmapping them at stage 1 costs nothing (t0 M4). `range_is_free` keeps every
// placement out of them, and `set_region_attr` refuses to map them again.
const STAGE1_UNMAPPED: [(u64, u64); 3] =
    [(0, TRAMPOLINE_IPA), (PT_L2_OLD_IPA, PT_L1_IPA + GRANULE as u64), (PT_L2_IPA, PT_L3_CEIL)];
// arm64e data-pointer PAC placement: TBI0(bit37)+TBID0(bit51) match Apple's user TCR so a signed
// DATA pointer's PAC lands in [54:47] with the top byte (incl. bit 63) preserved = 0. Without TBI
// the 47-bit-VA PAC field spans [63:56]∪[54:47]; a re-signed class_data_bits pointer then sets
// bit 63, which objc reads as FAST_IS_RW_POINTER (isRealized) → spurious already-realized →
// validateAlreadyRealizedClass fatal. See docs/.../2026-07-14-retrace-m2-tbi-design.md.
/// TCR_EL1.IPS ([34:32]) for `IPA_BITS`: 0b001 is 36 bits, 0b010 is 40.
const TCR_IPS: u64 = match IPA_BITS { 36 => 0b001, 40 => 0b010, _ => panic!("IPA_BITS must be 36 or 40") };
const TCR_EL1_V:  u64 = 0x8_0020_0080_B511 | (TCR_IPS << 32);   // +TBI0+TBID0, T0SZ=17, TG0=16K, WBWA, inner-share, EPD1
const MAIR_EL1_V: u64 = 0xFF;                 // attr0 = Normal WBWA
// base 0x30d00800 + M(1) + C(4) + I(0x1000) + DZE(0x4000) + UCI(0x0400_0000). PAC is NOT in the
// base: it is per-guest (see below). DZE(14) is SET so EL0 `DC ZVA` executes natively instead of
// trapping to EL1 with EC 0x18: Apple's `_platform_memset` issues `DC ZVA` above a size threshold,
// and CPython's allocator hits that threshold at startup (M25-cpython). UCI(26) is SET for the
// same reason (M48 §11b item 3, R8): `sys_icache_invalidate` issues EL0 `IC IVAU` per 64-byte line
// after V8 writes JIT code (walls.md §1 row 5, t0 M1(b)). UCI also un-traps EL0 `DC CVAU`,
// `DC CIVAC`, `DC CVAC` and `DC CVAP`; a guest issuing them is harmless, since they run natively on
// the vCPU and need no emulation. UCT(15) stays CLEAR: t0 M1(b) found no `CTR_EL0` read in
// `sys_icache_invalidate`, so an EL0 `CTR_EL0` read still traps with EC 0x18 and fails loud, and
// none was measured. SA0(4) is SET (M51 §3b, t0 M10): an EL0 load or store through a misaligned SP
// faults with EC 0x26, as natively (SIGBUS); clear, the vCPU ran it.
const SCTLR_MMU_ON_BASE: u64 = 0x30d0_0800 | 1 | 4 | 0x10 | 0x1000 | 0x4000 | 0x0400_0000;
// EnIA(31) | EnIB(30) | EnDA(27) | EnDB(13)
const SCTLR_PAC_EN: u64 = 0x8000_0000 | 0x4000_0000 | 0x0800_0000 | 0x2000;

/// The main executable's load address. Every guest this repo builds links `__TEXT` at
/// `0x1_0000_0000`, and replay has NO independent way to learn it — a snapshot is a flat set of IPA
/// regions with no Mach-O in sight. Naming it makes the one assumption `pac_posture_from_memory`
/// rests on explicit and checkable instead of buried.
pub const EXE_BASE: u64 = 0x1_0000_0000;

/// The `bsdthread_register` feature word retrace reports to the guest.
///
/// **Synthesized, never the host's.** The host is retrace's own already-registered process, so its
/// answer describes retrace, not the guest — the same category error as M10's fd table and M11's
/// signal dispositions. A fixed constant is also what makes this deterministic for free: both runs
/// compute the identical value with nothing recorded (symmetry rule 2's argument, applied to a
/// return value rather than an instruction).
///
/// The value is not arbitrary. It is the SMALLEST word satisfying every gate measured in the
/// shipped binaries (see the test beside this constant for the four, each with its address).
/// Bit 7 is deliberately CLEAR: with it set, libdispatch additionally registers
/// `_dispatch_workloop_worker_thread`, and the workloop path is out of M18's scope.
pub const WORKQ_FEATURE_WORD: u32 = 0x4000_005E;

/// **The one derivation.** All four SCTLR install sites go through this (directly, or through the
/// two wrappers below). macOS enables pointer authentication per process, only for `arm64e` main
/// executables — a plain-`arm64` process sees `PAC*`/`AUT*` as NOPs and `BRAA`/`BLRAA` as
/// `BR`/`BLR`. retrace must match, or arm64e cache code and plain-arm64 client code disagree about
/// whether a pointer carries a signature (M7's wall).
pub fn pac_posture(cpusubtype: u32) -> bool {
    (cpusubtype & 0x00ff_ffff) == retrace_arch::CPU_SUBTYPE_ARM64E
}

/// SCTLR_EL1 for a guest with the given posture. Never build this value ad hoc.
fn sctlr_mmu_on(pac_enabled: bool) -> u64 {
    SCTLR_MMU_ON_BASE | if pac_enabled { SCTLR_PAC_EN } else { 0 }
}

/// Re-derive the posture from a snapshot's own memory — `restore()`'s only route, since its inputs
/// are `(regions, regs)` and `Regs` is `{x[31], pc, sp_el0, cpsr}`. Pure: `parse_macho` maps
/// `__TEXT` from `fileoff == 0`, so the mach header is genuinely in guest memory and therefore in
/// the snapshot, and record and replay cannot disagree about bytes the trace must contain anyway.
///
/// FAILS LOUD and NEVER defaults. A silent PAC-off fallback is indistinguishable from correct for
/// every guest this repo can build today (all plain arm64), so it would hide a broken derivation at
/// exactly the moment an arm64e guest arrives.
fn pac_posture_from_memory(regions: &[Region]) -> bool {
    let hdr = regions.iter()
        .find(|r| r.ipa <= EXE_BASE && EXE_BASE + 12 <= r.ipa + r.bytes.len() as u64)
        .unwrap_or_else(|| panic!(
            "no snapshot region covers EXE_BASE {EXE_BASE:#x}; refusing to guess a PAC posture"));
    let o = (EXE_BASE - hdr.ipa) as usize;
    let magic = u32::from_le_bytes(hdr.bytes[o..o+4].try_into().unwrap());
    assert_eq!(magic, 0xfeed_facf,
        "no MH_MAGIC_64 at EXE_BASE {EXE_BASE:#x} (found {magic:#x}) — refusing to guess a PAC posture");
    pac_posture(u32::from_le_bytes(hdr.bytes[o+8..o+12].try_into().unwrap()))
}

/// Re-derive the guest's stack geometry `(top, size)` from a snapshot's own memory — the twin of
/// `pac_posture_from_memory`, and for the same reason: `restore()` gets only `(regions, regs)`.
///
/// `restore()` rebuilds BOTH load paths (a static `record` trace AND a dynamic `record-dyn` one),
/// and their stacks differ — one granule below `STACK_TOP_IPA` vs `DYN_STACK_SIZE` below
/// `DYN_STACK_TOP`. Hardcoding either here would make the other path lie on replay, which under
/// M8-stack is not a cosmetic wrong answer: the `kern.usrstack64` replay mirror recomputes its reply
/// from this geometry and byte-compares it against the recording, so a wrong path would surface as a
/// divergence. The two stack backings sit at disjoint IPAs, so the region list names the path
/// unambiguously.
///
/// FAILS LOUD and NEVER defaults, exactly like `pac_posture_from_memory`: guessing a stack top is
/// how the guest ends up believing a lie about its own address space in the first place.
fn stack_geometry_from_memory(regions: &[Region]) -> (u64, u64) {
    let covers = |base: u64, size: u64| regions.iter()
        .any(|r| r.ipa == base && r.bytes.len() as u64 >= size);
    let dynamic = covers(DYN_STACK_TOP - DYN_STACK_SIZE, DYN_STACK_SIZE);
    let static_ = covers(STACK_TOP_IPA - GRANULE as u64, GRANULE as u64);
    match (dynamic, static_) {
        (true, false) => (DYN_STACK_TOP, DYN_STACK_SIZE),
        (false, true) => (STACK_TOP_IPA, GRANULE as u64),
        _ => panic!("cannot identify the guest's stack in the snapshot \
                     (dynamic={dynamic}, static={static_}); refusing to guess a stack geometry"),
    }
}
// CPACR_EL1.FPEN = 0b11 (bits [21:20]): EL0 and EL1 may use FP/SIMD without trapping. dyld's
// early code uses NEON (memcpy, hashing); without this an FP access traps EC=0x07.
const CPACR_FP_ON: u64 = 0x3 << 20;

// Software single-step (M3). Both bits must be set together to arm one step, and cleared after,
// so run()/forward never step: MDSCR_EL1.SS enables the step state machine, PSTATE.SS makes the
// next instruction the one that completes before the step exception fires.
const PSTATE_SS: u64 = 1 << 21; // PSTATE/SPSR software-step bit
const MDSCR_SS:  u64 = 1 << 0;  // MDSCR_EL1.SS

/// M42 §3c: the syndromes of the debug stops raised at an emulated store-exclusive:
/// - EC 0x30 is a breakpoint from a lower EL, and EC 0x34 a watchpoint from a lower EL;
/// - IL is set, and so is WnR for the watch.
///
/// Every consumer reads only `ec_of(esr)` (`advance`, `step_watched`, `step_armed`).
const ESR_RAISED_BP: u64 = (0x30 << 26) | (1 << 25);
const ESR_RAISED_WATCH: u64 = (0x34 << 26) | (1 << 25) | (1 << 6);

/// M42 §3e (plan R10): the most instructions `run()` steps to finish a pair before resuming
/// natively. It is the §3d scan bound, and gdb's.
const PAIR_STEP_BOUND: usize = 16;

// Hardware instruction breakpoints (M3 debugger `continue`/reverse scans). MDSCR_EL1.MDE gates the
// whole HW breakpoint/watchpoint machine; DBGBCRn = 0x1E5 arms slot n: E=1 (bit0), PMC=0b10 (EL0,
// bits1-2), BAS=0b1111 (bits5-8) — matched empirically in the sstep spike (F3).
const MDSCR_MDE: u64 = 1 << 15;
const DBGBCR_ARM: u64 = 0x1E5;
// The 6 (DBGBVRn, DBGBCRn) comparator pairs, indexed by slot.
const HW_BREAKPOINT_SLOTS: [(hv_sys::SysReg, hv_sys::SysReg); 6] = [
    (sysreg::DBGBVR0_EL1, sysreg::DBGBCR0_EL1),
    (sysreg::DBGBVR1_EL1, sysreg::DBGBCR1_EL1),
    (sysreg::DBGBVR2_EL1, sysreg::DBGBCR2_EL1),
    (sysreg::DBGBVR3_EL1, sysreg::DBGBCR3_EL1),
    (sysreg::DBGBVR4_EL1, sysreg::DBGBCR4_EL1),
    (sysreg::DBGBVR5_EL1, sysreg::DBGBCR5_EL1),
];

// Hardware write-watchpoints (M5 debugger `watch`). DBGWCR_BASE = E=1 (bit0) | PAC=0b10 EL0-only
// (bits2:1) | LSC=0b10 store-only (bits4:3); the per-watch BAS byte-select mask goes in bits 12:5.
// 4 comparator pairs on this silicon (hvprobe), vs 6 breakpoints.
const DBGWCR_BASE: u64 = 0x15;
const HW_WATCHPOINT_SLOTS: [(hv_sys::SysReg, hv_sys::SysReg); 4] = [
    (sysreg::DBGWVR0_EL1, sysreg::DBGWCR0_EL1),
    (sysreg::DBGWVR1_EL1, sysreg::DBGWCR1_EL1),
    (sysreg::DBGWVR2_EL1, sysreg::DBGWCR2_EL1),
    (sysreg::DBGWVR3_EL1, sysreg::DBGWCR3_EL1),
];

// Fixed PAC keys (arbitrary constants; identical on record & replay => deterministic signing).
const PAC_KEYS: [(hv_sys::SysReg, u64); 10] = [
    (sysreg::APIAKEYLO_EL1, 0x5245545241434531), (sysreg::APIAKEYHI_EL1, 0x4D325350494B4559),
    (sysreg::APIBKEYLO_EL1, 0x0badc0de0badc0de), (sysreg::APIBKEYHI_EL1, 0xfeedface_feedface),
    (sysreg::APDAKEYLO_EL1, 0x1111111122222222), (sysreg::APDAKEYHI_EL1, 0x3333333344444444),
    (sysreg::APDBKEYLO_EL1, 0x5555555566666666), (sysreg::APDBKEYHI_EL1, 0x7777777788888888),
    (sysreg::APGAKEYLO_EL1, 0x99999999aaaaaaaa), (sysreg::APGAKEYHI_EL1, 0xbbbbbbbbcccccccc),
];

// --- Guest signing oracle (M2-cache Task 4) ---
// Two anon scratch pages, lazy-init'd on the first sign_slots/authenticate, at fixed reserved IPAs
// in block 0's free area [TSD_end 0x34000, PT_L3_BASE 0x800000) — clear of trampoline (0x4000),
// the stack (0x1C000), TSD (0x30000), dyn stack (40 MiB), the L2 array and PT_L3 (0x800000+), segments (>=4GiB),
// mmap (>=16GiB), and the cache (>=6GiB). W^X: the STUB page is code (RO+exec, ATTR_CODE) — a fresh
// IPA promoted via set_region_exec; the TABLE page is data (RW+non-exec, block 0's default
// ATTR_DATA). Executing a writable page would HANG hv_vcpu_run (Apple-Silicon W^X). Both anon
// (SPTM: never file-backed).
const SIGN_STUB_IPA:  u64 = 0x0004_0000; // 256 KiB: the signing stub (RO+exec)
const SIGN_TABLE_IPA: u64 = 0x0004_4000; // 272 KiB: the (value, modifier, op) I/O table (RW+non-exec)
// Table entry: value(8) + modifier(8) + op(8). The stub writes the pac*/aut* result back over the
// value field (offset 0). At 24 B/entry a 16 KiB table page holds up to SIGN_CHUNK entries; larger
// batches are processed in successive runs (see run_pac_batch's chunk loop).
const PAC_ENTRY_BYTES: usize = 24;
const SIGN_CHUNK: usize = GRANULE / PAC_ENTRY_BYTES; // 682 entries per 16 KiB table page
// Per-entry op selector (bit1 = authenticate, bit0 = DA/data key), matched by the stub's tbnz
// dispatch: 0=pacia, 1=pacda, 2=autia, 3=autda. A/family only (the v5 cache uses IA/DA).
const OP_PACIA: u64 = 0;
const OP_PACDA: u64 = 1;
const OP_AUTIA: u64 = 2;
const OP_AUTDA: u64 = 3;
// Safety net for the stub's own run() loop: a correct stub reaches its terminating `svc` in ONE
// hv_vcpu_run (its per-entry loop never exits to EL2 until done), so any higher count means a bug.
const SIGN_STUB_BOUND: u32 = 8;
// The signing stub, hand-assembled (each pac*/aut* encoding checked against clang's output on
// macOS). x9 = table IPA, x10 = entry count; runs at EL0 (ATTR_CODE is EL0-exec) and
// ends with `svc #0` (EL0 cannot HVC) → trampoline → EL2. Uses GPRs + the table only (no stack).
//   loop: cbz x10,done; ldr x0,[x9]; ldr x1,[x9,#8]; ldr x2,[x9,#16]
//         tbnz w2,#1,is_auth; tbnz w2,#0,do_pacda; pacia x0,x1; b store
//   do_pacda: pacda x0,x1; b store
//   is_auth:  tbnz w2,#0,do_autda; autia x0,x1; b store
//   do_autda: autda x0,x1
//   store: str x0,[x9]; add x9,x9,#24; sub x10,x10,#1; b loop
//   done: svc #0
const SIGN_STUB: [u32; 19] = [
    0xb400_024a, 0xf940_0120, 0xf940_0521, 0xf940_0922,
    0x3708_00c2, 0x3700_0062, 0xdac1_0020, 0x1400_0007,
    0xdac1_0820, 0x1400_0005, 0x3700_0062, 0xdac1_1020,
    0x1400_0002, 0xdac1_1820, 0xf900_0120, 0x9100_6129,
    0xd100_054a, 0x17ff_ffef, 0xd400_0001,
];

// --- Guest TLBI oracle (M9 t2) ---
// The TLBI stub page. W^X: RO + EL1-exec (ATTR_TRAMP) — `tlbi` is an EL1 instruction, so this
// CANNOT share the sign stub's ATTR_CODE page (ATTR_CODE sets PXN: EL0-exec, EL1 no-exec).
pub const TLBI_STUB_IPA: u64 = 0x0004_8000; // 288 KiB: a fresh IPA the guest never translates

// --- The VMM scratch window (M13 t7) ---
// The three scratch IPAs above (sign stub, sign table, TLBI stub) are contiguous, and every one of
// them is mapped LAZILY — on the first sign/authenticate or the first flush. Until then they are
// absent from `backings`, so `range_is_free` saw them as free and an ANYWHERE placement could be
// handed an extent straddling them; the later lazy `hv_vm_map` then failed with HV_ERROR because the
// guest already owned the IPA. That is not hypothetical: libsystem's thread-stack
// `mach_vm_allocate(ANYWHERE, 0x408000)` lands at 0x38000 on the dynamic path and covers all three.
// It stayed latent only because nothing forced the TLBI stub to be created AFTER such an allocation
// until M13 made `mprotect(PROT_NONE)` flush for real.
//
// Reserving the window as a forbidden range keeps the stubs lazy while making their addresses truly
// theirs, and it is a pure function of constants — identical on record and replay, so first-fit's
// determinism argument is unchanged.
const SCRATCH_RESERVED_START: u64 = SIGN_STUB_IPA;
const SCRATCH_RESERVED_END:   u64 = TLBI_STUB_IPA + GRANULE as u64; // 0x4C000, exclusive
// Safety net for the stub's own run loop: a correct stub reaches its terminating `hvc` in ONE
// hv_vcpu_run, so any higher count means a bug.
const TLBI_STUB_BOUND: u32 = 4;
// The TLBI stub, hand-assembled. Encodings verified with `clang -arch arm64 -c` + `otool -t`
// (Task 1's spike, spikes/tlbi.c):
//   tlbi vmalle1 ; dsb ish ; isb ; hvc #2   (M64: not #0, see HVC_EXIT_IMM: the guest's x0 is still loaded)
// Runs at EL1 (ATTR_TRAMP is EL1-exec) and ends with `hvc #2`, which from EL1 traps DIRECTLY to
// EL2 — no trampoline indirection, unlike the sign stub's EL0 `svc`.
// VMALLE1 (not VMALLE1IS): single-vCPU, so there is no other PE whose TLB needs invalidating.
const TLBI_STUB: [u32; 4] = [0xd508_871f, 0xd503_3b9f, 0xd503_3fdf, HVC_VECTOR_HEAD];
// EL1h with DAIF masked — the exception level `tlbi` requires.
const TLBI_STUB_CPSR: u64 = 0x3C5;
// M49 F2: PSTATE on an exception entry from EL0 to EL1 — EL1h with DAIF masked, PAN unchanged
// (SCTLR_EL1.SPAN is set). Measured rather than derived: the plan's probe read CPSR 0x3c5 at the
// vector after `crash.s`'s stage-1 fault, both through `run()` (after the slot's `hvc`) and through
// `step()` (parked before it). It equals TLBI_STUB_CPSR; the two stay apart because they mean
// different things.
const EXC_ENTRY_CPSR: u64 = 0x3C5;

// The full architectural state save_state/restore_state capture around an in-guest stub run, so a
// mid-run caller sees no disturbance — shared by both guest oracles: sign_slots's EL0 `svc` (the
// cache pager's caller) and flush_guest_tlb's EL1 `hvc` (M9 t2). The sign stub's `svc` overwrites
// ELR/SPSR/ESR/FAR_EL1; ELR_EL1 & SPSR_EL1 are load-bearing there (set_x0_and_return resumes EL0
// from them). The TLBI stub's `hvc` traps EL1->EL2 directly and does NOT touch these EL1 sysregs at
// all, but they are saved/restored anyway for one shared list and future-proofing.
struct SavedState {
    x: [u64; 31],
    pc: u64,
    cpsr: u64,
    sp_el0: u64,
    elr_el1: u64,
    spsr_el1: u64,
    esr_el1: u64,
    far_el1: u64,
}

// Descriptor low/high attribute bundles (without base address or type bits). AF|SH-inner|AttrIndx0,
// then AP + execute-never bits. W^X: data is writable+non-exec; code/tramp are read-only+exec.
const A_COMMON: u64 = 0x400 /*AF*/ | 0x300 /*SH inner*/;   // AttrIndx 0 = Normal WBWA
const UXN: u64 = 1 << 54;                     // unprivileged (EL0) execute-never
const PXN: u64 = 1 << 53;                     // privileged (EL1) execute-never
const ATTR_DATA:  u64 = A_COMMON | 0x40 /*AP EL0RW*/ | UXN | PXN;   // RW, never executable
const ATTR_CODE:  u64 = A_COMMON | 0xC0 /*AP RO both ELs*/ | PXN;   // RO, EL0-exec (UXN clear), EL1 no-exec
const ATTR_TRAMP: u64 = A_COMMON | 0x80 /*AP EL1-RO, EL0 none*/ | UXN; // RO, EL1-exec (PXN clear)
// M13: EL0 gets nothing (AP 0b00 leaves EL1 RW and EL0 with no access at all), and the page is
// non-executable at both ELs. `A_COMMON` sets AF, so an EL0 access takes a clean PERMISSION fault
// (DFSC 0x0f) rather than an access-flag fault — which is what routes it through the EL1 trampoline
// to `Stop::Fault` and M12's disposition check. Marking the descriptor INVALID instead would give a
// translation fault, making a protected page indistinguishable from an unmapped one; that
// distinction is what lets `commit_reserved_page` keep its stage-2 cases (see the M13 spec).
const ATTR_NONE: u64 = A_COMMON | UXN | PXN; // AP 0b00 (no bits to OR in): EL1-RW, EL0 none
const DESC_BLOCK: u64 = 0x1;                  // L2 block descriptor
const DESC_TABLE: u64 = 0x3;                  // L2 -> L3 table descriptor
const DESC_PAGE:  u64 = 0x3;                  // L3 page descriptor
const BLK: u64 = 1 << 25;                     // 32 MiB per L2 entry
const PT_ADDR: u64 = 0x0000_FFFF_FFFF_C000; // descriptor output-address bits 47:14

// A page-aligned host allocation mapped 1:1 into the guest at `ipa`. M40: the Backing OWNS its host
// pages. Dropping it releases them. Each Backing owns exactly the host pages `[host, host+len)`, a
// whole number of host pages. `alloc_pages` returns one such range; `unmap_range` (M48) splits one
// into disjoint pieces. No two Backings ever cover one host page. M40 audited the construction and
// removal sites: all 17 construction sites carry exactly the length `alloc_pages` returned, and
// the removal sites are `unmap_overlapping` and `unmap_range` (M48's `guest_munmap`), each of which
// `vm.unmap`s before the Backing drops. `pub(crate)`: nothing outside this crate constructs or
// names a Backing, and a public safe constructor/drop pair would let outside code munmap arbitrary
// host memory (M40 review).
pub(crate) struct Backing { pub host: *mut u8, pub ipa: u64, pub len: usize }

impl Drop for Backing {
    fn drop(&mut self) {
        // SAFETY: `self.host`/`self.len` are a page-aligned range of live `alloc_pages` memory that
        // no other Backing owns (the contract above: a whole `alloc_pages` result, or a piece
        // `unmap_range` cut from one), and by the time a Backing drops its stage-2 mapping is
        // already gone: `vm.unmap` ran first at the two removal sites (`unmap_overlapping`,
        // `unmap_range`), or `hv_vm_destroy` already ran. That second case rests on two opposite
        // declaration orders, each giving the same drop order: in `Box_` itself `backings` is
        // declared AFTER `vm` (struct fields drop in declaration order), while every constructor
        // declares its `backings` local BEFORE `vm` (locals drop in reverse, so a panic unwinding
        // out of a constructor drops vcpu -> vm -> backings; M40 review, a2f1ecc).
        unsafe { free_pages(self.host, self.len); }
    }
}

// Field order is load-bearing: Rust drops struct fields in declaration order, and HVF
// requires `hv_vcpu_destroy` before `hv_vm_destroy` — reordering `vm` before `vcpu` would
// silently reintroduce an HV_BUSY bug on the second in-process VM. `vcpu` MUST stay
// declared before `vm`.
// M40: `backings` MUST stay declared after `vm` for the same reason. Each Backing releases its host
// pages on drop, and host memory must not be released while the VM can still map it, so the order
// on drop is hv_vcpu_destroy -> hv_vm_destroy -> munmap.
// M24-restoreaudit. Every field here is part of a record/replay contract: `load`/`load_dynamic` run
// on the RECORD path only, and replay builds its box through `restore`. A field this struct gains
// that `restore` does not re-establish is an asymmetry whose signature is a PASSING RECORD followed
// by a REPLAY DIVERGENCE — which no record-side test can see, and which shipped twice (M21's
// believed-stack reservation, M23's vector table). `tests/restoreparity.rs` diffs a load box against
// a restore box built from its own snapshot; a new field must be equal there, or be named in that
// file's `normalise` with the mirrored mechanism that rebuilds it on replay.
pub struct Box_ {
    vcpu: Vcpu,
    #[allow(dead_code)] // never read; held only so Drop runs hv_vm_destroy after vcpu's
    vm: Vm,
    backings: Backings,
    // PROT_NONE address-space reservations as (start, len), recorded by guest_vm_reserve and
    // demand-committed page-by-page on first touch by commit_reserved_page (the moral twin of the
    // cache demand-pager). Reset to empty in restore() alongside `mmap_next` so replay's address
    // space matches record. Plain Vec (its Drop only frees its own buffer), declared after
    // `backings` so the load-bearing vcpu-before-vm drop order is unaffected.
    reservations: Vec<(u64, u64)>,
    // M13: page-granular extents the guest has protected PROT_NONE, recorded by `protect_none` and
    // subtracted by `unprotect`/`guest_munmap`. Same shape and same treatment as `reservations`
    // above — a pure function of the guest's own mmap/mprotect sequence, so identical on record and
    // replay. INVARIANT: every page named here is backed (see `protect_none`).
    noaccess: Vec<(u64, u64)>,
    // Next fresh IPA for guest_mmap. Plain u64 (no Drop), declared after `backings` so the
    // load-bearing vcpu-before-vm drop order is unaffected.
    mmap_next: u64,
    /// Shared file mappings (record only; see `shared.rs`).
    shared: shared::SharedState,
    // M2-xpcport: the name of a real kernel-valid send right minted in retrace's OWN IPC space (==
    // the guest's, since Mach traps forward through), handed back as the task_get_special_port(
    // BOOTSTRAP) reply's port name so libxpc's mach_port_mod_refs(SEND,+1) succeeds. Nondeterministic
    // (kernel-assigned) → recorded and replayed like task_self, never regenerated on replay (restore
    // leaves it None). Minted once and cached (idempotent). Plain Option<u32> (no Drop), so the
    // load-bearing vcpu-before-vm drop order is unaffected; retrace holds the receive right for the
    // process lifetime (the name stays valid), so the port is deliberately never deallocated.
    bootstrap_port: Option<u32>,
    // Live page-table state, hoisted here so runtime exec-mmap promotion (set_region_exec) can
    // edit the SAME L2 that build_tables built and continue the SAME L3 allocation window.
    // Both are plain (no Drop) and declared after `mmap_next`, so the vcpu-before-vm drop order
    // is unaffected. `l2_host` is the host pointer of the L2 table backing (at PT_L2_IPA);
    // `next_l3` is the next free L3 IPA (bumped as blocks are promoted).
    l2_host: *mut u8,
    next_l3: u64,
    // Fault VA (FAR) of the most recent non-syscall VM exit, for legible bring-up diagnostics
    // (describe_stop). Plain u64, declared last so the vcpu-before-vm drop order is unaffected.
    last_far: u64,
    watch_far: u64,
    // Deterministic synthetic timebase counter (see SYNTH_TSC_*), advanced per emulated timebase
    // MRS. Plain u64; declared last, so the vcpu-before-vm drop order is unaffected.
    synthetic_tsc: u64,
    // M62: host ticks the guest's forwarded host calls have taken since the last `take_host_clock`, and the
    // ticks taken for landmarks not yet advanced past. Record-only, never in `BoxState`: consumed before
    // the next landmark (`take_clock_owed` at the record loop top).
    host_clock: u64,
    clock_owed: u64,
    // Re-fault loop guard (page_in_cache): the last already-mapped cache IPA that re-faulted and how
    // many times in a row, so an unfixable re-fault panics loudly instead of hanging the VM. Plain
    // u64s; declared before `cache`, so the vcpu-before-vm drop order is unaffected.
    cache_refault_ipa: u64,
    cache_refault_count: u64,
    // The dyld-shared-cache demand-pager's routing table (built by install_cache_pager on the #536
    // cache-mapping syscall; None until then). Holds the parsed subcache headers + open file
    // handles that page_in_cache reads pristine pages from. Its `File`s have Drop, but it is
    // declared after vcpu/vm, so the load-bearing vcpu-before-vm drop order is unaffected.
    cache: Option<CacheMeta>,
    // M5 watchpoint state. NOT captured in BoxState: checkpoints are only ever taken via
    // checkpointed_seek on freshly-seeked (unarmed) sessions, so armed state never needs to persist.
    bps_armed: bool,
    wps_armed: bool,
    watch_ranges: Vec<(u64, u64)>, // (va, len) armed write-watch ranges, for the software (syscall) check
    syscall_watch_hit: Option<(u64, u64)>, // (watched_va, write_ipa): first overlap this event
    // M7 t6: this guest's derived (or explicitly overridden) PAC posture. Plain bool (no Drop),
    // appended last so the load-bearing vcpu-before-vm drop order is unaffected. Cross-checked
    // against the live SCTLR_EL1 bits by dbg_pac_enabled().
    pac_enabled: bool,
    // M8-stack: the guest's OWN stack geometry, set at load. `kern.usrstack64` (and, from t4,
    // RLIMIT_STACK) are answered from these rather than forwarded, so the guest is never told its
    // stack lives at a HOST address. Path-aware by construction: the static path maps one granule
    // below STACK_TOP_IPA, the dynamic path maps DYN_STACK_SIZE below DYN_STACK_TOP — hardcoding
    // either constant at the answer site would make the other path lie. Plain u64s (no Drop),
    // appended last so the load-bearing vcpu-before-vm drop order is unaffected.
    stack_top: u64,
    stack_size: u64,
    // M9 t2: has ensure_tlbi_stub already mapped + promoted the TLBI stub page? Plain bool (no
    // Drop), appended last so the load-bearing vcpu-before-vm drop order is unaffected. Unlike the
    // sign stub's lazy-init check (a stage-2-backing lookup at a fixed IPA), this is a plain flag —
    // either works, but a flag makes ensure_tlbi_stub's early-return trivial to read.
    tlbi_stub_ready: bool,
    // M10: the guest's file-descriptor table. Before this existed the guest's fds WERE retrace's —
    // forward_and_diff issues a raw svc in retrace's own process, so a guest open returned a host fd
    // and a guest close(n) closed retrace's n. Carried in BoxState (see its field comment): a mid-run
    // capture cannot re-derive it. Has Drop (Vecs), but is declared after vcpu/vm, so the
    // load-bearing vcpu-before-vm drop order is unaffected.
    fds: FdTable,
    // M11: the guest's signal dispositions. Pure guest state — a function of the guest's own
    // sigaction/sigprocmask/sigaltstack calls, identical on record and replay, so it never enters
    // the trace (see `sig.rs`). Carried in BoxState for the same reason the fd slots are: a mid-run
    // capture cannot re-derive it. Has Drop (an array of Copy + an Option), declared after vcpu/vm,
    // so the load-bearing vcpu-before-vm drop order is unaffected.
    sigtable: SigTable,
    // M14: the guest's threads. A single-threaded guest has one entry and takes the pre-M14 path.
    // Declared after vcpu/vm, so the load-bearing vcpu-before-vm drop order is unaffected.
    threads: thread::ThreadTable,
    // M14 t7: the address the kernel enters a NEW thread at, learned from the guest's own
    // `bsdthread_register` call (x0) — every dynamic guest issues one at startup (measured, Task 2),
    // so `guest_bsdthread_create` never has to guess it. `None` until that call is observed.
    // Carried in BoxState (see its field comment): a mid-run capture cannot re-derive it, since the
    // registering syscall sits behind the checkpoint. Plain `Option<u64>` (no Drop), declared after
    // vcpu/vm, so the load-bearing vcpu-before-vm drop order is unaffected.
    thread_start_pc: Option<u64>,
    /// M18: the workqueue thread entry point from `bsdthread_register`'s `args[1]`. The address the
    /// kernel enters when it hands a worker thread to userspace. Captured in Stage 1, entered in
    /// Stage 2.
    wq_thread_pc: Option<u64>,
    /// M18: the guest's pthread struct size from `bsdthread_register`'s `args[2]`. The kernel — not
    /// the guest — allocates a workqueue thread's pthread struct, so Stage 2 needs this size.
    pthread_size: Option<u32>,
    /// M23 t1: how many times execution has fallen through an EL1 vector slot head onto the
    /// trapping padding (see `HVC_VECTOR_PAD`). Recovery is automatic — the padding leaves
    /// ESR_EL1/ELR_EL1 intact, so the dispatch re-reads the still-valid exception — which is exactly
    /// why it must be COUNTED: a silently self-healing recovery is the one failure a determinism
    /// oracle cannot see, since record and replay would agree with each other while the anomaly
    /// vanished. The count is compared across record and replay rather than recorded as a landmark;
    /// emitting an `Event` would renumber every landmark, which `Event::Sched`'s removal settled.
    /// Plain u64 (no Drop), declared last, so the load-bearing vcpu-before-vm drop order is
    /// unaffected. Starts at 0 in `restore` too: replay counts its own.
    fall_throughs: u64,
    /// M28: the diff-window cap, defaulting to `PTR_WINDOW_CAP`. A FIELD rather than the bare
    /// constant so a test can shrink it and hand the guard band a REAL kernel overrun to detect.
    /// Before M28 the band had no positive control at all: `let band = 0;` passed the whole gate.
    /// Production never writes this except at construction. Plain `usize` (no Drop), declared last,
    /// so the load-bearing vcpu-before-vm drop order is unaffected. Deliberately NOT carried in
    /// `BoxState`: it is always `PTR_WINDOW_CAP` in production, so `from_checkpoint` restoring the
    /// default is correct rather than lossy.
    window_cap: usize,
    /// The pages that single steps run in (`faststep.rs`), made on the first use. The debugger's only, and no part of the program: not in
    /// `BoxState`, no backing. Declared after `vm`, which has to go before the pages do.
    faststep: Option<faststep::FastStep>,
    fast_rest: faststep::Rest,
    fast_off: bool,
    fast_miscount: bool,
    /// M30: how many times `forward_and_diff` found the guard-band canary disturbed. Phase A
    /// shipped this report-only; since the Phase B flip the same value is asserted on, so on a
    /// filled band the increment is immediately followed by a panic and **no surviving run can
    /// observe a non-zero count**. It stays because the increment and the gated stderr line both
    /// run BEFORE that panic — so a `RETRACE_CANARY` run still names the syscall, band and ipa on
    /// the way down — and because it lets a test assert "no disturbance was manufactured" directly
    /// rather than inferring it from the absence of a panic. It remains instrumentation and nothing
    /// else: never recorded, never read by production code, so it cannot reach the trace and cannot
    /// affect determinism.
    /// Plain `u64` (no Drop), declared last, so the load-bearing vcpu-before-vm drop order is
    /// unaffected. Deliberately NOT carried in `BoxState`, for the same reason as `window_cap`:
    /// production never reads it, so a restored session starting its own count at 0 is correct.
    canary_disturbances: u64,
    /// M46 §3c: the workqueue kqueue's knotes and its event manager. This is box state, not trace
    /// state: record and replay rebuild it from the guest's own syscalls, and every rebuild path
    /// carries it (`BoxState`).
    kq: kq::WorkqKqueue,
    /// M42: the shadow of this vCPU's local exclusive monitor (spec §3a).
    /// - Set when `step()` retires a load-exclusive (and, from Task 5, inferred at a native debug
    ///   stop).
    /// - Cleared by every non-debug exit (`note_exit`), a `clrex`, the emulated store-exclusive and
    ///   a thread switch.
    /// - Carried in `BoxState`: a checkpoint is always taken at an exit, where the hardware monitor
    ///   is open, so this is the whole monitor state.
    ///
    /// It holds a `Vec`, so it has Drop, but it is declared after `vcpu`/`vm`, so the load-bearing
    /// vcpu-before-vm drop order is unaffected.
    excl: Option<Excl>,
    /// M52 §3i: the stall watch. Control-plane and record-only, so it is in no `BoxState`: only
    /// `watch_for_stalls` sets it, and replay never calls that.
    stall: Option<stall::StallWatch>,
    /// M65 D9: the debugger's stream log. Not in `BoxState`: it is `None` unless the debugger's index pass enables it,
    /// and nothing that decides an answer, a schedule or a comparison reads it.
    pub stream_log: Option<Vec<gkq::StreamOp>>,
    /// M65: the host descriptors of connections record accepted ahead of the guest. Record-only, like `stall`: in
    /// no `BoxState`, and replay holds none.
    net_held: net::Held,
    /// M57 §3b: the shared-region window's end. A plain field, not derived from `self.cache`: replay's
    /// `restore` starts with `cache: None`, so a derived value would differ between record and replay
    /// before the pager is installed. Set at load from the `CacheMeta`, at restore from the host
    /// cache's main header, carried in `BoxState`. Declared last: the field-order rule is about
    /// `vcpu`, `vm` and `backings` only.
    shared_region_end: u64,
    /// M48 §3c (K1): the guest's own kqueues and its pipes' byte counts. Box state, not trace state:
    /// record and replay rebuild it from the guest's own syscalls, and every rebuild path carries it
    /// (`BoxState`). Declared after `vcpu`/`vm`, so the drop order is unaffected.
    gkq: gkq::GuestKqueues,
    /// M48 §3e: the guest's psynch condition variables, keyed by guest cv address (`psynch.rs`). Box
    /// state, not trace state: record and replay rebuild it from the guest's own syscalls, and every
    /// rebuild path carries it (`BoxState`).
    psynch: psynch::Psynch,
    /// M48 §3f: every `MAP_JIT` range and the view stamped over them. Box state, rebuilt on both
    /// sides from the guest's own `mmap`/`mprotect`/`munmap` and its own `msr`s, and carried
    /// through every rebuild path (`BoxState`). It holds a `Vec`, but it comes after `vcpu`/`vm`,
    /// so the load-bearing vcpu-before-vm drop order is unaffected.
    jit: jit::JitSet,
    /// M49 §3f: the clock ports learned from `host_get_clock_service` replies and the ports the
    /// guest used with the semaphore traps (`sleep.rs`). Box state, rebuilt on both sides from the
    /// guest's own calls and carried through every rebuild path (`BoxState`). Declared after
    /// `vcpu`/`vm`, so the drop order is unaffected.
    sleep: sleep::SleepModel,
    /// M52 §3d: the kernel's count for each mach semaphore the guest created, and the names a destroy
    /// killed (`sema.rs`). Box state, rebuilt on both sides from the guest's own calls and carried
    /// through every rebuild path (`BoxState`).
    sems: sema::Semaphores,
    /// M59: the deferred-reclamation ring the guest's libmalloc asked for (`reclaim.rs`), the kernel's
    /// record of it. Box state, rebuilt on both sides from the guest's own 4822/4826 calls, carried
    /// through every rebuild path (`BoxState`) and dropped by exec with the address space.
    reclaim: Option<reclaim::ReclaimRing>,
    /// M53 §3f: the process's one `ITIMER_REAL` on the guest clock (`timer.rs`). Box state, rebuilt on
    /// both sides from the guest's own `setitimer` calls and carried through every rebuild path
    /// (`BoxState`).
    itimer: timer::RealTimer,
    /// M65 §3e: what the parked socket calls remember (`net.rs`): a blocking write's progress, and which threads
    /// wait for what. Box state, rebuilt on both sides from the guest's own calls and carried through every
    /// rebuild path (`BoxState`).
    sockpark: net::SockPark,
    /// M63: the children the program started (`children.rs`). Box state, rebuilt on both sides from the
    /// guest's own spawn and wait calls and carried through every rebuild path (`BoxState`).
    children: children::Children,
    /// M63b: record-only child recording (`record_children.rs`): the configuration and the children started
    /// under their own recorders. Control-plane like `stall`, in no `BoxState`; replay never reads it.
    child_rec: record_children::ChildRec,
}

/// Byte offset of the thread's mach port name (the "kport") inside libpthread's `pthread` struct,
/// on macOS 26. **The kernel writes this during `bsdthread_create`, and `pthread_join` is unusable
/// without it** — see `Box_::guest_bsdthread_create` for the disassembly and the host probe.
const PTHREAD_KPORT_OFF: u64 = 0xf8;

/// M52 §3c: offset of the thread id inside `pthread` (`pthread_threadid_np(NULL)` loads
/// `[TPIDRRO_EL0 - 0xe0 + 0xd8]` with no syscall; `_pthread_start` stores `thread_selfid`'s result
/// there for a child). Main's struct is the TSD page's, `TSD_IPA - 0xe0`, and nothing writes its
/// field (t0 M4: a watch over a whole recording saw no store), so `load_dynamic` writes
/// `MAIN_THREAD_ID` into it before the first snapshot.
const PTHREAD_TID_OFF: u64 = 0xd8;

/// M48 §3c: `kqueue` and the `writev` pair (SDK `sys/syscall.h`), which `Box_::note_fd_effects`
/// reads. M53 §3c translates the iovec calls (`Box_::guest_iovec`), so `writev`'s return moves a
/// pipe's count as `write`'s does and `readv`'s as `read`'s.
const SYS_KQUEUE: u64 = 362;
const EPIPE: u64 = 32;
const F_SETFL: u64 = 4;
const F_SETNOSIGPIPE: u64 = 73;
const O_NONBLOCK: u32 = 0x4;
const O_APPEND: u32 = 0x8;
const O_ASYNC: u32 = 0x40;
const FIONBIO: u32 = 0x8004_667e;
const SO_NOSIGPIPE: u64 = 0x1022;
const MSG_DONTWAIT: u64 = 0x80;
const SYS_WRITEV: u64 = 121;
const SYS_WRITEV_NOCANCEL: u64 = 412;
const SYS_READV: u64 = 120;
const SYS_READV_NOCANCEL: u64 = 411;

/// Byte offset of the thread-specific-data base inside libpthread's `pthread` struct. The kernel
/// sets `TPIDRRO_EL0 = pthread + 0xe0` when it starts a thread; libpthread reads it back the other
/// way (`__pthread_join`: `mrs x23, TPIDRRO_EL0` / `sub x21, x23, #0xe0`). MEASURED on the live
/// host, 4/4 for main and child alike — see `Box_::guest_bsdthread_create`.
const PTHREAD_TSD_OFF: u64 = 0xe0;

/// `PTHREAD_START_TSD_BASE_SET` — the bit the kernel ORs into the flags word a new thread receives
/// in `w5`, asserting that it set that thread's TSD base. `__pthread_start`'s second instruction is
/// `tbz w5, #0x1c, ...` straight into `brk #0xb001` with the message "BUG IN LIBPTHREAD:
/// thread_set_tsd_base() wasn't called by the kernel", so a thread started without it dies
/// immediately. ORed onto the guest's own flags, never substituted for them.
const PTHREAD_START_TSD_BASE_SET: u64 = 0x1000_0000;

/// Base for the synthetic mach port names retrace hands guest threads, in the same obviously-fake
/// `0x0BAD….` shape as `SYNTHETIC_BOOTSTRAP_PORT`. The name is `guest_thread_kport(tid)`, so it is
/// a pure function of the guest's own syscall sequence: non-zero (what `join` actually tests),
/// distinct per thread, and identical on record and replay with nothing recorded.
///
/// A real kport would be a host-allocated name and therefore nondeterministic — the same reason
/// M2-xpcport had to take a deliberate record/replay asymmetry for its minted bootstrap port. This
/// needs no such exception: nothing outside the guest ever dereferences this name. libpthread uses
/// it only as the `__ulock_wait` comparison value at `pthread+0x34` and passes it back verbatim in
/// `bsdthread_terminate`'s `port` argument, both of which stay inside the box.
const GUEST_THREAD_PORT_BASE: u32 = 0x0BAD_7000;

/// Base of the second range of synthetic thread port names (M64), for `0x400 <= tid < 0x1_0000`.
const GUEST_THREAD_PORT_BASE2: u32 = 0x0BB0_0000;

/// The mach port name of box-spawned thread `tid` (M46 Ruling T4-a). The low two bits are set
/// because real names always end in `0b11`, and the guest's lock code reads them as flags:
/// libplatform's `OS_ULOCK_OWNER` reads bit 0, and libdispatch's `DLOCK_OWNER_MASK` reads both
/// (measured by M46 Task 4: with bit 0 clear, a recursive `os_unfair_lock` waited on itself).
///
/// Two ranges (M64):
/// - `tid < 0x400`: `0x0BAD_7000 | (tid << 2) | 3`, unchanged since M46, so every name a 0.2.0
///   recording can hold is the same and `TRACE_MAGIC` did not move. The base has bits 12-14 set,
///   and `tid << 2` reaches bit 12 at tid `0x400`, so the OR would alias an earlier thread there
///   (tid `0x401` would get tid 1's `0x0BAD_7007`); the first range therefore stops at `0x3ff`.
/// - `0x400 <= tid < 0x1_0000`: `0x0BB0_0000 | (tid << 2) | 3`. The base's low 20 bits are clear
///   and `tid << 2 < 0x4_0000`, so the OR is an add; the names run `0x0BB0_1003..=0x0BB3_FFFF`,
///   disjoint from the first range (`0x0BAD_....`) and from `SYNTHETIC_BOOTSTRAP_PORT`
///   (`0x0BAD_0B03`), and every one ends in binary 11.
///
/// The cap, 65 535 threads over a run, is a choice about memory: thread ids are never reused
/// (M18 never reuses a parked worker), each thread keeps about 1 KiB of context for the run, and
/// checkpoints clone the table. It is 26 times the 2 450 `pthread_create` calls charpente's
/// simulation binary makes. `thread_of_port` reads names back out of each pthread struct and
/// needs no change.
#[doc(hidden)]
pub fn guest_thread_kport(tid: usize) -> u32 {
    if tid >= 0x1_0000 {
        retrace_arch::refuse!(Threads, "a program that creates more than 65,535 threads over its run: retrace gives each \
         thread a new id and never reuses one, and its synthetic thread port names end at id 0xffff");
    }
    if tid >= 0x400 {
        return GUEST_THREAD_PORT_BASE2 | ((tid as u32) << 2) | 3;
    }
    GUEST_THREAD_PORT_BASE | ((tid as u32) << 2) | 3
}

/// The stack retrace gives a workqueue worker, in bytes. **This number is retrace's own choice**,
/// and uniquely among the constants around `guest_workq_reqthreads` it is not a measurement:
/// M18 Stage 2b Task 1 §2c states it outright — "the size is retrace's choice — nothing in the
/// entry path requires a particular value." The host was observed handing a worker `0x83000`
/// (524 KiB, and NOT page-aligned); this is the nearest round page-aligned size, which lets the
/// pthread struct sit on a page boundary. The floor is not zero: `_thread_chkstk_darwin` compares
/// `sp - framesize` against `[pthread+0xb8]` (= the `x2` this size derives), so a too-small stack
/// fails there rather than at entry.
const WQ_WORKER_STACK_SIZE: u64 = 0x8_0000;

/// The `x4` flags word retrace hands a **fresh** workqueue worker, minus its low-byte QoS index —
/// the whole word is `WQ_ENTRY_FLAGS_FRESH | qos_index`. Task 1 §1d decoded every bit from
/// `__pthread_wqthread`'s own `tbnz`/`tbz`; §5 item 4 is the form:
///
/// - **bit 21** (`0x200000`) — "the kernel called `thread_set_tsd_base()`". REQUIRED: clear takes
///   `0x3048 tbz w3, #0x15` into `brk #0xb001`. It is an *assertion*, tested against the flag and
///   never against the register, so setting it obliges `TPIDRRO_EL0` to be right — §2c: bit 21 set
///   with the register wrong is **silent** corruption with no `brk` to hunt for.
/// - **bit 18** (`0x40000`) — set in 13/13 observed entries and read by nothing on this path.
///   Carried to match the kernel; Task 1 records that either choice is untested.
/// - **bit 14** (`0x4000`) — "the low byte is a QoS index". REQUIRED with bit 15: both clear reaches
///   `"BUG IN LIBPTHREAD: Missing priority"` + `brk #0xb001`.
///
/// Two bits are deliberately CLEAR and are the reason this is a named constant rather than a
/// literal at the call site:
/// - **bit 17** (`0x20000`) selects *reused* over *fresh*. Clear is what makes libpthread call
///   `__pthread_wqthread_setup` and write its own struct — including its own `pacdb` signature —
///   which is what keeps M14's "retrace invents an address, not a layout" rule intact here.
/// - **bit 23** (`0x800000`) forces the priority to the constant `0x040008ff`, which is exactly the
///   value the guest's own REQTHREADS request carries and therefore looks like the right bit. It is
///   a **different thread role**: it also writes `pthread+0xa4 = 1` and bypasses the QoS arithmetic
///   entirely. Task 1 §5 item 3 names setting it as the precise mistake to avoid.
const WQ_ENTRY_FLAGS_FRESH: u64 = 0x24_4000;

/// M46 §2c: the entry flags of the event manager's FIRST upcall:
/// `TSD_BASE_SET | EVENT_MANAGER | KEVENT | NEWSPI | PRIO_QOS | 8` = `0x3C_4008` (t0 M2). QoS 8 is
/// the manager's (xnu `pthread_workqueue.c:714`).
const WQ_ENTRY_FLAGS_MANAGER_FRESH: u64 = (retrace_arch::WQ_FLAG_THREAD_TSD_BASE_SET
    | retrace_arch::WQ_FLAG_THREAD_EVENT_MANAGER | retrace_arch::WQ_FLAG_THREAD_KEVENT
    | retrace_arch::WQ_FLAG_THREAD_NEWSPI | retrace_arch::WQ_FLAG_THREAD_PRIO_QOS) as u64 | 8;
/// M46 §2c: a parked manager re-entered: `REUSE` in place of `TSD_BASE_SET`, `0x1E_4008` (t0 M2).
const WQ_ENTRY_FLAGS_MANAGER_REUSE: u64 = (retrace_arch::WQ_FLAG_THREAD_REUSE
    | retrace_arch::WQ_FLAG_THREAD_EVENT_MANAGER | retrace_arch::WQ_FLAG_THREAD_KEVENT
    | retrace_arch::WQ_FLAG_THREAD_NEWSPI | retrace_arch::WQ_FLAG_THREAD_PRIO_QOS) as u64 | 8;
/// M46 §2c: a redelivery from inside `KEVENT_RETURN`, with no `PRIO_QOS` and no QoS byte:
/// `0x1E_0000` (xnu `pthread_workqueue.c:3695-3703`). Inferred, not measured: t0 M2 saw no native
/// `KEVENT_RETURN` find events waiting, so no native redelivery was observed.
const WQ_ENTRY_FLAGS_MANAGER_REDELIVER: u64 = (retrace_arch::WQ_FLAG_THREAD_REUSE
    | retrace_arch::WQ_FLAG_THREAD_EVENT_MANAGER | retrace_arch::WQ_FLAG_THREAD_KEVENT
    | retrace_arch::WQ_FLAG_THREAD_NEWSPI) as u64;
/// M46 §2c: a kevent upcall's events sit at `self − 16 × 72` (libpthread `kern_support.c:887-913`).
const WQ_KEVENT_LIST_OFF: u64 = (retrace_arch::WQ_KEVENT_LIST_LEN * retrace_arch::KEVENT_QOS_SIZE) as u64;

/// Ceiling on the `numthreads` a single `REQTHREADS` may ask for. **Not a measurement** — like
/// `WQ_WORKER_STACK_SIZE` this is retrace's own number, and it exists only so that a garbage
/// `args[2]` becomes a named refusal instead of `N` × half a megabyte of silently reserved IPA
/// space. Every observed request asks for exactly `1` (M18 Task 6 / Stage 2a t10), and libdispatch
/// asks incrementally, so a request anywhere near this bound means the box's reading of `args[2]`
/// is wrong rather than that the guest wants that many workers — which is precisely what a
/// fail-loud ceiling is for. Raise it with a measurement, not with a guess.
const WQ_MAX_WORKERS_PER_REQUEST: u64 = 64;

#[derive(Debug)]
pub enum Stop {
    Syscall { num: u64, args: [u64;8] },
    Fault { pc: u64, esr: u64, far: u64 },
    Other { esr: u64 },
    Step,
    /// M50 §3c (B5): a wall met below the trace, inside `run()` or `step()`: a deadlock (D1) or an
    /// SPRR write retrace refuses. `run()` is shared, so it fires at the same point on record and
    /// replay (symmetry rule 2). Nothing has been recorded for it.
    Unsupported(Unsupported),
}

/// M53 §3f: the most idle jumps one `schedule_after_block` makes before it reports the deadlock.
const IDLE_JUMPS_MAX: usize = 1 << 22;

/// M53 §3f: what raising a signal on a thread does (`Box_::classify_raise`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaiseKind {
    /// The mask blocks it, or the thread is blocked where a signal waits for its wake: it pends.
    Pend,
    /// Ignored, or it defaults to ignore: nothing happens.
    Ignore,
    /// Defaults to ending the process.
    Terminate,
    /// A runnable thread runs its handler.
    Deliver,
    /// A thread blocked in a sleep, `sigsuspend`, semaphore wait or `kevent` is ended with that call's
    /// measured return (`Box_::interrupt_for_signal`), then runs its handler.
    Interrupt,
    /// M55 §3h: a handler for a thread blocked where its interruption is not modelled (`Cv`, `Mutex`,
    /// `Poll`, `Parked`). Refused at the raise by value (`Box_::refuse_raise_text`), before anything
    /// changes.
    Refuse,
}

/// M51 §3d (T3-b): what a hardware fault's signal does to the thread that took it, as
/// [`Box_::fault_action`] decides it. Record's fault arm and replay's mirror both ask, of the same
/// box state (symmetry rule 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultAction {
    /// Run the handler the guest installed.
    Deliver { handler: u64 },
    /// End the process with `sig`: the fault's own signal with no handler, or the kill native makes
    /// when the handler's frame cannot be pushed.
    Crash { sig: u64 },
}

/// M49 §3d F1: what [`Box_::resolve_stage2`] made of a `Stop::Other`. Record, replay and the four
/// step loops in `retrace-core` all ask that one method, so they decide alike by construction
/// (symmetry rule 1) rather than by six copies of a chain agreeing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage2 {
    /// A pager handled it: `page_in_cache` staged a shared-cache page (`committed: false`), or
    /// `commit_reserved_page` committed a reservation page (`committed: true`). Nothing retired;
    /// the caller re-runs or re-steps the instruction.
    Resolved { committed: bool },
    /// M49 F2: an EL0 translation fault at an address nothing backs, turned into the stage-1 abort
    /// native takes. The guest is parked at its EL1 vector (`VBAR_EL1 + 0x400`) with ELR, SPSR, FAR
    /// and ESR_EL1 written, exactly as a stepped stage-1 fault leaves it (spike F2), so the next
    /// `run()` returns `Stop::Fault { pc, esr, far }` with these values.
    Converted { pc: u64, esr: u64, far: u64 },
    /// M50 (spec §3c): nothing handled it, and it is the guest's own: a trap instruction or another
    /// synchronous exception retrace does not record yet (`exception_wall`), or an abort whose
    /// decline M2 classed a wall. The recording ends at its line.
    Wall(Unsupported),
    /// Nothing handled it, and only a fault in retrace itself explains it. The string is
    /// `describe_stop`, plus M49 F2's reason when F2 looked at the stop and declined it.
    Bug(String),
}

/// A complete, in-memory-only capture of `Box_`'s internal state at an ARBITRARY position — unlike
/// `Event::Snapshot` (the trace format), which is only correct to restore from at landmark 0.
/// Never persisted, never enters a trace file. See the M4 design spec for why each field is here.
/// `EBADF` — answered for a guest fd that is `Free` or `Closed`, with nothing forwarded.
pub const EBADF: u64 = 9;
/// `EINVAL` — M38: answered by `FdTable::dup_from` (so on record and replay alike) for an
/// `F_DUPFD` minimum outside `[0, DUP2_MAX_FD)`, as xnu's `finishdup` range check does, with
/// nothing forwarded.
pub const EINVAL: u64 = 22;

/// M37 (review I1): the exclusive upper bound on a `dup2` TARGET. xnu answers `EBADF` for
/// `new < 0 || new >= maxfiles`; `dup2(int, int)` puts a negative `fd2` in `w1` zero-extended, so
/// `dup2(f, -1)` arrives as `0xffff_ffff` and, unbounded, would have `grow_to` resize both table
/// vectors to 2^32 entries on record and replay alike. A FIXED constant rather than the guest's
/// `RLIMIT_NOFILE`, because that limit is forwarded and therefore recorder-dependent; `OPEN_MAX`
/// (10240) is the platform ceiling and the only deterministic choice. No corpus guest targets
/// above 19.
pub const DUP2_MAX_FD: u64 = 10240;

/// One entry in the guest's descriptor space.
///
/// `Closed` is deliberately distinct from `Free`: both answer `EBADF`, but only `Free` is reusable
/// by `alloc`, and a checkpoint restore must be able to tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FdSlot {
    Free, Open, Closed,
    /// M37: this slot is (an alias of) console descriptor `n` (0, 1 or 2). The console is a slot
    /// KIND, not a number: `dup2(1, 17)` makes 17 a console write that M9's mirror must catch, and
    /// `dup2(f, 1)` makes 1 a plain descriptor it must not. `FdTable::new` seeds 0/1/2 with it.
    Console(u8),
}

/// The guest's file-descriptor table.
///
/// **Split by design.** `slots` is guest-visible state: a pure function of the guest's own
/// open/dup/close sequence, identical on record and replay, and the sole authority on `EBADF`.
/// `host` is the record-only `guest_fd -> host_fd` map — replay executes no syscall and opens no host
/// fd, so it has nothing to map, and host fd numbers therefore never enter the trace. That matters:
/// a host fd is a function of how many files RETRACE happens to hold open, so recording one would
/// make the trace depend on the recorder rather than on the guest.
///
/// Before M10 the guest's fds simply WERE retrace's. `forward_and_diff` issues a raw `svc` in
/// retrace's own process, so a guest `open` returned a host fd — measured: `jq` saw 17-22, because
/// retrace holds 0-16 open — and a guest `close(n)` closed retrace's `n`. M9 fixed that for fd 0/1/2
/// by special case; this table fixes it for the rest.
#[derive(Debug, Clone, Default)]
pub struct FdTable {
    slots: Vec<FdSlot>,
    host: Vec<Option<i32>>,
}

/// M66 (D5): where a guest `kevent` gets the host's events for its mirrored knotes: record asks the host (a zero-timeout drain of the host
/// kqueue), replay is given what the recording noted on the landmark. Replay never asks a host descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvents {
    Look,
    Recorded(Vec<HostKevent>),
}

/// M66 (D5): where a guest `poll` or `select` gets the host's `revents` for the descriptors only the host can answer (an outside end, a
/// pipe a child holds, a listener's connections from outside): record asks the host (one `poll` that does not wait), replay is given what
/// the recording noted on the landmark, `(guest descriptor, revents)` for each such descriptor of the call. Replay never asks a host
/// descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostRevents {
    Look,
    Recorded(Vec<(u64, i16)>),
}

/// What `Box_::guest_poll` answers: `(ret, err, note)`, the note being the host's `revents` by guest descriptor when the set holds a
/// descriptor the host answers (`None` otherwise).
pub type PolledCall = (u64, bool, Option<Vec<(u64, i16)>>);

/// The start of the text of the refusal `Box_::guest_poll` and `Box_::guest_kevent` make when the recording's own note
/// (`HostRevents::Recorded`, `HostEvents::Recorded`) does not fit the call replay made: a note that names a descriptor the call does not
/// hold, names one twice, leaves one out or gives a bit the call never asked for, or events that name no knote of the call's kqueue or do
/// not fit its room. Decided at the site that checks it, and read back by replay's arm, which reports it as a divergence of the recording
/// instead of the refusal of a call the recording accepted. Nothing else starts with it.
pub const POLL_NOTE_MISFIT: &str = "[retrace-note-misfit] ";

/// M53 §3c: what `Box_::iovec_prepare` decided for an iovec call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IovPrep {
    /// Answered before anything is forwarded: this errno.
    Answer(u64),
    /// A write to a console slot: print `bytes` on `stream`, answer `(ret, err)`, forward nothing.
    Console { stream: Stream, bytes: Vec<u8>, ret: u64, err: bool },
    /// Forward `spans` once. `partial`: an entry after these was unreachable, so a full transfer
    /// (`total` bytes) answers `EFAULT`. `reader`: the kernel stores into the spans.
    Forward { spans: Vec<(u64, usize)>, partial: bool, total: u64, reader: bool },
}

/// `Box_::guest_iovec`'s answer: `(ret, err, writes, console write)`.
pub type IovDone = (u64, bool, Vec<Region>, Option<(Stream, Vec<u8>)>);

/// M51 §3e: which of the program's two console streams a write goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream { Stdout, Stderr }

impl FdTable {
    /// Fresh table with 0/1/2 open as the console, mapped **identically onto retrace's own 0/1/2**.
    ///
    /// The identity mapping is load-bearing and was not obvious. M9 intercepts console *writes*
    /// (mirrored into the trace) and console *closes* (faked) before forwarding is ever considered —
    /// but that is all it intercepts. Everything else libc does to fd 0/1/2 still forwards, and
    /// stdio does a lot of it: `fstat(1)` to pick a buffering mode, `ioctl(1)`/`fcntl(1)` to ask
    /// whether stdout is a tty. Leaving these unmapped answered EBADF for every one of them, which
    /// crashed `watch_dyn`'s guest — the identity mapping restores exactly the pre-M10 behaviour for
    /// the operations M9 does not intercept, while the dangerous two stay intercepted upstream.
    pub fn new() -> FdTable {
        FdTable { slots: vec![FdSlot::Console(0), FdSlot::Console(1), FdSlot::Console(2)], host: vec![Some(0), Some(1), Some(2)] }
    }

    fn grow_to(&mut self, gfd: usize) {
        if self.slots.len() <= gfd {
            self.slots.resize(gfd + 1, FdSlot::Free);
            self.host.resize(gfd + 1, None);
        }
    }

    /// Lowest descriptor >= 3 that is not currently open, POSIX-style. Deterministic, which is the
    /// whole point: it makes a recorded guest fd a function of the guest rather than of retrace's
    /// own open files.
    ///
    /// `Closed` slots are reusable — POSIX returns the lowest fd *not currently open*, so a number
    /// the guest just closed is handed straight back on the next `open`. `Closed` is still distinct
    /// from `Free` (a checkpoint restore must tell "the guest closed this" from "never used"), but
    /// the distinction does not gate reuse.
    pub fn alloc(&mut self) -> u64 {
        let gfd = (3..self.slots.len())
            .find(|&i| !matches!(self.slots[i], FdSlot::Open | FdSlot::Console(_)))
            .unwrap_or_else(|| self.slots.len().max(3));
        self.grow_to(gfd);
        self.slots[gfd] = FdSlot::Open;
        gfd as u64
    }

    pub fn bind(&mut self, gfd: u64, host_fd: i32) {
        self.grow_to(gfd as usize);
        self.host[gfd as usize] = Some(host_fd);
    }

    pub fn host(&self, gfd: u64) -> Option<i32> {
        self.host.get(gfd as usize).copied().flatten()
    }

    pub fn is_open(&self, gfd: u64) -> bool {
        matches!(self.slots.get(gfd as usize), Some(FdSlot::Open | FdSlot::Console(_)))
    }

    /// Mark closed and drop the host mapping. `false` means the guest closed something it did not
    /// have open — the caller answers `EBADF` and forwards nothing.
    pub fn close(&mut self, gfd: u64) -> bool {
        if !self.is_open(gfd) { return false; }
        self.slots[gfd as usize] = FdSlot::Closed;
        self.host[gfd as usize] = None;
        true
    }

    /// M54 t4: a spawn's `open` action put a plain open descriptor at `gfd` (growing the table if need
    /// be) with `host` as its host mapping (record; replay passes `None`), and hands back the host
    /// mapping it displaced, for the CALLER to close if it is > 2.
    pub fn set_open(&mut self, gfd: u64, host: Option<i32>) -> Option<i32> {
        self.grow_to(gfd as usize);
        let displaced = self.host[gfd as usize];
        self.slots[gfd as usize] = FdSlot::Open;
        self.host[gfd as usize] = host;
        displaced
    }

    pub fn slots(&self) -> Vec<FdSlot> { self.slots.clone() }

    /// Rebuild guest-visible state — used by `from_checkpoint` and by replay.
    ///
    /// Deliberately carries no host mapping for guest-opened fds: those are record-only, and a
    /// restored box has none (replay executes no syscall). The console identity mapping IS rebuilt
    /// for whichever of 0/1/2 are still the console, because it is a **constant**, not captured state —
    /// the M9 t3 lesson in the other direction: carry what cannot be derived, derive what can.
    /// Without this a restored box answers EBADF to `fstat(1)`, the same defect that crashed
    /// `watch_dyn` before the identity mapping existed.
    pub fn from_slots(slots: &[FdSlot]) -> FdTable {
        let mut host = vec![None; slots.len()];
        // M37: only a `Console(n)` slot AT index n is the identity mapping. An alias slot elsewhere
        // (`dup2(1, 17)` made 17 a `Console(1)`) had a host `dup` on record and has nothing on a
        // restored box — replay forwards nothing, so it needs none. A displaced console slot
        // (`Open` at index 1 after `dup2(f, 1)`) is a guest-opened descriptor and stays `None`.
        for (gfd, h) in host.iter_mut().enumerate().take(3) {
            if slots[gfd] == FdSlot::Console(gfd as u8) { *h = Some(gfd as i32); }
        }
        FdTable { slots: slots.to_vec(), host }
    }

    /// M37: which console descriptor this slot stands for, if any — the fd-number test M9 made
    /// by `fd == 1 || fd == 2`, now a table lookup so `dup2` aliases and displacements are seen.
    pub fn console_of(&self, gfd: u64) -> Option<u8> {
        match self.slots.get(gfd as usize) { Some(FdSlot::Console(n)) => Some(*n), _ => None }
    }

    /// M37: `dup2(fd, fd2)` on the guest-visible table — identical on record and replay.
    ///
    /// `Err(EBADF)` if `fd` is not open. `Ok((fd2, displaced))`: `fd2` becomes a duplicate of `fd`
    /// — it takes `fd`'s KIND (a `Console(n)` source makes `fd2` a console alias; an `Open` source
    /// makes `fd2` plain, even when `fd2` was a console slot) and the host mapping `host_fd2`
    /// (record: the `dup`; replay: `None`). `displaced` is whatever host mapping `fd2` held before,
    /// for the CALLER to close — and the caller must close it only when it is > 2: a displaced
    /// identity mapping is retrace's own stdin/stdout/stderr. `dup2(fd, fd)` returns `(fd, None)`
    /// and changes nothing (POSIX).
    pub fn dup2(&mut self, fd: u64, fd2: u64, host_fd2: Option<i32>) -> Result<(u64, Option<i32>), u64> {
        if !self.is_open(fd) { return Err(EBADF); }
        // xnu's order: the source is checked first, then the target's range, then self-dup2.
        // A negative `int fd2` arrives zero-extended (0xffff_ffff), hence the `as i32` test.
        if (fd2 as i32) < 0 || fd2 >= DUP2_MAX_FD { return Err(EBADF); }
        if fd == fd2 { return Ok((fd2, None)); }
        self.grow_to(fd2 as usize);
        let kind = self.slots[fd as usize];
        let displaced = self.host[fd2 as usize];
        self.slots[fd2 as usize] = kind;
        self.host[fd2 as usize] = host_fd2;
        Ok((fd2, displaced))
    }

    /// M37 fix wave (final review C1): `dup(src)` on the guest-visible table — identical on
    /// record and replay, the other alias producer beside `dup2`.
    ///
    /// `Err(EBADF)` if `src` is not open. Otherwise the lowest free slot >= 3 (`alloc`'s number,
    /// so the guest sees its own descriptor) takes `src`'s KIND — a `Console(n)` source makes the
    /// new slot a console alias that M9's mirror must catch, an `Open` source a plain duplicate —
    /// and is returned. The host mapping is the caller's, as with `alloc` + `bind`: record binds
    /// the host `dup`'s return, replay has none. Until this existed `dup` went through `alloc`
    /// alone, which types every slot `Open`, so `dup(1)` made an alias the mirror could not see
    /// and `dup2(saved, 1)` afterwards copied that `Open` back onto stdout — the shell's
    /// save/restore idiom silently forwarding every later console write to the host.
    pub fn dup(&mut self, src: u64) -> Result<u64, u64> {
        if !self.is_open(src) { return Err(EBADF); }
        let g = self.alloc();
        self.slots[g as usize] = self.slots[src as usize];
        Ok(g)
    }

    /// M38: `fcntl(src, F_DUPFD, min)` on the guest-visible table — identical on record and
    /// replay. `Err(EBADF)` if `src` is not open; `Err(EINVAL)` for a `min` outside
    /// `[0, DUP2_MAX_FD)`, checked after the source (xnu's order). Otherwise the lowest slot >=
    /// `min` not currently open takes `src`'s KIND (`dup`'s rule: a `Console(n)` source makes an
    /// alias M9's mirror must catch) and is returned. `min` is the GUEST's minimum — it never
    /// reaches the host, whose `dup` picks any number; the binding is the caller's, as with
    /// `alloc` + `bind`. A `min` below the table floor rounds up to 3, as `alloc` does (the M5
    /// floor).
    pub fn dup_from(&mut self, src: u64, min: u64) -> Result<u64, u64> {
        if !self.is_open(src) { return Err(EBADF); }
        // xnu's order (bsd/kern/kern_descrip.c `finishdup` via `fcntl_nocancel` F_DUPFD): the
        // source is checked first, then the minimum's range. A negative `int` arrives
        // zero-extended (0xffff_ffff), hence the `as i32` test — the same two-part check as
        // `dup2` above, for the same reason. Here rather than in the record-only wrapper so that
        // record and replay refuse identically (M38 final review, Important 1).
        if (min as i32) < 0 || min >= DUP2_MAX_FD { return Err(EINVAL); }
        let start = (min as usize).max(3);
        let gfd = (start..self.slots.len())
            .find(|&i| !matches!(self.slots[i], FdSlot::Open | FdSlot::Console(_)))
            .unwrap_or_else(|| self.slots.len().max(start));
        self.grow_to(gfd);
        self.slots[gfd] = self.slots[src as usize];
        Ok(gfd as u64)
    }
}

/// How much of a checkpoint's memory is one block, which two checkpoints can share.
const BLOCK: usize = 4 * GRANULE;

/// M68: one stretch of the guest's memory as a checkpoint holds it, in blocks that it shares with others where they hold the same.
#[derive(Clone)]
pub struct Kept { pub ipa: u64, blocks: Vec<std::rc::Rc<[u8]>> }

impl Kept {
    fn of(ipa: u64, bytes: &[u8], like: Option<&Kept>) -> Kept {
        let mut zero: Option<std::rc::Rc<[u8]>> = None;
        let blocks = bytes.chunks(BLOCK).enumerate().map(|(i, block)| {
            if let Some(same) = like.and_then(|l| l.blocks.get(i)).filter(|b| ***b == *block) { return same.clone(); }
            if block.len() < BLOCK || block.iter().any(|&b| b != 0) { return std::rc::Rc::from(block); }
            zero.get_or_insert_with(|| std::rc::Rc::from(block)).clone()
        }).collect();
        Kept { ipa, blocks }
    }

    pub fn len(&self) -> usize { self.blocks.iter().map(|b| b.len()).sum() }
    pub fn is_empty(&self) -> bool { self.blocks.is_empty() }

    fn copy_to(&self, to: &mut [u8]) { for (block, to) in self.blocks.iter().zip(to.chunks_mut(BLOCK)) { to[..block.len()].copy_from_slice(block); } }

    /// Each block by where it lies, which is one place however many share it, with its size.
    pub fn held(&self) -> impl Iterator<Item = (*const u8, usize)> + '_ { self.blocks.iter().map(|b| (b.as_ptr(), b.len())) }
}

/// A mid-run capture of `Box_`, restored by `from_checkpoint`.
///
/// **Most fields below exist for one reason** — a mid-run capture cannot re-derive them, so
/// `from_checkpoint` must be handed them rather than recomputing them — and each says so where it
/// is declared. Several of those comments used to number themselves ("the third/fourth/fifth field
/// in this struct to exist for that reason"). **Those ordinals are retired (M31 t5)**, because they
/// counted only ONE of two parallel chains — the `pac_enabled` chain, and not the `reservations` →
/// `noaccess` → `threads` → `thread_start_pc` → `wq_thread_pc` chain, which gives the *same* reason
/// — so the last ordinal was never a count of anything a reader would want. `restoreparity.rs` read
/// it as a count of the CLASS and inherited a false cross-reference from doing so.
///
/// **Where the class IS counted: the `M24-restoreaudit` section of `docs/status-log.md`, and
/// nowhere else.** That section counts something different from this struct — the times record-only
/// box state reached a replay path un-re-established — and the two must not be conflated, because a
/// field here is NOT evidence of an instance. Three of these carries landed in the very commit that
/// introduced the field they carry (`pac_enabled` M7 t6 `78d884a`, `wq_thread_pc` M18 t4 `e93f8dc`,
/// `fall_throughs` M23 t1 `1c4c74f`), so there was never a window in which `from_checkpoint`
/// dropped them. Conversely M9 t3 is an instance with no field here at all: its fix was the
/// opposite remedy — `from_checkpoint` DERIVES `tlbi_stub_ready` from the restored backings
/// (`70629c4`) rather than carrying it.
///
/// One discrepancy this note records rather than resolves, since `docs/status-log.md` is
/// append-only: M24's list attributes an instance to **M18 (`wq_thread_pc`)**, but that field was
/// carried and restored in `e93f8dc` alongside its own introduction, and M18's own status-log
/// section files its recurring bug under a *different* class ("the guest's X is retrace's", with
/// M10 and M11 as its siblings). No M18 instance of THIS class appears in the log. That flag is now
/// RESOLVED (M31 t5): the `M31-checkpointparity` section of `docs/status-log.md` is M24's forward
/// pointer, and it drops the M18 entry — superseding M24's seven/five with six/four. M24's own
/// section still reads seven because the log is append-only, so the authority for the class count is
/// the M31 section, not the M24 one.
#[derive(Clone)]
pub struct BoxState {
    pub regs: Regs,
    pub fp: [u128; 32],
    pub fpcr: u64,
    pub fpsr: u64,
    pub tpidr_el0: u64,
    // EL1 exception-return pair (ELR_EL1/SPSR_EL1). Live at a syscall-trap checkpoint — `position()`
    // reports ELR_EL1 and `set_x0_and_return` resumes off both — so a COMPLETE mid-run capture must
    // carry them (a fresh vcpu does not reproduce them, unlike landmark-0 where they are dead/0).
    pub elr: u64,
    pub spsr: u64,
    pub mem: Vec<Kept>,
    pub reservations: Vec<(u64, u64)>,
    // M13: carried for the same reason as `reservations` — a mid-run capture cannot re-derive it.
    // The page-table STAMPS ride along inside `mem` (the L2/L3 tables are backings, exactly as M9's
    // ATTR_TRAMP note at from_checkpoint explains), but the MAP that `unprotect` and the fail-loud
    // asserts consult is box state, and a restore without it would leave the two disagreeing.
    pub noaccess: Vec<(u64, u64)>,
    // M14: carried for the same reason as `reservations` and `noaccess` — a mid-run capture cannot
    // re-derive it. Note this SUPERSEDES the struct's flat register fields as the authority for
    // non-current threads: `regs`/`elr`/`spsr` still describe the RUNNING thread (so every M0–M13
    // consumer is unchanged), while `threads` carries all of them including that one.
    pub threads: thread::ThreadTable,
    // M14 t7 fix round 1: carried for the same reason as `threads` above — a mid-run capture cannot
    // re-derive it. The guest's OWN `bsdthread_register` call — the only place this is learned —
    // sits BEHIND the checkpoint the moment one is taken after it, so a restored session replaying
    // FORWARD can never see that call again; without this field, a `bsdthread_create` on the
    // restored session hits the same fail-loud `.expect()` an unregistered guest hits, even though
    // this guest already registered before the capture.
    pub thread_start_pc: Option<u64>,
    // M18: carried for the same reason as `thread_start_pc` immediately above — the guest's own
    // `bsdthread_register` call sits behind the checkpoint the moment one is taken after it, so a
    // restored session replaying forward can never observe it again.
    pub wq_thread_pc: Option<u64>,
    pub pthread_size: Option<u32>,
    pub mmap_next: u64,
    pub bootstrap_port: Option<u32>,
    pub cache_installed: bool,
    /// M57 §3b: the shared-region window's end. Carried because restore re-derives it from a file
    /// and a mid-run capture must not need one.
    pub shared_region_end: u64,
    pub last_far: u64,
    pub synthetic_tsc: u64,
    pub cache_refault_ipa: u64,
    pub cache_refault_count: u64,
    // M7 t6: captured because from_checkpoint()'s snapshot is mid-run — its header is NOT pristine
    // by construction, unlike restore()'s landmark-0 snapshot — so the posture cannot be re-derived
    // and must be carried instead.
    pub pac_enabled: bool,
    // M8-stack: carried for the same reason as `pac_enabled` — a mid-run capture must reproduce the
    // geometry exactly, and a seeked session must answer `kern.usrstack64` the way the record run did.
    pub stack_top: u64,
    pub stack_size: u64,
    // M10: carried for the same reason as `pac_enabled` and `stack_top` — a mid-run capture cannot
    // re-derive it. GUEST-VISIBLE slots only; the host map is record-only and a restored box has no
    // host fds to map (from_checkpoint is a replay-side operation, and replay executes no syscall).
    //
    // Defaulting this to a fresh table would make a seeked session believe every fd is Free, so a
    // post-seek guest pread returns EBADF and reverse execution silently diverges from the forward
    // run. That is the M9 t3 failure shape — from_checkpoint resetting a flag the restored state
    // contradicts.
    pub fd_slots: Vec<FdSlot>,
    // M11: carried for the same reason as `pac_enabled`, `stack_top`, and the fd slots — a mid-run
    // capture cannot re-derive it. Without this, a seek into a run that installed a disposition
    // restores a box that has forgotten it, and the next raise takes the wrong branch: an IGNORED
    // signal would terminate the guest. That divergence would read as a signal bug and actually be
    // a checkpoint bug.
    pub sigtable: SigTable,
    // M23 t1: carried for the same reason as `pac_enabled`, `stack_top`, the fd slots and the
    // sigtable — a mid-run capture cannot re-derive it, since the fall-throughs it counts happened
    // behind the checkpoint. Resetting it to 0 here would make a seeked session report "no
    // fall-throughs" no matter how many it had actually taken, which is the exact silent-zero this
    // counter exists to prevent. Carried from the outset, in the same commit that introduced the
    // counter (`1c4c74f`) — so this field is a carry, not one of the class's instances.
    pub fall_throughs: u64,
    // M46: carried because a mid-run capture cannot re-derive it: the registrations, arms and fires
    // happened behind the checkpoint. Dropping it would make a seek past a fire replay a manager
    // whose knote table is empty (gcdtimer_e2e's seek test, and its control).
    pub kq: kq::WorkqKqueue,
    // M42: carried because a mid-pair capture cannot re-derive it. The load-exclusive that set it
    // retired behind the checkpoint, and the hardware monitor never survives an exit. Resetting it
    // would make a seek past a stepped load-exclusive fail that pair's store, which is the bug M42
    // exists to fix (spec §3f).
    pub excl: Option<Excl>,
    // M48 §3c: carried because a mid-run capture cannot re-derive it. The kqueues were created,
    // their knotes registered and their waiters blocked behind the checkpoint. Dropped, a seek into
    // a blocked kevent would replay the trigger against no kqueue (kq_e2e's seek tests).
    pub gkq: gkq::GuestKqueues,
    // M48 §3e: carried because a mid-run capture cannot re-derive it: the waits, signals and
    // preposts happened behind the checkpoint. Dropping it would make a seek into a blocked
    // `cvwait` restore a thread blocked on a cv the model has forgotten, so the signal meant to wake
    // it would prepost instead (condvar_e2e's seek test; box test `psynch.rs`).
    pub psynch: psynch::Psynch,
    // M48 §3f: carried because a mid-run capture cannot re-derive it. The MAP_JIT maps and the
    // toggles that set the view happened behind the checkpoint. The stamps ride in `mem`, and
    // `from_checkpoint` asserts that they agree with this set (Ruling T6-g).
    pub jit: jit::JitSet,
    // M49 §3f: carried because a mid-run capture cannot re-derive it: the 206 replies and the
    // semaphore traps happened behind the checkpoint. Dropping it would make a seek past libc's init
    // restore a guest whose clock port the model has forgotten, so its next `sleep`'s
    // `clock_get_time` would be refused on replay though the recording accepted it (sleep_e2e's seek
    // test; box test `sleep.rs`).
    pub sleep: sleep::SleepModel,
    // M52 §3d: carried because a mid-run capture cannot re-derive it: the creates and signals
    // happened behind the checkpoint. Dropped, a seek past a counted signal would restore a wait
    // that blocks where the kernel's count would have let it through (semtimed_e2e's seek test).
    pub sems: sema::Semaphores,
    // M59: carried because a mid-run capture cannot re-derive it: the 4822 that made the ring, and any
    // 4826 that set its length, happened behind the checkpoint. Dropped, a seek past libmalloc's start
    // would answer the next flush with no ring, and replay would diverge from the record.
    pub reclaim: Option<reclaim::ReclaimRing>,
    // M53 §3f: carried because a mid-run capture cannot re-derive it: the `setitimer` happened behind
    // the checkpoint. Dropped, a seek past an `alarm` would restore a guest whose pause waits for a
    // signal nothing sends (alarm_e2e's seek test).
    pub itimer: timer::RealTimer,
    // M65 §3e: carried because a mid-run capture cannot re-derive it: a thread parked in a socket call, and the
    // bytes of a write it already moved, are behind the checkpoint. Dropped, a seek into a parked write would
    // wake into a write that starts again from its first byte.
    pub sockpark: net::SockPark,
    // M63: carried because a mid-run capture cannot re-derive it: the spawn happened behind the checkpoint.
    // Dropped, a seek past a spawn would leave `kill` of the child a wall and its reaping unknown.
    pub children: children::Children,
}

/// M40: bytes of guest backing currently mapped by `alloc_pages` and not yet released — a
/// deterministic count for the leak guard (`tests/backingfree.rs`), never a measurement of RSS.
static LIVE_BACKING_BYTES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// M40: see `LIVE_BACKING_BYTES`.
pub fn live_backing_bytes() -> usize { LIVE_BACKING_BYTES.load(std::sync::atomic::Ordering::Relaxed) }

/// M40: release `alloc_pages` memory. M48: a page-aligned part of one allocation, not only the
/// whole of it.
///
/// # Safety
/// `host`/`len` must be a page-aligned range of live `alloc_pages` memory that no Backing owns, no
/// longer mapped into the guest (its stage-2 mapping, if any, must already be `vm.unmap`ped), and
/// never touched again after this call.
unsafe fn free_pages(host: *mut u8, len: usize) {
    // SAFETY: the caller's guarantee above (this fn's own contract).
    unsafe { libc::munmap(host as *mut _, len); }
    LIVE_BACKING_BYTES.fetch_sub(len, std::sync::atomic::Ordering::Relaxed);
}

fn alloc_pages(len: usize) -> (*mut u8, usize) {
    let len = (len + GRANULE - 1) & !(GRANULE - 1);
    // SAFETY: plain RW anon mapping; guest exec permission is governed by stage-1 W^X (stage-2
    // stays RWX, the permissive term of the AND).
    let p = unsafe {
        libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ|libc::PROT_WRITE,
                   libc::MAP_ANON|libc::MAP_PRIVATE, -1, 0)
    };
    assert!(p != libc::MAP_FAILED, "mmap backing failed");
    LIVE_BACKING_BYTES.fetch_add(len, std::sync::atomic::Ordering::Relaxed);
    (p as *mut u8, len)
}

/// M49 §3e X3: rewrite the discarded-status exclusive pairs (`xrewrite`) in `len` bytes of code
/// just staged at `host`. Every caller stages code bound for a 16 KiB-aligned guest address, so
/// `host`'s 16 KiB chunks are the guest's pages, and X1's no-pair-across-a-page rule holds by
/// construction.
///
/// Below the trace (symmetry rule 2). Its four calls, in three functions, each reach replay
/// identically:
/// - `page_in_cache`'s TEXT branch runs on both sides, a pure function of the cache file;
/// - `load_dynamic`'s executable and dyld segments reach replay through `record_box`'s opening
///   snapshot, which replay restores instead of calling `load_dynamic`;
/// - `guest_mmap_file` runs on record only, and its recorded writes carry the rewritten bytes
///   to replay's `guest_mmap_replay` and `apply_and_return`.
///
/// The static `load` path is not a site (R4), so M42's `llsc.s` keeps its real exclusives. The
/// executable-`mmap` hook is shared by both record paths, though: `record_box` serves the static
/// `record` as well, so a static guest's executable file `mmap` is rewritten too. Code a guest
/// writes and then makes executable (JIT) is never rewritten (spec §3e, Left as limits).
///
/// # Safety
/// `host` must be an `alloc_pages` allocation (page-aligned, so `u32`-aligned) of at least `len`
/// bytes, with no other reference into those bytes during the call.
unsafe fn rewrite_staged_code(host: *mut u8, len: usize) {
    // SAFETY: the caller's guarantee above. The host is little-endian, as A64 instruction words
    // are, so each `u32` is one instruction.
    let words = unsafe { std::slice::from_raw_parts_mut(host.cast::<u32>(), len / 4) };
    xrewrite::rewrite_code_pages(words);
}

// Raw macOS BSD syscall: x16 = number, args in x0..x7, `svc #0x80`. Returns (x0, x1, carry).
// Carry set => error (x0 = errno); clear => success (x0 = full 64-bit result, e.g. an mmap ptr).
// x1 is the kernel's retval[1] — meaningful for `pipe` (the write end) and captured for every
// call; the CALLER decides whether the guest sees it (`returns_fd_pair`, M38).
// The kernel may clobber the caller-saved scratch registers (x8-x15, x17); they are declared
// clobbered so the compiler keeps no live value across the svc. x18 is platform-reserved — never
// touch it. Flags are NOT preserved (we read the carry via `cset`), so no `preserves_flags`.
// NZCV is zeroed before the svc because only a BSD syscall writes the carry: a Mach trap (negative
// x16 — `mach_msg2`, `task_self_trap`) returns its kern_return_t in x0 and leaves C as it found
// it, so without the clear `err` was whatever the compiler last left in C. The debug build left it
// clear and the release build set it, so a release recorder saw `task_self_trap` "fail", never
// learned the guest task port, and refused `/bin/echo`'s first `mach_vm_map` (4811) as unsupported.
// SAFETY: record-only; the caller has already translated guest pointers to host addresses.
unsafe fn host_svc(num: u64, a: [u64; 8]) -> (u64, u64, bool) {
    let ret: u64;
    let ret1: u64;
    let carry: u64;
    core::arch::asm!(
        "msr nzcv, xzr",
        "svc #0x80",
        "cset {c}, cs",
        in("x16") num,
        inout("x0") a[0] => ret,
        inout("x1") a[1] => ret1,
        in("x2") a[2], in("x3") a[3],
        in("x4") a[4], in("x5") a[5], in("x6") a[6], in("x7") a[7],
        c = out(reg) carry,
        out("x8") _, out("x9") _, out("x10") _, out("x11") _,
        out("x12") _, out("x13") _, out("x14") _, out("x15") _, out("x17") _,
        options(nostack),
    );
    (ret, ret1, carry != 0)
}

/// M47 §3d: AMFI's dyld policy for RETRACE's own process — `__mac_syscall("AMFI", 0x5a, {inFlags,
/// &out})` with every pointer host-owned, so the host kernel never sees a guest address. The record
/// arm writes the answer to the guest's `outFlags` and records it: the answer is host data, as
/// `task_info`'s audit token is (R4). `Err` is the host's errno. Record-only; replay applies the
/// recorded answer.
pub fn host_amfi_dyld_policy(in_flags: u64) -> Result<u64, u64> {
    #[repr(C)]
    struct AmfiArgs { in_flags: u64, out: *mut u64 }
    unsafe extern "C" {
        fn __mac_syscall(policy: *const std::ffi::c_char, call: i32, arg: *mut std::ffi::c_void) -> i32;
    }
    let mut out: u64 = 0;
    let mut a = AmfiArgs { in_flags, out: &mut out };
    // SAFETY: `a` and `out` outlive the call, and the policy name is a NUL-terminated literal.
    let r = unsafe {
        __mac_syscall(c"AMFI".as_ptr(), retrace_arch::AMFI_DYLD_POLICY_SELF as i32, (&mut a as *mut AmfiArgs).cast())
    };
    if r == 0 { Ok(out) } else { Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u64) }
}

/// What `Box_::guest_mac_syscall` found (M47 §3d).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacSyscall {
    /// `("AMFI", 0x5a)`: `arg` is `{u64 inFlags; u64 *outFlags}`; the answer lands at `out_ipa`.
    AmfiDyldPolicy { in_flags: u64, out_ipa: u64 },
    /// `("Sandbox", 2)`: the errno the pre-M47 forward returned for this operation (R7).
    SandboxCheck { errno: u64 },
    /// `("Sandbox", 4)`: `sandbox_container_path_for_pid`; answered ENOTSUP with nothing written.
    SandboxContainerPath { errno: u64 },
    /// `("Quarantine", 0x52)` (M64): `arg` is `{i64 fd; u64 *lenp; char *buf}`; every field here is a guest
    /// address or value, `len` being the `*lenp` classification read.
    QuarantineGetinfoFd { gfd: u64, lenp: u64, len: u64, buf: u64 },
    /// `("Quarantine", 0x53)` (M64): `arg` is `{i64 fd; u64 len; const char *buf}`.
    QuarantineSetinfoFd { gfd: u64, buf: u64, len: u64 },
    /// A Quarantine call the model answers with no host call: `EBADF` for a descriptor that is not open,
    /// `setinfo_fd`'s `EFAULT` for an unreadable label.
    QuarantineAnswer { errno: u64 },
}

/// M64: Quarantine's `getinfo_fd` / `setinfo_fd` for the host descriptor behind a guest one. Every
/// pointer handed to the host kernel is host-owned; the guest's label bytes are copied, never
/// pointed at.
fn host_quarantine_call(call: u32, fd: i32, a1: u64, a2: *mut u8) -> Result<(), u64> {
    #[repr(C)]
    struct Arg { fd: i64, a1: u64, a2: *mut u8 }
    unsafe extern "C" {
        fn __mac_syscall(policy: *const std::ffi::c_char, call: i32, arg: *mut std::ffi::c_void) -> i32;
    }
    let mut a = Arg { fd: fd as i64, a1, a2 };
    // SAFETY: the caller's pointers outlive the call, and the policy name is a NUL-terminated literal.
    let r = unsafe { __mac_syscall(c"Quarantine".as_ptr(), call as i32, (&mut a as *mut Arg).cast()) };
    if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u64) }
}

// --- M2-xpcport: mint a real bootstrap send right in retrace's own IPC space ---
// mach_port_options_t (<mach/port.h>): { uint32_t flags; mach_port_limits_t mpl; uint64_t reserved[2] }
// where mach_port_limits_t = { mach_port_msgcount_t mpl_qlimit } (one u32). 24 bytes, repr(C).
#[repr(C)]
struct MachPortOptions { flags: u32, mpl_qlimit: u32, reserved: [u64; 2] }
const MPO_INSERT_SEND_RIGHT: u32 = 0x10; // <mach/port.h>
extern "C" {
    static mach_task_self_: u32; // mach_task_self() is a C macro for this global
    // kern_return_t mach_port_construct(ipc_space_t, mach_port_options_t*, mach_port_context_t, mach_port_name_t*)
    fn mach_port_construct(task: u32, options: *const MachPortOptions, context: u64, name: *mut u32) -> i32;
}

/// Subtract `[addr, addr+len)` from every overlapping extent in a page-granular `(start, len)`
/// table, rounding the cut OUT to whole pages the way the kernel does (start down, end up). A full
/// cover removes the entry; a head/tail overlap trims it; a strictly-interior punch SPLITS it into
/// two. Pure: identical input produces identical output on record and replay.
///
/// Shared by `reservations` (M2-carveout's hole punch) and `noaccess` (M13's protection map) so the
/// second table cannot drift from the arithmetic `carveout.rs` already pins for the first.
pub(crate) fn subtract_range(table: &mut Vec<(u64, u64)>, addr: u64, len: u64) {
    let g = GRANULE as u64;
    let s = addr & !(g - 1);                                 // trunc_page(addr)
    let e = (addr.saturating_add(len) + g - 1) & !(g - 1);   // round_page(addr + len)
    if e <= s { return; }
    let mut out = Vec::with_capacity(table.len() + 1);
    for &(start, rlen) in table.iter() {
        let end = start + rlen;
        if e <= start || s >= end {
            out.push((start, rlen));                         // disjoint: keep whole
            continue;
        }
        if s > start { out.push((start, s - start)); }       // head remnant below the cut
        if e < end   { out.push((e, end - e)); }             // tail remnant above the cut
        // [s, e) fully covers [start, end): push nothing (entry removed)
    }
    *table = out;
}

/// Test-only re-export of [`subtract_range`], so the integration test can exercise the shared
/// arithmetic directly without making it part of the crate's public surface.
#[doc(hidden)]
pub fn subtract_range_for_test(table: &mut Vec<(u64, u64)>, addr: u64, len: u64) {
    subtract_range(table, addr, len)
}

/// `forward_and_diff`'s per-argument bookkeeping: (guest_ipa, len, pre-image, pre-image of the
/// M27 guard band past the window, M28/M30 shrunk band length). Factored out at M30 because the
/// fifth field pushed the inline tuple over clippy's type-complexity threshold.
type Window = (u64, usize, Vec<u8>, Vec<u8>, usize);
/// M53 §3e: `(ret, err, writes)` of a `poll` or `select` answer, the writes being `(guest VA, bytes)`.
type PollAnswer = (u64, bool, Vec<(u64, Vec<u8>)>);

/// M57 §3c: why this Mac cannot give a box its guest IPA, or None. Pure, for the unit test.
pub fn ipa_refusal(max_bits: u32) -> Option<String> {
    (max_bits < IPA_BITS).then(|| format!("this Mac's hypervisor allows a {max_bits}-bit guest address space and retrace needs {IPA_BITS} bits"))
}
/// The CLI asks before any VM exists (correction 8).
pub fn ipa_check() -> Result<(), String> {
    match hv_sys::max_ipa_bits() {
        Ok(n) => ipa_refusal(n).map_or(Ok(()), Err),
        Err(e) => Err(format!("hv_vm_config_get_max_ipa_size returned {:#x}", e.0)),
    }
}

/// M50 (spec §3b, R2): whether this process may create a VM. The CLI asks before it loads a guest
/// or opens a trace, so a missing `com.apple.security.hypervisor` entitlement is one line and exit
/// 2, not a panic in `Vm::create().expect`. The VM is destroyed before this returns: one VM per
/// process, and the caller's own comes next.
pub fn hypervisor_check() -> Result<(), String> {
    match Vm::create_with_ipa(IPA_BITS) {
        Ok(vm) => { drop(vm); Ok(()) }
        Err(e) => Err(format!("hv_vm_create returned {:#x}{}", e.0,
            if e.0 == hv_sys::raw::HV_DENIED as u32 { " (HV_DENIED)" } else { "" })),
    }
}

impl Box_ {
    /// M62: the host ticks the guest's forwarded host calls took since the last take, zeroed. Record
    /// puts the value in `Event::Syscall::clock`; it is also owed to the guest clock at the record loop
    /// top (`take_clock_owed`), where `advance_clock` adds it, as replay's `finish_event` adds the
    /// recorded value.
    pub fn take_host_clock(&mut self) -> u64 {
        let t = std::mem::take(&mut self.host_clock);
        self.clock_owed = self.clock_owed.wrapping_add(t);
        t
    }

    /// M62: the ticks taken for landmarks since the last call, zeroed (record loop top).
    pub fn take_clock_owed(&mut self) -> u64 { std::mem::take(&mut self.clock_owed) }

    /// M62: advance the synthetic clock by a recorded host duration. The one add, run by both sides.
    pub fn advance_clock(&mut self, ticks: u64) {
        self.synthetic_tsc = self.synthetic_tsc.wrapping_add(ticks);
    }

    // Promote every 32 MiB L2 block covering [ipa, ipa+len) from a data BLOCK to an L3 TABLE
    // (identity-filled with ATTR_DATA), then set the pages this range covers to `attr`. A block
    // already promoted to a table (by an earlier call/range) is REUSED, not re-promoted: its
    // existing L3 host is resolved from `backings` by the table descriptor's IPA. `alloc_l3`
    // mints a fresh L3, returning its (ipa, host); the returned Vec is the new L3 backings the
    // caller must register (push as a backing; the runtime path also stage-2-maps them). This is
    // the single implementation shared by load-time (`build_tables`) and runtime
    // (`set_region_exec`) so both promote identically.
    fn promote_and_set(
        l2: &mut [u64],
        backings: &[Backing],
        ipa: u64, len: u64, attr: u64,
        mut alloc_l3: impl FnMut() -> (u64, *mut u8),
    ) -> Vec<Backing> {
        let mut created = Vec::new();
        for bi in (ipa / BLK)..=((ipa + len - 1) / BLK) {
            let base = bi * BLK;
            let l3_host = if l2[bi as usize] & 0x3 == DESC_TABLE {
                // Already promoted: reuse the existing L3 (resolve its host by IPA).
                let l3_ipa = l2[bi as usize] & !(GRANULE as u64 - 1);
                backings.iter().find(|b| b.ipa == l3_ipa).map(|b| b.host)
                    .expect("promote_and_set: promoted L3 table backing not found")
            } else {
                // Fresh promotion: allocate an L3, identity-fill it with ATTR_DATA, point L2 at it.
                let (l3_ipa, l3_host) = alloc_l3();
                let l3 = unsafe { std::slice::from_raw_parts_mut(l3_host as *mut u64, 2048) };
                for (j, e) in l3.iter_mut().enumerate() {
                    *e = (base + (j as u64) * GRANULE as u64) | ATTR_DATA | DESC_PAGE;
                }
                l2[bi as usize] = l3_ipa | DESC_TABLE;
                // M40: `len: GRANULE` here is exactly what `alloc_l3` allocated — both callers'
                // closures assert their own `alloc_pages(GRANULE)` returned GRANULE bytes.
                created.push(Backing { host: l3_host, ipa: l3_ipa, len: GRANULE });
                l3_host
            };
            // Set the pages this range covers within this block to `attr`.
            let l3 = unsafe { std::slice::from_raw_parts_mut(l3_host as *mut u64, 2048) };
            let s = ipa.max(base);
            let e = (ipa + len).min(base + BLK);
            let mut p = s & !(GRANULE as u64 - 1);
            while p < e {
                l3[((p - base) / GRANULE as u64) as usize] = p | attr | DESC_PAGE;
                p += GRANULE as u64;
            }
        }
        created
    }

    // W^X identity stage-1 map. Default: every 32 MiB L2 entry is a data BLOCK (RW, non-exec) —
    // covers stack/data/heap/mmap-data and identity-covers the whole guest IPA space. Each exec range
    // (ipa,len,attr) gets page-granularity pages with `attr` via `promote_and_set` (its covering
    // block(s) are promoted to an L3 table, identity-filled with ATTR_DATA, then exec pages
    // overwritten). Pushes the L2 + every L3 as backings; the caller stage-2-maps them. NEVER
    // file-backed (SPTM). Returns (ttbr0 = PT_L1_IPA, l2_host, next_l3) so runtime promotion can
    // edit the live L2 and continue the same L3 allocation window.
    fn build_tables(backings: &mut Backings, exec: &[(u64, u64, u64)]) -> (u64, *mut u8, u64) {
        assert!(exec.iter().all(|&(_, len, _)| len > 0), "exec ranges must be non-empty");
        let (l2_host, l2_len) = alloc_pages(GRANULE * L2_PAGES);
        let l2 = unsafe { std::slice::from_raw_parts_mut(l2_host as *mut u64, L2_ENTRIES) };
        for (i, e) in l2.iter_mut().enumerate() { *e = ((i as u64) * BLK) | ATTR_DATA | DESC_BLOCK; }
        backings.push(Backing { host: l2_host, ipa: PT_L2_IPA, len: l2_len });

        // 47-bit VA (T0SZ=17) is a 3-level walk: TTBR0 -> L1 -> L2 -> L3. Every mapped IPA is
        // < IPA_LIMIT (one L1 entry spans 64 GiB), so L1[0..L2_PAGES] are valid; each points at its L2 page above.
        // The wider VA moves the hardware PAC signature to bits [54:47], above objc's 47-bit
        // ISA_MASK, so a plain-arm64 isa strip is lossless. alloc_pages returns zeroed anon pages,
        // so L1[L2_PAGES..] are already invalid (a VA >= IPA_LIMIT faults).
        let (l1_host, l1_len) = alloc_pages(GRANULE);
        let l1 = unsafe { std::slice::from_raw_parts_mut(l1_host as *mut u64, 2048) };
        for (i, e) in l1.iter_mut().take(L2_PAGES).enumerate() { *e = (PT_L2_IPA + (i * GRANULE) as u64) | DESC_TABLE; }
        backings.push(Backing { host: l1_host, ipa: PT_L1_IPA, len: l1_len });

        let mut next_l3 = PT_L3_BASE;
        for &(va, len, attr) in exec {
            let created = {
                let mut alloc_l3 = || {
                    assert!(next_l3 + GRANULE as u64 <= PT_L3_CEIL, "build_tables: too many exec blocks; L3 window exhausted");
                    let (h, hlen) = alloc_pages(GRANULE);
                    // M40: promote_and_set's created Backing hardcodes `len: GRANULE` for this L3 —
                    // true by construction only if alloc_pages actually returned GRANULE bytes here.
                    assert_eq!(hlen, GRANULE, "alloc_pages(GRANULE) must return exactly GRANULE bytes");
                    let a = next_l3; next_l3 += GRANULE as u64; (a, h)
                };
                Self::promote_and_set(l2, backings, va, len, attr, &mut alloc_l3)
            };
            backings.extend(created);
        }
        // M49 F3: invalidate STAGE1_UNMAPPED's pages. Block 0 is always promoted here: both loaders'
        // exec lists start with the trampoline (`load_with_pac`, `load_dynamic`).
        assert!(l2[0] & 0x3 == DESC_TABLE, "block 0 must be promoted (the trampoline is the first exec range)");
        let l3_ipa = l2[0] & PT_ADDR;
        let l3_host = backings.iter().find(|b| b.ipa == l3_ipa).map(|b| b.host)
            .expect("block 0's L3 table backing");
        let l3 = unsafe { std::slice::from_raw_parts_mut(l3_host as *mut u64, 2048) };
        for &(s, e) in &STAGE1_UNMAPPED {
            for p in (s..e).step_by(GRANULE) { l3[(p / GRANULE as u64) as usize] = 0; }
        }
        (PT_L1_IPA, l2_host, next_l3)
    }

    /// Runtime exec-mmap promotion: install RO+exec (`ATTR_CODE`) stage-1 pages for [ipa, ipa+len)
    /// by editing the LIVE page tables, so a `PROT_EXEC` mmap becomes executable under W^X. No TLB
    /// invalidation: mmap regions are freshly-mapped IPAs the guest has never translated before, so
    /// the first access does a fresh walk and sees ATTR_CODE. See
    /// [`set_region_attr`](Self::set_region_attr) for the parameterised form (M9 t2) that
    /// this now calls — `ATTR_CODE` (EL0-exec) is the right attribute for a guest code page, but the
    /// TLBI stub needs `ATTR_TRAMP` (EL1-exec) instead.
    pub fn set_region_exec(&mut self, ipa: u64, len: u64) {
        self.set_region_attr(ipa, len, ATTR_CODE);
    }

    /// The single stamp implementation shared by `set_region_exec` (`ATTR_CODE`, guest code / cache
    /// text), `ensure_tlbi_stub` (`ATTR_TRAMP`, the M9 TLBI stub — an EL1-exec page), and
    /// `protect_none`/`unprotect` (M13, `ATTR_NONE`/`ATTR_DATA` — NOT exec attributes, which is why
    /// this is no longer named for exec). Edits the LIVE page tables to install `attr` for
    /// [ipa, ipa+len): any newly-needed L3 tables are
    /// anon-allocated (SPTM: never file-backed), stage-2-mapped immediately (the walker must reach
    /// them) AND tracked as backings. No TLB invalidation here — callers on a block the guest MAY
    /// already have translated (M9 t3's live-backing case) are responsible for their own
    /// [`flush_guest_tlb`](Self::flush_guest_tlb) after promoting.
    pub fn set_region_attr(&mut self, ipa: u64, len: u64, attr: u64) {
        assert!(!STAGE1_UNMAPPED.iter().any(|&(s, e)| ipa < e && s < ipa + len),
            "set_region_attr over [{ipa:#x}, {:#x}) would map a page stage 1 leaves unmapped \
             (page 0, retrace's page tables, the L3 window)", ipa + len);
        let l2_host = self.l2_host;
        assert!(!l2_host.is_null(), "set_region_attr: no live L2 table (restore had no PT_L2 region)");
        let l2 = unsafe { std::slice::from_raw_parts_mut(l2_host as *mut u64, L2_ENTRIES) };
        self.make_room_for_l3(self.next_l3, len / BLK + 2);
        let mut next_l3 = self.next_l3;
        let created = {
            let mut alloc_l3 = || {
                if next_l3 + GRANULE as u64 > PT_L3_CEIL {
                    retrace_arch::refuse!(Memory, "set_region_attr: too many exec blocks; L3 window exhausted");
                }
                let (h, hlen) = alloc_pages(GRANULE);
                // M40: promote_and_set's created Backing hardcodes `len: GRANULE` for this L3 —
                // true by construction only if alloc_pages actually returned GRANULE bytes here.
                assert_eq!(hlen, GRANULE, "alloc_pages(GRANULE) must return exactly GRANULE bytes");
                let a = next_l3; next_l3 += GRANULE as u64; (a, h)
            };
            Self::promote_and_set(l2, &self.backings, ipa, len, attr, &mut alloc_l3)
        };
        self.next_l3 = next_l3;
        // Register each new L3: stage-2-map it (freshly, so the walker reaches it) then track it.
        for bk in created {
            self.vm.map(bk.host, bk.ipa, bk.len, MemFlags::RWX).expect("hv_vm_map (set_region_attr l3)");
            self.backings.push(bk);
        }
    }

    fn set_pac_keys(vcpu: &Vcpu) {
        for (r, v) in PAC_KEYS { vcpu.set_sys(r, v).unwrap(); }
    }

    /// If `esr1` (an EC=0x18 trapped MSR/MRS) is a READ of a timebase register — Apple's fast
    /// counter `S3_4_C15_C10_6` or the architectural `CNTVCT_EL0`/`CNTPCT_EL0` — service it with a
    /// deterministic synthetic value and skip the instruction (EL0 resumes at ELR+4). Returns true
    /// if emulated. These registers trap under HVF (Apple IMPDEF / counter virtualization) and are
    /// nondeterministic time sources; a monotonic synthetic value identical on record and replay
    /// keeps any timing dyld folds into memory divergence-free. Non-timebase sysreg traps return
    /// false (surfaced as Stop::Other for diagnosis).
    fn try_emulate_timebase(&mut self, esr1: u64) -> bool {
        let iss = esr1 & 0x1ff_ffff;
        let dir = iss & 1;                       // 1 = read (MRS)
        let crm = (iss >> 1) & 0xf;
        let rt  = ((iss >> 5) & 0x1f) as u32;
        let crn = (iss >> 10) & 0xf;
        let op1 = (iss >> 14) & 0x7;
        let op2 = (iss >> 17) & 0x7;
        let op0 = (iss >> 20) & 0x3;
        let apple_tb = op0 == 3 && op1 == 4 && crn == 15 && crm == 10 && op2 == 6; // S3_4_C15_C10_6
        let cntvct   = op0 == 3 && op1 == 3 && crn == 14 && crm == 0 && (op2 == 1 || op2 == 2);
        if dir != 1 || !(apple_tb || cntvct) { return false; }
        self.synthetic_tsc = self.synthetic_tsc.wrapping_add(SYNTH_TSC_STRIDE);
        let v = self.synthetic_tsc;
        if rt != 31 { self.vcpu.set_reg(reg::x(rt), v).unwrap(); } // x31 = XZR: value discarded
        // Skip the trapping instruction: for a synchronous trap ELR_EL1 points AT the mrs, so
        // resume EL0 at ELR+4, restoring the saved EL0 PSTATE.
        let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        let spsr = self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap();
        self.vcpu.set_reg(reg::PC, elr + 4).unwrap();
        self.vcpu.set_reg(reg::CPSR, spsr).unwrap();
        true
    }

    /// Emulate a trapped Apple IMPDEF system-register access that surfaces as an UNDEFINED
    /// instruction (EC=0x00, not the EC=0x18 sysreg-trap path) because HVF does not expose the
    /// register to the guest: `S3_6_C15_C1_5`, the SPRR register, in both directions (M48 §3f,
    /// §11b item 2).
    /// - `mrs Xt` answers the running thread's value (`Thread.sprr`). That is 0 until the thread
    ///   writes it (R1), which is what this arm answered for every read before M48: libdyld probes
    ///   bit 36 and, seeing it clear, takes its normal PAC-authenticated path (§2d).
    /// - `msr S3_6_C15_C1_5, Xt` is [`sprr_write`](Self::sprr_write): admitted by value or refused.
    ///
    /// Either way the instruction is skipped. Deterministic and identical on record and replay (both
    /// re-execute the same instructions), so nothing is recorded (R3). Any other undefined
    /// instruction returns false → surfaced as `Stop::Other` for diagnosis.
    fn try_emulate_undef_mrs(&mut self) -> Result<bool, Unsupported> {
        let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        if self.host_span(elr).is_none() { return Ok(false); }
        let insn = u32::from_le_bytes(self.read_guest(elr, 4).try_into().unwrap());
        let Some(access) = retrace_arch::decode_sprr_access(insn) else { return Ok(false) };
        // Skip it first: a write may run the TLBI stub, which saves and restores this resume state.
        let spsr = self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap();
        self.vcpu.set_reg(reg::PC, elr + 4).unwrap();
        self.vcpu.set_reg(reg::CPSR, spsr).unwrap();
        match access {
            SprrAccess::Read { rt } => {
                let v = self.threads.sprr_of(self.threads.current());
                if rt != 31 { self.vcpu.set_reg(reg::x(rt), v).unwrap(); } // x31 = XZR: value discarded
            }
            // x31 = XZR: a write of 0, which R2 refuses by value.
            SprrAccess::Write { rt } => { let v = self.xreg(rt); self.sprr_write(v)?; }
        }
        Ok(true)
    }

    /// M48 §3f: the running thread's `msr S3_6_C15_C1_5, Xt`, emulated below the trace through
    /// `try_emulate_undef_mrs`, from `run()` and `step()` alike. It admits exactly the two words
    /// `pthread_jit_write_protect_np` loads from the commpage (R2): `+0x110` write-enables the
    /// thread's `MAP_JIT` pages and `+0x118` protects them. Anything else, and any write by a guest
    /// with no SPRR commpage (Ruling T6-f), is refused by value and pc, with the same `Stop::Unsupported` on
    /// record and replay (R5, M50 B5). An admitted value is stored on the current thread, so pthread's
    /// read-back (`mrs`, then `brk #1` on a mismatch) sees it, and the view is synced last.
    pub fn sprr_write(&mut self, value: u64) -> Result<(), Unsupported> {
        let pc = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        let Some((we, pr)) = self.sprr_admitted() else {
            return Err(Unsupported::new(WallCategory::Memory, format!("SPRR write {value:#x} at pc {pc:#x}: this guest has no SPRR commpage \
                    (+0x110 and +0x118 absent or equal), so no value is admissible")));
        };
        if value != we && value != pr {
            return Err(Unsupported::new(WallCategory::Memory, format!("SPRR write {value:#x} at pc {pc:#x} is neither the commpage's write-enable word \
             {we:#x} (+0x110) nor its protect word {pr:#x} (+0x118)")));
        }
        let tid = self.threads.current();
        self.threads.set_sprr_of(tid, value);
        // M48 Task 7: the witness node_e2e reads (spec §1 part 1). The register is below the trace
        // (R3), so no recording shows a write, and a run that never reached V8's code space prints
        // 1 as well. `RETRACE_REGCLAMP`'s shape: one line per admitted write, nothing when unset.
        if std::env::var_os("RETRACE_SPRR").is_some() {
            eprintln!("[M48 SPRR] thread {} wrote {:#x}", self.threads.current(), value);
        }
        self.sync_jit_view();
        Ok(())
    }

    /// M48 §3f (R2): `(write_enable, protect)`, the commpage's `+0x110` and `+0x118` words. None
    /// when the guest has no commpage (a static guest) or the two words cannot tell the modes apart
    /// (Ruling T6-f).
    fn sprr_admitted(&self) -> Option<(u64, u64)> {
        let b = self.read_guest_checked(COMMPAGE_SPRR_IPA, 16)?;
        let we = u64::from_le_bytes(b[..8].try_into().unwrap());
        let pr = u64::from_le_bytes(b[8..].try_into().unwrap());
        (we != pr).then_some((we, pr))
    }

    /// M48 §3f: the running thread's mode (Ruling T6-e).
    fn jit_mode(&self) -> jit::View {
        jit::View::of_sprr(self.threads.sprr_of(self.threads.current()), self.sprr_admitted().map(|(we, _)| we))
    }

    /// M48 §3f "Flips": make the view the running thread's mode. Called after that thread's own
    /// write and after every thread switch, the only two events that change either side, so the
    /// view always equals the running thread's mode (`assert_jit_stamped` checks it at a restore).
    fn sync_jit_view(&mut self) {
        let mode = self.jit_mode();
        if mode != self.jit.view() { self.restamp_jit(mode); }
    }

    /// M48 §3f: stamp `view` over every `MAP_JIT` range minus its no-access extents (§11b item 4),
    /// record it, and flush the guest TLB once. Called on a flip, when a range is mapped, and after
    /// `guest_mprotect` touches a range. W^X holds by construction: `Rx` is `ATTR_CODE`, `Rw` is
    /// `ATTR_DATA`, never both. The flush is a correctness requirement, as in `protect_none`: the
    /// guest may already hold a translation for these pages.
    fn restamp_jit(&mut self, view: jit::View) {
        let attr = match view { jit::View::Rx => ATTR_CODE, jit::View::Rw => ATTR_DATA };
        let extents = self.jit.stamped_extents(&self.noaccess);
        for &(s, l) in &extents { self.set_region_attr(s, l, attr); }
        self.jit.set_view(view);
        if !extents.is_empty() { self.flush_guest_tlb(); }
    }

    /// M48 §3f (Ruling T6-d): drop page-aligned `[start, end)` from the `MAP_JIT` set and put its
    /// pages back to `ATTR_DATA`, the identity default every anonymous mapping starts from.
    /// Otherwise the next mapping there inherits an `ATTR_CODE` leaf its guest never asked for:
    /// M13's `drop_protection` argument, for the view. `drop_protection` has already reset any
    /// no-access part. Under a write-enabled view the leaves are `ATTR_DATA` already.
    fn unmap_jit(&mut self, start: u64, end: u64) {
        let gone = self.jit.remove(start, end);
        if gone.is_empty() || self.jit.view() == jit::View::Rw { return; }
        for &(s, l) in &gone { self.set_region_attr(s, l, ATTR_DATA); }
        self.flush_guest_tlb();
    }

    /// M48 §3f, Ruling T6-g: a restored box's view must already be what stage 1 holds over every
    /// stamped page, and its current thread's mode. The stamps ride in `mem`, so a mismatch means
    /// `BoxState` lost the set or the view: a restore that replays fine and diverges on a seek
    /// (M24's class). Asserted, never repaired. A fresh vCPU's TLB is empty, so nothing needs a
    /// flush (§11a item 3).
    fn assert_jit_stamped(&self) {
        let (view, mode) = (self.jit.view(), self.jit_mode());
        assert_eq!(view, mode, "a restored MAP_JIT view {view:?} is not thread {}'s mode {mode:?}",
            self.threads.current());
        let attr = match view { jit::View::Rx => ATTR_CODE, jit::View::Rw => ATTR_DATA };
        for (s, l) in self.jit.stamped_extents(&self.noaccess) {
            // Both ends of each extent. `restamp_jit` writes an extent whole, so a lost or stale
            // stamp shows at its ends, and walking all 16 Ki pages of node's code range on every
            // debugger restore would cost one linear backing search per page (`leaf_desc`).
            for p in [s, s + l - GRANULE as u64] {
                let got = self.leaf_desc(p).map(|d| d & !PT_ADDR & !0x3);
                assert_eq!(got, Some(attr),
                    "restored MAP_JIT page {p:#x} carries stage-1 attributes {got:x?}, not the {view:?} view's {attr:#x}");
            }
        }
    }

    /// Emulate a B-family pointer authentication that FEAT_FPAC-faulted (ESR EC=0x1C). objc
    /// authenticates arm64e shared-cache pointers with the DATA-B/INSTR-B keys, but those cache
    /// pointers carry their host-process signature while the guest uses fixed guest keys, so
    /// `autdb`/`autib` fault; retrace's A-family cache re-signer can't reach them (v5 slide-info
    /// encodes only IA/DA). We trust the cache and emulate a *successful* authenticate: strip the
    /// aut*'s destination register to its canonical VA (the 47-bit strip proven by strip47) and
    /// skip the instruction. A pure function of the faulting register (deterministic) and below
    /// the record/replay layer, so both sides strip identically — nothing enters the trace.
    /// Returns false (→ Stop::Other) for any non-AUT-with-Rd instruction, so a combined
    /// auth+branch/load form fails loud rather than being silently mis-emulated.
    fn try_emulate_fpac_auth(&mut self) -> bool {
        let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        if self.host_span(elr).is_none() { return false; }
        let insn = u32::from_le_bytes(self.read_guest(elr, 4).try_into().unwrap());
        let Some(rd) = retrace_arch::decode_aut_rd(insn) else { return false; };
        if rd != 31 {                                    // x31 = XZR: nothing to strip/write
            let signed = self.vcpu.get_reg(reg::x(rd)).unwrap();
            self.vcpu.set_reg(reg::x(rd), signed & 0x0000_7FFF_FFFF_FFFF).unwrap();
        }
        let spsr = self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap();
        self.vcpu.set_reg(reg::PC, elr + 4).unwrap();
        self.vcpu.set_reg(reg::CPSR, spsr).unwrap();
        true
    }

    /// Load a static guest with the posture the real OS would give it (derived from the main
    /// executable's `cpusubtype`).
    pub fn load(loaded: &Loaded) -> Box_ { Self::load_with_pac(loaded, pac_posture(loaded.cpusubtype)) }

    /// `load` with an EXPLICIT PAC posture. **Test-only override.** Every guest this repo can build
    /// is plain arm64, so the PAC tests (`pac`, `sign_oracle`, `cache_pager`) would otherwise have
    /// no PAC-on box to assert against. NEVER use the override on a path whose trace is later
    /// replayed: replay re-derives the posture from the header, and an overridden record run against
    /// a derived replay run is a posture mismatch — which fails LATE (a divergence at the final
    /// memory compare), not loudly.
    pub fn load_with_pac(loaded: &Loaded, pac_enabled: bool) -> Box_ {
        // M40: declared before `vm`/`vcpu` so an unwind mid-construction (a panic after some
        // backing is already `vm.map`ped) drops in reverse declaration order vcpu -> vm ->
        // backings, matching the field-order invariant on `pub struct Box_` above — never
        // backings first, which would munmap host pages while their stage-2 mapping is still live.
        let mut backings = Backings::new();
        let vm = Vm::create_with_ipa(IPA_BITS).expect("hv_vm_create");
        let vcpu = Vcpu::create(&vm).expect("hv_vcpu_create");
        let map = |vm: &Vm, backings: &mut Backings, ipa: u64, src: &[u8], memsz: usize| {
            let (host, len) = alloc_pages(memsz.max(src.len()).max(GRANULE));
            unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), host, src.len()); }
            assert!(ipa.is_multiple_of(GRANULE as u64), "retrace-box: guest region IPA {ipa:#x} is not 16 KiB-granule-aligned (hv_vm_map requires it); a differently-linked guest needs 16 KiB-aligned segments");
            vm.map(host, ipa, len, MemFlags::RWX).expect("hv_vm_map");
            backings.push(Backing { host, ipa, len });
        };
        // 1:1 segment mapping (guest VA == IPA because MMU is off).
        for s in &loaded.segments { map(&vm, &mut backings, s.vaddr, &s.data, s.memsz); }
        // Stack.
        map(&vm, &mut backings, STACK_TOP_IPA - GRANULE as u64, &[], GRANULE);
        // EL1 vector table (see build_vector_table): `hvc #2` heads, trapping padding.
        let vectors = build_vector_table();
        map(&vm, &mut backings, TRAMPOLINE_IPA, &vectors, 0x800);

        // Build the W^X identity stage-1 map: the EL1 trampoline + every executable guest
        // segment are RO+exec; everything else defaults to RW+non-exec data blocks.
        let mut exec = vec![(TRAMPOLINE_IPA, 0x800u64, ATTR_TRAMP)];
        for s in &loaded.segments { if s.exec { exec.push((s.vaddr, s.memsz as u64, ATTR_CODE)); } }
        let pt_start = backings.len();
        let (ttbr0, l2_host, next_l3) = Self::build_tables(&mut backings, &exec);
        for bk in &backings[pt_start..] {          // stage-2-map the new table backings (all anon)
            vm.map(bk.host, bk.ipa, bk.len, MemFlags::RWX).expect("hv_vm_map (pt)");
        }

        // Initial CPU state: EL0t, MMU on with identity map, VBAR_EL1 -> trampoline, SP set, PC = entry.
        vcpu.set_sys(sysreg::MAIR_EL1,  MAIR_EL1_V).unwrap();
        vcpu.set_sys(sysreg::TCR_EL1,   TCR_EL1_V).unwrap();
        vcpu.set_sys(sysreg::TTBR0_EL1, ttbr0).unwrap();
        Self::set_pac_keys(&vcpu);
        let pac = pac_enabled;
        vcpu.set_sys(sysreg::SCTLR_EL1, sctlr_mmu_on(pac)).unwrap();   // was 0x30d00800 (MMU off)
        vcpu.set_sys(sysreg::VBAR_EL1, TRAMPOLINE_IPA).unwrap();
        // FPEN=0b11, matching load_dynamic/restore/from_checkpoint. Without it a STATIC guest
        // cannot execute FP/SIMD at all: the first NEON instruction takes EC=0x07 and the
        // recording dies with "non-syscall exit". This was an asymmetry, not merely a gap —
        // `restore` (which every REPLAY goes through) has always set it, so a static guest using
        // vector registers would fail to RECORD while replaying fine. No static fixture used a
        // vector register until M12's vecsurvive, which is why nothing caught it before.
        vcpu.set_sys(sysreg::CPACR_EL1, CPACR_FP_ON).unwrap();
        vcpu.set_trap_debug_exceptions(true).unwrap();          // route SS/breakpoint exits to the VMM (Box_::step)
        vcpu.set_sys(sysreg::SP_EL0, STACK_TOP_IPA).unwrap();
        vcpu.set_reg(reg::CPSR, 0x0).unwrap();                  // EL0t
        vcpu.set_reg(reg::PC, loaded.entry).unwrap();
        Box_ { vm, vcpu, backings, reservations: Vec::new(), noaccess: Vec::new(), mmap_next: MMAP_BASE, shared: Default::default(), bootstrap_port: None, l2_host, next_l3, last_far: 0, watch_far: 0, synthetic_tsc: SYNTH_TSC_START, cache_refault_ipa: 0, cache_refault_count: 0, cache: None, bps_armed: false, wps_armed: false, watch_ranges: Vec::new(), syscall_watch_hit: None, pac_enabled: pac, stack_top: STACK_TOP_IPA, stack_size: GRANULE as u64, tlbi_stub_ready: false, fds: FdTable::new(), sigtable: SigTable::default(), threads: thread::ThreadTable::new(thread::ThreadCtx::zeroed()), thread_start_pc: None, wq_thread_pc: None, pthread_size: None, fall_throughs: 0, window_cap: PTR_WINDOW_CAP, canary_disturbances: 0, kq: kq::WorkqKqueue::default(), excl: None, gkq: gkq::GuestKqueues::default(), psynch: psynch::Psynch::default(), jit: jit::JitSet::default(), sleep: sleep::SleepModel::default(), sems: sema::Semaphores::default(), itimer: timer::RealTimer::default(), sockpark: net::SockPark::default(), children: children::Children::default(), child_rec: record_children::ChildRec::default(), stall: None, stream_log: None, faststep: None, fast_rest: Default::default(), fast_off: false, fast_miscount: false, net_held: net::Held::default(), host_clock: 0, clock_owed: 0, reclaim: None, shared_region_end: SHARED_REGION_END_MIN }
    }

    pub fn sp(&self) -> u64 { self.vcpu.get_sys(sysreg::SP_EL0).unwrap() }

    /// Top of the guest's stack (exclusive) — what `kern.usrstack64` must report (M8-stack).
    pub fn stack_top(&self) -> u64 { self.stack_top }
    /// Size of the guest's stack in bytes — what `RLIMIT_STACK` must report (M8-stack).
    pub fn stack_size(&self) -> u64 { self.stack_size }

    /// `[start, end)` of the stack the guest BELIEVES it has but retrace does not back — reserved by
    /// `reserve_believed_stack` at the end of the DYNAMIC load path (`load_dynamic`), grown
    /// page-by-page by `commit_reserved_page`. Excludes libstd's guard page by one granule at the
    /// bottom, and the really-backed stack at the top.
    ///
    /// Ignores `&self` and returns the same compile-time window for any `Box_` — it is not
    /// per-instance state. In particular a `Box_` built by the STATIC `Box_::load` path has no such
    /// reservation at all; this accessor still returns the dynamic-path window regardless, so callers
    /// on the static path must not treat its answer as meaning anything was reserved.
    pub fn believed_stack_window(&self) -> (u64, u64) { (GUARD_TOP, DYN_STACK_BOTTOM) }

    /// Re-sign a batch of shared-cache auth slots with the GUEST's fixed PAC keys, returning the
    /// signed pointers (in slot order). Each slot is signed in-guest with `pacia` (IA,
    /// `key_is_data == false`) or `pacda` (DA, `key_is_data == true`) — the guest's own keys sign by
    /// definition, so the result authenticates under the same keys the guest will use to load the
    /// cache. Does NOT disturb the caller's guest state: the stub runs on a dedicated scratch region
    /// and the full architectural state is saved and restored around it (see `run_pac_batch`).
    pub fn sign_slots(&mut self, slots: &[AuthSlot]) -> Vec<u64> {
        // PAC-off guest: the real OS gives a non-arm64e process a REBASE-ONLY cache — its `braa`s
        // are plain `br`s over raw pointers. `pacia`/`pacda` on the stub would NOP to the same
        // result, but making this an INTENDED mode rather than an accident is the point (and it
        // saves a vCPU round-trip per cache data page).
        if !self.pac_enabled { return slots.iter().map(|s| s.target_va).collect(); }
        let entries: Vec<(u64, u64, u64)> = slots
            .iter()
            .map(|s| (s.target_va, s.modifier, if s.key_is_data { OP_PACDA } else { OP_PACIA }))
            .collect();
        self.run_pac_batch(&entries)
    }

    /// The inverse in-guest oracle: authenticate each `(signed_ptr, modifier, key_is_data)` via
    /// `autia`/`autda` and return the recovered pointer — equal to the original target iff the
    /// signature is valid under the guest's keys. Used to round-trip-verify `sign_slots` (and to
    /// audit a re-signed cache). Same scratch + full save/restore. NB: a WRONG modifier makes
    /// `autia`/`autda` fault under FEAT_FPAC (surfaced as a loud panic by `run_sign_stub`).
    pub fn authenticate(&mut self, items: &[(u64, u64, bool)]) -> Vec<u64> {
        let entries: Vec<(u64, u64, u64)> = items
            .iter()
            .map(|&(p, m, kd)| (p, m, if kd { OP_AUTDA } else { OP_AUTIA }))
            .collect();
        self.run_pac_batch(&entries)
    }

    /// Install the dyld-shared-cache demand-pager: parse the system cache (`DEFAULT_CACHE_PATH`) +
    /// its subcaches into an IPA routing table and keep the subcache files open for
    /// [`page_in_cache`](Self::page_in_cache) to `pread` pristine pages from. Called by the
    /// record/replay dispatch on the kernel cache-mapping syscall (#536) — on BOTH record and
    /// replay, so both sides page identical bytes. Idempotent (a second #536 is a no-op).
    pub fn install_cache_pager(&mut self) {
        if self.cache.is_none() {
            self.cache = Some(load_host_cache());
        }
    }

    /// Demand-page one shared-cache page at the faulting IPA `ipa`, staging it into an anonymous
    /// guest page (SPTM: never a file-backed map). Returns `true` iff `ipa` fell inside a cache
    /// mapping and was serviced (or was already staged); `false` if no pager is installed or `ipa`
    /// is outside every cache mapping (a genuine fault for the caller to surface).
    ///
    /// A pure deterministic function of (file bytes, slide 0, the guest's fixed PAC keys), so the
    /// record/replay dispatch routes cache faults here on BOTH sides and NEVER writes the page
    /// bytes into the trace (they are regenerated). Order:
    /// - **DATA** (v5 slide-info): `pread` the pristine page → [`walk_page`] rebases regular slots
    ///   in place and collects the auth slots → [`sign_slots`](Self::sign_slots) re-signs them with
    ///   the guest keys → write each signed pointer back at its slot offset → map at the cache IPA
    ///   under the default RW+non-exec stage-1 (the identity block map already covers the window).
    /// - **TEXT** (no slide-info): `pread` → M49's exclusive rewrite (`rewrite_staged_code`) →
    ///   map + [`set_region_exec`](Self::set_region_exec) (RO+exec `ATTR_CODE`), no fixups. Sound
    ///   without a TLBI: the cache window's blocks are pristine (never translated) until the guest
    ///   first faults them in here.
    pub fn page_in_cache(&mut self, ipa: u64) -> bool {
        // Move the routing table out so its borrows don't collide with `&mut self` (sign_slots /
        // vm.map / set_region_exec); restore it before returning. `CacheMeta` never references
        // `self`, so this is a plain take/put.
        let Some(cache) = self.cache.take() else { return false }; // no pager installed
        let page_base = ipa & !(GRANULE as u64 - 1);
        // Safety net: an ALREADY-mapped cache page that keeps re-faulting is a bug the VMM cannot
        // fix by re-running (e.g. a stale-TLB permission fault), and would otherwise hang the VM.
        // Track consecutive re-faults of the same already-mapped IPA and panic loudly instead.
        if self.host_span(page_base).is_some() {
            if self.cache_refault_ipa == page_base {
                self.cache_refault_count += 1;
                assert!(self.cache_refault_count < 8,
                    "cache page {page_base:#x} re-faults while already mapped — likely a stale-TLB \
                     permission fault (stage-1 attr wrong / block promoted without TLBI)");
            } else {
                self.cache_refault_ipa = page_base;
                self.cache_refault_count = 1;
            }
        } else {
            self.cache_refault_ipa = 0;
            self.cache_refault_count = 0;
        }
        let mut page = [0u8; GRANULE];
        let handled = match cache.stage_page(ipa, &mut page) {
            None => {
                // Not one of the cache's file mappings. The one legitimate in-window address that
                // is not a file mapping is the kernel-created per-process DYNAMIC DATA region at the
                // top of the shared region. dyld REQUIRES it: `dynamicRegion()` checks a
                // `"dyld_data    v3"` magic (else "mapped cache does not contain dynamic config
                // data" → fatal) and `getDyldCacheFileID` needs a non-zero FileIdTuple. Stage an
                // anon page carrying the header (magic + the cache file's dev/ino) at the region
                // base. Deterministic; identical on record & replay. Any other in-window miss is a
                // genuine fault (returns false → surfaced loudly).
                match cache.dynamic_data_region() {
                    Some((dda, dds)) if (dda..dda.wrapping_add(dds)).contains(&page_base) => {
                        if self.host_span(page_base).is_none() {
                            let (host, rlen) = alloc_pages(GRANULE); // zero-filled
                            if page_base == dda {
                                let hdr = cache.dynamic_data_header();
                                unsafe { std::ptr::copy_nonoverlapping(hdr.as_ptr(), host, hdr.len()); }
                            }
                            self.vm.map(host, page_base, rlen, MemFlags::RWX).expect("hv_vm_map (cache dyn-data page)");
                            self.backings.push(Backing { host, ipa: page_base, len: rlen });
                        }
                        true
                    }
                    _ => false, // not a cache IPA — a genuine fault
                }
            }
            Some(region) => {
                if self.host_span(page_base).is_none() {
                    if region.is_exec {
                        // TEXT: stage the file's bytes (no fixups), then ensure RO+exec (`ATTR_CODE`)
                        // stage-1. In the dynamic path this is a NO-OP: load_dynamic pre-promotes
                        // every cache exec mapping to ATTR_CODE from the cache's OWN mappings BEFORE
                        // the guest translates them (so a text fault is a pure stage-2 fault with no
                        // stale-block-TLB gap, and the block is already an L3 table with the page
                        // already ATTR_CODE — set_region_exec finds it and changes nothing). It is
                        // load-bearing only for a pager driven without that pre-promotion (tests).
                        let (host, rlen) = alloc_pages(GRANULE);
                        unsafe { std::ptr::copy_nonoverlapping(page.as_ptr(), host, GRANULE); }
                        // M49 §3e X3: the page's discarded-status exclusive pairs (the cache's
                        // dyld and libsystem_kernel getpid pairs, t0 M3) become plain accesses
                        // before the guest can fetch them. Replay pages the same file bytes here.
                        // SAFETY: `host` is the fresh GRANULE-byte allocation just filled.
                        unsafe { rewrite_staged_code(host, GRANULE); }
                        self.vm.map(host, page_base, rlen, MemFlags::RWX).expect("hv_vm_map (cache text page)");
                        self.backings.push(Backing { host, ipa: page_base, len: rlen });
                        self.set_region_exec(page_base, GRANULE as u64);
                    } else if let Some(si) = region.slide_info {
                        // DATA with fixups: rebase regulars in place, re-sign auth slots (guest keys).
                        let auth = walk_page(&mut page, si, region.page_index, 0 /* slide 0 */, region.mapping_base);
                        let signed = self.sign_slots(&auth);
                        for (slot, val) in auth.iter().zip(signed) {
                            page[slot.offset..slot.offset + 8].copy_from_slice(&val.to_le_bytes());
                        }
                        let (host, rlen) = alloc_pages(GRANULE);
                        unsafe { std::ptr::copy_nonoverlapping(page.as_ptr(), host, GRANULE); }
                        self.vm.map(host, page_base, rlen, MemFlags::RWX).expect("hv_vm_map (cache data page)");
                        self.backings.push(Backing { host, ipa: page_base, len: rlen });
                    } else {
                        // Read-only DATA with no slide-info (e.g. __LINKEDIT, read-only const with no
                        // pointers): stage the pristine bytes as-is — no rebase, no re-sign. Maps
                        // under the default RW+non-exec stage-1 (the identity block already covers it).
                        let (host, rlen) = alloc_pages(GRANULE);
                        unsafe { std::ptr::copy_nonoverlapping(page.as_ptr(), host, GRANULE); }
                        self.vm.map(host, page_base, rlen, MemFlags::RWX).expect("hv_vm_map (cache ro-data page)");
                        self.backings.push(Backing { host, ipa: page_base, len: rlen });
                    }
                }
                true
            }
        };
        self.cache = Some(cache);
        handled
    }

    /// Demand-commit one page inside a tracked PROT_NONE reservation on first touch — the moral
    /// twin of [`page_in_cache`](Self::page_in_cache), minus the file read and re-sign. On a
    /// stage-2 translation fault, if the faulting page base lies inside a reservation recorded by
    /// [`guest_vm_reserve`](Self::guest_vm_reserve) and is not already backed, back exactly that one
    /// page with a fresh zeroed anon page (`MemFlags::RWX`; stage-1 `ATTR_DATA` governs — a data
    /// page, W^X preserved) and return `true`. A fault outside every reservation (a genuine wild
    /// pointer) returns `false`, and the access stays a fault (since M49, `resolve_stage2`'s F2
    /// makes it the guest's own): the committer must never materialize untracked memory. No TLBI —
    /// a fresh IPA the guest never translated (same soundness as the cache pager).
    ///
    /// Deterministic and trace-free: record and replay re-execute the guest's own stores, fault at
    /// the same IPAs in the same order, and commit identical all-zero pages, so nothing about a
    /// committed page enters the trace (same posture as the cache pager, timebase MRS, FPAC strip).
    pub fn commit_reserved_page(&mut self, ipa: u64) -> bool {
        let page_base = ipa & !(GRANULE as u64 - 1);
        // Strict gate: only pages inside a tracked reservation are demand-committable. Everything
        // else stays a fault (`resolve_stage2` converts it under M49 F2 or surfaces it via
        // describe_stop) — no wild materialization.
        if !self.in_reservation(page_base) {
            return false;
        }
        // Already backed (host_span hit): don't double-map. Returning false here is the refault
        // guard — unlike page_in_cache, which re-runs already-mapped cache pages and thus needs an
        // 8-strike anti-spin counter, the committer cannot spin: a re-fault on an already-committed
        // data page is an unfixable bug (stale-TLB / permission) that goes straight to the fatal
        // describe_stop path, so it fails loud rather than livelocking.
        if self.host_span(page_base).is_some() {
            return false;
        }
        let (host, rlen) = alloc_pages(GRANULE); // zero-filled
        self.vm.map(host, page_base, rlen, MemFlags::RWX).expect("hv_vm_map (commit reserved page)");
        self.backings.push(Backing { host, ipa: page_base, len: rlen });
        true
    }

    /// Is the page holding `ipa` inside a tracked reservation? `commit_reserved_page`'s gate, shared
    /// with `check_writable_va` (M48) so a probe and the committing write cannot disagree.
    fn in_reservation(&self, ipa: u64) -> bool {
        let page_base = ipa & !(GRANULE as u64 - 1);
        self.reservations.iter().any(|&(start, len)| page_base >= start && page_base < start + len)
    }

    /// The faulting guest-physical address (FAR/IPA) of the most recent non-syscall VM exit
    /// (`Stop::Other`). The record/replay dispatch feeds this to [`page_in_cache`](Self::page_in_cache)
    /// to service cache-window stage-2 faults.
    pub fn fault_ipa(&self) -> u64 { self.last_far }

    /// The address that the last armed watchpoint was hit at. It is the debugger's and no fault of the program's, so it is apart from `last_far`, which a
    /// checkpoint carries and `regs` shows.
    pub fn watch_far(&self) -> u64 { self.watch_far }

    fn note_far(&mut self, e: &hv_sys::Exit) {
        if matches!(ec_of(e.syndrome), Ec::Breakpoint | Ec::Watchpoint) { self.watch_far = e.virtual_address } else { self.last_far = e.virtual_address }
    }

    /// M49 §3d F1: resolve a `Stop::Other` that is a stage-2 abort. This is the one copy of the
    /// chain the record loop, replay's `advance` and the four step loops each used to spell out, so
    /// they decide alike by construction (symmetry rule 1). In order:
    /// 1. the shared-cache pager;
    /// 2. the reservation committer (each of the two declines what is not its own);
    /// 3. M49 F2: the conversion of an EL0 touch of unbacked memory into the stage-1 fault native
    ///    takes.
    ///
    /// `esr` is the stop's own syndrome (HVF's ESR_EL2), which the box does not keep. Below the
    /// trace: every input is box state rebuilt identically on both sides, so nothing about the
    /// decision is recorded. M51: a stop that is not an abort skips the pagers and goes to
    /// `resolve_exception` (C13).
    pub fn resolve_stage2(&mut self, esr: u64) -> Stage2 {
        // M51 C13: only an abort's FAR is an address the pagers may own. Any other class's FAR is
        // UNKNOWN (a `brk`'s, an undefined instruction's), so paging at it would act on junk.
        if !matches!(ec_of(esr), Ec::DataAbort | Ec::InstrAbort) {
            return self.resolve_exception(esr);
        }
        let ipa = self.fault_ipa();
        if self.page_in_cache(ipa) { return Stage2::Resolved { committed: false }; }
        if self.commit_reserved_page(ipa) { return Stage2::Resolved { committed: true }; }
        match self.convert_stage2_abort(esr) {
            Ok(converted) => converted,
            // M50: a decline M2 classed a wall carries the marker from its site; every other is a bug.
            Err(why) => match Unsupported::from_marked(&why) {
                Some(u) => Stage2::Wall(Unsupported::new(u.category, format!("{} ({})", u.what, self.describe_stop(esr)))),
                None => Stage2::Bug(format!("{}; M49 F2 left it loud: {why}", self.describe_stop(esr))),
            },
        }
    }

    /// M49 §3d F2: emulate the exception entry a stage-1 translation fault makes, for an EL0 access
    /// that passed retrace's identity stage 1 and missed stage 2 at an IPA nothing backs, after both
    /// pagers declined it. Field by field (t0 M5, and the plan's probe on `wildstore.s`):
    /// - ELR_EL1 is the faulting pc. At a stage-2 exit the vCPU's PC is the faulting instruction,
    ///   while ELR_EL1 still holds the last syscall's return (`faults-report.md` §2).
    /// - SPSR_EL1 is the guest's PSTATE (EL0t), with `PSTATE_SS` cleared. On the stepping path
    ///   `step()` has already cleared it, so a later delivery's frame carries the PSTATE record saw.
    /// - FAR_EL1 is the faulting VA, HVF's `virtual_address`, valid because FnV is clear.
    /// - ESR_EL1 is `retrace_arch::stage2_abort_as_stage1`'s answer: EC, IL, WnR and CM, with DFSC
    ///   0x07 (R2).
    /// - CPSR is `EXC_ENTRY_CPSR`, and the pc is VBAR_EL1 + 0x400, the lower-EL synchronous vector.
    ///
    /// The next `run()` executes that slot's `hvc #2` and returns `Stop::Fault` through the arm a
    /// stage-1 fault takes, so `signal_of_esr`, `deliver_signal_to` and `Event::Crash` run as they
    /// do for any stage-1 fault. `Err` names why the stop stays loud. M51: the writes are `enter_el1`'s.
    ///
    /// A FAR with a top-byte tag (a TBI0 pointer) is refused before the lookup (M49 final review
    /// M1). Both pagers were handed the raw FAR and decline a tagged address they would own
    /// untagged, so converting it could turn a reservation the committer should have backed into a
    /// SIGSEGV native never takes. The stop stays the recorder error it was before M49; stripping
    /// the tag for the pagers is owed.
    fn convert_stage2_abort(&mut self, esr: u64) -> Result<Stage2, String> {
        let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
        let esr1 = retrace_arch::stage2_abort_as_stage1(esr, cpsr)?;
        let far = self.last_far;
        if far & !excl::TAG_MASK != 0 {
            return Err(retrace_arch::wall(WallCategory::Memory,
                format!("FAR {far:#x} carries a top-byte tag, which the pagers did not strip")));
        }
        let ipa = self.va_to_ipa(far).ok_or_else(|| format!(
            "stage 1 has no leaf for {far:#x}, so the walk that missed stage 2 was not the guest's"))?;
        if self.host_span(ipa).is_some() {
            return Err(format!("IPA {ipa:#x} is backed, so stage 2 and the box's backings disagree"));
        }
        let pc = self.enter_el1(esr1, far);
        Ok(Stage2::Converted { pc, esr: esr1, far })
    }

    /// The exception entry the hardware makes for an EL0 exception taken to EL1: ELR_EL1 the pc,
    /// SPSR_EL1 the PSTATE with `PSTATE_SS` cleared, FAR_EL1, ESR_EL1, CPSR `EXC_ENTRY_CPSR`, and the
    /// pc VBAR_EL1 + 0x400, the lower-EL synchronous vector. Returns the pc it entered from. M49's
    /// stage-2 conversion and M51's `brk` (which `MDCR_EL2.TDE` sends to EL2 instead) share it; the
    /// next `run()` executes that slot's `hvc #2`.
    fn enter_el1(&mut self, esr1: u64, far: u64) -> u64 {
        let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
        let pc = self.pc();
        let vbar = self.vcpu.get_sys(sysreg::VBAR_EL1).unwrap();
        self.vcpu.set_sys(sysreg::ELR_EL1, pc).unwrap();
        self.vcpu.set_sys(sysreg::SPSR_EL1, cpsr & !PSTATE_SS).unwrap();
        self.vcpu.set_sys(sysreg::FAR_EL1, far).unwrap();
        self.vcpu.set_sys(sysreg::ESR_EL1, esr1).unwrap();
        self.vcpu.set_reg(reg::CPSR, EXC_ENTRY_CPSR).unwrap();
        self.vcpu.set_reg(reg::PC, vbar + 0x400).unwrap();
        pc
    }

    /// M51 §3b: a stop that is not an abort. An EL0 trap native defines that went straight to EL2
    /// (a `brk`: `MDCR_EL2.TDE` routes it there) enters the guest's EL1 vector as it would have
    /// without TDE, and the next `run()` returns it as the `Stop::Fault` every other converted trap
    /// is (C7). Any other class taken from EL0 is the guest's own exception and a wall (M50 D4); one
    /// taken from EL1 is retrace's own code, a bug.
    fn resolve_exception(&mut self, esr: u64) -> Stage2 {
        let (el0, direct) = self.exception_origin();
        if el0 && direct {
            let pc = self.pc();
            let w = self.read_va_prefix(pc, 4);
            if retrace_arch::convertible_trap(esr, <[u8; 4]>::try_from(&w[..]).ok().map(u32::from_le_bytes)) {
                let far = if (esr >> 26) & 0x3f == 0x22 { pc } else { 0 };
                let pc = self.enter_el1(esr, far);
                return Stage2::Converted { pc, esr, far };
            }
        }
        match self.exception_wall(esr) {
            Some(u) if el0 => Stage2::Wall(u),
            _ => Stage2::Bug(self.describe_stop(esr)),
        }
    }

    /// M51 §3b: where the exception a non-abort stop reports was taken from, as `(el0, direct)`.
    /// `direct` is a stop that went straight to EL2, leaving the vCPU in the guest's own context, so
    /// CPSR holds the PSTATE it was taken from. Otherwise the EL1 vector took it, the trampoline's
    /// `hvc` reported it (the pc is inside the vector table, as `exception_wall` reads it), and
    /// SPSR_EL1 holds that PSTATE. `el0` is whether that PSTATE's EL is 0.
    fn exception_origin(&self) -> (bool, bool) {
        let direct = !(TRAMPOLINE_IPA..TRAMPOLINE_IPA + 0x800).contains(&self.pc());
        let pstate = if direct {
            self.vcpu.get_reg(reg::CPSR).unwrap()
        } else {
            self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap()
        };
        ((pstate >> 2) & 3 == 0, direct)
    }

    /// M51 §3b (C7): an EL0 exception the EL1 vector took that native defines (`convertible_trap`)
    /// is the `Stop::Fault` a stage-1 abort is. Its pc is ELR_EL1, and its FAR is FAR_EL1 for a
    /// misaligned pc and 0 otherwise: FAR_EL1 is UNKNOWN for the other classes, and native reports 0.
    /// `None` leaves the stop the `Stop::Other` it was. `run()` and `run_one_for_step()` both ask
    /// here, so record, replay and the step loops convert alike (symmetry rule 2).
    fn trap_fault(&mut self, esr1: u64) -> Option<Stop> {
        let spsr = self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap();
        if (spsr >> 2) & 3 != 0 { return None; }
        let pc = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        let w = self.read_va_prefix(pc, 4);
        if !retrace_arch::convertible_trap(esr1, <[u8; 4]>::try_from(&w[..]).ok().map(u32::from_le_bytes)) {
            return None;
        }
        let far = if (esr1 >> 26) & 0x3f == 0x22 { self.vcpu.get_sys(sysreg::FAR_EL1).unwrap() } else { 0 };
        self.last_far = far;
        Some(Stop::Fault { pc, esr: esr1, far })
    }

    /// The live stage-1 leaf descriptor for `ipa`, walking the L2/L3 the box maintains: an L3 page
    /// descriptor where the block has been promoted, otherwise the L2 block descriptor itself.
    /// `None` when there is no live L2, the IPA is outside the guest IPA space, or the promoted L3 is
    /// not among the tracked backings. Shared by the attribute observables below.
    fn leaf_desc(&self, ipa: u64) -> Option<u64> {
        if self.l2_host.is_null() { return None; }
        let bi = (ipa / BLK) as usize;
        if bi >= L2_ENTRIES { return None; }
        let l2 = unsafe { std::slice::from_raw_parts(self.l2_host as *const u64, L2_ENTRIES) };
        if l2[bi] & 0x3 == DESC_TABLE {
            let l3_ipa = l2[bi] & !(GRANULE as u64 - 1);
            let host = self.backings.iter().find(|b| b.ipa == l3_ipa).map(|b| b.host)?;
            let l3 = unsafe { std::slice::from_raw_parts(host as *const u64, 2048) };
            let idx = ((ipa - bi as u64 * BLK) / GRANULE as u64) as usize;
            Some(l3[idx])
        } else {
            Some(l2[bi]) // block descriptor: identity data block, never executable
        }
    }

    /// Test/diagnostic observable: is the stage-1 leaf mapping for `ipa` executable at EL0
    /// (`ATTR_CODE`: UXN clear)? A default data block (or a promoted `ATTR_DATA` page) is
    /// non-exec; only a `set_region_exec` page (guest code, the sign stub, or a paged-in cache
    /// TEXT page) is.
    pub fn ipa_is_exec(&self, ipa: u64) -> bool {
        let Some(leaf) = self.leaf_desc(ipa) else { return false };
        leaf & 0x3 != 0 && leaf & UXN == 0
    }

    /// Make `[ipa, ipa+len)` inaccessible to EL0 — the guest asked for `PROT_NONE`, so the page
    /// tables say so and the hardware enforces it. Page-granular: the range is rounded out to whole
    /// pages, since a stage-1 leaf is the finest thing that can carry an attribute.
    ///
    /// **Requires every page in the range to be backed, and asserts otherwise.** That is M13's
    /// central invariant, and it is what makes the fault unambiguous: a protected page is backed, so
    /// an EL0 access takes a stage-1 PERMISSION fault via the EL1 trampoline and arrives as
    /// `Stop::Fault` for M12's disposition check; a reserved-but-uncommitted page is unbacked, so its
    /// access takes a stage-2 TRANSLATION fault direct to EL2 and arrives as `Stop::Other` for
    /// `commit_reserved_page`. Two exception routes, two `Stop` variants — the hardware separates
    /// "reserved and committable" from "protected, must fault", and no software gate has to.
    ///
    /// **The TLBI is a correctness requirement here, not a precaution.** Every other caller of
    /// `set_region_attr` stamps a fresh IPA the guest has never translated — the sign stub, the TLBI
    /// stub, a cache page, a fresh exec mmap — and each documents that as its soundness argument.
    /// This one stamps a page the guest is actively using (libstd's guard page lives inside the stack
    /// it is running on). A missing flush leaves a stale PERMISSIVE entry, so the guard silently
    /// fails to guard: the precise class of quiet wrong answer this milestone exists to remove.
    ///
    /// Deterministic and trace-free: a pure function of the guest's own protection calls, which are
    /// already recorded syscalls that replay re-dispatches through this same method.
    pub fn protect_none(&mut self, ipa: u64, len: u64) {
        let g = GRANULE as u64;
        let start = ipa & !(g - 1);
        let end = (ipa.saturating_add(len) + g - 1) & !(g - 1);
        if end <= start { return; }
        let mut p = start;
        while p < end {
            if self.host_span(p).is_none() {
                retrace_arch::refuse!(Memory, "protect_none: no backing for {p:#x} (in [{start:#x},{end:#x})). No-access \
                 protection is modelled only on backed pages.");
            }
            p += g;
        }
        self.set_region_attr(start, end - start, ATTR_NONE);
        self.noaccess.push((start, end - start));
        // The guest may already hold a translation for these pages — unlike every other stamp site.
        self.flush_guest_tlb();
    }

    /// Restore ordinary EL0 read/write access to `[ipa, ipa+len)` and drop it from the protection
    /// map. The mirror of [`protect_none`](Self::protect_none), and it needs the same flush for the
    /// same reason in the opposite direction: a stale RESTRICTIVE entry would keep faulting on a page
    /// the guest has legitimately unprotected.
    ///
    /// Restores `ATTR_DATA` unconditionally rather than whatever the page held before it was
    /// protected. Today those are the same thing — only `ATTR_DATA` pages are ever protected, since
    /// code pages are read-only and no guest protects them — and the choice is documented rather than
    /// incidental: a general protection map would have to remember the prior attribute instead.
    pub fn unprotect(&mut self, ipa: u64, len: u64) {
        let g = GRANULE as u64;
        let start = ipa & !(g - 1);
        let end = (ipa.saturating_add(len) + g - 1) & !(g - 1);
        if end <= start { return; }
        self.set_region_attr(start, end - start, ATTR_DATA);
        subtract_range(&mut self.noaccess, start, end - start);
        self.flush_guest_tlb();
    }

    /// Drop any no-access protection covering `[ipa, ipa+len)` as part of tearing that range down.
    ///
    /// Both teardown paths need this, and neither may use a bare `subtract_range`: stage-1 leaves
    /// live in the box's OWN page tables and survive a stage-2 unmap ("the stage-1 identity block
    /// stays" — [`guest_munmap`](Self::guest_munmap)), so dropping only the MAP would leave the
    /// hardware still denying EL0 at an IPA the guest has legitimately released. The next mapping
    /// there would then fault on a protection its guest never asked for and cannot see or undo —
    /// the same silent wrong answer, one layer down, that M13 exists to remove.
    ///
    /// [`unprotect`](Self::unprotect) resets the leaf, subtracts the range and flushes; the overlap
    /// test keeps the common never-protected teardown free of a needless guest TLBI.
    fn drop_protection(&mut self, ipa: u64, len: u64) {
        let end = ipa.saturating_add(len);
        if self.noaccess.iter().any(|&(s, l)| ipa < s + l && s < end) {
            self.unprotect(ipa, len);
        }
    }

    /// The tracked no-access extents as `(start, len)` (test/diagnostic observability, the twin of
    /// [`reservations`](Self::reservations)).
    pub fn noaccess(&self) -> &[(u64, u64)] { &self.noaccess }

    /// Test/diagnostic observable: does the stage-1 leaf for `ipa` deny EL0 all access (`ATTR_NONE`:
    /// AP bits `0b00`)? The AP field uniquely identifies the four attributes this box installs —
    /// `ATTR_NONE` `0x00`, `ATTR_DATA` `0x40`, `ATTR_TRAMP` `0x80`, `ATTR_CODE` `0xC0` — so testing
    /// it is exact rather than heuristic.
    pub fn ipa_is_noaccess(&self, ipa: u64) -> bool {
        let Some(leaf) = self.leaf_desc(ipa) else { return false };
        leaf & 0x3 != 0 && leaf & 0xC0 == 0x00
    }

    /// Test/diagnostic observable (M48): does the stage-1 leaf for `ipa` give EL0 read and write
    /// (`ATTR_DATA`: AP `0b01`)? The twin of [`ipa_is_noaccess`](Self::ipa_is_noaccess), exact for
    /// the same reason: the AP field names each of the four attributes this box installs.
    pub fn ipa_is_el0_writable(&self, ipa: u64) -> bool {
        let Some(leaf) = self.leaf_desc(ipa) else { return false };
        leaf & 0x3 != 0 && leaf & 0xC0 == 0x40
    }

    /// Lazy-init the signing scratch on first use: a stub CODE page (RO+exec, ATTR_CODE) and an I/O
    /// TABLE page (RW+non-exec) at fixed reserved IPAs. W^X: the stub is code, so it is promoted to
    /// ATTR_CODE via the live-page-table path (`set_region_exec`) — never mapped writable+exec at
    /// stage-1 (that HANGS the vCPU on Apple Silicon). Both are anon (SPTM: never file-backed). A
    /// stage-2 backing at SIGN_STUB_IPA means already-initialized (nothing else ever maps there).
    fn ensure_sign_scratch(&mut self) {
        if self.host_span(SIGN_STUB_IPA).is_some() { return; }
        // Stub page: write the stub bytes, stage-2-map, then promote its stage-1 to RO+exec.
        let (stub_host, stub_len) = alloc_pages(GRANULE);
        for (i, w) in SIGN_STUB.iter().enumerate() {
            unsafe { std::ptr::copy_nonoverlapping(w.to_le_bytes().as_ptr(), stub_host.add(i * 4), 4); }
        }
        self.vm.map(stub_host, SIGN_STUB_IPA, stub_len, MemFlags::RWX).expect("hv_vm_map (sign stub)");
        self.backings.push(Backing { host: stub_host, ipa: SIGN_STUB_IPA, len: stub_len });
        // Table page: RW+non-exec (block 0's default ATTR_DATA); just stage-2-map it.
        let (tbl_host, tbl_len) = alloc_pages(GRANULE);
        self.vm.map(tbl_host, SIGN_TABLE_IPA, tbl_len, MemFlags::RWX).expect("hv_vm_map (sign table)");
        self.backings.push(Backing { host: tbl_host, ipa: SIGN_TABLE_IPA, len: tbl_len });
        // W^X: RO+exec stage-1 for the stub page only (the table stays ATTR_DATA). Sound without a
        // TLBI: SIGN_STUB_IPA is a fresh IPA the guest has never translated (set_region_exec's
        // invariant), so its first fetch does a clean walk and sees ATTR_CODE.
        self.set_region_exec(SIGN_STUB_IPA, GRANULE as u64);
    }

    /// Run the in-guest pac*/aut* stub over `entries` (`(value, modifier, op)`), returning the
    /// per-entry result. Batched: one `hv_vcpu_run` per SIGN_CHUNK-sized table-full of entries.
    /// Saves the FULL architectural state up front and restores it after every chunk completes, so
    /// a mid-run caller sees byte-identical registers. Drives its OWN run loop (not the main
    /// dispatch), so the stub's terminating `svc` is unambiguous.
    fn run_pac_batch(&mut self, entries: &[(u64, u64, u64)]) -> Vec<u64> {
        self.ensure_sign_scratch();
        let saved = self.save_state();
        let mut out = Vec::with_capacity(entries.len());
        for chunk in entries.chunks(SIGN_CHUNK) {
            // Fill the table page: [value, modifier, op] per 24-byte entry.
            let (tbl, avail) = self.host_span(SIGN_TABLE_IPA).expect("sign table not mapped");
            assert!(chunk.len() * PAC_ENTRY_BYTES <= avail, "sign chunk overflows table page");
            for (i, &(value, modifier, op)) in chunk.iter().enumerate() {
                let base = i * PAC_ENTRY_BYTES;
                for (k, word) in [value, modifier, op].into_iter().enumerate() {
                    unsafe {
                        std::ptr::copy_nonoverlapping(word.to_le_bytes().as_ptr(), tbl.add(base + k * 8), 8);
                    }
                }
            }
            // Point the vCPU at the stub: x9 = table, x10 = count, PC = stub, EL0t.
            self.vcpu.set_reg(reg::x(9), SIGN_TABLE_IPA).unwrap();
            self.vcpu.set_reg(reg::x(10), chunk.len() as u64).unwrap();
            self.vcpu.set_reg(reg::PC, SIGN_STUB_IPA).unwrap();
            self.vcpu.set_reg(reg::CPSR, 0).unwrap(); // EL0t (matches the guest's normal execution EL)
            self.run_sign_stub();
            // Read each result back (written over the value field at offset 0).
            let (tbl, _) = self.host_span(SIGN_TABLE_IPA).expect("sign table not mapped");
            for i in 0..chunk.len() {
                let mut b = [0u8; 8];
                unsafe { std::ptr::copy_nonoverlapping(tbl.add(i * PAC_ENTRY_BYTES), b.as_mut_ptr(), 8); }
                out.push(u64::from_le_bytes(b));
            }
        }
        self.restore_state(&saved);
        out
    }

    /// Drive the stub to its terminating `svc`. The stub's per-entry loop stays in EL0 until done,
    /// so exactly one `hv_vcpu_run` should reach the `svc` → trampoline → EL2 (EC=HVC); we confirm
    /// the underlying EL1 syndrome is SVC (not an FPAC auth-failure / abort). The bounded loop +
    /// panics turn a stub/W^X mistake into a loud failure instead of silent garbage. (A W^X hang
    /// where `hv_vcpu_run` never returns is caught by the external process-group timeout.)
    fn run_sign_stub(&mut self) {
        for _ in 0..SIGN_STUB_BOUND {
            // M64: enters the guest without the pre-entry stall arm: this runs only while handling an exit
            // that already interrupted the stall prover, which therefore holds no candidate across it.
            let e = self.vcpu.run().expect("hv_vcpu_run (sign stub)");
            if e.reason != EXIT_EXCEPTION { continue; }
            match ec_of(e.syndrome) {
                Ec::Hvc => {
                    let esr1 = self.vcpu.get_sys(sysreg::ESR_EL1).unwrap();
                    match ec_of(esr1) {
                        Ec::Svc => return, // the stub's terminating svc: this chunk is done
                        other => panic!(
                            "sign stub faulted at EL0: ESR_EL1 EC={other:?} (esr={esr1:#x}) — wrong \
                             modifier (FEAT_FPAC) or a stub bug (bad encoding / non-exec stub page)"
                        ),
                    }
                }
                _ => panic!(
                    "unexpected VM exit during sign stub: syndrome={:#x} far={:#x} (scratch mis-mapped?)",
                    e.syndrome, e.virtual_address
                ),
            }
        }
        panic!("sign stub did not reach its terminating svc within {SIGN_STUB_BOUND} runs (W^X hang / bad stub)");
    }

    /// Invalidate the guest's stage-1 TLB by running `tlbi vmalle1` **on the guest vCPU itself** —
    /// the VMM cannot issue a guest TLBI, and this project never emulates an instruction the guest
    /// can run (the same rule that makes the PAC oracle run real `pac*`/`aut*`).
    ///
    /// Required whenever a stage-1 attribute changes on a range the guest may already have
    /// translated. `set_region_exec`/`set_region_attr` alone are sound only on a pristine
    /// block; this is what makes a promotion sound anywhere else.
    ///
    /// Does NOT disturb the caller's guest state: the stub runs on a dedicated scratch page and the
    /// full architectural state is saved and restored around it (`save_state`/`restore_state`, the
    /// same pair `sign_slots` uses), so a mid-run caller sees nothing.
    ///
    /// Below the trace: called from paths shared by record and replay, so it fires identically on
    /// both sides (symmetry rule 2) and never surfaces to the record/replay loop.
    ///
    /// M48: safe inside `step()`: the step and debug bits are cleared for the stub's run and
    /// restored after.
    pub fn flush_guest_tlb(&mut self) {
        self.ensure_tlbi_stub();
        // M48 (P9, walls.md §1): a JIT view flip runs this inside `step()`, with MDSCR_EL1.SS armed,
        // and the EL1 stub then takes a software-step exception (`tlbi stub faulted at EL1:
        // EC=SoftStep`). Clear SS, and MDE with it, for the stub's run, and restore both after.
        // `save_state` restores PSTATE.SS with the rest of the caller's state.
        let mdscr = self.vcpu.get_sys(sysreg::MDSCR_EL1).unwrap();
        self.vcpu.set_sys(sysreg::MDSCR_EL1, mdscr & !(MDSCR_SS | MDSCR_MDE)).unwrap();
        let saved = self.save_state();
        self.vcpu.set_reg(reg::PC, TLBI_STUB_IPA).expect("set PC (tlbi stub)");
        self.vcpu.set_reg(reg::CPSR, TLBI_STUB_CPSR).expect("set CPSR (tlbi stub)");
        self.run_tlbi_stub();
        self.restore_state(&saved);
        self.vcpu.set_sys(sysreg::MDSCR_EL1, mdscr).unwrap();
    }

    /// Lazy-init the TLBI scratch on first use: one stub CODE page at a fixed reserved IPA, RO +
    /// EL1-exec (`ATTR_TRAMP` — `tlbi` is an EL1 instruction, so this cannot share the sign stub's
    /// `ATTR_CODE` page, which sets PXN: EL0-exec, EL1 no-exec). W^X — it is written once, before it
    /// is ever promoted, and never written again.
    fn ensure_tlbi_stub(&mut self) {
        if self.tlbi_stub_ready { return; }
        let (host, rlen) = alloc_pages(GRANULE);
        unsafe {
            std::ptr::copy_nonoverlapping(
                TLBI_STUB.as_ptr() as *const u8, host, std::mem::size_of_val(&TLBI_STUB));
        }
        self.vm.map(host, TLBI_STUB_IPA, rlen, MemFlags::RWX).expect("hv_vm_map (tlbi stub)");
        self.backings.push(Backing { host, ipa: TLBI_STUB_IPA, len: rlen });
        // No TLBI needed for this promotion itself: TLBI_STUB_IPA is a fresh IPA the guest has
        // never translated (same soundness argument as the sign stub and the cache pager).
        self.set_region_attr(TLBI_STUB_IPA, GRANULE as u64, ATTR_TRAMP);
        self.tlbi_stub_ready = true;
    }

    /// Run the TLBI stub to its terminating `hvc`. From EL1 an `hvc` traps straight to EL2, so the
    /// terminating exit is a plain `Ec::Hvc` — no ESR_EL1 indirection (contrast `run_sign_stub`,
    /// whose EL0 `svc` arrives via the guest's EL1 trampoline).
    fn run_tlbi_stub(&mut self) {
        for _ in 0..TLBI_STUB_BOUND {
            // M64: no pre-entry stall arm, as in `run_sign_stub`: only reached while handling an exit that
            // already interrupted the stall prover.
            let e = self.vcpu.run().expect("hv_vcpu_run (tlbi stub)");
            if e.reason != EXIT_EXCEPTION { continue; }
            match ec_of(e.syndrome) {
                Ec::Hvc => {
                    // M64: the exit must be the stub's own last word. An `hvc #0` HVF serviced as SMCCC
                    // would fall into the zero word behind it and exit from the vector table instead.
                    let pc = self.vcpu.get_reg(reg::PC).unwrap();
                    assert_eq!(pc, TLBI_STUB_IPA + 16,
                        "tlbi stub left through an hvc at pc {pc:#x}, not at its own last word: the \
                         stub's exit was serviced by Hypervisor.framework or the stub ran off its end");
                    return; // the stub's terminating hvc: the flush is done
                }
                other => panic!(
                    "tlbi stub faulted at EL1: EC={other:?} (syndrome={:#x} far={:#x}) — bad \
                     encoding, a non-EL1-exec stub page (ATTR_TRAMP required), or CPSR not EL1h",
                    e.syndrome, e.virtual_address),
            }
        }
        panic!("tlbi stub did not reach its terminating hvc within {TLBI_STUB_BOUND} runs");
    }

    fn save_state(&self) -> SavedState {
        let mut x = [0u64; 31];
        for (i, xi) in x.iter_mut().enumerate() { *xi = self.vcpu.get_reg(reg::x(i as u32)).unwrap(); }
        SavedState {
            x,
            pc: self.vcpu.get_reg(reg::PC).unwrap(),
            cpsr: self.vcpu.get_reg(reg::CPSR).unwrap(),
            sp_el0: self.vcpu.get_sys(sysreg::SP_EL0).unwrap(),
            elr_el1: self.vcpu.get_sys(sysreg::ELR_EL1).unwrap(),
            spsr_el1: self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap(),
            esr_el1: self.vcpu.get_sys(sysreg::ESR_EL1).unwrap(),
            far_el1: self.vcpu.get_sys(sysreg::FAR_EL1).unwrap(),
        }
    }

    fn restore_state(&self, s: &SavedState) {
        for (i, &xi) in s.x.iter().enumerate() { self.vcpu.set_reg(reg::x(i as u32), xi).unwrap(); }
        self.vcpu.set_reg(reg::PC, s.pc).unwrap();
        self.vcpu.set_reg(reg::CPSR, s.cpsr).unwrap();
        self.vcpu.set_sys(sysreg::SP_EL0, s.sp_el0).unwrap();
        self.vcpu.set_sys(sysreg::ELR_EL1, s.elr_el1).unwrap();
        self.vcpu.set_sys(sysreg::SPSR_EL1, s.spsr_el1).unwrap();
        self.vcpu.set_sys(sysreg::ESR_EL1, s.esr_el1).unwrap();
        self.vcpu.set_sys(sysreg::FAR_EL1, s.far_el1).unwrap();
    }

    /// Dynamic loader: map a dynamically-linked exe at its own vmaddrs + `/usr/lib/dyld` slid to
    /// `DYLD_BASE`, build the XNU process-start stack, and set PC = dyld's slid entry. Constructs
    /// the initial box state only — running dyld is Task 9. The M1 static `load` path is untouched.
    ///
    /// `argv` is the guest's full argument vector, `argv[0]` first (the exe path — what the kernel
    /// passes and what dyld's `executable_path=` is derived from). M9 widened this from a lone
    /// `argv0`; an empty slice yields `argc=0`, which no caller does but the layout handles.
    pub fn load_dynamic(exe: &Loaded, dyld: &Loaded, argv: &[String]) -> Box_ {
        Self::load_dynamic_env(exe, dyld, argv, &[])
    }

    /// M51 §3f: `load_dynamic`, with the program's environment: each entry one raw `name=value`,
    /// laid out between `argv` and `apple[]` as the kernel does (`build_start_stack`). The start
    /// stack is in the opening snapshot, so replay restores the environment and never reads one.
    pub fn load_dynamic_env(exe: &Loaded, dyld: &Loaded, argv: &[String], envp: &[Vec<u8>]) -> Box_ {
        Self::load_dynamic_env_at(exe, dyld, argv, envp, argv.first().map_or(&[][..], |a| a.as_bytes()))
    }

    /// M63b: `load_dynamic_env` with dyld's `executable_path=` given apart from `argv[0]`, for a child
    /// recorder whose `--argv0` changes only what the program sees as its own name.
    pub fn load_dynamic_env_at(exe: &Loaded, dyld: &Loaded, argv: &[String], envp: &[Vec<u8>], exec_path: &[u8]) -> Box_ {
        // M40: declared before `vm`/`vcpu` so an unwind mid-construction (a panic after some
        // backing is already `vm.map`ped) drops in reverse declaration order vcpu -> vm ->
        // backings, matching the field-order invariant on `pub struct Box_` above — never
        // backings first, which would munmap host pages while their stage-2 mapping is still live.
        let mut backings = Backings::new();
        let vm = Vm::create_with_ipa(IPA_BITS).expect("hv_vm_create");
        let vcpu = Vcpu::create(&vm).expect("hv_vcpu_create");
        let argv_b: Vec<Vec<u8>> = argv.iter().map(|a| a.clone().into_bytes()).collect();
        let mut before_tsd = |vm: &Vm, backings: &mut Backings| {
            // EL1 vector table (see build_vector_table): `hvc #2` heads, trapping padding.
            let vectors = build_vector_table();
            Self::stage_map(vm, backings, TRAMPOLINE_IPA, &vectors, 0x800);
            // Frozen commpage copies (see COMMPAGE_IPA / COMMPAGE2_IPA): SAFETY — each is a live RO
            // kernel mapping at this exact VA in every process; read one granule of each.
            for &cp in &[COMMPAGE_IPA, COMMPAGE2_IPA] {
                let mut bytes = unsafe { std::slice::from_raw_parts(cp as *const u8, GRANULE) }.to_vec();
                if cp == COMMPAGE_IPA {
                    // M54 t0b: see pin_commpage_timebase_offset.
                    pin_commpage_timebase_offset(&mut bytes);
                }
                Self::stage_map(vm, backings, cp, &bytes, GRANULE);
            }
        };
        let st = Self::stage_image(&vm, &mut backings, exe, dyld, &argv_b, envp, exec_path, thread::MAIN_THREAD_ID, &mut before_tsd);
        Self::set_pac_keys(&vcpu);
        Self::start_sysregs(&vcpu, &st);
        let StagedImage { l2_host, next_l3, pac, cache: cache_meta, .. } = st;
        let shared_region_end = { let (base, size) = cache_meta.window(); shared_region_end_for(base, size) };
        let mut b = Box_ { vm, vcpu, backings, reservations: Vec::new(), noaccess: Vec::new(), mmap_next: MMAP_BASE, shared: Default::default(), bootstrap_port: None, l2_host, next_l3, last_far: 0, watch_far: 0, synthetic_tsc: SYNTH_TSC_START, cache_refault_ipa: 0, cache_refault_count: 0, cache: Some(cache_meta), bps_armed: false, wps_armed: false, watch_ranges: Vec::new(), syscall_watch_hit: None, pac_enabled: pac, stack_top: DYN_STACK_TOP, stack_size: DYN_STACK_SIZE, tlbi_stub_ready: false, fds: FdTable::new(), sigtable: SigTable::default(), threads: thread::ThreadTable::new(thread::ThreadCtx::zeroed()), thread_start_pc: None, wq_thread_pc: None, pthread_size: None, fall_throughs: 0, window_cap: PTR_WINDOW_CAP, canary_disturbances: 0, kq: kq::WorkqKqueue::default(), excl: None, gkq: gkq::GuestKqueues::default(), psynch: psynch::Psynch::default(), jit: jit::JitSet::default(), sleep: sleep::SleepModel::default(), sems: sema::Semaphores::default(), itimer: timer::RealTimer::default(), sockpark: net::SockPark::default(), children: children::Children::default(), child_rec: record_children::ChildRec::default(), stall: None, stream_log: None, faststep: None, fast_rest: Default::default(), fast_off: false, fast_miscount: false, net_held: net::Held::default(), host_clock: 0, clock_owed: 0, reclaim: None, shared_region_end };
        b.reserve_believed_stack();
        // M14: thread 0's context was zeroed above (the table exists before the vCPU does); overwrite
        // it with the real startup state just written to the vCPU so it reflects reality from the
        // first `switch_to_thread` rather than an all-zero placeholder.
        let ctx0 = b.save_ctx();
        *b.threads.ctx_mut(0) = ctx0;
        b
    }

    /// M54 t1: one anonymous region, copied from `src`, mapped and pushed in call order.
    fn stage_map(vm: &Vm, backings: &mut Backings, ipa: u64, src: &[u8], memsz: usize) {
        let (host, len) = alloc_pages(memsz.max(src.len()).max(GRANULE));
        unsafe { std::ptr::copy_nonoverlapping(src.as_ptr(), host, src.len()); }
        assert!(ipa.is_multiple_of(GRANULE as u64), "retrace-box: guest region IPA {ipa:#x} is not 16 KiB-granule-aligned (hv_vm_map requires it); a differently-linked guest needs 16 KiB-aligned segments");
        vm.map(host, ipa, len, MemFlags::RWX).expect("hv_vm_map");
        backings.push(Backing { host, ipa, len });
    }

    /// M54 t1 (spec §3c): stage the exe, dyld, the stack and the TSD, write the start stack and build
    /// the tables; no vCPU is touched. Backings are pushed in the opening snapshot's order: exe,
    /// dyld, stack, whatever `before_tsd` maps (the start: vector table and commpages; exec: nothing,
    /// it keeps both), TSD, tables.
    #[allow(clippy::too_many_arguments)]
    fn stage_image(vm: &Vm, backings: &mut Backings, exe: &Loaded, dyld: &Loaded, argv: &[Vec<u8>], envp: &[Vec<u8>], exec_path: &[u8], main_tid: u64, before_tsd: &mut dyn FnMut(&Vm, &mut Backings)) -> StagedImage {
        let map = Self::stage_map;
        // M49 §3e X3: each executable segment's discarded-status exclusive pairs are rewritten in
        // the backing `map` just pushed, before the guest runs and before `record_box`'s opening
        // snapshot captures it. Replay restores that snapshot and never calls this (R4: the
        // static `load` above stages its segments untouched).
        // exe at its own vmaddrs (arm64 PIE: __PAGEZERO skipped, __TEXT at 4 GiB).
        for s in &exe.segments {
            map(vm, backings, s.vaddr, &s.data, s.memsz);
            // SAFETY: the last backing is the fresh allocation `map` just filled; no guest ran.
            if s.exec { unsafe { rewrite_staged_code(backings.last().expect("map pushed it").host, s.data.len()); } }
        }
        // dyld slid to DYLD_BASE (it is PIE at vmaddr 0 and self-relocates from PC, so its bytes
        // map as they are, apart from the rewrite).
        for s in &dyld.segments {
            map(vm, backings, s.vaddr + DYLD_BASE, &s.data, s.memsz);
            // SAFETY: as for the exe's segments.
            if s.exec { unsafe { rewrite_staged_code(backings.last().expect("map pushed it").host, s.data.len()); } }
        }
        // Dynamic stack (anon, zero-filled). Capture its index NOW, before build_tables pushes the
        // page-table backings, so build_start_stack can address the stack backing by index.
        let stack_idx = backings.len();
        map(vm, backings, DYN_STACK_TOP - DYN_STACK_SIZE, &[], DYN_STACK_SIZE as usize);
        // F1's order is exe, dyld, stack, vectors, commpages, TSD, tables: the start maps the vector
        // table and the commpages here; exec keeps both and passes a no-op.
        before_tsd(vm, backings);
        // Thread-pointer TSD region (see TSD_IPA): a zeroed region spanning below+above the thread
        // pointer (TPIDRRO_EL0 = TSD_IPA sits in its middle) so both TSD-key and pthread-field accesses land in it.
        // M52 §3c: main's thread id sits in this region's pthread struct, written before the first
        // snapshot so record and replay both restore it.
        let tid_at = (TSD_IPA - 0xe0 + PTHREAD_TID_OFF - TSD_REGION_BASE) as usize;
        let mut tsd_init = vec![0u8; tid_at + 8];
        tsd_init[tid_at..].copy_from_slice(&main_tid.to_le_bytes());
        map(vm, backings, TSD_REGION_BASE, &tsd_init, TSD_REGION_SIZE as usize);

        // The main executable's mach-header address (dyld4's KernelArgs.mainExecutable): the exe
        // segment whose bytes begin with MH_MAGIC_64. dyld dereferences this to parse the main exe.
        let main_hdr = exe.segments.iter()
            .find(|s| s.data.len() >= 4 && s.data[0..4] == [0xcf, 0xfa, 0xed, 0xfe])
            .map(|s| s.vaddr)
            .expect("load_dynamic: no exe segment carries the Mach-O header (MH_MAGIC_64)");
        // Build the XNU start stack in the (already-mapped, zeroed) stack backing; get guest SP.
        let sp = Self::build_start_stack(&backings[stack_idx], argv, envp, exec_path, main_hdr);

        // W^X exec ranges: trampoline + exe exec segs (unslid) + dyld exec segs (slid) + the shared
        // cache's executable regions. The cache text stage-1 MUST be ATTR_CODE BEFORE the guest ever
        // translates it, so demand-paging a text page is a pure stage-2 fault needing no runtime
        // stage-1 change. Otherwise a cache page first read as data would translate its covering
        // 32 MiB block as a default RW/UXN block (caching that block-granule TLB entry); a later
        // runtime data→exec promotion of a page in that block cannot be made visible (the VMM cannot
        // issue a guest TLBI), so the instruction fetch keeps hitting the stale non-exec entry and
        // re-faults forever. Pre-setting the real per-page attrs from the cache's OWN mappings (at
        // slide 0, exactly where page_in_cache maps them) closes that gap. `CacheMeta` is loaded here
        // and kept as the pager so #294/#536 need only confirm it.
        let cache_meta = load_host_cache();
        let mut exec = vec![(TRAMPOLINE_IPA, 0x800u64, ATTR_TRAMP)];
        for s in &exe.segments  { if s.exec { exec.push((s.vaddr,             s.memsz as u64, ATTR_CODE)); } }
        for s in &dyld.segments { if s.exec { exec.push((s.vaddr + DYLD_BASE, s.memsz as u64, ATTR_CODE)); } }
        for (addr, size) in cache_meta.exec_mappings() {
            exec.push((addr, size, ATTR_CODE));
        }
        let pt_start = backings.len();
        let (ttbr0, l2_host, next_l3) = Self::build_tables(backings, &exec);
        for bk in &backings[pt_start..] { vm.map(bk.host, bk.ipa, bk.len, MemFlags::RWX).expect("hv_vm_map (pt)"); }
        // Derived from the MAIN executable's cpusubtype, not dyld's — dyld is itself arm64e, and
        // deriving from it would recreate the bug this task fixes (M7's wall).
        let pac = pac_posture(exe.cpusubtype);
        StagedImage { sp, entry: dyld.entry + DYLD_BASE, ttbr0, l2_host, next_l3, pac, cache: cache_meta }
    }

    /// M54 t1: the sysregs and registers a staged image starts with; call after `set_pac_keys`.
    fn start_sysregs(vcpu: &Vcpu, st: &StagedImage) {
        vcpu.set_sys(sysreg::VBAR_EL1, TRAMPOLINE_IPA).unwrap();
        vcpu.set_trap_debug_exceptions(true).unwrap();          // route SS/breakpoint exits to the VMM (Box_::step)
        vcpu.set_sys(sysreg::MAIR_EL1,  MAIR_EL1_V).unwrap();
        vcpu.set_sys(sysreg::TCR_EL1,   TCR_EL1_V).unwrap();
        vcpu.set_sys(sysreg::TTBR0_EL1, st.ttbr0).unwrap();
        vcpu.set_sys(sysreg::CPACR_EL1, CPACR_FP_ON).unwrap(); // FPEN=0b11: EL0/EL1 FP/SIMD (dyld uses NEON)
        vcpu.set_sys(sysreg::TPIDRRO_EL0, TSD_IPA).unwrap();   // thread pointer (kernel-provided TSD)
        // TPIDR_EL0 is NOT a second TSD pointer: macOS 26 reads the current CPU number from
        // TPIDR_EL0[11:0] and the cluster number from TPIDR_EL0[>=12] (_os_cpu_number /
        // _os_cpu_cluster_number). A single-vCPU guest is always cpu 0 / cluster 0, so TPIDR_EL0
        // must be 0 -- TSD_IPA (0x30000) would read as cluster 48 and blow libmalloc xzone's
        // per-cluster segment-group index out of bounds (M2-cpuid).
        vcpu.set_sys(sysreg::TPIDR_EL0,   0).unwrap();
        vcpu.set_sys(sysreg::SCTLR_EL1, sctlr_mmu_on(st.pac)).unwrap();
        vcpu.set_sys(sysreg::SP_EL0, st.sp).unwrap();
        vcpu.set_reg(reg::CPSR, 0).unwrap();                        // EL0t
        vcpu.set_reg(reg::PC, st.entry).unwrap();     // dyld's SLID entry
    }

    // Build dyld4's process-start stack (its `KernelArgs`) in the zeroed stack backing; return SP.
    // `__dyld_start` does `x0 = sp; b start`, and dyld reads the struct at SP as:
    //   [0]  mainExecutable  (pointer to the main exe's mach_header)
    //   [8]  argc
    //   [16] argv[0..argc], NULL
    //        envp[..], NULL          (M51 §3f: the program's environment, raw bytes)
    //        apple[..], NULL
    // (mainExecutable is the dyld4 addition over the classic XNU `argc,argv,envp,apple` frame.)
    //
    // The `apple[]` array carries the kernel-provided launch tokens that libSystem's initializers
    // parse. libpthread REQUIRES `ptr_munge=` (its pointer-mangling cookie) — a zero token makes
    // its init `brk` with "BUG IN LIBPTHREAD: Token from the kernel is 0". libc reads `stack_guard=`
    // (the `__stack_chk_guard` canary) and libmalloc `malloc_entropy=`. We synthesize fixed,
    // non-zero values (identical on record & replay — deterministic; these are opaque cookies the
    // guest only XORs/stores, never checks against anything external). `executable_path=` gives dyld
    // the main exe's path.
    fn build_start_stack(stack: &Backing, argv: &[Vec<u8>], envp: &[Vec<u8>], exec_path: &[u8], main_hdr: u64) -> u64 {
        let base_ipa = stack.ipa;
        let top = stack.ipa + stack.len as u64;
        // strings: argv[0..argc], then envp[0..envc], then the apple[] entries (order irrelevant —
        // parsed by key).
        let mut strings: Vec<Vec<u8>> = Vec::new();
        let push = |mut v: Vec<u8>, out: &mut Vec<Vec<u8>>| { v.push(0); out.push(v); };
        for a in argv { push(a.clone(), &mut strings); }            // argv[0..argc]
        for e in envp { push(e.clone(), &mut strings); }                          // envp[0..envc]
        push([b"executable_path=".as_slice(), exec_path].concat(), &mut strings);     // apple[0]
        push(b"ptr_munge=0x1a2b3c4d5e6f7a8b".to_vec(), &mut strings);            // libpthread cookie (nonzero)
        push(b"stack_guard=0x000a0b0c0d0e0f00".to_vec(), &mut strings);          // __stack_chk_guard (low byte 0)
        push(b"malloc_entropy=0x00112233445566778899aabbccddeeff".to_vec(), &mut strings); // libmalloc 2x64 entropy
        let argc = argv.len();
        let envc = envp.len();
        let n_apple = strings.len() - argc - envc;

        // Lay the strings down from the top of the stack; record each one's guest address.
        let mut p = top;
        let mut addr = vec![0u64; strings.len()];
        for (i, s) in strings.iter().enumerate() {
            p -= s.len() as u64;
            addr[i] = p;
            unsafe { std::ptr::copy_nonoverlapping(s.as_ptr(), stack.host.add((p - base_ipa) as usize), s.len()); }
        }
        // KernelArgs words: mainExecutable, argc, argv[0..argc], NULL, envp[0..envc], NULL, apple[0..], NULL.
        let mut words = vec![main_hdr, argc as u64];
        words.extend((0..argc).map(|i| addr[i]));
        words.push(0);                                          // argv terminator
        words.extend((0..envc).map(|i| addr[argc + i]));
        words.push(0);                                          // envp terminator
        words.extend((0..n_apple).map(|i| addr[argc + envc + i]));
        words.push(0); // apple[] terminator
        let sp = (p - words.len() as u64 * 8) & !15u64;             // 16-byte aligned
        for (i, w) in words.iter().enumerate() {
            let off = (sp - base_ipa) as usize + i * 8;
            unsafe { std::ptr::copy_nonoverlapping(w.to_le_bytes().as_ptr(), stack.host.add(off), 8); }
        }
        sp
    }

    /// mach_vm_allocate / _kernelrpc_mach_vm_map_trap (anonymous): allocate `size` bytes of GUEST
    /// memory (these must land in guest IPA space, not be forwarded to the host task). ANYWHERE =>
    /// a fresh deterministic bump IPA (exec regions block-aligned, matching the file-mmap TLB-gap
    /// fix); otherwise map at the requested `addr` (MAP_FIXED-like). `exec` promotes the region to
    /// RO+exec. Returns the chosen IPA. Deterministic: identical call sequence => identical IPAs on
    /// replay.
    ///
    /// `anywhere == false` means FIXED|OVERWRITE here, which never refuses: the box-internal callers
    /// replace what they cover. A guest's FIXED request goes through `guest_vm_map_masked` with its flags.
    pub fn guest_vm_map(&mut self, addr: u64, size: u64, anywhere: bool, exec: bool) -> u64 {
        let flags = if anywhere { retrace_arch::VM_FLAGS_ANYWHERE } else { retrace_arch::VM_FLAGS_OVERWRITE };
        self.guest_vm_map_masked(addr, size, 0, flags, exec).expect("FIXED|OVERWRITE never refuses; an ANYWHERE caller must use the _masked form")
    }

    /// Ruling T1-float-ceiling: float `mmap_next` past a FIXED range only when its granule-rounded end is at
    /// or below `COMMPAGE2_IPA`; the bump region ends below the box's high windows, so a cursor past them can
    /// only produce a placement that fails. M57 t8: since the IPA is 40 bits this is an optimisation only,
    /// not the invariant it was at 36 bits ("everything at or above the cursor is free"): every bump
    /// placement now goes through `first_fit`, which skips whatever lies at the cursor.
    fn float_cursor_past(&mut self, addr: u64, len: u64) {
        let g = GRANULE as u64;
        let end = addr.saturating_add(len).saturating_add(g - 1) & !(g - 1);
        if end <= COMMPAGE2_IPA { self.mmap_next = self.mmap_next.max(end); }
    }

    /// M52 §3b (t0 M2, Ruling T0-M2): what xnu answers a FIXED request without `VM_FLAGS_OVERWRITE`.
    /// Checked in this order, before anything is allocated. A start below 4 GiB is `KERN_INVALID_ADDRESS`
    /// (`__PAGEZERO` and the box's own low windows). The shared-region window, either commpage page, and
    /// any backing or reservation the page-rounded range overlaps are `KERN_NO_SPACE`; adjacency is free
    /// (half-open intervals). Free is `Ok`; a range past the IPA keeps `place_fixed`'s wall (R3).
    fn fixed_answer(&self, addr: u64, size: u64) -> Result<(), u64> {
        let g = GRANULE as u64;
        let end = addr.saturating_add(size).saturating_add(g - 1) & !(g - 1);
        let (lo, hi) = (addr & !(g - 1), end.max(addr & !(g - 1)));
        if addr < 1 << 32 { return Err(retrace_arch::KERN_INVALID_ADDRESS); }
        let hits = |s: u64, e: u64| lo < e && s < hi;
        if hits(SHARED_REGION_START, self.shared_region_end)
            || hits(COMMPAGE_IPA, COMMPAGE_IPA + g) || hits(COMMPAGE2_IPA, COMMPAGE2_IPA + g)
            || self.backings.iter().any(|b| hits(b.ipa, b.ipa + b.len as u64))
            || self.reservations.iter().any(|&(s, l)| hits(s, s + l)) {
            return Err(retrace_arch::KERN_NO_SPACE);
        }
        Ok(())
    }

    /// `guest_vm_map` with `mach_vm_map`'s alignment `mask`: an ANYWHERE placement returns an
    /// address with `ipa & mask == 0`, as `vm_map_enter` does. Ignored until M47: libmalloc's
    /// xzone allocator maps each 4 MiB segment ANYWHERE with mask 0x3fffff and registers it in a
    /// table indexed by `addr >> 22`, one entry per 4 MiB step FROM THE BASE
    /// (`_xzm_segment_table_allocated_at`), so a segment placed off a 4 MiB boundary leaves the
    /// granule its tail straddles unregistered, and freeing a chunk there aborts with "pointer
    /// being freed was not allocated" (git `log -1`, ~1 run in 10: the random size of libmalloc's
    /// guarded-range reservation moves the bump cursor). Record and replay ignored the mask
    /// identically, so the oracle could not see it. Evidence: `docs/sweep-evidence/2026-09-30-m47-abort/`.
    ///
    /// `mask == 0` places byte-for-byte as before (M47 Ruling 3b-1): the bump cursor is rounded
    /// only for a nonzero mask, and `first_fit` with `GRANULE - 1` is the old granule rounding.
    /// FIXED ignores `mask`: `vm_map_enter` checks a FIXED address against it rather than choosing
    /// one, every measured masked call is ANYWHERE, and that check is not modelled.
    ///
    /// M52 §3b: `flags` are the guest's `vm_flags`. A FIXED request without `VM_FLAGS_OVERWRITE` is
    /// answered by `fixed_answer` before anything is allocated; `Err` is the `kern_return_t`.
    pub fn guest_vm_map_masked(&mut self, addr: u64, size: u64, mask: u64, flags: u64, exec: bool) -> Result<u64, u64> {
        let anywhere = flags & retrace_arch::VM_FLAGS_ANYWHERE != 0;
        if !anywhere && flags & retrace_arch::VM_FLAGS_OVERWRITE == 0 { self.fixed_answer(addr, size)?; }
        let (host, rlen) = alloc_pages(size as usize);
        let m = mask | (GRANULE as u64 - 1);
        let ipa = if anywhere {
            if mask >= 1 << 36 {
                retrace_arch::refuse!(Memory, "unmeasured mach_vm_map mask {mask:#x}: no measured guest passes a mask of 1 << 36 or more, and rounding the bump cursor to it would wrap in a release build");
            }
            // Kernel-faithful VM_FLAGS_ANYWHERE-with-hint: search FORWARD from a non-zero hint for
            // the first free gap, treating reservations as occupied (what vm_map_enter does). When
            // the hint's own range is free, first_fit returns the hint verbatim (the common case);
            // when it collides — e.g. libmalloc's guarded-metadata commit whose hint is a reserved
            // band with an interior carveout — it lands in the first free gap (the hole). A zero hint
            // or no fit falls back to the deterministic bump allocator.
            match if addr != 0 { self.first_fit(addr, rlen as u64, m) } else { None } {
                Some(a) => {
                    // A first-fit hit may land at/above the bump cursor (a hinted commit past every
                    // reservation); float mmap_next past it so no later bump hands out an overlapping
                    // IPA. A no-op in the common case (hint honored below the cursor, e.g. the xzone
                    // carveout hole). Pure max of reset-on-restore state — deterministic.
                    self.mmap_next = self.mmap_next.max((a + rlen as u64 + (GRANULE as u64 - 1)) & !(GRANULE as u64 - 1));
                    a
                }
                None => {
                    if exec { self.mmap_next = (self.mmap_next + (BLK - 1)) & !(BLK - 1); }
                    if mask != 0 { self.mmap_next = (self.mmap_next + m) & !m; }
                    // M57 t8: the bump is checked like a hinted placement; nothing fits => no space.
                    // An exec placement still starts on a fresh BLK block when the cursor is occupied.
                    let fm = if exec { m | (BLK - 1) } else { m };
                    match self.bump_fit(rlen as u64, fm) {
                        Some(a) => { self.mmap_next = a + rlen as u64; a }
                        None => {
                            // SAFETY: `host` is the fresh `alloc_pages` result above, never published.
                            unsafe { free_pages(host, rlen); }
                            return Err(retrace_arch::KERN_NO_SPACE);
                        }
                    }
                }
            }
        } else {
            // FIXED|OVERWRITE (a plain FIXED over occupied memory was answered above, M52 §3b; t0 found
            // the old "dyld/libmalloc often pass OVERWRITE" claim here unmeasured): the guest may be
            // replacing a region it previously bump-allocated, so classify the overlap exactly as the BSD mmap
            // path does — `place_fixed` is shared with `map_mmap_region`. A request CONTAINED in a
            // live backing reuses it in place and is already complete (returning early is safe: on
            // that path `place_fixed` itself promotes-and-flushes when `exec` is set — M9 — so the
            // `set_region_exec` below, which never runs on this path, is already done). Anything
            // else leaves the range clear for the fresh stage-2 map, which hv_vm_map would otherwise
            // reject for overlapping.
            if let Some(a) = self.place_fixed(host, rlen, addr, exec) {
                self.float_cursor_past(a, rlen as u64);
                return Ok(a);
            }
            self.float_cursor_past(addr, rlen as u64);
            addr
        };
        self.vm.map(host, ipa, rlen, MemFlags::RWX).expect("hv_vm_map (guest_vm_map)");
        self.backings.push(Backing { host, ipa, len: rlen });
        if exec { self.set_region_exec(ipa, size); }
        Ok(ipa)
    }

    /// Service a PROT_NONE address-space RESERVATION (mach_vm_map with cur_protection == 0):
    /// bookkeeping only — no host allocation, no stage-2 map. libmalloc's nano allocator reserves
    /// a large "pointer range" (observed: a FIXED 24 GiB region) this way and commits sub-ranges
    /// later with a real-protection mach_vm_map; eagerly backing the whole reservation would be
    /// infeasible and serves no purpose. FIXED honors the requested base; ANYWHERE hands out a
    /// fresh deterministic bump address (advancing `mmap_next` so nothing later collides).
    /// Deterministic: identical call sequence => identical returned address on replay.
    pub fn guest_vm_reserve(&mut self, addr: u64, size: u64, anywhere: bool) -> u64 {
        let flags = if anywhere { retrace_arch::VM_FLAGS_ANYWHERE } else { retrace_arch::VM_FLAGS_OVERWRITE };
        self.guest_vm_reserve_masked(addr, size, 0, flags).expect("FIXED|OVERWRITE never refuses; an ANYWHERE caller must use the _masked form")
    }

    /// `guest_vm_reserve` with `mach_vm_map`'s alignment `mask`, honoured on ANYWHERE as
    /// `guest_vm_map_masked` honours it: `mask == 0` and FIXED place exactly as before.
    /// M52 §3b: `flags` as in `guest_vm_map_masked`; a plain FIXED over occupied memory is `Err(kr)`.
    pub fn guest_vm_reserve_masked(&mut self, addr: u64, size: u64, mask: u64, flags: u64) -> Result<u64, u64> {
        let anywhere = flags & retrace_arch::VM_FLAGS_ANYWHERE != 0;
        if !anywhere && flags & retrace_arch::VM_FLAGS_OVERWRITE == 0 { self.fixed_answer(addr, size)?; }
        // Page-granular extent: commit_reserved_page backs whole pages, so track whole pages.
        let rounded = (size + GRANULE as u64 - 1) & !(GRANULE as u64 - 1);
        let base = if anywhere {
            if mask >= 1 << 36 {
                retrace_arch::refuse!(Memory, "unmeasured mach_vm_map mask {mask:#x}: no measured guest passes a mask of 1 << 36 or more, and rounding the bump cursor to it would wrap in a release build");
            }
            if mask != 0 {
                let m = mask | (GRANULE as u64 - 1);
                self.mmap_next = (self.mmap_next + m) & !m;
            }
            // M57 t8: the bump is checked (backings, reservations, forbidden windows, the IPA limit);
            // nothing fits => KERN_NO_SPACE, never a panic (this replaces the old overflow refuse).
            let m = mask | (GRANULE as u64 - 1);
            let a = self.bump_fit(rounded, m).ok_or(retrace_arch::KERN_NO_SPACE)?;
            self.mmap_next = a + rounded;
            a
        } else {
            // M52 §3b: the cursor floats past every FIXED reservation, not only one it sits inside,
            // so no later ANYWHERE bump hands out an IPA the guest believes is its reserved range.
            self.float_cursor_past(addr, rounded);
            addr
        };
        // Record the extent so commit_reserved_page can demand-commit its pages on first touch.
        // Deterministic: the same call sequence records the same (base, rounded) on record & replay.
        self.reservations.push((base, rounded));
        Ok(base)
    }

    /// M52 §3b (t0 M3): `mach_vm_copy(src, size, dst)` as a box-side copy, returning the `kern_return_t`.
    /// An unreadable source or an unwritable destination is `KERN_INVALID_ADDRESS`, as measured natively
    /// (never `KERN_PROTECTION_FAILURE`), and nothing is written. The source is read whole before the
    /// destination is written, so an overlapping copy is a memmove. Size 0 copies nothing; an unaligned
    /// size copies exactly its bytes. A reserved, never-touched source page reads as zeros
    /// (`read_va_checked`), and a reserved destination page is committed by `prepare_reply`.
    ///
    /// Named limit: a `PROT_READ` destination answers 1 natively but is not enforced here (M51 C1).
    /// Deterministic: a pure function of guest state, so replay recomputes it and nothing is recorded.
    pub fn guest_vm_copy(&mut self, src: u64, size: u64, dst: u64) -> u64 {
        if size == 0 { return 0; }
        let Some(bytes) = usize::try_from(size).ok().and_then(|n| self.read_va_checked(src, n)) else {
            return retrace_arch::KERN_INVALID_ADDRESS;
        };
        if !self.prepare_reply(dst, bytes.len()) { return retrace_arch::KERN_INVALID_ADDRESS; }
        self.write_va_committing(dst, &bytes).expect("prepare_reply admitted every page of the destination");
        0
    }

    /// M57 Task 7 (t0 native, `native-reallocate-rule-27.2.txt` and `-edges-`): `mach_vm_reallocate` (4829),
    /// a box-side service, never forwarded. Returns the new address or the `kern_return_t`.
    /// Answers, in order: `src_size` 0, an unaligned `src` or `dst_size`, `dst_size < src_size` and
    /// `src + dst_size` wrapping are 4; `dst_size` at or past `IPA_LIMIT` is 3 (checked before any host
    /// allocation); FIXED without OVERWRITE goes through `fixed_answer` (3 over the still-mapped source);
    /// FIXED|OVERWRITE overlapping the source is 1; an unreadable or partly backed `src` is 1.
    /// `dst_size == src_size` is 0, in place. ANYWHERE grows in place iff the tail holds no backing and no
    /// reservation (`range_is_free`); otherwise it places as `guest_vm_map_masked` does for `mach_vm_map`
    /// (same code, hint `dst_in`, `mask`), copies the head (a host-side copy of the bytes read from the
    /// guest), leaves the tail zero and unmaps `src` through `guest_munmap`. `options` is ignored (native
    /// accepts 1). Native rounds an unaligned `src_size` up; so does this.
    ///
    /// Named limit: native places a 1 TiB request (`dst_size` 1 << 40, a 1 TiB VA) and answers 0; the box's
    /// IPA is `IPA_LIMIT` (1 TiB), so it answers 3 for any `dst_size` it cannot hold.
    /// A pure function of guest state, so replay recomputes it and only the reply is recorded.
    pub fn guest_vm_reallocate(&mut self, src: u64, src_size: u64, dst_in: u64, dst_size: u64, mask: u64, flags: u64) -> Result<u64, u64> {
        let g = GRANULE as u64;
        let anywhere = flags & retrace_arch::VM_FLAGS_ANYWHERE != 0;
        if src_size == 0 || src & (g - 1) != 0 || dst_size & (g - 1) != 0 || dst_size < src_size
            || src.checked_add(dst_size).is_none() { return Err(4); }
        if dst_size >= IPA_LIMIT { return Err(retrace_arch::KERN_NO_SPACE); }
        let (ssz, dsz) = ((src_size + g - 1) & !(g - 1), dst_size);
        if !anywhere {
            if flags & retrace_arch::VM_FLAGS_OVERWRITE == 0 { self.fixed_answer(dst_in, dsz)?; }
            else if dst_in < src + ssz && src < dst_in.saturating_add(dsz) { return Err(retrace_arch::KERN_INVALID_ADDRESS); }
        }
        if self.jit.refuse_overlap(src, dsz, "mach_vm_reallocate").is_err() {
            retrace_arch::refuse!(Memory, "mach_vm_reallocate over a MAP_JIT range: unmodelled");
        }
        let Some(bytes) = usize::try_from(src_size).ok().and_then(|n| self.read_va_checked(src, n)) else {
            return Err(retrace_arch::KERN_INVALID_ADDRESS);
        };
        if anywhere && dsz == ssz { return Ok(src); }
        if anywhere && self.range_is_free(src + ssz, dsz - ssz) {
            self.guest_vm_map_masked(src + ssz, dsz - ssz, 0, retrace_arch::VM_FLAGS_OVERWRITE, false)?;
            // The grown tail may sit at the bump cursor, above the window `float_cursor_past` floats
            // through (its COMMPAGE2 ceiling is below the heap the guest actually uses); `range_is_free`
            // bounded the tail by `IPA_LIMIT`, so floating past it is sound.
            self.mmap_next = self.mmap_next.max(src + dsz);
            return Ok(src);
        }
        let dst = self.guest_vm_map_masked(dst_in, dsz, mask, flags, false)?;
        self.write_va_committing(dst, &bytes).expect("a fresh mapping admits its own head");
        self.guest_munmap(src, ssz);
        Ok(dst)
    }

    /// The live L3 descriptor for `va`'s page, or None if its 32 MiB block is still an
    /// unpromoted data BLOCK (no page-granular entry exists). Walks the live L2 like
    /// `promote_and_set` does, by host pointer, not through guest memory.
    fn l3_desc(&self, va: u64) -> Option<u64> {
        let l2 = unsafe { std::slice::from_raw_parts(self.l2_host as *const u64, L2_ENTRIES) };
        let l2e = l2[(va / BLK) as usize];
        if l2e & 0x3 != DESC_TABLE { return None; }
        let l3_ipa = l2e & !(GRANULE as u64 - 1);
        let host = self.backings.iter().find(|b| b.ipa == l3_ipa).map(|b| b.host)?;
        let l3 = unsafe { std::slice::from_raw_parts(host as *const u64, 2048) };
        Some(l3[((va % BLK) / GRANULE as u64) as usize])
    }

    /// Overwrite the live L3 descriptor for `va`'s page. The block must already be promoted
    /// (callers `set_region_attr` first).
    fn write_l3_desc(&mut self, va: u64, desc: u64) {
        let l2 = unsafe { std::slice::from_raw_parts(self.l2_host as *const u64, L2_ENTRIES) };
        let l2e = l2[(va / BLK) as usize];
        assert!(l2e & 0x3 == DESC_TABLE, "write_l3_desc: {va:#x} is in an unpromoted block");
        let l3_ipa = l2e & !(GRANULE as u64 - 1);
        let host = self.backings.iter().find(|b| b.ipa == l3_ipa).map(|b| b.host)
            .expect("write_l3_desc: promoted L3 table backing not found");
        let l3 = unsafe { std::slice::from_raw_parts_mut(host as *mut u64, 2048) };
        l3[((va % BLK) / GRANULE as u64) as usize] = desc;
    }

    /// M52 final-review I1: both dispatch arms call this. A FIXED request without
    /// `VM_FLAGS_OVERWRITE` is answered by `fixed_answer` before anything is aliased, as
    /// `mach_vm_map` is (measured natively: `kr=3` and the old bytes survive); `Err` is the
    /// `kern_return_t`. With `OVERWRITE` (libffi's shape) the target is replaced.
    pub fn guest_vm_remap_checked(&mut self, target: u64, size: u64, src: u64, flags: u64)
        -> Result<(u64, u32, u32), u64>
    {
        if flags & retrace_arch::VM_FLAGS_OVERWRITE == 0 { self.fixed_answer(target, size)?; }
        Ok(self.guest_vm_remap(target, size, src))
    }

    /// mach_vm_remap (4813), shared (`copy == FALSE`), at a FIXED target: alias `size` bytes at
    /// `target` to the memory `src` maps, page by page — the first NON-identity stage-1 entries
    /// the box writes. Each target page's L3 descriptor becomes a verbatim copy of the source
    /// page's (its output address, the source's IPA, and its attribute bits — ATTR_CODE for
    /// libffi's RX trampoline text), so the guest reads, and executes, the source through the
    /// target VA. No new backing: an alias adds no memory, the IPA-indexed snapshot/diff never
    /// counts it twice, and M4 checkpoints restore it with the page tables they already carry.
    /// Ends with `flush_guest_tlb`: the target sits in a `vm_allocate`d region the guest may
    /// already have translated as RW/UXN, and M9's rule is that a stale RW entry under a
    /// now-executable page is invalidated by the guest's own `tlbi` before it is executed.
    /// Deterministic — same call, same tables, on both sides. Returns `target`.
    ///
    /// Known consequence, documented not fixed: `read_guest(target)` and the debugger's `x` on
    /// the alias range read the old identity backing, not the source — callers that read guest
    /// memory by VA assume identity. Nothing on rung 8's path reads a trampoline page by VA.
    ///
    /// Returns `(target, cur_protection, max_protection)` — the reply's three values, DERIVED so
    /// they are the kernel's measured answer on both sides (M39 t2 measured two shapes and one
    /// constant pair could not serve both): `cur` is the source page's stage-1 attribute read
    /// back as a VM_PROT (ATTR_CODE r-x = 5, ATTR_DATA rw- = 3, ATTR_NONE = 0); `max` is the
    /// source's BAND — below `NANO_BAND_START` every page is a kernel-placed image (the exe, dyld,
    /// the shared cache) whose max is its segment's r-x (5); at or above it every page is
    /// guest-allocated (nano commits, every mmap bump from `MMAP_BASE`) and the kernel's max is
    /// VM_PROT_ALL (7) — measured 5 for the main image's text, 7 for a dlopen'd dylib's. A pure
    /// function of the address and the live tables: no new state, so `restore` and a checkpoint
    /// seek compute the same reply. Unmodelled and stated: a guest FIXED mmap below the band
    /// (kernel 7, this says 5) and a MAP_SHARED read-only source above it (kernel 5, this says 7)
    /// — neither measured, neither issued by any known caller.
    ///
    /// Asserts (spec §3f — scope the spec lacks): page-multiple size and alignment; every source
    /// page mapped at page granularity (a source inside an unpromoted data block is not the kind
    /// of memory anything remaps as code, and copying a BLOCK descriptor into an L3 slot would
    /// be silent garbage); a source attribute that is none of the three named; source pages that
    /// differ in protection. `copy`, `ANYWHERE` and a foreign `src_task` are dispatch's asserts.
    pub fn guest_vm_remap(&mut self, target: u64, size: u64, src: u64) -> (u64, u32, u32) {
        let g = GRANULE as u64;
        if size == 0 || !size.is_multiple_of(g) {
            retrace_arch::refuse!(Memory, "vm_remap: size {size:#x} is not a page multiple");
        }
        if !target.is_multiple_of(g) || !src.is_multiple_of(g) {
            retrace_arch::refuse!(Memory, "vm_remap: unaligned target {target:#x} / src {src:#x}");
        }
        // M48 §3f (Ruling T6-c): an alias copies one moment's stamp, so an alias of a MAP_JIT page
        // would stop following the toggles, and a target inside a range would be restamped by them.
        for (a, what) in [(src, "a mach_vm_remap source"), (target, "a mach_vm_remap target")] {
            if let Err(m) = self.jit.refuse_overlap(a, size, what) { panic!("{m}"); }
        }
        // Ensure every target page has a page-granular entry (promotes an unpromoted block,
        // identity-filled with ATTR_DATA — what the block already meant), then alias.
        self.set_region_attr(target, size, ATTR_DATA);
        let mut cur: Option<u32> = None;
        let mut off = 0;
        while off < size {
            let sdesc = self.l3_desc(src + off).unwrap_or_else(|| retrace_arch::refuse!(Memory, "vm_remap: source page {:#x} has no page-granular stage-1 entry (unpromoted block)", src + off));
            if sdesc & 0x3 != DESC_PAGE {
                retrace_arch::refuse!(Memory, "vm_remap: source page {:#x} descriptor {sdesc:#x} is not a page", src + off);
            }
            let attr = sdesc & !PT_ADDR & !0x3;
            let prot = if attr == ATTR_CODE { 5 }        // r-x
                       else if attr == ATTR_DATA { 3 }   // rw-
                       else if attr == ATTR_NONE { 0 }   // ---
                       else { retrace_arch::refuse!(Memory, "vm_remap: source page {:#x} has an unmodelled attribute {attr:#x}", src + off) };
            if cur.is_some_and(|c| c != prot) {
                retrace_arch::refuse!(Memory, "vm_remap: source pages differ in protection ({cur:?} vs {prot}) — unmodelled");
            }
            cur = Some(prot);
            self.write_l3_desc(target + off, sdesc);
            off += g;
        }
        self.flush_guest_tlb();
        let max = if src < NANO_BAND_START { 5 } else { 7 };
        (target, cur.expect("size > 0 asserted above"), max)
    }

    /// Is `[ipa, ipa+len)` free of any tracked backing AND any PROT_NONE reservation, clear of the
    /// shared-cache window, and within the guest IPA space? A real `vm_map_entry` (a reservation)
    /// occupies its VA on the kernel, so an ANYWHERE placement can never land inside one; excluding
    /// `reservations` here makes the emulated VM agree. (Used to decide ANYWHERE hint placement.)
    fn range_is_free(&self, ipa: u64, len: u64) -> bool {
        let end = ipa.saturating_add(len);
        if end > IPA_LIMIT { return false; }                            // out of the guest IPA space
        if ipa < self.shared_region_end && SHARED_REGION_START < end { return false; } // shared-cache window
        // The VMM's lazily-mapped scratch pages: forbidden even while still absent from `backings`.
        if ipa < SCRATCH_RESERVED_END && SCRATCH_RESERVED_START < end { return false; }
        // M49 F3: stage 1 maps none of these, so a placement there would hand the guest memory it
        // faults on; and an L3-window page would later be mapped over by `alloc_l3`.
        if STAGE1_UNMAPPED.iter().any(|&(s, e)| ipa < e && s < end) { return false; }
        if self.backings.iter().any(|b| ipa < b.ipa + b.len as u64 && b.ipa < end) { return false; }
        if self.reservations.iter().any(|&(s, l)| ipa < s + l && s < end) { return false; }
        true
    }

    /// Kernel-faithful `VM_FLAGS_ANYWHERE`-with-hint placement: the lowest address `a >=`
    /// page-rounded `hint` such that `[a, a+len)` clears every backing, reservation, and forbidden
    /// window (`range_is_free`). The optimal `a` is always either the hint itself or the page-rounded
    /// end of some occupied extent (slide right until clear stops exactly at an extent's end), so we
    /// test just those candidates in address order and take the first that fits — a deterministic
    /// gap-edge first-fit. `None` if nothing fits below the IPA ceiling (caller falls back to the
    /// bump allocator). Pure function of (hint, len, backings, reservations) — identical on record &
    /// replay, so a first-fit-placed returned address is recomputed identically and byte-checked by
    /// the replay oracle (no new mirror needed; symmetry is structural).
    ///
    /// `m` is the alignment mask, at least `GRANULE - 1`: every candidate is rounded up to it. The
    /// argument above still holds — the lowest aligned fit is either the aligned hint or the
    /// aligned end of the extent that blocks the aligned address below it. At `m == GRANULE - 1`
    /// every candidate is what it was before the mask: the two window ends are page-aligned.
    /// Saturating, so a garbage hint near `u64::MAX` still finds no fit and falls back to the bump.
    /// M57 final review M2: the bump placement. The kernel searches from the bottom of the area, so when
    /// nothing fits from the cursor up, retry from `MMAP_BASE` before answering no-space. A pure function
    /// of box state.
    fn bump_fit(&self, len: u64, m: u64) -> Option<u64> {
        self.first_fit(self.mmap_next, len, m).or_else(|| self.first_fit(MMAP_BASE, len, m))
    }

    fn first_fit(&self, hint: u64, len: u64, m: u64) -> Option<u64> {
        let g = GRANULE as u64;
        let round_up = |x: u64| x.saturating_add(m) & !m;
        let base = round_up(hint & !(g - 1));
        let mut cands = vec![base];
        for b in self.backings.iter() {
            let end = round_up(b.ipa + b.len as u64);
            if end > base { cands.push(end); }
        }
        for &(s, l) in &self.reservations {
            let end = round_up(s + l);
            if end > base { cands.push(end); }
        }
        if round_up(self.shared_region_end) > base { cands.push(round_up(self.shared_region_end)); }
        if round_up(SCRATCH_RESERVED_END) > base { cands.push(round_up(SCRATCH_RESERVED_END)); }
        for &(_, e) in &STAGE1_UNMAPPED { if round_up(e) > base { cands.push(round_up(e)); } }
        cands.sort_unstable();
        cands.dedup();
        cands.into_iter().find(|&a| self.range_is_free(a, len))
    }

    /// Place a FIXED request (`MAP_FIXED` on the BSD path, `VM_FLAGS_OVERWRITE` on the Mach one) at
    /// `addr`, classifying it against the live backings. **Shared by `map_mmap_region` and
    /// `guest_vm_map`** — the two FIXED paths must not drift apart, which a second copy of this
    /// logic is exactly how they would.
    ///
    /// Returns `Some(addr)` when the request was satisfied by REUSING an existing backing: the
    /// caller must return that address immediately, having mapped nothing (`host` is already freed).
    /// Returns `None` when the caller should go on to stage-2 map `host` at `addr` as usual.
    ///
    /// Three cases:
    /// 1. **Fully covers** every backing it touches (including touching none) → drop them and let
    ///    the caller install `host`. The original behaviour, and the only case `unmap_overlapping`'s
    ///    wholesale drop is sound for.
    /// 2. **Fully contained** in ONE backing → reuse it in place: copy `host`'s pages over
    ///    `[addr, addr+rlen)` and keep the rest of the backing intact. `alloc_pages` maps with
    ///    `MAP_ANON`, which `mmap(2)` guarantees zero-filled, so an anonymous FIXED request gets
    ///    exactly the fresh zero pages the kernel would give it; on the file-backed path the same
    ///    copy carries the staged bytes. This is the case that matters: libstd's
    ///    `install_main_guard` mmaps at `usrstack64 - RLIMIT_STACK`, wholly inside the 256 KiB
    ///    dynamic-stack backing, and dyld/libmalloc pass `VM_FLAGS_OVERWRITE` on the Mach path.
    ///    Loaded image segments, the L1/L2 page tables and the PAC sign stub/table are one backing
    ///    apiece and equally destroyable.
    /// 3. **True partial straddle** → fail loud. Nothing exercises it; guessing at split semantics
    ///    is worse than refusing.
    ///
    /// `exec` on the containment path (case 2, below) is honored by promoting the reused backing to
    /// RO+exec (`set_region_exec`) and then invalidating the guest's stale TLB entry for it with the
    /// guest-side TLBI oracle (`flush_guest_tlb`) — a block the guest has already translated can carry
    /// a stale RW/UXN entry, so promotion alone would leave the guest running on it. This is dyld's
    /// non-cache-dylib strategy: reserve the image's span, touch it, then `MAP_FIXED` each segment
    /// in with its own protections (M9).
    fn place_fixed(&mut self, host: *mut u8, rlen: usize, addr: u64, exec: bool) -> Option<u64> {
        // Every FIXED path funnels through here, so validate the address HERE: a caller that forgets
        // cannot silently hand `hv_vm_map` an address it rejects. The BSD path checks `fixed_fits`
        // itself first and answers the guest EINVAL, so it never trips this; the Mach path has no
        // errno channel plumbed to its four call sites and no guest exercises it, so it fails loud
        // with a diagnosis instead of an opaque `HvError(0xfae94003)` recorder abort.
        if !Self::fixed_fits(addr, rlen) {
            retrace_arch::refuse!(Memory, "FIXED map at {addr:#x}..{:#x} is not 16 KiB-aligned or lies outside the guest's {IPA_BITS}-bit \
                 IPA space", addr.saturating_add(rlen as u64));
        }
        // A shared file mapping this one covers ends here, as at munmap (record only).
        self.shared_release(addr, rlen as u64);
        // M48 §3f (Ruling T6-c): every FIXED path funnels through here, and none may land on a
        // MAP_JIT range, whose view would stay stamped over the new mapping's pages.
        if let Err(m) = self.jit.refuse_overlap(addr, rlen as u64, "a FIXED mapping") { panic!("{m}"); }
        let end = addr + rlen as u64;
        let covers_all = self.backings.iter()
            .filter(|b| addr < b.ipa + b.len as u64 && b.ipa < end)   // the overlapping ones
            .all(|b| addr <= b.ipa && b.ipa + b.len as u64 <= end);   // ...each wholly inside
        if covers_all {
            self.unmap_overlapping(addr, rlen as u64);                // case 1
            return None;
        }
        if let Some((bhost, bipa)) = self.backings.iter()
            .find(|b| addr >= b.ipa && end <= b.ipa + b.len as u64)
            .map(|b| (b.host, b.ipa))
        {
            // Case 2. SAFETY: `[addr, end)` lies wholly inside the backing, so the destination is
            // in-bounds; `host` is a distinct live allocation of `rlen` bytes (no overlap) — this
            // function's own caller-supplied `alloc_pages` result, per its doc — so the copy is
            // sound. It is never published to `backings` or the guest and is dead after the copy
            // (otherwise every guard-page install and every OVERWRITE commit would leak it), so
            // `free_pages(host, rlen)` meets its own contract: exactly the bytes `alloc_pages`
            // handed back, not yet mapped anywhere the guest can still reach, never touched again.
            unsafe {
                std::ptr::copy_nonoverlapping(host, bhost.add((addr - bipa) as usize), rlen);
                free_pages(host, rlen);
            }

            // M9: an exec FIXED map contained in a LIVE backing is dyld's non-cache-dylib strategy
            // (reserve the image's span, then MAP_FIXED each segment with its own protections).
            // The block may already be translated, so promotion alone would leave the guest running
            // on a stale RW/UXN entry — promote, then invalidate on the guest itself.
            //
            // Idempotent with the caller's own set_region_exec (retrace-core's mmap dispatch calls
            // it on both record and replay): a range that is already ATTR_CODE is found and left
            // unchanged. Doing it here keeps the flush adjacent to the reason for it.
            if exec {
                self.set_region_exec(addr, rlen as u64);
                self.flush_guest_tlb();
            }
            return Some(addr);
        }
        // Case 3: overlaps something but is neither contained nor covering. Reached by a FIXED|OVERWRITE
        // straddle only: a plain FIXED over a backing was answered KERN_NO_SPACE before it got here
        // (M52 §3b), and the BSD path's MAP_FIXED replaces by definition. t0 found the old claim that
        // no guest exercises it unmeasured; the wall stays for a genuine OVERWRITE straddle.
        retrace_arch::refuse!(Memory, "FIXED map at {addr:#x}..{end:#x} partially straddles a live backing: splitting a \
                backing is unimplemented (no guest exercises it) and dropping it wholesale would \
                destroy guest memory the kernel keeps");
    }

    /// Can the guest's address space hold a FIXED request for `[addr, addr+rlen)`? The guest IPA
    /// space is 40-bit and the stage-1 tables are 16 KiB-granule, so a request that is misaligned,
    /// overflows, or ends above the ceiling is one the real kernel refuses with `EINVAL` — and one
    /// `hv_vm_map` refuses with `HV_BAD_ARGUMENT`, which retrace `expect`s on, converting a guest
    /// error into a recorder abort.
    ///
    /// Not academic: libstd's `install_main_guard` mmaps `MAP_FIXED` at
    /// `pthread_get_stackaddr_np() - pthread_get_stacksize_np()`, and macOS 26's libpthread reports
    /// a constant 8 MiB-minus-a-page size for the main thread regardless of `RLIMIT_STACK`, so
    /// against the box's smaller stack that subtraction underflows to a wild address.
    ///
    /// A pure function of `(addr, rlen)` and the fixed IPA geometry — record and replay classify
    /// identically, so the rejection needs no mirror (symmetry is structural).
    fn fixed_fits(addr: u64, rlen: usize) -> bool {
        addr & (GRANULE as u64 - 1) == 0
            && addr.checked_add(rlen as u64).is_some_and(|end| end <= IPA_LIMIT)
    }

    /// Free every tracked backing that overlaps `[ipa, ipa+len)` (stage-2 unmap + release the anon
    /// host allocation), for a FIXED/OVERWRITE remap. A backing is removed WHOLESALE, so this is
    /// only correct when every overlapping backing lies entirely inside `[ipa, ipa+len)`.
    ///
    /// [`place_fixed`](Self::place_fixed) guarantees that for both FIXED paths: it only reaches here
    /// in the fully-covering case. Dropping a straddled backing would destroy guest memory the real
    /// kernel keeps, and "it's deterministic" is no defence: determinism only makes replay match the
    /// recording, so retrace would faithfully record a WRONG execution with no divergence and
    /// nothing flagged.
    fn unmap_overlapping(&mut self, ipa: u64, len: u64) {
        // A FIXED/OVERWRITE remap over a protected range must not leave the old protection behind,
        // for the same reason munmap must not. `place_fixed` only reaches here in the fully-covering
        // case, so `[ipa, ipa+len)` spans every backing about to be dropped.
        self.drop_protection(ipa, len);
        let end = ipa + len;
        let mut i = 0;
        while i < self.backings.len() {
            let b = &self.backings[i];
            let bend = b.ipa + b.len as u64;
            if b.ipa < end && ipa < bend {
                let bk = self.backings.remove(i);
                let _ = self.vm.unmap(bk.ipa, bk.len);
                drop(bk); // M40: the Backing owns its pages; this releases them, after the stage-2 unmap above
            } else {
                i += 1;
            }
        }
    }

    /// Is `ipa` inside any tracked guest backing? (For a handler that must not write through a
    /// null/unmapped pointer arg.)
    pub fn is_mapped(&self, ipa: u64) -> bool { self.host_span(ipa).is_some() }

    /// Read an 8-byte little-endian word from guest memory (for reading in/out pointer args).
    pub fn read_u64(&self, ipa: u64) -> u64 {
        u64::from_le_bytes(self.read_guest(ipa, 8).try_into().unwrap())
    }

    /// Mint (once, then cache) a real kernel-valid send right in retrace's OWN IPC space — which is
    /// the guest's space (Mach traps forward through), so the guest's forwarded
    /// `mach_port_mod_refs(SEND, +1)` on this name succeeds. Handed back as the synthetic
    /// `task_get_special_port(BOOTSTRAP)` reply's port name (M2-xpcport). The name is nondeterministic
    /// (kernel-assigned), so record records it and replay applies it verbatim — the `task_self`
    /// posture — never regenerated on replay. retrace holds the receive right for the process lifetime
    /// (the name stays valid); the port is deliberately never deallocated.
    pub fn mint_bootstrap_port(&mut self) -> u32 {
        if let Some(name) = self.bootstrap_port { return name; }
        let opts = MachPortOptions { flags: MPO_INSERT_SEND_RIGHT, mpl_qlimit: 0, reserved: [0, 0] };
        let mut name: u32 = 0;
        // SAFETY: a plain Mach call in retrace's own task; MPO_INSERT_SEND_RIGHT yields a name holding
        // a receive right (we keep it) AND a send right (for the guest's forwarded mod_refs).
        let kr = unsafe { mach_port_construct(mach_task_self_, &opts, 0, &mut name) };
        assert_eq!(kr, 0, "mach_port_construct failed: kr={kr:#x}");
        self.bootstrap_port = Some(name);
        name
    }

    /// Special case for anonymous mmap: allocate host pages, map them at a deterministic guest IPA,
    /// track as a backing, return the guest IPA. Same call sequence => same IPAs on replay.
    ///
    /// M8-stack: `addr`/`flags` now reach this function. Previously it took only a length and always
    /// bump-allocated, so an anonymous MAP_FIXED request silently landed at `mmap_next` — libstd's
    /// guard-page install checks `result != stackptr` and panics with errno untouched
    /// ("os error 0"). Placement is delegated to `map_mmap_region`, which the file-backed path
    /// already uses, so both paths now share one FIXED implementation.
    pub fn guest_mmap(&mut self, addr: u64, len: u64, prot: u64, flags: u64) -> Result<u64, u64> {
        let (host, rlen) = alloc_pages(len as usize);
        self.map_mmap_region(host, rlen, addr, prot, flags)
    }

    const MAP_FIXED: u64 = 0x10;
    const PROT_EXEC: u64 = 0x4;
    /// Address + stage-2-map an anon backing for an mmap. FIXED → `addr`; else bump `mmap_next`.
    /// Identical on record and replay. Returns the chosen guest IPA.
    ///
    /// **Takes ownership of `host`**: it is either installed as a new backing, or — on the
    /// containment path below — copied into the existing backing and then `munmap`ed. Callers must
    /// not read `host` afterwards (read the guest through `read_guest` instead).
    ///
    /// Step 3c (TLB-gap fix): a non-FIXED `PROT_EXEC` mmap is placed in a FRESH, block-exclusive
    /// 32 MiB block — round `mmap_next` up to the next `BLK` boundary before choosing the IPA.
    /// `set_region_exec` promotes an entire 32 MiB block from a data BLOCK to an L3 TABLE without
    /// TLB invalidation, which is only sound if that block was never translated before. Data mmaps
    /// pack normally and never promote; keeping exec regions block-exclusive guarantees promotion
    /// always hits a pristine block. (A MAP_FIXED exec mmap onto a touched block DOES need a TLBI —
    /// M9 added the guest-side oracle, `flush_guest_tlb`, and `place_fixed` now promotes-then-flushes
    /// on that path. Block-exclusive placement for non-FIXED exec mmaps is therefore no longer a
    /// correctness requirement, just an optimisation: it is a flush avoided, not a hazard avoided.)
    ///
    /// M8-stack — a FIXED request is classified against the live backings into three cases:
    /// 1. **Fully covers** every backing it touches → drop them and install `host` (the original
    ///    behaviour, and the only one `unmap_overlapping` is safe for).
    /// 2. **Fully contained** in ONE backing → reuse that backing in place: copy `host`'s pages over
    ///    `[addr, addr+rlen)` inside it and return `addr`, leaving `backings` untouched. For an anon
    ///    mmap `host` is fresh zeroed pages, so this zeroes exactly the requested range — which is
    ///    what the kernel does — while the REST of the backing keeps its contents. This is the case
    ///    that matters: libstd's `install_main_guard` mmaps `MAP_FIXED` at
    ///    `usrstack64 - RLIMIT_STACK`, wholly inside the 256 KiB dynamic-stack backing, so the old
    ///    wholesale drop would have unmapped the stack the guest is running on. Loaded image
    ///    segments, the L1/L2 page tables and the PAC sign stub/table are all likewise one backing
    ///    apiece and equally destroyable.
    /// 3. **True partial straddle** (overlaps, neither contained nor covering) → `assert!` fail-loud.
    ///    No guest exercises it; fail-loud beats guessing at split semantics (this project's posture).
    fn map_mmap_region(&mut self, host: *mut u8, rlen: usize, addr: u64, prot: u64, flags: u64)
        -> Result<u64, u64> {
        // M48 §3f: a MAP_JIT request is admitted by value before anything is placed (Rulings T6-a,
        // T6-b), refused identically on record and replay (R5). Every admitted one is non-FIXED, so
        // it leaves through the tail below, never through the FIXED branch's early return.
        let is_jit = jit::JitSet::admit_mmap(prot, flags).unwrap_or_else(|m| panic!("{m}"));
        if flags & Self::MAP_FIXED == 0 && prot & Self::PROT_EXEC != 0 {
            self.mmap_next = (self.mmap_next + (BLK - 1)) & !(BLK - 1);
        }
        let ipa = if flags & Self::MAP_FIXED != 0 {
            // An address the guest's own space cannot hold is the GUEST's error, not retrace's:
            // answer EINVAL like the kernel would, rather than carrying it down to hv_vm_map and
            // aborting the recorder. Checked BEFORE `place_fixed`, whose overlap arithmetic assumes
            // a representable range. Nothing has been mapped yet, so releasing `host` (which this
            // function owns) is the whole of the cleanup: a rejected request is a no-op, leaving
            // `backings` and the `mmap_next` cursor untouched so later placements are unaffected.
            if !Self::fixed_fits(addr, rlen) {
                // SAFETY: `host` is this function's freshly-allocated `rlen`-byte mapping (exactly
                // the `alloc_pages` result the caller passed in), never published to `backings` or
                // the guest, and unreachable after this return — meeting `free_pages`'s contract.
                unsafe { free_pages(host, rlen); }
                return Err(retrace_arch::EINVAL);
            }
            // Classify the overlap (shared with guest_vm_map's FIXED branch). A contained request
            // reuses the existing backing and is already complete.
            //
            // M13: a PROT_NONE MAP_FIXED mmap landing wholly inside an existing backing returns
            // through HERE, not through the tail, so the protection hook must be at both exits or a
            // contained request is silently left accessible. (Measured in Task 2: libstd's guard is
            // NOT installed this way — it mmaps RW MAP_FIXED and then mprotects — so this path is
            // covered for completeness, not because a live gate takes it.)
            // M52 §3b: the cursor floats past every FIXED placement, at both exits.
            if let Some(a) = self.place_fixed(host, rlen, addr, prot & Self::PROT_EXEC != 0) {
                self.float_cursor_past(addr, rlen as u64);
                if prot == 0 { self.protect_none(a, rlen as u64); }
                return Ok(a);
            }
            self.float_cursor_past(addr, rlen as u64);
            addr
        } else {
            // M57 t8: the bump is checked; nothing fits => ENOMEM, with `host` released (we own it).
            let fm = if prot & Self::PROT_EXEC != 0 { BLK - 1 } else { GRANULE as u64 - 1 };
            match self.bump_fit(rlen as u64, fm) {
                Some(a) => a,
                None => {
                    // SAFETY: `host` is this function's unpublished `rlen`-byte mapping.
                    unsafe { free_pages(host, rlen); }
                    return Err(retrace_arch::ENOMEM);
                }
            }
        };
        self.vm.map(host, ipa, rlen, MemFlags::RWX).expect("hv_vm_map (mmap region)");
        self.backings.push(Backing { host, ipa, len: rlen });
        if flags & Self::MAP_FIXED == 0 { self.mmap_next = ipa + rlen as u64; }
        // M13: a PROT_NONE mmap is protected once its backing exists — which is why the invariant
        // "no-access => backed" costs nothing on this path.
        if prot == 0 { self.protect_none(ipa, rlen as u64); }
        // M48 §3f: a new MAP_JIT range carries the current view, the running thread's mode, from
        // its first instruction. A PROT_NONE one (V8's reservation, P5) stamps nothing until an
        // mprotect commits part of it.
        if is_jit {
            self.jit.add(ipa, rlen as u64);
            self.restamp_jit(self.jit.view());
        }
        Ok(ipa)
    }
    /// RECORD: anon-alloc, stage the fd's bytes into it (SPTM: never map the file page itself), map,
    /// return (ipa, staged bytes to record so replay needs no file). Primary path is `pread`; if that
    /// fails (e.g. a POSIX shared-memory object — `com.apple.featureflags.shm` — which supports only
    /// `mmap`, not `pread`), fall back to mapping the fd read-only in RETRACE's own address space and
    /// copying the bytes out (a deterministic snapshot, captured in the trace). Either way the guest
    /// gets an anon page, never a file/shm page.
    /// M49 §3e X3: an executable mapping's discarded-status exclusive pairs are rewritten before the
    /// bytes are mapped, so what is recorded, and what replay maps, is the rewritten code.
    pub fn guest_mmap_file(&mut self, addr: u64, len: u64, prot: u64, flags: u64, fd: i32, off: u64)
        -> Result<(u64, Vec<Region>), u64> {
        // M10: `fd` arrives as a GUEST descriptor. This is the second consumer of a guest fd (the
        // other is forward_and_diff): the mmap arm is special-cased in retrace-core and preads here
        // directly, so it never passes through forwarding and must translate for itself.
        let fd = if fd < 0 { fd } else { self.fds.host(fd as u64).ok_or(EBADF)? };
        let (host, rlen) = alloc_pages(len as usize);
        let n = unsafe { libc::pread(fd, host as *mut _, rlen, off as libc::off_t) };
        if n < 0 {
            // pread unsupported on this fd: snapshot via a host mmap + copy. Clamp the copy to the
            // object's size (rounded up to a page) so we never read past its end (SIGBUS).
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            let sz = if unsafe { libc::fstat(fd, &mut st) } == 0 { st.st_size as usize } else { rlen };
            let copy_len = rlen.min(((sz + GRANULE - 1) & !(GRANULE - 1)).max(GRANULE));
            let src = unsafe { libc::mmap(std::ptr::null_mut(), copy_len, libc::PROT_READ, libc::MAP_SHARED, fd, off as libc::off_t) };
            if src == libc::MAP_FAILED {
                retrace_arch::refuse!(Memory, "guest_mmap_file: neither pread nor mmap works on fd {fd}");
            }
            unsafe { std::ptr::copy_nonoverlapping(src as *const u8, host, copy_len); libc::munmap(src, copy_len); }
        }
        // M49 §3e X3: an executable file mapping is code the box stages: dyld maps a non-cache
        // dylib's __TEXT FIXED, `PROT_READ|PROT_EXEC`, from the file (M9). Rewrite it here, before
        // `map_mmap_region` maps it and before `read_guest` below captures it for the trace.
        if prot & Self::PROT_EXEC != 0 {
            // SAFETY: `host` is this function's `alloc_pages` result of `rlen` bytes, not yet mapped
            // or published anywhere.
            unsafe { rewrite_staged_code(host, rlen); }
        }
        // `?`: a rejected FIXED address frees `host` inside map_mmap_region, so there is nothing to
        // clean up here — the staged bytes simply never reach the guest, exactly as with a real
        // kernel that refuses the mapping.
        let ipa = self.map_mmap_region(host, rlen, addr, prot, flags)?;
        // Read the staged bytes back out of the GUEST, not out of `host`: map_mmap_region owns
        // `host` and frees it on the containment path (where the bytes were copied into the existing
        // backing instead), so touching `host` here would be a use-after-free. read_guest is correct
        // for every case and is what actually lands in the trace.
        let bytes = self.read_guest(ipa, rlen);
        self.shared_after_mmap(fd, ipa, off, prot, flags, &bytes);
        Ok((ipa, vec![Region { ipa, bytes }]))
    }
    /// REPLAY: anon-alloc (zeroed), address identically (no file access); caller applies the
    /// recorded writes to fill it. Returns the chosen IPA (must equal the recorded `ret`). `prot`
    /// must match record so the exec block-alignment in `map_mmap_region` chooses the same IPA.
    pub fn guest_mmap_replay(&mut self, addr: u64, len: u64, prot: u64, flags: u64)
        -> Result<u64, u64> {
        let (host, rlen) = alloc_pages(len as usize);
        self.map_mmap_region(host, rlen, addr, prot, flags)
    }

    /// Subtract the deallocated range `[addr, addr+len)` from every overlapping PROT_NONE reservation
    /// (kernel `mach_vm_deallocate` rounds the range out to whole pages: start down, end up). A full
    /// cover removes the entry; a head/tail overlap trims it; a strictly-interior punch SPLITS it into
    /// two entries — libmalloc's guarded-metadata carveout. The punched pages become genuinely
    /// free-and-unreserved: [`commit_reserved_page`](Self::commit_reserved_page) no longer materializes
    /// them (a touch there faults again, as deallocated address space does) and first-fit placement
    /// stops treating them as occupied. Deterministic: an identical `(addr, len)` sequence rebuilds the
    /// identical table on record & replay.
    fn subtract_reservations(&mut self, addr: u64, len: u64) {
        subtract_range(&mut self.reservations, addr, len);
    }

    /// Honor munmap (debt #2): punch the deallocated range out of any overlapping reservation
    /// (`subtract_reservations` — the carveout), then release `[ipa, ipa+len)` from every backing it
    /// overlaps (`unmap_range`, M48: a backing the range cuts keeps the part outside it). The
    /// reservation subtract runs even when nothing is backed (the carveout case: a PROT_NONE
    /// reservation has no backing).
    pub fn guest_munmap(&mut self, ipa: u64, len: u64) {
        let g = GRANULE as u64;
        // The kernel's rounding (`mach_vm_deallocate`: start down, end up). Nothing in V8's trim
        // measured an unaligned length (t0 M2: the `0x10b20`s are dyld's whole-backing unmaps, which
        // this rounding keeps whole), but the kernel rounds, so the box does.
        let start = ipa & !(g - 1);
        let end = ipa.saturating_add(len).saturating_add(g - 1) & !(g - 1);
        // Stores through a shared file mapping go to the file while the pages are still there.
        self.shared_release(start, end - start);
        self.subtract_reservations(ipa, len);
        // M13: the pages are gone, so the protection goes with them — otherwise the next mapping at
        // this address inherits a no-access extent its guest never asked for. Runs BEFORE the
        // stage-2 unmap below so the pages are still backed while their leaves are reset.
        self.drop_protection(ipa, len);
        if end > start {
            // M48 §3f (Ruling T6-d): leave the MAP_JIT set first, so its leaves are back to
            // ATTR_DATA before the backings go.
            self.unmap_jit(start, end);
            self.unmap_range(start, end);
        }
    }

    /// M48 Task 3: release `[start, end)` (page-aligned) from every backing it overlaps. A backing
    /// wholly inside the range is dropped, as before M48. A backing the range cuts keeps the part
    /// outside it: its stage-2 mapping is removed, the head and tail are re-mapped as Backings of
    /// their own over the same host pages, and only the cut pages go back to the host. That is
    /// V8's aligned-reservation trim (walls.md §1 row 3), which the whole-backing unmap broke by
    /// releasing the middle V8 keeps. The stage-1 identity block stays, as it always has.
    fn unmap_range(&mut self, start: u64, end: u64) {
        let mut i = 0;
        while i < self.backings.len() {
            let (bs, be) = (self.backings[i].ipa, self.backings[i].ipa + self.backings[i].len as u64);
            if be <= start || end <= bs { i += 1; continue; }
            let bk = self.backings.remove(i);
            let _ = self.vm.unmap(bs, bk.len);
            if start <= bs && be <= end { drop(bk); continue; } // wholly inside: the pre-M48 path
            // Cut. The host pages pass from `bk` to its pieces, so forget `bk`, whose Drop would
            // release them all.
            let host = bk.host;
            std::mem::forget(bk);
            let (cs, ce) = (start.max(bs), end.min(be));
            if cs > bs {
                let l = (cs - bs) as usize;
                self.vm.map(host, bs, l, MemFlags::RWX).expect("hv_vm_map (munmap head)");
                self.backings.insert(i, Backing { host, ipa: bs, len: l });
                i += 1;
            }
            if ce < be {
                // SAFETY: `ce - bs` lies inside this allocation, which is `be - bs` bytes long.
                let h = unsafe { host.add((ce - bs) as usize) };
                let l = (be - ce) as usize;
                self.vm.map(h, ce, l, MemFlags::RWX).expect("hv_vm_map (munmap tail)");
                self.backings.insert(i, Backing { host: h, ipa: ce, len: l });
                i += 1;
            }
            // SAFETY: the cut pages `[cs, ce)` are page-aligned, inside this allocation, unmapped
            // at stage 2 just above, and owned by no Backing, which is `free_pages`'s contract.
            unsafe { free_pages(host.add((cs - bs) as usize), (ce - cs) as usize); }
        }
    }

    /// Honor `mprotect`. **Only `prot == 0` is modelled**, and that is a decision rather than an
    /// omission: dyld issues `mach_vm_protect` RW→RO during fixups and then writes through the
    /// result, so honoring the read-only bit would break the loader. No-access is what a guard page
    /// needs and is the only protection change with no blast radius on the dynamic gates. Every
    /// other `prot` keeps the pre-M13 behavior — a best-effort stage-2 re-protect to `RWX`, since
    /// our security boundary is the VMM and stage-1 W^X is already correct.
    ///
    /// A non-zero `prot` over a range that is currently no-access RESTORES it (`unprotect`), which
    /// is how a guest takes its guard page back. Shared by the `mprotect`(74) and
    /// `mach_vm_protect`(−14) dispatch arms on both record and replay, so there is one
    /// implementation and no mirror to keep in step.
    ///
    /// M48 §3f: an `mprotect` touching a `MAP_JIT` range is admitted by value first (Ruling
    /// T6-a), refused whole if it touches a committed page (Ruling T6-EACCES), and the view is
    /// restamped after it (Review Focus item 4).
    pub fn guest_mprotect(&mut self, ipa: u64, len: u64, prot: u64) {
        let in_jit = self.jit.admit_mprotect(ipa, len, prot).unwrap_or_else(|m| panic!("{m}"));
        // Ruling T6-EACCES: natively a committed MAP_JIT page refuses every mprotect (t6-jitprobe).
        // Raised before anything changes, identically on record and replay (R5).
        if in_jit {
            if let Err(m) = self.jit.refuse_committed(ipa, len, prot, &self.noaccess) { panic!("{m}"); }
        }
        let end = ipa.saturating_add(len);
        if prot == 0 {
            self.protect_none(ipa, len);
        } else if self.noaccess.iter().any(|&(s, l)| ipa < s + l && s < end) {
            self.unprotect(ipa, len);
        } else {
            let _ = self.vm.protect(ipa, len as usize, MemFlags::RWX);
        }
        // Review Focus item 4: `unprotect` stamps ATTR_DATA unconditionally, so without this V8's RWX
        // commit of its PROT_NONE code range (P5) would leave the range writable and non-executable
        // under the protected view until the next toggle restamps it. No natively valid flow calls
        // into it before that toggle, so the e2e `v8` mode cannot see a missing restamp; the box test
        // `an_unprotect_inside_a_jit_range_is_restamped_by_the_view_not_left_data` pins it.
        if in_jit { self.restamp_jit(self.jit.view()); }
    }

    /// Sum of tracked backing lengths (test observability: proves mmap grows / munmap shrinks
    /// the map set without exposing `backings` itself).
    pub fn mapped_len(&self) -> usize { self.backings.iter().map(|b| b.len).sum() }

    /// How many EL1 vector fall-throughs this run has taken (M23 t1). Compared between record and
    /// replay; any difference is a divergence, since `run()` is shared by both.
    pub fn fall_throughs(&self) -> u64 { self.fall_throughs }

    /// The tracked PROT_NONE reservation extents as `(start, len)` (test/diagnostic observability:
    /// proves a `mach_vm_deallocate` hole-punch splits/trims the table with exact bounds).
    pub fn reservations(&self) -> &[(u64, u64)] { &self.reservations }

    pub fn run(&mut self) -> Stop {
        // M14 Task 9: switch threads only at a CLEAN STOP BOUNDARY — here, on entry, where the
        // previous stop has been fully handled by the dispatch loop and the guest is about to be
        // resumed. Switching mid-`mach_msg2` or mid-demand-page would leave in-flight box state
        // describing a thread that is no longer running (risk R3); neither of those re-enters
        // `run()` with the current thread blocked, so neither can reach this.
        //
        // Entry, not exit, because the blocking happens AFTER `run()` returns: the dispatch arm for
        // 515/361 is what marks the thread `Blocked`/`Exited`, and (for 515) `set_x0_err_and_return`
        // then leaves the vCPU holding that thread's resume-ready EL0 state — exactly what
        // `switch_to_thread` must save before loading the next thread's.
        //
        // Below the trace on purpose (symmetry rule 2): `run()` is shared by record and replay, so
        // the schedule fires identically on both sides and nothing about it is recorded. A
        // single-threaded guest has a one-entry table whose only thread is `Runnable`, so
        // `needs_reschedule()` is false and every M0–M13 path is untouched.
        if let Some(stop) = self.timer_terminal_stop() { return stop; }
        if let Err(u) = self.settle_schedule() { return Stop::Unsupported(u); }
        if let Some(stop) = self.timer_terminal_stop() { return stop; }
        // M15 R1: everything M15 says about "the thread at (N, K)" depends on the switch having
        // already happened before the first instruction of this window retires. Pin it: after this
        // point, no path may change `current` until this window's trap is consumed, where
        // replay's `finish_event` (M41 §3a) or the next run()/step() entry settles it.
        debug_assert!(!self.threads.needs_reschedule(),
            "a reschedule is still pending after schedule_after_block — a mid-window switch \
             would make position->thread ambiguous");
        // M42 §3e: entering the guest is an ERET, which clears the hardware monitor, so native
        // execution cannot resume inside a pair. Step until the shadow clears. What each stop does:
        // - A debug stop or a stage-2 abort met on the way returns exactly as run() would return it.
        // - A stop that came through the guest's EL1 vector (a syscall, an EL1 fault, an unemulated
        //   trap) leaves the guest parked at EL1. The native loop below re-enters there and delivers
        //   that same stop through run()'s own arms: the path M41's `AtTrap` -> `advance()` takes.
        // - Bounded at PAIR_STEP_BOUND (plan R10). A shadow can outlive it in two ways: a branch left
        //   its sequence (fixture shape (h), `llscbound.s`), or a straight-line store-exclusive sits
        //   more than 16 instructions past this entry (M42 final review F2). It is dropped, which is
        //   what resuming natively does to the hardware monitor anyway. That is loud only for a
        //   discard-status pair. A retry loop retries the lost store, and any other shape depends on
        //   its caller (README, Known limits).
        for _ in 0..PAIR_STEP_BOUND {
            if self.excl.is_none() { break; }
            let stop = self.step();
            if (self.vcpu.get_reg(reg::CPSR).unwrap() >> 2) & 3 != 0 { break; }
            if !matches!(stop, Stop::Step) { return stop; }
        }
        self.excl = None;
        loop {
            // M42 §3d: where this entry resumes the guest. That entry's ERET cleared the monitor, so
            // a native stop cannot infer a load-exclusive at or before a point after it.
            let entry_pc = self.pc();
            self.arm_sample_timer();
            let e = self.vcpu.run().expect("hv_vcpu_run");
            if let Some(u) = self.check_stall(e.reason) { return Stop::Unsupported(u); }
            if e.reason != EXIT_EXCEPTION { self.note_exit(false); continue; } // vtimer/canceled: control-plane only
            match ec_of(e.syndrome) {
                Ec::Hvc => {
                    // M42 §3a: every exception EL0 takes to EL1 comes here, and resumes by an ERET.
                    self.note_exit(false);
                    // M23 t1: a fall-through past a slot head lands on the trapping padding
                    // (`hvc #1`, hence ISS == VECTOR_PAD_IMM). The padding does not touch
                    // ESR_EL1/ELR_EL1, so the still-valid exception is re-read and dispatched
                    // normally below — recovery is automatic. Counting it is what keeps that
                    // recovery from being silent; see the `fall_throughs` field.
                    if e.syndrome & 0xffff == VECTOR_PAD_IMM {
                        // `hvc #1` is written to exactly one place in guest memory: the padding
                        // words of the 16 vector slots (`build_vector_table`). A fall-through exit
                        // whose PC is outside that table therefore did not come from the anomaly
                        // this counter models, and dispatching ESR_EL1 on its behalf would be a
                        // guess dressed as a recovery. Fail loud instead. (The bound is inclusive:
                        // an HVC exit reports the address AFTER the instruction, so the last
                        // padding word of the last slot lands exactly on the end.)
                        //
                        // What this deliberately does NOT catch, said plainly so no later reader
                        // credits it with more: a fall-through arriving after ESR_EL1 was ALREADY
                        // dispatched -- the stale-PC resume that the pc=0x4204 history records as
                        // never root-caused. That case presents an identical PC, an identical
                        // ESR_EL1 and an identical SPSR_EL1 (EL0t) to a genuine first fall-through,
                        // because `set_x0_and_return` clears none of them, so nothing measurable at
                        // THIS exit separates the two. It would re-dispatch the same (num, args),
                        // record and replay would agree on the duplicate, and the oracle could not
                        // see it. Closing it needs resume-side state, not a check here.
                        let vec_end = TRAMPOLINE_IPA + 0x800;
                        let pc = self.vcpu.get_reg(reg::PC).unwrap();
                        assert!(pc >= TRAMPOLINE_IPA && pc <= vec_end,
                            "fall-through (hvc #1) reported at pc {pc:#x}, outside the EL1 vector \
                             table [{TRAMPOLINE_IPA:#x}, {vec_end:#x}] -- `hvc #1` is written \
                             nowhere else, so this is not the padding fall-through it claims to be");
                        self.fall_throughs += 1;
                    }
                    // The trampoline (VBAR_EL1) fires `hvc #2` for ANY exception EL0 takes to EL1;
                    // ESR_EL1 says which. SVC => a syscall/mach-trap. Anything else (a trapped
                    // sysreg access, an EL0 fault) is surfaced as Stop::Other carrying the EL1 ESR
                    // so describe_stop can decode it, instead of panicking.
                    let esr1 = self.vcpu.get_sys(sysreg::ESR_EL1).unwrap();
                    match ec_of(esr1) {
                        Ec::Svc => {}
                        // A trapped timebase MRS: emulate it deterministically and resume EL0
                        // without ever surfacing to the record/replay loop (so both stay in
                        // lockstep automatically).
                        Ec::SysReg if self.try_emulate_timebase(esr1) => continue,
                        // An undefined-instruction trap (EC=0x00) that is really an Apple IMPDEF
                        // `MRS` HVF won't expose: emulate + skip it (like the timebase), staying in
                        // lockstep without surfacing to the record/replay loop.
                        // M50 (B5): an SPRR write retrace refuses ends the window as a wall, from run() and step() alike.
                        Ec::Other(0) => match self.try_emulate_undef_mrs() {
                            Ok(true) => continue,
                            Ok(false) => {
                                // M51 §3b: an undefined word native defines is the crash native reports.
                                if let Some(f) = self.trap_fault(esr1) { return f; }
                                self.last_far = self.vcpu.get_sys(sysreg::FAR_EL1).unwrap();
                                return Stop::Other { esr: esr1 };
                            }
                            Err(u) => return Stop::Unsupported(u),
                        },
                        // A B-family pointer-auth (autdb/autib) that FEAT_FPAC-faulted: objc auths
                        // arm64e cache pointers the A-family re-signer can't reach. Emulate the
                        // authenticate by stripping the aut* destination + skip, like the MRS
                        // emulations above — below the record/replay loop, so both stay in lockstep.
                        Ec::Other(0x1C) if self.try_emulate_fpac_auth() => continue,
                        // M6: a lower-EL (EL0) data/instruction abort is a GUEST CRASH — a
                        // recordable stop, not a retrace bug. EC bit 0 distinguishes lower-EL
                        // (0x24/0x20, guest code faulted) from same-EL (0x25/0x21, the trampoline
                        // itself faulted — that stays in the fail-loud arm below). The faulting
                        // EL0 pc is ELR_EL1 (the vCPU's live PC is parked in the trampoline).
                        Ec::DataAbort | Ec::InstrAbort if (esr1 >> 26) & 1 == 0 => {
                            let far = self.vcpu.get_sys(sysreg::FAR_EL1).unwrap();
                            let pc = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
                            self.last_far = far;
                            // M51 §3d (J1): native's syndrome for a jump into memory nothing backs.
                            let esr1 = self.native_abort_syndrome(esr1, far);
                            return Stop::Fault { pc, esr: esr1, far };
                        }
                        _ => {
                            // M51 §3b: a misaligned pc or SP, or a `brk` `resolve_exception` entered
                            // EL1 for, is the crash native reports.
                            if let Some(f) = self.trap_fault(esr1) { return f; }
                            self.last_far = self.vcpu.get_sys(sysreg::FAR_EL1).unwrap();
                            return Stop::Other { esr: esr1 };
                        }
                    }
                    let num = self.vcpu.get_reg(reg::x(16)).unwrap();
                    let mut args = [0u64;8];
                    for (i, a) in args.iter_mut().enumerate() { *a = self.vcpu.get_reg(reg::x(i as u32)).unwrap(); }
                    retrace_arch::normalize_fd_operands(num, &mut args);
                    return Stop::Syscall { num, args };
                }
                // A software-step exception delivers direct to EL2 (F1: EC2=0x32/0x33), so it lands
                // on THIS outer match — never inside the Ec::Hvc trampoline arm. run() never arms SS
                // (only Box_::step does, disarming after), so reaching here means SS leaked; fail loud.
                Ec::SoftStep => panic!(
                    "software-step exception outside Box_::step() — SS leaked; pc=0x{:x}",
                    self.vcpu.get_reg(reg::PC).unwrap()),
                _ => {
                    // A stage-2 abort taken by the hypervisor (not via the guest VBAR). Cache-window
                    // faults are serviced by the record/replay dispatch via `page_in_cache` (file →
                    // walk → re-sign → map, identical on record and replay), so surface the fault IPA
                    // as `Stop::Other` for it to route.
                    self.note_far(&e);
                    if matches!(ec_of(e.syndrome), Ec::Breakpoint | Ec::Watchpoint) {
                        self.note_exit(true);
                        self.infer_excl(entry_pc);
                    } else {
                        self.note_exit(false);
                    }
                    return Stop::Other { esr: e.syndrome };
                }
            }
        }
    }

    /// Advance the guest by exactly one instruction. Returns `Stop::Step` on a clean single-step or
    /// when one below-the-trace emulation (timebase/undef-MRS/FPAC) stands in for the instruction;
    /// `Stop::Syscall` if the next instruction is the window-ending trap (NOT consumed — the caller
    /// forwards/records it); `Stop::Other` for a fault (nothing retired — the caller pages in and
    /// retries the same step). Arms both step bits, runs one classification, then disarms both so
    /// `run()`/forward paths never step.
    pub fn step(&mut self) -> Stop {
        // M14 Task 9 fix round 1, I-3: `step()` is the SECOND entry into the guest, and it needs
        // the same reschedule `run()` does. `ReplaySession`'s instruction machinery (`step_insns`,
        // `window_len_here`) drives the guest exclusively through here, so a session parked on a
        // thread that just blocked would otherwise single-step that BLOCKED thread — measuring a
        // window on the wrong thread and letting `checkpointed_seek` memoize the wrong length.
        // Silently: this is below the trace, so no `Divergence` could ever fire on it. Latent until
        // a threaded trace reaches the debug CLI, but M3/M4/M5 are shipped features and threaded
        // traces now exist, so it is fixed rather than parked.
        //
        // **THE PLACEMENT IS LOAD-BEARING: this must stay ABOVE the SS arming below.** A reschedule
        // pushed down into `run_one_for_step` would run `load_ctx` -> `write_regs` ->
        // `set_reg(reg::CPSR, ctx.regs.cpsr)`, wiping the `PSTATE_SS` bit just armed. MDSCR_EL1.SS
        // would still be set, leaving the step state machine active-PENDING rather than
        // active-not-pending, so the exception fires BEFORE the next instruction instead of after
        // it: `step()` returns `Stop::Step` having retired nothing, and `step_insns` reports a
        // window that ends after 0 instructions. It looks like it works.
        // `step_reschedules_off_a_blocked_thread_before_arming_the_step_bit` asserts the retired PC
        // precisely so that variant fails.
        if let Some(stop) = self.timer_terminal_stop() { return stop; }
        if let Err(u) = self.settle_schedule() { return Stop::Unsupported(u); }
        if let Some(stop) = self.timer_terminal_stop() { return stop; }
        // M15 R1: everything M15 says about "the thread at (N, K)" depends on the switch having
        // already happened before the first instruction of this window retires. Pin it: after this
        // point, no path may change `current` until this window's trap is consumed, where
        // replay's `finish_event` (M41 §3a) or the next run()/step() entry settles it.
        debug_assert!(!self.threads.needs_reschedule(),
            "a reschedule is still pending after schedule_after_block — a mid-window switch \
             would make position->thread ambiguous");
        // M42 §3b: inside a pair, retrace's own exits have cleared the hardware monitor, so a
        // store-exclusive is emulated rather than stepped, and a `clrex` is stepped and then clears
        // the shadow. This sits after the reschedule, because a switch clears the shadow, and before
        // the SS arming, because the emulation takes no exit.
        let mut clrex_next = false;
        if self.excl.is_some() {
            // M42 §3a: every exception entry is a non-debug exit, and each one clears the shadow, so
            // a set shadow means the guest is at EL0. Stepping at EL1 with one set would decode the
            // vector code as if it were the pair's.
            assert!((self.vcpu.get_reg(reg::CPSR).unwrap() >> 2) & 3 == 0,
                "the exclusive shadow is set with the guest at EL1 (pc {:#x}); every exception \
                 entry must clear it", self.pc());
            match self.insn_at(self.pc()).and_then(decode_excl) {
                Some(st @ ExclInsn::Store { .. }) => return self.emulate_stx(st),
                Some(ExclInsn::Clrex) => clrex_next = true,
                _ => {}
            }
        }
        // M43 §3i: decode the instruction before it runs. A load-exclusive's base is read now,
        // because the load may overwrite it (`ldxr x9, [x9]`), and the decode stands in for ISS.EX
        // when the step exit does not carry it (ISV = 0). The match keeps only a load: any other
        // exclusive, a store-exclusive with no shadow set included, gives None.
        // Cost: one extra guest read (a page walk plus the word) on every step, measured at about
        // +38% CPU on M41's step-bound hit oracle and +2% on rung 8's reverse demo (Ruling T1-c).
        let pre = self.insn_at(self.pc()).and_then(decode_excl).and_then(|i| match i {
            ExclInsn::Load { rn, .. } => Some((i, self.base_reg(rn) & excl::TAG_MASK)),
            _ => None,
        });
        let mdscr = self.vcpu.get_sys(sysreg::MDSCR_EL1).unwrap();
        self.vcpu.set_sys(sysreg::MDSCR_EL1, mdscr | MDSCR_SS).unwrap();
        let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
        self.vcpu.set_reg(reg::CPSR, cpsr | PSTATE_SS).unwrap();
        let stop = self.run_one_for_step(pre);
        // Disarm: clear SS from both MDSCR_EL1 and the live PSTATE so nothing steps outside step().
        let mdscr = self.vcpu.get_sys(sysreg::MDSCR_EL1).unwrap();
        self.vcpu.set_sys(sysreg::MDSCR_EL1, mdscr & !MDSCR_SS).unwrap();
        let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
        self.vcpu.set_reg(reg::CPSR, cpsr & !PSTATE_SS).unwrap();
        if clrex_next && matches!(stop, Stop::Step) { self.excl = None; }
        stop
    }

    /// M42 §3a: every VM exit `run()` and `run_one_for_step()` take reports its class here.
    ///
    /// Only the three debug exits leave the shadow standing: the EL0 step retire, a breakpoint and
    /// a watchpoint. They exist only in a debugger session. Every other exit ends in an ERET that
    /// clears the hardware monitor (Sail `AArch64_ExceptionReturn`), and record takes that same exit
    /// at the same instruction, so it clears the shadow.
    fn note_exit(&mut self, debug: bool) {
        if !debug { self.excl = None; }
    }

    /// The guest word at VA `va`, read as an instruction, or None if unmapped.
    fn insn_at(&self, va: u64) -> Option<u32> {
        let b = self.read_guest_checked(self.va_to_ipa(va)?, 4)?;
        Some(u32::from_le_bytes(b.try_into().unwrap()))
    }

    /// Xn read as a DATA register, where 31 is XZR. Never `reg::x(31)`, which is the PC in hv-sys.
    fn xreg(&self, r: u32) -> u64 {
        if r == 31 { 0 } else { self.vcpu.get_reg(reg::x(r)).unwrap() }
    }

    /// Xn read as a BASE register, where 31 is SP. The guest runs at EL0, so that is SP_EL0.
    fn base_reg(&self, r: u32) -> u64 {
        if r == 31 { self.vcpu.get_sys(sysreg::SP_EL0).unwrap() } else { self.vcpu.get_reg(reg::x(r)).unwrap() }
    }

    /// M42 §3a, M43 §3i: set the shadow for a load-exclusive that just retired under `step()`. `va`
    /// is its base as read BEFORE the step (tag-stripped): after `ldxr x9, [x9]`, x9 holds the
    /// loaded value, not the address. There is one vCPU, so memory at `va` right after the step IS
    /// what the load returned, even when Rt is XZR. That is why `loaded` is read from memory, not Rt.
    fn set_excl_from_retire(&mut self, ld: ExclInsn, va: u64) {
        let ExclInsn::Load { size, pair, .. } = ld else {
            unreachable!("classify_retire only returns loads: {ld:?}")
        };
        let len = excl::access_len(size, pair);
        let loaded = self.va_to_ipa(va).and_then(|ipa| self.read_guest_checked(ipa, len))
            .unwrap_or_else(|| panic!("the load-exclusive read {va:#x}, which does not map"));
        self.excl = Some(Excl { va, size, pair, loaded, by: SetBy::Stepped });
    }

    /// M42: the exclusive-monitor shadow (spec §3a), for tests and the record/replay asserts.
    pub fn dbg_excl(&self) -> Option<Excl> { self.excl.clone() }

    /// Is a hardware breakpoint armed at `pc`? `Box_` keeps no breakpoint list (`arm_hw_breakpoint`),
    /// so read the six slots back: the registers are the ground truth.
    fn bp_armed_at(&self, pc: u64) -> bool {
        self.bps_armed && HW_BREAKPOINT_SLOTS.iter().any(|&(bvr, bcr)|
            self.vcpu.get_sys(bcr).unwrap() == DBGBCR_ARM && self.vcpu.get_sys(bvr).unwrap() == pc)
    }

    /// The lowest byte of `[va, va + len)` that an armed write-watch range covers, or None (plan
    /// R11). That byte lies in both the access and the watch, so `watched_of` resolves it by exact
    /// byte. It is byte-exact, as the hardware's BAS match is.
    fn watch_hit(&self, va: u64, len: usize) -> Option<u64> {
        if !self.wps_armed { return None; }
        self.watch_ranges.iter()
            .filter(|&&(w, wl)| w < va + len as u64 && va < w + wl)
            .map(|&(w, _)| w.max(va))
            .min()
    }

    /// M42 §3c: the debug stop the hardware would raise at an emulated store-exclusive, in hardware
    /// order: a breakpoint armed at `pc` first, then a watch the access overlaps. A watch fires even
    /// on a store-exclusive that will fail (t0 M5), so raising it before emulating the store gives
    /// the same answer the hardware gives. The caller clears what fired and steps again, so the
    /// next call raises the next stop or emulates.
    fn raise_debug_stop(&mut self, pc: u64, va: u64, len: usize) -> Option<Stop> {
        if self.bp_armed_at(pc) {
            return Some(Stop::Other { esr: ESR_RAISED_BP });
        }
        self.watch_far = self.watch_hit(va, len)?;
        Some(Stop::Other { esr: ESR_RAISED_WATCH })
    }

    /// M42 §3b: `step()` at a store-exclusive while the shadow is set. retrace's own exits lost the
    /// hardware monitor, so the store is performed here, as the native run performed it. The order
    /// is: validate, then raise the stops the hardware would raise, then write.
    fn emulate_stx(&mut self, st: ExclInsn) -> Stop {
        let ExclInsn::Store { size, pair, rt, rt2, rn, .. } = st else { unreachable!("emulate_stx: {st:?}") };
        let ex = self.excl.clone().expect("emulate_stx without a shadow");
        let pc = self.pc();
        let base = self.base_reg(rn);
        let len = excl::access_len(size, pair);
        let leaf = self.va_leaf(base & excl::TAG_MASK);
        let target = leaf.and_then(|(ipa, _)| self.read_guest_checked(ipa, len));
        let writable = match leaf { Some((_, None)) => true, Some((_, Some(d))) => excl::el0_writable(d), None => false };
        let plan = match excl::plan_stx(&ex, st, base, self.xreg(rt), self.xreg(rt2), target.as_deref(), writable) {
            Ok(plan) => plan,
            // M43 §3i item 3: natively, with the monitor held, a store to a target EL0 cannot write
            // faults, and the recording holds that crash. Emulating it would invent a write, so the
            // shadow is dropped and the store stepped natively. The target decides, whatever
            // plan_stx refused for, M42's deliberately loud refusals included (changed bytes, a
            // mismatched address, an aliased status register); `target.is_none()` also covers a
            // target with no backing. The native step runs with the monitor lost, and whether the
            // core still faults then is IMPLEMENTATION DEFINED: measured (a) at plan time. Were it
            // (b), replay's divergence oracle would fail loudly against the recorded Crash.
            Err(_) if !writable || target.is_none() => {
                self.excl = None;
                return self.step();
            }
            Err(why) => panic!("unmodelled store-exclusive at pc {pc:#x}: {why} (shadow {ex:?})"),
        };
        if let Some(stop) = self.raise_debug_stop(pc, plan.va, len) { return stop; }
        let (ipa, _) = leaf.expect("plan_stx refuses an unmapped target");
        self.write_guest(ipa, &plan.bytes);
        if let Some(s) = plan.status { self.vcpu.set_reg(reg::x(s), 0).unwrap(); }
        self.vcpu.set_reg(reg::PC, pc + 4).unwrap();
        self.excl = None;
        Stop::Step
    }

    /// M42 §3d: a breakpoint or watchpoint stop taken NATIVELY by `run()` at `P = pc()`.
    ///
    /// If a load-exclusive ran natively since the last entry, the ERET that resumes the guest breaks
    /// its pair just as a step does, so the shadow is inferred here. The decision, every §3d
    /// condition, is the pure `excl::infer` (Ruling T5-b), unit-tested per condition. This gathers
    /// its inputs: the scan's words, bounded at 16 and at P's page, and the vCPU and memory reads.
    fn infer_excl(&mut self, entry_pc: u64) {
        debug_assert!(self.excl.is_none(), "run()'s native loop runs only with the shadow clear");
        let p = self.pc();
        let page = p & !(GRANULE as u64 - 1);
        let mut words = Vec::with_capacity(16);
        let mut a = p;
        while words.len() < 16 && a > page {
            a -= 4;
            let Some(w) = self.insn_at(a) else { break };
            words.push(w);
        }
        let inferred = excl::infer(&words, p, entry_pc, |r| self.xreg(r), |r| self.base_reg(r),
            |va, len| self.va_to_ipa(va).and_then(|ipa| self.read_guest_checked(ipa, len)));
        self.excl = inferred;
    }

    /// One `hv_vcpu_run` classification for `step()`. Mirrors `run()`, but keyed on the DIRECT-EL2
    /// step exit (F1: `Ec::SoftStep` on the outer syndrome, not the `Ec::Hvc` trampoline). A clean
    /// step lands with the guest at EL0 and PC already advanced. If the stepped instruction itself
    /// trapped to EL1 (F2), it does NOT retire: it surfaces as a step exit with the guest parked at
    /// EL1 and `ESR_EL1`/`ELR_EL1` holding the real trap — so dispatch off `ESR_EL1` exactly like
    /// `run()`'s inner match (an emulation stands in for the step and returns `Stop::Step`; the
    /// window-ending svc is returned unconsumed as `Stop::Syscall`).
    fn run_one_for_step(&mut self, pre: Option<(ExclInsn, u64)>) -> Stop {
        loop {
            // M64: enters the guest without the pre-entry stall arm: `step()` is the debugger's entry and is
            // unreachable on record, and the stall watch only ends recordings.
            let e = self.vcpu.run().expect("hv_vcpu_run");
            // M42 (plan R12): a vtimer/cancel exit inside a step is retrace's own, like the step
            // exit. Record never takes it at this instruction, so it leaves the shadow standing.
            // `note_exit(true)` is a no-op; it is called so that "every exit arm classifies"
            // (spec §3a) is literally true.
            if e.reason != EXIT_EXCEPTION { self.note_exit(true); continue; }
            match ec_of(e.syndrome) {
                Ec::SoftStep => {
                    // Guest still at EL0 => the instruction retired cleanly; PC is already at the
                    // next instruction (step() disarms SS). EL1 => it trapped without retiring.
                    let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
                    if (cpsr >> 2) & 3 == 0 {
                        self.note_exit(true);
                        // M43 §3i: the syndrome, or where it is silent the pre-step decode, says
                        // whether a load-exclusive retired (M42 §3a, t0 M8).
                        match excl::classify_retire(e.syndrome, pre) {
                            Ok(Some((ld, va))) => self.set_excl_from_retire(ld, va),
                            Ok(None) => {}
                            Err(why) => panic!("at {:#x}: {why}", self.pc() - 4),
                        }
                        return Stop::Step;
                    }
                    // M42: the stepped instruction trapped to EL1 (F2). That is an exception entry and,
                    // below, an ERET: not a debug exit, whichever arm follows.
                    self.note_exit(false);
                    let esr1 = self.vcpu.get_sys(sysreg::ESR_EL1).unwrap();
                    match ec_of(esr1) {
                        // The window-ending svc: return it unconsumed (PC still at the trap, exactly
                        // as run() leaves a syscall) for the caller to forward/record.
                        Ec::Svc => {}
                        // The same below-the-trace emulations run() does, but here each one IS the
                        // step: emulate + resume EL0 at ELR+4 (the helpers read ELR_EL1/SPSR_EL1
                        // themselves, identical to the trampoline path) and return Stop::Step.
                        Ec::SysReg if self.try_emulate_timebase(esr1) => return Stop::Step,
                        Ec::Other(0) => match self.try_emulate_undef_mrs() {
                            Ok(true) => return Stop::Step,
                            Ok(false) => {
                                // M51 §3b: an undefined word native defines is the crash native reports.
                                if let Some(f) = self.trap_fault(esr1) { return f; }
                                self.last_far = self.vcpu.get_sys(sysreg::FAR_EL1).unwrap();
                                return Stop::Other { esr: esr1 };
                            }
                            Err(u) => return Stop::Unsupported(u),
                        },
                        Ec::Other(0x1C) if self.try_emulate_fpac_auth() => return Stop::Step,
                        // M6: mirror of run()'s crash arm — a stepped instruction that faults does not retire.
                        Ec::DataAbort | Ec::InstrAbort if (esr1 >> 26) & 1 == 0 => {
                            let far = self.vcpu.get_sys(sysreg::FAR_EL1).unwrap();
                            let pc = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
                            self.last_far = far;
                            // M51 §3d (J1): native's syndrome for a jump into memory nothing backs.
                            let esr1 = self.native_abort_syndrome(esr1, far);
                            return Stop::Fault { pc, esr: esr1, far };
                        }
                        _ => {
                            // M51 §3b: a misaligned pc or SP, or a `brk` `resolve_exception` entered
                            // EL1 for, is the crash native reports.
                            if let Some(f) = self.trap_fault(esr1) { return f; }
                            self.last_far = self.vcpu.get_sys(sysreg::FAR_EL1).unwrap();
                            return Stop::Other { esr: esr1 };
                        }
                    }
                    let num = self.vcpu.get_reg(reg::x(16)).unwrap();
                    let mut args = [0u64;8];
                    for (i, a) in args.iter_mut().enumerate() { *a = self.vcpu.get_reg(reg::x(i as u32)).unwrap(); }
                    retrace_arch::normalize_fd_operands(num, &mut args);
                    return Stop::Syscall { num, args };
                }
                // A stage-2 abort (e.g. a cache-window fault) taken direct to EL2 while stepping: the
                // instruction did not retire. Surface it for the caller to page in and re-step.
                _ => {
                    // M42 §3a: a breakpoint or watchpoint is a debug exit; a stage-2 abort is not.
                    self.note_exit(matches!(ec_of(e.syndrome), Ec::Breakpoint | Ec::Watchpoint));
                    self.note_far(&e);
                    return Stop::Other { esr: e.syndrome };
                }
            }
        }
    }

    /// Arm hardware instruction breakpoint slot `slot` (0..=5) to match guest VA `va`, and enable
    /// the debug machine (MDSCR_EL1.MDE). A match surfaces from `run()` as `Stop::Other` with an
    /// ESR_EL2 breakpoint class (EC=0x30) at pc==va, before the instruction retires (spike F3). The
    /// M3 debugger arms these only around `advance()`/`run()` scans — NEVER while single-stepping
    /// (a BP fires before retire and would corrupt step counts), which `step()` never touches.
    pub fn arm_hw_breakpoint(&mut self, slot: usize, va: u64) {
        let (bvr, bcr) = HW_BREAKPOINT_SLOTS.get(slot)
            .copied()
            .unwrap_or_else(|| panic!("HW breakpoint slot {slot} out of range (0..=5)"));
        self.vcpu.set_sys(bvr, va).unwrap();
        self.vcpu.set_sys(bcr, DBGBCR_ARM).unwrap();
        self.bps_armed = true;
        self.sync_mde();
    }

    /// Disarm every hardware breakpoint slot and drop MDSCR_EL1.MDE, returning the vcpu to a clean
    /// (breakpoint-free) state safe to single-step from.
    pub fn clear_hw_breakpoints(&mut self) {
        for (bvr, bcr) in HW_BREAKPOINT_SLOTS {
            self.vcpu.set_sys(bvr, 0).unwrap();
            self.vcpu.set_sys(bcr, 0).unwrap();
        }
        self.bps_armed = false;
        self.sync_mde();
    }

    /// Arm hardware write-watchpoint slot `slot` (0..=3) over `[va, va+len)`, len ∈ {1,2,4,8},
    /// va len-aligned (so the range sits inside one BAS doubleword — one watch, one slot). A watched
    /// EL0 store surfaces from `run()` as `Stop::Other` with an ESR_EL2 watchpoint class (EC=0x34)
    /// and FAR in `last_far`, before the store retires (spike F4). Armed around `advance()`/`run()`
    /// scans, AND — since M40, on its t0 M6 measurement — while single-stepping through
    /// `ReplaySession::step_watched`, which is how a watch hit is resolved by address: a watched
    /// store then stops the step pre-retire (`EC=0x34`) and nothing else changes. The M3 rule
    /// "never while single-stepping" still binds BREAKPOINTS, whose pre-retire fire at the current
    /// pc would repeat forever; it was carried over to watchpoints by analogy and never measured
    /// for them.
    pub fn arm_hw_watchpoint(&mut self, slot: usize, va: u64, len: u64) {
        assert!(matches!(len, 1 | 2 | 4 | 8), "watch len must be 1/2/4/8, got {len}");
        assert_eq!(va % len, 0, "watch va {va:#x} must be {len}-aligned");
        let (wvr, wcr) = HW_WATCHPOINT_SLOTS.get(slot)
            .copied()
            .unwrap_or_else(|| panic!("HW watchpoint slot {slot} out of range (0..=3)"));
        let bas = ((1u64 << len) - 1) << (va & 7);
        self.vcpu.set_sys(wvr, va & !7).unwrap();
        self.vcpu.set_sys(wcr, DBGWCR_BASE | (bas << 5)).unwrap();
        self.watch_ranges.push((va, len));
        self.wps_armed = true;
        self.sync_mde();
    }

    /// Disarm every hardware watchpoint slot and forget the watch ranges, recomputing MDE (which is
    /// shared with breakpoints — clearing one side must not disarm the other).
    pub fn clear_hw_watchpoints(&mut self) {
        for (wvr, wcr) in HW_WATCHPOINT_SLOTS {
            self.vcpu.set_sys(wvr, 0).unwrap();
            self.vcpu.set_sys(wcr, 0).unwrap();
        }
        self.watch_ranges.clear();
        self.syscall_watch_hit = None;
        self.wps_armed = false;
        self.sync_mde();
    }

    /// MDSCR_EL1.MDE gates breakpoints AND watchpoints; keep it set iff either side is armed.
    fn sync_mde(&mut self) {
        let mdscr = self.vcpu.get_sys(sysreg::MDSCR_EL1).unwrap();
        let v = if self.bps_armed || self.wps_armed { mdscr | MDSCR_MDE } else { mdscr & !MDSCR_MDE };
        self.vcpu.set_sys(sysreg::MDSCR_EL1, v).unwrap();
    }

    /// Test-only: arm `MDSCR_EL1.SS` + `PSTATE.SS` the way `step()` does, then leave — so a
    /// following `run()` drives the vcpu with SS armed and must hit the fail-loud `Ec::SoftStep`
    /// arm. Proves SS never silently leaks past `step()`.
    #[doc(hidden)]
    pub fn dbg_leak_ss(&mut self) {
        let mdscr = self.vcpu.get_sys(sysreg::MDSCR_EL1).unwrap();
        self.vcpu.set_sys(sysreg::MDSCR_EL1, mdscr | MDSCR_SS).unwrap();
        let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
        self.vcpu.set_reg(reg::CPSR, cpsr | PSTATE_SS).unwrap();
    }

    /// Replay-only: rebuild the guest from a snapshot's exact regions (no extra stack/trampoline).
    pub fn restore(regions: &[Region], regs: &Regs) -> Box_ {
        // M40: declared before `vm`/`vcpu` so an unwind mid-construction (a panic after some
        // backing is already `vm.map`ped) drops in reverse declaration order vcpu -> vm ->
        // backings, matching the field-order invariant on `pub struct Box_` above — never
        // backings first, which would munmap host pages while their stage-2 mapping is still live.
        let mut backings = Backings::new();
        let vm = Vm::create_with_ipa(IPA_BITS).expect("hv_vm_create");
        let vcpu = Vcpu::create(&vm).expect("hv_vcpu_create");
        for r in regions {
            let (host, len) = alloc_pages(r.bytes.len().max(GRANULE));
            unsafe { std::ptr::copy_nonoverlapping(r.bytes.as_ptr(), host, r.bytes.len()); }
            vm.map(host, r.ipa, len, MemFlags::RWX).expect("hv_vm_map (restore)");
            backings.push(Backing { host, ipa: r.ipa, len });
        }
        // Fixed sysregs are not stored in the M0 snapshot; re-establish them. The page tables are
        // already in the snapshot regions (captured from load's backings and re-mapped by the loop
        // above), so re-point TTBR0 at them and enable the MMU — do NOT rebuild (that would
        // double-map PT_L2_IPA -> HV_BAD_ARGUMENT and break every M1 replay test).
        vcpu.set_sys(sysreg::MAIR_EL1,  MAIR_EL1_V).unwrap();
        vcpu.set_sys(sysreg::TCR_EL1,   TCR_EL1_V).unwrap();
        vcpu.set_sys(sysreg::TTBR0_EL1, PT_L1_IPA).unwrap();
        vcpu.set_sys(sysreg::CPACR_EL1, CPACR_FP_ON).unwrap(); // match load: EL0/EL1 FP/SIMD enabled
        // M8-stack: DERIVED, not hardcoded — restore() rebuilds the static and the dynamic path
        // alike, and the replay mirror byte-compares the reply it recomputes from this geometry.
        // Hoisted above the remaining sysreg sets because TPIDRRO_EL0 now depends on which path
        // this is.
        let (stack_top, stack_size) = stack_geometry_from_memory(regions);
        // M24 G1: "match load" was true of load_dynamic and FALSE of the static load, which never
        // sets TPIDRRO_EL0 at all — a fresh vCPU leaves it 0. Setting TSD_IPA unconditionally gave a
        // static guest a different thread pointer on replay than it had on record, and TSD_IPA is
        // not even mapped in a static box, so a deref would have faulted on REPLAY ONLY. Gate it the
        // way the believed-stack reservation below is gated, so "match load" is true of both paths.
        if stack_top == DYN_STACK_TOP {
            vcpu.set_sys(sysreg::TPIDRRO_EL0, TSD_IPA).unwrap(); // match load_dynamic: kernel TSD
        }
        vcpu.set_sys(sysreg::TPIDR_EL0,   0).unwrap();         // match load: cpu 0 / cluster 0 (M2-cpuid)
        Self::set_pac_keys(&vcpu);
        let pac = pac_posture_from_memory(regions);
        // M24 L1 (M23 review F5): build_vector_table() runs in BOTH load paths and never here, so the
        // trapping vector padding reaches replay only because the trampoline happens to be a snapshot
        // backing — right by luck, pinned by nothing. Assert the snapshot carries the table THIS build
        // makes. That also turns M23's un-bumped TRACE_MAGIC from a silent wrong replay into a loud
        // refusal: a pre-M23 recording carries `UDF #0` padding, which the current code would have
        // executed at EL1, destroying ESR_EL1 and reproducing the pc=0x4204 misattribution M23 removed.
        {
            let want = build_vector_table();
            let got = regions.iter().find(|r| r.ipa == TRAMPOLINE_IPA)
                .unwrap_or_else(|| panic!("restore: no trampoline region at {TRAMPOLINE_IPA:#x} — \
                     the EL1 vector table is not in this snapshot"));
            assert!(got.bytes.len() >= want.len() && got.bytes[..want.len()] == want[..],
                "restore: this snapshot's EL1 vector table is not the one this build makes. A \
                 recording from before the padding became trapping (`hvc #1`) replays with `UDF #0` \
                 behind each slot head, which executes at EL1 and destroys the faulting exception's \
                 ESR_EL1. Re-record with this build.");
        }
        vcpu.set_sys(sysreg::SCTLR_EL1, sctlr_mmu_on(pac)).unwrap(); // MMU on (tables from snapshot)
        vcpu.set_sys(sysreg::VBAR_EL1, TRAMPOLINE_IPA).unwrap();
        vcpu.set_trap_debug_exceptions(true).unwrap();          // route SS/breakpoint exits to the VMM (Box_::step)
        // Restore captured architectural state.
        for i in 0..31 { vcpu.set_reg(reg::x(i as u32), regs.x[i]).unwrap(); }
        vcpu.set_reg(reg::PC, regs.pc).unwrap();
        vcpu.set_reg(reg::CPSR, regs.cpsr).unwrap();
        vcpu.set_sys(sysreg::SP_EL0, regs.sp_el0).unwrap();
        // Recover live page-table state from the snapshot regions so replay can honor runtime
        // exec-mmap promotion too: l2_host is the restored L2 backing (at PT_L2_IPA); next_l3 is
        // the next free L3 slot after every L3 table already present (they were built at load and
        // captured in the initial snapshot), so runtime promotion on replay continues the SAME
        // allocation window and mints IPAs matching the record run.
        let l2_host = backings.iter().find(|b| b.ipa == PT_L2_IPA).map(|b| b.host)
            .unwrap_or(std::ptr::null_mut());
        if let Some(b) = backings.iter().find(|b| b.ipa == PT_L2_IPA) {
            assert_eq!(b.len, L2_PAGES * GRANULE, "restore: the L2 array at {PT_L2_IPA:#x} is {} bytes, not {}", b.len, L2_PAGES * GRANULE);
        }
        // Minor (a): the `next_l3` recovery below assumes every backing in the L3 window
        // [PT_L3_BASE, PT_L3_CEIL) is a single-GRANULE L3 table (that is the only thing load
        // ever allocates there). Pin that invariant so a stray non-table region in the window
        // can never silently corrupt the recovered allocation cursor.
        for b in backings.iter().filter(|b| b.ipa >= PT_L3_BASE && b.ipa < PT_L3_CEIL) {
            assert_eq!(b.len, GRANULE,
                "restore: backing at L3-window ipa {:#x} has len {} != GRANULE (only L3 tables belong here)", b.ipa, b.len);
        }
        let next_l3 = backings.iter()
            .filter(|b| b.ipa >= PT_L3_BASE && b.ipa < PT_L3_CEIL)
            .map(|b| b.ipa + GRANULE as u64).max().unwrap_or(PT_L3_BASE);
        // reservations reset to empty here (mirroring mmap_next: MMAP_BASE) so replay's demand-commit
        // address sequence matches record's from a clean slate. The operative clause is *matches
        // record's*: empty is correct for the guest's OWN reservations, which replay rebuilds by
        // re-executing its `mach_vm_reserve` landmarks through mirrored dispatch arms. It is NOT
        // correct for M21's believed-stack reservation, which `load_dynamic` makes at load time and
        // which has no landmark to rebuild from, precisely because M21 keeps it below the trace.
        // That one entry is re-established below.
        // M57 §3b: gated as the TPIDRRO_EL0 set and reserve_believed_stack are: a static guest has no
        // cache, so it keeps the constant. A dynamic one takes the host cache's end from the main
        // header, the same bytes record's CacheMeta window came from.
        let shared_region_end = if stack_top == DYN_STACK_TOP {
            let h = host_cache_header();
            shared_region_end_for(h.base, h.size)
        } else { SHARED_REGION_END_MIN };
        let mut b = Box_ { vm, vcpu, backings, reservations: Vec::new(), noaccess: Vec::new(), mmap_next: MMAP_BASE, shared: Default::default(), bootstrap_port: None, l2_host, next_l3, last_far: 0, watch_far: 0, synthetic_tsc: SYNTH_TSC_START, cache_refault_ipa: 0, cache_refault_count: 0, cache: None, bps_armed: false, wps_armed: false, watch_ranges: Vec::new(), syscall_watch_hit: None, pac_enabled: pac, stack_top, stack_size, tlbi_stub_ready: false, fds: FdTable::new(), sigtable: SigTable::default(), threads: thread::ThreadTable::new(thread::ThreadCtx::zeroed()), thread_start_pc: None, wq_thread_pc: None, pthread_size: None, fall_throughs: 0, window_cap: PTR_WINDOW_CAP, canary_disturbances: 0, kq: kq::WorkqKqueue::default(), excl: None, gkq: gkq::GuestKqueues::default(), psynch: psynch::Psynch::default(), jit: jit::JitSet::default(), sleep: sleep::SleepModel::default(), sems: sema::Semaphores::default(), itimer: timer::RealTimer::default(), sockpark: net::SockPark::default(), children: children::Children::default(), child_rec: record_children::ChildRec::default(), stall: None, stream_log: None, faststep: None, fast_rest: Default::default(), fast_off: false, fast_miscount: false, net_held: net::Held::default(), host_clock: 0, clock_owed: 0, reclaim: None, shared_region_end };
        // M21 task 2.5: replay never runs `load_dynamic`, so the believed-stack reservation it makes
        // would not exist here and the first stack-growth fault would go unserviced and report as a
        // divergence — M21 would be record-only. Re-establish it, gated on the DYNAMIC geometry so a
        // restored STATIC box does not acquire a reservation it never had (the mirrored
        // over-correction, which `restorereserve.rs`'s static control exists to catch).
        //
        // Call the METHOD, never `reservations.push(..)`: `guest_vm_reserve` also granule-rounds the
        // size and carries the "jump mmap_next past a FIXED reservation it sits inside" branch.
        // Neither fires at today's geometry, but open-coding the push would silently skip both and a
        // future geometry move would then diverge record from replay through a path nobody is
        // watching. Identical method, identical arguments, both sides — symmetry rule 1's
        // identity-by-construction, which is the whole reason the rule is phrased that way.
        if stack_top == DYN_STACK_TOP { b.reserve_believed_stack(); }
        // M24 L2: load_dynamic folds the real startup state into thread 0's saved context; leaving it
        // zeroed here made record and replay differ for any reader of `ctx_of(current)` that does not
        // refresh it first. Every consumer today happens to refresh, or to read only NON-current
        // threads — which is luck, not a mechanism, and the same shape as L1.
        //
        // GATED, and the gate is not cosmetic: the STATIC load (`load_with_pac`) does NOT populate
        // thread 0 either, so seeding unconditionally traded one asymmetry for its mirror image —
        // restore populated where a static load had left zeros. `tests/restoreparity.rs` caught that
        // within minutes of existing, which is the argument for it. Residual, symmetric and
        // therefore NOT a record/replay defect: a static box's thread 0 context is zeroed on BOTH
        // sides, so a consumer reading `ctx_of(current)` without refreshing gets zeros identically
        // on record and replay. Wrong in the same way twice is the oracle's blind spot, but it is
        // not this milestone's to fix.
        if stack_top == DYN_STACK_TOP {
            let ctx0 = b.save_ctx();
            *b.threads.ctx_mut(0) = ctx0;
        }
        b
    }

    pub fn set_x0_and_return(&mut self, ret: u64) {
        // Resume EL0 at the instruction after the SVC.
        let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        let spsr = self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap();
        self.vcpu.set_reg(reg::x(0), ret).unwrap();
        self.vcpu.set_reg(reg::PC, elr).unwrap();
        self.vcpu.set_reg(reg::CPSR, spsr).unwrap();
    }

    /// Carry-aware resume: like set_x0_and_return, but also forces PSTATE.C in the restored
    /// CPSR from `err` (carry set => the syscall failed and x0 = errno). This lets a
    /// deliberately-failing syscall replay identically to how it was recorded.
    pub fn set_x0_err_and_return(&mut self, ret: u64, err: bool) {
        // M53 §3f: every landmark's return lands here (directly or through `apply_and_return`), on
        // both sides, so this is the "landmark finish" at which `ITIMER_REAL` is next checked.
        self.itimer.note_landmark();
        let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        let spsr = self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap();
        let spsr = (spsr & !retrace_arch::PSTATE_C) | if err { retrace_arch::PSTATE_C } else { 0 };
        self.vcpu.set_reg(reg::x(0), ret).unwrap();
        self.vcpu.set_reg(reg::PC, elr).unwrap();
        self.vcpu.set_reg(reg::CPSR, spsr).unwrap();
    }

    /// M38: the second return register. Written on BOTH sides, only for a `returns_fd_pair` row
    /// — the two dispatch ARMS in `retrace-core` call this, record's generic BSD forward arm and
    /// replay's generic `Syscall` mirror, each gated on `returns_fd_pair(num)` and each with the
    /// same recorded value, just before its `set_x0_err_and_return`/`apply_and_return` (symmetry
    /// rule 1). xnu writes x1 from retval[1] after every syscall; retrace leaves it stale for
    /// every other row on purpose (spec R2: narrow, measured later if ever).
    pub fn set_ret1(&mut self, ret1: u64) {
        self.vcpu.set_reg(reg::x(1), ret1).unwrap();
    }

    /// Complete a serviced syscall AND bring the saved trap state (SPSR_EL1) along, for the one
    /// caller that needs it: a signal delivered before the guest resumes from that syscall.
    ///
    /// `deliver_signal` reads the frame's GPRs live but its PSTATE from **SPSR_EL1**, which
    /// `set_x0_err_and_return` never touches — it writes `reg::CPSR`, the register the vCPU
    /// actually resumes from. On every other path that gap is invisible: nothing reads SPSR_EL1
    /// before the next trap overwrites it. On the caught-raise path it is the difference between
    /// a frame that says the syscall succeeded and one that says it failed.
    ///
    /// Measured against the real kernel (`spikes/sigraisex0.c`), not inferred: a process that
    /// raises a signal on itself enters its handler with x0 = the syscall's RETURN value (0), not
    /// the pid it passed, and with PSTATE.C **clear**. The probe set C=1 and Z=1 immediately
    /// before `kill()`; the frame came back `0x40000000` — Z survived, C did not. The kernel
    /// snapshots the context *after* completing the return, so retrace must too, or the guest
    /// resumes from its own successful raise reading it as a failure.
    pub fn complete_syscall_before_delivery(&mut self, ret: u64, err: bool) {
        self.set_x0_err_and_return(ret, err);
        let spsr = self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap();
        let spsr = (spsr & !retrace_arch::PSTATE_C) | if err { retrace_arch::PSTATE_C } else { 0 };
        self.vcpu.set_sys(sysreg::SPSR_EL1, spsr).unwrap();
    }

    /// `complete_syscall_before_delivery`'s sibling for the one caller that needs the SAME
    /// correction applied to a thread that is not live: M17's wake-materialised delivery. That
    /// arm builds the receiver's frame from its *saved* context, never the vCPU — the receiver is
    /// Blocked, not current — so there is no `reg::CPSR`/`SPSR_EL1` to patch, only `ctx.spsr`.
    ///
    /// Measured, not inferred, on both ends of the gap this closes. The real kernel: the
    /// `sigraisex0` probe (cited above) delivered `0x40000000` for a successful self-raise — C
    /// **clear** — because it snapshots PSTATE *after* completing the return, not before. Task 4b
    /// measured what a Wait-blocked thread's saved SPSR holds instead: `0x60000000`
    /// (`crates/retrace/tests/blockedctx.rs`) — C **set**, on a thread whose saved x0 is already 0,
    /// i.e. a successful `__ulock_wait`. That saved SPSR is untouched raw exception-entry state
    /// (nothing on the wake path patches it), so it disagrees with the completed return sitting
    /// right next to it in x0. Left alone, `sigreturn` would restore that carry bit and the guest
    /// would resume its successful wait reading it as a failure — the same bug
    /// `complete_syscall_before_delivery` exists to prevent on the live path, here on the saved one.
    ///
    /// No `x0` write, deliberately: unlike the live version, this has no `set_x0_err_and_return`
    /// call. Task 1 already measured the receiver's saved x0 as 0 — the completed return value —
    /// so only the PSTATE axis is wrong; touching x0 again would be redundant at best.
    pub fn complete_saved_syscall_before_delivery(&mut self, tid: usize, err: bool) {
        let ctx = self.threads.ctx_mut(tid);
        ctx.spsr = (ctx.spsr & !retrace_arch::PSTATE_C) | if err { retrace_arch::PSTATE_C } else { 0 };
    }

    // Translate a guest IPA to (host pointer, bytes available to the end of its backing).
    // M44 B1: by the index beside the Vec (backings.rs).
    fn host_span(&self, ipa: u64) -> Option<(*mut u8, usize)> {
        self.backings.containing(ipa).map(|bk| {
            let off = (ipa - bk.ipa) as usize;
            (unsafe { bk.host.add(off) }, bk.len - off)
        })
    }

    /// The `[ipa, ipa+len)` span of the backing containing `ipa`, or `None` if unmapped.
    ///
    /// `host_span` returns *remaining* bytes from `ipa`, which cannot distinguish "this buffer is
    /// genuinely oversized" from "this buffer legitimately continues into the next backing". The
    /// M29 diagnostic reports the whole span so a reader can check whether a neighbouring backing
    /// starts exactly where this one ends — see the M29 spec's R1.
    ///
    /// That ambiguity used to be inert (the diagnostic only warned); the `DerefU64` arm's
    /// `assert!(want <= avail, ...)` now makes it FATAL — a buffer that legitimately spans two
    /// adjacent backings is refused, not merely logged. Run with `RETRACE_DEREFLEN=1` to print the
    /// backing span an assertion failure names, which is what settles whether the panic is this R1
    /// case or a genuinely oversized request.
    ///
    /// M44 B1: by the index beside the Vec (backings.rs).
    fn backing_of(&self, ipa: u64) -> Option<(u64, usize)> {
        self.backings.containing(ipa).map(|bk| (bk.ipa, bk.len))
    }

    /// Memory-safety clamp (debt #1): a buffer-filling syscall must not have the host kernel write
    /// past the destination backing, so its forwarded byte count is capped at the buffer's
    /// available bytes. Inert when the guest's count already fits (the normal case).
    pub fn clamp_count(avail: usize, count: usize) -> usize { count.min(avail) }

    /// Does an in-out `*oldlenp` request fit the backing behind its destination? (M29 fast-follow)
    ///
    /// Pure for the same reason `overran_window` is: the policy is reviewable — and testable —
    /// apart from the plumbing that feeds it. That matters here specifically because the boundary
    /// is not reachable from a guest fixture. `avail` is the distance from the destination to the
    /// end of its *backing*, which a freestanding guest cannot know, so no guest can be written
    /// that asks for exactly `avail` bytes. Inlined, the `want == avail` case was exercised by
    /// nothing and a `want < avail` mutation survived the entire unit gate.
    ///
    /// Equality fits: a request that exactly fills the backing writes its last byte at the last
    /// mapped address, which is in bounds.
    pub fn deref_len_fits(want: usize, avail: usize) -> bool { want <= avail }

    /// The canary byte belonging to guest address `ipa`. (M30)
    ///
    /// A pure function of the address, not a constant, for two reasons that are both load-bearing.
    /// A kernel that memsets a constant cannot reproduce a per-byte-varying pattern, so the
    /// commonest accidental write cannot forge an intact band. And because the value depends only
    /// on the address, two *bands* that legitimately overlap each other agree on every shared byte,
    /// which makes filling and verification order-independent — an index- or counter-derived
    /// pattern would not have that property.
    ///
    /// `^ 0xA5` so neither an all-zero nor an all-`0xFF` fill matches at `ipa = 0`; those are the
    /// two commonest uninitialised contents, and the zero case is the one M27 measured going
    /// undetected on `/bin/ps`.
    pub fn canary_byte(ipa: u64) -> u8 { (ipa as u8) ^ 0xA5 }

    /// Does `band` still hold the canary written for guest address `base_ipa` onward? (M30)
    ///
    /// The live band detector for every syscall whose pointer arguments the kernel does not read
    /// through, and it replaces the question `overran_window` asks *there*. A comparison of before
    /// against after can only report a change that happened, so it is blind whenever the kernel
    /// writes bytes identical to what was already there — most often zeros over zeros, which M27
    /// measured going undetected on `/bin/ps`. Checking against a pattern we placed ourselves has a
    /// signal to lose in every case.
    ///
    /// `overran_window` is NOT superseded: it stays the live detector for the `reads_guest_buffer`
    /// family, whose bands are deliberately left unfilled — see `forward_and_diff`.
    ///
    /// An empty band is never disturbed, matching `overran_window`'s own rule for the case where
    /// the window already covered the whole backing.
    pub fn canary_intact(band: &[u8], base_ipa: u64) -> bool {
        band.iter().enumerate().all(|(i, &b)| b == Self::canary_byte(base_ipa + i as u64))
    }

    /// Did the kernel write past the diff window? (M27)
    ///
    /// Still live, and only for the `reads_guest_buffer` family: those bands are not canary-filled,
    /// because a canary in a buffer the kernel READS is consumed as data, so "did these bytes
    /// change?" remains the only question that means anything there. Every other syscall's band is
    /// filled and asked `canary_intact` instead.
    ///
    /// Pure so the policy is reviewable apart from the `unsafe` slice plumbing that feeds it. The
    /// caller guarantees both slices are the same region sampled before and after exactly one
    /// `host_svc`, which is what makes a difference *proof* of a kernel write rather than evidence
    /// of one: the guest vCPU is halted across that call and `clippy.toml` bans recorder threads,
    /// so nothing else could have touched those bytes.
    ///
    /// An empty band (the window already covered the whole backing) is never an overrun.
    pub fn overran_window(pre_guard: &[u8], post_guard: &[u8]) -> bool {
        !pre_guard.is_empty() && pre_guard != post_guard
    }

    /// M52 fast-follow (windiff): the part of a diff window that one call changed, as offsets into
    /// the window. It runs from the first differing byte rounded down to an 8-byte word to the last
    /// differing byte rounded up to one, clamped to the window. `None` when nothing changed.
    ///
    /// Until the fast-follow the recorder stored the whole window whenever anything in it changed.
    /// A pointer whose row gives no size has a window that runs to the end of its backing, up to
    /// `PTR_WINDOW_CAP`. So a `gettimeofday` recorded the rest of its stack, 18 KB in `tvloop_dyn`
    /// and about 24 KB on a parking_lot thread's stack, for the 16 bytes the kernel wrote, and each
    /// other probed register whose window reached the `timeval` recorded its own copy. parking_lot's
    /// queue test filled the disk (M52 Ruling T8-pl-limit). Outside the span the window's bytes did not change, so replay, which applies
    /// the span to memory that already holds them, leaves the guest the same memory the whole
    /// window would. The words are counted from the window's start, so a write that begins at the
    /// pointer is still recorded at the pointer.
    ///
    /// Same caller guarantee as `overran_window`: both slices are one region sampled across exactly
    /// one `host_svc`, so a difference is the kernel's write.
    pub fn changed_span(pre: &[u8], post: &[u8]) -> Option<std::ops::Range<usize>> {
        debug_assert_eq!(pre.len(), post.len(), "one window, sampled twice");
        // The common case, an unchanged window, at `memcmp`'s cost, as the old capture paid it.
        if pre == post { return None; }
        let first = pre.iter().zip(post).position(|(a, b)| a != b)?;
        let last = pre.iter().zip(post).rposition(|(a, b)| a != b).expect("a first difference implies a last");
        Some(first & !7..((last | 7) + 1).min(post.len()))
    }

    /// M28: shrink a guard band to exclude the bytes another window of this call already covers.
    ///
    /// A changed band byte proves a kernel write in that range — but not that the write was this
    /// argument's overrun. `forward_and_diff` snapshots a window for every mapped-looking argument,
    /// so a band past argument *i* can overlap argument *j*'s window, where the kernel's write is
    /// real and FULLY CAPTURED. Blaming it on *i* would panic a correct recording. A byte that
    /// survives this shrink is proof of a kernel write past everything this *call's* diff inspected
    /// — it does not by itself say which argument overran: a different argument's own overrun,
    /// running past its own window, can still reach a band that no overlap suppressed.
    ///
    /// **Truncates, not differences.** This walks `start..start+band` down to the first overlapping
    /// window's *start*, so a band byte lying past an overlapping window's *end* is discarded too,
    /// even though nothing actually covers it there — narrower than a true set difference, but only
    /// in the safe direction (a dropped byte can suppress a firing, never manufacture one), and that
    /// dropped tail sits inside the suppressing window's own band regardless.
    ///
    /// **The frontier is always guarded.** The window with the maximal end address `E` in a backing
    /// can never be suppressed: suppression needs some other window with `oe > E`, which contradicts
    /// `E` being maximal (a tie, `oe == E`, fails the strict `oe > start` test below). So the band
    /// immediately past everything this call's diff inspected in that backing is never the one that
    /// gets truncated away, however many inner bands are.
    ///
    /// **Shrink, not skip-on-overlap.** Several arguments of one call routinely land in one backing
    /// (`/bin/ps`'s `sysctl` had three, two adjacent on the stack), so skipping wholesale would
    /// disable the detector exactly where arguments crowd and truncation is likeliest.
    ///
    /// The test is **span intersection, not start position**: a window beginning before the band
    /// but extending into it overlaps just as much as one beginning inside it. An argument's own
    /// window ends exactly where its band begins, so it never suppresses itself and the caller need
    /// not filter it out.
    pub fn band_not_covered(ipa: u64, len: usize, band: usize, others: &[(u64, usize)]) -> usize {
        let start = ipa + len as u64;
        let mut end = start + band as u64;
        for &(oi, ol) in others {
            let (os, oe) = (oi, oi + ol as u64);
            if os < end && oe > start { end = end.min(os.max(start)); }
        }
        (end - start) as usize
    }

    /// M32 Task 1 fix round 2: the RAW guard-band length for one window, hoisted out of
    /// `forward_and_diff` (where it used to be an inline `GUARD_BAND.min(avail - win)`) so a proof
    /// can call the exact expression production runs instead of re-deriving it. `pub`, pure, no
    /// `dbg_`/`_for_test` name — same posture as `band_not_covered` just above, which shrinks
    /// this value; this is the value it shrinks (`band_not_covered`'s own `band` parameter is this
    /// function's result).
    ///
    /// Panics on `avail < win`, exactly as the un-hoisted `avail - win` did: a window can never
    /// exceed what `host_span` reported as available, so that underflow is a real invariant break,
    /// not a condition to swallow. A hoist must move production's semantics, not soften them —
    /// callers that want a forgiving comparison (e.g. a test sweeping hypothetical `avail`s) should
    /// clamp or filter before calling this, not have it silently absorb the case here.
    pub fn band_len(avail: usize, win: usize) -> usize { GUARD_BAND.min(avail - win) }

    /// Test seam (M28). Shrinks the diff-window cap so a syscall the `dest_buffer` table does not
    /// know can be made to overrun its window on purpose. **Production never calls this.**
    ///
    /// Shrinking the cap does NOT weaken a `dest_buffer` widening — `diff_window` takes the MAX of
    /// this base and the table's length, so a known length still widens past a small cap. That is
    /// exactly why the positive control uses `fstat` (absent from the table) rather than `read`.
    pub fn set_window_cap_for_test(&mut self, cap: usize) { self.window_cap = cap; }

    /// Test seam (M30): `host_span` is private, and the false-negative reproduction needs the same
    /// host pointer and `avail` the diff loop computes. `&self`, pure delegation, no production
    /// caller — the same posture as `diff_window_for_test`.
    pub fn host_span_for_test(&self, ipa: u64) -> Option<(*mut u8, usize)> { self.host_span(ipa) }

    /// M30: how many times the canary was found disturbed. Test-only instrumentation — never
    /// recorded, never read by production code, so it cannot reach the trace.
    ///
    /// **Post-flip this returns 0 in any run that survives to read it**, because a disturbance on a
    /// filled band now panics in the same loop iteration that increments. Its remaining job is
    /// therefore the negative: a test asserts the count did NOT move, which says "no disturbance was
    /// manufactured" in its own words instead of leaving the reader to infer it from nothing having
    /// panicked. `a_duplicated_pointer_argument_does_not_manufacture_a_disturbance` is that test.
    /// During Phase A it also served as the in-process channel, paired with the gated stderr line as
    /// the cross-process one — M29 was defeated a layer downstream of a correct instrument, so each
    /// channel was given its own positive control.
    pub fn canary_disturbances_for_test(&self) -> u64 { self.canary_disturbances }

    /// Test seam (M28). Reads `len` bytes of guest memory at `ipa`, for tests that must observe
    /// memory independently of `forward_and_diff`'s own capture, so the capture can be checked
    /// against the memory rather than against itself — M28's failing-syscall measurement, and
    /// M35's proof that the capture now sees what that measurement missed. Production never calls
    /// this.
    pub fn read_bytes_for_test(&self, ipa: u64, len: usize) -> Vec<u8> {
        let (hp, avail) = self.host_span(ipa).expect("read_bytes_for_test: ipa not mapped");
        unsafe { std::slice::from_raw_parts(hp, len.min(avail)) }.to_vec()
    }

    /// Test-only view of `diff_window`, which is private because nothing outside the diff needs to
    /// choose a window. Exposed so the M29 table additions can be proven to widen the window
    /// without building a guest per syscall — the widening is a pure function of
    /// `retrace_arch::dest_buffer` and the arguments.
    pub fn diff_window_for_test(&self, num: u64, i: usize, avail: usize, args: &[u64; 8]) -> usize {
        self.diff_window(num, i, avail, args)
    }

    /// The destination length `num` will fill at argument `i`, if the table knows it.
    ///
    /// Takes `args` as a parameter and stores nothing: `Box_` gets no new field for this. Reads
    /// guest memory for the `DerefU64` shape, which is the only reason it needs `&self`.
    fn dest_len_bytes(&self, num: u64, i: usize, args: &[u64; 8]) -> Option<usize> {
        match retrace_arch::dest_buffer_for(num, args) {
            Some((di, len)) if di == i => Some(match len {
                retrace_arch::DestLen::Reg(n) => args[n] as usize,
                // `*(size_t*)args[n]` — sysctl's oldlenp.
                retrace_arch::DestLen::DerefU64(n) => self.oldlen_at(args[n]),
            }),
            _ => None,
        }
    }

    /// M51 §3h: sysctl's `*oldlenp`, for sizing the diff window. A pointer the program could not read
    /// natively (NULL, below the first page, unmapped) has no length to size by: 0, and the kernel
    /// answers the call itself. `prepare_forward_pointers` has already refused an `oldlenp` it
    /// could name with EFAULT (t0 M6: native hangs on one, `sysctl(3)` documents EFAULT), so a pointer
    /// that reaches here is one the kernel is left to judge.
    fn oldlen_at(&self, p: u64) -> usize {
        self.read_va_checked(p, 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()) as usize)
    }

    /// How many bytes of the region behind `args[i]` to snapshot for the pre/post memory diff.
    ///
    /// `PTR_WINDOW_CAP` is a heuristic and has been since M1: most pointer args name a struct whose
    /// size the box does not know. Where `dest_buffer` DOES know the length, widen to cover it;
    /// everything else keeps the 64 KiB heuristic, because widening unconditionally costs a
    /// pre-image copy on every pointer operand of every syscall (M8 measured that per-syscall diff
    /// time is not free). Never exceeds `avail`.
    fn diff_window(&self, num: u64, i: usize, avail: usize, args: &[u64; 8]) -> usize {
        let base = avail.min(self.window_cap);
        match self.dest_len_bytes(num, i, args) {
            Some(len) => base.max(Self::clamp_count(avail, len)),
            None => base,
        }
    }

    /// Rewrite every guest fd operand of `num` in `args` to its host fd, in place.
    ///
    /// `translate_fds` has two callers, `forward_and_diff` (M33's one loud site, where it is the
    /// first statement of the forwarding path) and, since M53, `guest_iovec`, which forwards the
    /// translated prefix of an iovec call itself. (Since M37 the function's
    /// literal first statement is the `SYS_DUP2` short-circuit into `guest_dup2`, which forwards
    /// nothing and consults no view; `dup2` has a row regardless. M38 adds the `F_DUPFD`
    /// short-circuit into `guest_fcntl_dupfd` beside it, on the same terms.) `guest_mmap_file` never calls it: file-backed
    /// mmap is special-cased upstream in retrace-core and never reaches `forward_and_diff`, so it
    /// translates its own fd via `self.fds.host` directly. That path does not pass through
    /// `forwarded_shape` either, which is harmless because `mmap` (197) has a row and the mmap arm
    /// is upstream of the generic forward — the row exists, it is simply never consulted there.
    ///
    /// `Err(EBADF)` means the guest named an fd it does not have open. The caller forwards NOTHING —
    /// the whole point is that the number may be a live descriptor of retrace's own.
    pub fn translate_fds(&self, num: u64, args: &mut [u64; 8]) -> Result<(), u64> {
        // M33: a syscall with no arg_kinds row cannot be forwarded. This is the first statement
        // of forward_and_diff's forwarding path (M37's `SYS_DUP2` and M38's `F_DUPFD`
        // short-circuits precede it and forward nothing), so the panic sits upstream of every
        // other view consulted there (diff_window's dest_buffer, the canary decision,
        // bind_returned_fd, the dup bind).
        // M38: `shape_of` is `forwarded_shape` plus the fcntl/ioctl per-command refinement, and
        // is exactly as loud on an unenumerated number.
        for i in retrace_arch::shape_of(num, &*args).fd_operands() {
            // A C `int` argument arrives in w0 and the upper half of x0 is whatever the caller left there
            // (Rust packs a pair of fds into one register and leaves the other in it), so only the low
            // 32 bits are the descriptor, as the kernel reads it.
            let v = args[i] as u32 as u64;
            // AT_FDCWD (-2) and friends are sentinels, not descriptors. `int fd` arrives in w0,
            // so the sentinel is 0xffff_fffe in x0, not the sign-extended form — the low 32 bits
            // are what carry the sign (M33 Ruling 10, fixed M38). A real descriptor never has
            // bit 31 set.
            if (v as i32) < 0 { continue; }
            match self.fds.host(v) {
                Some(h) => args[i] = h as u64,
                // Console fds 0/1/2 DO have a host mapping (identity, `FdTable::new`); `None`
                // here means a guest fd never opened or already closed. The write/close mirroring
                // retrace-core does for the console happens upstream and is a separate mechanism.
                None => return Err(EBADF),
            }
        }
        Ok(())
    }

    /// Bind an `allocates_fd` syscall's host return value to a fresh guest slot, returning the
    /// GUEST fd — the number that goes into the trace and back to the guest.
    pub fn bind_returned_fd(&mut self, num: u64, host_ret: u64) -> u64 {
        debug_assert!(retrace_arch::allocates_fd(num), "syscall {num} does not return an fd");
        let gfd = self.fds.alloc();
        self.fds.bind(gfd, host_ret as i32);
        gfd
    }

    /// M38: bind `pipe`'s two host ends to two fresh guest slots, READ end first — the order xnu
    /// fills `retval[0]`/`retval[1]`, so the guest's numbers come out as they would natively.
    /// Returns the guest `(read, write)` pair; the write end is what `set_ret1` hands the guest.
    /// Replay mirrors this with two `alloc()`s on its own table and compares.
    pub fn bind_returned_pair(&mut self, host_r: i32, host_w: i32) -> (u64, u64) {
        let g_r = self.fds.alloc(); self.fds.bind(g_r, host_r);
        let g_w = self.fds.alloc(); self.fds.bind(g_w, host_w);
        (g_r, g_w)
    }

    pub fn fds(&self) -> &FdTable { &self.fds }
    pub fn fds_mut(&mut self) -> &mut FdTable { &mut self.fds }

    /// M37: the ONE console-write predicate, shared by record's mirror arm, replay's mirror and
    /// the trace-log echo. A write to any slot the table marks `Console(1|2)` — fd 1/2 themselves
    /// until the guest `dup2`s over them or closes them, and every alias `dup2` or `dup` created
    /// (the latter since the M37 fix wave) — is mirrored and faked.
    ///
    /// M51 §3e: it also says WHICH console, from the slot's kind, so a `dup2(2, 1)` write goes to
    /// stderr as it does natively. Record's console arm and replay's mirror both route through this
    /// one call (symmetry rule 1).
    pub fn console_write_stream(&self, num: u64, gfd: u64) -> Option<Stream> {
        if !retrace_arch::is_write_syscall(num) { return None; }
        match self.fds.console_of(gfd) {
            Some(1) => Some(Stream::Stdout),
            Some(2) => Some(Stream::Stderr),
            _ => None,
        }
    }

    /// `console_write_stream`'s yes or no, for the callers that need only that.
    pub fn is_console_write(&self, num: u64, gfd: u64) -> bool { self.console_write_stream(num, gfd).is_some() }
    /// M37: a close of an IDENTITY console slot — 0/1/2 while its slot is still `Console(n)` at
    /// index n AND its host mapping is still retrace's own descriptor n — has its host half faked
    /// (M9: that host descriptor is retrace's own) and its slot retired by record's arm.
    /// Everything else closes through the generic path on both sides: a displaced console slot
    /// (`Open` at 1 after `dup2(f, 1)`), an ALIAS (`Console(1)` at 17 after `dup2(1, 17)`) and a
    /// RE-ALIASED identity slot (`Console(1)` at 1 again after `dup2(17, 1)`, or after the shell's
    /// `dup2(saved, 1)`) alike, because each one's host mapping is a `dup` or a guest-opened
    /// descriptor, never retrace's 0/1/2 — so forwarding the close cannot touch retrace's console,
    /// and faking it would leak the host dup and leave the slot open forever (review I2; spec
    /// §3a's worked example, `close(16)` after `dup2(0, 16)` goes the generic way). The host
    /// conjunct is what excludes the re-aliased slot (final review M3): the kind alone cannot tell
    /// it from a fresh table. Record-only by construction — this predicate is consulted only by
    /// `record_box`'s arm, and replay's close mirror is unconditional — so reading the record-only
    /// host half here is sound.
    pub fn is_console_close(&self, num: u64, gfd: u64) -> bool {
        retrace_arch::is_close_syscall(num) && gfd < 3
            && self.fds.console_of(gfd) == Some(gfd as u8) && self.fds.host(gfd) == Some(gfd as i32)
    }
    pub fn sigtable(&self) -> &SigTable { &self.sigtable }
    pub fn sigtable_mut(&mut self) -> &mut SigTable { &mut self.sigtable }

    /// `map_with_linking_np`'s fd lives INSIDE guest memory, not in a register: x0 points at a
    /// `struct mwl_region[]` (x1 = count) whose first field is `mwlr_fd`. No operand index can name
    /// it, so `fd_operands` returns nothing for 550 and this handles it instead.
    ///
    /// The array is `const` — the kernel reads it and never writes it — so translation copies the
    /// regions into a HOST-side buffer and points the forwarded x0 at that copy. Guest memory is
    /// never mutated, which is what keeps a host fd from leaking into the trace as recorded data.
    /// Returns the buffer (kept alive across the syscall by the caller) or `Err(EBADF)`.
    fn translate_mwl_regions(&self, args: &[u64; 8]) -> Result<Vec<u8>, u64> {
        let count = args[1].min(retrace_arch::MWL_MAX_REGION_COUNT);
        let stride = retrace_arch::MWL_REGION_STRIDE;
        // M51 §3h (t0 M6, Ruling T0-e): natively a plain process's every call answers EINVAL and the
        // array is never examined, so a pointer the program could not read is EINVAL, not EFAULT.
        let mut buf = self.read_va_checked(args[0], count as usize * stride).ok_or(retrace_arch::EINVAL)?;
        for r in 0..count as usize {
            let off = r * stride;
            let gfd = i32::from_le_bytes(buf[off..off + 4].try_into().unwrap());
            if gfd < 0 { continue; }
            let h = self.fds.host(gfd as u64).ok_or(EBADF)?;
            buf[off..off + 4].copy_from_slice(&h.to_le_bytes());
        }
        Ok(buf)
    }

    /// Forward one guest syscall to the host kernel and capture what it wrote into guest memory.
    ///
    /// **M10 makes this the whole fd contract, deliberately.** It takes GUEST descriptors, and the
    /// `(ret, ret1, err, writes)` it returns already carries a GUEST descriptor when the syscall
    /// produced one — or a GUEST pair in `(ret, ret1)` for `pipe` (M38; `ret1` is `0` for every
    /// other row). Translation-in and binding-out used to live on opposite sides of a crate
    /// boundary (translation here, binding in retrace-core's dispatch), which meant every other
    /// caller had to remember the second half — and `memdiff`'s mini record loop did not, so its
    /// guest's `open` returned an unbound host fd and its `read` came back EBADF. One function owns
    /// both halves now; a caller cannot hold it wrong.
    pub fn forward_and_diff(&mut self, num: u64, args: [u64;8]) -> (u64, u64, bool, Vec<Region>) {
        // M37: dup2 names its own target slot; it is a TABLE operation with a host `dup` behind
        // it, never a forwarded dup2 — `dup2(h, fd2)` on the host would overwrite retrace's own
        // descriptor `fd2`. Kept inside this function so it still owns both halves of the fd
        // contract (M10). Replay mirrors the table half in `ReplaySession::advance`.
        if num == retrace_arch::SYS_DUP2 { return self.guest_dup2(args); }
        // M38: F_DUPFD names a GUEST minimum; like dup2 it is a table operation with a host `dup`
        // behind it (never a host F_DUPFD, whose minimum would be a host number).
        if retrace_arch::is_fcntl_dupfd(num, &args) { return self.guest_fcntl_dupfd(args); }
        // The guest's own view of the operands, kept for the fd bookkeeping below: `args` is about
        // to be rewritten to host descriptors, and `close` must retire the GUEST slot.
        let gargs = args;
        // M10: translate guest fds to host fds BEFORE anything else. A guest fd that reaches the
        // host kernel untranslated acts on RETRACE's descriptor of that number.
        let mut args = args;
        if let Err(e) = self.translate_fds(num, &mut args) {
            return (e, 0, true, Vec::new());
        }
        // map_with_linking_np: fd inside a guest struct; forward a translated host-side copy.
        let mwl = if num == retrace_arch::SYS_MAP_WITH_LINKING_NP {
            match self.translate_mwl_regions(&args) {
                Ok(b) => Some(b),
                Err(e) => return (e, 0, true, Vec::new()),
            }
        } else { None };
        let mut windows: Vec<Window> = Vec::new();
        let mut hargs = [0i64; 8];
        // M37: a register the row marks `Scalar` carries a NUMBER — a pid, an offset, a flag word —
        // and is forwarded verbatim. Probing it was M34 §4b: a scalar that happened to equal a
        // mapped IPA (the recorder's own pid, on ~82 % of the pid space once the guest's
        // os_alloc_once slab lands at 0x10000 — M36) reached the host kernel as a host pointer, and
        // every self-pid csops/proc_info answered ESRCH. Only `Scalar` skips: positions past the
        // row's arity keep the probe (M30's stale-register band measurement rests on it) and every
        // memory kind needs it. The audit that licenses this is in
        // docs/sweep-evidence/2026-09-13-m37/README.md. M38: the fcntl/ioctl third argument
        // follows its command (`shape_of`), so an `int` argument is no longer probed under `Ptr`.
        let shape = retrace_arch::shape_of(num, &args);
        for i in 0..8 {
            if shape.args.get(i) == Some(&retrace_arch::ArgKind::Scalar) {
                hargs[i] = args[i] as i64;
                continue;
            }
            match self.host_span(args[i]) {
                Some((hp, avail)) => {
                    // M26: not a flat cap. For a buffer-filling syscall the destination window
                    // must cover what the clamp below will let the kernel write, or the tail is
                    // written to guest memory and captured nowhere. See `diff_window`.
                    let win = self.diff_window(num, i, avail, &args);
                    let pre = unsafe { std::slice::from_raw_parts(hp, win) }.to_vec();
                    // M27: when the window is CAPPED there is backing beyond what the diff will
                    // look at, and a kernel write reaching into it would be captured nowhere.
                    // Snapshot a band immediately past the window so an overrun is provable rather
                    // than inferred. Bounded by `avail`, so this never reads past the backing.
                    let band = Self::band_len(avail, win);
                    let pre_band = unsafe { std::slice::from_raw_parts(hp.add(win), band) }.to_vec();
                    windows.push((args[i], win, pre, pre_band, 0));
                    hargs[i] = hp as i64;
                }
                None => hargs[i] = args[i] as i64,
            }
        }
        // M30: the band shrink moves here, BEFORE the syscall, because Task 4 writes a canary into
        // the band. A canary in the raw band could land inside another argument's window, and
        // restoring it afterwards would erase a genuine kernel write from the recording. Shrinking
        // first confines every canary to bytes no window inspects.
        //
        // Each entry's own span ends exactly where its band begins, so passing the whole list
        // (including self) is correct — see `band_not_covered`.
        let spans: Vec<(u64, usize)> =
            windows.iter().map(|(ipa, len, _, _, _)| (*ipa, *len)).collect();
        for w in windows.iter_mut() {
            let (ipa, len, _, pre_band, band) = w;
            *band = Self::band_not_covered(*ipa, *len, pre_band.len(), &spans);
        }
        // M30: give the band a signal it can lose. `overran_window` can only report a CHANGE, so it
        // is blind whenever the kernel writes bytes identical to those already there — zeros over
        // zeros, which `the_same_fixture_and_cap_that_fooled_the_old_comparison_now_aborts`
        // reproduces on a real `fstat`. A pattern we placed ourselves is destroyed by any kernel
        // write, matching or not.
        //
        // Sound because the guest vCPU is halted across `host_svc` and `clippy.toml` bans recorder
        // threads, so nothing but the kernel can touch these bytes in the interval; they are
        // restored in the post-syscall loop before the vCPU resumes, so no guest can observe them
        // and nothing reaches the trace. Never gated behind a measurement flag: Phase A had to
        // measure the path production actually takes, and gating the fill would have measured a
        // path nothing runs — the dead-channel trap M29 hit twice. (The `fill_canary` exception
        // below is a CORRECTNESS gate, not a measurement one.)
        //
        // The fill uses the SHRUNK band, so a canary can never land inside another argument's
        // window, where restoring it afterwards would erase a genuine kernel write from the
        // recording. That is the whole reason Task 3 moved the shrink above this point.
        //
        // **Not filled for a syscall the kernel READS through** — see `reads_guest_buffer`, and the
        // reproduction it documents. The canary is invisible to the guest but not to the kernel:
        // when the kernel reads past a diff window it consumes these bytes as data, corrupting the
        // guest's output while record and replay stay bit-identical. The decision is per-SYSCALL
        // and covers all eight registers, because the reproduction's corrupting entry was a stale
        // register that was not an argument at all.
        //
        // Restored on every `return` path — both of `forward_and_diff`'s two `return`s (the
        // `translate_fds` and `translate_mwl_regions` EBADF arms) sit ABOVE this fill, so neither
        // can leak. NOT restored on unwind: four panic sites lie between here and the restore pass
        // (`read_u64`, the M29 `deref_len_fits` assert, `host_span(..).unwrap()`, and the M27
        // overrun assert). That is deliberate rather than overlooked — a panicking recorder produces
        // no usable trace, and a `#[should_panic]` test drops the whole `Box_` — but do not read the
        // guarantee as wider than it is.
        let fill_canary = !retrace_arch::reads_guest_buffer(num);
        if fill_canary {
            for (ipa, len, _, _, band) in windows.iter() {
                let (hp, avail_now) =
                    self.host_span(*ipa).expect("the pre-pass above established this mapping");
                // Re-clamped against `avail_now` exactly as the check loop and the restore pass do.
                // Inert today for the reason documented at the check loop, and `*band` is provably
                // `<= avail - len` already; the symmetry is the point, so a future edit that makes
                // this function mutate backings meets one rule at all three sites rather than two.
                let band = (*band).min(avail_now.saturating_sub(*len));
                let base = *ipa + *len as u64;
                for k in 0..band {
                    unsafe { *hp.add(*len + k) = Self::canary_byte(base + k as u64) };
                }
            }
        }
        // Debt #1: for the `Reg` shape (read/pread/pread_nocancel) the destination's length is a
        // register; cap it at that buffer's backing so the host kernel can never write past it. The
        // length is a COUNT, never a pointer, so the clamp reads the GUEST's count from `args[li]`
        // rather than `hargs[li]`. (Until M37 that choice was also the only thing that stopped a
        // probed count from reaching the kernel as a host pointer — dyld's pread count 0x4000 is
        // the trampoline IPA; every `Dest(Reg(n))` length position is `Scalar` and the loop above
        // never probes one now, so that hazard is history and the clamp is all this is.)
        //
        // M10: `read_nocancel` (396) belongs here too and was missing — the same plain-vs-_nocancel
        // trap as M9's console bug, in the clamp rather than in a predicate. `jq` reads through 396
        // and never through 3, so before M10 its reads were forwarded UNCLAMPED.
        //
        // A `match` over `DestLen` rather than an `if let` on `Reg` alone: a future third variant
        // fails to compile here unless it is given an explicit arm, so it cannot be silently
        // skipped the way this clamp itself once could have been.
        if let Some((di, dest_len)) = retrace_arch::dest_buffer_for(num, &args) {
            match dest_len {
                // M34 fix wave: this arm had no channel. The `DerefU64` arm below has had
                // `RETRACE_DEREFLEN` since M29, so M29 could state on measurement that its refusal
                // never fired on the corpus; this arm had nothing, so M34 measured every length
                // operand and never `avail`, and inferred from lengths alone that no corpus call
                // was in the regime the clamp changes. Wrong on 76 of 76 dynamic guests: dyld's
                // `proc_info(SET_DYLD_IMAGES)` destination sits 0x3f80 into a shared-cache page
                // whose backing is that one 16 KiB page, so `avail` is 128 against a count of
                // 368 and the clamp rewrites the forwarded length on every dynamic guest. Same
                // shape as `RETRACE_DEREFLEN`: one line per dispatch that reaches this arm with a
                // mapped destination, FIT or not, so a zero-fire result can be told from an arm
                // that never ran (M28's lesson, written out above the `DerefU64` arm). Behaviour
                // with the variable unset is byte-identical.
                retrace_arch::DestLen::Reg(li) => {
                    let count = args[li] as usize;
                    let gated = std::env::var_os("RETRACE_REGCLAMP").is_some();
                    hargs[li] = match self.host_span(args[di]) {
                        Some((_, avail)) => {
                            if gated {
                                if count > avail {
                                    let (bi, bl) = self.backing_of(args[di]).unwrap();
                                    eprintln!("[M34 REGCLAMP] syscall {} count {} avail {} dest {:#x} \
                                               backing [{:#x},{:#x})",
                                        num as i64, count, avail, args[di], bi, bi + bl as u64);
                                } else {
                                    eprintln!("[M34 REGCLAMP-FIT] syscall {} count {} avail {}",
                                        num as i64, count, avail);
                                }
                            }
                            Self::clamp_count(avail, count) as i64
                        }
                        None => count as i64,
                    };
                }
                // M29 Phase A: measure before deciding. `*oldlenp` is an in-out length the kernel
                // also writes back, so clamping it would mean writing into guest memory the guest
                // reads back, turning a call that succeeds natively into ENOMEM — a fidelity change
                // wearing a safety fix's clothes. Whether a refusal is safe to land depends on
                // whether `want > avail` ever actually happens, which nothing had measured.
                //
                // Gated behind its own env var rather than RETRACE_TRACE, which is also the
                // full trap firehose: M28's lesson is that a diagnostic must reach a channel
                // someone can actually read without paying for tracing every dispatched trap.
                //
                // Every non-NULL `oldp` dispatch emits exactly one tagged line — OVERSIZED, FIT,
                // or UNBACKED — never zero. A silent "fits" case makes a zero count ambiguous
                // between "every request measured, none oversized" and "this arm never ran": both
                // print nothing. M28's lesson repeats here — a published count must trace to a
                // channel that could actually have delivered it.
                //
                // That was true when this arm was diagnostic-only. It no longer is: the
                // `assert!(want <= avail, ...)` below now follows an OVERSIZED line immediately, so
                // that line is necessarily the LAST thing the process prints — the assert aborts
                // before a second dispatch can ever be reached. Do not tally OVERSIZED occurrences
                // across a wider corpus expecting more than one; the refusal stops the process at
                // the first. Repeating that mistake here is exactly the M28 failure this comment
                // already invokes.
                //
                // Fix round 1 (Ruling 15): `read_u64(args[n])` must not run on an UNGATED dispatch
                // unless `dest_len_bytes` (called just above, for every dispatch, gate or no gate,
                // to size the diff window) already reads that SAME pointer under that SAME
                // precondition — i.e. only inside the `Some((_, avail))` arm below, where `oldp` is
                // mapped. That precondition predates M29. Reading it there adds no new panic
                // surface. The `None` arm is different: nothing before M29 ever read `oldlenp` when
                // `oldp` was unmapped/NULL, so an UNGATED run must not start now, and even gated,
                // `args[n]` is a DIFFERENT address than `args[di]` whose mapping status this branch
                // has not established — `sysctl(mib, 2, NULL, NULL, &val, sizeof val)` (the standard
                // WRITE-only form: legal, common, both null) leaves it unmapped too, and that must
                // stay a message, not a panic. Reads `read_guest_checked` there instead of the
                // panicking `read_u64`.
                retrace_arch::DestLen::DerefU64(n) => {
                    let gated = std::env::var_os("RETRACE_DEREFLEN").is_some();
                    match self.host_span(args[di]) {
                        Some((_, avail)) => {
                            let want = self.oldlen_at(args[n]);
                            if want > avail {
                                if gated {
                                    let (bi, bl) = self.backing_of(args[di]).unwrap();
                                    eprintln!("[M29 DEREFLEN] syscall {} want {} avail {} dest {:#x} \
                                               backing [{:#x},{:#x})",
                                        num as i64, want, avail, args[di], bi, bi + bl as u64);
                                }
                            } else if gated {
                                // Exists so a zero-OVERSIZED result can be told apart from an
                                // arm that never ran at all: both print nothing without this line.
                                // Nobody needs to read a fitting call's details, only to count that
                                // one happened — so this carries the minimum that makes the count
                                // meaningful (syscall, want, avail), not the backing span.
                                eprintln!("[M29 DEREFLEN-FIT] syscall {} want {} avail {}",
                                    num as i64, want, avail);
                            }
                            // Refuse rather than clamp. Clamping would write into guest memory the
                            // guest reads back, turning a natively-succeeding call into ENOMEM; that
                            // is a fidelity change, not a safety fix. Measured across the Apple
                            // sweep, jq and CPython at M29 (Task 4): 826 dispatches, zero oversized,
                            // so every legitimate call forwards untouched and this only catches the
                            // unmodelled case.
                            // Final-review T6-derefassert: a guest reaches this with a natively-valid
                            // call (the kernel writes at most 44 bytes into an `xsecurity` buffer
                            // whatever size the guest names), so it is a wall, not a panic: retrace
                            // cannot size the diff window for a length that runs past the backing.
                            if !Self::deref_len_fits(want, avail) {
                                retrace_arch::refuse!(Syscalls, "syscall {} was given a length of {want} bytes at {:#x}, but the memory behind that buffer holds only {avail}; retrace cannot size the window it records for the call, and forwarding it could let the host kernel write past the buffer. If the buffer might legitimately continue into an adjacent mapping, re-run with RETRACE_DEREFLEN=1 to print the backing span.", num as i64, args[di]);
                            }
                        }
                        // `host_span` returns `None` for two different reasons that must not be
                        // conflated: `oldp == NULL` is a legal "just tell me the size" sysctl with
                        // nothing to bound (correctly silent below), but a NON-NULL destination
                        // with no backing at all is a pre-existing hazard — the generic argument-
                        // translation loop above leaves an unmapped-looking value untranslated, so
                        // the host kernel would receive a raw guest address. That is not this
                        // task's to fix, but silently folding it into "zero oversized requests"
                        // would misreport the measurement as cleaner than it is, so it gets its own
                        // tag rather than being counted (or silently dropped) as a `want > avail`.
                        None => {
                            if args[di] != 0 && gated {
                                match self.read_guest_checked(args[n], 8) {
                                    Some(b) => {
                                        let want = u64::from_le_bytes(b.try_into().unwrap());
                                        eprintln!("[M29 DEREFLEN-UNBACKED] syscall {} dest {:#x} \
                                                   want {} has NO backing (not NULL) — cannot \
                                                   evaluate against avail",
                                            num as i64, args[di], want);
                                    }
                                    // `oldlenp` itself is unmapped too (the write-only form with a
                                    // non-NULL but unbacked `oldp`, e.g. a guest bug) — nothing to
                                    // read, so say so rather than guessing or panicking.
                                    None => {
                                        eprintln!("[M29 DEREFLEN-UNBACKED] syscall {} dest {:#x} \
                                                   oldlenp {:#x} also unreadable — cannot evaluate \
                                                   against avail",
                                            num as i64, args[di], args[n]);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // M10: forward the TRANSLATED copy of map_with_linking_np's region array, not the guest's
        // (whose mwlr_fd fields still hold guest fds, and must keep holding them).
        if let Some(b) = mwl.as_ref() { hargs[0] = b.as_ptr() as i64; }
        // Forward via a raw `svc #0x80` shim (not `libc::syscall`, which narrows the return
        // toward 32 bits and hides the BSD carry flag). `hargs` is [i64;8] (x0..x7); no more x7
        // padding.
        let mut sa = [0u64; 8];
        for i in 0..8 { sa[i] = hargs[i] as u64; }
        let t0 = host_ticks();
        let (ret, ret1, err) = unsafe { host_svc(num, sa) };
        self.host_clock = self.host_clock.wrapping_add(host_ticks().wrapping_sub(t0));
        // M35 (H2): the capture — and the guard band inside it — runs on the FAILING path too.
        // Until M35 this loop sat under `if !err` on the stated assumption that a failed syscall
        // wrote nothing; M27 narrowed it (`ps`'s 83 sysctls all succeeded), M28 measured one case
        // and found the data buffer untouched, and M35 measured the call: xnu's `sysctl()` writes
        // `*oldlenp` back on ENOMEM (`suulong` after the `error != ENOMEM` pass-through), and the
        // `kern.proc` handlers copy out every record that fits BEFORE returning ENOMEM — 648 bytes
        // of data on a failing call. The M28 fixture recorded cleanly and its replay diverged at
        // `oldlen`. Nothing in this loop depends on `err`: the pre-image and the canary fill were
        // taken before `host_svc` on both paths, the restore below already ran on both, and
        // replay's generic arm has applied `writes` beside `err = true` since M0. What was
        // skipped was the looking. (The bare block is the retired gate's braces, kept so the loop
        // body keeps its history in `blame`.)
        let mut writes = Vec::new();
        {
            for (ipa, len, pre, pre_band, band) in windows.iter() {
                let (ipa, len, band) = (*ipa, *len, *band);
                // Take `avail` rather than discarding it: the guard-band read below is `unsafe` and
                // must stay inside this backing. Nothing between the pre-pass and here mutates
                // `self.backings`, so `avail_now == avail` always and this re-clamp is a no-op
                // today — it is defensive against a FUTURE edit that makes this function mutate
                // backings between the two passes, not against anything reachable now.
                let (hp, avail_now) = self.host_span(ipa).unwrap();
                let band = band.min(avail_now.saturating_sub(len));
                let raw_band = pre_band.len().min(avail_now.saturating_sub(len));
                // M28 Task 2: WARNING ONLY, and Task 3 is the measurement it exists for. R1 says
                // this shrink could suppress far more than expected, which would quietly weaken the
                // detector this milestone is meant to strengthen. Count it across the gate rather
                // than assume it is rare.
                //
                // Gated behind RETRACE_TRACE (same flag as retrace-core's own bring-up diagnostic):
                // unconditional, this was 31 lines of production stderr for one `/bin/ps` recording
                // alone and unbounded for a larger guest, printed only to be counted by a harness
                // that pipes the recorder's stderr and so can never see it — see the reproduction
                // note in docs/status-log.md.
                //
                // M29 adds RETRACE_BANDSHRINK as a second gate so a test can turn this counter on
                // without also turning on RETRACE_TRACE's per-trap firehose.
                if band < raw_band
                    && (std::env::var_os("RETRACE_TRACE").is_some()
                        || std::env::var_os("RETRACE_BANDSHRINK").is_some())
                {
                    eprintln!("[M28 BANDSHRINK] syscall {} band past ipa {:#x} len {} shrunk {} -> {} \
                               by an overlapping window of the same call",
                        num as i64, ipa, len, raw_band, band);
                }
                let post = unsafe { std::slice::from_raw_parts(hp, len) };
                let base = ipa + len as u64;
                let post_band = unsafe { std::slice::from_raw_parts(hp.add(len), band) };
                // M30 Phase B: the NEW detector, now fail-loud. It shipped in Phase A as
                // count-and-report and measured ZERO disturbed band entries everywhere the
                // measurement was taken — the 54-guest Apple sweep, and the dynamic guests driven
                // through the CLI (`/bin/ps`, `jq`, the real CPython interpreter). Each of the
                // three channels that can carry this signal (in-process, CLI, sweep) was given its
                // own positive control on its own path FIRST, because a zero out of a channel that
                // could not have carried a nonzero is worth nothing — the M29 lesson this milestone
                // was not allowed to repeat. The flip below is that measurement's conclusion, not
                // an assumption; landing a panic without it is the trap M27's own status log
                // names.
                //
                // The counter and its gated line stay, and stay AHEAD of the assert: a
                // `RETRACE_CANARY` run still names the syscall, band and ipa on the way to the
                // panic, and the counter remains the in-process channel the unit tests read for the
                // NEGATIVE claim (no disturbance where none is due), which a panic cannot make.
                //
                // `fill_canary` gates the QUESTION, not just the fill: an unfilled band holds the
                // guest's own bytes, which are not the canary, so asking `canary_intact` there
                // would report a phantom disturbance on every such call.
                let disturbed = fill_canary && !Self::canary_intact(post_band, base);
                if disturbed {
                    self.canary_disturbances += 1;
                    if std::env::var_os("RETRACE_CANARY").is_some() {
                        eprintln!("[M30 CANARY] syscall {} disturbed the {}-byte band past its \
                                   {}-byte window at ipa {:#x}", num as i64, band, len, ipa);
                    }
                }
                // Fail-loud since M27, in two flavours since M30, and which flavour runs is the
                // whole of this milestone's fix.
                //
                // FILLED — reuse `disturbed`. The band was overwritten with a known,
                // address-derived pattern before the call, so ANY kernel write destroys it whatever
                // bytes it wrote, including zeros over zeros: the case M27's pre/post comparison was
                // 100% blind to and which was measured happening on `/bin/ps`. Reusing `disturbed`
                // rather than recomputing the predicate is deliberate — the counter, the gated line
                // and this assert must be three views of ONE decision, never two that can drift.
                //
                // UNFILLED — M27, bit for bit. The `reads_guest_buffer` family gets no fill,
                // because a canary in a buffer the kernel READS is consumed as data and corrupts
                // the guest's own output; with nothing filled, "did these bytes change?" is again
                // the only question that means anything. Fix round 2 is what forced these two apart:
                // a canary-shaped question asked of a band that was never filled is STRICTLY WEAKER
                // than M27, on precisely the family the fill was withdrawn from to protect. With the
                // branch, that family keeps exactly the protection it had before this milestone —
                // no more and no less.
                //
                // Honest residual, on the FILLED branch only: a kernel byte that happens to equal
                // `canary_byte` at its own offset is missed (1/256 per byte, and the kernel would
                // have to hit it on every byte it wrote to stay invisible). That is inherent to any
                // canary and is the price of closing a detector otherwise blind to a whole class.
                //
                // And the SCOPE of that new strength, so this assert is not read as covering the
                // whole of `forward_and_diff`: the `reads_guest_buffer` family is excluded by
                // construction — `write`/`pwrite`/`writev`, the `send*` family, `sendfile`, `msync`
                // and `mach_msg2_trap`, which carries the five MIG ids `machmsg.rs` forwards
                // (`host_info`, `host_get_clock_service`, `semaphore_create`, `task_info`,
                // `host_get_special_port`). Those keep M27 exactly and gain nothing here.
                let overran = if fill_canary {
                    disturbed
                } else {
                    Self::overran_window(&pre_band[..band], post_band)
                };
                assert!(!overran,
                    "syscall {} wrote into the {}-byte guard band past its {}-byte diff window at \
                     ipa {:#x}. {} The band already excludes every byte any OTHER window of this \
                     same call inspects (see `band_not_covered`), so this IS proof of a kernel \
                     write past everything this call's diff inspected — not a maybe. Add this \
                     syscall's destination buffer to retrace_arch::dest_buffer with the argument \
                     its length lives in; if that length is not knowable, measure it before \
                     guessing.",
                    num as i64, band, len, ipa,
                    if fill_canary {
                        "The band was filled with a known pattern before the call and checked \
                         after, so this holds whatever bytes the kernel wrote — including zeros \
                         over zeros, which the pre/post comparison this replaced could not see."
                    } else {
                        "The kernel READS through this syscall's pointer arguments (see \
                         `reads_guest_buffer`), so this band was NOT canary-filled and the detector \
                         here is M27's pre/post comparison: these bytes changed across the call, \
                         and nothing but the kernel could have changed them."
                    });
                // M52 fast-follow: the span the call changed, never the whole window (`changed_span`).
                if let Some(span) = Self::changed_span(pre, post) {
                    writes.push(Region { ipa: ipa + span.start as u64, bytes: post[span].to_vec() });
                }
            }
        }
        // M30: restore the canary bytes — a SEPARATE pass, after every band above has been checked,
        // so it runs after the capture on both paths. Two things force this shape, and both
        // were measured on a `jq` recording rather than reasoned about:
        //
        // 1. **After all checks, never interleaved.** Two arguments of one call can hold the SAME
        //    value (`open`'s x0 and a stale x3; `stat64`'s x0 and x2 — both seen on jq), which puts
        //    two entries with the same `ipa`, `len` and band into `windows`. `band_not_covered`
        //    deliberately does not let an entry suppress its own band, so it does not suppress a
        //    DUPLICATE's either, and both entries check the same bytes. Restoring inside the loop
        //    made the first entry erase the canary the second was about to check, reporting a
        //    disturbance no kernel caused — 2 of them on one jq run. A pass that runs after every
        //    check makes the result independent of entry order.
        // 2. **On the error path too.** The fill is unconditional, so the restore must be: a band
        //    the kernel did not touch still holds the canary retrace itself wrote, and leaving it
        //    there would hand the guest bytes no kernel ever produced, on the ordinary path every
        //    EINTR/ENOENT/EAGAIN takes. Measured: 36 error-path restores in that same jq recording,
        //    so this is load-bearing, not defensive. Since M35 the band is also CHECKED on that
        //    path before it is restored, because a failing syscall can write (the capture loop
        //    above says where that was measured).
        //
        // Only `band` bytes are restored — exactly what was filled. The window [0,len) and the band
        // [len,len+band) are disjoint, so neither the fill nor this restore can touch the window
        // post-image captured above.
        // 3. **Only when something was filled.** An unfilled band holds the guest's own bytes
        //    already, and for a `reads_guest_buffer` call this write would land in a buffer the
        //    kernel has just read — writing the same bytes back, but into memory this code has no
        //    business touching on that path at all.
        if fill_canary {
            for (ipa, len, _pre, pre_band, band) in windows.iter() {
                let (hp, avail_now) = self.host_span(*ipa).unwrap();
                let band = (*band).min(avail_now.saturating_sub(*len));
                unsafe { std::ptr::copy_nonoverlapping(pre_band.as_ptr(), hp.add(*len), band) };
            }
        }
        // M10 fd bookkeeping — the other half of the contract, deliberately here rather than in the
        // caller (see this function's doc comment).
        //
        // An fd-producing syscall returned a HOST descriptor: bind it to a guest slot and hand back
        // the GUEST number, so what reaches both the guest and the trace is a function of the
        // guest's own open/close sequence rather than of how many files retrace holds open.
        //
        // `dup` is the exception (M37 fix wave, final review C1): its new slot must carry the
        // SOURCE slot's kind, so a `dup(1)` is a console alias the M9 mirror catches, exactly as
        // a `dup2(1, n)` is. `FdTable::dup` is the table half; replay's fd mirror calls the same
        // method with the same argument. The host `dup` itself was forwarded above like any other
        // fd-producing call — `dup(h)` on the host returns a fresh descriptor and touches none of
        // retrace's own — so only the binding differs.
        let (ret, ret1) = if !err && retrace_arch::allocates_fd(num) {
            let g = if num == retrace_arch::SYS_DUP {
                // `translate_fds` already answered EBADF for a source with no host mapping, and on
                // record a slot has a host mapping iff it is open, so the table cannot refuse here.
                let g = self.fds.dup(gargs[0])
                    .unwrap_or_else(|e| panic!("dup({}) forwarded to the host but the table says errno {e}: \
                        host mapping and slot kind have drifted apart", gargs[0]));
                self.fds.bind(g, ret as i32);
                g
            } else {
                self.bind_returned_fd(num, ret)
            };
            (g, 0)
        } else if !err && retrace_arch::returns_fd_pair(num) {
            // M38: pipe. Both host ends are bound, so a guest `close` of either retires it through
            // the ordinary path — before M38 both leaked in the recorder and the write end never
            // reached the guest at all (`Ret::FdPair`'s doc).
            self.bind_returned_pair(ret as i32, ret1 as i32)
        } else if let Some(si) = retrace_arch::returns_fd_pair_out(num).filter(|_| !err) {
            // M55: socketpair. The forward wrote two HOST descriptors through `sv`. Read them, bind both to
            // guest slots (`sv[0]` first, as `pipe`'s read end is), write the GUEST numbers back and make
            // that the call's recorded write, so the trace holds guest numbers only and replay compares
            // its own two `alloc()`s with it. Only AF_UNIX/SOCK_STREAM/0 is modelled; any other shape that
            // succeeded on the host is closed before the guest sees it and refused (`Syscalls` wall).
            let sv = gargs[si];
            let raw = self.read_guest(sv, 8);
            let h0 = i32::from_le_bytes(raw[..4].try_into().unwrap());
            let h1 = i32::from_le_bytes(raw[4..].try_into().unwrap());
            if (gargs[0], gargs[1], gargs[2]) != (1, 1, 0) {
                // SAFETY: closing the two descriptors the forward just opened for the guest.
                unsafe { libc::close(h0); libc::close(h1); }
                retrace_arch::refuse!(Syscalls, "socketpair of domain {} type {} protocol {} succeeded on the host and is not modelled. \
                                                 syscall 135 args=[{}]", gargs[0], gargs[1], gargs[2], Self::fmt_args(gargs));
            }
            let (g0, g1) = self.bind_returned_pair(h0, h1);
            let mut out = Vec::with_capacity(8);
            out.extend_from_slice(&(g0 as u32).to_le_bytes());
            out.extend_from_slice(&(g1 as u32).to_le_bytes());
            self.write_guest(sv, &out);
            writes.retain(|r| !(r.ipa < sv + 8 && sv < r.ipa + r.bytes.len() as u64));
            writes.push(Region { ipa: sv, bytes: out });
            (ret, 0)
        } else { (ret, 0) };
        // A successful close retires the guest's slot, so a later use of that number is EBADF
        // instead of reaching whatever retrace has open there. An IDENTITY console slot never
        // arrives here — is_console_close fakes its host half upstream in retrace-core (and
        // retires its slot there). A DISPLACED console slot (`Open` at 1 after `dup2(f, 1)`), an
        // ALIAS (`Console(1)` at 17 after `dup2(1, 17)`, or at `dup(1)`'s slot) and a RE-ALIASED
        // identity slot (`Console(1)` at 1 again after `dup2(saved, 1)`) all do (M37), and close
        // for real: each one's host mapping is a `dup`, never retrace's own descriptor.
        if !err && (num == retrace_arch::SYS_CLOSE || num == retrace_arch::SYS_CLOSE_NOCANCEL) {
            self.fds.close(gargs[0]);
        }
        (ret, ret1, err, writes)
    }

    /// M37: `dup2(fd, fd2)` on record — `FdTable::dup2` with a host `dup` of `fd`'s mapping as
    /// the new host mapping for `fd2`. Returns in `forward_and_diff`'s shape; writes nothing.
    ///
    /// `EBADF` when `fd` has no host mapping (never opened, or closed — the table's own answer),
    /// the host's errno when the `dup` itself fails, and otherwise `fd2`. A displaced host mapping
    /// is closed here ONLY when it is > 2: an identity mapping displaced by `dup2(f, 1)` is
    /// retrace's own stdout, and closing it is the M9 defect in a new coat. Self-`dup2` does no
    /// host work at all, matching the table's no-op.
    ///
    /// **The checks here and in `FdTable::dup2` are stated in different orders** (final review
    /// M2): the table checks source, then target range, then self; this function checks source,
    /// then self, and only then makes the host `dup` the table's range check can refuse. The self
    /// case cannot be left to the table, because the table's self no-op returns without storing
    /// `host_fd2`, so a host `dup` made for it would be neither kept nor handed back — a leaked
    /// descriptor per self-`dup2`. The two orders answer identically on every reachable state:
    /// an open `fd` is always inside `[0, DUP2_MAX_FD)`, since `slots` grows only through `alloc`
    /// (one past the highest open slot, bounded by the host's own descriptor limit) and through
    /// `dup2`'s bounded `grow_to`, so `fd == fd2` with `fd` open never reaches the range check
    /// with an out-of-range `fd2`.
    fn guest_dup2(&mut self, args: [u64; 8]) -> (u64, u64, bool, Vec<Region>) {
        let (fd, fd2) = (args[0], args[1]);
        let Some(h) = self.fds.host(fd) else { return (EBADF, 0, true, Vec::new()); };
        // Before the host dup, not after: see the doc comment — the table's self no-op would not
        // keep it.
        if fd == fd2 { return (fd2, 0, false, Vec::new()); }
        let dup = unsafe { libc::dup(h) };
        if dup < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(EBADF as i32) as u64;
            return (e, 0, true, Vec::new());
        }
        match self.fds.dup2(fd, fd2, Some(dup)) {
            Ok((ret, displaced)) => {
                // A displaced identity mapping (<= 2) is retrace's own console; never closed.
                if let Some(d) = displaced { if d > 2 { unsafe { libc::close(d); } } }
                (ret, 0, false, Vec::new())
            }
            Err(e) => { unsafe { libc::close(dup); } (e, 0, true, Vec::new()) }
        }
    }

    /// M38: `fcntl(fd, F_DUPFD | F_DUPFD_CLOEXEC, min)`. The table half is `FdTable::dup_from`
    /// (replay calls it with the same arguments); the host half is a plain `dup(h)`, because a
    /// host `F_DUPFD` would apply the guest's minimum to retrace's own descriptor space. Both
    /// commands share this path. M44 A3 sets close-on-exec on the fresh host dup for the
    /// `F_DUPFD_CLOEXEC` command (exec is still refused, M38 t4, so it can never fire) — its one
    /// observable is a forwarded `F_GETFD`, which now reads the host dup's SET flag, so a guest
    /// doing `F_DUPFD_CLOEXEC` then `F_GETFD` reads 1 as native does. Record-side only, like the
    /// `dup` itself: the recorded `F_GETFD` return carries the bit to replay, which never opens a
    /// host fd for this path (the mirror above touches only the table). The range check is the
    /// table's (`dup_from` answers EINVAL after the source check, xnu's order), so record and
    /// replay refuse identically; the wrapper's only host work is the `dup`, the CLOEXEC `fcntl`,
    /// and the `dup`'s close on `Err`.
    fn guest_fcntl_dupfd(&mut self, args: [u64; 8]) -> (u64, u64, bool, Vec<Region>) {
        let (fd, min) = (args[0], args[2]);
        let Some(h) = self.fds.host(fd) else { return (EBADF, 0, true, Vec::new()); };
        let dup = unsafe { libc::dup(h) };
        if dup < 0 {
            let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(EBADF as i32) as u64;
            return (e, 0, true, Vec::new());
        }
        // M44 A3: F_DUPFD_CLOEXEC's bit, on the host descriptor that stands for the guest's. Its one
        // observable is a forwarded F_GETFD, which reads the host flag: without this the guest read
        // 0 where native reads 1 (owed since M38's final review). Record-side only, like the `dup`
        // itself — the recorded F_GETFD return carries the bit to replay.
        if args[1] == retrace_arch::F_DUPFD_CLOEXEC {
            let r = unsafe { libc::fcntl(dup, libc::F_SETFD, libc::FD_CLOEXEC) };
            assert_eq!(r, 0, "F_SETFD(FD_CLOEXEC) on a fresh host dup failed: {}", std::io::Error::last_os_error());
        }
        match self.fds.dup_from(fd, min) {
            Ok(g) => { self.fds.bind(g, dup); (g, 0, false, Vec::new()) }
            Err(e) => { unsafe { libc::close(dup); } (e, 0, true, Vec::new()) }
        }
    }

    /// Replay-side: apply recorded writes to guest memory, then resume. Never executes a syscall.
    pub fn apply_and_return(&mut self, ret: u64, err: bool, writes: &[Region]) {
        for w in writes {
            self.note_watched_write(w);
            self.write_guest(w.ipa, &w.bytes);
        }
        self.set_x0_err_and_return(ret, err);
    }

    /// Replay's half of `Box_::shared_outside`: the recorded bytes go into guest memory, and a watched range among them
    /// is noted as a kernel write's is. Some text if a region lies where nothing is mapped, which no recording of this
    /// retrace holds.
    pub fn apply_outside(&mut self, writes: &[Region], replaced: &[Vec<u8>]) -> Option<String> {
        if writes.len() != replaced.len() { return Some(format!("it holds {} writes and {} replaced ranges", writes.len(), replaced.len())); }
        for (w, before) in writes.iter().zip(replaced) {
            let (mut at, end) = (w.ipa, w.ipa.saturating_add(w.bytes.len() as u64));
            while at < end { match self.host_span(at) { Some((_, n)) => at += n as u64, None => break } }
            if at < end {
                return Some(format!("its bytes at {:#x} lie where nothing is mapped", w.ipa));
            }
            if before.len() != w.bytes.len() || self.read_guest(w.ipa, w.bytes.len()) != *before {
                return Some(format!("the bytes it replaces at {:#x} are not what replay holds there", w.ipa));
            }
            self.note_watched_write(w);
            self.write_guest(w.ipa, &w.bytes);
        }
        None
    }

    /// M5: does a write from outside the guest's own instructions overlap a watched range? Observation only. An empty
    /// `watch_ranges` (record and plain replay) makes it a no-op.
    fn note_watched_write(&mut self, w: &Region) {
        if self.syscall_watch_hit.is_some() || self.watch_ranges.is_empty() { return; }
        let end = w.ipa + w.bytes.len() as u64;
        // M6: translate the armed VA through the guest's own tables (identity when the MMU is off); an unmapped VA
        // translates to None and cannot match.
        if let Some(&(va, _)) = self.watch_ranges.iter().find(|&&(va, len)| self.va_to_ipa(va).is_some_and(|ipa| w.ipa < ipa + len && ipa < end)) {
            self.syscall_watch_hit = Some((va, w.ipa));
        }
    }

    /// Copy `bytes` into guest memory at `ipa`. The write path `apply_and_return` uses, minus the
    /// syscall return — a delivered signal is not a syscall and must not set `x0`.
    ///
    /// Deliberately does NOT do the M5 watched-range check: `syscall_watch_hit` names the
    /// syscall-write path specifically, and a signal frame is not a guest store. Delivery landing on
    /// a watched range is a separate question from "which syscall wrote here", and conflating them
    /// would make a watchpoint fire with a syscall's provenance for a write no syscall made.
    fn write_guest(&mut self, ipa: u64, bytes: &[u8]) {
        // M51 §3h: a span the program passed may cross from one backing into the next (a struct that
        // straddles two pages), so it is written chunk by chunk. Every chunk is found before any is written.
        let mut chunks = Vec::new();
        let mut done = 0usize;
        while done < bytes.len() {
            let a = ipa + done as u64;
            let (hp, avail) = self.host_span(a).unwrap_or_else(|| panic!("write_guest at ipa {a:#x}, which \
                nothing maps. Every pointer the program passes is checked before it gets here (prepare_forward_pointers, \
                read_va_checked, prepare_reply), so this is retrace's bug, not the program's"));
            let n = avail.min(bytes.len() - done);
            chunks.push((hp, done, n));
            done += n;
        }
        for (hp, off, n) in chunks {
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr().add(off), hp, n); }
        }
    }

    /// Is thread `tid` currently executing on ITS OWN alternate signal stack?
    ///
    /// Same current/non-current discipline as `pthread_of` and `dbg_regs_of`: the running thread's
    /// stack pointer is live in `SP_EL0` and its table entry is stale between switches, so only a
    /// NON-current thread is read from the table. That distinction is load-bearing rather than
    /// stylistic — inside `deliver_signal_to` the current thread's ctx has just been saved, so the
    /// table would be right there, but `on_altstack()` called from anywhere else has had no such save
    /// and reading the table unconditionally would answer from stale state.
    pub fn on_altstack_of(&self, tid: usize) -> bool {
        let sp = if tid == self.threads.current() {
            self.vcpu.get_sys(sysreg::SP_EL0).unwrap()
        } else {
            self.threads.ctx_of(tid).regs.sp_el0
        };
        matches!(self.threads.altstack_of(tid), Some((base, size, _)) if sp >= base && sp < base + size)
    }

    /// Is the RUNNING thread's stack pointer inside its own alternate stack? The `_of` form takes
    /// any tid; this one is the common case. Callers use it to decide whether a further
    /// `SA_ONSTACK` delivery would re-enter a stack the guest is already on, which POSIX says it
    /// must not — see `choose_frame_base`, which is the only real consumer.
    pub fn on_altstack(&self) -> bool { self.on_altstack_of(self.threads.current()) }

    /// M51 §3d (T3-b), after M49's Ruling T3-b: what the fault's signal `sig` does on thread `tid`.
    /// No handler: the process dies of `sig`. A handler whose frame can be pushed
    /// (`frame_pushable`) runs. Otherwise the kernel cannot build the frame and kills the process
    /// (t0 M2): with SIGILL, except for a frame on the main thread's own stack, where it dies of `sig`
    /// (static `native-overflow-small.txt`: a main-stack overflow with a handler exits 139, a child's
    /// 132; `native-badalt.txt`: an unusable alternate stack exits 132 on either thread).
    ///
    /// The frame base is `choose_frame_base`'s, as `deliver_signal_to` computes it, from the live
    /// SP_EL0 for the running thread and the saved one otherwise (`on_altstack_of`'s discipline).
    pub fn fault_action(&self, tid: usize, sig: u64) -> FaultAction {
        let act = self.sigtable.action(sig);
        let Disposition::Handler(handler) = act.disp else { return FaultAction::Crash { sig } };
        let sp = if tid == self.threads.current() {
            self.vcpu.get_sys(sysreg::SP_EL0).unwrap()
        } else {
            self.threads.ctx_of(tid).regs.sp_el0
        };
        let (base, on_alt) = choose_frame_base(sp, act, self.threads.altstack_of(tid), self.on_altstack_of(tid));
        if self.frame_pushable(base) { return FaultAction::Deliver { handler }; }
        // Main is always thread index 0 (the only thread whose frame failure keeps the fault's signal); any other thread, or a fault on
        // the alternate stack, ends in SIGILL.
        FaultAction::Crash { sig: if !on_alt && tid == 0 { sig } else { retrace_arch::SIGILL } }
    }

    /// M51 §3d: can the kernel push a signal frame at `[base, base + FRAME_LEN)`? Each page must
    /// translate at stage 1, be present (backed, or inside a reservation, which the frame's write
    /// commits as a guest store would), and be EL0-writable (`ATTR_DATA`). A `PROT_NONE` page or an
    /// unmapped one is not. With the MMU off there is no leaf, so presence decides. C1: a page the
    /// program made read-only is still `ATTR_DATA` here, so this cannot see it.
    fn frame_pushable(&self, base: u64) -> bool {
        let g = GRANULE as u64;
        let mut page = base & !(g - 1);
        while page < base + FRAME_LEN as u64 {
            let Some((ipa, leaf)) = self.va_leaf(page) else { return false };
            if self.host_span(ipa).is_none() && !self.in_reservation(ipa) { return false; }
            if leaf.is_some_and(|l| !excl::el0_writable(l)) { return false; }
            page += g;
        }
        true
    }

    /// M51 §3d (J1): the syndrome native reports for an EL0 instruction abort. retrace's stage 1
    /// maps every block it has not promoted as `ATTR_DATA` (EL0 read-write, UXN), so a jump to an
    /// address nothing backs is a stage-1 PERMISSION fault here, where natively the page is not mapped
    /// and the fault is a TRANSLATION fault (static `native-traps.txt`, `jump1g`: ESR 0x82000006,
    /// SIGSEGV `SEGV_ACCERR`). When the page is not backed, not reserved and not in the shared-cache
    /// window, and its leaf is `ATTR_DATA`, the IFSC becomes a translation fault at the leaf's level,
    /// in the returned syndrome and in ESR_EL1. Every other syndrome is returned unchanged: a jump
    /// into a backed data page is a permission fault natively too (`jumpheap`, 0x8200000f, SIGBUS).
    /// Below the trace: `run()` and `run_one_for_step()` both call it, on record and replay alike.
    fn native_abort_syndrome(&mut self, esr1: u64, far: u64) -> u64 {
        if (esr1 >> 26) & 0x3f != 0x20 || !(0x0c..=0x0f).contains(&(esr1 & 0x3f)) { return esr1; }
        if (SHARED_REGION_START..self.shared_region_end).contains(&far) { return esr1; }
        let Some((ipa, Some(leaf))) = self.va_leaf(far) else { return esr1 };
        if self.host_span(ipa).is_some() || self.in_reservation(ipa) { return esr1; }
        if !excl::el0_writable(leaf) || leaf & UXN == 0 { return esr1; }
        let level = if leaf & 0x3 == DESC_BLOCK { 2 } else { 3 };
        let esr = (esr1 & !0x3f) | (0x04 + level);
        self.vcpu.set_sys(sysreg::ESR_EL1, esr).unwrap();
        esr
    }

    /// ESR_EL1 as it stands. Test accessor (M64): a stub run must leave it as it found it.
    #[doc(hidden)]
    pub fn esr_el1(&self) -> u64 { self.vcpu.get_sys(sysreg::ESR_EL1).unwrap() }

    /// The saved PSTATE at the current trap (SPSR_EL1) — the sibling of `position()`'s ELR_EL1.
    pub fn spsr(&self) -> u64 { self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap() }

    /// Test/diagnostic accessors for vector and general registers. Present so the M12 delivery
    /// tests can clobber and observe state without a running guest.
    pub fn vcpu_set_x(&mut self, n: u32, v: u64) { self.vcpu.set_reg(reg::x(n), v).unwrap(); }
    pub fn vcpu_get_x(&self, n: u32) -> u64 { self.vcpu.get_reg(reg::x(n)).unwrap() }
    /// Test-only: `reg::FP`/`reg::LR` straight off the vCPU, so a test can pin that they alias X29/X30.
    #[doc(hidden)]
    pub fn dbg_fp_lr(&self) -> (u64, u64) {
        (self.vcpu.get_reg(reg::FP).unwrap(), self.vcpu.get_reg(reg::LR).unwrap())
    }
    pub fn vcpu_set_q(&mut self, n: u32, v: u128) { self.vcpu.set_simd(simd::q(n), v).unwrap(); }
    pub fn vcpu_get_q(&self, n: u32) -> u128 { self.vcpu.get_simd(simd::q(n)).unwrap() }
    /// M14 t5: setters for the sysregs a context switch must move, paired with the existing
    /// getters `position()` (ELR_EL1), `spsr()` (SPSR_EL1), and `tpidrro_el0()` below.
    pub fn set_elr(&mut self, v: u64) { self.vcpu.set_sys(sysreg::ELR_EL1, v).unwrap(); }
    pub fn set_spsr(&mut self, v: u64) { self.vcpu.set_sys(sysreg::SPSR_EL1, v).unwrap(); }
    pub fn set_tpidrro_el0(&mut self, v: u64) { self.vcpu.set_sys(sysreg::TPIDRRO_EL0, v).unwrap(); }
    /// Write raw bytes into guest memory (tests only — the production path is `write_guest`).
    pub fn poke_guest(&mut self, ipa: u64, bytes: &[u8]) { self.write_guest(ipa, bytes) }

    /// `sigreturn(NULL, UC_SET_ALT_STACK | UC_RESET_ALT_STACK, _)`, which libplatform's `longjmp` ends with: xnu flips
    /// the thread's on-altstack flag and returns 0. retrace derives that flag from the stack pointer
    /// (`on_altstack_of`) and `longjmp` has just restored the pointer the saved flag described, so nothing is stored.
    /// Called by BOTH record and replay, and unlike `sigreturn_restore` it DOES return a value.
    pub fn sigreturn_altstack_flag(&mut self) { self.set_x0_err_and_return(0, false); }

    /// The inverse of [`deliver_signal`](Self::deliver_signal): read the mcontext back out of guest
    /// memory and resume the interrupted context. Called by BOTH record and replay.
    ///
    /// Resumes via `reg::PC`/`reg::CPSR`, exactly as `deliver_signal` enters — the vCPU is parked at
    /// the `sigreturn` trap and resumes from those registers. A caller must therefore NOT follow
    /// this with `set_x0_err_and_return`: `sigreturn` does not return a value, and doing so would
    /// overwrite the `x0` just restored from the frame.
    pub fn sigreturn_restore(&mut self, uctx_ipa: u64, token: u64) {
        let expected = sigreturn_token(uctx_ipa);
        if token != expected {
            retrace_arch::refuse!(Signals, "sigreturn token mismatch: got {token:#x}, expected {expected:#x} for uctx {uctx_ipa:#x}. \
             The token is a pure function of the ucontext address, so a mismatch means a corrupted \
             frame or a sigreturn the guest reached without a delivery.");
        }

        let uc = self.read_guest(uctx_ipa, 56);
        let mask = u32::from_le_bytes(uc[4..8].try_into().unwrap());
        let mc_ipa = u64::from_le_bytes(uc[48..56].try_into().unwrap());
        // FW-5: `uc_mcontext` is a pointer the handler can rewrite, so it is read the way the program could
        // reach it. Natively the kernel kills the process for a frame it cannot read; a wall is the honest
        // answer until that is measured.
        let Some(mc) = self.read_va_checked(mc_ipa, 816) else {
            retrace_arch::refuse!(Signals, "sigreturn: the handler's frame names an mcontext at {mc_ipa:#x} the program cannot reach. \
             Natively the kernel kills the process for a frame it cannot read; retrace does not model that yet.");
        };
        let ts = &mc[16..];

        for i in 0..29u32 {
            let o = i as usize * 8;
            self.vcpu.set_reg(reg::x(i), u64::from_le_bytes(ts[o..o + 8].try_into().unwrap())).unwrap();
        }
        self.vcpu.set_reg(reg::FP, u64::from_le_bytes(ts[232..240].try_into().unwrap())).unwrap();
        self.vcpu.set_reg(reg::LR, u64::from_le_bytes(ts[240..248].try_into().unwrap())).unwrap();
        self.vcpu.set_sys(sysreg::SP_EL0, u64::from_le_bytes(ts[248..256].try_into().unwrap())).unwrap();
        let pc = u64::from_le_bytes(ts[256..264].try_into().unwrap());
        let cpsr = u32::from_le_bytes(ts[264..268].try_into().unwrap()) as u64;

        let ns = &mc[288..];
        for i in 0..32u32 {
            let o = i as usize * 16;
            self.vcpu.set_simd(simd::q(i), u128::from_le_bytes(ns[o..o + 16].try_into().unwrap())).unwrap();
        }
        self.vcpu.set_reg(reg::FPSR, u32::from_le_bytes(ns[512..516].try_into().unwrap()) as u64).unwrap();
        self.vcpu.set_reg(reg::FPCR, u32::from_le_bytes(ns[516..520].try_into().unwrap()) as u64).unwrap();

        self.vcpu.set_reg(reg::PC, pc).unwrap();
        self.vcpu.set_reg(reg::CPSR, cpsr & PSTATE_USER_MASK).unwrap();
        // M16: the RETURNING (current) thread's mask — sigreturn always resumes the thread it was
        // called on.
        let cur = self.threads.current();
        self.threads.set_mask_of(cur, retrace_arch::SIG_SETMASK, mask);
    }

    /// Can `tid` receive a signal frame? `Ok(())`, or `Err(diagnostic)` saying why not.
    ///
    /// A `Blocked` thread's ctx is the saved state its blocking syscall must resume through, so
    /// redirecting it overwrites that resume point out from under the syscall waiting on it. An
    /// `Exited` thread's ctx is a dead entry with nothing left to resume.
    ///
    /// Fast-follow: split out of `deliver_signal_to` for the same reason as `try_thread_of_port`.
    /// Record wants the panic — a target that cannot run means retrace's model is wrong. Replay
    /// wants a named `Divergence`, because there the same condition is the signature of a schedule
    /// divergence. One definition and two callers, so the two sides cannot drift on what
    /// "deliverable" means; `deliver_signal_to` itself still calls this and still panics, so its
    /// behaviour and its message are unchanged.
    pub fn check_deliverable(&self, tid: usize) -> Result<(), String> {
        match self.threads.state_of(tid) {
            thread::ThreadState::Runnable => Ok(()),
            thread::ThreadState::Blocked(reason) => Err(format!(
                "thread {tid} is Blocked({reason:?}), not Runnable; deliver_signal_to would \
                 overwrite the saved context its blocking syscall must resume through. Wake or \
                 skip it instead of redirecting a thread that cannot run yet.")),
            thread::ThreadState::Exited(code) => Err(format!(
                "thread {tid} has Exited({code}), not Runnable; it has no saved context left to \
                 resume into a handler. deliver_signal_to must not target a dead thread.")),
        }
    }

    /// M17: fail loud if the guest is exiting with a signal pended on a thread that can never take
    /// it. Pend-until-wake delivers a pended signal at the wake that makes its thread runnable — so
    /// a thread still `Blocked` at exit, holding a signal its mask does not block, never got it.
    ///
    /// This is the semantic gap between pend-until-wake and POSIX, which would interrupt the wait.
    /// Named rather than hidden: exiting 0 while swallowing a signal makes record and replay agree
    /// with each other and both be wrong, which is the one failure a determinism oracle cannot see.
    ///
    /// Clean-exit path only. A guest that is already crashing must be diagnosed by its crash, not
    /// by a secondary guard firing on top of it.
    pub fn assert_no_stranded_signals(&self) {
        for tid in 0..self.threads.len() {
            if !matches!(self.threads.state_of(tid), thread::ThreadState::Blocked(_)) { continue; }
            if let Some(sig) = self.threads.peek_deliverable(tid) {
                retrace_arch::refuse!(Signals, "thread {tid} is exiting still Blocked with pending signal {sig}, which it \
                        can therefore never take: a pended signal is delivered at the wake, and \
                        this thread was never woken. Either the guest deadlocked, or the signal \
                        needs the wait to be interrupted (EINTR) rather than deferred, which is \
                        not modelled. State: {:?}", self.threads.state_of(tid));
            }
        }
    }

    /// M17: should a raise targeting `tid` PEND rather than deliver?
    ///
    /// Two reasons, and they are independent. The mask reason is M16's and unchanged. The state
    /// reason is M17's: a BLOCKED target cannot be redirected into a handler yet — its saved
    /// context is the resume point its blocking syscall owes a return through — so the signal waits
    /// on its pending set and is materialised at the wake instead.
    ///
    /// `Blocked(_)` specifically, NOT "anything but `Runnable`". An `Exited` target must keep
    /// reaching `check_deliverable`'s refusal: the spec keeps that arm a panic because a signal to
    /// a dead thread is a modelling bug rather than a schedule divergence, and there is no wake to
    /// materialise it at. Pending on a dead thread would swallow the signal in silence instead —
    /// `assert_no_stranded_signals` scans `Blocked` threads only — which is the one failure shape a
    /// determinism oracle cannot see.
    ///
    /// This is the predicate BOTH dispatch loops consult, written once so they cannot drift on the
    /// pend-vs-deliver decision while both stayed green. `take_deliverable` already filters by
    /// mask, so a signal pended for both reasons is released only when both have cleared.
    ///
    /// Note the relationship to `check_deliverable`: this decides whether to pend, that decides
    /// whether a delivery may proceed. They agree on `Runnable` by construction — which is why the
    /// raise path can no longer reach that guard's refusal for a merely-blocked target.
    pub fn should_pend_for(&self, tid: usize, sig: u64) -> bool {
        self.threads.is_blocked_for(tid, sig)
            || matches!(self.threads.state_of(tid), thread::ThreadState::Blocked(_))
    }

    /// Deliver `sig` to thread `tid`, which need NOT be the running one.
    ///
    /// Returns `(frame writes, resume_pc)`. Called by BOTH record and replay — that is what makes
    /// "both sides recompute the same frame" true by construction rather than by discipline.
    ///
    /// `esr`/`far` are the guest's own fault syndrome for a fault-derived signal, and 0 for a
    /// self-raise (no hardware fault happened, and inventing one would be the same lie M11 refused
    /// when it kept `Event::Signal` out of `Event::Crash`).
    ///
    /// The table is the authority for EVERY thread, including the running one whose entry is stale
    /// between switches — so the current context is saved into it first and reloaded at the end. That
    /// is what lets one code path serve a self-signal and a cross-thread signal identically, instead
    /// of two paths that drift (M13 Task 8 shipped a test that checked only one of a mirrored pair).
    pub fn deliver_signal_to(
        &mut self, tid: usize, sig: u64, si_code: u64, si_addr: u64, esr: u64, far: u64,
    ) -> (Vec<Region>, u64) {
        let act = self.sigtable.action(sig);
        let cur = self.threads.current();
        *self.threads.ctx_mut(cur) = self.save_ctx();

        // M16 fix round 1 (review finding 5): the target must be schedulable. A Blocked thread's
        // ctx is the saved state its blocking syscall must resume through — redirecting it
        // overwrites that resume point out from under the syscall that is waiting on it. An
        // Exited thread's ctx is a dead entry with nothing left to resume. Neither is reachable
        // today (no product caller passes tid != cur), but the next task makes both reachable and
        // the failure mode would be silent corruption, not a panic — so check now, not then.
        self.check_deliverable(tid).unwrap_or_else(|d| panic!("{d}"));

        // M16: a second signal to a thread already redirected into an un-run handler would stack a
        // frame the kernel's queueing semantics would order — unmodelled, so fail loud rather than
        // guess. A self-signal (tid == cur) runs its handler immediately, so there is no un-run
        // frame to stack on and this does not apply.
        if tid != cur && self.threads.is_redirected(tid) {
            retrace_arch::refuse!(Signals, "thread {tid} was already redirected into a handler and has not run since; a \
             second signal here would stack frames without the kernel's queueing semantics. \
             Nested delivery is unmodelled — implement queueing before a guest needs this.");
        }

        let ctx = self.threads.ctx_of(tid).clone();
        let mut x = [0u64; 29];
        x.copy_from_slice(&ctx.regs.x[..29]);
        let ts = ThreadState {
            x,
            fp: ctx.regs.x[29],
            lr: ctx.regs.x[30],
            // ELR, not regs.pc: regs.pc is where the vCPU RESUMES (the trampoline, at a trap), while
            // ELR_EL1 is the guest's own next instruction — `position()`'s source, and what sigreturn
            // must come back to. Likewise spsr, not regs.cpsr.
            sp: ctx.regs.sp_el0,
            pc: ctx.elr,
            // Final-review I1: a target that is not running but whose context is a COMPLETED return
            // (a woken `poll`/`kevent`/wait) keeps the return's carry in `regs.cpsr`; `ctx.spsr` is
            // still the `svc` entry's. A never-run thread has `regs.cpsr == spsr`, so it is unchanged.
            cpsr: if tid != cur && ctx.regs.pc == ctx.elr {
                (ctx.spsr & !retrace_arch::PSTATE_C) | (ctx.regs.cpsr & retrace_arch::PSTATE_C)
            } else {
                ctx.spsr
            },
        };
        let ns = NeonState { v: ctx.fp, fpsr: ctx.fpsr as u32, fpcr: ctx.fpcr as u32 };

        // The TARGET's alt stack, and whether the TARGET is already on it — not the running thread's.
        let alt = self.threads.altstack_of(tid);
        let (frame_base, on_alt) = choose_frame_base(ts.sp, act, alt, self.on_altstack_of(tid));

        // `on_alt` is FED BACK from `choose_frame_base` rather than recomputed here, so the frame's
        // `uc_onstack` cannot disagree with the stack the frame was actually placed on — this is
        // the whole reason `choose_frame_base` returns a second value at all.
        // M53 §3f: a `sigsuspend`'s frame records the mask the call FOUND (xnu's `uu_oldmask`), not the
        // argument mask the handler is about to run under.
        let frame_mask = self.threads.take_frame_mask(tid);
        // M55 §3f: a kernel-raised signal (SIGPIPE after an EPIPE) has `si_code` 0 and carries the pid; a
        // pended one is told apart by its thread's origin bit, which this consumes.
        let si_code = if si_code == retrace_arch::SI_USER && self.threads.take_kernel_origin(tid, sig) { 0 } else { si_code };
        // F-4: only the kernel's SIGPIPE carries the pid; a `brk` is (SIGTRAP, si_code 0) and its si_pid is 0 as native.
        let si_pid = if si_code == 0 && sig == retrace_arch::SIGPIPE { self.sigtable.frame_pid() } else { 0 };
        let inp = FrameInput {
            sig, si_code, si_pid, si_addr, esr, far, ts, ns,
            mask: frame_mask.unwrap_or_else(|| self.threads.mask_of(tid)),   // the PRE-signal mask: what sigreturn restores
            act, frame_base, on_alt,
        };
        let (bytes, entry) = build_frame(&inp);
        // M51 §3d (C12): the fault path asks `fault_action` first, so only a raised signal reaches
        // here with a frame nothing can hold. Native kills with SIGILL there too; recording that for a
        // raise is owed, so it stays a wall rather than a write into memory the guest does not have.
        if !self.frame_pushable(frame_base) {
            retrace_arch::refuse!(Signals, "a handler's signal frame at {frame_base:#x} cannot be pushed (a page is unmapped or not writable); native kills the process with SIGILL, which retrace does not record for a raised signal yet");
        }
        self.write_va_committing(frame_base, &bytes)
            .unwrap_or_else(|m| panic!("the frame frame_pushable passed: {m}"));

        // Block for the handler's duration, unless SA_NODEFER — on the RECEIVING thread.
        let mut newmask = self.threads.mask_of(tid) | act.mask;
        if act.flags & retrace_arch::SA_NODEFER == 0 { newmask |= 1 << (sig - 1); }
        self.threads.set_mask_of(tid, retrace_arch::SIG_SETMASK, newmask);
        // SA_RESETHAND changes a DISPOSITION, which stays process-global.
        if act.flags & retrace_arch::SA_RESETHAND != 0 {
            self.sigtable.set_action(sig, SigAction { disp: Disposition::Dfl, ..act });
        }

        {
            let c = self.threads.ctx_mut(tid);
            for (i, xi) in entry.x.iter().enumerate() { c.regs.x[i] = *xi; }
            c.regs.sp_el0 = entry.sp;
            // The vCPU resumes at reg::PC, which load_ctx writes from regs.pc — so the trampoline
            // address goes THERE, exactly as the pre-M16 code wrote reg::PC and not ELR_EL1.
            c.regs.pc = entry.pc;
            // CPSR comes from ctx.spsr (SPSR_EL1), not ctx.regs.cpsr, so the handler runs at EL0.
            // This is now MORE subtle than the pre-M16 line it replaced: for a non-current target,
            // ctx.regs.cpsr is that thread's own EL1 TRAP pstate (the vCPU's live CPSR while the
            // box was handling the trap that captured this context), not the guest's EL0 state —
            // using that field here would resume the handler at EL1.
            c.regs.cpsr = ctx.spsr;
        }
        self.threads.set_redirected(tid, tid != cur);

        let back = self.threads.ctx_of(cur).clone();
        self.load_ctx(&back);

        (vec![Region { ipa: frame_base, bytes }], ts.pc)
    }

    /// M11/M12's entry point, unchanged for every existing caller: deliver to the running thread.
    pub fn deliver_signal(
        &mut self, sig: u64, si_code: u64, si_addr: u64, esr: u64, far: u64,
    ) -> (Vec<Region>, u64) {
        self.deliver_signal_to(self.threads.current(), sig, si_code, si_addr, esr, far)
    }

    /// Take (and clear) the syscall-write watch hit recorded by `apply_and_return` this event.
    pub fn take_syscall_watch_hit(&mut self) -> Option<(u64, u64)> { self.syscall_watch_hit.take() }

    /// Compare current guest memory against `expected`; return the first divergence, or None.
    pub fn diff_memory(&self, expected: &[Region]) -> Option<String> {
        for r in expected {
            let (hp, avail) = match self.host_span(r.ipa) {
                Some(s) => s,
                None => return Some(format!("expected region at {:#x} is not mapped in replay", r.ipa)),
            };
            // M35 (H1): a recorded region longer than its replay backing is a divergence in its
            // own right, not a prefix to compare. On a correct replay this never fires — every
            // captured region lies inside one record-side backing, and replay rebuilds the same
            // backings from the same snapshot — so the branch exists for the INCORRECT replay: a
            // layout drift, a checkpoint restored against a different backing set, a future edit to
            // the pager. Until M35 this was `.min(avail)`, which compared the part that fit and
            // said nothing about the rest: flagged in M1's own review, deferred at M2, carried by
            // M27, M28, M30, M33 and M34 as "still unpaid". `write_guest` (the apply side) has
            // asserted the same bound since M0; this is the compare side catching up.
            if r.bytes.len() > avail {
                return Some(format!(
                    "recorded region at ipa {:#x} is {} bytes but its replay backing holds only {} \
                     from that address — the recording and the replay disagree about the guest's \
                     memory layout, which no byte compare can settle",
                    r.ipa, r.bytes.len(), avail));
            }
            let n = r.bytes.len();
            let cur = unsafe { std::slice::from_raw_parts(hp, n) };
            if let Some(off) = (0..n).find(|&i| cur[i] != r.bytes[i]) {
                return Some(format!(
                    "memory divergence at ipa {:#x}: replay=0x{:02x} recorded=0x{:02x}",
                    r.ipa + off as u64, cur[off], r.bytes[off]));
            }
        }
        None
    }

    /// `diff_memory` against what a recording keeps of the memory at its end.
    pub fn diff_digests(&self, expected: &[retrace_trace::Digests]) -> Option<String> {
        for d in expected {
            let Some((hp, avail)) = self.host_span(d.ipa) else {
                return Some(format!("expected region at {:#x} is not mapped in replay", d.ipa));
            };
            if d.len > avail as u64 {
                return Some(format!(
                    "recorded region at ipa {:#x} is {} bytes but its replay backing holds only {avail} from that address — the \
                     recording and the replay disagree about the guest's memory layout, which no compare can settle", d.ipa, d.len));
            }
            // SAFETY: `host_span` vouches for `avail` bytes at `hp`, and `len` is no more.
            let now = unsafe { std::slice::from_raw_parts(hp, d.len as usize) };
            if let Some(off) = d.first_difference(now) {
                let n = (now.len() - off).min(retrace_trace::DIGEST_PAGE);
                return Some(format!("memory divergence in the {n} bytes at ipa {:#x}: they are not what the recording ended with", d.ipa + off as u64));
            }
        }
        None
    }

    /// Read `len` bytes of guest memory at `ipa` (1:1, so directly from the backing).
    ///
    /// M44 B1: by the index beside the Vec (backings.rs).
    pub fn read_guest(&self, ipa: u64, len: usize) -> Vec<u8> {
        if let Some(bk) = self.backings.holding(ipa, len) {
            let off = (ipa - bk.ipa) as usize;
            return unsafe { std::slice::from_raw_parts(bk.host.add(off), len) }.to_vec();
        }
        // M51 §3h: a span that crosses from one backing into the next (a straddling struct) is read
        // chunk by chunk, all or nothing.
        let mut out = Vec::with_capacity(len.min(1 << 16));
        while out.len() < len {
            let a = ipa + out.len() as u64;
            let Some((hp, avail)) = self.host_span(a) else { break };
            let n = avail.min(len - out.len());
            out.extend_from_slice(unsafe { std::slice::from_raw_parts(hp, n) });
        }
        if out.len() == len { return out; }
        panic!("read_guest of {len} bytes at ipa {ipa:#x}, which nothing maps. Every pointer the program \
            passes is checked before it gets here (prepare_forward_pointers, read_va_checked, prepare_reply), so this \
            is retrace's bug, not the program's");
    }

    /// Like `read_guest`, but returns None instead of panicking when the full `[ipa, ipa+len)` span
    /// does not fit inside a single backing — deterministic all-or-nothing (no clamping, no partial
    /// read). For callers (the M3 debugger's memory reads) that must tolerate unmapped/partial spans;
    /// `read_guest`'s panic stays load-bearing fail-loud for internal callers. Since M51 that panic is retrace's bug, never a wall.
    ///
    /// M44 B1: by the index beside the Vec (backings.rs).
    pub fn read_guest_checked(&self, ipa: u64, len: usize) -> Option<Vec<u8>> {
        if let Some(bk) = self.backings.holding(ipa, len) {
            let off = (ipa - bk.ipa) as usize;
            return Some(unsafe { std::slice::from_raw_parts(bk.host.add(off), len) }.to_vec());
        }
        None
    }

    /// The kernel writes `sysctl({CTL_KERN, KERN_USRSTACK64})` would perform, computed from the
    /// guest's OWN stack top instead of retrace's (M8-stack). PURE — it only builds the regions;
    /// the caller applies them with `apply_and_return`, exactly like the `shared_region_check_np`
    /// reply. That is what lets replay recompute and byte-compare BEFORE touching guest memory.
    ///
    /// `args` is the raw syscall frame: `sysctl(name, namelen, oldp, oldlenp, newp, newlen)`.
    /// `oldp == 0` is a size probe — only `*oldlenp` is reported. A `NULL` `oldlenp` (the guest
    /// wants nothing back) yields no regions at all.
    pub fn usrstack64_reply(&self, args: [u64; 8]) -> Vec<Region> {
        let (oldp, oldlenp) = (args[2], args[3]);
        let mut out = Vec::new();
        if oldp != 0 { out.push(Region { ipa: oldp, bytes: self.stack_top.to_le_bytes().to_vec() }); }
        if oldlenp != 0 { out.push(Region { ipa: oldlenp, bytes: 8u64.to_le_bytes().to_vec() }); }
        out
    }

    /// Answer `getrlimit(RLIMIT_STACK)` from the guest's own stack size. `struct rlimit` is two
    /// u64s: `{ rlim_cur, rlim_max }`. Both report the real mapped size — retrace does not grow the
    /// guest stack on demand, so a larger `rlim_max` would be a lie the guest could act on (libstd
    /// subtracts this from `kern.usrstack64` to locate its guard page, so the two must describe the
    /// SAME stack). Pure builder: the caller applies via `apply_and_return`, like `usrstack64_reply`.
    pub fn rlimit_stack_reply(&self, args: [u64; 8]) -> Vec<Region> {
        let rlp = args[1];
        if rlp == 0 { return Vec::new(); }
        let mut bytes = self.stack_size.to_le_bytes().to_vec();
        bytes.extend_from_slice(&self.stack_size.to_le_bytes());
        vec![Region { ipa: rlp, bytes }]
    }

    /// Read-only stage-1 walk of the guest's OWN page tables: VA -> IPA. MMU off => identity.
    /// None if unmapped at any level or beyond the 47-bit VA space — an unmapped VA cannot be
    /// the destination of an applied syscall write, so the watch check treats None as no-match.
    /// (Today every retrace mapping is identity; this makes the software watch check sound by
    /// construction rather than by that accident. M6.)
    ///
    /// The index shifts mirror `build_tables` exactly: TCR_EL1.T0SZ=17 (47-bit VA) + 16 KiB granule
    /// is a 3-level walk of 2048-entry tables — L1 [46:36] (one entry per 64 GiB; L1[0..16] are tables), L2 [35:25] (one
    /// per `BLK` = 32 MiB), L3 [24:14] (one per `GRANULE`). With a 16 KiB granule a BLOCK descriptor
    /// is architecturally permitted only at L2, so L1 must be a table.
    ///
    /// TBI0 is set in `TCR_EL1_V`, but this walk does NOT strip a top-byte tag: a tagged VA has
    /// bits above 47 and returns None. Conservative (a spurious no-match, never a spurious match),
    /// and no caller produces one — the debugger's `watch` takes a plain address.
    pub fn va_to_ipa(&self, va: u64) -> Option<u64> {
        self.va_leaf(va).map(|(ipa, _)| ipa)
    }

    /// M42: `va_to_ipa`'s walk, also returning the stage-1 leaf descriptor, whose AP bits say whether
    /// EL0 may write (`excl::el0_writable`). With the MMU off there is no leaf, so it returns `None`
    /// in that slot.
    fn va_leaf(&self, va: u64) -> Option<(u64, Option<u64>)> {
        let sctlr = self.vcpu.get_sys(sysreg::SCTLR_EL1).unwrap();
        if sctlr & 1 == 0 { return Some((va, None)); }
        if va >> 47 != 0 { return None; }
        let l1e = self.pt_entry(PT_L1_IPA, (va >> 36) & 0x7FF)?;
        if l1e & 0x3 != DESC_TABLE { return None; }
        let l2e = self.pt_entry(l1e & PT_ADDR, (va >> 25) & 0x7FF)?;
        match l2e & 0x3 {
            DESC_BLOCK => Some(((l2e & PT_ADDR & !(BLK - 1)) | (va & (BLK - 1)), Some(l2e))),
            DESC_TABLE => {
                let l3e = self.pt_entry(l2e & PT_ADDR, (va >> 14) & 0x7FF)?;
                if l3e & 0x3 != DESC_PAGE { return None; }
                Some(((l3e & PT_ADDR) | (va & (GRANULE as u64 - 1)), Some(l3e)))
            }
            _ => None,
        }
    }

    /// One 64-bit descriptor from a guest page table (None if the table page is not backed).
    fn pt_entry(&self, table_ipa: u64, idx: u64) -> Option<u64> {
        let bytes = self.read_guest_checked(table_ipa + idx * 8, 8)?;
        Some(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    /// Read-only capture of the architectural GPR/PC/SP_EL0/CPSR state — the same register set
    /// `snapshot()` and `checkpoint()` embed. Test/diagnostic accessor (M9 t2): e.g.
    /// `flush_guest_tlb`'s test proves this is byte-identical across a stub run.
    pub fn regs_snapshot(&self) -> Regs {
        let mut x = [0u64; 31];
        for (i, xi) in x.iter_mut().enumerate() { *xi = self.vcpu.get_reg(reg::x(i as u32)).unwrap(); }
        Regs {
            x, pc: self.vcpu.get_reg(reg::PC).unwrap(),
            sp_el0: self.vcpu.get_sys(sysreg::SP_EL0).unwrap(),
            cpsr: self.vcpu.get_reg(reg::CPSR).unwrap(),
        }
    }

    /// Capture the running thread's context off the vCPU.
    ///
    /// Same save/restore discipline `flush_guest_tlb` (M9) and the PAC signing oracle already use;
    /// a context switch is that operation with the restore aimed at a DIFFERENT thread.
    pub fn save_ctx(&self) -> thread::ThreadCtx {
        let mut fp = [0u128; 32];
        for (i, f) in fp.iter_mut().enumerate() { *f = self.vcpu.get_simd(simd::q(i as u32)).unwrap(); }
        thread::ThreadCtx {
            regs: self.regs_snapshot(),
            fp,
            fpcr: self.vcpu.get_reg(reg::FPCR).unwrap(),   // Reg, not SysReg
            fpsr: self.vcpu.get_reg(reg::FPSR).unwrap(),   // Reg, not SysReg
            tpidrro_el0: self.vcpu.get_sys(sysreg::TPIDRRO_EL0).unwrap(),
            elr: self.vcpu.get_sys(sysreg::ELR_EL1).unwrap(),
            spsr: self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap(),
        }
    }

    /// The inverse of `regs_snapshot`. The only new low-level helper M14 needs.
    fn write_regs(&mut self, r: &Regs) {
        for (i, xi) in r.x.iter().enumerate() { self.vcpu.set_reg(reg::x(i as u32), *xi).unwrap(); }
        self.vcpu.set_reg(reg::PC, r.pc).unwrap();
        self.vcpu.set_sys(sysreg::SP_EL0, r.sp_el0).unwrap();
        self.vcpu.set_reg(reg::CPSR, r.cpsr).unwrap();
    }

    /// Install a thread's context onto the vCPU.
    ///
    /// `TPIDR_EL0` is deliberately NOT touched: macOS 26 reads the guest's CPU number from its low
    /// bits and the cluster from the rest, so it must stay 0 for every thread. Writing a per-thread
    /// value there is how M2-cpuid's OOB seg-group index bug comes back.
    pub fn load_ctx(&mut self, ctx: &thread::ThreadCtx) {
        self.write_regs(&ctx.regs);
        for (i, f) in ctx.fp.iter().enumerate() { self.vcpu.set_simd(simd::q(i as u32), *f).unwrap(); }
        self.vcpu.set_reg(reg::FPCR, ctx.fpcr).unwrap();   // Reg, not SysReg
        self.vcpu.set_reg(reg::FPSR, ctx.fpsr).unwrap();   // Reg, not SysReg
        self.vcpu.set_sys(sysreg::TPIDRRO_EL0, ctx.tpidrro_el0).unwrap();
        self.vcpu.set_sys(sysreg::ELR_EL1, ctx.elr).unwrap();
        self.vcpu.set_sys(sysreg::SPSR_EL1, ctx.spsr).unwrap();
    }

    /// The guest's thread table. Read-only: the RUNNING thread's context here is stale between
    /// switches (the vCPU is the authority for that one), so consult `save_ctx` for live registers.
    pub fn threads(&self) -> &thread::ThreadTable { &self.threads }

    /// Mutable access, for the dispatch arms that spawn/block/exit a thread (Tasks 7–9) and for the
    /// tests. Does not touch the vCPU: changing `current` here without a `load_ctx` would leave the
    /// table and the hardware disagreeing — use `switch_to_thread` to move the vCPU.
    pub fn threads_mut(&mut self) -> &mut thread::ThreadTable { &mut self.threads }

    /// The guest VA of `tid`'s `pthread` struct, derived from its thread pointer.
    ///
    /// `TPIDRRO_EL0 = pthread + PTHREAD_TSD_OFF` is the kernel's convention, measured 4/4 for main and
    /// child alike (see `guest_bsdthread_create`). The CURRENT thread's table entry is stale between
    /// switches, so its thread pointer comes off the vCPU — the split `dbg_regs_of` established.
    pub fn pthread_of(&self, tid: usize) -> Option<u64> {
        if tid >= self.threads.len() { return None; }
        let tp = if tid == self.threads.current() {
            self.vcpu.get_sys(sysreg::TPIDRRO_EL0).unwrap()
        } else {
            self.threads.ctx_of(tid).tpidrro_el0
        };
        tp.checked_sub(PTHREAD_TSD_OFF)
    }

    /// `tid`'s mach-port name, read back out of its own `pthread` struct at `+0xf8`.
    ///
    /// READ, not reconstructed. For a thread retrace spawned this returns the
    /// `guest_thread_kport(tid)` it wrote itself; for main it returns what libpthread's
    /// `__pthread_main_thread_init` stored. Reading is what makes main need no special case.
    pub fn kport_of(&self, tid: usize) -> Option<u32> {
        let va = self.pthread_of(tid)?;
        let ipa = self.va_to_ipa(va + PTHREAD_KPORT_OFF)?;
        let b = self.read_guest_checked(ipa, 4)?;
        Some(u32::from_le_bytes(b.try_into().unwrap()))
    }

    /// Which thread owns `port`.
    ///
    /// FAIL-LOUD, not `Option`: the alternative is defaulting to the current thread, which is the
    /// exact latent defect M16 exists to close — `pthread_kill(child, sig)` running MAIN's handler
    /// on MAIN's stack, silently. A port retrace cannot place is a modelling gap that must surface
    /// as a panic.
    /// The fallible form: `Ok(tid)`, or `Err(diagnostic)` naming every thread searched.
    ///
    /// Fast-follow: this exists so the two dispatch loops can share the RESOLUTION while differing
    /// in how they react to it failing. On the record side a port that resolves to nothing means
    /// retrace's own model is wrong, so `thread_of_port` below still panics. On the replay side the
    /// same failure is the signature of a SCHEDULE divergence, and M16 prefers a named `Divergence`
    /// at a landmark to a process abort — the `pthread_kill` landmark's own `verify_thread` checks
    /// the CALLER, not the target, so it would not catch such a divergence first. Symmetry rule 1
    /// still holds where it bites: both sides run this identical scan with identical arguments, and
    /// only the reaction differs.
    pub fn try_thread_of_port(&self, port: u32) -> Result<usize, String> {
        // Exited threads are included in the diagnostic dump too (fix round 1, review finding 2),
        // tagged, so a port that belonged to a thread that has SINCE exited reads differently in
        // the diagnostic from a port retrace never issued at all — two different bugs to go looking
        // for. They are still excluded from MATCHING (`!exited &&` below): only a live thread can
        // claim a port. That acceptance behaviour is unchanged; only the diagnostic widened, per
        // the brief's own "measure before widening this" caution, which stays about what this
        // function accepts.
        let mut seen = Vec::new();
        for tid in 0..self.threads.len() {
            let exited = matches!(self.threads.state_of(tid), thread::ThreadState::Exited(_));
            let p = self.kport_of(tid);
            if !exited && p == Some(port) { return Ok(tid); }
            seen.push(format_seen_entry(tid, p, exited));
        }
        Err(retrace_arch::wall(retrace_arch::WallCategory::Signals, format!("__pthread_kill names mach port {port:#x}, which belongs to no live guest \
                     thread (searched [{}]). Either the guest holds a port retrace never issued, \
                     or its pthread struct moved — measure before widening this.", seen.join(", "))))
    }

    /// Resolve a mach port to a thread, or panic. The RECORD-side form — see
    /// `try_thread_of_port` for why replay takes the fallible one instead.
    pub fn thread_of_port(&self, port: u32) -> usize {
        self.try_thread_of_port(port).unwrap_or_else(|d| panic!("{d}"))
    }

    /// M51 §3g (C4): the kernel's answer to `__pthread_kill(port, 0)`, which sends nothing and asks
    /// whether `port` names a thread: `(0, false)` for a port a live guest thread holds, and
    /// `(ESRCH, true)` for any other. Record's signal-0 arm and replay's compare both ask here.
    pub fn thread_probe(&self, port: u32) -> (u64, bool) {
        if self.try_thread_of_port(port).is_ok() { (0, false) } else { (retrace_arch::ESRCH, true) }
    }

    /// The address the kernel enters a NEW thread at, learned from the guest's own
    /// `bsdthread_register` call — `None` until that call is observed.
    pub fn thread_start_pc(&self) -> Option<u64> { self.thread_start_pc }

    /// Record the trampoline address the guest registered with `bsdthread_register`. Called by
    /// retrace-core's dispatch (record AND replay — see the M14 Task 7 symmetry note on
    /// `guest_bsdthread_create`), which is why this is `pub`: retrace-box cannot call itself here.
    pub fn set_thread_start_pc(&mut self, pc: u64) { self.thread_start_pc = Some(pc); }

    /// `bsdthread_register(threadstart, wqthread, pthsize, …)`, emulated.
    ///
    /// **Never forwarded, as of M18.** Two independent reasons, and the second is the one that
    /// makes this urgent rather than tidy:
    ///
    /// 1. The host is retrace's OWN process, which registered its own libpthread at startup.
    ///    MEASURED (Task 1): forwarding this call returns `ret=0x16 err=true` — EINVAL, a genuine
    ///    host-call FAILURE, not merely a wrong-but-successful answer — because the host kernel
    ///    refuses a second registration for an already-registered process. So the guest's
    ///    `__pthread_supported_features` never gets set and the first `dispatch_async` trips a
    ///    `brk`. Third instance of one recurring bug: the guest's fds were retrace's (M10), its
    ///    dispositions were retrace's (M11), its pthread registration was retrace's (here).
    /// 2. `args[0]`/`args[1]` are thread ENTRY POINTS. Forwarding this call hands GUEST addresses
    ///    to the host kernel as **retrace's own** process's thread-start functions — the same
    ///    whole-process-fatal class as forwarding `bsdthread_create`. It has been harmless only
    ///    because it fails. Latent since M14; closed here.
    ///
    /// Does not replace `set_thread_start_pc`/`thread_start_pc` above: `retrace-core`'s dispatch
    /// and a dozen existing `retrace-box` tests still construct a box's thread-start state through
    /// that direct setter, and this method only WIDENS what a real `bsdthread_register` trap
    /// captures. Task 5 wires this method into the dispatch loops in its place.
    pub fn guest_bsdthread_register(&mut self, args: [u64; 8]) -> u64 {
        self.thread_start_pc = Some(args[0]);
        self.wq_thread_pc = Some(args[1]);
        self.pthread_size = Some(args[2] as u32);
        WORKQ_FEATURE_WORD as u64
    }

    /// M18 Stage 2 reads these; Stage 1 only captures them.
    pub fn wq_thread_pc(&self) -> Option<u64> { self.wq_thread_pc }
    pub fn pthread_size(&self) -> Option<u32> { self.pthread_size }

    /// `workq_open()` — the guest asks the kernel to bring up its workqueue.
    ///
    /// **Emulated, never forwarded.** Forwarding it brings up a real kernel workqueue for
    /// RETRACE's own process; combined with the `REQTHREADS` that follows, the host then creates a
    /// real worker thread inside the recorder and enters it at `start_wqthread`, which jumps
    /// through a dispatch function pointer that is NULL in this process and dies at address 0.
    /// That is measured, not theorised — M18 Task 6 caught it in a crash report
    /// (`.superpowers/sdd/2026-08-20-retrace-m18-workq/stage2-measurements.md` §3).
    ///
    /// This is the fourth instance of one recurring bug: the guest's fds were retrace's fds (M10),
    /// the guest's signal dispositions were retrace's (M11), the guest's pthread registration was
    /// retrace's (M18 Stage 1), and the guest's workqueue was retrace's (here).
    ///
    /// Returns 0. libdispatch reads a failure as "no workqueue at all", which would put it straight
    /// back on the path Stage 1 existed to clear.
    ///
    /// **There is deliberately no "open before kernreturn" assert.** The measured order is
    /// `kernreturn(0x400)` -> `open` -> `kernreturn(0x20)`: the first `workq_kernreturn` fires
    /// BEFORE `workq_open`. A plausible-looking ordering assert would fire on the real sequence.
    pub fn guest_workq_open(&mut self, _args: [u64; 8]) -> u64 {
        if self.wq_thread_pc.is_none() {
            retrace_arch::refuse!(Threads, "workq_open before bsdthread_register — refusing to bring up a workqueue \
             with no registered wqthread entry point. Every dynamic guest registers one at startup.");
        }
        0
    }

    /// `workq_kernreturn(op, arg2, arg3, arg4)` — the workqueue's whole control surface.
    ///
    /// **Emulated, never forwarded**, for the reason `guest_workq_open` documents. Dispatches on
    /// `args[0]`, the opcode, and takes the `guest_ulock_wake` fail-loud posture
    /// (`Box_::guest_ulock_wake`): every operation word this box has not measured is refused BY
    /// VALUE, so the panic names what to go measure.
    ///
    /// The first two opcodes below were measured M18 Task 6 (Stage 2a) as the only ones a guest had
    /// ever reached (`.superpowers/sdd/2026-08-20-retrace-m18-workq/stage2-measurements.md` §2),
    /// and this comment called that "a floor, not a ceiling: the park/return opcodes a RUNNING
    /// worker issues cannot be enumerated until Stage 2b makes a worker run". Stage 2b Task 1 read
    /// one of them straight off `__pthread_wqthread` before any worker ran, so **THREAD_RETURN is
    /// now measured too** (§3d of
    /// `docs/superpowers/specs/2026-08-23-retrace-m18-stage2b-wqthread-measurements.md`, which every
    /// §-citation below is to). The list is still a floor — `x5 == -1` at entry selects
    /// `__pthread_wqthread_exit`, a second teardown path this box has never seen — which is why
    /// every other value is still refused BY VALUE rather than guessed at.
    ///
    /// The XNU names in the constants are attributed from public libpthread sources and are NOT
    /// verified on this machine — `pthread/workqueue_private.h` ships in neither `/usr/include` nor
    /// the Xcode SDK. The raw values are the measurement; the names are a lead.
    ///
    /// M46: `try_workq_kernreturn` is the dispatch; this wrapper, which panics on its `Err`, keeps
    /// the M18 tests' signature.
    pub fn guest_workq_kernreturn(&mut self, args: [u64; 8]) -> u64 {
        self.try_workq_kernreturn(args).unwrap_or_else(|m| panic!("{m}"))
    }

    /// The dispatch both arms call (M46 §3g). An `Err` is a refusal: the record arm panics with it,
    /// and the replay mirror reports it as a divergence. M18's per-opcode asserts inside
    /// REQTHREADS and THREAD_RETURN still panic on both sides.
    pub fn try_workq_kernreturn(&mut self, args: [u64; 8]) -> Result<u64, String> {
        // libdispatch configuring the workqueue for dispatch. Carries a guest pointer in `args[1]`
        // (measured `0x27ff6a8`) that Stage 2b needs and Stage 2a only has to not forward.
        const WQOPS_SETUP_DISPATCH: u64 = 0x400;
        // libdispatch asking for worker threads. Stage 2b's entry point; Stage 2a's wall.
        const WQOPS_QUEUE_REQTHREADS: u64 = 0x20;
        // A worker parking once its dispatch callback has returned. MEASURED by Stage 2b Task 1
        // (§3d) two ways: `__pthread_wqthread` at `0x2e84 mov w0, #0x4` … `bl ___workq_kernreturn`,
        // and a live host breakpoint on the last call before exit showing `x0=4, x1=x2=x3=0`.
        const WQOPS_THREAD_RETURN: u64 = 0x4;

        match args[0] {
            WQOPS_SETUP_DISPATCH => Ok(0),
            WQOPS_QUEUE_REQTHREADS => Ok(self.guest_workq_reqthreads(args)),
            // M46: the bound manager returns through THREAD_KEVENT_RETURN, never this. Parked here,
            // it would leave the knote table naming a bound manager that never scans again, so
            // every later activation would be dropped in silence. Measured libpthread never does it.
            WQOPS_THREAD_RETURN if self.kq.manager() == kq::Manager::Bound(self.threads.current()) =>
                Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                    "workq_kernreturn THREAD_RETURN ({WQOPS_THREAD_RETURN:#x}) from thread {}, \
                     which is the bound event manager: the bound manager returns through \
                     THREAD_KEVENT_RETURN ({:#x}), and measured libpthread never parks it with \
                     THREAD_RETURN. args=[{}]",
                    self.threads.current(), retrace_arch::WQOPS_THREAD_KEVENT_RETURN, Self::fmt_args(args)))),
            WQOPS_THREAD_RETURN => Ok(self.guest_workq_park(args)),
            retrace_arch::WQOPS_THREAD_KEVENT_RETURN => self.guest_workq_kevent_return(args),
            other => Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "unmeasured workq_kernreturn opcode {other:#x} - only \
                 SETUP_DISPATCH ({WQOPS_SETUP_DISPATCH:#x}), REQTHREADS \
                 ({WQOPS_QUEUE_REQTHREADS:#x}), THREAD_RETURN ({WQOPS_THREAD_RETURN:#x}) and \
                 THREAD_KEVENT_RETURN ({:#x}) are modelled. args={args:#x?}",
                retrace_arch::WQOPS_THREAD_KEVENT_RETURN))),
        }
    }

    /// `workq_kernreturn(WQOPS_THREAD_RETURN, 0, 0, 0)` — a worker parking after its dispatch
    /// callback returned, asking the kernel for more work. **Emulated, never forwarded**, for the
    /// reason `guest_workq_open` documents.
    ///
    /// **This call must NOT return, and libpthread says so at the top of its voice.** §3d
    /// disassembled what follows the `bl`: `ldrsw x8, [x19, #0xac]`, then an `adrp`/`add` pair onto
    /// the literal `"BUG IN LIBPTHREAD: __workq_kernreturn returned"`, which stores the crash
    /// message and falls off the end into `_start_wqthread`'s `brk #0x1`. A park that returns kills
    /// the run right after the worker's useful work.
    ///
    /// Two things make that unreachable, and they are separate:
    ///
    /// 1. **The worker ends up non-runnable**, so `pick_next` hands the vCPU to main and the guest
    ///    can finish. `BlockReason::Parked` rather than `Exited`: a parked workqueue thread is
    ///    ALIVE — the real kernel can re-enter it with new work — and `Exited` carries a return
    ///    value it does not have. Stage 2b models no thread reuse, so nothing wakes it; that is
    ///    expected, not a leak. See `BlockReason::Parked`.
    /// 2. **The saved context is rewound onto the `svc` itself.** This is the sharp edge, and it is
    ///    not optional: both dispatch arms call `set_x0_err_and_return(rc, false)` *after* this
    ///    method returns, unconditionally, which sets `PC = ELR_EL1` — the instruction AFTER the
    ///    `svc`, i.e. exactly the return libpthread `brk`s on. `guest_bsdthread_terminate`'s arms
    ///    solve their version of this by omitting that call, but they can: they are their own
    ///    dispatch arms. This is one opcode inside an arm shared with SETUP_DISPATCH and REQTHREADS,
    ///    both of which do return. So instead of removing the write, this moves what it writes: back
    ///    up one A64 instruction, onto the `svc`. The parked context is then not resumable into a
    ///    return at all.
    ///
    /// What a resume WOULD do, stated honestly rather than left to be discovered: it re-executes the
    /// `svc` with `x0` clobbered to 0 by that same `set_x0_err_and_return`, so it re-enters this
    /// dispatch and hits the refuse-by-value panic above naming opcode `0x0`. Loud and named, which
    /// is the right answer for a thread nothing in Stage 2b intends to resume — and strictly better
    /// than the alternative it replaces, which is the guest `brk`ing inside libpthread. Re-entering
    /// at `_start_wqthread` instead (what the real kernel does for a REUSED worker) is deliberately
    /// NOT done here: that path needs a fresh register block with flags bit 17 set, which no
    /// measurement covers, and inventing one is the invention M14's rule forbids.
    ///
    /// **There is no "only a worker may park" assert.** This table does not distinguish workqueue
    /// threads from any other kind, so such a check would be inventing a distinction to enforce it;
    /// and the harmful case — the last runnable thread parking — is already loud, as
    /// `schedule_after_block`'s deadlock panic.
    ///
    /// Deterministic and below the trace: nothing here reads guest memory, both dispatch arms reach
    /// this through the same `guest_workq_kernreturn(args)` call, and the ELR rewind is arithmetic
    /// on state both sides already hold identically. Symmetry rule 1 holds by construction.
    fn guest_workq_park(&mut self, args: [u64; 8]) -> u64 {
        // The measured park carries `(0, 0, 0)` — §3d twice over: `__pthread_wqthread` sets
        // `x1/w2/w3` to zero with three unconditional `mov`s immediately before the `bl`, and the
        // live host breakpoint read them back as zero. This refuses anything else BY VALUE for a
        // concrete reason, not as hygiene: XNU's THREAD_RETURN also carries a kevent list
        // (`workq_kernreturn(THREAD_RETURN, eventlist, nevents, ...)`), and §5 item 8's "nothing
        // here requires a kevent list" holds only because those arguments are dead on the path this
        // guest takes. A kevent-carrying park means "hand these events back AND park" — parking
        // while dropping the events on the floor is exactly the silent corruption the refuse-by-
        // value posture exists to prevent.
        if (args[1], args[2], args[3]) != (0, 0, 0) {
            retrace_arch::refuse!(Threads, "workq_kernreturn THREAD_RETURN with unmeasured arguments \
             {:#x?} — the only park modelled is (0x4, 0, 0, 0). Non-zero args here \
             are XNU's kevent-carrying variant, which must return events rather than merely park. \
             args={args:#x?}",
            (args[1], args[2], args[3]));
        }
        self.park_on_svc();
        0
    }

    /// Block the current thread `Parked` and rewind its `ELR_EL1` onto the `svc`: the two moves
    /// `guest_workq_park`'s doc explains. Both dispatch arms call `set_x0_err_and_return` after the
    /// box returns, which sets `PC = ELR_EL1`, so the rewind is what keeps the parked context from
    /// being resumable into a return. A64 instructions are 4 bytes, and `ELR_EL1` on an SVC trap
    /// holds the address of the one AFTER the `svc`. `wrapping_sub`, because an ELR this low is a
    /// broken box, not a case for this helper to police. Shared by a worker's THREAD_RETURN and the
    /// manager's empty KEVENT_RETURN (M46).
    fn park_on_svc(&mut self) { self.park_on_svc_as(thread::BlockReason::Parked); }

    /// `park_on_svc`'s two moves for any reason (M65 §3e: a parked socket call is rewound the same way).
    fn park_on_svc_as(&mut self, reason: thread::BlockReason) {
        self.threads.block(reason);
        let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        self.vcpu.set_sys(sysreg::ELR_EL1, elr.wrapping_sub(4)).unwrap();
    }

    /// `workq_kernreturn(WQOPS_QUEUE_REQTHREADS, 0, numthreads, priority)` — libdispatch asking the
    /// kernel for worker threads. **Emulated, never forwarded**, for the reason `guest_workq_open`
    /// documents.
    ///
    /// Stage 2a parked a deliberate panic here because the kernel allocates a workqueue thread's
    /// stack and pthread struct and enters `wqthread` with a register contract nobody had measured.
    /// M18 Stage 2b Task 1 measured it; every citation below is to
    /// `docs/superpowers/specs/2026-08-23-retrace-m18-stage2b-wqthread-measurements.md`.
    ///
    /// **This differs from `bsdthread_create` in who owns the memory.** There the guest had already
    /// mapped the stack and populated the struct, so M14 seeded registers and touched nothing else.
    /// Here the kernel owns both, so the box must place them — but it places an ADDRESS, not a
    /// LAYOUT: on the fresh path (flags bit 17 clear) `__pthread_wqthread_setup` writes the struct
    /// itself — 19 fields in its first 60 instructions, including its own `pacdb` signature and the
    /// TSD self-pointers, and reading only `+0x31` and `+0x4e` first, both read-modify-write on
    /// zeroed memory (§4, verified instruction by instruction). M14's no-invention rule survives
    /// without an exception rather than being carved into.
    ///
    /// `args[2]` is `numthreads` — MEASURED (§5 item 5) from libpthread's own caller,
    /// `__pthread_workqueue_addthreads`, whose `mov x2, x0` puts its `numthreads` argument there.
    /// Only `1` has ever been observed; the loop honours whatever the guest asks rather than
    /// building one worker and leaving libdispatch waiting forever for the rest, which is the
    /// failure a hardcoded `1` would produce silently.
    ///
    /// Deterministic with nothing recorded: `place_worker_stack` bumps the same `mmap_next` cursor
    /// every other emulated placement uses, so it is a pure function of the guest's syscall
    /// sequence, and both dispatch arms reach this through the same `guest_workq_kernreturn(args)`
    /// call — symmetry rule 1 holding by construction, exactly as it does for `bsdthread_create`.
    fn guest_workq_reqthreads(&mut self, args: [u64; 8]) -> u64 {
        let entry = self.wq_thread_pc.unwrap_or_else(|| retrace_arch::refuse!(Threads, "REQTHREADS with no registered wqthread entry point — refusing to build \
             a worker that would enter an invented address. Every dynamic guest registers one at \
             startup."));
        let pthsize = self.pthread_size.expect(
            "REQTHREADS with no registered pthread size — captured by the same \
             bsdthread_register that captures the entry point, so this cannot happen without the \
             assert above firing first.") as u64;
        let count = args[2];
        if !(1..=WQ_MAX_WORKERS_PER_REQUEST).contains(&count) {
            retrace_arch::refuse!(Threads, "REQTHREADS for {count} threads, outside 1..={WQ_MAX_WORKERS_PER_REQUEST}. \
             `args[2]` is numthreads. Zero is meaningless — libdispatch would wait \
             forever on work no worker was built to run — and anything near the ceiling means this \
             box is reading the wrong argument, not that the guest wants that many workers; each \
             one costs a stack reservation. Every observed request asks for 1. args={args:#x?}");
        }
        // The flags word is the same for every worker in one request: it encodes the request's own
        // QoS, and `args[3]` is a property of the request, not of the individual thread.
        let flags = WQ_ENTRY_FLAGS_FRESH | Self::wq_qos_index(args[3]);

        for _ in 0..count {
            // Stack and struct, in ONE reservation, so their relative placement is what §2c
            // measured rather than two independent bumps that could drift apart.
            let (stack_base, stack_top, pthread) = self.place_worker_stack(pthsize);

            // `spawn` appends, so the index it will return is the table's length right now. Asserted
            // below rather than assumed, because the kport MUST be part of the register block: it is
            // derived from the index, and splitting it out to a `ctx_mut` write after the spawn
            // would scatter one measured contract across two places.
            let tid = self.threads.len();

            let mut ctx = thread::ThreadCtx::zeroed();
            ctx.elr = entry;
            ctx.regs.pc = entry;
            // The creating thread's EL0 PSTATE, NOT zeroed()'s 0 — M14's lesson, restated at
            // `guest_bsdthread_create` in full: 0 is EL0t with DAIF clear, which looks like it
            // works right up until the mask bits matter. `regs.cpsr` is the one HVF resumes from.
            ctx.spsr = self.spsr();
            ctx.regs.cpsr = ctx.spsr;

            // ---- THE WQTHREAD ENTRY CONTRACT, MEASURED (§1c's table) ------------------------
            // `_start_wqthread` is three instructions and moves NO register (§1a), so the kernel's
            // entry contract is exactly `__pthread_wqthread`'s argument registers. Each line below
            // names the instruction that READS it. Registers §1 does not show being read are left
            // at `zeroed()`'s 0 — seeding one the code never reads is invention that happens to be
            // harmless today.
            //
            // x0 — the pthread struct pointer. `0x2dbc mov x19, x0`; everything downstream writes
            // through x19 (`str x9,[x19,#0x100]`, `stp x8,x0,[x19,#0x90]`, …).
            ctx.regs.x[0] = pthread;
            // x1 — the thread's mach port name. `0x302c str w1, [x0, #0xf8]` inside
            // `__pthread_wqthread_setup` — the SAME `pthread + 0xf8` M14 measured for a
            // `bsdthread_create` child, which is why this reuses `guest_thread_kport(tid)`
            // rather than minting a new scheme. Uniqueness is load-bearing beyond the `brk` below:
            // `Box_::thread_of_port` resolves a port back to a thread by reading that field out of
            // guest memory, and M16's signal delivery routes on the answer, so a worker sharing a
            // kport with another thread would misroute signals.
            //
            // Unlike M14's silent `pthread_join` failure, a bad value here is LOUD: `0x30c8 ldr
            // w8,[x19,#0xf8]; add w9,w8,#1; cmp w9,#1; b.ls` fires `brk #0xb001` with "BUG IN
            // CLIENT OF LIBPTHREAD: Unable to allocate thread port" for BOTH `0` and `-1` (§4).
            ctx.regs.x[1] = guest_thread_kport(tid) as u64;
            // x2 — the LOW end of the stack region. `0x2fe0 sub x10, x2, x10` and
            // `0x2ff0 stp x0, x2, [x0, #0xb0]` inside setup, which derive every stack field of the
            // struct from x0 and x2 alone. §2c: "Neither is derived from the other, and neither is
            // derived from SP — libpthread never inspects SP. Retrace must supply both."
            ctx.regs.x[2] = stack_base;
            // x4 — the flags word. `0x2dc0 tbnz w4, #0x11` is the first instruction to read it, and
            // it selects fresh-vs-reused; the rest of the word asserts the TSD base and encodes the
            // QoS. See `WQ_ENTRY_FLAGS_FRESH` for the bit-by-bit decode, including the two bits that
            // are deliberately CLEAR, and `wq_qos_index` for the low byte.
            ctx.regs.x[4] = flags;
            // x3, x5, x6, x7 and LR are LEFT AT ZERO, which is what the kernel itself supplies —
            // not an omission. x3 (the kevent list) is read only on the bit-22/bit-19 branches the
            // flags above do not take, so it is dead here (§1c, 0 in 7/7). x5 (the event count) is
            // the one whose zero is LOAD-BEARING rather than merely faithful: `0x2e44 cmn w20, #0x1`
            // treats `-1` as a kill sentinel and branches straight to `__pthread_wqthread_exit`.
            // x6/x7 are read by nothing (6/6 zero), and LR is 0 (7/7) because `_start_wqthread`'s
            // `brk #0x1` is its only return target and is unreachable.
            //
            // SP — §2c: "SP == x0, 7/7 entries that read it. The stack top IS the struct base."
            // `_start_wqthread`'s first instruction is `stp xzr, xzr, [sp, #-0x10]!`, so
            // `[x0-0x10, x0)` must be writable stack, which is why `place_worker_stack` puts the
            // struct at the TOP of the region with the stack growing down into it.
            ctx.regs.sp_el0 = stack_top;
            // TPIDRRO_EL0 — EL0 cannot write it, so the KERNEL must, and flags bit 21 above is
            // retrace asserting that it did. M14's `pthread + 0xe0`, reconfirmed for a workqueue
            // thread two independent ways (host probe 3/3 across thread kinds; `_pthread_exit`'s
            // `mrs x8, TPIDRRO_EL0; sub x0, x8, #0xe0`). §2c is emphatic that getting this wrong is
            // NOT caught by the bit-21 `brk` — libpthread tests the flag, never the register — so a
            // mismatch here is silent corruption with nothing to hunt for.
            ctx.tpidrro_el0 = pthread + PTHREAD_TSD_OFF;

            // `(stack_base, stack_top - stack_base)` — a REAL length, unlike `bsdthread_create`'s
            // `(stack, 0)` placeholder. That syscall carries no size; this one is placed by the box,
            // so the box knows it. `Thread::stack` is for teardown and diagnostics only.
            let spawned = self.threads.spawn(ctx, (stack_base, stack_top - stack_base));
            assert_eq!(spawned, tid, "ThreadTable::spawn appends; the kport above assumed it");
        }
        0
    }

    /// `kevent_qos(kq, changelist, nchanges, eventlist, nevents, data_out, data_available, flags)`
    /// with `KEVENT_FLAG_WORKQ`: libdispatch talking to the process's workqueue kqueue (M45, M46).
    ///
    /// **Emulated, never forwarded**, for the reason `guest_workq_open` documents, one level up. With
    /// `KEVENT_FLAG_WORKQ`, xnu resolves `kq` to the process's workqueue kqueue, which is RETRACE's
    /// own (M44 t0 M1). It cannot be refused with an errno either: libdispatch
    /// `DISPATCH_CLIENT_CRASH`es on any errno but `EINTR` (`event_kevent.c:700-709`).
    ///
    /// **Three shapes are modelled** (`retrace_arch::kevent_qos_shape`), each against the knote
    /// table (M46 §3d):
    /// - M45's init registers the manager's `EVFILT_USER` knote;
    /// - libdispatch's memory-pressure source registers, and never activates;
    /// - the manager poke triggers the user knote and requests the manager.
    ///
    /// Each returns 0 and writes nothing: under `ERROR_EVENTS` the kernel copies out only errors
    /// (§2a). Any other shape, or a table state the kernel's answer is unmeasured for, is refused by
    /// value, naming the field. `Err` carries the record arm's panic text; the replay mirror wraps it
    /// as a divergence (§3g).
    ///
    /// The entry is read through the guest's own stage-1 walk, page by page (`read_va_prefix`).
    /// Deterministic: the inputs are `args`, 72 bytes of guest memory and the knote table, which
    /// record and replay hold identically.
    pub fn guest_kevent_qos(&mut self, args: [u64; 8]) -> Result<u64, String> {
        let entry = self.read_va_prefix(args[1], retrace_arch::KEVENT_QOS_SIZE);
        let shape = retrace_arch::kevent_qos_shape(args, &entry).map_err(|why| retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
            "unmeasured kevent_qos shape: {why}. Modelled: libdispatch's workqueue-kqueue init, \
             its memory-pressure registration and its manager poke. args=[{}]", Self::fmt_args(args))))?;
        let table = |why: String| retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
            "kevent_qos against the knote table: {why}. args=[{}]", Self::fmt_args(args)));
        match shape {
            retrace_arch::KeventShape::Init => self.kq.register_user().map_err(table)?,
            retrace_arch::KeventShape::MemoryStatusAdd { udata } => self.kq.register_memstatus(udata).map_err(table)?,
            retrace_arch::KeventShape::ManagerPoke => {
                self.kq.trigger_user().map_err(table)?;
                self.request_manager();
            }
        }
        Ok(0)
    }

    /// M48 §3c (K1): `kevent(kq, changelist, nchanges, eventlist, nevents, timeout)` (363) on a
    /// guest kqueue, **modelled, never forwarded**. Forwarded, it would act on a kqueue retrace never
    /// created, and a wait would block the recorder. The generic arm asserts against it (Task 2).
    ///
    /// In the kernel's order (`kern_event.c`, F7):
    /// 1. The timeout is copied in before the kqueue is looked up (K5).
    /// 2. The kqueue, the counts and the lists are checked. Every change is read before any event
    ///    is written (Review Focus 1: libuv's runtime detection passes one buffer as both lists).
    /// 3. The changes are applied in order (`GuestKqueues::apply_room`). A call that will look for
    ///    events (an event list, and no receipt or error event or errno from its changes) while another
    ///    thread is blocked on the kqueue is refused here, as a wall: which thread takes an event is
    ///    not modelled (K2). The waiter judged is the one present when the call began. Then a waiter
    ///    whose kqueue now holds an event is woken, with its reply written at the wake
    ///    (`deliver_wake`). Since M55 a receipt or error event ends the call here with those events,
    ///    no scan and no block; a failing change with no room left for its event returns -1 and its
    ///    errno (T0-receipt). Such an answer is exempt from K2: the call takes no event.
    /// 4. With no event list, it returns 0, whatever the timeout (F7).
    /// 5. Otherwise it writes the events it finds and returns their count.
    /// 6. With none found, a zero timeout returns 0, and anything else blocks the caller. A NULL
    ///    timeout blocks with no deadline. A relative one blocks until `now_guest()` plus the
    ///    timeout in ticks (F6). The blocking landmark returns 0, and the real answer comes at the
    ///    wake.
    ///
    /// **M66 (D5).** A knote on a connection to another program, or on a listener, is *mirrored*: record repeats each change to it on
    /// the host kqueue the forwarded `kqueue()` made (`hostkq.rs`), and the host decides edge against level, `data`, `EV_EOF` and `fflags`
    /// for it. The model adds only a listener's in-program connections. `host` says where the host's events come from: record asks the host
    /// (`HostEvents::Look`, a zero-timeout drain of the host kqueue), replay is handed what the recording's `Kevents` note holds
    /// (`HostEvents::Recorded`); either way the same `merge_host` puts them after the model's own events under the guest's descriptor and
    /// `udata`. A call that finds none blocks as `BlockReason::Kevent`, and its host kqueue joins the watched set (`outside.rs`): the events
    /// its wake brings are in the wake.
    ///
    /// Returns `(ret, err, note)`. `Err` is a refusal by value (R5): the record arm panics with it, and the mirror wraps it as a
    /// divergence. `note` is what record writes in the landmark: the host's events the call delivered, `None` when the kqueue holds no
    /// mirrored knote when the call ends (and the call delivered none). Replay compares its own with the recording's. The other inputs are
    /// `args`, guest memory, the guest clock and box state, which record and replay hold identically.
    pub fn guest_kevent(&mut self, args: [u64; 8], host: HostEvents) -> Result<(u64, bool, Option<Vec<HostKevent>>), String> {
        let (rc, err, events) = self.guest_kevent_body(args, host)?;
        let kq = args[0];
        let noted = !events.is_empty() || (self.gkq.is_kqueue(kq) && self.gkq.has_mirrored(kq));
        Ok((rc, err, noted.then_some(events)))
    }

    fn guest_kevent_body(&mut self, args: [u64; 8], host: HostEvents) -> Result<(u64, bool, Vec<HostKevent>), String> {
        const EFAULT: u64 = 14;
        // The longest list measured (P3: libuv's loop passes 1024). Longer is refused, not guessed.
        const MAX_LIST: i32 = 1024;
        let fail = |why: String| format!("{why}. args=[{}]", Self::fmt_args(args));
        let (kq, clist, elist, tspec) = (args[0], args[1], args[3], args[5]);
        let (nchanges, nevents) = (args[2] as u32 as i32, args[4] as u32 as i32);
        // 1. The timeout.
        let timeout = if tspec == 0 { None } else {
            let ts = self.read_va_prefix(tspec, 16);
            if ts.len() < 16 { return Ok((EFAULT, true, vec![])); }
            let sec = i64::from_le_bytes(ts[..8].try_into().unwrap());
            let nsec = i64::from_le_bytes(ts[8..].try_into().unwrap());
            if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
                return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("kevent timeout {{{sec}, {nsec}}} is not a valid timespec: \
                                         the kernel answers EINVAL, which is not modelled"))));
            }
            Some((sec as u64, nsec as u64))
        };
        // 2. The kqueue, the counts and the lists.
        if !self.gkq.is_kqueue(kq) {
            return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("kevent on fd {kq}, which is not a guest kqueue: the kernel \
                                     answers EBADF, which is not modelled"))));
        }
        if !(0..=MAX_LIST).contains(&nchanges) || !(0..=MAX_LIST).contains(&nevents) {
            return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("kevent nchanges {nchanges} or nevents {nevents} is outside \
                                     0..={MAX_LIST}: a negative count is EINVAL, and a longer list is \
                                     unmeasured (P3)"))));
        }
        let (nchanges, nevents) = (nchanges as usize, nevents as usize);
        let need = nchanges * gkq::KEVENT_BYTES;
        let bytes = self.read_va_prefix(clist, need);
        if nchanges > 0 && bytes.is_empty() { return Ok((EFAULT, true, vec![])); }
        if bytes.len() < need {
            return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("kevent change list maps {} of {need} bytes: the kernel applies \
                                     the mapped prefix before its EFAULT, which is not modelled (K5)", bytes.len()))));
        }
        let changes: Vec<retrace_arch::Kevent> = bytes.chunks_exact(gkq::KEVENT_BYTES)
            .map(|c| retrace_arch::Kevent::from_bytes(c.try_into().expect("chunks_exact")))
            .collect();
        // M55: a descriptor that is not open is an EBADF error event on its add, never a wall (T0-receipt).
        let open: Vec<bool> = changes.iter().map(|c| self.fds.is_open(c.ident)).collect();
        // Probed with the write's own condition (`check_writable_va`), not by reading: an event list
        // the guest has not written yet may reach into a reserved page no store has committed.
        if let Err(why) = self.check_writable_va(elist, nevents * gkq::KEVENT_BYTES) {
            return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("kevent event list at {elist:#x} does not translate for {nevents} \
                                     entries: {why}: the kernel applies the changes before its EFAULT, which \
                                     is not modelled (K5)"))));
        }
        let cur = self.threads.current();
        // The waiter this call found blocked on the kqueue, taken before its changes can wake it: a change that
        // readies the waiter's event while this call scans is the race natively between the two threads, and
        // the model's own wake must not settle it by letting the waiter win.
        let blocked = self.gkq.waiter(kq);
        // 3. The changes, then any waiter they readied.
        let applied = self.gkq.apply_room(kq, &changes, &open, nevents).map_err(fail)?;
        // M66: the changes that touched a mirrored knote are repeated on the host kqueue, on record. A refusal by the host ends the
        // recording at a wall, with the call's own text.
        if matches!(host, HostEvents::Look) && !applied.mirror.is_empty() {
            self.hostkq_register(kq, &applied.mirror).map_err(fail)?;
        }
        // K2 (M48), narrowed by M65: a call that will look for events beside a blocked waiter is refused, because
        // which thread takes an event is unmeasured. A call answered by its receipts or its errno never looks
        // (3b below), so it takes no event and the question does not arise: it is mio's register and wake
        // beside a thread parked in `kevent`. Deciding needs `apply_room`'s answer, so the refusal comes after
        // the changes are applied. That is sound only because a wall ends the run at this call, with the same
        // state on record and on replay, and nothing else runs on that state.
        if let Some(w) = blocked.filter(|_| nevents > 0 && applied.events.is_empty() && applied.errno.is_none()) {
            return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("kevent on kq {kq}: thread {cur} looks for events while thread {} is \
                                     blocked on it; which thread takes an event is not modelled", w.tid))));
        }
        self.wake_kevent_waiters().map_err(fail)?;
        // 3b. M55: a receipt or an error event is the call's whole answer. It scans nothing and blocks
        // nowhere, and a failing change with no room left for its event ends the call with its errno,
        // the events already stored staying stored (T0-receipt).
        if !applied.events.is_empty() {
            let out: Vec<u8> = applied.events.iter().flat_map(|e| e.to_bytes()).collect();
            self.write_va_committing(elist, &out).map_err(|m| fail(format!("kevent event list: {m}")))?;
        }
        if let Some(errno) = applied.errno { return Ok((errno, true, vec![])); }
        if !applied.events.is_empty() { return Ok((applied.events.len() as u64, false, vec![])); }
        // 4. F7: no event list, no scan.
        if nevents == 0 { return Ok((0, false, vec![])); }
        // 5. The events found: the model's own, then the host's for a mirrored knote (M66), each delivered once. Record asks the host, with
        // the room the model's events left; replay takes what the recording holds. Both put them in the list the same way.
        let model = self.gkq.take_events(kq, nevents).map_err(fail)?;
        let model_ids: Vec<(u64, i16)> = model.iter().map(|e| (e.ident, e.filter)).collect();
        // Replay's host events are the recording's note: when they do not fit this call, it is the recording that is wrong
        // (`POLL_NOTE_MISFIT`), not a call replay refuses that the recording accepted.
        let misfit = { let replaying = matches!(host, HostEvents::Recorded(_)); move |m: String| if replaying { format!("{POLL_NOTE_MISFIT}{m}") } else { m } };
        let host_events: Vec<HostKevent> = match host {
            HostEvents::Look => {
                assert!(self.stall.is_some(), "a look at the host's kqueue on a box that is not recording");
                if self.gkq.has_mirrored(kq) && nevents > model.len() { self.hostkq_events(kq, nevents - model.len(), &model_ids) } else { vec![] }
            }
            HostEvents::Recorded(v) => v,
        };
        let events = self.gkq.merge_host(kq, model, &host_events, nevents).map_err(|m| misfit(fail(m)))?;
        if !events.is_empty() {
            let out: Vec<u8> = events.iter().flat_map(|e| e.to_bytes()).collect();
            self.write_va_committing(elist, &out).map_err(|m| fail(format!("kevent event list: {m}")))?;
            return Ok((events.len() as u64, false, host_events));
        }
        if !host_events.is_empty() {
            return Err(misfit(fail("the host's events for this call were not delivered".to_string())));
        }
        // 6. None found: poll, or block.
        let deadline = match timeout {
            // M52 §3e (R7): a {0, 0} poll that found nothing blocks with a due deadline, like any
            // other timeout, so the settle that woke it yields to the thread it polls for. Returning
            // at once handed the CPU straight back to the poller. A thread with a signal pending still
            // returns at once: its timed wake would be K8's refusal (`ThreadTable::wake`).
            // `pending` counts masked signals too, so a poller with a MASKED pending signal keeps the old
            // spin shape (reachable; a livelock beside a producer, reported in the t4 fix round).
            Some((0, 0)) if self.threads.pending_of(self.threads.current()) != 0 => return Ok((0, false, vec![])),
            // Deadline 0 is due at any clock, so the poll reads no clock of its own.
            Some((0, 0)) => Some(0),
            None => None,
            // F6: 24 MHz, so ns * 3 / 125 ticks, truncating. 1 ns is 0 ticks, so node's 1 ns wait is
            // due as it blocks, and this landmark's own settle wakes it (§11b item 8).
            Some((sec, nsec)) => {
                let ns = sec as u128 * 1_000_000_000 + nsec as u128;
                Some(self.now_guest().saturating_add(u64::try_from(ns * 3 / 125).unwrap_or(u64::MAX)))
            }
        };
        self.gkq.set_waiter(kq, gkq::Waiter { tid: cur, fd: kq, events: elist, nevents });
        self.threads.block(thread::BlockReason::Kevent { kq, deadline });
        Ok((0, false, vec![]))
    }

    /// M48 §3c: what a completed call did to the guest's kqueues and pipes. It is called after the
    /// call's return is set:
    /// - on record, by the generic forward arm and the console-close arm (K6), with the forward's
    ///   values;
    /// - on replay, by the generic mirror, with the recorded ones.
    ///
    /// The same method with the same arguments on both sides (symmetry rule 1). It reads these calls,
    /// its fd set:
    /// - `kqueue` creates the returned fd's table, and `pipe` (`Ret::FdPair`) the pair's count (R4);
    /// - `close`/`close_nocancel` drop a table, the closed fd's knotes and a pipe end;
    /// - `dup`, `dup2` and `F_DUPFD`/`F_DUPFD_CLOEXEC` copy a pipe end or share a kqueue;
    /// - `read`, `read_nocancel`, the `write` pair and the `writev` pair move a pipe's count by
    ///   their return.
    ///
    /// Then it wakes any `kevent` waiter a pipe change made ready. A failed call changed nothing.
    /// `Err` is a refusal by value. On record the forward has already happened, so the recorder
    /// stops after the call's landmark.
    ///
    /// **Outside its fd set it does nothing, by construction: it returns before the wake.** That is
    /// what keeps replay's single call site symmetric with record's two. Several record arms append
    /// a plain landmark without calling the hook, and replay finishes every one of them through the
    /// generic mirror, which does call it: the console write, the forwarded mach traps, `sigaction`,
    /// `sigaltstack`, `sigpending`, a pended or ignored `kill`/`__pthread_kill`, and any other arm of
    /// that shape. Only the console write is in the fd set, and replay's call site skips it with the
    /// predicate that gates record's arm (`is_console_write`). Every other such landmark reaches this
    /// hook on replay alone and changes nothing.
    pub fn note_fd_effects(&mut self, num: u64, args: [u64; 8], ret: u64, ret1: u64, err: bool,
                           net: Option<&retrace_trace::NetNote>) -> Result<(), String> {
        let fail = |why: String| format!("{why}. syscall {num} args=[{}] ret={ret:#x}", Self::fmt_args(args));
        // M65 §3e: a write that was parked moved `done` bytes before this call, which its landmark answers whole. Taken
        // first, whatever the answer: a call that failed leaves nothing behind.
        let done = self.take_send_done(num);
        // M66: a `recv(MSG_WAITALL)` that was parked took `taken` bytes before this call, which its landmark answers whole (pieces counted when taken).
        let taken = self.take_recv_done(num);
        // M65: the TCP calls, which the model hears of even when they failed (a connect's `EINPROGRESS` and
        // `ECONNREFUSED` carry a verdict, a read's `ECONNRESET` takes the end's error), with the note record learned.
        if self.note_tcp(num, args, ret, err, net).map_err(fail)? {
            self.wake_kevent_waiters().map_err(fail)?;
            self.wake_poll_waiters().map_err(fail)?;
            return self.wake_socket_waiters().map_err(fail);
        }
        // M65 5b (R-T5b-exact): replay compares the model's answer to a TCP write, including its EAGAIN.
        self.check_tcp_write(num, args, ret, err, done).map_err(fail)?;
        if err { return self.wake_socket_waiters().map_err(fail); }
        // M65 D9: the debugger's stream log hears of the call before its bytes are counted. A pieced write's earlier
        // pieces were logged when they were written; this op is the rest.
        if self.stream_log.is_some() {
            let (read, write) = (
                matches!(num, retrace_arch::SYS_READ | retrace_arch::SYS_READ_NOCANCEL | SYS_READV | SYS_READV_NOCANCEL)
                    || (matches!(num, retrace_arch::SYS_RECVFROM | retrace_arch::SYS_RECVFROM_NOCANCEL)),
                retrace_arch::is_write_syscall(num) || matches!(num, SYS_WRITEV | SYS_WRITEV_NOCANCEL | retrace_arch::SYS_SENDTO | 413 | 28 | 402));
            if read { if let Some(rest) = ret.checked_sub(taken) { self.log_stream_op(num, args, taken, rest); } }
            else if write { if let Some(rest) = ret.checked_sub(done) { self.log_stream_op(num, args, done, rest); } }
        }
        // A `match` at statement start ends at its brace, so its result is bound before `map_err`.
        let effect = match num {
            SYS_KQUEUE => self.gkq.create(ret),
            // M65: `socket` returned guest fd `ret`; its family and type are what `bind` and later calls key on.
            retrace_arch::SYS_SOCKET => {
                self.gkq.note_socket(ret, args[0] as u32, (args[1] & 0xffff) as u32);
                Ok(())
            }
            n if retrace_arch::returns_fd_pair(n) => self.gkq.pipe(ret, ret1),
            // M55: `socketpair` wrote its two guest descriptors through `sv`, which both sides read back
            // (record rewrote them, replay applied the recorded rewrite), so one call serves both.
            n if retrace_arch::returns_fd_pair_out(n).is_some() => {
                let si = retrace_arch::returns_fd_pair_out(n).expect("matched just above");
                match self.read_va_checked(args[si], 8) {
                    Some(raw) => {
                        let g0 = u64::from(u32::from_le_bytes(raw[..4].try_into().unwrap()));
                        let g1 = u64::from(u32::from_le_bytes(raw[4..].try_into().unwrap()));
                        self.gkq.socket_pair(g0, g1)
                    }
                    None => Err(format!("socketpair: the descriptor pair at {:#x} is not readable after the call", args[si])),
                }
            }
            // M63: a `posix_spawn` that succeeded and reached here started a child (a successful SETEXEC spawn is an
            // `Event::Exec`, and a refused one has `err`). Both sides read the pid back out of the program's own
            // `*pid`, which the recorded write put there. Returned directly: a wall must keep its marker.
            retrace_arch::SYS_POSIX_SPAWN => {
                let pid = if args[0] == 0 { None } else {
                    self.read_va_checked(args[0], 4).map(|b| i32::from_le_bytes(b[..4].try_into().unwrap()))
                };
                return self.note_spawn(&args, pid).map_err(|u| u.marked());
            }
            // M63: a `wait4` that returned a pid reaped it, unless the status says it only stopped or continued.
            retrace_arch::SYS_WAIT4 | retrace_arch::SYS_WAIT4_NOCANCEL => {
                let status = if args[1] == 0 { None } else {
                    self.read_va_checked(args[1], 4).map(|b| u32::from_le_bytes(b[..4].try_into().unwrap()))
                };
                let ended = status.is_none_or(|st| st & 0x7f != 0x7f && st != 0x13);
                if ret as i64 > 0 && ended { self.children.mark_reaped(ret as i32); }
                return Ok(());
            }
            n if retrace_arch::is_close_syscall(n) => self.gkq.close(args[0]),
            n if n == retrace_arch::SYS_DUP || n == retrace_arch::SYS_DUP2 || retrace_arch::is_fcntl_dupfd(n, &args) =>
                self.gkq.dup(args[0], ret),
            retrace_arch::SYS_READ | retrace_arch::SYS_READ_NOCANCEL | SYS_READV | SYS_READV_NOCANCEL =>
                self.gkq.note_read(args[0], ret),
            // M55: `recvfrom` (29, 403) reads a socket end; MSG_PEEK (0x2) returns bytes it leaves unread. The pieces a parked
            // `MSG_WAITALL` read took were counted when they were taken (M66).
            retrace_arch::SYS_RECVFROM | retrace_arch::SYS_RECVFROM_NOCANCEL =>
                if args[3] & 0x2 != 0 { Ok(()) } else {
                    match ret.checked_sub(taken) {
                        Some(rest) => self.gkq.note_read(args[0], rest),
                        None => Err(format!("a read answered {ret} bytes, though {taken} were taken while it was parked")),
                    }
                },
            n if retrace_arch::is_write_syscall(n) || n == SYS_WRITEV || n == SYS_WRITEV_NOCANCEL
                || matches!(n, retrace_arch::SYS_SENDTO | 413 | 28 | 402) =>
                {
                    // The pieces the thread wrote while parked were counted when they were written.
                    match ret.checked_sub(done) {
                        Some(rest) => self.gkq.note_write(args[0], rest),
                        None => Err(format!("a write answered {ret} bytes, though {done} were moved while it was parked")),
                    }
                }
            // M55 §3g, §3f: `O_NONBLOCK` and the no-SIGPIPE bit belong to a guest end's open file (T0-nonblock,
            // T0-nosigpipe). A call that failed never reaches here, so each is read from a call that succeeded.
            retrace_arch::SYS_FCNTL | retrace_arch::SYS_FCNTL_NOCANCEL
                if (args[1] == F_SETFL || args[1] == F_SETNOSIGPIPE) && self.holds_socket_flags(args[0]) => {
                if args[1] == F_SETNOSIGPIPE {
                    self.gkq.set_nosigpipe(args[0], args[2] as u32 != 0);
                    Ok(())
                } else if args[2] as u32 & !(O_NONBLOCK | O_APPEND | O_ASYNC | 0x3) != 0 {
                    // The access mode (0x3) is ignored by the kernel, and `F_GETFL | O_NONBLOCK` is the
                    // idiom that passes it; any other bit is one the model cannot account for.
                    Err(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!(
                        "fcntl(F_SETFL, {:#x}) on guest fd {}: a status flag beyond O_NONBLOCK, O_APPEND and \
                         O_ASYNC is not modelled", args[2] as u32, args[0])))
                } else {
                    self.gkq.set_nonblock(args[0], args[2] as u32 & O_NONBLOCK != 0);
                    Ok(())
                }
            }
            retrace_arch::SYS_IOCTL if args[1] as u32 == FIONBIO && self.holds_socket_flags(args[0]) =>
                match self.read_va_checked(args[2], 4) {
                    Some(raw) => {
                        self.gkq.set_nonblock(args[0], u32::from_le_bytes(raw[..4].try_into().unwrap()) != 0);
                        Ok(())
                    }
                    None => Err(format!("ioctl(FIONBIO) on guest fd {}: the int at {:#x} is not readable after the call", args[0], args[2])),
                },
            retrace_arch::SYS_SETSOCKOPT if args[1] == 0xffff && args[2] == SO_NOSIGPIPE && self.holds_socket_flags(args[0]) =>
                match self.read_va_checked(args[3], 4) {
                    Some(raw) if args[4] as u32 >= 4 => {
                        self.gkq.set_nosigpipe(args[0], u32::from_le_bytes(raw[..4].try_into().unwrap()) != 0);
                        Ok(())
                    }
                    _ => Ok(()),
                },
            // Not in the fd set: no effect, and no wake (see the doc above).
            _ => return Ok(()),
        };
        effect.map_err(fail)?;
        self.wake_kevent_waiters().map_err(fail)?;
        self.wake_poll_waiters().map_err(fail)?;
        self.wake_socket_waiters().map_err(fail)
    }

    /// M48 (header, "Delivery happens at the wake"; §11a item 6): make `tid`, blocked in a timed-wait
    /// primitive, runnable, and give it its reply. `events` are `(guest VA, bytes)` writes, through
    /// the guest's stage-1 walk.
    ///
    /// **The current thread's reply goes onto the vCPU; any other thread's goes into its saved
    /// context** (M46's `enter_manager` posture). `switch_to_thread` returns early for the current
    /// thread, so a reply written only to the table would never load (Review Focus 2). The blocking
    /// landmark's `set_x0_err_and_return` already made the context a post-return one, so only `x0`
    /// and the carry change: never PC, ELR or SPSR. The refusal (K8) comes before any write.
    pub fn deliver_wake(&mut self, tid: usize, ret: u64, err: bool, events: &[(u64, Vec<u8>)]) -> Result<(), String> {
        self.threads.wake(tid)?;
        for (va, bytes) in events {
            self.write_va_committing(*va, bytes).unwrap_or_else(|m| panic!(
                "kevent event list of thread {tid} at {va:#x}: {m}. guest_kevent checked it at the call"));
        }
        let c = if err { retrace_arch::PSTATE_C } else { 0 };
        if tid == self.threads.current() {
            self.vcpu.set_reg(reg::x(0), ret).unwrap();
            let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
            self.vcpu.set_reg(reg::CPSR, (cpsr & !retrace_arch::PSTATE_C) | c).unwrap();
        } else {
            let ctx = self.threads.ctx_mut(tid);
            ctx.regs.x[0] = ret;
            ctx.regs.cpsr = (ctx.regs.cpsr & !retrace_arch::PSTATE_C) | c;
        }
        Ok(())
    }

    /// M53 §3e: `poll`, `select` and `pselect` (and their `_nocancel` twins) over guest pipes,
    /// **modelled, never forwarded**. Forwarded, the host kernel would poll its own descriptors by
    /// the guest's numbers and a wait would block the recorder; the arms that call this sit before
    /// the generic arm, whose assert makes that a checked fact. Every descriptor the call names must
    /// be a guest pipe end (`GuestKqueues::pipe_state`); a closed one answers `POLLNVAL` (poll) or
    /// `EBADF` (select), and any other is refused by value, naming the call and the descriptor.
    ///
    /// In order:
    /// 1. The arguments are validated and the array or sets read through `read_va_checked`. The
    ///    reply's pages are checked with `prepare_reply`.
    /// 2. Each descriptor is answered from the pipe's state (`poll_ready`, or `select`'s own rule).
    /// 3. If anything is ready, or the timeout is 0, the answers are written and their count
    ///    returned.
    /// 4. Otherwise the caller blocks as `BlockReason::Poll`, with a deadline of `now_guest()` plus
    ///    the timeout in ticks (none for an infinite one: a NULL `select` timeout or any negative
    ///    `poll` timeout), and the landmark returns 0. The real answer is written at the wake
    ///    (`deliver_wake`): by `wake_poll_waiters` when a pipe change readies a descriptor, or by
    ///    `poll_timed_out` at the deadline, which answers 0 and clears every `revents` or set.
    ///
    /// `pselect` with a signal mask is refused until the mask swap is modelled (§3e). Returns
    /// `(ret, err, note)`. Both dispatch arms call this with the same `(num, args)` (symmetry rule 1).
    ///
    /// **M66 (D5).** A set may also hold descriptors only the host can answer: a connection to another program, an end of a pipe a child
    /// holds (when the set holds a socket, or `forward_poll_external` has it whole), and a listener, whose in-program clients are the
    /// model's and whose connections from outside are the host's (R-T6a). The model answers its own members; `host` says where the others'
    /// `revents` come from: record asks the host once, without waiting (`HostRevents::Look`), replay is handed what the recording's `Polled`
    /// note holds (`HostRevents::Recorded`, checked against the call's own members before anything changes). A call that finds nothing
    /// and has a timeout blocks as `BlockReason::Poll`, and those members join the watched set (`outside.rs`), so another program's answer
    /// is a wake that carries the host's `revents`. `note` is `Some` exactly when the call holds such a member and its arguments are valid
    /// enough for the host to have been asked: the host's answer, which replay compares with its own. A call that then fails (`select`'s
    /// `EBADF` for a descriptor that is not open) still carries it, on both sides, so a recording of it replays; a call that fails before
    /// the look (a bad length, a pointer that cannot be read) carries none. The rest is nothing recorded (R3): the answers are functions of
    /// guest memory, the guest clock, box state and that note. A note that does not fit the call replay made is refused with
    /// `POLL_NOTE_MISFIT` in front.
    pub fn guest_poll(&mut self, num: u64, args: [u64; 8], host: HostRevents) -> Result<PolledCall, String> {
        const EBADF: u64 = 9;
        const EFAULT: u64 = 14;
        const EINVAL: u64 = 22;
        // The longest pollfd array refused rather than guessed: unmeasured past it.
        const MAX_POLL_FDS: u32 = 4096;
        // `FD_SETSIZE`: `select` takes `nfds` up to it (t0 M7: 1025 is EINVAL).
        const FD_SETSIZE: i32 = 1024;
        let name = retrace_arch::syscall_display(num);
        let wall = |why: String| retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("{name} {why}"));
        let fail = |why: String| format!("{why}. args=[{}]", Self::fmt_args(args));
        let is_poll = matches!(num, retrace_arch::SYS_POLL | retrace_arch::SYS_POLL_NOCANCEL);
        // 1. The arguments, and the timeout in nanoseconds (None: infinite).
        let (spec, timeout_ns) = if is_poll {
            let (va, nfds, ms) = (args[0], args[1] as u32, args[2] as u32 as i32);
            if nfds > i32::MAX as u32 { return Ok((EINVAL, true, None)); }
            if nfds > MAX_POLL_FDS {
                return Err(fail(wall(format!("with nfds {nfds}: a longer array than the {MAX_POLL_FDS} entries \
                                              measured is not modelled"))));
            }
            let len = nfds as usize * 8;
            let raw = if len == 0 { vec![] } else {
                match self.read_va_checked(va, len) { Some(b) => b, None => return Ok((EFAULT, true, None)) }
            };
            if len > 0 && !self.prepare_reply(va, len) { return Ok((EFAULT, true, None)); }
            // Any negative timeout is infinite (t0 M7).
            (gkq::PollWait::Poll { va, raw }, (ms >= 0).then(|| ms as u64 * 1_000_000))
        } else {
            let nfds = args[0] as u32 as i32;
            let is_pselect = matches!(num, retrace_arch::SYS_PSELECT | retrace_arch::SYS_PSELECT_NOCANCEL);
            if is_pselect && args[5] != 0 {
                return Err(fail(wall(format!("with a signal mask at {:#x}: swapping the mask for the wait is not \
                                              modelled", args[5]))));
            }
            if !(0..=FD_SETSIZE).contains(&nfds) { return Ok((EINVAL, true, None)); }
            let timeout_ns: Option<u64> = if args[4] == 0 { None } else {
                let Some(t) = self.read_va_checked(args[4], 16) else { return Ok((EFAULT, true, None)) };
                let sec = i64::from_le_bytes(t[..8].try_into().unwrap());
                // A timeval's microseconds are 32 bits wide, a timespec's nanoseconds 64.
                // Ruling T4-timeout (pselbound.c, seltimeoutprobe.c): the kernel's own bounds. A
                // timeval is valid for 0 <= sec <= 100,000,000 and 0 <= usec < 1,000,000; a timespec
                // for 0 <= sec <= i32::MAX and 0 <= nsec <= 1,000,000,000 (1e9 itself is accepted).
                let (sub, unit, max_sec, max_sub) = if is_pselect {
                    (i64::from_le_bytes(t[8..].try_into().unwrap()), 1, i32::MAX as i64, 1_000_000_000)
                } else {
                    (i32::from_le_bytes(t[8..12].try_into().unwrap()) as i64, 1_000, 100_000_000, 999_999)
                };
                if !(0..=max_sec).contains(&sec) || !(0..=max_sub).contains(&sub) { return Ok((EINVAL, true, None)); }
                (sec as u64).checked_mul(1_000_000_000).and_then(|n| n.checked_add(sub as u64 * unit))
                    .ok_or_else(|| fail(wall("with a timeout that overflows nanoseconds".to_string())))
                    .map(Some)?
            };
            let nfds = nfds as usize;
            let len = nfds.div_ceil(32) * 4;
            let mut sets: [Vec<u8>; 3] = Default::default();
            for (i, set) in sets.iter_mut().enumerate() {
                let va = args[1 + i];
                if va == 0 { continue; }
                *set = match self.read_va_checked(va, len) { Some(b) => b, None => return Ok((EFAULT, true, None)) };
            }
            for i in 0..3 {
                if args[1 + i] != 0 && len > 0 && !self.prepare_reply(args[1 + i], len) { return Ok((EFAULT, true, None)); }
            }
            // The except set is never reported, but its descriptors must be valid (EBADF, sets untouched).
            for fd in 0..nfds {
                if Self::set_has(&sets[2], fd) && !self.fds.is_open(fd as u64) { return Ok((EBADF, true, None)); }
            }
            let [rset, wset, _] = sets;
            (gkq::PollWait::Select { nfds, vas: [args[1], args[2], args[3]], rset, wset, pselect: is_pselect }, timeout_ns)
        };
        // 1b. M66: the descriptors only the host answers. Record asks for them now; replay checks what the recording noted fits them.
        let members = self.poll_members(&spec);
        let answered: Vec<(u64, i16)> = match host {
            HostRevents::Look => self.poll_host_look(&members).map_err(fail)?,
            HostRevents::Recorded(v) => {
                outside::plan_polled(&members, &v, &format!("the recording's note for this {name}"))
                    .map_err(|m| format!("{POLL_NOTE_MISFIT}{}", fail(m)))?;
                v
            }
        };
        let note = (!members.is_empty()).then(|| answered.clone());
        // 2. The answers.
        let (rc, err, writes) = self.poll_answer(&name, &spec, &answered)?;
        // A call that fails here (`select`'s `EBADF` for a descriptor that is not open) still carries the note: record has looked at the host
        // by now, and replay's note must fit the call's members whether or not it then fails, or a recording that is valid would not replay.
        if err { return Ok((rc, true, note)); }
        // 3. Ready, or a poll that does not wait.
        if rc > 0 || timeout_ns == Some(0) {
            for (va, bytes) in &writes {
                self.write_va_committing(*va, bytes).map_err(|m| fail(format!("{name}: reply at {va:#x}: {m}")))?;
            }
            return Ok((rc, false, note));
        }
        // 4. Block. 24 MHz, so ns * 3 / 125 ticks (F6).
        let deadline = timeout_ns.map(|ns| self.now_guest().saturating_add(sleep::ns_to_ticks(ns)));
        self.gkq.set_poll_waiter(self.threads.current(), spec);
        self.threads.block(thread::BlockReason::Poll { deadline });
        Ok((0, false, note))
    }

    /// Is bit `fd` of the little-endian `fd_set` bytes `set` on? An empty (NULL) set has none.
    fn set_has(set: &[u8], fd: usize) -> bool { set.get(fd / 8).is_some_and(|b| b >> (fd % 8) & 1 != 0) }

    /// M53 §3e: what `spec` is answered now: `(ret, err, writes)`, the writes being `(guest VA, bytes)`
    /// for the array or sets. `err` is `select`'s `EBADF` for a closed descriptor, with no writes (the
    /// sets stay as passed). `Err` is the refusal of a descriptor that is not a guest pipe end, or of a
    /// `select` set that asks a pipe end for the other direction. Pure: it changes nothing.
    ///
    /// M66 (D5): `host` is the host's `revents` for the descriptors of `spec` only it answers
    /// (`GuestKqueues::poll_host_members`), as `(guest descriptor, revents)`; a descriptor it names no answer for reads as nothing ready.
    /// A connection to another program or a pipe a child holds is answered by it alone; a listener by the model's pending in-program
    /// clients and the host's part together (R-T6a). A `poll` entry takes the host's bits it asked for and the three the kernel always
    /// reports; a `select` takes a read for `POLLIN` and a write for `POLLOUT`, either for the end of the connection (`POLLHUP`), an error
    /// or an invalid descriptor, so that any `revents` the host reports for what a call asked is a descriptor it answers ready.
    fn poll_answer(&self, name: &str, spec: &gkq::PollWait, host: &[(u64, i16)]) -> Result<PollAnswer, String> {
        let not_pipe = |fd: u64, tail: String| retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
            "{name} on fd {fd}, {tail}"));
        let host_of = |fd: u64| host.iter().find(|h| h.0 == fd).map_or(0, |h| h.1);
        // The descriptors the host answers in this call, which says which ones the model has nothing for (R-FR-I1).
        let members = self.poll_members(spec);
        match spec {
            gkq::PollWait::Poll { va, raw } => {
                let mut out = raw.clone();
                let mut count = 0;
                for (i, e) in raw.chunks_exact(8).enumerate() {
                    let fd = i32::from_le_bytes(e[..4].try_into().unwrap());
                    let events = u16::from_le_bytes(e[4..6].try_into().unwrap());
                    // A negative descriptor is skipped, and its revents rewritten to 0 (t0 M7).
                    let revents = if fd < 0 { 0 } else if !self.fds.is_open(fd as u64) { retrace_arch::POLLNVAL } else {
                        let fd = fd as u64;
                        // The host's bits for this entry: what it asked for and the three always reported (`poll_reply_mask`).
                        let from_host = (host_of(fd) & outside::poll_reply_mask(events as i16)) as u16;
                        if self.gkq.answered_by_host_alone(fd, &members) { from_host } else {
                            self.gkq.poll_ready(fd, events).map_err(|t| not_pipe(fd, t))? | from_host
                        }
                    };
                    if revents != 0 { count += 1; }
                    out[i * 8 + 6..i * 8 + 8].copy_from_slice(&revents.to_le_bytes());
                }
                Ok((count, false, if raw.is_empty() { vec![] } else { vec![(*va, out)] }))
            }
            gkq::PollWait::Select { nfds, vas, rset, wset, .. } => {
                let len = nfds.div_ceil(32) * 4;
                let mut rout = vec![0u8; len];
                let mut wout = vec![0u8; len];
                let mut count = 0;
                for fd in 0..*nfds {
                    let (inr, inw) = (Self::set_has(rset, fd), Self::set_has(wset, fd));
                    if !inr && !inw { continue; }
                    if !self.fds.is_open(fd as u64) { return Ok((9, true, vec![])); }
                    // M66: what the host says of this member (nothing for one it does not answer), by the one rule the look wakes by.
                    let (hr, hw) = outside::select_host_ready(host_of(fd as u64), inr, inw);
                    // A connection to another program or a pipe a child holds has nothing in the model: the host's answer is all.
                    if self.gkq.answered_by_host_alone(fd as u64, &members) {
                        if hr { rout[fd / 8] |= 1 << (fd % 8); count += 1; }
                        if hw { wout[fd / 8] |= 1 << (fd % 8); count += 1; }
                        continue;
                    }
                    let st = self.gkq.pipe_state(fd as u64).map_err(|t| not_pipe(fd as u64, t))?;
                    if inr {
                        if st.write_end {
                            return Err(not_pipe(fd as u64, "a write end in the read set: not modelled".to_string()));
                        }
                        // T0-select: a socket end's read set is also ready on a closed peer. A listener is also ready for a connection
                        // the host holds (M66, R-T6a), and for the end of it the host reports.
                        if st.readable || (st.socket && st.other_closed) || hr { rout[fd / 8] |= 1 << (fd % 8); count += 1; }
                    }
                    if inw {
                        if !st.write_end && !st.socket {
                            return Err(not_pipe(fd as u64, "a read end in the write set: not modelled".to_string()));
                        }
                        // Unlike poll, a write end whose reader closed is writable (t0 M7), and so is a
                        // socket end whose peer closed (T0-select).
                        if st.writable || st.other_closed || hw { wout[fd / 8] |= 1 << (fd % 8); count += 1; }
                    }
                }
                let mut writes = vec![];
                for (i, bytes) in [rout, wout, vec![0u8; len]].into_iter().enumerate() {
                    if vas[i] != 0 && len > 0 { writes.push((vas[i], bytes)); }
                }
                Ok((count, false, writes))
            }
        }
    }

    /// M53 §3e: wake every thread blocked in `poll` or `select` that a pipe change made ready, in
    /// thread order, each with its answer written at the wake. After every call `note_fd_effects`
    /// models. A descriptor closed under a `select` wakes it with `EBADF`.
    fn wake_poll_waiters(&mut self) -> Result<(), String> {
        for (tid, spec) in self.gkq.poll_waiters() {
            // The model's members only: what the host holds for the others is not known here, and a wake of the host's own carries it.
            let (rc, err, writes) = self.poll_answer("poll or select", &spec, &[])?;
            if rc == 0 && !err { continue; }
            self.gkq.take_poll_waiter(tid);
            self.deliver_wake(tid, rc, err, &writes)?;
        }
        Ok(())
    }

    /// M53 §3e: `tid`'s `poll` or `select` reached its deadline: it answers 0, and the array's
    /// `revents` or the sets are cleared, as the kernel leaves them. Below the trace, so a refusal
    /// (K8's pending signal) panics with its text on both sides alike (R5).
    fn poll_timed_out(&mut self, tid: usize) {
        let spec = self.gkq.take_poll_waiter(tid).unwrap_or_else(|| panic!(
            "thread {tid} is blocked in poll or select, which records no such waiter"));
        let writes = match spec {
            gkq::PollWait::Poll { va, mut raw } => {
                for e in raw.chunks_exact_mut(8) { e[6..8].fill(0); }
                if raw.is_empty() { vec![] } else { vec![(va, raw)] }
            }
            gkq::PollWait::Select { nfds, vas, .. } => (0..3).filter(|&i| vas[i] != 0 && nfds > 0)
                .map(|i| (vas[i], vec![0u8; nfds.div_ceil(32) * 4])).collect(),
        };
        self.deliver_wake(tid, 0, false, &writes).unwrap_or_else(|m| panic!("{m}"));
    }

    /// M48 §3e (P1): the psynch condition-variable calls, emulated and never forwarded. Forwarded, a
    /// psynch call acts on the HOST's psynch state keyed by retrace's own addresses, blocking or
    /// waking the recorder. The semantics are `psynch.rs`'s port of libpthread-539.100.4 (plan F1).
    /// This method dispatches by number, gives a timed `cvwait` its deadline on the queue
    /// `schedule_after_block` serves (`BlockReason::Cv`), blocks the caller, and writes each woken
    /// thread's word where that thread will read it (`deliver_wake`).
    ///
    /// Returns the caller's own `x0`, with carry always clear: the word a call answers at once, or 0
    /// for a `cvwait` that blocks, whose real answer comes at its wake. `Err` is the refusal,
    /// `M48: psynch …` (T5-d) or `M48: a signal is pending on thread …` (T5-e), raised before the
    /// model or the thread table changes. Both dispatch arms call this with the same `(num, args)`
    /// (symmetry rule 1), and nothing is recorded (R3): every word is a pure function of box state.
    ///
    /// M52 §3f adds the firstfit mutex pair: a `psynch_mutexwait` that queues blocks as
    /// `BlockReason::Mutex` (its answer, like a `cvwait`'s, comes at the wake), and a
    /// `psynch_mutexdrop` answers 0 and wakes the head of the queue, if any. Nothing is written into
    /// the mutex: its words reach the guest only as returns.
    pub fn guest_psynch(&mut self, num: u64, args: [u64; 8]) -> Result<u64, String> {
        let tid = self.threads.current();
        let mut next = self.psynch.clone();
        let (out, deadline) = match num {
            retrace_arch::SYS_PSYNCH_CVWAIT => {
                // The clock is read only for a timed wait, at the call
                // (kern_synch.c:_psynch_cvwait's clock_absolutetime_interval_to_deadline).
                let ticks = psynch::timeout_ticks(args[6], args[7])?;
                let out = next.cvwait(args, tid)?;
                (out, ticks.map(|t| self.now_guest().saturating_add(t)))
            }
            // M52 §3f: the firstfit mutex pair. A wait that queues blocks on the mutex's address with
            // no deadline; a drop wakes the head of the queue or preposts (`Psynch::mutexdrop`).
            retrace_arch::SYS_PSYNCH_MUTEXWAIT => (next.mutexwait(args, tid)?, None),
            retrace_arch::SYS_PSYNCH_MUTEXDROP => (next.mutexdrop(args)?, None),
            retrace_arch::SYS_PSYNCH_CVSIGNAL => (next.cvsignal(args)?, None),
            retrace_arch::SYS_PSYNCH_CVBROAD => (next.cvbroad(args, self.threads.len())?, None),
            _ => return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "psynch {} ({num}) is not modelled: only psynch_cvwait, psynch_cvsignal, \
                 psynch_cvbroad and the firstfit psynch_mutexwait/psynch_mutexdrop are, the calls the \
                 walks measured (plan P4). args {}",
                psynch::call_name(num), Self::fmt_args(args)))),
        };
        // T5-e: a woken thread with a signal pending would leave it where assert_no_stranded_signals
        // cannot see it, M18's semaphore posture. Checked for every woken thread before anything
        // changes; `deliver_wake` re-checks each as it wakes it.
        for w in &out.woken {
            let pending = self.threads.pending_of(w.tid);
            if pending != 0 {
                return Err(retrace_arch::wall(retrace_arch::WallCategory::Signals, format!(
                    "a signal is pending on thread {} (set {pending:#x}), which this {} would wake. The \
                     saved context of a thread blocked in psynch_cvwait or psynch_mutexwait is unmeasured, so a delivery there \
                     would be a guess; measure it (the blockedctx.rs shape) before allowing this.",
                    w.tid, psynch::call_name(num))));
            }
        }
        self.psynch = next;
        for w in &out.woken {
            self.deliver_wake(w.tid, w.word as u64, false, &[])?;
        }
        match out.ret {
            psynch::Ret::Word(word) => Ok(word as u64),
            psynch::Ret::Block => {
                self.threads.block(if num == retrace_arch::SYS_PSYNCH_MUTEXWAIT {
                    thread::BlockReason::Mutex { addr: args[0] }
                } else {
                    thread::BlockReason::Cv { addr: args[0], deadline }
                });
                Ok(0)
            }
        }
    }

    /// M48 §3e: thread `tid`'s timed `psynch_cvwait` on `addr` reached its deadline. The answer is
    /// the port's timeout branch (`Psynch::time_out`): the waiter leaves the queue, S counts it, and
    /// the errno word carries `ECVCLEARED` or `ECVPREPOST` when that balances or empties the queue.
    /// It is delivered with carry set, onto the vCPU when `tid` is the current thread (Review Focus
    /// 2: node's `{0, 1 ns}` waits are woken in the very schedule that blocked them). Below the
    /// trace, so a refusal panics with its text on both sides (R5).
    fn cv_timed_out(&mut self, tid: usize, addr: u64) {
        let out = self.psynch.time_out(addr, tid);
        self.deliver_wake(tid, out.word, true, &[]).unwrap_or_else(|m| panic!("{m}"));
        for w in &out.woken {
            self.deliver_wake(w.tid, w.word as u64, false, &[]).unwrap_or_else(|m| panic!("{m}"));
        }
    }

    /// M49 §3f S3 (R6): `__semwait_signal` (334), emulated and never forwarded. Forwarded, it sleeps
    /// the recorder for real on a host semaphore while the guest clock stands still. Admits the call
    /// or refuses it by value (`SleepModel::admit`, S4) before reading the clock, then blocks the
    /// current thread until `now_guest() + ticks` (`BlockReason::Sleep`). `schedule_after_block`
    /// runs any runnable thread first and otherwise jumps the clock to the earliest deadline, so a
    /// sleep takes no host time; the wake (`sleep_timed_out`) writes `ETIMEDOUT` with the carry set,
    /// which libc's `nanosleep` reads as a completed sleep.
    ///
    /// Returns 0, the landmark's own return: the real answer comes at the wake. Both dispatch arms
    /// call this with the same `(num, args)` (symmetry rule 1), and nothing is recorded: the
    /// deadline and the wake are pure functions of box state (rule 2).
    ///
    /// An admitted call's `cond_sem` is remembered (Ruling T5-I2): a semaphore trap or a
    /// `semaphore_destroy` on it is refused from then on (`check_sleep_semaphore`).
    pub fn guest_semwait_signal(&mut self, num: u64, args: [u64; 8]) -> Result<u64, String> {
        let ticks = self.sleep.admit(num, args)?;
        self.sleep.note_sleep(args[0] as u32);
        let deadline = self.now_guest().saturating_add(ticks);
        self.threads.block(thread::BlockReason::Sleep { deadline });
        Ok(0)
    }

    /// M53 §3f: `setitimer` (83), **modelled, never forwarded**: forwarded, it would arm the
    /// RECORDER's own timer and its SIGALRM would end the recording (C5). Only `ITIMER_REAL` exists;
    /// `ITIMER_VIRTUAL` and `ITIMER_PROF` count CPU time, which the synthetic clock does not have, so
    /// they are refused by value though native accepts them (t0 M8). Answers, from t0 M8:
    /// - `which` > 2 is `EINVAL` for both calls, before anything is read;
    /// - the new value is read through `read_va_checked` (`EFAULT`), and xnu's `itimerfix` bounds apply
    ///   to both halves (`EINVAL`: seconds outside 0..=100,000,000 or microseconds outside 0..1,000,000);
    /// - the old value is written through `prepare_reply` (`EFAULT`, checked before the timer changes);
    /// - a NULL new value is `getitimer` on the old pointer, as 4.4BSD's and xnu's `setitimer` do
    ///   (inferred from that source, unmeasured: no probe passes a NULL `itv`).
    ///
    /// Returns `(ret, err)`. Both dispatch arms call this with the same `(num, args)` (symmetry rule 1)
    /// and nothing is recorded (halt H5): the timer is box state rebuilt from the guest's own calls.
    pub fn guest_setitimer(&mut self, args: [u64; 8]) -> Result<(u64, bool), String> {
        let which = args[0] as u32;
        if which as u64 > retrace_arch::ITIMER_PROF { return Ok((EINVAL, true)); }
        self.itimer_which(which, "setitimer (syscall 83)")?;
        if args[1] == 0 { return self.guest_getitimer([args[0], args[2], 0, 0, 0, 0, 0, 0]); }
        let Some(raw) = self.read_va_checked(args[1], timer::ITIMERVAL_BYTES) else { return Ok((retrace_arch::EFAULT, true)) };
        let tv = |at: usize| (i64::from_le_bytes(raw[at..at + 8].try_into().unwrap()),
                              i32::from_le_bytes(raw[at + 8..at + 12].try_into().unwrap()));
        let (Some(interval), Some(value)) = (timer::timeval_ticks(tv(0).0, tv(0).1), timer::timeval_ticks(tv(16).0, tv(16).1))
            else { return Ok((EINVAL, true)) };
        if args[2] != 0 && !self.prepare_reply(args[2], timer::ITIMERVAL_BYTES) { return Ok((retrace_arch::EFAULT, true)); }
        let now = self.now_guest();
        let (old_value, old_interval) = self.itimer.arm(now, value, interval);
        if args[2] != 0 {
            self.write_va_committing(args[2], &timer::itimerval_bytes(old_interval, old_value))
                .map_err(|m| format!("setitimer: the old value at {:#x}, which prepare_reply passed: {m}", args[2]))?;
        }
        Ok((0, false))
    }

    /// M53 §3f: `getitimer` (86): the time left and the interval as set, written to `args[1]`. See
    /// `guest_setitimer` for the refusals and the symmetry argument.
    pub fn guest_getitimer(&mut self, args: [u64; 8]) -> Result<(u64, bool), String> {
        let which = args[0] as u32;
        if which as u64 > retrace_arch::ITIMER_PROF { return Ok((EINVAL, true)); }
        self.itimer_which(which, "getitimer (syscall 86)")?;
        if !self.prepare_reply(args[1], timer::ITIMERVAL_BYTES) { return Ok((retrace_arch::EFAULT, true)); }
        let (value, interval) = self.itimer.remaining(self.now_guest());
        self.write_va_committing(args[1], &timer::itimerval_bytes(interval, value))
            .map_err(|m| format!("getitimer: the value at {:#x}, which prepare_reply passed: {m}", args[1]))?;
        Ok((0, false))
    }

    /// `which` is 0..=2 here: `ITIMER_REAL` passes; the CPU-time timers are a wall by value.
    fn itimer_which(&self, which: u32, call: &str) -> Result<(), String> {
        if which as u64 == retrace_arch::ITIMER_REAL { return Ok(()); }
        let name = if which as u64 == retrace_arch::ITIMER_VIRTUAL { "ITIMER_VIRTUAL" } else { "ITIMER_PROF" };
        Err(retrace_arch::wall(retrace_arch::WallCategory::Signals, format!(
            "{call} with {name}: it counts CPU time, which the synthetic clock does not have; only \
             ITIMER_REAL is modelled")))
    }

    /// M53 §3f: `sigsuspend` (111, 410): install the call's mask (BY VALUE in `x0`, t0 M8) and remember
    /// the mask the call found, as the frame mask the handler's `sigreturn` restores (xnu's
    /// `uu_oldmask`). Nothing blocks yet: the caller first asks whether a pending signal the new mask
    /// lets through returns at once, and otherwise calls `sigsuspend_block`. Both arms make both calls
    /// in the same order with the same arguments (symmetry rule 1).
    pub fn guest_sigsuspend(&mut self, args: [u64; 8]) -> Result<(), String> {
        let cur = self.threads.current();
        let old = self.threads.set_mask_of(cur, retrace_arch::SIG_SETMASK, args[0] as u32);
        self.threads.set_frame_mask(cur, old);
        Ok(())
    }

    /// M53 §3f: block the current thread in the `sigsuspend` `guest_sigsuspend` started. The landmark
    /// returns 0 and the real answer, `EINTR` after the handler, comes at the wake.
    pub fn sigsuspend_block(&mut self) {
        let cur = self.threads.current();
        let saved_mask = self.threads.frame_mask_of(cur)
            .expect("sigsuspend_block without guest_sigsuspend: the frame mask is the pre-call mask");
        self.threads.block(thread::BlockReason::SigSuspend { saved_mask });
    }

    /// M53 §3f (Ruling T0-H4, t0 M8): the thread a process-directed signal reaches. Native delivers
    /// `kill(getpid(), sig)` and the timer's SIGALRM to the MAIN thread, never to the caller, whenever
    /// main does not mask it (every shape of t0 M8 and `alarm_dyn target`). xnu scans the process's
    /// threads oldest first for one that does not block the signal (`get_signalthread`), so a main
    /// that masks it hands it to the first worker that does not (`alarm_dyn target`, a worker created
    /// BEFORE main masked: the handler runs on the worker; the t0 probe's rows that read "pending on
    /// main with an unmasked worker running" had made that worker after the mask, so it inherited it).
    /// When every live thread masks it the signal stays pending on main (M16's masked pend). If main
    /// has exited and every other thread masks it, native's process-wide pending set is unmodelled, so
    /// that is refused by value.
    pub fn process_signal_target(&self, sig: u64) -> usize {
        let candidate = (0..self.threads.len()).find(|&t|
            !matches!(self.threads.state_of(t), thread::ThreadState::Exited(_)) && !self.threads.is_blocked_for(t, sig));
        if let Some(t) = candidate { return t; }
        if matches!(self.threads.state_of(0), thread::ThreadState::Exited(_)) {
            retrace_arch::refuse!(Signals, "a process-directed signal ({}) with the main thread exited and every other \
                thread masking it: natively it stays pending on the process, which retrace does not model",
                retrace_arch::signal_name(sig));
        }
        0
    }

    /// M53 §3f (Ruling T5-badsig, t0 badsigprobe): `kill` and `__pthread_kill` answer `EINVAL` for a
    /// signal outside 0..=31 (`int` in `x1`: -1 arrives as 0xffffffff), before any target logic. Both
    /// dispatch arms ask this one function (symmetry rule 1).
    pub fn invalid_signal(sig: u64) -> bool { sig as u32 > 31 }

    /// M53 §3f, M55 §3h: what raising `sig` on `tid` does, as the one answer the `kill` and
    /// `__pthread_kill` arms (record and replay) and the timer share. In order:
    /// 1. a masked signal pends, for every state (M16);
    /// 2. one that is ignored or defaults to ignore is discarded, and one that defaults to ending the
    ///    process ends it, **whatever state the target is in**: natively no thread needs to run for
    ///    either (M55 t0 `pipethread term`);
    /// 3. a handler by state: a sleep, `sigsuspend`, semaphore wait or `kevent` is ended by it
    ///    (`Interrupt`); `Join`, `Wait` and `Yield` pend until their wake (M17); `Cv`, `Mutex`,
    ///    `Poll`, `Parked` and the three socket waits are refused (`Refuse`); a runnable thread takes it (`Deliver`).
    pub fn classify_raise(&self, tid: usize, sig: u64) -> RaiseKind {
        if self.threads.is_blocked_for(tid, sig) { return RaiseKind::Pend; }
        match self.sigtable.action(sig).disp {
            Disposition::Ign => return RaiseKind::Ignore,
            Disposition::Dfl => return match retrace_arch::default_action(sig) {
                retrace_arch::DefaultAction::Ignore => RaiseKind::Ignore,
                retrace_arch::DefaultAction::Terminate => RaiseKind::Terminate,
            },
            Disposition::Handler(_) => {}
        }
        use thread::BlockReason as B;
        match self.threads.state_of(tid) {
            thread::ThreadState::Blocked(B::Sleep { .. } | B::SigSuspend { .. } | B::Sem { .. } | B::Kevent { .. }) =>
                RaiseKind::Interrupt,
            thread::ThreadState::Blocked(B::Cv { .. } | B::Mutex { .. } | B::Poll { .. } | B::Parked
                | B::SockAccept { .. } | B::SockRecv { .. } | B::SockSend { .. }) => RaiseKind::Refuse,
            thread::ThreadState::Blocked(_) => RaiseKind::Pend,
            _ => RaiseKind::Deliver,
        }
    }

    /// M55 §3h: the text of the wall for a `RaiseKind::Refuse`, which both raise arms and the timer give
    /// the same words (the arms as `wall`, the timer through `refuse!`).
    pub fn refuse_raise_text(&self, tid: usize, sig: u64) -> String {
        use thread::BlockReason as B;
        // M65 §3e: a socket call's interruption or restart is a different gap from the others' return words.
        if matches!(self.threads.state_of(tid), thread::ThreadState::Blocked(B::SockAccept { .. } | B::SockRecv { .. } | B::SockSend { .. })) {
            let call = self.parked_call(tid).and_then(retrace_arch::syscall_name).unwrap_or("a socket call");
            return format!("a handled signal ({}) to thread {tid}, blocked in {call} on a socket: whether the call is \
                interrupted or restarted is not modelled", retrace_arch::signal_name(sig));
        }
        let call = match self.threads.state_of(tid) {
            thread::ThreadState::Blocked(B::Cv { .. }) => "psynch_cvwait",
            thread::ThreadState::Blocked(B::Mutex { .. }) => "psynch_mutexwait",
            thread::ThreadState::Blocked(B::Poll { .. }) => "poll, select or pselect",
            thread::ThreadState::Blocked(B::Parked) => "workq_kernreturn (a parked workqueue thread)",
            s => panic!("refuse_raise_text for thread {tid}, which is {s:?}"),
        };
        format!("a handled signal ({}) to thread {tid}, blocked in {call}: delivery there is not modelled. \
            The kernel's return for that wait carries an effect (a condition variable's sequence word, a \
            mutex's state) that retrace does not reproduce, and a delivery over it would leave the program \
            reading a wait it never finished.", retrace_arch::signal_name(sig))
    }

    /// M53 §3f (C2): end `tid`'s sleep or `sigsuspend` for a signal about to be delivered to it. The
    /// thread's return becomes `-1`/`EINTR` (`x0` 4, carry set; t0 M8) in the context the handler's
    /// frame is then built from, so `sigreturn` lands on that return. Called by the `Interrupt` arms of
    /// the raise paths and the timer, ahead of `deliver_signal_to`, on both sides alike.
    pub fn interrupt_for_signal(&mut self, tid: usize) {
        // M55 §3h: a `kevent` waiter leaves its kqueue's slot without consuming an event; a semaphore
        // waiter is just its thread's state (the count is the box's `Semaphores`, which a wait that
        // never completed did not touch).
        let sem = match self.threads.state_of(tid) {
            thread::ThreadState::Blocked(thread::BlockReason::Kevent { kq, .. }) => {
                self.gkq.take_waiter(kq).filter(|w| w.tid == tid).unwrap_or_else(|| panic!(
                    "thread {tid} is blocked in kevent on kq {kq}, which records no such waiter"));
                false
            }
            thread::ThreadState::Blocked(thread::BlockReason::Sem { .. }) => true,
            _ => false,
        };
        self.threads.interrupt(tid);
        if sem {
            // T0-carry: a mach trap leaves the carry as the thread entered it; only `x0` (KERN_ABORTED)
            // is written, and the frame's PSTATE is the entry state untouched.
            if tid == self.threads.current() {
                self.vcpu.set_reg(reg::x(0), retrace_arch::KERN_ABORTED).unwrap();
            } else {
                self.threads.ctx_mut(tid).regs.x[0] = retrace_arch::KERN_ABORTED;
            }
        } else if tid == self.threads.current() {
            self.complete_syscall_before_delivery(retrace_arch::EINTR, true);
        } else {
            let ctx = self.threads.ctx_mut(tid);
            ctx.regs.x[0] = retrace_arch::EINTR;
            ctx.regs.cpsr |= retrace_arch::PSTATE_C;
            self.complete_saved_syscall_before_delivery(tid, true);
        }
    }

    /// M53 §3f: raise `ITIMER_REAL`'s SIGALRM if it has expired. Called where the clock is next
    /// consulted, never mid-window: at a landmark finish (`settle_schedule`) and in
    /// `schedule_after_block`, before and after its idle jump. A box with no timer armed reads no
    /// clock. Below the trace (symmetry rule 2): the decision is a pure function of box state, so
    /// record and replay raise it at the same point and nothing is recorded. The handler's frame is
    /// built by `deliver_signal_to` exactly as a caught `kill`'s is.
    ///
    /// Limit: there is no preemption, so a thread that spins without a landmark never lets it fire.
    fn fire_itimer(&mut self) {
        if self.itimer.deadline().is_none() { return; }
        let now = self.now_guest();
        if !self.itimer.is_due(now) { return; }
        let sig = retrace_arch::SIGALRM;
        let target = self.process_signal_target(sig);
        // Final-review I2: a landmark that has just redirected the running thread into a handler (a
        // caught self-raise, a `sigprocmask` unmask that materialises a pending signal, `sigsuspend`'s
        // immediate path) leaves the live PC at the handler's trampoline while ELR_EL1 is still the
        // post-`svc` address. A second frame built from ELR would drop that handler. So the expiry is
        // left unconsumed and the check re-armed: SIGALRM fires at the NEXT landmark. Natively the
        // kernel nests SIGALRM's frame over the first handler at that return; here SIGALRM's handler
        // runs after the first handler's next landmark, so its order relative to the first handler can
        // differ. It cannot loop: the re-armed check is consumed by the next settle, and a plain return
        // has PC == ELR.
        if target == self.threads.current() && self.classify_raise(target, sig) == RaiseKind::Deliver {
            let pc = self.vcpu.get_reg(reg::PC).unwrap();
            let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
            if pc != elr {
                self.itimer.note_landmark();
                return;
            }
        }
        self.itimer.due(now);
        match self.classify_raise(target, sig) {
            RaiseKind::Pend => self.threads.pend(target, sig),
            RaiseKind::Ignore => {}
            RaiseKind::Terminate => self.itimer.set_terminal(sig),
            // M55 §3h: the timer's SIGALRM has no error channel here, so it is `refuse!`.
            RaiseKind::Refuse => { let text = self.refuse_raise_text(target, sig); retrace_arch::refuse!(Signals, "{}", text) }
            RaiseKind::Interrupt => {
                self.interrupt_for_signal(target);
                self.deliver_signal_to(target, sig, retrace_arch::SI_USER, 0, 0, 0);
            }
            RaiseKind::Deliver => {
                // The running thread has just returned from its landmark: its frame must say so. The
                // return's carry is in the live CPSR, and `deliver_signal_to` reads SPSR_EL1.
                if target == self.threads.current() {
                    let cpsr = self.vcpu.get_reg(reg::CPSR).unwrap();
                    let spsr = self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap();
                    self.vcpu.set_sys(sysreg::SPSR_EL1, (spsr & !retrace_arch::PSTATE_C) | (cpsr & retrace_arch::PSTATE_C)).unwrap();
                }
                self.deliver_signal_to(target, sig, retrace_arch::SI_USER, 0, 0, 0);
            }
        }
    }

    /// M53 §3f: a timer fire whose default action ends the process is handed to the recorder as the
    /// `kill(getpid(), sig)` it is: a `Stop::Syscall` that retires nothing, which record's raise arm
    /// ends the recording at (`Event::Signal`) and replay's mirror consumes the same way. `run()` and
    /// `step()` both return it ahead of the guest's next instruction.
    fn timer_terminal_stop(&mut self) -> Option<Stop> {
        let sig = self.itimer.take_terminal()?;
        let mut args = [0u64; 8];
        args[0] = std::process::id() as u64;
        args[1] = sig;
        Some(Stop::Syscall { num: retrace_arch::SYS_KILL, args })
    }

    /// C6: D1's clause for each thread blocked in `sigsuspend`, which nothing can now signal.
    fn sigsuspend_clause(&self) -> String {
        (0..self.threads.len())
            .filter(|&t| matches!(self.threads.state_of(t), thread::ThreadState::Blocked(thread::BlockReason::SigSuspend { .. })))
            .map(|t| format!("; thread {t} waits in sigsuspend for a signal nothing can send"))
            .collect()
    }

    /// M49 §3f S2: `port` answers for clock `clock_id`, learned from a successful
    /// `host_get_clock_service` (206) reply. Both Forward arms call this after the reply lands, with
    /// the clock id read from the request before the forward and the port read from the reply.
    pub fn learn_clock_port(&mut self, port: u64, clock_id: u32) { self.sleep.learn_clock_port(port, clock_id); }

    /// M49 Ruling T5-I2: refuse `call` on `port` if an admitted `__semwait_signal` used it as its
    /// `cond_sem` (`SleepModel::check_sleep_semaphore`). Both Forward arms call this for a
    /// `semaphore_destroy` (3419) before the forward; the semaphore traps call it themselves.
    pub fn check_sleep_semaphore(&self, call: &str, port: u32) -> Result<(), String> {
        self.sleep.check_sleep_semaphore(call, port)
    }

    /// M49 §3f S2 (R7): `clock_get_time` (Mach message 1000) on `port`, answered from the guest
    /// clock as `(tv_sec, tv_nsec)`. Only a SYSTEM_CLOCK port the guest learned from a 206 reply is
    /// answered. The reading moves no clock: the 1000 is a message, not a timebase read.
    pub fn guest_clock_get_time(&self, port: u64) -> Result<(u32, i32), String> {
        match self.sleep.clock_of(port) {
            Some(sleep::SYSTEM_CLOCK) => Ok(sleep::timespec_of_ticks(self.now_guest())),
            Some(sleep::CALENDAR_CLOCK) => Err(retrace_arch::wall(retrace_arch::WallCategory::MachMessages, format!(
                "clock_get_time on port {port:#x}, a CALENDAR_CLOCK (1) port: wall time is not \
                 modelled; only SYSTEM_CLOCK (0) is answered, from the guest clock"))),
            Some(id) => Err(retrace_arch::wall(retrace_arch::WallCategory::MachMessages, format!(
                "clock_get_time on port {port:#x}, clock id {id}: only SYSTEM_CLOCK (0) is answered"))),
            None => Err(retrace_arch::wall(retrace_arch::WallCategory::MachMessages, format!(
                "clock_get_time to port {port:#x}, which no host_get_clock_service (206) reply \
                 named. Only a SYSTEM_CLOCK port the guest learned is answered"))),
        }
    }

    /// M49 §3f S3: thread `tid`'s sleep reached its deadline. The answer is the kernel's for an
    /// unsignalled timeout, `ETIMEDOUT` (60) with the carry set (native, `sleep_dyn raw`), onto
    /// the vCPU when `tid` is the current thread (a 0-tick sleep wakes in the schedule that blocked
    /// it). A signal pending on the sleeper aborts here instead (S5, R9), as M18's semaphore and
    /// M48's psynch waits do: the saved context of a thread blocked in `__semwait_signal` is
    /// unmeasured, and EINTR is M50's. Below the trace, so it panics on both sides alike.
    fn sleep_timed_out(&mut self, tid: usize) {
        // M53 §3f (C2): a deliverable signal ends the sleep when it arrives (`interrupt_for_signal`), so
        // none can be pending here; a MASKED one stays pending and the timeout answers as usual (t0 M8).
        let pending = self.threads.pending_of(tid) & !self.threads.mask_of(tid);
        if pending != 0 {
            retrace_arch::refuse!(Threads, "sleep of thread {tid} reached its deadline with a deliverable signal \
                    pending (set {pending:#x}), which ending the sleep should have taken at its arrival. \
                    A signal pended in a handler and unmasked by its `sigreturn` is not materialised there, and a \
                    later sleep of this thread then reaches its deadline with it still pending; that case is unmodelled.");
        }
        self.deliver_wake(tid, retrace_arch::ETIMEDOUT, true, &[]).unwrap_or_else(|m| panic!("{m}"));
    }

    /// M53 §3g: `flock(fd, op)` (131), forwarded with `LOCK_NB` added, so the recorder never waits for
    /// a lock. The host kernel answers as it would for the program (`EWOULDBLOCK`, 35, when another
    /// descriptor holds the lock), and a call that did not itself ask for `LOCK_NB` and got that
    /// answer is one that natively WAITS, which is a wall (R6): the one holder that could release it
    /// is another descriptor of this program, and a wait is a block no schedule here models.
    ///
    /// The descriptor is translated by `forward_and_diff`, as for every forwarded call. Returns
    /// `(ret, err)`; the record arm appends it under the guest's own `args` (C4), which is all replay's
    /// generic dispatch needs. `Err` is the wall, for `wall_or_bug`.
    pub fn forward_flock(&mut self, args: [u64; 8]) -> Result<(u64, bool), String> {
        let mut host = args;
        host[1] |= retrace_arch::LOCK_NB;
        let (ret, _ret1, err, _writes) = self.forward_and_diff(retrace_arch::SYS_FLOCK, host);
        if err && ret == retrace_arch::EWOULDBLOCK && args[1] & retrace_arch::LOCK_NB == 0 {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!(
                "flock (syscall 131) on fd {} would wait for a lock another descriptor or process holds", args[0] as u32)));
        }
        Ok((ret, err))
    }

    /// M55 §3b, §3c: the socket calls the model cannot answer, refused by value **before any forward**.
    /// Record-only: a refusal ends the recording at its wall, so replay never reaches one.
    ///
    /// - `socketpair(AF_UNIX, SOCK_DGRAM, *)`: only a stream pair is modelled. Every other shape is
    ///   forwarded, and native's errno comes back (a shape that succeeds anyway is refused after the
    ///   forward, in `forward_and_diff`);
    /// - on a guest socket end: `shutdown`, `sendmsg` with control data (an `SCM_RIGHTS` descriptor
    ///   would be a host number), `sendmsg_x`, and `setsockopt` of `SO_SNDBUF`, `SO_RCVBUF`,
    ///   `SO_SNDLOWAT` or `SO_RCVLOWAT`, because the model's constants would go stale.
    pub fn socket_refusal(&self, num: u64, args: [u64; 8]) -> Option<String> {
        const SOL_SOCKET: u64 = 0xffff;
        const AF_UNIX: u8 = 1;
        const SOCK_DGRAM: u32 = 2;
        let wall = |why: String| retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!(
            "{why}. syscall {num} args=[{}]", Self::fmt_args(args)));
        if num == retrace_arch::SYS_SOCKETPAIR && args[0] == 1 && args[1] == 2 {
            return Some(wall("socketpair of SOCK_DGRAM: only a stream pair is modelled".to_string()));
        }
        // M65: a `bind` is the first call on a fresh socket, so these apply to any descriptor. A Unix-domain
        // path would be a host path, and a datagram socket has no model.
        if num == retrace_arch::SYS_BIND {
            if self.read_va_checked(args[1], 2).is_some_and(|sa| sa[1] == AF_UNIX) {
                return Some(wall("bind of a Unix-domain socket path: a listener is modelled for TCP over IPv4 and IPv6 only".to_string()));
            }
            if self.gkq.socket_type(args[0]).is_some_and(|(_, t)| t == SOCK_DGRAM) {
                return Some(wall(format!("bind of a datagram socket (fd {}): only stream sockets are modelled", args[0])));
            }
            return None;
        }
        if !matches!(num, 134 | 481 | 28 | 402 | retrace_arch::SYS_SETSOCKOPT) { return None; }
        if !matches!(self.gkq.kind_of(args[0]), gkq::FdKind::Sock(_)) { return None; }
        // M65 (R-T3-shutdown): the model keeps `shutdown` for a TCP end; a socket-pair end still refuses it.
        if num == 134 && self.gkq.io_end(args[0]).is_some_and(|e| e.tcp) { return None; }
        let call = match num {
            134 => "shutdown".to_string(),
            481 => "sendmsg_x".to_string(),
            28 | 402 => {
                // struct msghdr: msg_control at 32, msg_controllen (u32) at 40.
                // F-5: the msghdr's iovec is a nested guest pointer the forward never translates (the host
                // answers EFAULT), so every `sendmsg` on a guest socket end is refused by value. A successor
                // translates it with M53's iovec spans.
                "sendmsg (its msghdr iovec is not translated)".to_string()
            }
            _ => {
                let name = match (args[1], args[2]) {
                    (SOL_SOCKET, 0x1001) => "SO_SNDBUF",
                    (SOL_SOCKET, 0x1002) => "SO_RCVBUF",
                    (SOL_SOCKET, 0x1003) => "SO_SNDLOWAT",
                    (SOL_SOCKET, 0x1004) => "SO_RCVLOWAT",
                    _ => return None,
                };
                // M65: a TCP end's buffer sizes are the model's constants, so changing the host's would desynchronise them.
                if self.gkq.io_end(args[0]).is_some_and(|e| e.tcp) {
                    return Some(wall(format!("setsockopt {name} on a TCP connection inside the program (fd {}): \
                        the model's buffer sizes would no longer match the host's", args[0])));
                }
                format!("setsockopt {name}")
            }
        };
        Some(wall(format!("{call} on guest socket fd {} is not modelled", args[0])))
    }

    /// M55 §3g: the total length of the iovec array at `va` with `cnt` entries, or `None` if it cannot be read
    /// (the call then answers its own error, and is no wait).
    fn iov_total(&self, va: u64, cnt: u64) -> Option<u64> {
        let cnt = cnt as i32;
        if cnt <= 0 || cnt as u64 > retrace_arch::IOV_MAX { return None; }
        let arr = self.read_va_checked(va, cnt as usize * 16)?;
        Some(iov::decode(&arr).iter().fold(0u64, |t, &(_, l)| t.saturating_add(l)))
    }

    /// M55 §3g: a blocking read or write on a guest pipe or socket end that would wait for another thread is
    /// a wall, never a hang. The forwarded call would block retrace's only thread, and the worker that
    /// could end the wait could never run. Called before any forward, by record's generic and iovec arms
    /// and by replay's mirrors of them (symmetry rule 1); a recording that holds such a call does not exist.
    ///
    /// - read family (`read`, `readv`, `recvfrom`, `recvmsg`): the end is blocking, the call has no
    ///   `MSG_DONTWAIT`, its length is not 0, nothing is unread and the other side is open;
    /// - write family (`write`, `writev`, `sendto`, `sendmsg`): the same, with the other side open and the write
    ///   longer than `capacity - held` (T0-blockwrite: 65536 for a pipe, 8192 for a socket direction).
    ///
    /// A lost count refuses with the existing lost text rather than guess.
    pub fn would_block(&self, num: u64, args: [u64; 8]) -> Result<(), String> {
        enum Len { Direct(u64), Iov(u64, u64), Msg(u64) }
        let (read, flags, len) = match num {
            retrace_arch::SYS_READ | retrace_arch::SYS_READ_NOCANCEL => (true, 0, Len::Direct(args[2])),
            SYS_READV | SYS_READV_NOCANCEL => (true, 0, Len::Iov(args[1], args[2])),
            29 | 403 => (true, args[3], Len::Direct(args[2])),
            27 | 401 => (true, args[2], Len::Msg(args[1])),
            // M65 (R-T3-398): the pair is by name; 398 is `open_nocancel`, and 397 is `write_nocancel`.
            retrace_arch::SYS_WRITE | retrace_arch::SYS_WRITE_NOCANCEL => (false, 0, Len::Direct(args[2])),
            SYS_WRITEV | SYS_WRITEV_NOCANCEL => (false, 0, Len::Iov(args[1], args[2])),
            133 | 413 => (false, args[3], Len::Direct(args[2])),
            28 | 402 => (false, args[2], Len::Msg(args[1])),
            _ => return Ok(()),
        };
        let Some(e) = self.gkq.io_end(args[0]) else { return Ok(()) };
        // M63 §6b: an end of a pipe a child holds is a real wait for a real process, forwarded and replayed like a
        // file's, never a wall; the model keeps no count for it.
        if e.external { return Ok(()); }
        if e.nonblock || flags & MSG_DONTWAIT != 0 || !e.other_open { return Ok(()); }
        if (read && !e.readable) || (!read && !e.writable) { return Ok(()); }
        let len = match len {
            Len::Direct(n) => n,
            Len::Iov(va, cnt) => match self.iov_total(va, cnt) { Some(n) => n, None => return Ok(()) },
            Len::Msg(va) => {
                let Some(h) = self.read_va_checked(va, 48) else { return Ok(()) };
                let iov = u64::from_le_bytes(h[16..24].try_into().unwrap());
                let cnt = u32::from_le_bytes(h[24..28].try_into().unwrap()) as u64;
                match self.iov_total(iov, cnt) { Some(n) => n, None => return Ok(()) }
            }
        };
        if len == 0 { return Ok(()); }
        let what = if e.socket { "socket" } else { "pipe" };
        let wall = |why: &str| retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
            "{why}: blocking I/O between threads is not modelled. syscall {num} args=[{}]", Self::fmt_args(args)));
        let fd = args[0];
        if read {
            let unread = e.unread.ok_or_else(|| gkq::lost_count(fd, e.socket))?;
            // Final review: a read on an in-program TCP end that has to wait was parked before it got here, so one that
            // reaches this point returns at once: data, end-of-file after the peer's `SHUT_WR`, or the end's own `SHUT_RD`.
            if unread == 0 && !e.tcp {
                return Err(wall(&format!("read on guest {what} fd {fd} would wait for another thread to write")));
            }
            // F-3: MSG_WAITALL (0x40) on a recv waits natively until `len` bytes arrive. A TCP end whose peer shut its
            // write side, or that shut its own read side, gets end-of-file instead.
            let eof = e.tcp && (e.peer_shut_wr || e.shut_rd);
            if matches!(num, 29 | 403) && flags & 0x40 != 0 && len > unread && !eof {
                return Err(wall(&format!("read on guest {what} fd {fd} with MSG_WAITALL would wait for {} more bytes from another thread", len - unread)));
            }
        } else if !e.tcp {
            // M65 §3e: a write on an in-program TCP end that has to wait was parked before it got here.
            let held = e.held.ok_or_else(|| gkq::lost_count(fd, e.socket))?;
            if len > e.capacity.saturating_sub(held) {
                return Err(wall(&format!("write of {len} bytes on guest {what} fd {fd} would wait for another thread to read")));
            }
        }
        Ok(())
    }

    /// M55 §3f (T0-nosigpipe): did this call's `EPIPE` raise SIGPIPE? A write-family call (`write`, `writev`,
    /// `sendto`, `sendmsg`) that returned `EPIPE` on a guest pipe write end or socket end whose no-SIGPIPE
    /// bit is clear. Read from the descriptor's kind, not from an effect: a failed call never reaches
    /// `note_fd_effects`. Both dispatch loops call it with the call's recorded values, after its landmark.
    pub fn sigpipe_due(&self, num: u64, args: [u64; 8], ret: u64, err: bool) -> bool {
        // F-1: `MSG_NOSIGNAL` (0x80000) suppresses it: `sendto` carries flags in args[3], `sendmsg` in args[2].
        let nosignal = match num { 133 | 413 => args[3], 28 | 402 => args[2], _ => 0 } & 0x80000 != 0;
        err && ret == EPIPE && !nosignal
            && matches!(num, retrace_arch::SYS_WRITE | retrace_arch::SYS_WRITE_NOCANCEL | SYS_WRITEV | SYS_WRITEV_NOCANCEL | 133 | 413 | 28 | 402)
            && self.gkq.io_end(args[0]).is_some_and(|e| e.writable && !e.nosigpipe)
    }

    /// M53 §3c: what `readv`, `writev`, `preadv` and `pwritev` do, decided from the guest's memory and
    /// the box's tables, before anything is forwarded. Record and replay both call it, with the same
    /// arguments (symmetry rule 1): record goes on to forward what `Forward` names; replay compares
    /// the answers it can recompute and applies the recording for the rest. It makes every page the
    /// call touches present, on both sides alike.
    ///
    /// The order follows xnu's `readv`/`writev`/`preadv`/`pwritev` (`bsd/kern/sys_generic.c`; inferred
    /// from source, t0 M3 measured the answers and not their order): the count (`EINVAL`), the iovec
    /// `copyin` (`EFAULT`), the residual-length check (a negative `iov_len`, or a total past `INT_MAX`,
    /// `EINVAL`), then the descriptor (`EBADF`), and only then the entries, which the kernel touches as
    /// it transfers. A zero-length entry is dropped before it is examined (t0 M3 item 2).
    ///
    /// An unreachable entry (t0 M3 item 3): the first non-empty entry answers `EFAULT` with nothing
    /// forwarded; a later one forwards the reachable prefix and answers `EFAULT` if the prefix
    /// transferred in full (a short transfer stops before the kernel reaches the bad entry). On a guest
    /// pipe end that is a wall: natively a pipe `readv` fills entry 0 and drains nothing, which the
    /// pipe-count model cannot reproduce.
    pub fn iovec_prepare(&mut self, num: u64, args: [u64; 8]) -> Result<IovPrep, String> {
        use retrace_arch::{EFAULT, EINVAL};
        let what = retrace_arch::syscall_display(num);
        let writer = matches!(num, 121 | 412 | 541 | 543);
        let cnt = args[2] as i32;
        if cnt <= 0 || cnt as u64 > retrace_arch::IOV_MAX { return Ok(IovPrep::Answer(EINVAL)); }
        let n = cnt as usize * 16;
        let Some(arr) = self.present_read_span(args[1], n).ok().and_then(|()| self.read_va_checked(args[1], n)) else {
            return Ok(IovPrep::Answer(EFAULT));
        };
        let entries = iov::decode(&arr);
        let mut total: u128 = 0;
        for &(_, len) in &entries {
            if (len as i64) < 0 { return Ok(IovPrep::Answer(EINVAL)); }
            total += len as u128;
        }
        if total > i32::MAX as u128 { return Ok(IovPrep::Answer(EINVAL)); }
        // `is_open`, not `host`: replay's table has the slots and no host descriptors.
        if (args[0] as i32) < 0 || !self.fds.is_open(args[0]) { return Ok(IovPrep::Answer(EBADF)); }
        let write = !writer;
        let (reach, partial) = match iov::plan(&entries, |b, l| self.iov_span(b, l, write)) {
            Ok(_) => (&entries[..], false),
            Err(i) => (&entries[..i], true),
        };
        let spans = iov::plan(reach, |b, l| self.iov_span(b, l, write))
            .expect("the entries before the first unreachable one are reachable");
        if spans.is_empty() && partial { return Ok(IovPrep::Answer(EFAULT)); }
        let reach_total: u64 = reach.iter().map(|e| e.1).sum();
        let kind = self.gkq.kind_of(args[0]);
        if partial && matches!(kind, gkq::FdKind::PipeRead(_) | gkq::FdKind::PipeWrite(_) | gkq::FdKind::Sock(_)) {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!(
                "{what} with an unreachable entry after the first, on guest pipe fd {}: natively measured for \
                 `readv`, a pipe transfers only into entry 0 and drains nothing, which the pipe model cannot reproduce; a \
                 `writev` with a later unreachable entry is refused the same way", args[0] as u32)));
        }
        // Only `writev` is a console write. `pwritev` on a console descriptor takes the forward, whose
        // answer is native's (ESPIPE on a pipe, ENXIO on a tty; pwvprobe.c, Ruling T2-pwritev), as `pwrite`'s does.
        if matches!(num, 121 | 412) {
            let stream = match self.fds.console_of(args[0]) {
                Some(1) => Some(Stream::Stdout),
                Some(2) => Some(Stream::Stderr),
                _ => None,
            };
            if let Some(stream) = stream {
                let mut bytes = Vec::with_capacity(reach_total as usize);
                for &(base, len) in reach {
                    bytes.extend(self.read_va_checked(base, len as usize)
                        .expect("iov_span made this entry present and readable"));
                }
                let (ret, err) = if partial { (EFAULT, true) } else { (reach_total, false) };
                return Ok(IovPrep::Console { stream, bytes, ret, err });
            }
        }
        if spans.len() as u64 > retrace_arch::IOV_MAX {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!(
                "{what} splits into more than {} host entries (the guest's {} entries cross backings)",
                retrace_arch::IOV_MAX, entries.len())));
        }
        Ok(IovPrep::Forward { spans, partial, total: reach_total, reader: !writer })
    }

    /// `[va, va + len)` as host-contiguous `(ipa, len)` spans, each page made present first and
    /// checked for the access the call makes (`write`: the kernel stores into it). `None` if the
    /// program could not reach all of it natively. An entry that crosses a backing boundary, or one
    /// whose pages are not ipa-contiguous (an M39 alias), comes back as more than one span.
    fn iov_span(&mut self, va: u64, len: u64, write: bool) -> Option<Vec<(u64, usize)>> {
        let end = va.checked_add(len)?;
        let g = GRANULE as u64;
        let mut out: Vec<(u64, usize)> = Vec::new();
        let mut a = va;
        while a < end {
            self.present_page(a, write).ok()?;
            let (mut ipa, _) = self.va_leaf(a)?;
            let piece = (((a | (g - 1)) + 1).min(end) - a) as usize;
            let mut left = piece;
            while left > 0 {
                let (_, avail) = self.host_span(ipa)?;
                let m = left.min(avail);
                let joins = match out.last() {
                    Some(&(lipa, llen)) => lipa + llen as u64 == ipa && self.host_span(lipa)?.1 >= llen + m,
                    None => false,
                };
                if joins { out.last_mut().unwrap().1 += m; } else { out.push((ipa, m)); }
                ipa += m as u64;
                left -= m;
            }
            a += piece as u64;
        }
        Some(out)
    }

    /// M53 §3c: `readv`, `writev`, `preadv` and `pwritev` on record: `iovec_prepare`'s answer, with a
    /// `Forward` carried out. Returns `(ret, err, writes, console)`; a console write is printed by the
    /// caller and forwards nothing.
    ///
    /// A forward hands the host kernel one iovec array of host pointers into the spans, once. A reader's
    /// writes are each span's `changed_span` against its pre-image, so an entry of any size is covered
    /// whole: the array bounds the kernel, so no window, clamp or guard band is needed. The descriptor
    /// is translated as every forwarded call's is.
    ///
    /// M65: `host_cap` (a `writev` on an in-program TCP end whose model holds less than the call's total) clips
    /// the host's iovec array to that many bytes and writes them all: a short host write is followed by a
    /// `POLLOUT` wait and the rest, so the answer is the clip exactly, never what the larger host buffer took.
    ///
    /// M65 §3e: `host_skip` is what a parked write already moved: the host's array starts that many bytes in, and the
    /// answer counts them.
    pub fn guest_iovec(&mut self, num: u64, args: [u64; 8], host_skip: u64, host_cap: Option<u64>)
        -> Result<IovDone, String> {
        match self.iovec_prepare(num, args)? {
            IovPrep::Answer(e) => Ok((e, true, Vec::new(), None)),
            IovPrep::Console { stream, bytes, ret, err } => Ok((ret, err, Vec::new(), Some((stream, bytes)))),
            IovPrep::Forward { mut spans, partial, total, reader } => {
                let mut host = args;
                if let Err(e) = self.translate_fds(num, &mut host) { return Ok((e, true, Vec::new(), None)); }
                if host_skip > 0 {
                    let mut skip = host_skip;
                    spans = spans.into_iter().filter_map(|(ipa, len)| {
                        let cut = skip.min(len as u64) as usize;
                        skip -= cut as u64;
                        (cut < len).then_some((ipa + cut as u64, len - cut))
                    }).collect();
                }
                if let Some(cap) = host_cap {
                    net::shrink_host_sndbuf(host[0] as i32);
                    let mut left = cap;
                    spans.retain_mut(|s| { let keep = left > 0; s.1 = s.1.min(left as usize); left -= s.1 as u64; keep });
                }
                // Every entry zero-length: forward one zero-length entry (a valid host base) so the
                // host applies its descriptor and offset checks (preadv on a pipe is ESPIPE) (T2-m1).
                let dummy = 0u8;
                let mut pres: Vec<Vec<u8>> = Vec::new();
                if reader {
                    for &(ipa, len) in &spans {
                        let (hp, _) = self.host_span(ipa).expect("iov_span made this span present");
                        pres.push(unsafe { std::slice::from_raw_parts(hp, len) }.to_vec());
                    }
                }
                let want: u64 = spans.iter().map(|s| s.1 as u64).sum();
                let mut done = 0u64;
                let (mut ret, mut err);
                loop {
                    // The array for what is left: `done` bytes of the leading spans are already written.
                    let mut array = Vec::with_capacity(spans.len() * 16);
                    let (mut skip, mut n) = (done, 0usize);
                    for &(ipa, len) in &spans {
                        let (hp, avail) = self.host_span(ipa).expect("iov_span made this span present");
                        assert!(avail >= len, "iov_span returned a span longer than its backing");
                        let cut = skip.min(len as u64) as usize;
                        skip -= cut as u64;
                        if cut == len { continue; }
                        array.extend_from_slice(&(unsafe { hp.add(cut) } as u64).to_le_bytes());
                        array.extend_from_slice(&((len - cut) as u64).to_le_bytes());
                        n += 1;
                    }
                    if n == 0 {
                        array.extend_from_slice(&(&dummy as *const u8 as u64).to_le_bytes());
                        array.extend_from_slice(&0u64.to_le_bytes());
                    }
                    let mut sa = [0u64; 8];
                    sa[0] = host[0];
                    sa[1] = array.as_ptr() as u64;
                    sa[2] = n.max(1) as u64;
                    if matches!(num, 540..=543) { sa[3] = args[3]; }
                    let t0 = host_ticks();
                    (ret, _, err) = unsafe { host_svc(num, sa) };
                    self.host_clock = self.host_clock.wrapping_add(host_ticks().wrapping_sub(t0));
                    if host_cap.is_none() { break; }
                    // M65: the clip is written whole. A host that took less waits for room; one that fails is a bug, except for the
                    // reset the model predicts for this write (M66, `host_write_exact`): the piece ends there, answered as taken whole.
                    if err && self.write_hit_reset(args[0], ret) { (ret, err) = (want, false); break; }
                    if err && ret != retrace_arch::EWOULDBLOCK {
                        return Err(format!("writev of {want} bytes on guest fd {} (host fd {}): the model said the host would take them, \
                            but it answered errno {ret}", args[0], host[0]));
                    }
                    if !err { done += ret; }
                    if done >= want { (ret, err) = (want, false); break; }
                    let resets = self.gkq.tcp_write_resets(args[0]);
                    self.wait_host(args[0], host[0] as i32, libc::POLLOUT, "room for the rest of a clipped write",
                                   |r| r & libc::POLLOUT != 0 || (resets && r & libc::POLLHUP != 0))?;
                }
                let mut writes = Vec::new();
                if reader {
                    for (&(ipa, len), pre) in spans.iter().zip(&pres) {
                        let (hp, _) = self.host_span(ipa).expect("present above");
                        let post = unsafe { std::slice::from_raw_parts(hp, len) };
                        if let Some(span) = Self::changed_span(pre, post) {
                            writes.push(Region { ipa: ipa + span.start as u64, bytes: post[span].to_vec() });
                        }
                    }
                }
                if !err { ret += host_skip; }
                if partial && !err && ret == total {
                    ret = retrace_arch::EFAULT;
                    err = true;
                }
                Ok((ret, err, writes, None))
            }
        }
    }

    /// M47 §3c: `madvise(addr, len, behav)` (75), **modelled, never forwarded**. Forwarded, the
    /// host applied the advice to RETRACE's backing of the guest range: a `MADV_FREE_REUSABLE`
    /// there lets the host reclaim pages the guest may later write through stage 2 (the hazard M37
    /// named and M45 first read on `/bin/ps`), and a `MADV_ZERO` wrote 512 KiB past the diff window
    /// and stopped the recorder at the guard band (the 2026-09-30 probe's g33). The heap abort the
    /// probe first blamed on the forward (g35) is a separate, pre-existing defect (t0 M1(b)).
    ///
    /// The advice comes from `retrace_arch::madvise_effect`, read as the `int` the kernel reads. The
    /// range must start on a 16 KiB page: native madvise accepts an unaligned address, but no corpus
    /// call is unaligned, so the model refuses it rather than guess (t0 M1(d)). Every page of the
    /// range, `len` rounded up as xnu rounds it, must be the guest's: backed, or inside a
    /// reservation (`commit_reserved_page`'s bookkeeping). Anything else is refused by value rather
    /// than answered with a guessed errno, and the refusal comes before any write is computed.
    ///
    /// Returns the call's writes for the caller to apply with `apply_and_return`, so a watched range
    /// sees a zero-fill as a write. `Zero` gives one zeroed page per BACKED page of the range; a
    /// reserved page commits as zero, so it needs none. `NoOp` gives none. The writes are recomputed
    /// identically on both sides and never recorded (R3). Every accepted call returns 0.
    pub fn guest_madvise(&self, args: [u64; 8]) -> Result<Vec<Region>, String> {
        let (addr, len) = (args[0], args[1]);
        let effect = retrace_arch::madvise_effect(args[2] as u32)
            .map_err(|why| format!("{why}. args=[{}]", Self::fmt_args(args)))?;
        let g = GRANULE as u64;
        if addr % g != 0 {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Memory, format!("madvise range starts at {addr:#x}, not on a 16 KiB page (native accepts \
                it). args=[{}]", Self::fmt_args(args))));
        }
        let end = addr.checked_add(len).and_then(|e| e.checked_add(g - 1)).map(|e| e & !(g - 1))
            .ok_or_else(|| retrace_arch::wall(retrace_arch::WallCategory::Memory, format!("madvise range {addr:#x}+{len:#x} overflows. args=[{}]", Self::fmt_args(args))))?;
        let mut writes = Vec::new();
        let mut page = addr;
        while page < end {
            let backed = self.host_span(page).is_some();
            if !backed && !self.reservations.iter().any(|&(s, l)| (s..s + l).contains(&page)) {
                return Err(retrace_arch::wall(retrace_arch::WallCategory::Memory, format!("madvise range page {page:#x} is neither backed nor reserved — the \
                    range runs outside the guest's mappings. args=[{}]", Self::fmt_args(args))));
            }
            if backed && effect == retrace_arch::MadviseEffect::Zero {
                writes.push(Region { ipa: page, bytes: vec![0u8; GRANULE] });
            }
            page += g;
        }
        Ok(writes)
    }

    /// M47: the NUL-terminated guest string at `va`, read the way the kernel's `copyinstr` reads it
    /// into a `cap`-byte buffer: at most `cap` bytes, NUL included, and an error if none of them is a
    /// NUL. Returned without the NUL.
    ///
    /// A shared-cache page the guest has not touched yet is paged in first (`page_in_cache`). A
    /// policy or operation name is a `__cstring` the code computed an address for without loading
    /// from it, so its page could be unstaged at the `svc` (spec §11 item 4). Paging it in is the same
    /// deterministic operation a guest load would have triggered, and both sides do it at the same
    /// landmark (symmetry rule 1: the record arm and the mirror call `guest_mac_syscall` alike).
    ///
    /// **No test reaches the page-in.** t0 M2(c) found every policy and operation string resident at
    /// the trap across the corpus, and M47 t3 measured 0 page-ins recording rpath_dyn, sbxpath_dyn,
    /// hello_dyn and madv_dyn. The path stands on the argument above, not on a run.
    pub fn read_guest_cstr(&mut self, va: u64, cap: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut a = va;
        while out.len() < cap {
            let ipa = self.va_to_ipa(a).ok_or_else(|| retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!("{a:#x} has no stage-1 translation")))?;
            // Checked: with the MMU off `va_to_ipa` is the identity for ANY address, so a pointer in
            // the last page of the address space must be an `Err`, never an overflow panic.
            let page_end = (a | (GRANULE as u64 - 1)).checked_add(1)
                .ok_or_else(|| retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!("{a:#x} runs past the end of the address space")))?;
            let n = ((page_end - a) as usize).min(cap - out.len());
            let bytes = match self.read_guest_checked(ipa, n) {
                Some(b) => b,
                None if self.page_in_cache(ipa) => self.read_guest_checked(ipa, n)
                    .ok_or_else(|| format!("{a:#x} is unmapped after paging it in"))?,
                None => return Err(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!("{a:#x} (ipa {ipa:#x}) is not mapped"))),
            };
            if let Some(z) = bytes.iter().position(|&c| c == 0) {
                out.extend_from_slice(&bytes[..z]);
                return Ok(out);
            }
            out.extend_from_slice(&bytes);
            a += n as u64;
        }
        Err(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!("no NUL within {cap} bytes of {va:#x}")))
    }

    /// M47 §3d: classify a `__mac_syscall` (381) from guest memory — `(policy, call)` through
    /// `retrace_arch::mac_syscall_model`, then the struct the pair's policy reads. Shared by the
    /// record arm and the replay mirror, which is what makes the classification symmetric.
    ///
    /// **Modelled, never forwarded.** A policy may write through a pointer inside `arg` (AMFI's
    /// `outFlags`), which a forward hands the host as a host address. AMFI's `outFlags` must be a
    /// mapped guest address for 8 bytes; natively an unmapped one is `EFAULT`, which the model
    /// refuses rather than guessing. Sandbox's operation name is at `*(arg + 16)`. Sandbox call 4's
    /// 32-byte struct must be mapped, and the call is answered ENOTSUP for any pid; measured for the
    /// caller's own, the only corpus shape (replay cannot know the recorder's pid, so it is not
    /// checked). Every other pair or operation is refused by value, naming it.
    pub fn guest_mac_syscall(&mut self, args: [u64; 8]) -> Result<MacSyscall, String> {
        let fail = |why: String| format!("{why}. args=[{}]", Self::fmt_args(args));
        let policy = self.read_guest_cstr(args[0], retrace_arch::MAC_MAX_POLICY_NAME)
            .map_err(|w| fail(retrace_arch::in_context("__mac_syscall policy name", w)))?;
        match retrace_arch::mac_syscall_model(&policy, args[1] as u32).map_err(fail)? {
            retrace_arch::MacCall::AmfiDyldPolicy => {
                let a = self.read_va_prefix(args[2], 16);
                if a.len() != 16 {
                    return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!("AMFI argument struct at {:#x} is not mapped for 16 bytes", args[2]))));
                }
                let in_flags = u64::from_le_bytes(a[0..8].try_into().unwrap());
                let out = u64::from_le_bytes(a[8..16].try_into().unwrap());
                let out_ipa = self.va_to_ipa(out).filter(|&i| self.read_guest_checked(i, 8).is_some())
                    .ok_or_else(|| fail(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!("AMFI outFlags {out:#x} is not mapped for 8 bytes"))))?;
                Ok(MacSyscall::AmfiDyldPolicy { in_flags, out_ipa })
            }
            retrace_arch::MacCall::SandboxCheck => {
                let p = self.read_va_prefix(args[2].wrapping_add(16), 8);
                if p.len() != 8 {
                    return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!("Sandbox argument struct at {:#x} is not mapped through +24", args[2]))));
                }
                let op = self.read_guest_cstr(u64::from_le_bytes(p.try_into().unwrap()), retrace_arch::SANDBOX_OPERATION_MAX)
                    .map_err(|w| fail(retrace_arch::in_context("Sandbox operation name", w)))?;
                let errno = retrace_arch::sandbox_check_continuity(&op).map_err(fail)?;
                Ok(MacSyscall::SandboxCheck { errno })
            }
            retrace_arch::MacCall::SandboxContainerPath => {
                if self.read_va_prefix(args[2], 32).len() != 32 {
                    return Err(fail(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, format!("Sandbox container-path struct at {:#x} is not mapped for 32 bytes", args[2]))));
                }
                Ok(MacSyscall::SandboxContainerPath { errno: retrace_arch::ENOTSUP })
            }
            which @ (retrace_arch::MacCall::QuarantineGetinfoFd | retrace_arch::MacCall::QuarantineSetinfoFd) => {
                let get = which == retrace_arch::MacCall::QuarantineGetinfoFd;
                let name = if get { "getinfo_fd" } else { "setinfo_fd" };
                let wall = |m: String| fail(retrace_arch::wall(retrace_arch::WallCategory::Syscalls, m));
                let Some(a) = self.read_va_checked(args[2], 24) else {
                    return Err(wall(format!("Quarantine argument struct at {:#x} is not mapped for 24 bytes", args[2])));
                };
                let word = |i: usize| u64::from_le_bytes(a[i * 8..i * 8 + 8].try_into().unwrap());
                // The descriptor is the whole 64-bit field: natively a valid one with junk above is EBADF.
                let gfd = word(0);
                if gfd > i32::MAX as u64 || !self.fds.is_open(gfd) {
                    return Ok(MacSyscall::QuarantineAnswer { errno: EBADF });
                }
                // Replay holds no host descriptors, so the check is the guest's own: a kqueue is the one
                // open object retrace models with nothing behind it (a pipe or socket end has a host fd on record).
                if self.gkq.is_kqueue(gfd) {
                    return Err(wall(format!("a Quarantine call on descriptor {gfd}, which retrace models without a host descriptor")));
                }
                if get {
                    let (lenp, buf) = (word(1), word(2));
                    let len = match self.read_va_checked(lenp, 8) {
                        Some(l) if self.prepare_reply(lenp, 8) => u64::from_le_bytes(l.try_into().unwrap()),
                        _ => return Err(wall(format!("Quarantine getinfo_fd's length pointer {lenp:#x} is not mapped for 8 bytes"))),
                    };
                    if len > retrace_arch::QUARANTINE_BUF_MAX {
                        return Err(wall(format!("Quarantine getinfo_fd with a {len}-byte buffer, over retrace's 64 KiB")));
                    }
                    Ok(MacSyscall::QuarantineGetinfoFd { gfd, lenp, len, buf })
                } else {
                    let (len, buf) = (word(1), word(2));
                    if len > retrace_arch::QUARANTINE_BUF_MAX {
                        return Err(wall(format!("Quarantine {name} with a {len}-byte buffer, over retrace's 64 KiB")));
                    }
                    if self.read_va_checked(buf, len as usize).is_none() {
                        return Ok(MacSyscall::QuarantineAnswer { errno: retrace_arch::EFAULT });
                    }
                    Ok(MacSyscall::QuarantineSetinfoFd { gfd, buf, len })
                }
            }
        }
    }

    /// M64: `bytes` at guest `va` as one `Region` per 16 KiB page, at each page's IPA. Empty for no bytes.
    /// `None` when a page does not translate (callers have already passed `prepare_reply`).
    fn va_regions(&self, va: u64, bytes: &[u8]) -> Option<Vec<Region>> {
        let mut out = Vec::new();
        let (mut a, mut off) = (va, 0usize);
        while off < bytes.len() {
            let n = (((a | (GRANULE as u64 - 1)) + 1 - a) as usize).min(bytes.len() - off);
            out.push(Region { ipa: self.va_to_ipa(a)?, bytes: bytes[off..off + n].to_vec() });
            a += n as u64;
            off += n;
        }
        Some(out)
    }

    /// M64: the host's answer to a Quarantine call, as `(ret, err, writes)`. Record only. `getinfo_fd`'s
    /// writes are `*lenp` then the label at `buf`, when `buf` is a writable guest range for the label's
    /// length and `EFAULT` with no write otherwise; `setinfo_fd` writes nothing. Replay applies the
    /// recording after `quarantine_recording_fits`.
    pub fn host_quarantine(&mut self, call: MacSyscall) -> (u64, bool, Vec<Region>) {
        let fault = (retrace_arch::EFAULT, true, vec![]);
        match call {
            MacSyscall::QuarantineAnswer { errno } => (errno, true, vec![]),
            MacSyscall::QuarantineGetinfoFd { gfd, lenp, len, buf } => {
                let Some(hfd) = self.fds.host(gfd) else { return (EBADF, true, vec![]) };
                let mut host = vec![0u8; len as usize];
                let mut hlen = len;
                if let Err(e) = host_quarantine_call(retrace_arch::QUARANTINE_GETINFO_FD, hfd, (&mut hlen as *mut u64) as u64, host.as_mut_ptr()) {
                    return (e, true, vec![]);
                }
                let n = hlen.min(len);
                if !self.prepare_reply(buf, n as usize) { return fault; }
                let (Some(mut w), Some(l)) = (self.va_regions(lenp, &n.to_le_bytes()), self.va_regions(buf, &host[..n as usize])) else { return fault };
                w.extend(l);
                (0, false, w)
            }
            MacSyscall::QuarantineSetinfoFd { gfd, buf, len } => {
                let Some(hfd) = self.fds.host(gfd) else { return (EBADF, true, vec![]) };
                let Some(mut label) = self.read_va_checked(buf, len as usize) else { return fault };
                match host_quarantine_call(retrace_arch::QUARANTINE_SETINFO_FD, hfd, len, label.as_mut_ptr()) {
                    Ok(()) => (0, false, vec![]),
                    Err(e) => (e, true, vec![]),
                }
            }
            _ => unreachable!("host_quarantine called on a non-Quarantine call"),
        }
    }

    /// M64: replay's check of a Quarantine recording against the classification. `getinfo_fd` is an error
    /// with no write, or 0 with writes exactly at `*lenp` (a value n up to the length read) and then
    /// covering exactly `[buf, buf + n)`. Calls `prepare_reply(buf, n)` as record did.
    pub fn quarantine_recording_fits(&mut self, call: MacSyscall, ret: u64, err: bool, writes: &[Region]) -> bool {
        match call {
            MacSyscall::QuarantineAnswer { errno } => err && ret == errno && writes.is_empty(),
            MacSyscall::QuarantineSetinfoFd { .. } => writes.is_empty() && if err { ret != 0 } else { ret == 0 },
            MacSyscall::QuarantineGetinfoFd { lenp, len, buf, .. } => {
                // An error recording carries an errno: ret 0 with err set is not one the host produces.
                if err { return ret != 0 && writes.is_empty(); }
                if ret != 0 { return false; }
                let Some(lw) = self.va_regions(lenp, &[0u8; 8]) else { return false };
                if writes.len() < lw.len() || !lw.iter().zip(writes).all(|(e, g)| e.ipa == g.ipa && e.bytes.len() == g.bytes.len()) {
                    return false;
                }
                let lenbytes: Vec<u8> = writes[..lw.len()].iter().flat_map(|r| r.bytes.iter().copied()).collect();
                let n = u64::from_le_bytes(lenbytes.try_into().unwrap());
                if n > len || !self.prepare_reply(buf, n as usize) { return false; }
                let Some(bw) = self.va_regions(buf, &vec![0u8; n as usize]) else { return false };
                let rest = &writes[lw.len()..];
                rest.len() == bw.len() && bw.iter().zip(rest).all(|(e, g)| e.ipa == g.ipa && e.bytes.len() == g.bytes.len())
            }
            _ => false,
        }
    }

    /// `args` as `0x…,0x…` on one line (M45 T3-e: a refusal must fit a log line).
    fn fmt_args(args: [u64; 8]) -> String {
        args.map(|a| format!("{a:#x}")).join(",")
    }

    /// M46 §3d: a knote activated, so the manager is wanted. With no manager thread, spawn one;
    /// with a parked one, re-enter it; with a bound one, do nothing, because its next
    /// `KEVENT_RETURN` scan collects the events. A spawned or re-entered manager is Runnable and
    /// runs when the current thread blocks: the cooperative rule, unchanged.
    fn request_manager(&mut self) {
        if !self.kq.has_pending() { return; }
        match self.kq.manager() {
            kq::Manager::Bound(_) => {}
            kq::Manager::None => self.spawn_manager(),
            kq::Manager::Unbound(tid) => {
                self.threads.unpark(tid);
                let pthread = self.pthread_of(tid).expect("a parked manager has a pthread");
                let stack_base = self.threads.stack_of(tid).0;
                self.enter_manager(tid, pthread, stack_base, WQ_ENTRY_FLAGS_MANAGER_REUSE);
            }
        }
    }

    /// M46: the first manager request builds a fresh workqueue thread on M18's worker path
    /// (`place_worker_stack`). The same placement, the same cursor, and so deterministic with
    /// nothing recorded.
    fn spawn_manager(&mut self) {
        let pthsize = self.pthread_size.expect(
            "a knote activated with no registered pthread size — bsdthread_register captures it, \
             and every dynamic guest registers at startup") as u64;
        let (stack_base, stack_top, pthread) = self.place_worker_stack(pthsize);
        let tid = self.threads.len();
        // The requesting thread's EL0 PSTATE, as `guest_workq_reqthreads` gives a worker (M14's
        // lesson: zeroed()'s 0 is not an EL0 PSTATE to resume into).
        let ctx = thread::ThreadCtx { spsr: self.spsr(), ..thread::ThreadCtx::zeroed() };
        let spawned = self.threads.spawn(ctx, (stack_base, stack_top - stack_base));
        assert_eq!(spawned, tid, "ThreadTable::spawn appends; the kport assumes it");
        self.enter_manager(tid, pthread, stack_base, WQ_ENTRY_FLAGS_MANAGER_FRESH);
    }

    /// M46 §2c, §3d: write the active knotes into `tid`'s event list and give it a fresh upcall
    /// register block, which is libpthread's `workq_set_register_state`. Every general register is
    /// zeroed except the six the entry reads.
    ///
    /// **The current thread's block goes onto the vCPU; any other thread's goes into its saved
    /// context.** `switch_to_thread` returns early for the current thread, so a block written only
    /// to the table would never load. That case is a manager re-entered in the same settle that
    /// parked it, or a redelivery from inside its own `KEVENT_RETURN` (Review Focus 3). A later
    /// switch away saves the live vCPU, the block included. A syscall exit has already cleared the
    /// exclusive shadow, so there is none to carry.
    fn enter_manager(&mut self, tid: usize, pthread: u64, stack_base: u64, flags: u64) {
        let entry = self.wq_thread_pc.expect(
            "a manager upcall with no registered wqthread entry — refusing to enter an invented \
             address; bsdthread_register captures it at startup");
        let n = self.fill_manager_upcall(pthread);
        let list = pthread - WQ_KEVENT_LIST_OFF;
        let mut ctx = self.thread_ctx(tid).expect("the manager is in the thread table");
        ctx.regs.x = [0; 31];
        ctx.regs.pc = entry;
        ctx.elr = entry;
        ctx.regs.cpsr = ctx.spsr;
        ctx.regs.x[0] = pthread;
        ctx.regs.x[1] = guest_thread_kport(tid) as u64;
        ctx.regs.x[2] = stack_base;
        ctx.regs.x[3] = list;
        ctx.regs.x[4] = flags;
        ctx.regs.x[5] = n as u64;
        // With no mach-message payload the stack top is the list itself (spec §2c).
        ctx.regs.sp_el0 = list;
        ctx.tpidrro_el0 = pthread + PTHREAD_TSD_OFF;
        if tid == self.threads.current() {
            self.load_ctx(&ctx);
        } else {
            *self.threads.ctx_mut(tid) = ctx;
        }
        self.kq.set_manager(kq::Manager::Bound(tid));
    }

    /// M46 §3d: deliver up to 16 active knotes into the manager's event list at `self − 0x480`.
    /// These are box writes computed from box state, recomputed on both sides and never recorded,
    /// like `guest_bsdthread_create`'s kport write. A fresh manager's list page is still a bare
    /// reservation, so the write commits it.
    fn fill_manager_upcall(&mut self, pthread: u64) -> usize {
        let events = self.kq.take_events(retrace_arch::WQ_KEVENT_LIST_LEN);
        assert!(!events.is_empty(), "a manager upcall with no active knote — request_manager checks has_pending first");
        let list = pthread - WQ_KEVENT_LIST_OFF;
        for (i, e) in events.iter().enumerate() {
            let at = list + (i * retrace_arch::KEVENT_QOS_SIZE) as u64;
            self.write_va_committing(at, &e.to_bytes())
                .unwrap_or_else(|m| panic!("writing the manager's event list: {m}"));
        }
        events.len()
    }

    /// Write `bytes` at guest VA `va`, page by page through the guest's own stage-1 walk,
    /// demand-committing a reserved page the way a guest store would (`commit_reserved_page`).
    fn write_va_committing(&mut self, va: u64, bytes: &[u8]) -> Result<(), String> {
        let mut done = 0;
        while done < bytes.len() {
            let a = va + done as u64;
            let ipa = self.va_to_ipa(a).ok_or_else(|| format!("{a:#x} does not translate"))?;
            let n = (((a | (GRANULE as u64 - 1)) + 1 - a) as usize).min(bytes.len() - done);
            if self.host_span(ipa).is_none() && !self.commit_reserved_page(ipa) {
                return Err(format!("{a:#x} (ipa {ipa:#x}) is neither backed nor reserved"));
            }
            self.write_guest(ipa, &bytes[done..done + n]);
            done += n;
        }
        Ok(())
    }

    /// M48 K5: would `write_va_committing` write all of `[va, va + len)`? `Err` names the first VA it
    /// could not, in that method's own words: one with no stage-1 translation, or one whose page is
    /// neither backed nor inside a reservation. Pure: it commits nothing, so `guest_kevent` can probe
    /// an event list at the call and refuse it before any change is applied. A reserved page the
    /// guest has not touched yet passes, because the write will commit it as a guest store would.
    fn check_writable_va(&self, va: u64, len: usize) -> Result<(), String> {
        let end = va.checked_add(len as u64).ok_or_else(|| format!("{va:#x}+{len:#x} overflows"))?;
        let mut a = va;
        while a < end {
            let ipa = self.va_to_ipa(a).ok_or_else(|| format!("{a:#x} does not translate"))?;
            if self.host_span(ipa).is_none() && !self.in_reservation(ipa) {
                return Err(format!("{a:#x} (ipa {ipa:#x}) is neither backed nor reserved"));
            }
            a = (a | (GRANULE as u64 - 1)).saturating_add(1);
        }
        Ok(())
    }

    /// M51 §3h (C3): the pre-forward pointer check. For a BSD call with a row, each declared `Path`,
    /// `Source`, `NestedSource`, `Dest` or `Ptr` argument must name memory the program can reach natively:
    /// a `Path` to its NUL (at most 1024 bytes), every other kind its first byte's page; readable by EL0,
    /// and writable by it for a `Dest` (and for every `Ptr` the kernel writes through, `retrace_arch::ptr_use`).
    /// An argument below the first page or with a nonzero top byte keeps today's path and the host kernel
    /// answers it, but only at a position the host kernel does answer: a position retrace dereferences
    /// itself (`retrace_arch::serviced_pointer`) skips only NULL and answers EFAULT for any other value
    /// (FW-1). A region address (`retrace_arch::region_address`) or an out-pointer natively swallowed
    /// (`retrace_arch::ignores_bad_out_pointer`) also keeps today's path. So does
    /// `ioctl`'s argument when the request carries neither `IOC_IN` nor `IOC_OUT`, and every
    /// `map_with_linking_np` pointer, which a plain process never gets examined (EINVAL, t0 M6). The
    /// first argument that fails is `Err(EFAULT)`.
    ///
    /// Each page that passes is made present: a reserved page is committed and a cache page paged in, so
    /// the forward hands the kernel memory where the program will read it. Without this a pointer
    /// `host_span` does not map reached the host kernel raw, as a host address (F15).
    ///
    /// A pointer whose struct size is fixed (`retrace_arch::fixed_span`) is checked over its whole span.
    ///
    /// The extents of every other argument are deliberately the first page. A count is what the caller offers, not what the
    /// kernel touches, so checking it would refuse calls native completes. The first page is what keeps a
    /// guest address from reaching the host, since `forward_and_diff`'s clamp keeps a write inside that
    /// page's backing.
    ///
    /// Record calls it before the forward and before the console write, `sigaction` and `sigaltstack`;
    /// replay calls it at the same points, so both make the same pages present. It is idempotent. A page
    /// made present before a later argument fails stays present, on both sides alike; the program cannot
    /// tell, since a reserved page reads as the zeros it would have committed.
    pub fn prepare_forward_pointers(&mut self, num: u64, args: &[u64; 8]) -> Result<(), u64> {
        use retrace_arch::ArgKind::*;
        if (num as i64) < 0 || retrace_arch::arg_kinds(num).is_none() { return Ok(()); }
        if num == retrace_arch::SYS_MAP_WITH_LINKING_NP { return Ok(()); }
        let shape = retrace_arch::shape_of(num, args);
        for (i, kind) in shape.args.iter().enumerate() {
            // M54 final review M2: the kernel copies an exec's path first and the argument arrays after the
            // file is found, so a bad array is `read_exec_call`'s refusal (the file's own errno comes first).
            if *kind == NestedSource && (num == retrace_arch::SYS_EXECVE || num == retrace_arch::SYS_POSIX_SPAWN) { continue; }
            let write = match kind {
                Path | Source | NestedSource => false,
                // M51 §3h (I-1): `retrace_arch::ptr_use` classifies every `Ptr` position (a unit test keeps
                // it total); a position the kernel writes through is write-checked like a `Dest`, a
                // range the call acts on is left to the kernel.
                Ptr => match retrace_arch::ptr_use(num, i) {
                    Some(retrace_arch::PtrUse::Range) => continue,
                    Some(retrace_arch::PtrUse::Writes) => true,
                    _ => false,
                },
                Dest(_) => true,
                Scalar | Fd | NestedDest => continue,
            };
            let v = args[i];
            // FW-1: a pointer retrace dereferences itself skips only NULL, whose meaning is "none"; a near-NULL
            // or tagged value is judged below like any other (page 0 is unmapped and a tagged VA is past the
            // 47-bit walk, so both answer EFAULT, as native measured for the tagged case). Every other
            // position skips values below 16 KiB and tagged ones, which may be integers the host answers.
            let serviced = retrace_arch::serviced_pointer(num, i);
            if v == 0 || (!serviced && (v < GRANULE as u64 || v >> 56 != 0)) { continue; }
            if retrace_arch::region_address(num, i) || retrace_arch::ignores_bad_out_pointer(num, i) { continue; }
            if num == retrace_arch::SYS_IOCTL && i == 2
                && (args[1] & (retrace_arch::IOC_IN | retrace_arch::IOC_OUT) == 0 || retrace_arch::iocparm_len(args[1]) == 0) {
                continue;
            }
            if *kind == Path {
                self.present_path(v)?;
            } else if let Some(size) = retrace_arch::fixed_span(num, i) {
                // A struct of known size: every page it covers, since the kernel copies all of it.
                let end = v.saturating_add(size as u64);
                let mut a = v;
                while a < end {
                    self.present_page(a, write)?;
                    a = (a | (GRANULE as u64 - 1)).saturating_add(1);
                }
            } else {
                self.present_page(v, write)?;
            }
        }
        Ok(())
    }

    /// One page of `prepare_forward_pointers`. A VA whose stage-1 walk lands elsewhere (an M39
    /// alias) keeps today's path, untouched, because `forward_and_diff` translates by identity.
    fn present_page(&mut self, va: u64, write: bool) -> Result<(), u64> {
        let Some((ipa, leaf)) = self.va_leaf(va) else { return Err(retrace_arch::EFAULT) };
        if ipa != va { return Ok(()); }
        if let Some(l) = leaf {
            let ap = (l >> 6) & 3;
            if ap & 1 == 0 || (write && ap != 1) { return Err(retrace_arch::EFAULT); }
        }
        // `page_in_cache` only for a page nothing backs yet: on a backed page it counts a refault.
        if self.host_span(ipa).is_some() || self.commit_reserved_page(ipa)
            || ((SHARED_REGION_START..self.shared_region_end).contains(&ipa) && self.page_in_cache(ipa)) {
            Ok(())
        } else {
            Err(retrace_arch::EFAULT)
        }
    }

    /// M51 §3h (M-3): make every page of `[va, va + len)` present for a read the box itself performs (the
    /// console write), as `present_path` does for a path: a cache page the program never touched is paged
    /// in, a reserved one committed. `Err(EFAULT)` at the first page the program could not read. Record
    /// and replay call it with the same arguments before the read.
    pub fn present_read_span(&mut self, va: u64, len: usize) -> Result<(), u64> {
        let end = va.saturating_add(len as u64);
        let mut a = va;
        while a < end {
            self.present_page(a, false)?;
            a = (a | (GRANULE as u64 - 1)).saturating_add(1);
        }
        Ok(())
    }

    /// `prepare_forward_pointers` for a `Path`: each page up to the NUL, at most `PATH_MAX` (1024)
    /// bytes, as the kernel's `copyinstr` scans it.
    fn present_path(&mut self, va: u64) -> Result<(), u64> {
        let end = va.saturating_add(1024);
        let mut a = va;
        while a < end {
            self.present_page(a, false)?;
            let page_end = ((a | (GRANULE as u64 - 1)) + 1).min(end);
            let want = (page_end - a) as usize;
            let bytes = self.read_va_prefix(a, want);
            if bytes.len() < want || bytes.contains(&0) { return Ok(()); }
            a = page_end;
        }
        Ok(())
    }

    /// M51 §3h: `[va, va + len)` for an emulated call that reads the program's memory, or None where it
    /// could not read it natively: a page that does not translate, that EL0 may not read, or that is
    /// neither present nor reserved. A reserved page the program never touched reads as zeros, as
    /// natively. A cache page not yet paged in reads as None; the emulated calls that read the
    /// program's memory (t0 M6) read its own stack and heap, never an unfaulted cache page.
    pub fn read_va_checked(&self, va: u64, len: usize) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(len.min(1 << 16));
        let mut a = va;
        while out.len() < len {
            let (ipa, leaf) = self.va_leaf(a)?;
            if leaf.is_some_and(|l| (l >> 6) & 1 == 0) { return None; }
            let n = (((a | (GRANULE as u64 - 1)) + 1 - a) as usize).min(len - out.len());
            match self.read_guest_checked(ipa, n) {
                Some(b) => out.extend_from_slice(&b),
                None if self.host_span(ipa).is_none() && self.in_reservation(ipa) => out.resize(out.len() + n, 0),
                None => return None,
            }
            a = a.checked_add(n as u64)?;
        }
        Some(out)
    }

    /// M51 §3h: would the kernel's copyout of an emulated call's reply to `[va, va + len)` succeed
    /// natively? Each page must translate, be writable by EL0, and be present or reserved. When all
    /// pass, each reserved page is committed, as the kernel's write would commit it, and it returns
    /// true; otherwise nothing changes. Record and the replay mirror both call it before the reply.
    pub fn prepare_reply(&mut self, va: u64, len: usize) -> bool {
        let end = va.saturating_add(len as u64);
        let mut commit = Vec::new();
        let mut a = va;
        while a < end {
            let Some((ipa, leaf)) = self.va_leaf(a) else { return false };
            if leaf.is_some_and(|l| (l >> 6) & 3 != 1) { return false; }
            if self.host_span(ipa).is_none() {
                if !self.in_reservation(ipa) { return false; }
                commit.push(ipa);
            }
            a = (a | (GRANULE as u64 - 1)).saturating_add(1);
        }
        for ipa in commit { self.commit_reserved_page(ipa); }
        true
    }

    /// `workq_kernreturn(THREAD_KEVENT_RETURN, changelist, nchanges, 0)`: the event manager handing
    /// back its change list (M46 §3d; libpthread `pthread.c:2581-2635`, xnu
    /// `pthread_workqueue.c:3641-3745`).
    ///
    /// In order, it:
    /// 1. registers every change (each classified first, all before any is applied);
    /// 2. fires every timer the guest clock has reached (§3e rule 1);
    /// 3. scans for active knotes.
    ///
    /// With some, it redelivers on the same thread and returns `self`, so that the arm's
    /// `set_x0_err_and_return(self, false)` completes the upcall. With none, the manager unbinds and
    /// parks on its `svc`. Every refusal comes before the clock is read.
    fn guest_workq_kevent_return(&mut self, args: [u64; 8]) -> Result<u64, String> {
        let cur = self.threads.current();
        if self.kq.manager() != kq::Manager::Bound(cur) {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "workq_kernreturn THREAD_KEVENT_RETURN (0x40) from thread {cur}, which is not the \
                 bound event manager ({:?}): only a thread entered with WQ_FLAG_THREAD_EVENT_MANAGER \
                 returns kevents here. args=[{}]", self.kq.manager(), Self::fmt_args(args))));
        }
        let n = (args[2] & 0xffff_ffff) as usize;
        if n > retrace_arch::WQ_KEVENT_LIST_LEN || args[3] & 0xffff_ffff != 0 {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "workq_kernreturn THREAD_KEVENT_RETURN with {n} changes and x3 {:#x}; measured at \
                 most {} changes and x3 0 (libpthread pthread.c:2581-2635). args=[{}]",
                args[3], retrace_arch::WQ_KEVENT_LIST_LEN, Self::fmt_args(args))));
        }
        let size = retrace_arch::KEVENT_QOS_SIZE;
        let bytes = self.read_va_prefix(args[1], n * size);
        if bytes.len() < n * size {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "unmeasured KEVENT_RETURN change: the change list read {} of {} bytes: it does not \
                 fully translate. args=[{}]", bytes.len(), n * size, Self::fmt_args(args))));
        }
        let mut changes = Vec::with_capacity(n);
        for (i, e) in bytes.chunks_exact(size).enumerate() {
            let entry: &[u8; retrace_arch::KEVENT_QOS_SIZE] = e.try_into().expect("chunks_exact");
            changes.push(retrace_arch::kevent_return_change(entry).map_err(|why| retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "unmeasured KEVENT_RETURN change: changelist[{i}].{why}. args=[{}]",
                Self::fmt_args(args))))?);
        }
        for c in changes {
            match c {
                retrace_arch::ChangeEntry::TimerAdd { ident, deadline, leeway, udata } =>
                    self.kq.add_timer(ident, deadline, leeway, udata),
                retrace_arch::ChangeEntry::TimerDelete { ident } => self.kq.delete_timer(ident),
            }.map_err(|why| retrace_arch::wall(retrace_arch::WallCategory::Threads, format!("KEVENT_RETURN against the knote table: {why}. args=[{}]",
                                    Self::fmt_args(args))))?;
        }
        if self.kq.armed_count() > 0 {
            let now = self.now_guest();
            self.kq.fire_due(now);
        }
        let pthread = self.pthread_of(cur).expect("the running manager has a pthread");
        if self.kq.has_pending() {
            let stack_base = self.threads.stack_of(cur).0;
            self.enter_manager(cur, pthread, stack_base, WQ_ENTRY_FLAGS_MANAGER_REDELIVER);
            Ok(pthread)
        } else {
            self.kq.set_manager(kq::Manager::Unbound(cur));
            self.park_on_svc();
            Ok(0)
        }
    }

    /// M46 §3e rule 1: fire every armed timer the guest clock has reached, and request the manager
    /// for them. Reads nothing while no timer is armed, so a guest without timers, and a static box
    /// without a commpage, never reach the clock.
    fn fire_due_timers(&mut self) {
        if self.kq.armed_count() == 0 { return; }
        let now = self.now_guest();
        if self.kq.fire_due(now) > 0 {
            self.request_manager();
        }
    }

    /// M48 §3d: wake every blocked thread whose deadline the guest clock has reached, in deadline
    /// order with ties by thread index (R7), each with its primitive's timeout answer. The clock is
    /// read only when some thread has a deadline, so a static box, and every pre-M48 guest, never
    /// reach it. Below the trace, so a refusal panics on both sides alike (R5).
    fn wake_due_threads(&mut self) {
        if self.threads.earliest_deadline().is_none() { return; }
        let now = self.now_guest();
        for tid in self.threads.due_waiters(now) {
            // An earlier wake in this pass may already have made it runnable: one timeout can wake
            // other waiters too (a psynch timeout does).
            if !matches!(self.threads.state_of(tid), thread::ThreadState::Blocked(_)) { continue; }
            match self.threads.state_of(tid) {
                thread::ThreadState::Blocked(thread::BlockReason::Kevent { kq, .. }) => self.kevent_timed_out(tid, kq),
                thread::ThreadState::Blocked(thread::BlockReason::Cv { addr, .. }) => self.cv_timed_out(tid, addr),
                thread::ThreadState::Blocked(thread::BlockReason::Sleep { .. }) => self.sleep_timed_out(tid),
                thread::ThreadState::Blocked(thread::BlockReason::Sem { .. }) => self.sem_timed_out(tid),
                thread::ThreadState::Blocked(thread::BlockReason::Poll { .. }) => self.poll_timed_out(tid),
                thread::ThreadState::Blocked(thread::BlockReason::SockRecv { .. } | thread::BlockReason::SockSend { .. }) =>
                    self.sock_timed_out(tid),
                s => unreachable!("due_waiters returned thread {tid} in {s:?}, which has no deadline"),
            }
        }
    }

    /// M48 §3c: `tid`'s `kevent` on `kq` reached its deadline. It takes what the kqueue holds for it,
    /// which is nothing unless an activation path missed its wake (K7), so it ordinarily returns 0,
    /// as `kern_event.c:kqueue_scan` does at its deadline. Below the trace, so a refusal (K8)
    /// panics with its text on both sides (R5).
    fn kevent_timed_out(&mut self, tid: usize, kq: u64) {
        let w = self.gkq.take_waiter(kq).filter(|w| w.tid == tid).unwrap_or_else(|| panic!(
            "thread {tid} is blocked in kevent on kq {kq}, which records no such waiter"));
        self.deliver_kevent(kq, w).unwrap_or_else(|m| panic!("{m}"));
    }

    /// M48 §3c: wake every thread blocked in `kevent` whose kqueue now holds an event, in kqueue creation
    /// order: after a call's changes (a `NOTE_TRIGGER`), and after a pipe changed.
    fn wake_kevent_waiters(&mut self) -> Result<(), String> {
        for kq in self.gkq.ready_waiters() {
            let w = self.gkq.take_waiter(kq).expect("ready_waiters lists only kqueues with a waiter");
            self.deliver_kevent(kq, w)?;
        }
        Ok(())
    }

    /// M66: wake the waiter of `kq` with a wake's host events: up to `nevents` of them, the model's own ready events first and the host's
    /// after (`GuestKqueues::merge_host`), written to its event list, `x0` their count, the carry clear. Both sides call it, with what record's
    /// look took from the host and what replay's recording holds. `wake_plan` has checked the fit.
    pub(crate) fn deliver_kevent_host(&mut self, kq: u64, host: &[HostKevent]) -> Result<(), String> {
        let w = self.gkq.take_waiter(kq).ok_or_else(|| format!("a wake for kqueue {kq}, which has no waiter"))?;
        let model = self.gkq.take_events(kq, w.nevents)?;
        let events = self.gkq.merge_host(kq, model, host, w.nevents)?;
        let out: Vec<u8> = events.iter().flat_map(|e| e.to_bytes()).collect();
        let writes = if out.is_empty() { vec![] } else { vec![(w.events, out)] };
        self.deliver_wake(w.tid, events.len() as u64, false, &writes)
    }

    /// Wake `w`, the waiter of `kq`, with up to `w.nevents` of its events: written to its event
    /// list, `x0` their count, the carry clear.
    fn deliver_kevent(&mut self, kq: u64, w: gkq::Waiter) -> Result<(), String> {
        let events = self.gkq.take_events(kq, w.nevents)?;
        let out: Vec<u8> = events.iter().flat_map(|e| e.to_bytes()).collect();
        let writes = if out.is_empty() { vec![] } else { vec![(w.events, out)] };
        self.deliver_wake(w.tid, events.len() as u64, false, &writes)
    }

    /// M46: the guest-visible `mach_absolute_time` for the current synthetic clock. It is the
    /// counter the timebase `MRS` last returned plus the commpage's timebase offset, which is what
    /// the guest's own `mach_absolute_time` computes (t0 M1(c)). Every input is box state that
    /// record and replay hold identically.
    fn now_guest(&self) -> u64 {
        self.synthetic_tsc.wrapping_add(self.timebase_offset())
    }

    /// M46: the commpage's `_COMM_PAGE_TIMEBASE_OFFSET`. Only a dynamic guest has a commpage, and
    /// only a dynamic guest reads the guest clock through `mach_get_times` or arms a timer.
    fn timebase_offset(&self) -> u64 {
        let b = self.read_guest_checked(COMMPAGE_TIMEBASE_OFFSET_IPA, 8).expect(
            "the guest clock was read on a box with no commpage. Only a dynamic guest reaches \
             mach_get_times's fallback or arms a timer.");
        u64::from_le_bytes(b.try_into().unwrap())
    }

    /// M46 R7: rewrite `gettimeofday`'s (116) `mach_absolute_time` out-parameter, which the host
    /// kernel has just written with the HOST's mach time, to the guest's own clock. Returns the
    /// write for the recorder to append to the event, so that the trace carries the guest's value
    /// and replay's ordinary `apply_and_return` lands it last.
    ///
    /// **Why:** `mach_get_times` falls back to this syscall whenever the commpage's gettimeofday
    /// stamp is a second or more from `mach_absolute_time` (xnu `mach_get_times.c`,
    /// `__commpage_gettimeofday.c`). retrace freezes the commpage at load while the timebase is
    /// synthetic, so the fallback is always taken. Before R7 the guest then held two clocks:
    /// `mach_absolute_time` from `synthetic_tsc`, and `mach_get_times` from the host. libdispatch
    /// takes its timer "now" from the second (libdispatch `src/shims/time.h:220-235`) and its
    /// deadlines from the first, so no timer could fire on the synthetic clock (t0 M1).
    ///
    /// **Record-only, by design.** Replay applies the recorded write verbatim, so no replay code
    /// changes and a pre-M46 trace, which carries the host's value, replays exactly as before. The
    /// value is also the one replay would compute: `now_guest()` at this landmark reads only state
    /// both sides hold identically. The wall time in `tv` stays the host's, recorded as before.
    pub fn synthesize_mach_time_out(&mut self, va: u64) -> Region {
        let now = self.now_guest().to_le_bytes();
        // An aligned u64 cannot straddle a page, so one translation covers all 8 bytes.
        let ipa = self.va_to_ipa(va).filter(|_| va.is_multiple_of(8)).unwrap_or_else(|| panic!(
            "gettimeofday's mach-time out-parameter {va:#x} does not translate or is not \
             8-aligned, though the kernel has just written it"));
        self.write_guest(ipa, &now);
        Region { ipa, bytes: now.to_vec() }
    }

    /// Reserve the main thread's believed-but-unbacked stack (M8 spec risk R3).
    ///
    /// **A reservation, not an `mmap`** — the same choice, for the same measured reason, as
    /// `place_worker_stack`: `guest_vm_reserve` is bookkeeping only, and each page is demand-committed
    /// with a fresh zeroed anon page on first touch by `commit_reserved_page`. Eagerly backing the full
    /// 8 MiB was measured at ~1.7x on `hello_rust` and worse across the dyld suite, because the
    /// per-syscall diff scales with total MAPPED memory — and a reservation maps nothing. A guest that
    /// never recurses deeply commits zero pages and pays zero.
    ///
    /// **The window deliberately stops one granule ABOVE the guard page.** libstd mmaps its guard
    /// `MAP_FIXED PROT_NONE` at `GUARD_PAGE_IPA`; a backed PROT_NONE page faults at STAGE 1 (permission,
    /// via the EL1 trampoline) and arrives as `Stop::Fault` for M12's disposition check, which is what
    /// delivers SIGSEGV to libstd's handler. If the guard were inside the reservation it would instead
    /// be unbacked, fault at STAGE 2, and be silently committed here — turning a stack overflow into a
    /// corrupted guest that keeps running. That is M13's invariant (see `protect_none`), and this is the
    /// one place M21 could have broken it.
    ///
    /// Trace-free, and symmetric only because `restore` was made to say so. The original claim here
    /// was that "`load_dynamic` runs identically on record and replay" — it does not. **Replay never
    /// calls `load_dynamic`**; it builds its box through [`Box_::restore`], which resets
    /// `reservations` to empty. That reset is right for the guest's OWN reservations (replay rebuilds
    /// those by re-executing its `mach_vm_reserve` landmarks through mirrored dispatch arms) and
    /// wrong for this one, which has no landmark to rebuild from precisely because it stays below the
    /// trace. Left as it was, the first stack-growth fault on replay went unserviced and came back as
    /// a divergence: M21 was record-only. `restore` now re-establishes exactly this reservation, by
    /// calling this same method with the same arguments, so both sides enter landmark 1 with
    /// identical reservation state and nothing about it enters the trace (symmetry rule 2).
    fn reserve_believed_stack(&mut self) {
        // These are pure functions of compile-time constants (GUARD_TOP, GUARD_PAGE_IPA,
        // DYN_STACK_BOTTOM, PT_L3_CEIL never vary at runtime), so clippy's assertions_on_constants
        // rightly refuses a plain assert! here — const { assert!(..) } is the existing convention
        // this file already uses for the same situation (see stack_geometry_tests's DYN_STACK_TOP
        // <= IPA_LIMIT check), and it is strictly stronger: a layout mistake fails the BUILD, not a
        // test run or a live load.
        //
        // The window deliberately starts exactly ONE GRANULE above GUARD_PAGE_IPA, not AT it: that
        // gap is what keeps libstd's PROT_NONE guard page in free (unreserved) space, so an overflow
        // that reaches it faults at STAGE 1 through the EL1 trampoline instead of landing inside this
        // reservation, where it would be silently demand-committed and turn a stack overflow into
        // corrupted, silently-continuing execution — the one failure mode this design exists to
        // prevent. `GUARD_TOP = GUARD_PAGE_IPA + GRANULE` gives that gap BY CONSTRUCTION, which makes
        // a bare `GUARD_TOP > GUARD_PAGE_IPA` check here a tautology, not a guard: it could only fail
        // if GRANULE somehow became 0. What the derivation does NOT already prove is alignment, so
        // that is what these check instead — an unaligned GUARD_PAGE_IPA or GUARD_TOP would still let
        // guest_vm_reserve reserve the wrong bytes, and a tautological assert would never catch it.
        const { assert!(GUARD_PAGE_IPA.is_multiple_of(GRANULE as u64),
            "guard page must be granule-aligned") };
        const { assert!(GUARD_TOP.is_multiple_of(GRANULE as u64),
            "window start must be granule-aligned") };
        const { assert!(GUARD_TOP < DYN_STACK_BOTTOM,
            "believed-stack window inverted: DYN_STACK_TOP or DYN_STACK_SIZE moved without moving \
             this") };
        const { assert!(GUARD_TOP >= PT_L3_CEIL,
            "the window would overlap the L3 translation tables") };
        self.guest_vm_reserve(GUARD_TOP, DYN_STACK_BOTTOM - GUARD_TOP, false);
    }

    /// Place ONE workqueue worker's stack and pthread struct. Returns `(stack_base, stack_top,
    /// pthread)`, where `stack_top == pthread` — that equality is §2c's measurement (`SP == x0`,
    /// 7/7), not an implementation convenience, and both are named so the call site reads as the
    /// contract rather than as arithmetic.
    ///
    /// The layout is §2c's, and each part of it is required by something:
    /// - the struct sits at the **top**, the stack below it: `x0 > x2` is what makes
    ///   `[pthread+0xc8]`, the size libpthread computes as `round_up(x0,P) - (x2-P) + round_up(
    ///   0x18e0,P)`, come out sane;
    /// - the struct memory must read as **zero** — `__pthread_wqthread_setup` does read-modify-write
    ///   on `ldrb w11,[x0,#0x31]` and `ldrh w9,[x0,#0x4e]` before storing them back;
    /// - the guard page libpthread records at `pthread+0xc0` is `[x2 - vm_page_size, x2)`. It only
    ///   *records* that address — it neither maps nor checks it — so if this page is to guard
    ///   anything, **the guard is retrace's, not libpthread's.**
    ///
    /// **Finding the granule free is what makes the guard page real** (fix round 1, Important 1; M57 P19).
    /// The stack is placed by `bump_fit` over one granule MORE than it needs and reserved at `a + GRANULE`,
    /// so `[a, a + GRANULE)` was free when found and stays a hole. (Bumping the cursor by a granule, as
    /// this once did, is not enough since M57 T8: over an occupied cursor `first_fit` lands flush against
    /// the blocking extent.) Without it, a contiguous placement
    /// `[x2 - GRANULE, x2)` is the last page of whatever reservation precedes it — for the second
    /// worker of a `numthreads=2` request, that is the FIRST worker's pthread struct page, and
    /// `commit_reserved_page` would back it on first touch because it lies inside a tracked
    /// reservation. A worker-2 stack overrun would then corrupt worker 1's struct in silence. With
    /// the hole the page falls in is one no reservation covers, so `commit_reserved_page` returns
    /// `false` for it and the access stays a stage-2 fault (since M49 F2, the guest's own SIGSEGV
    /// rather than a recorder error) — which is the whole point: an overrun that faults is a bug
    /// you can find.
    ///
    /// That hole is a gap, not a claim on the address space: nothing marks it forbidden, so a later
    /// ANYWHERE-with-hint placement (`first_fit`) could still fit a small mapping into it, after
    /// which an overrun would land in that mapping instead. What the free granule guarantees is the case
    /// that was actually silent — demand-commit — and `retrace-box/tests/threads.rs`'s
    /// `workq_reqthreads_leaves_an_uncommittable_guard_page_below_each_worker_stack` pins exactly
    /// that, refusal and non-vacuous positive control both.
    ///
    /// **A reservation, not an `mmap`.** `guest_vm_reserve` is bookkeeping only, and each page is
    /// demand-committed with a fresh zeroed anon page on first touch by `commit_reserved_page` —
    /// the path both dispatch loops already run for the guest's own reservations. That satisfies
    /// the zero requirement by construction, and it keeps the ~0.5 MiB a worker is *given* from
    /// being ~0.5 MiB every subsequent syscall has to diff (M8-stack's measured lesson: growing a
    /// guest region costs per-syscall diff time). A worker touches a handful of those pages.
    ///
    /// Deterministic: `guest_vm_reserve(.., anywhere)` hands out `mmap_next` and advances it, so
    /// an identical call sequence places an identical worker on record and on replay.
    fn place_worker_stack(&mut self, pthsize: u64) -> (u64, u64, u64) {
        // Find a free range one granule longer than the stack, and reserve only its top part: the granule
        // below `x2` was free when found, so it is a hole no reservation covers. Pure function of box state.
        let g = GRANULE as u64;
        let len = WQ_WORKER_STACK_SIZE + pthsize;
        let rounded = (len + g - 1) & !(g - 1);
        let placed = self.bump_fit(g + rounded, g - 1)
            .and_then(|a| self.guest_vm_reserve_masked(a + g, len, 0, 0).ok().map(|base| (a, base)));
        let Some((a, base)) = placed else {
            retrace_arch::refuse!(Memory, "no address space left for a worker thread's stack (the guest's address space is exhausted)");
        };
        // The cursor ends past the stack, as every other bump placement leaves it.
        self.mmap_next = a + g + rounded;
        let pthread = base + WQ_WORKER_STACK_SIZE;
        (base, pthread, pthread)
    }

    /// Recover the QoS index that belongs in the low byte of the `wqthread` entry flags from the
    /// priority word a `REQTHREADS` request carries in `args[3]`.
    ///
    /// This inverts arithmetic `__pthread_wqthread` performs in the other direction (§1d, verbatim
    /// from the disassembly): `priority = (1 << ((flags + 7) & 31)) | 0xff`, applied only when the
    /// index is in `1..=6` (`cmp w9,#5; csel ... hi` discards it otherwise, leaving priority 0). So
    /// the request's QoS bit is `1 << (qos_index + 7)`, which lives in bits `[15:8]` — the byte this
    /// reads — and `qos_index = trailing_zeros(byte) + 1`.
    ///
    /// Checked against all three measured `(request → fresh entry flags)` pairs (§1e): `0x10ff` →
    /// `0x244005`, `0x04ff` → `0x244003`, and the reused-path `0x02ff` → `0x064002`. The guest's own
    /// request is `0x040008ff` → byte `0x08` → index **4**, i.e. flags `0x244004`.
    ///
    /// **`0x244004` is an EXTRAPOLATION, not an observation, and it is the single load-bearing
    /// unverified claim in Task 1's document (§1e, §5 item 4).** No live `(request → flags)` pair
    /// was captured for `0x040008ff`; six queue configurations were tried and none reproduced that
    /// request, because a host process's main thread carries a real QoS. If a worker ever misbehaves
    /// in a way that smells like a QoS bucket, suspect this first.
    ///
    /// Every OTHER bit of the request is dropped, which is fidelity rather than laziness: §1e
    /// measured that no flags bit maps to priority bit 26, so a real kernel delivering `0x244004`
    /// hands the dispatch callback `0x8ff` and not the `0x040008ff` it was asked for. The round trip
    /// is lossy by design. (The one request bit that IS known to survive — bit 31, overcommit,
    /// which becomes flags bit 16 — was observed only on the reused path and is deliberately not
    /// modelled here; the guest's request has it clear.)
    fn wq_qos_index(priority: u64) -> u64 {
        let byte = ((priority >> 8) & 0xff) as u32;
        // `is_power_of_two()` is false for 0, so this rejects "no QoS bit" as well as "several".
        if !byte.is_power_of_two() {
            retrace_arch::refuse!(Threads, "REQTHREADS priority {priority:#x} has QoS byte {byte:#x}, which is not a \
             single set bit. Every measured request carries exactly one, and the flags word \
             libpthread demands encodes exactly one index — measure what issues this before \
             modelling it rather than picking a bit.");
        }
        let idx = byte.trailing_zeros() as u64 + 1;
        if !(1..=6).contains(&idx) {
            retrace_arch::refuse!(Threads, "REQTHREADS priority {priority:#x} decodes to QoS index {idx}, outside \
             the 1..=6 libpthread accepts (`0x2e34 cmp w9, #0x5` after a `sub w9,w9,#1`). Outside \
             that range libpthread silently leaves the worker's priority 0 rather than failing, so \
             this refuses by value instead of shipping a worker at a priority nobody asked for.");
        }
        idx
    }

    /// M52 §3c: `thread_selfid` (372), per guest thread. Record's arm and replay's mirror both call
    /// this, so the answer is a pure function of the thread table.
    pub fn guest_thread_selfid(&self) -> u64 {
        self.threads.id_of(self.threads.current())
    }

    /// `bsdthread_create(func, arg, stack, pthread, flags)`, emulated.
    ///
    /// **Never forwarded.** The host would create a real thread inside retrace's own process
    /// starting at a guest address — the same class of hazard as M13's `mach_vm_protect`, but worse,
    /// because it would execute.
    ///
    /// The stack is the guest's own: libpthread `mach_vm_map`s it and `mach_vm_protect`s its guard
    /// page PROT_NONE (M13's first real caller) two traps before this one. M14 places no IPAs.
    pub fn guest_bsdthread_create(&mut self, args: [u64; 8]) -> u64 {
        let (func, arg, stack, pthread, flags) = (args[0], args[1], args[2], args[3], args[4]);
        let start = self.thread_start_pc.unwrap_or_else(|| retrace_arch::refuse!(Threads, "bsdthread_create before bsdthread_register — refusing to invent a thread entry \
             point. Every dynamic guest registers one at startup."));

        let mut ctx = thread::ThreadCtx::zeroed();
        // The entry point is written to BOTH `elr` and `regs.pc`, not just one. `switch_to_thread`'s
        // `load_ctx` -> `write_regs` sets `reg::PC` from `regs.pc` for a live vCPU resume, while the
        // syscall-return path (`set_x0_err_and_return`) resumes off ELR_EL1 and would clobber x0 —
        // the one register this child must receive intact. WHICH convention actually drives a
        // scheduled thread's first resume is Task 9's to settle, not this task's; writing both here
        // makes the context resumable either way rather than leaving that choice to be rediscovered
        // as a bug when Task 9 wires the scheduler in.
        ctx.elr = start;
        ctx.regs.pc = start;
        ctx.spsr = self.spsr();
        // M14 Task 9 SETTLES the convention Task 7 deferred by name ("WHICH convention actually
        // drives a scheduled thread's first resume is Task 9's to settle"). It is `regs.pc` /
        // `regs.cpsr`: `switch_to_thread` -> `load_ctx` -> `write_regs` writes `reg::PC` and
        // `reg::CPSR`, and those are what HVF resumes the vCPU from — the same two registers
        // `set_x0_err_and_return` writes to send a thread back to EL0 after a syscall. ELR_EL1 /
        // SPSR_EL1 are carried too, but only matter to a later ERET-shaped path.
        //
        // So `regs.cpsr` must be the creating thread's EL0 PSTATE, NOT `ThreadCtx::zeroed()`'s 0.
        // SPSR_EL1 at this trap IS that PSTATE (the guest trapped from EL0 through the trampoline).
        // Leaving it 0 is quietly wrong rather than loudly broken: 0 is EL0t with DAIF clear, which
        // looks like it works right up until the mask bits matter.
        ctx.regs.cpsr = ctx.spsr;
        ctx.regs.sp_el0 = stack;

        // THE THREAD-START CONTRACT, MEASURED (Task 2) AND INDEPENDENTLY RE-DISASSEMBLED IN REVIEW.
        // NOT the classic _pthread_start(self, kport, fun, funarg, stacksize, pflags) shape — this
        // plan originally guessed that and was WRONG. `__pthread_start` reads only:
        //   x0 — the pthread-struct pointer
        //   w5 — flags (tested via tbnz/tbz at its entry, 0x6be0/0x6be4)
        // and it loads func/arg FROM THE STRUCT, not from registers:
        //   `ldp x8, x0, [x19, #0x90]` at 0x6c50 → x8 = [pthread+0x90] (func),
        //                                          x0 = [pthread+0x98] (arg), then `blraaz x8`.
        // x1-x4 are never read on the entry-to-dispatch path. (One callee,
        // `__pthread_markcancel_if_canceled`, does `mov x0, x1` at 0x3788, but only on an
        // already-canceled branch this path does not take — internal bookkeeping, not dispatch.)
        //
        // So the box seeds x0 and w5 and nothing else. It does NOT populate the struct: the guest's
        // own `_pthread_create` stored func/arg at +0x90/+0x98 BEFORE issuing this trap, which is
        // why the fields are there to be read. Writing them here would be retrace inventing guest
        // state it does not own.
        ctx.regs.x[0] = pthread;
        // The measured contract reads `w5` (32-bit), not `x5` — model the zero-extension a real
        // 32-bit register read performs rather than carrying the full 64-bit syscall argument.
        //
        // M14 t11: OR in the kernel's own `PTHREAD_START_TSD_BASE_SET`. `__pthread_start`'s SECOND
        // instruction is `tbz w5, #0x1c, 0x6c8c`, and 0x6c8c loads "BUG IN LIBPTHREAD:
        // thread_set_tsd_base() wasn't called by the kernel" and falls into `brk #0xb001`. Passing
        // the guest's flags through verbatim therefore kills the child on its second instruction —
        // measured, not theorised: that brk is exactly where M14's headline guest died once the
        // kport write above let a child run at all. ORed, not substituted: bits 0-27 are the
        // guest's own (QOS class, CUSTOM, …) and `__pthread_start` reads several of them.
        ctx.regs.x[5] = (flags as u32 as u64) | PTHREAD_START_TSD_BASE_SET;
        // Each thread gets its own thread pointer. TPIDR_EL0 stays 0 for ALL threads (M2-cpuid).
        //
        // M14 t11: the TSD is at `pthread + 0xe0`, NOT the struct pointer — this used to seed the
        // struct pointer itself. libpthread reads the register back the other way
        // (`__pthread_join`: `mrs x23, TPIDRRO_EL0` / `sub x21, x23, #0xe0`), so the old value made
        // every thread compute a pthread struct 0xe0 bytes below its real one. A host probe pinned
        // the convention directly, 4/4 for main and child: `TPIDRRO_EL0 - pthread_self() == 0xe0`.
        // This is the substance behind the flag bit above — setting that bit while leaving the base
        // wrong would be the box asserting something it had not done.
        ctx.tpidrro_el0 = pthread + PTHREAD_TSD_OFF;

        // `func` and `arg` are deliberately unused: they reach the child through the struct, not
        // through us. Named in the destructuring above so the ABI stays documented at the call site.
        let _ = (func, arg);

        // `(stack, 0)`: the SECOND element is a placeholder length, not a measured size — the
        // syscall carries no stack-size argument, and `stack` (x2) is the guest-computed stack TOP
        // libpthread already mapped, not a base. `Thread::stack` is documented as `(base, len)` for
        // TEARDOWN (Task 8's named consumer); nothing reads it before then.
        let tid = self.threads.spawn(ctx, (stack, 0));

        // THE KERNEL'S OTHER HALF OF bsdthread_create: the child's mach port, written into the
        // guest's own pthread struct. Without it `pthread_join` does not merely mis-wait — it does
        // not wait AT ALL, and reports success. From libsystem_pthread on this host:
        //
        //   __pthread_join:
        //     0x90b8  ldr  w9, [x19, #0x34]   ; the join futex word
        //     0x90bc  cmn  w9, #0x1           ; already -1 => the thread exited, take that path
        //     0x90c0  b.eq 0x9208
        //     0x90c4  ldr  w9, [x19, #0xf8]   ; <-- otherwise the KPORT becomes the wait value
        //     0x90c8  str  w9, [sp, #0x10]
        //     0x90cc  str  w9, [x19, #0x34]
        //     ...
        //     0x9024  cbz  w8, 0x9198         ; kport == 0  =>  skip __ulock_wait entirely
        //     0x9198  bl   __pthread_deallocate
        //     0x91a4  mov  w21, #0x0          ;              =>  and return SUCCESS
        //
        // So a zero here makes the guest free a thread that never ran and call it a successful
        // join. That is not a hypothetical: it is exactly how M14's headline guest failed before
        // this write existed — libstd's `Arc::get_mut(..).expect("threads should not terminate
        // unexpectedly")` panicked because the child never dropped its packet clone.
        //
        // THE KERNEL IS THE WRITER — measured twice, not inferred. (1) The only two userspace
        // writers of `+0xf8` in libsystem_pthread are `__pthread_main_thread_init` and
        // `__pthread_wqthread_setup`; neither is on the `pthread_create` path, and the parent's
        // call site at 0x83a0 only tests the return for -1 (`cmn x0, #0x1`) and stores nothing.
        // (2) A host probe read the field with the child provably not yet run, 5/5 runs: `[+0xf8]`
        // already equalled `pthread_mach_thread_np(t)` while `[+0x34]` was still 0.
        //
        // Fail loud on an untranslatable struct: the guest just wrote func/arg into this same page
        // (`+0x90`/`+0x98`, the contract above), so an unmapped pthread here means the box's view of
        // guest memory disagrees with the guest's — worth a panic, not a silent skip that would
        // resurface as the very "join returns without waiting" bug this write exists to prevent.
        let port = guest_thread_kport(tid);
        let ipa = self.va_to_ipa(pthread + PTHREAD_KPORT_OFF).unwrap_or_else(|| {
            retrace_arch::refuse!(Threads, "bsdthread_create pthread struct {pthread:#x} has no mapping for +0xf8")
        });
        self.write_guest(ipa, &port.to_le_bytes());
        0
    }

    /// `bsdthread_terminate(stackaddr, freesize, port, sem)` — a guest thread's exit.
    ///
    /// **Does not return.** The calling thread is gone; the trap loop must switch rather than
    /// resume it — M14 Task 9's job (wiring the scheduler into `Box_::run()`), not this one's.
    /// (Fix round 1, M-4: retrace-core's two arms now panic instead of silently resuming this
    /// thread's vCPU state, which is the enforcement half of that "does not return" — this method
    /// only does the bookkeeping half.) `_args` is unused here for the same reason M14 Task 7's
    /// `bsdthread_create` leaves `func`/`arg` untouched: `stackaddr`/`freesize` name the guest's
    /// own stack for the KERNEL to reclaim, which this box does not yet do (no test in this task
    /// depends on the guest's stack backing actually being freed) — teardown of the memory itself
    /// is left for whichever task needs it, rather than guessed at here.
    pub fn guest_bsdthread_terminate(&mut self, _args: [u64; 8]) -> u64 {
        let me = self.threads.current();
        // Open question 1 in the spec: whether the return value rides here or in the pthread
        // struct. Task 1/2 measured it; if it is in the struct, libpthread reads it back itself
        // and the box records 0 here rather than pretending to know.
        self.threads.exit_current(0);
        // M17 tripwire. M17 materialises pended signals at exactly ONE site (`guest_ulock_wake`),
        // which is sound only because no production path constructs `BlockReason::Join` today
        // (measured: every construction site is in `retrace-box/tests/threads.rs`; the guest's own
        // `sigblocked.rs` records the same fact). But `unblock_joiners_of` is still a live wake
        // path, so if a producer ever appears it becomes a SECOND place a thread goes from Blocked
        // to Runnable — and a signal pended on such a thread would be swallowed in silence.
        //
        // The assert fires on the HAZARD, not on a proxy for it: a woken joiner that is carrying a
        // pending signal. Asserting `joiners.is_empty()` instead would be both too strong and too
        // brittle — `a_terminating_thread_exits_and_wakes_whoever_joined_it` drives a Join state
        // through this very path on purpose, to prove the exit/wake wiring, and it strands nothing.
        // `pending_of` rather than the mask-filtered set is deliberate: a masked pending signal is
        // not stranded (its unmask landmark still materialises it), but a tripwire should err
        // toward firing early.
        let joiners = self.threads.unblock_joiners_of(me);
        let carrying: Vec<usize> = joiners.iter().copied()
            .filter(|&t| self.threads.pending_of(t) != 0)
            .collect();
        assert!(carrying.is_empty(),
            "unblock_joiners_of woke {carrying:?} while they were carrying pending signals. \
             `BlockReason::Join` has gained a producer, so joiner-wake is now a second path from \
             Blocked to Runnable — and M17 materialises pended signals only at __ulock_wake. Teach \
             this site to materialise too, or the signals pended on those threads are lost \
             silently.");
        0
    }

    /// `__ulock_wait(operation, addr, value, timeout_us)` — the join primitive M14 Task 1
    /// measured (syscall 515, `SYS_ULOCK_WAIT`). **Never forwarded**: the host has no guest
    /// thread to actually block on this address, and forwarding would block retrace's OWN
    /// process on a guest address — the same class of hazard Task 1 measured as
    /// whole-process-fatal for `bsdthread_create`.
    ///
    /// Blocks the CURRENT thread on `addr` only if the guest's own wait condition still holds:
    /// real `__ulock_wait` blocks iff the live memory at `addr` still equals the `value` the
    /// caller compared it against (`args[2]`) — if some other thread already changed it, the
    /// wait is ALREADY SATISFIED and this thread must stay Runnable. Blocking unconditionally
    /// would deadlock a race the guest already won (this is Step 4's guard, written explicitly
    /// rather than assumed).
    ///
    /// x0: real `__ulock_wait` returns 0 on a normal wake, some non-zero value when the wait was
    /// skipped because already-satisfied (the exact value is unmeasured), and a negative errno on
    /// timeout/failure. This box always returns 0 on the non-EFAULT paths — including the
    /// already-satisfied one — which is a SIMPLIFICATION, not a measured fact (fix round 1, M-5
    /// corrects the earlier doc's overstated claim). **The block/no-block decision made here is
    /// still not independently visible in `rc`/`err` or in any guest memory write**: both
    /// branches return the same `rc`/`err` (only the EFAULT path differs), and neither writes
    /// guest memory, so nothing in those fields of the recorded `Event::Syscall` distinguishes
    /// "blocked" from "stayed runnable" (fix round 1, I-3 corrects the earlier doc's false claim
    /// that the mirror already checks this).
    ///
    /// That gap is CLOSED now, though — directly, not indirectly. M15 Task 3 added a `thread: u32`
    /// field to `Event::Syscall` recording which thread issued each syscall (`TRACE_MAGIC` bumped
    /// to `RT\x00\x07`), and M15 Task 4 made `ReplaySession::advance` compare it against
    /// `self.current_thread()` on every syscall, right after the `(num, args)` check. If replay's
    /// memory at `addr` ever differed from record's — an upstream bug, not a normal-operation risk
    /// — and this call left a different thread `Runnable` here than record did, that wrongly
    /// scheduled thread is the one that issues the NEXT recorded syscall event, and the thread
    /// check catches the mismatch there directly. An earlier version of this doc argued the
    /// existing `(num, args)` check would catch that "automatically" once a scheduler existed —
    /// that claim was already known false during M14's own review, before this doc was written:
    /// two threads running the SAME code issue byte-identical `(num, args)`, so a wrong-thread
    /// replay of identical code passed that check in silence. The `thread` field and the M15
    /// Task 4 comparison are what actually closes the gap; nothing here catches it "automatically".
    ///
    /// **Returns the raw `x0` word, not a `Result`, because under `ULF_NO_ERRNO` this syscall has
    /// no error flag to return** (fix round 1, I-2). Both whitelisted operation words set bit 24 =
    /// `ULF_NO_ERRNO` (`0x0100_0002`, `0x0102_0002`), under which the kernel reports failure as a
    /// *negative errno in x0 with `PSTATE.C` CLEAR* rather than `+errno` with carry set. Measured
    /// on this host with a raw `svc #0x80` — libsyscall's stub branches to `cerror` on carry and
    /// would have destroyed both facts — passing an unmapped address to syscall 515. Probe source,
    /// output and build line in
    /// `.superpowers/sdd/2026-08-12-retrace-m14-threads/task-9-measurements.md` §6:
    ///
    /// ```text
    /// op=0x01000002  x0=0xfffffffffffffff2  w0=-14  C=0     <- ULF_NO_ERRNO
    /// op=0x01020002  x0=0xfffffffffffffff2  w0=-14  C=0     <- the second whitelisted word
    /// op=0x00000002  x0=0x000000000000000e  w0=+14  C=1     <- the control, without the flag
    /// ```
    ///
    /// The guest reads this back exactly that way: `__pthread_join` @ `0x911c` tests its result
    /// with `cmn w0, #0x4` (i.e. `w0 == -4`) and `__pthread_mutex_ulock_unlock_slow` @ `0xa154`
    /// with a bare sign-bit test `tbz w0, #0x1f`. Returning `+14` with carry set — which the
    /// earlier `Result<u64, u64>` shape made the dispatch arms do — sent the guest into `cerror`,
    /// missing every one of those tests: `__pthread_join` would then re-read the word and re-wait,
    /// livelocking on recorded 515 events. Collapsing the `Result` is what makes that
    /// unrepresentable rather than merely fixed: with no `Err` variant there is no `err: true` for
    /// a dispatch arm to record.
    ///
    /// Note the full 64-bit sign extension above (`0xffff_ffff_ffff_fff2`, not `0xffff_fff2`) —
    /// that is what the measurement shows, so that is what this returns, even though every
    /// measured consumer only ever looks at `w0`.
    pub fn guest_ulock_wait(&mut self, args: [u64; 8]) -> u64 {
        // Fix round 1, M-2: freshly re-disassembled `__pthread_join`'s retry loop (see the report)
        // — the ONLY operation words it is measured to pass are these two 32-bit
        // compare-and-wait shapes (differing only in a flag bit gated on a register this box
        // doesn't otherwise need). Anything else — in particular a 64-bit compare-and-wait op —
        // would silently degrade to this arm's 32-bit read below, making equality MORE likely and
        // therefore blocking where the real kernel would not: a manufactured deadlock. Fail loud
        // on an unmeasured operation instead of guessing its width.
        if !matches!(args[0] as u32, 0x1000002 | 0x1020002) {
            retrace_arch::refuse!(Threads, "guest_ulock_wait: unmeasured operation word {:#x} — only __pthread_join's plain \
             32-bit compare-and-wait is modelled; a 64-bit compare would silently degrade to a \
             32-bit read here and could deadlock", args[0]);
        }
        let addr = args[1];
        let expect = args[2] as u32;
        // Fix round 1, M-3: `addr` is guest-controlled and a bad pointer is LEGAL guest behaviour
        // (real `__ulock_wait` answers EFAULT), not a retrace invariant violation — use the
        // checked read rather than `read_guest`, which would panic the box on it.
        //
        // Fix round 1, I-2: NEGATED here, in the one place that reads the operation word. The
        // `-errno`-with-carry-clear convention is a property of `ULF_NO_ERRNO` in `args[0]`, and
        // the retrace-core dispatch arms never decode `args[0]` — putting the negation there would
        // put operation-word semantics in a layer that cannot see the operation word, and would
        // silently answer wrongly on the day a non-`ULF_NO_ERRNO` word is measured and whitelisted.
        // The assert above is what makes this sound: it admits only the two words that carry the
        // flag, so every path out of this function is a `ULF_NO_ERRNO` path.
        const EFAULT: i64 = 14;
        let Some(bytes) = self.read_guest_checked(addr, 4) else { return (-EFAULT) as u64; };
        let current = u32::from_le_bytes(bytes.try_into().unwrap());
        if current == expect {
            self.threads.block(thread::BlockReason::Wait { addr });
        }
        0
    }

    /// `__ulock_wake(operation, addr, wake_value)` — the wake half of the pair `guest_ulock_wait`
    /// blocks on (syscall 516, `SYS_ULOCK_WAKE`). **Never forwarded**: forwarding would issue a real
    /// `__ulock_wake` from retrace's OWN process against a guest address, the identical hazard class
    /// `guest_ulock_wait`'s doc cites for 515. Task 8 fail-loud-blocked it; this is the real handler.
    ///
    /// **Wakes by address equality, which is measured rather than fabricated.** See
    /// `ThreadTable::unblock_waiters_on` for the disassembly: `__pthread_join` waits on
    /// `pthread + 0x34` and `__pthread_joiner_wake` wakes on `pthread + 0x34`, so the address the
    /// guest hands both calls IS the correlation. Full walk in
    /// `.superpowers/sdd/2026-08-12-retrace-m14-threads/task-9-measurements.md`.
    ///
    /// Returns 0 unconditionally. Read off `__pthread_joiner_wake`'s own branches rather than
    /// assumed: it accepts 0 and -2 (`ENOENT`, nobody was waiting) as success, retries on -4
    /// (`EINTR`), and aborts the guest ("BUG IN LIBPTHREAD") on anything else. 0 is therefore
    /// always accepted, whether or not a waiter was present — so a wake nobody is waiting on is a
    /// legal no-op here, not a fault.
    ///
    /// The sole measured wake word `0x0100_0002` also carries bit 24 = `ULF_NO_ERRNO`, so if this
    /// ever grows a failure path it must answer `-errno` with `PSTATE.C` CLEAR, exactly like
    /// `guest_ulock_wait` (fix round 1, I-2 — see that function's doc for the kernel measurement).
    /// Today it cannot fail, which is why its dispatch arms hardcode `err: false`.
    ///
    /// Reads and writes no guest memory, so the recorded event carries no writes and replay's
    /// mirror recomputes this identically from the same `(num, args)`.
    ///
    /// M17: returns `(rc, woken_tids)`. `rc` is unchanged (always 0 — see above). The tids are what
    /// the dispatch arms need in order to materialise a signal pended on a thread that was blocked:
    /// after the wake those threads are merely `Runnable`, indistinguishable from threads that were
    /// never blocked, so the wake must report them as it performs them. Both dispatch loops
    /// destructure the same pair from the same call with the same args, so symmetry rule 1 holds.
    pub fn guest_ulock_wake(&mut self, args: [u64; 8]) -> (u64, Vec<usize>) {
        // The measured wake operation is exactly one word (`mov w0,#2` + `movk w0,#0x100,lsl#16` at
        // `__pthread_joiner_wake` 0x66f4). Fail loud on anything else, the same posture
        // `guest_ulock_wait` takes — and for a sharper reason than width: `ULF_WAKE_THREAD`
        // (0x200) names a specific thread PORT in x2 instead of waking by address, so silently
        // treating it as an address-wake would wake the WRONG thread. The wait side's
        // `0x1020002` is deliberately NOT accepted here: `ULF_WAIT_CANCEL_POINT` (0x20000) is a
        // wait-only flag and has no meaning on a wake.
        if args[0] as u32 != 0x1000002 {
            retrace_arch::refuse!(Threads, "guest_ulock_wake: unmeasured operation word {:#x} — only __pthread_joiner_wake's plain \
             address wake is modelled; ULF_WAKE_THREAD names a thread port in x2 and would wake the \
             wrong thread if treated as an address wake", args[0]);
        }
        let woken = self.threads.unblock_waiters_on(args[1]);
        (0, woken)
    }

    /// `semaphore_wait_trap(port)` — mach trap `-36`, the wait half of the pair
    /// `dispatch_semaphore_wait` lowers to. `args[0]` is the semaphore's port name.
    ///
    /// **Never forwarded.** Forwarding it is not whole-process-*fatal* the way forwarding
    /// `bsdthread_create` is — no host thread is created and nothing jumps to a guest address — but
    /// it is whole-process-*hanging*: it blocks retrace's own process on a semaphore that only the
    /// guest's own worker could ever signal, and nothing in retrace's process will. Both Stage 2a
    /// measurement runs ended on this very trap having produced zero bytes of guest stdout, and the
    /// one whose exit code was captured died to a 120-second alarm — a hang, not a crash
    /// (`docs/superpowers/specs/2026-08-21-retrace-m18-stage2b-measurements.md`, its run table and
    /// §2). A hang is the expensive failure to diagnose precisely because it produces no output to
    /// diagnose it with, which is why Stage 2b Task 2 put a fail-loud guard in front of the whole
    /// trap family.
    ///
    /// **Returns 0, and 0 is the only safe answer** — §3's table, measured, not chosen:
    /// `_dispatch_sema4_wait` returns cleanly ONLY on `0`; `0xe` sends libdispatch round a retry
    /// loop that re-issues `-36` forever (`0x18d3ec49c b.eq 0x18d3ec488`), `0xf` is fatal, and every
    /// other value reaches a `cold` routine.
    ///
    /// It returns 0 *unconditionally*, with no already-satisfied re-read — the one structural
    /// difference from `guest_ulock_wait`, whose guard re-reads the compared word out of guest
    /// memory. There is nothing to re-read: a semaphore's count lives inside libdispatch's own
    /// object, not at an address this trap names, and the trap is only reached on the SLOW path
    /// (§3's table names it as such), i.e. after the guest's own counter decrement has already
    /// decided it must block. The signal side of that same fast/slow split is measured outright in
    /// §3c — a bare `ldaddl` with no trap.
    ///
    /// **There is deliberately no operation-word assert**, unlike its two neighbours.
    /// `guest_ulock_wait` and `guest_ulock_wake` both refuse an unmeasured `args[0]` because syscall
    /// 515/516 multiplex many operations through ONE syscall number, and an unmeasured operation
    /// width would silently deadlock. The semaphore traps do not multiplex: the trap number *is* the
    /// operation — §3a of
    /// `docs/superpowers/specs/2026-08-23-retrace-m18-stage2b-wqthread-measurements.md` read all
    /// seven of the family's stubs off libsystem_kernel and they are seven distinct numbers — and
    /// `args[0]` is the port. There is no operation word here to guard.
    pub fn guest_sem_wait(&mut self, args: [u64; 8]) -> u64 {
        // Final-review M7: a semaphore name is 32 bits; the register's upper half is not part of it.
        let port = args[0] as u32 as u64;
        // M49 Ruling T5-I2: a port an admitted sleep used as its cond_sem is refused, by value and
        // before anything moves, panicking below the trace like this trap's other refusals.
        self.sleep.check_sleep_semaphore("semaphore_wait_trap (-36)", args[0] as u32)
            .unwrap_or_else(|m| panic!("{m}"));
        // M49 S4: a port the semaphore traps touched is a semaphore a signal could wake early, so
        // `__semwait_signal` refuses it (`SleepModel::admit`).
        // M52 §3d (T3-dead-name): only a signal on a destroyed name was measured (it answers
        // KERN_INVALID_NAME); a wait on one is refused by value before anything moves.
        if self.sems.is_dead(port) {
            retrace_arch::refuse!(Threads, "semaphore_wait_trap (-36) on port {:#x}, a semaphore \
                 semaphore_destroy ended: only a signal on a destroyed name was measured \
                 (KERN_INVALID_NAME), not a wait.", port);
        }
        self.sleep.note_semaphore(args[0] as u32);
        // M52 §3d: the kernel's count first. A signal that found no waiter is kept, and so is
        // `semaphore_create`'s initial value, so the wait it satisfies returns 0 without blocking.
        if !self.sems.take(port) {
            self.threads.block(thread::BlockReason::Sem { port, deadline: None });
        }
        0
    }

    /// M52 §3d: `semaphore_timedwait_trap(port, sec, nsec)` — mach trap `-38`, box-answered and never
    /// forwarded (the host would sleep the recorder for real on a semaphore only the guest could
    /// signal). Returns the call's own `x0`: 0 for a wait that took the kernel's count or blocks
    /// (whose real answer, `KERN_OPERATION_TIMED_OUT`, comes at its wake, `sem_timed_out`), and
    /// `KERN_INVALID_VALUE` (18) for `nsec >= 10^9`, which blocks nothing (t0 M5). `{0, 0}` blocks
    /// with the deadline `now`, which the timed wake answers 49 at once, as native does.
    ///
    /// `Err` is a refusal by value (`check_sleep_semaphore`, or a destroyed name, which is
    /// unmeasured): record passes it to `wall_or_bug`, replay reports a `Divergence`. Both sides
    /// call this with the same `args` (symmetry rule 1) and nothing is recorded.
    pub fn guest_sem_timedwait(&mut self, args: [u64; 8]) -> Result<u64, String> {
        // Final-review M7: a semaphore name is 32 bits; the register's upper half is not part of it.
        let port = args[0] as u32 as u64;
        self.sleep.check_sleep_semaphore("semaphore_timedwait_trap (-38)", args[0] as u32)?;
        if self.sems.is_dead(port) {
            return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                "semaphore_timedwait_trap (-38) on port {:#x}, a semaphore semaphore_destroy ended: only \
                 a signal on a destroyed name was measured (KERN_INVALID_NAME), not a wait.", port)));
        }
        self.sleep.note_semaphore(args[0] as u32);
        let (sec, nsec) = (args[1] as u32, args[2] as u32);
        if nsec >= 1_000_000_000 { return Ok(retrace_arch::KERN_INVALID_VALUE); }
        if self.sems.take(port) { return Ok(0); }
        let ticks = sleep::ns_to_ticks(sec as u64 * 1_000_000_000 + nsec as u64);
        let deadline = self.now_guest().saturating_add(ticks);
        self.threads.block(thread::BlockReason::Sem { port, deadline: Some(deadline) });
        Ok(0)
    }

    /// M52 §3e: `swtch_pri` (-59) and `thread_switch` (-61), box-answered and never forwarded (t0
    /// M6). -59 admits any priority; -61 admits the thread port `MACH_PORT_NULL` and
    /// `SWITCH_OPTION_NONE`, `DEPRESS` and `WAIT`, any time (the options real callers pass: libdispatch's
    /// `_dispatch_preemption_yield` and `_dispatch_contention_usleep`). WAIT returns after one stride
    /// rather than `t` ms, the safer error of §3h. Every admitted call is a zero-tick yield: it adds
    /// one `SYNTH_TSC_STRIDE` (R11, so a sole yielder beside a sleeper walks to the sleeper's deadline
    /// with no idle jump), blocks `Yield`, and `schedule_after_block` ends the yield and picks the
    /// next runnable thread after it. Returns 0 either way, as native does.
    ///
    /// `Err` is a refusal by value: record passes it to `wall_or_bug`, replay reports a `Divergence`.
    /// Both sides call this with the same `num` and `args` (symmetry rule 1); nothing is recorded.
    pub fn guest_yield(&mut self, num: u64, args: [u64; 8]) -> Result<u64, String> {
        if num == retrace_arch::MACH_THREAD_SWITCH {
            let (port, option) = (args[0] as u32, args[1] as u32 as u64);
            let measured = matches!(option, retrace_arch::SWITCH_OPTION_NONE | retrace_arch::SWITCH_OPTION_DEPRESS
                | retrace_arch::SWITCH_OPTION_WAIT);
            if port != 0 || !measured {
                return Err(retrace_arch::wall(retrace_arch::WallCategory::Threads, format!(
                    "thread_switch (mach trap -61) with thread {:#x}, option {} ({}): only MACH_PORT_NULL with \
                     SWITCH_OPTION_NONE (0), DEPRESS (1) and WAIT (2) are modelled, the options real callers pass",
                    port, option as u32,
                    match option { 0 => "NONE", 1 => "DEPRESS", 2 => "WAIT", _ => "not in mach/thread_switch.h" })));
            }
        }
        self.synthetic_tsc = self.synthetic_tsc.wrapping_add(SYNTH_TSC_STRIDE);
        self.threads.block(thread::BlockReason::Yield);
        Ok(0)
    }

    /// M52 §3d: `tid`'s `semaphore_timedwait_trap` reached its deadline: the kernel answers
    /// `KERN_OPERATION_TIMED_OUT` in `x0`, carry clear. Below the trace, so K8's refusal (a signal
    /// pending on the thread) panics with its text on both sides.
    fn sem_timed_out(&mut self, tid: usize) {
        self.deliver_wake(tid, retrace_arch::KERN_OPERATION_TIMED_OUT, false, &[]).unwrap_or_else(|m| panic!("{m}"));
    }

    /// M52 §3d: a successful `semaphore_create` (3418) named `port` and started it at `value`. Both
    /// Forward arms call this after the reply lands, with the value read from the request and the
    /// port from the reply (`learn_clock_service`'s shape).
    pub fn note_semaphore_created(&mut self, port: u32, value: u32) { self.sems.create(port as u64, value); }

    /// M52 §3d (T0-M5, T3-dead-name): a successful `semaphore_destroy` (3419) on `port`. Every guest
    /// thread blocked on it wakes with `KERN_TERMINATED` (37), through `deliver_wake` so K8 holds;
    /// then the count is dropped and the name is dead: a later signal answers `KERN_INVALID_NAME`.
    /// Both Forward arms call this after the destroy lands.
    pub fn note_semaphore_destroyed(&mut self, port: u32) -> Result<(), String> {
        for tid in self.threads.sem_waiters_on(port as u64) {
            self.deliver_wake(tid, retrace_arch::KERN_TERMINATED, false, &[])?;
        }
        self.sems.destroy(port as u64);
        Ok(())
    }

    /// `semaphore_signal_trap(port)` — mach trap `-33`. `args[0]` is the port name; returns the
    /// woken tids for the reason `guest_ulock_wake` does: M17 materialises a signal pended on a
    /// thread that could not run at the wake that makes it runnable, and that site needs the
    /// identity of who woke.
    ///
    /// **Never forwarded**, for `guest_sem_wait`'s reason exactly — and **no operation-word assert**,
    /// for `guest_sem_wait`'s reason exactly (the trap number is the operation).
    ///
    /// **Returns 0 (`KERN_SUCCESS`), and again 0 is the only safe answer** (§3's table):
    /// `_dispatch_sema4_signal` treats a non-zero return as fatal (`cbnz w0, …cold.7`), with
    /// `-301` separately fatal (`cmn w0, #0x12d`). Returned whether or not anyone was parked.
    ///
    /// An empty `woken` is a legal, ordinary outcome, not an error: §5 item 7 measured that the
    /// signal's **fast path issues no trap at all** — a bare `ldaddl` on the counter at `sem+0x30`,
    /// with only the negative (a waiter exists) case falling through to the trap. So a worker
    /// signalling a semaphore nobody is parked on produces no landmark whatsoever, and this seam
    /// must never read "woke nobody" as a lost wake.
    ///
    /// Reads and writes no guest memory, so the recorded event carries no writes and replay's mirror
    /// recomputes this identically from the same `(num, args)`.
    pub fn guest_sem_signal(&mut self, args: [u64; 8]) -> (u64, Vec<usize>) {
        // Final-review M7: a semaphore name is 32 bits; the register's upper half is not part of it.
        let port = args[0] as u32 as u64;
        // M49 Ruling T5-I2 and S4, as in `guest_sem_wait`.
        self.sleep.check_sleep_semaphore("semaphore_signal_trap (-33)", args[0] as u32)
            .unwrap_or_else(|m| panic!("{m}"));
        // M52 §3d (T3-dead-name): native answers KERN_INVALID_NAME for a signal on a destroyed name.
        if self.sems.is_dead(port) { return (retrace_arch::KERN_INVALID_NAME, vec![]); }
        self.sleep.note_semaphore(args[0] as u32);
        let woken = self.threads.unblock_sem_waiters_on(port);
        // **`-33` wakes exactly ONE waiter; the plural case is a DIFFERENT TRAP.** Task 1 §3a read
        // the whole family off libsystem_kernel's own stubs, and `-34` is `_semaphore_signal_all_trap`
        // — a separate selector, still refused by `is_mach_semaphore_trap`'s guard because no run has
        // ever issued it. `unblock_sem_waiters_on` wakes every waiter on the port, which is the right
        // shape for that future `-34` arm and the WRONG one here the moment two threads park on one
        // semaphore: the extra thread would return 0 from a wait it should still be blocked in, and
        // it would do so silently, with record and replay agreeing.
        //
        // Refused BY VALUE rather than documented, matching this file's neighbours — `guest_ulock_wake`'s
        // operation-word assert, `guest_workq_park`'s `(0,0,0)` assert, M17's `deliver_to.len() <= 1`.
        // A sentence does not stop a wrong answer. No fixture in this tree parks two threads on one
        // port, which is exactly why the bound has to be here rather than left to a future reader.
        //
        // Placed in the box, BELOW the trace, deliberately: both dispatch loops reach it through the
        // same call, so it is symmetric by construction and there is no second site to keep in step.
        //
        // What servicing the plural case owes first: an arm for `-34` in both loops, a decision on
        // whether `-33` should wake the LONGEST-parked waiter rather than the lowest-indexed one
        // (`unblock_sem_waiters_on` imposes table order, which is arbitrary once there are two), and
        // a guest that measures either.
        if woken.len() > 1 {
            retrace_arch::refuse!(Threads, "semaphore_signal_trap (-33) on port {:#x} found {} waiters parked ({woken:?}), but \
             -33 wakes exactly ONE. Waking all of them is _semaphore_signal_all_trap (-34), a \
             separate trap this box does not service — it is still refused by name by \
             retrace_arch::is_mach_semaphore_trap. Servicing the plural case owes a -34 arm in \
             BOTH dispatch loops and a measured answer to WHICH waiter -33 wakes when several are \
             parked; table order is arbitrary. Measure a guest that parks two threads on one \
             semaphore before modelling this.",
            port, woken.len());
        }
        // M52 §3d: a signal that woke nobody is the kernel's to keep: the next wait takes it.
        if woken.is_empty() { self.sems.signal(port); }
        (0, woken)
    }

    /// Is the box where a pick is still owed, because nothing could run, and a thread waits on another program? Only replay can be there: the recorder waits for
    /// that program instead of stopping, so the recording ends here because its recorder was stopped, and the deadlock the pick reports is not what happened.
    /// Read from the box's state, so it holds after a checkpoint too.
    pub fn stopped_while_waiting(&self) -> bool { self.threads.needs_reschedule() && !self.watched().is_empty() }

    /// M41 §3a: make a pending reschedule NOW — the switch `run()` and `step()` would otherwise
    /// make on their next entry. Idempotent (a no-op while the current thread is runnable), and it
    /// is the same switch at the same point in the guest's own syscall sequence, so the schedule
    /// stays a pure function of it (symmetry rule 2). `ReplaySession::finish_event` calls it, so a
    /// debugger position (n, 0) after a blocking event already shows the thread that runs next.
    pub fn settle_schedule(&mut self) -> Result<(), Unsupported> {
        // M53 §3f: a landmark has just returned, so `ITIMER_REAL` is checked here, ahead of the pick (a
        // timer that ends the blocked thread's wait makes it runnable before the pick is made).
        if self.itimer.take_check() { self.fire_itimer(); }
        // A fire that ends the process is handed to the recorder by the next `run()`/`step()`, ahead of
        // any pick: there is no thread left to schedule.
        if self.itimer.has_terminal() { return Ok(()); }
        if self.threads.needs_reschedule() {
            self.schedule_after_block()?;
        }
        Ok(())
    }

    /// Pick and switch after the running thread blocked or exited.
    ///
    /// The pick is `ThreadTable::pick_next` — lowest-indexed runnable — or, for a sleep due in the
    /// settle that blocked it, `ThreadTable::pick_after` (rule 3 below). Both are pure functions of
    /// the guest's own syscall sequence. That is what lets record and replay schedule identically
    /// with NOTHING recorded and no trace-format change (symmetry rule 2).
    ///
    /// M46 §3e added time, and M48 §3d makes it one deadline queue (R7). It is still a pure function
    /// of box state, because every path that reaches here (`run()`, `step()`, replay's
    /// `finish_event`) reaches it at the same point in the guest's own syscall sequence:
    /// 1. **Overdue timers fire** (M46).
    /// 2. **Due waiters wake** (M48, `wake_due_threads`). Each thread whose timed wait has reached its
    ///    deadline wakes, in deadline order with ties by thread index, with its primitive's timeout
    ///    answer. A deadline already past at the call (node's 1 ns waits) wakes here, in the settle
    ///    that blocked it.
    /// 3. **The pick.** One exception (M49 Ruling T5-I1, widened by M52 §3e and R7): a thread that
    ///    yielded (`BlockReason::Yield`, ended first, before rule 1) or whose TIMED wait (any reason
    ///    with a deadline: sleep, kevent, cv, semaphore) was due in the very settle that blocked it,
    ///    a 0-tick or past deadline, yields. The pick is then the next runnable thread after it in
    ///    index order, wrapping around (`pick_after`), and the thread itself only when nothing else
    ///    can run. Without it, a polling loop on a 0-tick wait re-picks the poller forever and the
    ///    thread it waits on never runs (sleep_e2e's `pollzero`, M52's `sempoll` and `kqpoll`). A
    ///    sole yielder gets no idle jump: it is runnable, so its clock moved one stride in
    ///    `guest_yield` instead (R11).
    /// 4. **The idle jump.** If nothing is runnable and any deadline exists, `synthetic_tsc` jumps so
    ///    that the guest clock reads the earliest of ALL deadlines, workqueue timers and thread
    ///    deadlines alike. Rules 1–2 then run again, and the pick is retried. Since M53 §3f that
    ///    repeats while nothing is runnable and a deadline remains, because a jump to an `ITIMER_REAL`
    ///    expiry whose signal is ignored, masked or still pending wakes nobody (`IDLE_JUMPS_MAX`
    ///    bounds it). The timer fires in rule 1, beside the workqueue timers. The clock never moves
    ///    backwards (`kq::tsc_for_deadline`).
    /// 5. **Otherwise it is a deadlock**, a wall in `threads` since M50 (D1). Its text lists every thread's
    ///    state (each blocked reason with its deadline), the knote table and the guest kqueues.
    ///
    /// A deadline is reached only when some thread blocks. A guest that spins without blocking never
    /// lets a timer fire or a timed wait end. This is the cooperative scheduler's limit, extended to
    /// time (`docs/current-state.md`).
    pub fn schedule_after_block(&mut self) -> Result<(), Unsupported> {
        // M49 Ruling T5-I1 and M52 §3e (rule 3): the thread that blocked yielded, or its timed wait
        // was already due and rule 2 wakes it in this same settle, so the pick goes past it.
        let cur = self.threads.current();
        let mut timed = false;
        let mut due_poll = false;
        match self.threads.state_of(cur) {
            thread::ThreadState::Blocked(thread::BlockReason::Yield) => { self.threads.end_yield(cur); timed = true; }
            thread::ThreadState::Blocked(r) => { timed = r.deadline().is_some(); due_poll = timed; }
            _ => {}
        }
        // M66 (D3): another program's answer, looked at without waiting, before anything else is decided: a thread parked on an
        // outside connection or listener wakes here when the host is ready for it. At most one wake per call.
        let mut woke = self.outside_look(WakeAt::Entry, Some(0))?;
        self.fire_due_timers();
        self.fire_itimer();
        if self.itimer.has_terminal() { return Ok(()); }
        self.wake_due_threads();
        let yields = timed && self.threads.state_of(cur) == thread::ThreadState::Runnable;
        let mut next = if yields { self.threads.pick_after(cur) } else { self.threads.pick_next() };
        // Final-review I2 (R11, R15): a timed wait that was already due and finds nothing else runnable
        // re-picks itself. Like `guest_yield` it moves the clock one stride and takes no idle jump, so a
        // `{0,0}` poller beside a sleeper walks to the sleeper's deadline. A real `Yield` already paid
        // its stride in `guest_yield`. Box state on both sides: this path is shared by record and replay.
        if yields && due_poll && next == Some(cur) {
            self.synthetic_tsc = self.synthetic_tsc.wrapping_add(SYNTH_TSC_STRIDE);
        }
        // M53 §3f: a jump to a deadline that wakes nobody (an ignored or masked SIGALRM, an interval
        // timer between two expiries) is followed by the next, so the idle jump repeats while nothing
        // is runnable and a deadline remains. Each pass moves the clock to a strictly later deadline.
        // The pass count is capped, so an interval timer whose signal nothing takes ends at D1 rather
        // than spinning the recorder for ever (natively that program hangs).
        //
        // M66 (D4): the idle point is also where record waits on the host, in real time, for another program to answer: for up to
        // the length of the jump when a deadline is left (the other program answering first is a wake and the clock does not jump,
        // the deadline coming first is today's jump), without bound when none is. `idle_pass` is the pass that found no deadline.
        let mut idle_pass = None;
        for pass in 0..IDLE_JUMPS_MAX as u32 {
            if next.is_some() { break; }
            let earliest = [self.kq.earliest_deadline(), self.threads.earliest_deadline(), self.itimer.deadline()]
                .into_iter().flatten().min();
            let target = earliest.map(|d| kq::tsc_for_deadline(self.synthetic_tsc, self.timebase_offset(), d));
            // Nothing can run now, so the wait takes its time on the host too: what the program stored must not stay behind in retrace meanwhile. Asked at every pass:
            // a timer that goes off and wakes nobody (an ignored SIGALRM) makes one long wait of many short ones, with no system call in between.
            self.shared_before_wait(target.map(|t| t.wrapping_sub(self.synthetic_tsc)))?;
            let Some(target) = target else { idle_pass = Some(pass); break };
            let jump = target.wrapping_sub(self.synthetic_tsc);
            // Record waits the whole jump on the host when something is parked on another program.
            let waited = !woke && self.stall.is_some() && !self.watched().is_empty();
            if !woke && self.outside_look(WakeAt::Idle { pass }, Some(jump))? {
                woke = true;
                next = self.threads.pick_next();
                break;
            }
            self.synthetic_tsc = target;
            // M63's sleep for a live child, and M66's for a program that holds a connection to another program, unless the look above
            // already waited the jump out.
            if !waited { self.sleep_real_time_for_jump(jump); }
            self.fire_due_timers();
            self.fire_itimer();
            if self.itimer.has_terminal() { return Ok(()); }
            self.wake_due_threads();
            next = self.threads.pick_next();
        }
        // M66 (D4): nothing runnable and no deadline: only another program can end the wait.
        if next.is_none() && !woke {
            if let Some(pass) = idle_pass {
                if self.outside_look(WakeAt::Idle { pass }, None)? { next = self.threads.pick_next(); }
            }
        }
        match next {
            Some(tid) => { self.switch_to_thread(tid); self.stall_switched_in(); Ok(()) }
            // M50 D1: a wall, not a panic. Both causes are possible (a real deadlock in the guest, or
            // a wake retrace does not model), so the line names both.
            None => {
                Err(Unsupported::new(WallCategory::Threads, format!(
                    "DEADLOCK - every thread is blocked and nothing is left to wake one ({} live of {} \
                     total; states {:?}). Natively this program would hang here; if it does not, this is a \
                     bug in retrace: please report it. Knotes: {:?}. Guest kqueues: {:?}",
                    self.threads.live(),
                    self.threads.len(),
                    (0..self.threads.len()).map(|i| self.threads.state_of(i)).collect::<Vec<_>>(),
                    self.kq,
                    self.gkq
                ) + &self.sigsuspend_clause()))
            }
        }
    }

    /// M52 §3i: start watching for a stall. Record calls this once, after the initial snapshot;
    /// replay never does. Every pick `schedule_after_block` makes then restarts the watch.
    pub fn watch_for_stalls(&mut self) {
        // M62 T2: record-only control plane. `RETRACE_STALL_SECS` replaces the threshold, and
        // `RETRACE_STALL_ENDS` makes a fired line end the recording as a wall. Neither reaches the trace.
        let secs = std::env::var("RETRACE_STALL_SECS").ok().and_then(|v| v.parse::<u64>().ok()).filter(|&n| n > 0)
            .unwrap_or(STALL_AFTER_SECS);
        let mut ends = std::env::var_os("RETRACE_STALL_ENDS").is_some_and(|v| !v.is_empty());
        // M64: the proof assumes the guest cannot see time pass except through an exit. With CNTKCTL_EL1.EL0VCTEN
        // (bit 1), EL0VTEN (bit 8), EL0PCTEN (bit 0) or EL0PTEN (bit 9) set the guest could read a counter or timer directly, and two samples
        // with equal registers and memory would prove nothing. Then the watch never proves, so never ends.
        if ends && self.cntkctl_el1() & ((1 << 0) | (1 << 1) | (1 << 8) | (1 << 9)) != 0 { ends = false; }
        self.stall = Some(stall::StallWatch::new(secs * stall::TICKS_PER_SEC).ending(ends));
        self.stall_switched_in();
    }

    /// A switch-in (C8): every pick `schedule_after_block` makes, a re-pick of the same thread
    /// included. `run()`'s entry is never one: it is re-entered after every landmark.
    fn stall_switched_in(&mut self) {
        let Some(w) = self.stall.as_mut() else { return };
        w.switched_in(host_ticks());
        let at = w.fire_at();
        self.arm_stall_timer(at);
    }

    /// Arm the guest's virtual timer to exit at host tick `at`. The virtual count is the host's
    /// minus the vCPU's offset. Unmasking is what re-arms it after HVF masked it on its last exit.
    fn arm_stall_timer(&self, at: u64) {
        let off = self.vcpu.vtimer_offset().expect("vtimer offset");
        self.vcpu.set_sys(sysreg::CNTV_CVAL_EL0, at.wrapping_sub(off)).expect("arm CNTV_CVAL");
        self.vcpu.set_sys(sysreg::CNTV_CTL_EL0, 1).expect("arm CNTV_CTL");
        self.vcpu.set_vtimer_mask(false).expect("unmask vtimer");
    }

    /// M64: while proving, arm the next sample 10 ms out before every guest entry. HVF masks the vtimer on
    /// its own exit and a sign or TLBI stub can swallow one, so arming here, whatever ran since the last
    /// exit, means the guest never enters with the timer masked. Nothing changes when not proving.
    fn arm_sample_timer(&mut self) {
        if self.stall.as_mut().is_some_and(|w| w.ends() && w.prover().is_some()) {
            self.arm_stall_timer(host_ticks() + stall::SAMPLE_TICKS);
        }
    }

    /// M64: the registers a sample compares, in `stall::RegState`'s layout.
    pub fn reg_state(&self) -> stall::RegState {
        let mut s = [0u64; stall::REG_WORDS];
        let r = self.regs_snapshot();
        s[..31].copy_from_slice(&r.x);
        s[31] = r.pc;
        s[32] = r.sp_el0;
        s[33] = r.cpsr;
        for i in 0..32u32 {
            let q = self.vcpu.get_simd(simd::q(i)).unwrap();
            s[34 + 2 * i as usize] = q as u64;
            s[35 + 2 * i as usize] = (q >> 64) as u64;
        }
        s[98] = self.vcpu.get_reg(reg::FPCR).unwrap();
        s[99] = self.vcpu.get_reg(reg::FPSR).unwrap();
        s[100] = self.vcpu.get_sys(sysreg::TPIDR_EL0).unwrap();
        s[101] = self.vcpu.get_sys(sysreg::TPIDRRO_EL0).unwrap();
        s
    }

    /// M64: a digest of all guest memory, read in place from the backings (no copy, no allocation):
    /// each backing's `ipa` and `len`, then its bytes as little-endian words (lengths are page
    /// multiples), in four interleaved lanes folded at the end.
    pub fn memory_digest(&self) -> u64 {
        const K: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut lane = [0u64; 4];
        let mix = |l: u64, w: u64| (l ^ w).wrapping_mul(K).rotate_left(29);
        for (n, bk) in self.backings.iter().enumerate() {
            lane[0] = mix(lane[0], bk.ipa);
            lane[1] = mix(lane[1], bk.len as u64);
            // SAFETY: `host`/`len` are a live, page-aligned `alloc_pages` range owned by this Backing.
            let words = unsafe { std::slice::from_raw_parts(bk.host as *const u64, bk.len / 8) };
            let mut chunks = words.chunks_exact(4);
            for c in &mut chunks {
                for k in 0..4 { lane[k] = mix(lane[k], u64::from_le(c[k])); }
            }
            for w in chunks.remainder() { lane[n & 3] = mix(lane[n & 3], u64::from_le(*w)); }
        }
        lane.iter().fold(0, |a, &l| mix(a, l))
    }

    /// M64: CNTKCTL_EL1, whose bits 0 (EL0PCTEN), 1 (EL0VCTEN), 8 (EL0VTEN) and 9 (EL0PTEN) let EL0 read a counter and
    /// timer without an exit. Test-facing and read once by `watch_for_stalls`.
    pub fn cntkctl_el1(&self) -> u64 { self.vcpu.get_sys(sysreg::CNTKCTL_EL1).unwrap() }

    /// Print one diagnostic line of the stall watch. Not `eprintln!`, which panics once stderr's reader
    /// is gone: a diagnostic line must never end a recording with the bug banner. M63b: a child recorder
    /// (`record --child`, which sets RETRACE_CHILD_QUIET) keeps its own lines off the child's stderr.
    fn stall_say(line: &str) {
        if std::env::var_os("RETRACE_CHILD_QUIET").is_none() {
            use std::io::Write;
            let _ = writeln!(std::io::stderr(), "{line}");
        }
    }

    /// After every `hv_vcpu_run` on record, with that exit's `reason`: the stall watch.
    ///
    /// Without `RETRACE_STALL_ENDS`, C8's line is printed once when the running thread has stalled.
    /// HVF masks the vtimer on its exit and it stays masked until the next switch-in re-arms it,
    /// so a stalled thread costs one exit. No re-arm is needed after a vtimer exit that names
    /// nothing: the ready set cannot change without a VM exit (a thread becomes runnable only by a
    /// wake from the running thread's own traps or by a deadline, which moves only on timebase
    /// reads, themselves exits), and this runs after every `vcpu.run()`.
    ///
    /// M64: with it, the line fires into a prover instead. Every 10 ms of host time a timer exit at EL0
    /// is a sample of registers and (at most once a second) memory; the recording ends only when the
    /// same registers and memory recur with nothing in between. Any other exit, and a timer exit that
    /// lands in retrace's own EL1 vector code, is an interruption that forgets the samples: two samples
    /// must never straddle a trap.
    fn check_stall(&mut self, reason: u32) -> Option<Unsupported> {
        let w = self.stall.as_mut()?;
        let now = host_ticks();
        let cur = self.threads.current();
        if !w.ends() {
            if !w.elapsed(now) { return None; }
            let runnable = self.threads.runnable_except(cur);
            let timed = self.threads.timed_blocked_except(cur);
            if let Some(line) = self.stall.as_mut().unwrap().check(now, cur, &runnable, &timed) { Self::stall_say(&line); }
            return None;
        }
        if w.prover().is_none() {
            if !w.elapsed(now) { return None; }
            let runnable = self.threads.runnable_except(cur);
            let timed = self.threads.timed_blocked_except(cur);
            if runnable.is_empty() && timed.is_empty() { return None; }
            self.stall.as_mut().unwrap().start_proving();
            if retrace_arch::verbose() {
                let secs = self.stall.as_ref().unwrap().threshold() / stall::TICKS_PER_SEC;
                Self::stall_say(&format!("[retrace] stall watch: thread {cur} has run {secs} s without blocking; checking whether it can leave its loop"));
            }
            return None;
        }
        let timer = reason == EXIT_VTIMER;
        let at_el0 = (self.vcpu.get_reg(reg::CPSR).unwrap() >> 2) & 3 == 0;
        if !timer || !at_el0 {
            self.stall.as_mut().unwrap().prover().unwrap().interrupted();
            return None;
        }
        let runnable = self.threads.runnable_except(cur);
        let timed = self.threads.timed_blocked_except(cur);
        if runnable.is_empty() && timed.is_empty() {
            self.stall.as_mut().unwrap().prover().unwrap().interrupted();
            return None;
        }
        let regs = self.reg_state();
        // The watch leaves `self` for the call so the digest closure can borrow it.
        let mut watch = self.stall.take().unwrap();
        let verdict = watch.prover().unwrap().sample(now, &regs, &mut || self.memory_digest());
        self.stall = Some(watch);
        match verdict {
            stall::Verdict::Proven { apart } => Some(Unsupported::stall(&stall::proven_what(cur, &runnable, &timed, apart))),
            stall::Verdict::Continue => None,
        }
    }

    /// Switch the vCPU from the running thread to `tid`.
    pub fn switch_to_thread(&mut self, tid: usize) {
        let cur = self.threads.current();
        if cur == tid {
            return;
        }
        // M42 §3a: the monitor belongs to the PE. Every switch follows a syscall exit, which has
        // already cleared the shadow; clearing it here states that a switch can never carry one.
        self.excl = None;
        let saved = self.save_ctx();
        *self.threads.ctx_mut(cur) = saved;
        self.threads.switch_to(tid);
        let next = self.threads.ctx_of(tid).clone();
        self.load_ctx(&next);
        // M48 §3f: the view follows the running thread. Native gives each thread its own SPRR
        // register, and with one vCPU a switch is when the register the hardware consults changes
        // (`jitwp_dyn twothreads`).
        self.sync_jit_view();
    }

    /// M57 §3e: the UUID of the shared cache this dynamic guest loaded, `None` for a static one.
    pub fn cache_uuid(&self) -> Option<[u8; 16]> { self.cache.as_ref().map(|c| c.uuid()) }

    /// Capture all backings + architectural registers as an Event::Snapshot.
    pub fn snapshot(&self) -> retrace_trace::Event {
        let mut mem = Vec::new();
        for bk in self.backings.iter() {
            let bytes = unsafe { std::slice::from_raw_parts(bk.host, bk.len) }.to_vec();
            mem.push(Region { ipa: bk.ipa, bytes });
        }
        retrace_trace::Event::Snapshot { regs: self.regs_snapshot(), mem }
    }
    /// The memory and registers as a recording ends with: for replay to compare (`diff_digests`), not to restore.
    pub fn final_memory(&self) -> retrace_trace::Event {
        let mem = self.backings.iter().map(|bk| {
            // SAFETY: a backing holds `len` bytes at `host` as long as the box lives.
            retrace_trace::Digests::of(bk.ipa, unsafe { std::slice::from_raw_parts(bk.host, bk.len) })
        }).collect();
        retrace_trace::Event::FinalMemory { regs: self.regs_snapshot(), mem }
    }
    /// The post-`svc` return address (ELR_EL1) — the execution position at a syscall trap.
    pub fn position(&self) -> u64 { self.vcpu.get_sys(sysreg::ELR_EL1).unwrap() }
    /// The current PC (for non-syscall exits).
    pub fn pc(&self) -> u64 { self.vcpu.get_reg(reg::PC).unwrap() }
    /// macOS 26 reads the guest's current CPU number from TPIDR_EL0[11:0] and cluster number from
    /// TPIDR_EL0[>=12] (`_os_cpu_number` / `_os_cpu_cluster_number`); a single-vCPU guest must
    /// present 0 here (cpu 0 / cluster 0). Test-facing accessor (M2-cpuid).
    pub fn tpidr_el0(&self) -> u64 { self.vcpu.get_sys(sysreg::TPIDR_EL0).unwrap() }
    /// The guest's TSD base (thread pointer): errno slot, pthread-self, etc. are read through it.
    /// Test-facing accessor (M2-cpuid).
    pub fn tpidrro_el0(&self) -> u64 { self.vcpu.get_sys(sysreg::TPIDRRO_EL0).unwrap() }

    /// Shared x0..x30 block, four per line — the part of `dbg_regs`'s layout that a saved
    /// `ThreadCtx` can also supply, factored out so `dbg_regs_of` renders a NON-current thread in
    /// the exact same shape without duplicating the format string.
    fn format_gprs(x: &[u64; 31]) -> String {
        let mut s = String::new();
        for (i, xi) in x.iter().enumerate() {
            s += &format!("x{i:<2}={xi:#018x}  ");
            if i % 4 == 3 { s.push('\n'); }
        }
        s
    }

    /// Bring-up diagnostic: dump x0..x30, SP_EL0, PC, ELR/SPSR/FAR as a multi-line string.
    pub fn dbg_regs(&self) -> String {
        let mut x = [0u64; 31];
        for (i, xi) in x.iter_mut().enumerate() { *xi = self.vcpu.get_reg(reg::x(i as u32)).unwrap(); }
        let mut s = Self::format_gprs(&x);
        s += &format!("\nsp={:#x} pc={:#x} elr={:#x} far={:#x} spsr={:#x}",
            self.vcpu.get_sys(sysreg::SP_EL0).unwrap(), self.pc(),
            self.vcpu.get_sys(sysreg::ELR_EL1).unwrap(), self.last_far, self.spsr());
        s
    }

    /// M15: render a specific thread's registers. For the CURRENT thread this reads the live vCPU,
    /// because the table's slot is stale between switches (only `switch_to_thread` writes it back)
    /// — the same reason `checkpoint()` folds the vCPU in before cloning the table. For any other
    /// thread the table IS the authority: that thread is not on the vCPU.
    ///
    /// `far` has no per-thread meaning (`last_far` is the box's last fault address, not a saved
    /// register) — 0 for a non-current thread, the honest "not applicable" value, rather than
    /// reusing the box's possibly-unrelated last fault.
    pub fn dbg_regs_of(&self, tid: usize) -> Option<String> {
        if tid >= self.threads.len() { return None; }
        if tid == self.threads.current() {
            return Some(self.dbg_regs());
        }
        let ctx = self.threads.ctx_of(tid);
        let mut s = Self::format_gprs(&ctx.regs.x);
        s += &format!("\nsp={:#x} pc={:#x} elr={:#x} far={:#x} spsr={:#x}",
            ctx.regs.sp_el0, ctx.regs.pc, ctx.elr, 0, ctx.spsr);
        Some(s)
    }

    /// M43 §3g: thread `tid`'s full register context, FP included. The current thread's comes off
    /// the live vCPU, because the table's slot is stale between switches (`dbg_regs_of`'s own split).
    /// Any other thread's is the saved one. None for an id past the table.
    pub fn thread_ctx(&self, tid: usize) -> Option<thread::ThreadCtx> {
        if tid >= self.threads.len() { return None; }
        if tid == self.threads.current() { return Some(self.save_ctx()); }
        Some(self.threads.ctx_of(tid).clone())
    }

    /// M43 §3g: the readable prefix of `[va, va + len)`. Each 16 KiB page goes through the guest's
    /// own stage-1 walk, as `insn_at` reads. It stops at the first byte that does not translate or
    /// read, so lldb's 0x200-byte reads that straddle a mapping's end get the mapped part (t0 L8).
    /// Never panics: an address past 47 bits translates to None, and the arithmetic saturates.
    pub fn read_va_prefix(&self, va: u64, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len.min(1 << 16));
        let mut a = va;
        while out.len() < len {
            let Some(ipa) = self.va_to_ipa(a) else { break };
            let page_end = (a | (GRANULE as u64 - 1)).saturating_add(1);
            let n = ((page_end - a) as usize).min(len - out.len());
            if ipa.checked_add(n as u64).is_none() { break; }
            match self.read_guest_checked(ipa, n) {
                Some(b) => out.extend_from_slice(&b),
                None => break,
            }
            a = a.saturating_add(n as u64);
            if a == u64::MAX { break; }
        }
        out
    }

    /// Bring-up diagnostic: walk the guest AArch64 frame-pointer chain from x29, returning up to
    /// `max` return addresses (PAC bits stripped by masking to the guest IPA space). Return
    /// addresses are `pacibsp`-signed on the stack; masking recovers the raw VA (dyld ~0x1_4000_0000).
    pub fn dbg_backtrace(&self, max: usize) -> String {
        let mut s = String::new();
        let mut fp = self.vcpu.get_reg(reg::x(29)).unwrap();
        let pc = self.vcpu.get_reg(reg::PC).unwrap();
        s += &format!("  pc  {pc:#x}\n");
        for _ in 0..max {
            if fp == 0 || self.host_span(fp).is_none() || fp & 0x7 != 0 { break; }
            let saved_fp = self.read_u64(fp);
            let ret = self.read_u64(fp + 8) & (IPA_LIMIT - 1); // strip PAC bits
            if ret == 0 { break; }
            s += &format!("  ret {ret:#x}\n");
            if saved_fp <= fp { break; } // stacks grow down; fp must increase up the chain
            fp = saved_fp;
        }
        s
    }

    /// M50 (spec §3c, D4): a guest's own synchronous exception that retrace does not record yet, as
    /// a wall in `exceptions`; None for one only retrace's own code takes (a same-EL abort, a debug
    /// exception outside the debugger), which stays a bug. Since M51 an EL0 trap instruction the program
    /// executes converts to the crash native has before it gets here, so the trap rows are backstops; AMX
    /// (0x3f) and 0x18 remain walls. The line names the instruction word and its pc. A
    /// vector-relayed exception's pc is ELR_EL1, because the live PC is parked in the trampoline.
    fn exception_wall(&self, esr: u64) -> Option<Unsupported> {
        let ec = (esr >> 26) & 0x3f;
        let name = match ec {
            0x00 => "an undefined instruction".to_owned(),
            0x01 => "a trapped wfi or wfe".to_owned(),
            0x07 => "a trapped SIMD or floating-point access".to_owned(),
            0x0e => "an illegal execution state".to_owned(),
            0x18 => "a trapped system register access".to_owned(),
            0x1c => "a pointer authentication failure".to_owned(),
            0x22 => "a misaligned pc".to_owned(),
            0x26 => "a misaligned stack pointer".to_owned(),
            0x2c => "a trapped floating-point exception".to_owned(),
            0x3c => format!("brk #{:#x}", esr & 0xffff),
            0x3f => "an implementation-defined instruction (such as Apple's AMX)".to_owned(),
            _ => return None,
        };
        let pc = self.pc();
        let pc = if (TRAMPOLINE_IPA..TRAMPOLINE_IPA + 0x800).contains(&pc) {
            self.vcpu.get_sys(sysreg::ELR_EL1).unwrap()
        } else {
            pc
        };
        let w = self.read_va_prefix(pc, 4);
        let word = match w[..] {
            [a, b, c, d] => format!("{:#010x}", u32::from_le_bytes([a, b, c, d])),
            _ => "unreadable".to_owned(),
        };
        Some(Unsupported::new(WallCategory::Exceptions,
            format!("{name} at pc {pc:#x} (exception class {ec:#04x}, instruction {word})")))
    }

    /// Decode a non-syscall VM exit into a legible one-line diagnostic: the ESR exception class,
    /// the ISS, the faulting VA/IPA (VA==IPA under our identity map) and whether that IPA is
    /// staged in any backing, and the PC. This turns a dyld bring-up failure ("Stop::Other
    /// esr=0x…") into a classified, addressable clue (data/instruction abort at an unmapped IPA,
    /// a trapped MSR/MRS, etc.).
    pub fn describe_stop(&self, esr: u64) -> String {
        let ec = (esr >> 26) & 0x3f;
        let iss = esr & 0x1ff_ffff;
        let class = match ec {
            0x20 | 0x21 => "instruction abort",
            0x24 | 0x25 => "data abort",
            0x18        => "MSR/MRS/sysreg trap",
            0x00        => "unknown/uncategorized",
            _           => "exception",
        };
        let far = self.last_far;
        let mapped = if self.host_span(far).is_some() { "mapped" } else { "UNMAPPED" };
        // For a trampoline-relayed EL0 exception the live PC is the trampoline; the faulting EL0
        // PC is in ELR_EL1. Report both. For a data/instruction abort, ISS[5:0] is the DFSC/IFSC.
        let elr = self.vcpu.get_sys(sysreg::ELR_EL1).unwrap();
        format!("non-syscall exit: {class} (EC={ec:#04x} ISS={iss:#x} FSC={:#x}) far/ipa={far:#x} ({mapped}) pc={:#x} elr={elr:#x}",
                iss & 0x3f, self.pc())
    }

    /// Capture COMPLETE internal state at the current (arbitrary) position — the M4 checkpoint
    /// primitive. Unlike `snapshot()` (trace format, landmark-0-only-correct on restore), this
    /// additionally captures FP/SIMD state and the true values of every field `restore()` defaults.
    pub fn checkpoint(&self) -> BoxState { self.checkpoint_like(None) }

    /// M68: the same, in which a block of memory that holds what it held in `like` is that one's: a debugger keeps many of one stretch, of which each has changed little.
    pub fn checkpoint_like(&self, like: Option<&BoxState>) -> BoxState {
        let mut mem = Vec::new();
        for bk in self.backings.iter() {
            // SAFETY: a backing is `len` bytes of retrace's own memory, and no vCPU runs while this is read.
            let bytes = unsafe { std::slice::from_raw_parts(bk.host, bk.len) };
            mem.push(Kept::of(bk.ipa, bytes, like.and_then(|l| l.mem.iter().find(|k| k.ipa == bk.ipa))));
        }
        let mut fp = [0u128; 32];
        for (i, fi) in fp.iter_mut().enumerate() { *fi = self.vcpu.get_simd(simd::q(i as u32)).unwrap(); }
        BoxState {
            regs: self.regs_snapshot(), fp,
            fpcr: self.vcpu.get_reg(reg::FPCR).unwrap(),
            fpsr: self.vcpu.get_reg(reg::FPSR).unwrap(),
            tpidr_el0: self.vcpu.get_sys(sysreg::TPIDR_EL0).unwrap(),
            elr: self.vcpu.get_sys(sysreg::ELR_EL1).unwrap(),
            spsr: self.vcpu.get_sys(sysreg::SPSR_EL1).unwrap(),
            mem,
            reservations: self.reservations.clone(),
            noaccess: self.noaccess.clone(),
            // M14: the RUNNING thread's context lives on the vCPU, not in the table — the table's
            // copy is only refreshed by `switch_to_thread`, so it is stale for whoever is running.
            // Fold the live registers back in before carrying it, or a checkpoint taken between two
            // switches restores the current thread to wherever it was at the LAST switch.
            threads: {
                let mut t = self.threads.clone();
                let cur = t.current();
                *t.ctx_mut(cur) = self.save_ctx();
                t
            },
            // M14 t7 fix round 1: carried, not re-derived — see the field comment on `BoxState`.
            thread_start_pc: self.thread_start_pc,
            // M18: carried for the same reason — see the `BoxState` field comment.
            wq_thread_pc: self.wq_thread_pc,
            pthread_size: self.pthread_size,
            mmap_next: self.mmap_next,
            bootstrap_port: self.bootstrap_port,
            cache_installed: self.cache.is_some(),
            shared_region_end: self.shared_region_end,
            last_far: self.last_far,
            synthetic_tsc: self.synthetic_tsc,
            cache_refault_ipa: self.cache_refault_ipa,
            cache_refault_count: self.cache_refault_count,
            pac_enabled: self.pac_enabled,
            stack_top: self.stack_top,
            stack_size: self.stack_size,
            fd_slots: self.fds.slots(),
            sigtable: self.sigtable.clone(),
            fall_throughs: self.fall_throughs,
            kq: self.kq.clone(),
            excl: self.excl.clone(),
            gkq: self.gkq.clone(),
            psynch: self.psynch.clone(),
            jit: self.jit.clone(),
            sleep: self.sleep.clone(),
            sems: self.sems.clone(),
            reclaim: self.reclaim,
            itimer: self.itimer.clone(),
            sockpark: self.sockpark.clone(),
            children: self.children.clone(),
        }
    }

    /// Rebuild a fresh guest from a `BoxState` captured at an ARBITRARY position — the M4 twin of
    /// `restore()` (which is only correct at landmark 0). Mirrors `restore()`'s structure exactly
    /// (fresh VM/vcpu, remap every backing, fixed EL1 sysregs, PAC keys, `set_trap_debug_exceptions`)
    /// but restores the TRUE captured values instead of `restore()`'s landmark-0 defaults for
    /// `reservations`/`mmap_next`/`bootstrap_port`/`cache`/`tpidr_el0`, plus FP/SIMD state `restore()`
    /// never touched at all. `l2_host`/`next_l3` are recomputed from the freshly-allocated `backings`
    /// — never stored raw (they are host pointers, meaningless across VM instances).
    pub fn from_checkpoint(state: &BoxState) -> Box_ {
        // M40: declared before `vm`/`vcpu` so an unwind mid-construction (a panic after some
        // backing is already `vm.map`ped) drops in reverse declaration order vcpu -> vm ->
        // backings, matching the field-order invariant on `pub struct Box_` above — never
        // backings first, which would munmap host pages while their stage-2 mapping is still live.
        let mut backings = Backings::new();
        let vm = Vm::create_with_ipa(IPA_BITS).expect("hv_vm_create");
        let vcpu = Vcpu::create(&vm).expect("hv_vcpu_create");
        for r in &state.mem {
            let (host, len) = alloc_pages(r.len().max(GRANULE));
            // SAFETY: `alloc_pages` gave at least `r.len()` bytes that nothing else uses.
            r.copy_to(unsafe { std::slice::from_raw_parts_mut(host, len) });
            vm.map(host, r.ipa, len, MemFlags::RWX).expect("hv_vm_map (from_checkpoint)");
            backings.push(Backing { host, ipa: r.ipa, len });
        }
        vcpu.set_sys(sysreg::MAIR_EL1,  MAIR_EL1_V).unwrap();
        vcpu.set_sys(sysreg::TCR_EL1,   TCR_EL1_V).unwrap();
        vcpu.set_sys(sysreg::TTBR0_EL1, PT_L1_IPA).unwrap();
        vcpu.set_sys(sysreg::CPACR_EL1, CPACR_FP_ON).unwrap();
        // M14 t6: the thread pointer is PER-THREAD now, so a constant here is wrong the moment a
        // checkpoint is taken while a child runs — it would hand that thread MAIN's TSD. The
        // captured table is the authority (`checkpoint` folds the live vCPU into `ctx_mut(current)`
        // before carrying it), and for a single-threaded guest that captured value IS `TSD_IPA`, so
        // every M0–M13 restore is identical to what this line did before. It joins `tlbi_stub_ready`
        // (M9 t3), the fd slots (M10) and the sigtable (M11) in ceasing to be re-derived HERE, for
        // the reason the `BoxState` comments give: a restore that contradicts the state it just
        // restored breaks quietly. That is a list of these four sites and NOT a count of the class
        // — M31 t5 retired the ordinal this comment used to carry, because it read as one; see the
        // note on `BoxState` for where the class is counted.
        let cur_tid = state.threads.current();
        vcpu.set_sys(sysreg::TPIDRRO_EL0, state.threads.ctx_of(cur_tid).tpidrro_el0).unwrap();
        vcpu.set_sys(sysreg::TPIDR_EL0, state.tpidr_el0).unwrap(); // captured, NOT forced to 0
        Self::set_pac_keys(&vcpu);
        vcpu.set_sys(sysreg::SCTLR_EL1, sctlr_mmu_on(state.pac_enabled)).unwrap();
        vcpu.set_sys(sysreg::VBAR_EL1, TRAMPOLINE_IPA).unwrap();
        vcpu.set_trap_debug_exceptions(true).unwrap(); // must not be omitted or step() stops trapping
        for i in 0..31 { vcpu.set_reg(reg::x(i as u32), state.regs.x[i]).unwrap(); }
        vcpu.set_reg(reg::PC, state.regs.pc).unwrap();
        vcpu.set_reg(reg::CPSR, state.regs.cpsr).unwrap();
        vcpu.set_sys(sysreg::SP_EL0, state.regs.sp_el0).unwrap();
        vcpu.set_sys(sysreg::ELR_EL1, state.elr).unwrap();   // captured EL1 return address (dead at a
        vcpu.set_sys(sysreg::SPSR_EL1, state.spsr).unwrap(); // step boundary, live at a syscall trap)
        vcpu.set_reg(reg::FPCR, state.fpcr).unwrap();
        vcpu.set_reg(reg::FPSR, state.fpsr).unwrap();
        for (i, &v) in state.fp.iter().enumerate() { vcpu.set_simd(simd::q(i as u32), v).unwrap(); }
        let l2_host = backings.iter().find(|b| b.ipa == PT_L2_IPA).map(|b| b.host)
            .unwrap_or(std::ptr::null_mut());
        if let Some(b) = backings.iter().find(|b| b.ipa == PT_L2_IPA) {
            assert_eq!(b.len, L2_PAGES * GRANULE, "from_checkpoint: the L2 array at {PT_L2_IPA:#x} is {} bytes, not {}", b.len, L2_PAGES * GRANULE);
        }
        for b in backings.iter().filter(|b| b.ipa >= PT_L3_BASE && b.ipa < PT_L3_CEIL) {
            assert_eq!(b.len, GRANULE,
                "from_checkpoint: backing at L3-window ipa {:#x} has len {} != GRANULE", b.ipa, b.len);
        }
        let next_l3 = backings.iter()
            .filter(|b| b.ipa >= PT_L3_BASE && b.ipa < PT_L3_CEIL)
            .map(|b| b.ipa + GRANULE as u64).max().unwrap_or(PT_L3_BASE);
        // M9 fix: if a flush ever ran before this checkpoint was captured, the TLBI stub is one of
        // `backings` (checkpoint() captures every backing) and was just re-mapped above — so it must
        // NOT be re-mapped again by a later `ensure_tlbi_stub()`, which would double-map its IPA and
        // panic (`hv_vm_map` rejects an overlapping range). The page table entry (ATTR_TRAMP) is
        // already restored as part of `state.mem`, so deriving readiness from the restored backings
        // is enough; nothing else needs redoing.
        let tlbi_stub_ready = backings.iter().any(|b| b.ipa == TLBI_STUB_IPA);
        let mut b = Box_ {
            vm, vcpu, backings,
            reservations: state.reservations.clone(),
            noaccess: state.noaccess.clone(),
            mmap_next: state.mmap_next,
            shared: Default::default(),
            bootstrap_port: state.bootstrap_port,
            l2_host, next_l3,
            last_far: state.last_far,
            watch_far: 0,
            synthetic_tsc: state.synthetic_tsc,
            cache_refault_ipa: state.cache_refault_ipa,
            cache_refault_count: state.cache_refault_count,
            cache: None,
            bps_armed: false,
            wps_armed: false,
            watch_ranges: Vec::new(),
            syscall_watch_hit: None,
            pac_enabled: state.pac_enabled,
            stack_top: state.stack_top,
            stack_size: state.stack_size,
            tlbi_stub_ready,
            // M10: DERIVED from the captured slots, never reset — see the BoxState field comment.
            // A fresh table here would tell a seeked session every fd is Free.
            fds: FdTable::from_slots(&state.fd_slots),
            // M11: RESTORED from the capture, never reset — see the BoxState field comment. A fresh
            // table here would tell a seeked session every signal is at its default disposition.
            sigtable: state.sigtable.clone(),
            fall_throughs: state.fall_throughs,
            // M14 t6: RESTORED from the capture, never reset — see the BoxState field comment. A
            // fresh table here would tell a seeked session the guest has exactly one thread, so the
            // scheduler would never pick the child and a join on it would deadlock. The RUNNING
            // thread's registers are additionally loaded onto the vCPU above, from the flat fields
            // that describe it; the table agrees with them, having been folded at capture.
            threads: state.threads.clone(),
            // M14 t7 fix round 1: RESTORED from the capture, never reset — see the `BoxState` field
            // comment. A `None` here would tell a restored session it never saw the guest's own
            // `bsdthread_register`, even when it did — the fail-loud `.expect()` this field exists
            // to prevent.
            thread_start_pc: state.thread_start_pc,
            // M18: RESTORED from the capture, never reset — see the `BoxState` field comment. A
            // `None` here would tell a restored session it never saw the guest's own
            // `bsdthread_register`, even when it did.
            wq_thread_pc: state.wq_thread_pc,
            pthread_size: state.pthread_size,
            // M28: NOT carried in `BoxState` — always the production default here, per the field
            // comment on `window_cap`.
            window_cap: PTR_WINDOW_CAP,
            // M30: NOT carried in `BoxState` either — it is test-only instrumentation nothing in
            // production reads, so a restored session counting its own disturbances from zero is
            // correct rather than lossy. Same argument as `window_cap` directly above.
            canary_disturbances: 0,
            // M42: RESTORED from the capture, never reset (spec §3f); see the `BoxState` field.
            kq: state.kq.clone(),
            excl: state.excl.clone(),
            child_rec: record_children::ChildRec::default(), stall: None, stream_log: None, faststep: None, fast_rest: Default::default(), fast_off: false, fast_miscount: false, net_held: net::Held::default(), host_clock: 0, clock_owed: 0,
            shared_region_end: state.shared_region_end,
            gkq: state.gkq.clone(),
            psynch: state.psynch.clone(),
            jit: state.jit.clone(),
            sleep: state.sleep.clone(),
            sems: state.sems.clone(),
            reclaim: state.reclaim,
            itimer: state.itimer.clone(),
            sockpark: state.sockpark.clone(),
            children: state.children.clone(),
        };
        if state.cache_installed { b.install_cache_pager(); }
        b.assert_jit_stamped();
        b
    }

    /// Bring-up/test diagnostic: dump V0..V31, FPCR, FPSR — the checkpoint round-trip's FP half of
    /// `dbg_regs()`. Kept separate from `dbg_regs()` deliberately: `dbg_regs()` is the `debug` CLI's
    /// `regs` command output (a byte-compare contract for existing golden-transcript tests); this is
    /// test-only and never wired into the CLI.
    pub fn dbg_fp_regs(&self) -> String {
        let mut s = String::new();
        for i in 0..32u32 {
            s += &format!("q{i:<2}={:#034x}  ", self.vcpu.get_simd(simd::q(i)).unwrap());
            if i % 2 == 1 { s.push('\n'); }
        }
        s += &format!("fpcr={:#x} fpsr={:#x}", self.vcpu.get_reg(reg::FPCR).unwrap(), self.vcpu.get_reg(reg::FPSR).unwrap());
        s
    }

    /// The shared-region window's end (M57 §3b).
    pub fn shared_region_end(&self) -> u64 { self.shared_region_end }

    /// Test-only diagnostic: the internal bookkeeping fields `checkpoint()`/`from_checkpoint()` must
    /// round-trip that have no other observable accessor. Never used by production code.
    #[doc(hidden)]
    pub fn dbg_internal_state(&self) -> String {
        format!("reservations={:?} mmap_next={:#x} bootstrap_port={:?} cache_installed={} last_far={:#x} synthetic_tsc={:#x} cache_refault_ipa={:#x} cache_refault_count={} pac_enabled={} kq={:?} gkq={:?} psynch={:?} jit={:?} sleep={:?} sems={:?} reclaim={:?} itimer={:?} sockpark={:?} children={:?} shared_region_end={:#x}",
            self.reservations, self.mmap_next, self.bootstrap_port, self.cache.is_some(),
            self.last_far, self.synthetic_tsc, self.cache_refault_ipa, self.cache_refault_count,
            self.pac_enabled, self.kq, self.gkq, self.psynch, self.jit, self.sleep, self.sems, self.reclaim, self.itimer, self.sockpark, self.children, self.shared_region_end)
    }

    /// Test-only (M46): the workqueue kqueue, for `checkpointparity.rs` and the box-level manager
    /// tests.
    #[doc(hidden)]
    pub fn dbg_kq(&self) -> &kq::WorkqKqueue { &self.kq }

    /// Test-only (M46): stage knote-table state on a static box, the way `checkpointparity.rs`
    /// stages every other field through a public method.
    #[doc(hidden)]
    pub fn dbg_kq_mut(&mut self) -> &mut kq::WorkqKqueue { &mut self.kq }

    /// Test-only (M48): the `MAP_JIT` set and its view, for `checkpointparity.rs` and the box-level
    /// JIT tests, which read its fields rather than `dbg_internal_state`'s string.
    #[doc(hidden)]
    pub fn dbg_jit(&self) -> &jit::JitSet { &self.jit }

    /// Test-only (M48): the guest kqueues, for the box tests and the restore-parity checks.
    #[doc(hidden)]
    pub fn dbg_gkq(&self) -> &gkq::GuestKqueues { &self.gkq }

    /// Test-only (M48): the psynch model, for `tests/psynch.rs`.
    #[doc(hidden)]
    pub fn dbg_psynch(&self) -> &psynch::Psynch { &self.psynch }

    /// Test-only (M48 Review Focus 5, T5-f): the psynch model, writable, so a test can plant the
    /// state an earlier silent divergence would leave.
    #[doc(hidden)]
    pub fn dbg_psynch_mut(&mut self) -> &mut psynch::Psynch { &mut self.psynch }

    /// Test-only (M49): the sleep model, for `tests/sleep.rs`.
    #[doc(hidden)]
    pub fn dbg_sleep(&self) -> &sleep::SleepModel { &self.sleep }

    /// Test-only (M49 §4): the sleep model, writable, so a test can plant the state an earlier
    /// silent divergence would leave (`dbg_psynch_mut`'s posture).
    #[doc(hidden)]
    pub fn dbg_sleep_mut(&mut self) -> &mut sleep::SleepModel { &mut self.sleep }

    /// Test-only (M46): write guest memory by VA, page by page, as the box's own event writes do.
    /// `gcdtimer_e2e` tampers an entry at its `svc` with this, to reach the replay-side validators.
    #[doc(hidden)]
    pub fn dbg_write_va(&mut self, va: u64, bytes: &[u8]) -> Result<(), String> {
        self.write_va_committing(va, bytes)
    }

    /// Test-only (M24 t2): the guest's memory map as `(ipa, len)` pairs — what `tests/restoreparity.rs`
    /// compares between a load box and a restore box built from that box's own snapshot.
    ///
    /// The `host` pointer is deliberately NOT exposed. Two boxes get their backings from two separate
    /// `mmap` calls, so hosts differ by construction and comparing them would be a test that can only
    /// fail. `(ipa, len)` is the part that is a record/replay contract: `load` derives it from the
    /// Mach-O and `restore` from the snapshot regions, by different code, and nothing checked that
    /// the two derivations agree.
    ///
    /// Kept out of `dbg_internal_state`'s string on purpose — that one is a round-trip diagnostic for
    /// scalar bookkeeping, and folding a whole region list into it would make every unrelated failure
    /// print a page of hex.
    #[doc(hidden)]
    pub fn dbg_backings(&self) -> Vec<(u64, usize)> {
        self.backings.iter().map(|b| (b.ipa, b.len)).collect()
    }

    /// Test-only (M24 t2): the next free L3 table IPA. `load` bumps it as `build_tables` mints
    /// tables; `restore` re-derives it by scanning the restored backings in the L3 window. Two
    /// independent derivations of one value, which is the shape that drifts — and a drift here is
    /// silent until a runtime exec-mmap promotion on replay mints an L3 at an IPA record never used.
    #[doc(hidden)]
    pub fn dbg_next_l3(&self) -> u64 { self.next_l3 }
    /// How much memory the program has here, which is what a checkpoint copies.
    pub fn memory_bytes(&self) -> usize { self.backings.iter().map(|b| b.len).sum() }

    /// Test-only (M32 Task 1): the diff-window length `forward_and_diff` would compute for a
    /// pointer argument at `ipa`, exposed so a measurement can ask "where does the window end"
    /// without a syscall number or an argument index in hand.
    ///
    /// This is `diff_window`'s `base = avail.min(self.window_cap)` term ONLY — not a general
    /// `diff_window` proxy. That reduction is exact here, not approximate: `dest_buffer` (which is
    /// the only thing that can widen a window past `base`) has no entry for `mach_msg2_trap`
    /// (`-47`) or any other mach trap — its match is keyed entirely on BSD syscall numbers — so for
    /// every `num` this accessor is used against, `dest_len_bytes` returns `None` and `diff_window`
    /// collapses to exactly this expression regardless of which `i`/`args` would have been passed.
    ///
    /// Returns `None` when `host_span` cannot resolve `ipa` at all — an unmapped pointer has NO
    /// window, which is a different fact from a window of length zero. Fix round 1 (Minor 5):
    /// collapsing those two into a bare `0` made a caller that asserts `len >= send_size` read
    /// "the hypothesis is REFUTED" for a buffer that was never mapped, rather than "this ipa isn't
    /// a valid argument to ask about" — the wrong failure for what actually went wrong.
    #[doc(hidden)]
    pub fn dbg_window_len_for(&self, ipa: u64) -> Option<usize> {
        self.host_span(ipa).map(|(_, avail)| avail.min(self.window_cap))
    }

    /// Test-only (M32 Task 1 fix round 1): the raw `window_cap` field of a `Box_` built by a
    /// PRODUCTION constructor — `load`/`load_dynamic`/`restore`/the `BoxState` restore path all
    /// hard-code it to `PTR_WINDOW_CAP`, and `set_window_cap_for_test` is the only thing that ever
    /// sets it otherwise (called only from `truncguard.rs`). Lets a proof assert that fact against
    /// a live instance instead of citing the four call sites as a sentence in a comment.
    #[doc(hidden)]
    pub fn dbg_window_cap(&self) -> usize { self.window_cap }

    /// Test-only (M31): `from_checkpoint` RE-DERIVES this from the restored backings
    /// (`backings.iter().any(|b| b.ipa == TLBI_STUB_IPA)`) rather than carrying it, exactly as it
    /// re-derives `next_l3` above — so it is a second derivation of one fact, and the parity guard
    /// compares both.
    #[doc(hidden)]
    pub fn dbg_tlbi_stub_ready(&self) -> bool { self.tlbi_stub_ready }

    /// Test-only (M31): the four debugger fields — not the only `Box_` state that lacked an
    /// accessor at the time this comment was written (`l2_host` still has none; `window_cap` got
    /// one, `dbg_window_cap`, in M32 Task 1), but the ones `tests/checkpointparity.rs` needs
    /// to *observe* that `from_checkpoint` resets them — an assertion about a field nothing can
    /// read is an assertion about nothing. Kept out of `dbg_internal_state` deliberately: that
    /// string is compared by `restoreparity.rs` too, and adding fields to it changes an existing
    /// contract.
    #[doc(hidden)]
    pub fn dbg_debug_state(&self) -> String {
        format!("bps_armed={} wps_armed={} watch_ranges={:?} syscall_watch_hit={:?}",
            self.bps_armed, self.wps_armed, self.watch_ranges, self.syscall_watch_hit)
    }

    /// Test-only: the guest's live PAC posture, read back from SCTLR_EL1 and cross-checked against
    /// the field the constructor derived. PANICS if they disagree — i.e. if some install site set
    /// SCTLR without going through `sctlr_mmu_on(pac_enabled)`. A posture mismatch between the four
    /// sites otherwise fails LATE (a replay divergence, or a silently mis-seeked session); this
    /// makes it fail in a unit test instead.
    #[doc(hidden)]
    pub fn dbg_pac_enabled(&self) -> bool {
        let live = self.vcpu.get_sys(sysreg::SCTLR_EL1).unwrap() & SCTLR_PAC_EN != 0;
        assert_eq!(live, self.pac_enabled,
            "SCTLR_EL1 PAC bits ({live}) disagree with Box_::pac_enabled ({}) — an install site \
             bypassed sctlr_mmu_on()", self.pac_enabled);
        live
    }

    /// Read back the hardware watchpoint slot-0 registers and MDSCR_EL1 straight off the vCPU.
    /// Test-only (M15 Task 6): debug registers are vCPU-global and deliberately absent from
    /// `ThreadCtx`, so a watchpoint armed before a context switch must still be armed after one.
    /// Nothing in production reads these back — `arm_hw_watchpoint`/`clear_hw_watchpoints` only
    /// write them — so without this there is no way to assert the hardware leaf rather than the
    /// `watch_ranges` software mirror, and a test of the mirror alone would pass even if
    /// `load_ctx` wiped MDSCR_EL1. Returns `(DBGWVR0_EL1, DBGWCR0_EL1, MDSCR_EL1)`.
    #[doc(hidden)]
    pub fn dbg_watch0_hw(&self) -> (u64, u64, u64) {
        (
            self.vcpu.get_sys(sysreg::DBGWVR0_EL1).unwrap(),
            self.vcpu.get_sys(sysreg::DBGWCR0_EL1).unwrap(),
            self.vcpu.get_sys(sysreg::MDSCR_EL1).unwrap(),
        )
    }
}

/// One entry of `thread_of_port`'s panic diagnostic: `(tid=…, kport=…[, exited])`.
///
/// Pure and VM-free — factored out of `thread_of_port` (fix round 1, review finding 1) so the
/// format can be pinned by a plain unit test instead of only ever being read inside a panic
/// message from a real VM run. `kport` stays hex-with-prefix (matches the `{port:#x}` the target
/// port itself is printed with); "unreadable" instead of a 0 sentinel distinguishes an unreadable
/// pthread from a thread whose kport genuinely reads 0. `tid` stays plain decimal — the earlier
/// `{seen:x?}` swept it into hex along with the kport, ambiguous the moment a guest has >= 10
/// threads (`a` misreadable as decimal 10).
fn format_seen_entry(tid: usize, kport: Option<u32>, exited: bool) -> String {
    let kport = match kport {
        Some(k) => format!("{k:#x}"),
        None => "unreadable".to_string(),
    };
    format!("(tid={tid}, kport={kport}{})", if exited { ", exited" } else { "" })
}

/// M57 §3a: a shared cache retrace cannot read. A layout is a wall in `macos-version`, naming the host, because a
/// valid cache from an OS build retrace has not met trips it; an I/O error on a file that exists is a bug.
fn cache_wall(e: cache::CacheError) -> ! {
    match e {
        cache::CacheError::Layout(why) => {
            let os = retrace_arch::host_os();
            retrace_arch::refuse!(MacosVersion, "macOS {} ({}) has a shared cache retrace does not recognise: {why}", os.product, os.build)
        }
        cache::CacheError::Io(e) => panic!("read the dyld shared cache {DEFAULT_CACHE_PATH}: {e}"),
    }
}

fn load_host_cache() -> CacheMeta {
    CacheMeta::load(DEFAULT_CACHE_PATH).unwrap_or_else(|e| cache_wall(e))
}

/// M57 §3e: this Mac's shared cache UUID (the main header's bytes 0x58..0x68), for the replay-side host pin. An
/// error is the text of why the header could not be read; this never walls or panics.
pub fn host_cache_uuid() -> Result<[u8; 16], String> {
    cache::read_main_header(DEFAULT_CACHE_PATH).map(|h| h.uuid).map_err(|e| e.to_string())
}

/// The window end a dynamic image loaded on this host gets (M57 P18): what an exec into a dynamic image
/// will set, for the pre-point-of-no-return layout check.
pub fn host_shared_region_end() -> u64 {
    let h = host_cache_header();
    shared_region_end_for(h.base, h.size)
}

fn host_cache_header() -> cache::MainHeader {
    cache::read_main_header(DEFAULT_CACHE_PATH).unwrap_or_else(|e| cache_wall(e))
}


#[cfg(test)]
mod thread_of_port_diagnostic_tests {
    use super::*;

    // No VM: `format_seen_entry` is the pure formatting slice of `thread_of_port`'s panic message.
    // Asserts on substrings, not the whole string, so it pins the two things review finding 1 and
    // 2 were actually about (tid stays decimal, kport stays hex, exited is tagged) without pinning
    // wording that isn't the point.
    #[test]
    fn tid_stays_decimal_and_kport_stays_hex_with_prefix() {
        let entry = format_seen_entry(10, Some(0xff), false);
        assert!(entry.contains("tid=10"), "tid must stay decimal, not fold into hex: {entry}");
        assert!(!entry.contains("tid=a"), "tid must NOT get swept into hex formatting: {entry}");
        assert!(entry.contains("kport=0xff"), "kport must stay hex-with-prefix: {entry}");
        assert!(!entry.contains("exited"), "a live (non-exited) thread must not be tagged: {entry}");
    }

    #[test]
    fn exited_and_unreadable_are_distinguishable_in_the_dump() {
        let exited = format_seen_entry(3, None, true);
        assert!(exited.contains("exited"), "an already-exited thread must be tagged: {exited}");
        assert!(exited.contains("kport=unreadable"),
            "a None kport must read as unreadable, not a bare '0' that could be confused with a \
             thread whose kport genuinely reads 0: {exited}");
    }
}

#[cfg(test)]
mod pac_posture_tests {
    use super::*;

    // `pac_posture_from_memory` is PRIVATE (restore()'s only route to re-derive PAC posture from a
    // bare snapshot). It must FAIL LOUD — never default — when EXE_BASE doesn't hold MH_MAGIC_64,
    // because a silent PAC-off fallback is indistinguishable from correct for every guest this repo
    // can build today (all plain arm64); it would hide a broken derivation at exactly the moment an
    // arm64e guest arrives. No VM needed — this exercises the pure byte-parsing path directly.
    #[test]
    #[should_panic(expected = "no MH_MAGIC_64 at EXE_BASE")]
    fn pac_posture_from_memory_fails_loud_on_corrupted_magic() {
        // A region covering EXE_BASE..EXE_BASE+12, but with a corrupted (non-Mach-O) magic in the
        // first 4 bytes — never a silent default.
        let mut bytes = vec![0u8; 16];
        bytes[0..4].copy_from_slice(&0xdead_beef_u32.to_le_bytes()); // NOT 0xfeedfacf
        let regions = vec![Region { ipa: EXE_BASE, bytes }];

        // Confirm the panic is actually reachable, not just declared: this call is the only thing
        // this test does, so if `pac_posture_from_memory` ever stopped panicking here (e.g. someone
        // "fixed" it into a silent default), `#[should_panic]` would fail the test for real.
        let _ = pac_posture_from_memory(&regions);
    }
}

// M25-cpython, M48. EL0 `DC ZVA` traps to EL1 (EC 0x18) when SCTLR_EL1.DZE is clear, and EL0
// `IC IVAU` does when UCI is clear. Apple's `_platform_memset` issues the first above a size
// threshold (CPython hits it at startup), and `sys_icache_invalidate` the second after V8 writes
// JIT code. `sctlr_mmu_on` is the one derivation all four SCTLR install sites route through, so
// pinning both there fixes every guest, not just CPython's or node's.
#[cfg(test)]
mod sctlr_dze_tests {
    use super::*;

    // DZE(14) and UCI(26) must be SET. UCT(15) stays CLEAR: t0 M1(b) measured
    // `sys_icache_invalidate` and found no `CTR_EL0` read, so nothing needs it, and the EC 0x18
    // exit is the fail-loud path for a guest that does. "Nothing else" is asserted as the whole
    // value, because a bit set speculatively is the "right conclusion resting on an unmeasured
    // supporting fact" this repo keeps catching.
    #[test]
    fn sctlr_enables_dc_zva_ic_ivau_and_sp_alignment_for_el0_and_nothing_else() {
        for pac_enabled in [false, true] {
            let sctlr = sctlr_mmu_on(pac_enabled);
            assert!(sctlr & 0x10 != 0, "SA0 (bit 4) must be SET: {sctlr:#x}");
            assert!(sctlr & 0x4000 != 0, "DZE (bit 14) must be SET: {sctlr:#x}");
            assert!(sctlr & 0x0400_0000 != 0, "UCI (bit 26) must be SET: {sctlr:#x}");
            assert!(sctlr & 0x8000 == 0, "UCT (bit 15) must stay CLEAR: {sctlr:#x}");
            assert_eq!(sctlr & !SCTLR_PAC_EN, 0x30d0_0800 | 1 | 4 | 0x10 | 0x1000 | 0x4000 | 0x0400_0000,
                "the base is M, C, SA0, I, DZE and UCI over 0x30d00800, and nothing else: {sctlr:#x}");
        }
    }
}

// M8-stack. `Box_` must know its OWN stack, per load path — the static path's stack is one granule
// below STACK_TOP_IPA, the dynamic path's is DYN_STACK_SIZE below DYN_STACK_TOP. `restore()` rebuilds
// both from a bare snapshot, so it re-derives the geometry rather than hardcoding either constant;
// these tests pin the derivation (pure, no VM) and the static loader's own bookkeeping.
#[cfg(test)]
mod stack_geometry_tests {
    use super::*;

    // A minimal snapshot region list: the stack backing under test, plus whatever else the caller
    // wants. `bytes` is sized, never filled — only ipa/len are consulted.
    fn region(ipa: u64, len: u64) -> Region { Region { ipa, bytes: vec![0u8; len as usize] } }

    #[test]
    fn static_load_records_its_own_stack_geometry() {
        let bytes = std::fs::read(retrace_guest::HELLO).unwrap();
        let loaded = retrace_guest::parse_macho(&bytes);
        let b = Box_::load(&loaded);
        assert_eq!(b.stack_top(), STACK_TOP_IPA, "static stack top");
        assert_eq!(b.stack_size(), GRANULE as u64, "static stack is exactly one granule");
        assert_eq!(b.stack_top() - b.stack_size(), STACK_TOP_IPA - GRANULE as u64,
                   "the computed stack bottom must equal the IPA load() actually maps");
    }

    #[test]
    fn derives_the_static_geometry_from_a_static_snapshot() {
        let regions = vec![region(STACK_TOP_IPA - GRANULE as u64, GRANULE as u64)];
        assert_eq!(stack_geometry_from_memory(&regions), (STACK_TOP_IPA, GRANULE as u64));
    }

    #[test]
    fn derives_the_dynamic_geometry_from_a_dynamic_snapshot() {
        let regions = vec![region(DYN_STACK_TOP - DYN_STACK_SIZE, DYN_STACK_SIZE)];
        assert_eq!(stack_geometry_from_memory(&regions), (DYN_STACK_TOP, DYN_STACK_SIZE));
    }

    // M51 §3f: the environment sits between argv's terminator and apple[], each string byte for
    // byte, as the kernel lays it out and dyld4 reads it.
    #[test]
    fn the_start_stack_carries_the_environment_between_argv_and_apple() {
        let (host, len) = alloc_pages(DYN_STACK_SIZE as usize);
        let stack = Backing { host, ipa: DYN_STACK_TOP - DYN_STACK_SIZE, len };
        let argv_s = ["/bin/prog".to_owned(), "one".to_owned()];
        let argv: Vec<Vec<u8>> = argv_s.iter().map(|a| a.clone().into_bytes()).collect();
        let envp = [b"A=1".to_vec(), b"B=\xff=x".to_vec(), b"C=".to_vec()];
        let sp = Box_::build_start_stack(&stack, &argv, &envp, b"/bin/prog", EXE_BASE);
        let at = |a: u64| unsafe { host.add((a - stack.ipa) as usize) };
        let word = |a: u64| u64::from_le_bytes(unsafe { std::slice::from_raw_parts(at(a), 8) }.try_into().unwrap());
        let cstr = |a: u64| unsafe { std::ffi::CStr::from_ptr(at(word(a)) as *const std::ffi::c_char) }.to_bytes().to_vec();
        assert_eq!((word(sp), word(sp + 8)), (EXE_BASE, 2), "mainExecutable, argc");
        assert_eq!((cstr(sp + 16), cstr(sp + 24), word(sp + 32)), (b"/bin/prog".to_vec(), b"one".to_vec(), 0), "argv, NULL");
        assert_eq!([cstr(sp + 40), cstr(sp + 48), cstr(sp + 56)], envp, "envp, in order, byte for byte");
        assert_eq!(word(sp + 64), 0, "envp's terminator");
        assert_eq!(cstr(sp + 72), b"executable_path=/bin/prog".to_vec(), "apple[0] follows");
        assert_eq!(start_args_bytes(&argv_s, &envp), (10 + 4 + 4 + 6 + 3) + 5 * 8 + 16, "strings with NULs, one pointer each, two terminators");
    }

    // M54 t3 (Task 1's owed test): exec's `executable_path=` is the path argument as the guest passed it,
    // which is neither argv[0] nor a resolved path (Ruling T0-c), so the stack carries the two apart.
    #[test]
    fn the_start_stack_carries_executable_path_apart_from_argv0() {
        let (host, len) = alloc_pages(DYN_STACK_SIZE as usize);
        let stack = Backing { host, ipa: DYN_STACK_TOP - DYN_STACK_SIZE, len };
        let argv = [b"argv-zero".to_vec(), b"x".to_vec()];
        let sp = Box_::build_start_stack(&stack, &argv, &[], b"./tgt", EXE_BASE);
        let at = |a: u64| unsafe { host.add((a - stack.ipa) as usize) };
        let word = |a: u64| u64::from_le_bytes(unsafe { std::slice::from_raw_parts(at(a), 8) }.try_into().unwrap());
        let cstr = |a: u64| unsafe { std::ffi::CStr::from_ptr(at(word(a)) as *const std::ffi::c_char) }.to_bytes().to_vec();
        assert_eq!(word(sp + 8), 2, "argc");
        assert_eq!((cstr(sp + 16), cstr(sp + 24)), (b"argv-zero".to_vec(), b"x".to_vec()), "argv[0] stays what the guest passed");
        // argv terminator at +32, envp terminator at +40, apple[0] at +48.
        assert_eq!((word(sp + 32), word(sp + 40)), (0, 0));
        assert_eq!(cstr(sp + 48), b"executable_path=./tgt".to_vec(), "apple[0] is the path argument, as given");
    }

    // Fail loud, never default: a snapshot naming no stack we recognize must not silently answer
    // with one path's constants, because that is precisely the "the guest is told a lie about its
    // own address space" bug M8-stack exists to remove.
    #[test]
    #[should_panic(expected = "refusing to guess a stack geometry")]
    fn fails_loud_when_no_stack_is_identifiable() {
        let _ = stack_geometry_from_memory(&[region(EXE_BASE, GRANULE as u64)]);
    }

    // The dynamic stack must sit high enough that the main-thread GUARD PAGE libstd computes is a
    // real guest address. libstd's `install_main_guard` mmaps MAP_FIXED at
    // `pthread_get_stackaddr_np() - pthread_get_stacksize_np()`, and macOS 26's libpthread reports
    // `MAIN_STACK_SIZE` for the main thread as a CONSTANT — it calls `getrlimit(RLIMIT_STACK)` and
    // then ignores the reply (measured: answering 0x10000000 instead of 0x40000 left the computed
    // address bit-identical). So retrace cannot influence the subtrahend; it can only make sure the
    // minuend leaves room. With the stack top at 2 MiB that subtraction UNDERFLOWED to
    // 0xffffffffffa04000, which is what parked rung 1.
    //
    // This is a pure constant check on purpose: it is instant, it runs on every gate, and it fails
    // the moment someone edits the layout back into a collision — which is the failure mode that
    // cost this milestone two walls. The end-to-end proof is `hello_rust_e2e`.
    #[test]
    fn the_guard_page_libstd_computes_is_a_mappable_guest_address() {
        // NOTE (M21-stackgrow): this checked_sub is now UNREACHABLE in practice. Module-level
        // GUARD_PAGE_IPA (`DYN_STACK_TOP - LIBPTHREAD_MAIN_STACK_SIZE`) performs the identical
        // subtraction at const-eval time, so a layout bad enough to underflow here fails the BUILD
        // before this test ever runs. The panic! below is kept as documentation, not a live guard —
        // don't trust it as the thing standing between a bad layout and a wild address.
        //
        // macOS 26 libpthread's main-thread stack size: 8 MiB minus one 16 KiB page.
        let guard = DYN_STACK_TOP.checked_sub(LIBPTHREAD_MAIN_STACK_SIZE).unwrap_or_else(|| panic!(
            "DYN_STACK_TOP {DYN_STACK_TOP:#x} is below libpthread's constant main-thread stack size \
             {LIBPTHREAD_MAIN_STACK_SIZE:#x}: libstd's guard-page subtraction underflows to a wild \
             address and the mmap is refused"));

        assert_eq!(guard % GRANULE as u64, 0, "guard page {guard:#x} must be granule-aligned");
        assert!(guard >= PT_L3_CEIL,
            "guard page {guard:#x} lands in the L3 page-table window [{PT_L3_BASE:#x}, \
             {PT_L3_CEIL:#x}) — mapping it would overwrite live translation tables");
        assert!(guard + GRANULE as u64 <= DYN_STACK_TOP - DYN_STACK_SIZE,
            "guard page {guard:#x} overlaps the stack backing [{:#x}, {DYN_STACK_TOP:#x}) — it must \
             sit BELOW the stack it guards", DYN_STACK_TOP - DYN_STACK_SIZE);
        const { assert!(DYN_STACK_TOP <= IPA_LIMIT, "the stack must fit in the guest IPA space") };
    }

    // M21. The believed-stack window is derived, not typed — this pins the arithmetic both ways so
    // that moving DYN_STACK_TOP or DYN_STACK_SIZE without moving the window fails here, instantly
    // and on every gate, rather than in a guest that silently keeps running after an overflow.
    #[test]
    fn the_believed_stack_window_brackets_the_guard_page_and_the_backing() {
        assert_eq!(GUARD_PAGE_IPA, 0x2004000, "libstd's computed guard page");
        assert_eq!(GUARD_TOP, 0x2008000, "one granule above it");
        assert_eq!(DYN_STACK_BOTTOM, 0x27C0000, "the real backed stack bottom");
        assert_eq!(DYN_STACK_BOTTOM - GUARD_TOP, 0x7B8000, "7.72 MiB of believed-but-unbacked stack");

        assert_eq!(GUARD_TOP, GUARD_PAGE_IPA + GRANULE as u64,
            "the window must clear the guard page by EXACTLY one granule: more would leave a hole \
             a growing stack faults fatally in, less would swallow the guard");
        // Deviation from the task brief, and the one the brief could not have known: clippy's
        // `assertions_on_constants` rejects a plain `assert!` over two constants, and the gate runs
        // `-D warnings`, so the brief's line as written is a hard red. This takes the const-block
        // form `reserve_believed_stack` already uses for the identical check. A const-block panic
        // message must be a literal, so the `{PT_L3_CEIL:#x}` capture goes with it.
        const { assert!(GUARD_TOP >= PT_L3_CEIL,
            "the window must not overlap the L3 translation tables") };
        assert_eq!(GUARD_PAGE_IPA % GRANULE as u64, 0, "the guard page must be granule-aligned");
    }

    // M21 risk 7. `restore` re-derives the stack geometry from the snapshot's regions and FAILS LOUD
    // rather than guessing. Growth pages become new backings, so the question is whether they can
    // change its answer. They cannot — `covers` matches on `r.ipa == base`, an EXACT base rather
    // than containment, and every growth page starts below DYN_STACK_BOTTOM at its own granule.
    // This is a property M21 depends on but did not create, so it is pinned rather than argued.
    #[test]
    fn growth_pages_below_the_stack_do_not_shadow_the_geometry_probe() {
        let mut regions = vec![region(DYN_STACK_BOTTOM, DYN_STACK_SIZE)];
        // Three committed growth pages walking down, exactly as a deep recursion would leave them.
        for i in 1..=3u64 {
            regions.push(region(DYN_STACK_BOTTOM - i * GRANULE as u64, GRANULE as u64));
        }
        assert_eq!(stack_geometry_from_memory(&regions), (DYN_STACK_TOP, DYN_STACK_SIZE),
            "growth pages must not shadow the stack backing the probe matches on");
    }

    // Non-vacuity for the test above, split out so it can use the module's existing #[should_panic]
    // idiom rather than catch_unwind: a growth page ALONE must NOT satisfy the dynamic arm. Without
    // this, the assertion above could pass because the probe matches growth pages too.
    #[test]
    #[should_panic(expected = "refusing to guess a stack geometry")]
    fn a_growth_page_alone_does_not_satisfy_the_dynamic_arm() {
        let _ = stack_geometry_from_memory(&[region(DYN_STACK_BOTTOM - GRANULE as u64, GRANULE as u64)]);
    }
}

// M18. `bsdthread_register`'s feature word cannot be forwarded to the host (the host is retrace's
// own already-registered process, and returns EINVAL — see WORKQ_FEATURE_WORD's doc comment), so
// this pins the SYNTHESIZED value against the four gates it was measured against in the shipped
// binaries, not against the literal itself — a test that only restated 0x4000005E would pass even
// if the value were wrong for its purpose.
#[cfg(test)]
mod workq_feature_word_tests {
    use super::*;

    #[test]
    fn the_feature_word_satisfies_every_gate_it_was_measured_against() {
        let w = WORKQ_FEATURE_WORD;
        // libpthread __pthread_init (+0x1040): `cmp w0,#1 / b.lt skip` — a value < 1 means the
        // feature word is never stored at all, which is the M18 Stage-1 bug.
        assert!(w >= 1, "must be >= 1 or libpthread skips the store");
        // libpthread __pthread_init (+0x1048): `mov w8,#0x1e / movk w8,#0x4000,lsl#16 /
        // bics wzr,w8,w0 / b.ne crash` — every bit of 0x4000001E must be present.
        assert_eq!(w & 0x4000_001E, 0x4000_001E, "libpthread requires all of 0x4000001E");
        // libdispatch _dispatch_root_queues_init_once (0x180348F68): `tbz w0,#4 -> .cold.5`.
        assert_ne!(w & (1 << 4), 0, "bit 4 clear crashes libdispatch at .cold.5");
        // libdispatch (0x180348F90/F94): bit 7 set registers THREE worker callbacks including the
        // workloop worker; bit 7 clear with bit 6 set registers two. Neither set is .cold.4.
        // Bit 7 is deliberately clear — it is the scope lever, not an accident.
        assert_ne!(w & (1 << 6), 0, "bit 6 must be set when bit 7 is clear, else .cold.4");
        assert_eq!(w & (1 << 7), 0, "bit 7 must stay CLEAR to keep the workloop worker out of scope");
    }
}

#[cfg(test)]
mod cache_wall_tests {
    use super::*;

    #[test]
    fn a_cache_layout_error_is_the_macos_version_wall() {
        let r = std::panic::catch_unwind(|| cache_wall(cache::CacheError::Layout("x".into())));
        let p = r.unwrap_err();
        let w = retrace_arch::Unsupported::from_panic(p.as_ref()).expect("a wall");
        let os = retrace_arch::host_os();
        assert_eq!(w.category, retrace_arch::WallCategory::MacosVersion);
        assert_eq!(w.what, format!("macOS {} ({}) has a shared cache retrace does not recognise: x", os.product, os.build));
        let r = std::panic::catch_unwind(|| cache_wall(cache::CacheError::Io(std::io::Error::other("boom"))));
        let p = r.unwrap_err();
        assert!(retrace_arch::Unsupported::from_panic(p.as_ref()).is_none());
    }
}

#[cfg(test)]
mod shared_region_tests {
    use super::*;

    #[test]
    fn shared_region_end_is_the_constant_or_the_caches_end_rounded_to_32_mib() {
        assert_eq!(shared_region_end_for(0x1_8000_0000, 0x1_cbb2_8000), 0x3_4c00_0000, "27.2's window");
        assert_eq!(shared_region_end_for(0x1_8000_0000, 0x1_5a00_0000), 0x3_0000_0000, "26-shaped, 5.40 GiB");
        assert_eq!(shared_region_end_for(0x1_8000_0000, 0x1_8000_0000), 0x3_0000_0000, "ends at the constant");
        assert_eq!(shared_region_end_for(0x1_8000_0000, 0x1_8000_4000), 0x3_0200_0000);
    }
}

#[cfg(test)]
mod ipa_tests {
    use super::*;

    #[test]
    fn the_ipa_refusal_names_the_width_and_needs_40_bits() {
        assert_eq!(ipa_refusal(36).as_deref(),
            Some(format!("this Mac's hypervisor allows a 36-bit guest address space and retrace needs {IPA_BITS} bits").as_str()));
        assert_eq!(ipa_refusal(IPA_BITS), None);
        assert_eq!(ipa_refusal(IPA_BITS + 2), None);
    }
}
